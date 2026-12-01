//! Media files and streams played in this process through Media Foundation: video as NV12 frames for the
//! GPU compositor, audio as 48 kHz stereo f32, paced at native speed and looped without a helper process.
//!
//! The FFmpeg route decodes in another process, converts to BGRA and pipes 8 MB a frame back (and decodes in
//! software unless "hardware decoding" is on). Here the GPU's decoder (DXVA) is used when the source asks for
//! hardware decoding, the picture stays NV12, and nothing is piped.
//!
//! Windows' own demuxers cover MP4/MOV/M4V, WMV/ASF, AVI, MPEG-TS and common audio; anything else (MKV, WebM,
//! codecs without a Windows decoder) fails to open here and the caller uses FFmpeg instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use parking_lot::{Condvar, Mutex};
use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;

use crate::{AudioSink, Source};

pub struct MfMediaSource {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Wakes the playback thread when `stop` is set (it waits on this once a file has ended).
    wake: Arc<(Mutex<()>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    bgra: Option<(Arc<Vec<u8>>, VideoFrame)>,
}

impl MfMediaSource {
    /// Opens `input` (a path or URL). Fails, without side effects, when Windows can't play it.
    pub fn start(
        input: &str,
        looping: bool,
        hw_decode: bool,
        audio: Option<AudioSink>,
        fps: u32,
    ) -> anyhow::Result<Self> {
        let latest: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let wake: Arc<(Mutex<()>, Condvar)> = Arc::default();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (latest, alive, stop, wake) =
                (latest.clone(), alive.clone(), stop.clone(), wake.clone());
            let input = input.to_string();
            thread::Builder::new().name("media".into()).spawn(move || {
                let _mf = match crate::mfcam::MfSession::start() {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        alive.store(false, Ordering::Relaxed);
                        return;
                    }
                };
                let player = match Player::open(&input, hw_decode, audio.is_some(), fps) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        alive.store(false, Ordering::Relaxed);
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                if let Err(e) = player.run(looping, &latest, audio.as_ref(), &stop, &wake) {
                    log::warn!("media '{input}': playback stopped: {e:#}");
                    alive.store(false, Ordering::Relaxed);
                }
            })?
        };
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                return Err(anyhow!("the file didn't open in time"));
            }
        }
        Ok(Self {
            latest,
            alive,
            stop,
            wake,
            thread: Some(thread),
            bgra: None,
        })
    }
}

impl Source for MfMediaSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        let f = self.latest.lock().clone()?;
        let Some(nv12) = f.src_nv12.clone() else {
            return Some(f);
        };
        if let Some((k, b)) = &self.bgra {
            if Arc::ptr_eq(k, &nv12) {
                return Some(b.clone());
            }
        }
        let b = f.to_bgra();
        self.bgra = Some((nv12, b.clone()));
        Some(b)
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        self.latest.lock().clone()
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for MfMediaSource {
    fn drop(&mut self) {
        // Under the wake lock: a playback thread waiting on it either sees the stop or is notified.
        {
            let _held = self.wake.0.lock();
            self.stop.store(true, Ordering::Relaxed);
            self.wake.1.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const VIDEO: u32 = 0xFFFF_FFFC; // MF_SOURCE_READER_FIRST_VIDEO_STREAM
const AUDIO: u32 = 0xFFFF_FFFD; // MF_SOURCE_READER_FIRST_AUDIO_STREAM
const ANY: u32 = 0xFFFF_FFFE; // MF_SOURCE_READER_ANY_STREAM

struct Player {
    reader: IMFSourceReader,
    ctx: Option<ID3D11DeviceContext>,
    device: Option<ID3D11Device>,
    /// Kept alive: the decoder uses the device through it.
    _manager: Option<IMFDXGIDeviceManager>,
    /// The canvas rate: frames above it are decoded but not published.
    fps: u32,
    video_index: u32,
    audio_index: Option<u32>,
    size: (u32, u32),
    staging: Option<(ID3D11Texture2D, u32, u32)>,
}

fn ratio(attr: u64) -> (u32, u32) {
    ((attr >> 32) as u32, attr as u32)
}

impl Player {
    fn open(input: &str, hw_decode: bool, want_audio: bool, fps: u32) -> anyhow::Result<Self> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 4)?;
            let attrs = attrs.ok_or_else(|| anyhow!("no attributes"))?;
            let (mut device, mut ctx, mut manager) = (None, None, None);
            if hw_decode {
                let mut d = None;
                let mut c = None;
                if D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut d),
                    None,
                    Some(&mut c),
                )
                .is_ok()
                {
                    if let (Some(d), Some(c)) = (d, c) {
                        if let Ok(mt) = d.cast::<ID3D11Multithread>() {
                            let _ = mt.SetMultithreadProtected(true);
                        }
                        let mut token = 0u32;
                        let mut m = None;
                        if MFCreateDXGIDeviceManager(&mut token, &mut m).is_ok() {
                            if let Some(m) = m {
                                if m.ResetDevice(&d, token).is_ok() {
                                    attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &m)?;
                                    manager = Some(m);
                                    device = Some(d);
                                    ctx = Some(c);
                                }
                            }
                        }
                    }
                }
            }
            // With the GPU's decoder the reader may also need to convert on the GPU; without it, in software.
            if manager.is_some() {
                attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            } else {
                attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(input), &attrs)
                .context("Windows can't open this file")?;

            // Video: NV12 at the file's size.
            let native = reader
                .GetCurrentMediaType(VIDEO)
                .context("the file has no video")?;
            let (w, h) = ratio(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader
                .SetCurrentMediaType(VIDEO, None, &out)
                .context("Windows has no decoder for this video")?;
            let _ = reader.SetStreamSelection(VIDEO, true);
            let got = reader.GetCurrentMediaType(VIDEO)?;
            let (w, h) = got
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map(ratio)
                .unwrap_or((w, h));

            // Audio: 48 kHz stereo float, when the file has some and somebody wants it.
            let mut audio_index = None;
            if want_audio && reader.GetCurrentMediaType(AUDIO).is_ok() {
                let a = MFCreateMediaType()?;
                a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
                a.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
                a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 8)?;
                if reader.SetCurrentMediaType(AUDIO, None, &a).is_ok() {
                    let _ = reader.SetStreamSelection(AUDIO, true);
                    audio_index = Some(AUDIO);
                }
            }
            if !want_audio || audio_index.is_none() {
                let _ = reader.SetStreamSelection(AUDIO, false);
            }
            // The reader reports samples by real stream number: find the ones the two selectors mean.
            let (mut video_real, mut audio_real) = (u32::MAX, u32::MAX);
            for i in 0..32u32 {
                let Ok(t) = reader.GetCurrentMediaType(i) else {
                    continue;
                };
                match t.GetGUID(&MF_MT_MAJOR_TYPE) {
                    Ok(g) if g == MFMediaType_Video && video_real == u32::MAX => video_real = i,
                    Ok(g) if g == MFMediaType_Audio && audio_real == u32::MAX => audio_real = i,
                    _ => {}
                }
            }
            if video_real == u32::MAX {
                bail!("the file has no video");
            }
            let audio_index = audio_index.and(Some(audio_real).filter(|a| *a != u32::MAX));
            log::info!(
                "media '{input}' opened in process: {w}x{h}, {} decoding, audio {}",
                if manager.is_some() { "GPU" } else { "software" },
                audio_index.is_some()
            );
            Ok(Self {
                reader,
                ctx,
                device,
                _manager: manager,
                fps,
                video_index: video_real,
                audio_index,
                size: (w & !1, h & !1),
                staging: None,
            })
        }
    }

    /// Plays until stopped (or, for a file that doesn't loop, until it ends; the last picture stays).
    fn run(
        mut self,
        looping: bool,
        latest: &Mutex<Option<VideoFrame>>,
        audio: Option<&AudioSink>,
        stop: &AtomicBool,
        wake: &(Mutex<()>, Condvar),
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        // Frames the canvas can't use are decoded and dropped rather than published at the file's rate.
        let gap = (self.fps > 0).then(|| Duration::from_secs_f64(1.0 / f64::from(self.fps)));
        let mut last_video: Option<Instant> = None;
        // Where this pass of the file starts on the wall clock (100 ns units), and how long earlier passes were.
        let mut origin = Duration::ZERO;
        let mut base: i64 = 0;
        let mut pass_end: i64 = 0;
        let (mut video_done, mut audio_done) = (false, self.audio_index.is_none());
        let mut floats: Vec<f32> = Vec::new();
        let any = if self.audio_index.is_some() {
            ANY
        } else {
            VIDEO
        };
        while !stop.load(Ordering::Relaxed) {
            let mut stream = 0u32;
            let mut flags = 0u32;
            let mut time = 0i64;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader.ReadSample(
                    any,
                    0,
                    Some(&mut stream),
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?
            };
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                bail!("the file can't be read any further");
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0
                && stream == self.video_index
            {
                if let Ok(t) = unsafe { self.reader.GetCurrentMediaType(self.video_index) } {
                    if let Ok(sz) = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) } {
                        let (w, h) = ratio(sz);
                        self.size = (w & !1, h & !1);
                    }
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                let is_audio = Some(stream) == self.audio_index;
                if is_audio {
                    audio_done = true;
                } else {
                    video_done = true;
                }
                if video_done && audio_done {
                    if !looping {
                        // Finished: keep the last picture on screen, and sleep until the source is dropped
                        // (woken at once, not every 50 ms for the rest of the program's run).
                        wait_for_stop(stop, wake);
                        return Ok(());
                    }
                    unsafe {
                        let pos =
                            windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(0i64);
                        self.reader.SetCurrentPosition(&GUID::zeroed(), &pos)?;
                    }
                    base += pass_end.max(1);
                    pass_end = 0;
                    video_done = false;
                    audio_done = self.audio_index.is_none();
                }
                continue;
            }
            let Some(sample) = sample else { continue };
            // Pace to the file's own clock.
            let due = Duration::from_nanos(((base + time).max(0) as u64) * 100) + origin;
            loop {
                let now = started.elapsed();
                if now >= due || stop.load(Ordering::Relaxed) {
                    // Far behind (a stall, a seek): don't rush to catch up, restart the clock from here.
                    if now > due + Duration::from_millis(250) {
                        origin += now - due;
                    }
                    break;
                }
                thread::sleep((due - now).min(Duration::from_millis(15)));
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let dur = unsafe { sample.GetSampleDuration().unwrap_or(0) };
            pass_end = pass_end.max(time + dur);
            if Some(stream) == self.audio_index {
                if let Some(sink) = audio {
                    unsafe { read_floats(&sample, &mut floats) };
                    if !floats.is_empty() {
                        sink(&floats);
                    }
                }
            } else {
                if let Some(gap) = gap {
                    let now = Instant::now();
                    if last_video.is_some_and(|last| {
                        now.duration_since(last) + Duration::from_millis(1) < gap
                    }) {
                        continue;
                    }
                    last_video = Some(now);
                }
                let spare = latest
                    .lock()
                    .take()
                    .and_then(|f| f.src_nv12)
                    .and_then(|a| Arc::try_unwrap(a).ok())
                    .unwrap_or_default();
                match unsafe { self.picture(&sample, spare) } {
                    Ok(Some(buf)) => {
                        let (w, h) = self.size;
                        *latest.lock() = Some(VideoFrame::from_nv12(w, h, Arc::new(buf)));
                    }
                    Ok(None) => {}
                    Err(e) => bail!("a picture couldn't be read: {e:#}"),
                }
            }
        }
        Ok(())
    }

    /// The sample's NV12 planes, packed without row padding.
    unsafe fn picture(
        &mut self,
        sample: &IMFSample,
        mut out: Vec<u8>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let buffer = sample.GetBufferByIndex(0)?;
        // `out` is a recycled buffer; every byte of it is written before it is returned, so it is
        // sized without clearing.
        let len = w * h * 3 / 2;
        out.clear();
        out.reserve_exact(len);
        if let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() {
            let (Some(device), Some(ctx)) = (self.device.clone(), self.ctx.clone()) else {
                bail!("a GPU picture without a GPU device")
            };
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let tex = ID3D11Texture2D::from_raw(raw);
            let sub = dxgi.GetSubresourceIndex()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_NV12
                || (desc.Width as usize) < w
                || (desc.Height as usize) < h
            {
                bail!(
                    "the decoded picture ({}x{}) is smaller than the video ({w}x{h})",
                    desc.Width,
                    desc.Height
                );
            }
            let staging = match &self.staging {
                Some((t, sw, sh)) if (*sw, *sh) == (desc.Width, desc.Height) => t.clone(),
                _ => {
                    let sd = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut t = None;
                    device.CreateTexture2D(&sd, None, Some(&mut t))?;
                    let t = t.ok_or_else(|| anyhow!("no staging texture"))?;
                    self.staging = Some((t.clone(), desc.Width, desc.Height));
                    t
                }
            };
            ctx.CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, sub, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), out.as_mut_ptr().add(y * w), w);
            }
            // The chroma plane follows the luma plane in the texture's full (aligned) height.
            let uv = base.add(pitch * desc.Height as usize);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(
                    uv.add(y * pitch),
                    out.as_mut_ptr().add(w * h + y * w),
                    w,
                );
            }
            ctx.Unmap(&staging, 0);
            out.set_len(len);
            return Ok(Some(out));
        }
        // Software picture in memory.
        let buffer = sample.ConvertToContiguousBuffer()?;
        if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
            let mut scan = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut scan, &mut pitch)?;
            let p = pitch.unsigned_abs() as usize;
            let row = |base: *const u8, r: usize| -> *const u8 {
                if pitch >= 0 {
                    base.add(r * p)
                } else {
                    base.sub(r * p)
                }
            };
            let chroma = if pitch >= 0 {
                scan.add(p * h)
            } else {
                scan.sub(p * h)
            } as *const u8;
            for r in 0..h {
                std::ptr::copy_nonoverlapping(
                    row(scan as *const u8, r),
                    out.as_mut_ptr().add(r * w),
                    w,
                );
            }
            for r in 0..h / 2 {
                std::ptr::copy_nonoverlapping(
                    row(chroma, r),
                    out.as_mut_ptr().add(w * h + r * w),
                    w,
                );
            }
            let _ = b2.Unlock2D();
            out.set_len(len);
            return Ok(Some(out));
        }
        let mut data = std::ptr::null_mut();
        let mut got = 0u32;
        buffer.Lock(&mut data, None, Some(&mut got))?;
        let ok = got as usize >= len;
        if ok {
            std::ptr::copy_nonoverlapping(data, out.as_mut_ptr(), len);
            out.set_len(len);
        }
        let _ = buffer.Unlock();
        Ok(ok.then_some(out))
    }
}

/// Waits until `stop` is set, without polling. `Drop` sets it and notifies `wake` while holding the lock,
/// so a thread already waiting is woken and one about to wait sees the flag.
fn wait_for_stop(stop: &AtomicBool, wake: &(Mutex<()>, Condvar)) {
    let mut guard = wake.0.lock();
    while !stop.load(Ordering::Relaxed) {
        // The timeout only guards against a missed notification.
        let _ = wake.1.wait_for(&mut guard, Duration::from_secs(1));
    }
}

/// An audio sample's 32-bit float data.
unsafe fn read_floats(sample: &IMFSample, out: &mut Vec<f32>) {
    out.clear();
    let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
        return;
    };
    let mut data = std::ptr::null_mut();
    let mut len = 0u32;
    if buffer.Lock(&mut data, None, Some(&mut len)).is_err() {
        return;
    }
    let whole = len as usize / 8 * 8; // complete stereo frames
    out.extend(
        std::slice::from_raw_parts(data as *const u8, whole)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
    );
    let _ = buffer.Unlock();
}
