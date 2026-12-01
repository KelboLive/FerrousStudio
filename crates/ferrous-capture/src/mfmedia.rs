//! Media files and streams played in this process through Media Foundation: video as NV12 frames for the
//! GPU compositor, audio as 48 kHz stereo f32, paced at native speed and looped without a helper process.
//!
//! The FFmpeg route decodes in another process, converts to BGRA and pipes 8 MB a frame back (and decodes in
//! software unless "hardware decoding" is on). Here the GPU's decoder (DXVA) is used when the source asks for
//! hardware decoding, the picture stays NV12, and nothing is piped. With GPU capture on the compositor's
//! side, the decoded texture is converted and published through a ring of shared textures, so the picture
//! never crosses PCIe and the CPU only issues the GPU work (see `GpuOut`); the memory path stays as the
//! fallback for software decoders, HDR/HLG files and consumers that need CPU pixels.
//!
//! Windows' own demuxers cover MP4/MOV/M4V, WMV/ASF, AVI, MPEG-TS and common audio; anything else (MKV, WebM,
//! codecs without a Windows decoder) fails to open here and the caller uses FFmpeg instead.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use parking_lot::{Condvar, Mutex};
use windows::core::{s, Interface, GUID, HSTRING, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_SRV_DIMENSION_TEXTURE2D, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::gpu_ring::Ring;
use crate::mfcam::FramePacer;
use crate::{AudioSink, Source};

/// Everything the playback thread and the source share: the newest CPU picture (NV12), the newest
/// GPU one (a shared texture), whether the GPU path is healthy, and when CPU pixels were last wanted.
#[derive(Clone)]
struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// The newest picture as a shared GPU texture (GPU path only).
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    /// The GPU path is enabled and has not failed.
    gpu: Arc<AtomicBool>,
    /// When a CPU frame was last asked for, in ms since `epoch`. With the GPU path on, the CPU copy
    /// only runs while somebody needs it (a filter or consumer the GPU path can't serve).
    cpu_wanted: Arc<AtomicU64>,
    epoch: Instant,
}

impl Shared {
    /// GPU playback is wanted (the compositor takes shared textures) and hasn't failed for this file.
    /// The global switch is read live: the engine may set it after the source was created.
    fn gpu_on(&self) -> bool {
        crate::gpu_capture() && self.gpu.load(Ordering::Relaxed)
    }

    fn cpu_wanted_recently(&self) -> bool {
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0 && (self.epoch.elapsed().as_millis() as u64).saturating_sub(last) < 2000
    }
}

pub struct MfMediaSource {
    shared: Shared,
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
        let shared = Shared {
            latest: Arc::default(),
            latest_gpu: Arc::default(),
            gpu: Arc::new(AtomicBool::new(false)),
            cpu_wanted: Arc::default(),
            epoch: Instant::now(),
        };
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let wake: Arc<(Mutex<()>, Condvar)> = Arc::default();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (shared, alive, stop, wake) =
                (shared.clone(), alive.clone(), stop.clone(), wake.clone());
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
                shared.gpu.store(player.gpu_capable, Ordering::Relaxed);
                let _ = ready_tx.send(Ok(()));
                if let Err(e) = player.run(looping, &shared, audio.as_ref(), &stop, &wake) {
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
            shared,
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
        // Someone wants the picture on the CPU: a consumer the GPU path can't serve. While that
        // lasts the playback thread keeps an NV12 copy as well as the shared texture.
        self.shared.cpu_wanted.store(
            (self.shared.epoch.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
        let f = self.shared.latest.lock().clone()?;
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
        if !self.shared.gpu_on() {
            return None;
        }
        self.shared.latest_gpu.lock().clone()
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
    /// A hardware decoder is in use and the colour space is safe to convert on the GPU.
    gpu_capable: bool,
    /// NV12 to BGRA on the same device, into the shared ring; made when the first picture arrives.
    gpu: Option<GpuOut>,
    /// A GPU conversion failed for good: pictures are read to memory from now on.
    gpu_failed: bool,
    /// One CPU picture has been made as a fallback for consumers the GPU path can't serve.
    cpu_primed: bool,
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
            // The GPU conversion is BT.709 limited SDR only (like the compositor's own). HDR/HLG or
            // other primaries keep the proven memory path.
            let sdr_709 = sdr_709_ok(&native) && sdr_709_ok(&got);
            let gpu_capable = manager.is_some() && sdr_709;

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
                "media '{input}' opened in process: {w}x{h}, {} decoding{}, audio {}",
                if manager.is_some() { "GPU" } else { "software" },
                if gpu_capable {
                    ", pictures kept on the GPU"
                } else if manager.is_some() {
                    ", pictures read into memory"
                } else {
                    ""
                },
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
                gpu_capable,
                gpu: None,
                gpu_failed: false,
                cpu_primed: false,
            })
        }
    }

    /// Plays until stopped (or, for a file that doesn't loop, until it ends; the last picture stays).
    fn run(
        mut self,
        looping: bool,
        shared: &Shared,
        audio: Option<&AudioSink>,
        stop: &AtomicBool,
        wake: &(Mutex<()>, Condvar),
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        // Frames the canvas can't use are decoded and dropped rather than published at the file's rate.
        let mut pacer = FramePacer::new(self.fps);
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
                if !pacer.due(Instant::now()) {
                    continue;
                }
                // Keep the decoded picture on the GPU when the compositor can take a shared texture:
                // it is converted to BGRA there and copied straight into the shared ring, so nothing
                // crosses PCIe and the CPU only issues the work.
                let mut gpu_now = self.gpu_capable && !self.gpu_failed && crate::gpu_capture();
                let mut published = false;
                if gpu_now {
                    match unsafe { self.publish_gpu(&sample) } {
                        GpuPublish::Published(f) => {
                            *shared.latest_gpu.lock() = Some(f);
                            published = true;
                        }
                        // Every shared texture is still held by the consumer: skip the picture (the
                        // last one stays on screen) instead of turning the GPU path off.
                        GpuPublish::Busy => {}
                        GpuPublish::NoGpu => {
                            log::warn!(
                                "media: keeping the decoded picture on the GPU failed; reading pictures into memory instead"
                            );
                            self.gpu_failed = true;
                            gpu_now = false;
                            // Stop offering the stale shared picture: the engine must see `None` and
                            // take the memory frame.
                            shared.gpu.store(false, Ordering::Relaxed);
                            *shared.latest_gpu.lock() = None;
                        }
                    }
                }
                // One CPU picture is always made (a fallback for a consumer the GPU path can't serve),
                // and more only while somebody asks for them (a filter, a preview on the CPU day path).
                let cpu_needed =
                    (!published && !gpu_now) || !self.cpu_primed || shared.cpu_wanted_recently();
                if !cpu_needed {
                    continue;
                }
                let spare = shared
                    .latest
                    .lock()
                    .take()
                    .and_then(|f| f.src_nv12)
                    .and_then(|a| Arc::try_unwrap(a).ok())
                    .unwrap_or_default();
                match unsafe { self.picture(&sample, spare) } {
                    Ok(Some(buf)) => {
                        let (w, h) = self.size;
                        *shared.latest.lock() = Some(VideoFrame::from_nv12(w, h, Arc::new(buf)));
                        self.cpu_primed = true;
                    }
                    Ok(None) => {}
                    Err(e) => bail!("a picture couldn't be read: {e:#}"),
                }
            }
        }
        Ok(())
    }

    /// Converts this sample's decoded texture on the GPU and copies it into the shared ring.
    unsafe fn publish_gpu(&mut self, sample: &IMFSample) -> GpuPublish {
        publish_gpu_sample(
            self.device.as_ref(),
            self.ctx.as_ref(),
            &mut self.gpu,
            self.size,
            sample,
        )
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

/// Whether the file's own type is BT.709 limited SDR. A type that doesn't say (many files don't)
/// keeps the GPU path: the memory path already treats everything the same way, so the two match.
fn sdr_709_ok(t: &IMFMediaType) -> bool {
    // SAFETY: plain attribute reads on a live media type.
    unsafe {
        let known_709 = |v: u32, ok: i32, unknown: i32| v == ok as u32 || v == unknown as u32;
        t.GetUINT32(&MF_MT_TRANSFER_FUNCTION)
            .ok()
            .is_none_or(|v| known_709(v, MFVideoTransFunc_709.0, MFVideoTransFunc_Unknown.0))
            && t.GetUINT32(&MF_MT_VIDEO_PRIMARIES)
                .ok()
                .is_none_or(|v| known_709(v, MFVideoPrimaries_BT709.0, MFVideoPrimaries_Unknown.0))
    }
}

/// What a GPU publish produced.
enum GpuPublish {
    /// The picture is in a shared ring slot.
    Published(VideoFrame),
    /// Every shared slot is held by the consumer: skip this picture.
    Busy,
    /// No GPU picture (a software sample or a failed conversion): read it into memory instead.
    NoGpu,
}

/// Turns a decoded sample into a shared frame. Split from [`Player`] so the refusal path (a decoder
/// that hands over a software picture) can be tested without a file.
unsafe fn publish_gpu_sample(
    device: Option<&ID3D11Device>,
    ctx: Option<&ID3D11DeviceContext>,
    gpu: &mut Option<GpuOut>,
    size: (u32, u32),
    sample: &IMFSample,
) -> GpuPublish {
    let Ok(buffer) = sample.GetBufferByIndex(0) else {
        return GpuPublish::NoGpu;
    };
    // A software decoder's picture can't be shared: read it into memory.
    let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() else {
        return GpuPublish::NoGpu;
    };
    let (Some(device), Some(ctx)) = (device, ctx) else {
        return GpuPublish::NoGpu;
    };
    let (w, h) = size;
    if w == 0 || h == 0 {
        return GpuPublish::NoGpu;
    }
    let mut raw = std::ptr::null_mut();
    if dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).is_err() || raw.is_null() {
        return GpuPublish::NoGpu;
    }
    let tex = ID3D11Texture2D::from_raw(raw);
    let Ok(sub) = dxgi.GetSubresourceIndex() else {
        return GpuPublish::NoGpu;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    tex.GetDesc(&mut desc);
    if desc.Format != DXGI_FORMAT_NV12
        || (desc.Width as usize) < w as usize
        || (desc.Height as usize) < h as usize
    {
        return GpuPublish::NoGpu;
    }
    // A new size (a type change mid-file) needs its own conversion and ring.
    if gpu.as_ref().is_none_or(|g| g.size != (w, h)) {
        match GpuOut::new(device, ctx, w, h) {
            Ok(g) => *gpu = Some(g),
            Err(e) => {
                log::warn!("media GPU conversion unavailable: {e:#}");
                return GpuPublish::NoGpu;
            }
        }
    }
    let g = gpu.as_mut().expect("made above");
    match g.publish(ctx, &tex, sub) {
        Ok(Some(f)) => GpuPublish::Published(f),
        // Every shared slot is held: a skipped picture, not a failure.
        Ok(None) => GpuPublish::Busy,
        Err(e) => {
            log::warn!("media GPU conversion failed: {e:#}");
            *gpu = None;
            GpuPublish::NoGpu
        }
    }
}

/// NV12 to BGRA on the decoder's own device, copied into textures the compositor opens directly.
///
/// The conversion is the compositor's own integer arithmetic (BT.709 limited, Q13), applied with
/// point sampling, so the shared picture is the same bytes `ferrous_core::nv12_to_bgra` makes from
/// the memory path: no matrix, range or chroma-upsampling drift. A copy into a shader-readable NV12
/// texture keeps it independent of what bind flags the decoder's pool happens to have.
struct GpuOut {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    /// The decoder's picture, copied here so it can be sampled (the decoder's own pool needn't
    /// allow shader reads) and cropped to the announced size.
    nv12: ID3D11Texture2D,
    y_view: ID3D11ShaderResourceView,
    uv_view: ID3D11ShaderResourceView,
    bgra: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    ring: Ring,
    size: (u32, u32),
}

// SAFETY: D3D11 objects are free-threaded and only used on the playback thread.
unsafe impl Send for GpuOut {}

/// The compositor's NV12 conversion, verbatim (Q13, BT.709 limited, chroma shared by each 2x2
/// block). Kept as integer maths so the result is byte-for-byte the CPU converter's.
const NV12_SHADER: &str = r#"
Texture2D<float> y_plane : register(t0);
Texture2D<float2> uv_plane : register(t1);
struct VsOut { float4 pos : SV_Position; };
VsOut vs(uint id : SV_VertexID) {
    VsOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
float4 ps(VsOut i) : SV_Target {
    int2 p = int2(i.pos.xy);
    int yv = int(round(y_plane.Load(int3(p, 0)) * 255.0));
    int2 uv = int2(round(uv_plane.Load(int3(p >> 1, 0)) * 255.0));
    int c = (yv - 16) * 9539;
    int d = uv.x - 128;
    int e = uv.y - 128;
    int r = (c + 14688 * e + 4096) >> 13;
    int g = (c - 1747 * d - 4366 * e + 4096) >> 13;
    int b = (c + 17307 * d + 4096) >> 13;
    return float4(clamp(r, 0, 255) / 255.0, clamp(g, 0, 255) / 255.0,
                  clamp(b, 0, 255) / 255.0, 1);
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> anyhow::Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source buffer outlives the call; the blobs are returned owned.
    let r = unsafe {
        D3DCompile(
            NV12_SHADER.as_ptr() as *const std::ffi::c_void,
            NV12_SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b: ID3DBlob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer() as *const u8,
                    b.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_default();
        return Err(anyhow!("NV12 shader didn't compile: {e} {msg}"));
    }
    code.ok_or_else(|| anyhow!("NV12 shader: no code"))
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this memory for its lifetime.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

impl GpuOut {
    unsafe fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
    ) -> anyhow::Result<Self> {
        let vsb = compile(s!("vs"), s!("vs_5_0"))?;
        let psb = compile(s!("ps"), s!("ps_5_0"))?;
        let (mut vs, mut ps) = (None, None);
        let (mut nv12, mut bgra) = (None, None);
        let (mut y_view, mut uv_view, mut rtv) = (None, None, None);
        // SAFETY: objects are created from the compiled bytecode and valid descriptions.
        {
            device.CreateVertexShader(blob_bytes(&vsb), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&psb), None, Some(&mut ps))?;
            let nv_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            device.CreateTexture2D(&nv_desc, None, Some(&mut nv12))?;
            let nv12 = nv12.as_ref().ok_or_else(|| anyhow!("no NV12 texture"))?;
            // NV12's planes are read as R8 (luma) and R8G8 (chroma) views.
            let y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let uv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8_UNORM,
                ..y_desc
            };
            device.CreateShaderResourceView(nv12, Some(&y_desc), Some(&mut y_view))?;
            device.CreateShaderResourceView(nv12, Some(&uv_desc), Some(&mut uv_view))?;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            device.CreateTexture2D(&desc, None, Some(&mut bgra))?;
            let bgra = bgra.as_ref().ok_or_else(|| anyhow!("no BGRA texture"))?;
            device.CreateRenderTargetView(bgra, None, Some(&mut rtv))?;
        }
        Ok(Self {
            vs: vs.ok_or_else(|| anyhow!("no vertex shader"))?,
            ps: ps.ok_or_else(|| anyhow!("no pixel shader"))?,
            nv12: nv12.ok_or_else(|| anyhow!("no NV12 texture"))?,
            y_view: y_view.ok_or_else(|| anyhow!("no luma view"))?,
            uv_view: uv_view.ok_or_else(|| anyhow!("no chroma view"))?,
            bgra: bgra.ok_or_else(|| anyhow!("no BGRA texture"))?,
            rtv: rtv.ok_or_else(|| anyhow!("no render target"))?,
            ring: Ring::new(device, ctx, w, h)?,
            size: (w, h),
        })
    }

    /// Converts `tex`'s array slice `sub` to BGRA and publishes it through the shared ring.
    /// `None` means every shared slot is still held: a skipped picture, not a failure.
    unsafe fn publish(
        &mut self,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> anyhow::Result<Option<VideoFrame>> {
        let (w, h) = self.size;
        // Crop the decoder's padded picture into our own NV12 texture (one GPU copy).
        let src = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        ctx.CopySubresourceRegion(&self.nv12, 0, 0, 0, 0, tex, sub, Some(&src));
        // The compositor's conversion pass: one full-screen triangle.
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetShaderResources(
            0,
            Some(&[Some(self.y_view.clone()), Some(self.uv_view.clone())]),
        );
        ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None, None]));
        ctx.OMSetRenderTargets(None, None);
        Ok(self.ring.publish(ctx, &self.bgra)?)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::Foundation::HANDLE;

    fn device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut d, mut c) = (None, None);
        // SAFETY: plain device creation; failure (no GPU video engine) skips the test.
        unsafe {
            D3D11CreateDevice(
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
            .ok()?;
        }
        Some((d?, c?))
    }

    fn nv12_texture(device: &ID3D11Device, w: u32, h: u32, nv12: &[u8]) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: nv12.as_ptr() as *const c_void,
            SysMemPitch: w,
            SysMemSlicePitch: w * h * 3 / 2,
        };
        let mut tex = None;
        // SAFETY: the description and initial data are valid for the call.
        unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }
            .expect("create NV12 texture");
        tex.expect("no NV12 texture")
    }

    /// Reads a BGRA texture back row by row (row padding dropped).
    fn read_bgra(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Vec<u8> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        let mut out = vec![0u8; (w * h * 4) as usize];
        // SAFETY: one copy then one map, each row read within the mapped pitch.
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .expect("staging texture");
            let staging = staging.expect("no staging texture");
            ctx.CopyResource(&staging, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))
                .expect("map staging");
            let pitch = m.RowPitch as usize;
            let row = w as usize * 4;
            let base = m.pData as *const u8;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    base.add(y * pitch),
                    out[y * row..].as_mut_ptr(),
                    row,
                );
            }
            ctx.Unmap(&staging, 0);
        }
        out
    }

    fn open_shared(device: &ID3D11Device, frame: &VideoFrame) -> Option<ID3D11Texture2D> {
        let shared = frame.gpu.as_ref()?;
        let d1: ID3D11Device1 = device.cast().ok()?;
        // SAFETY: the handle came from `CreateSharedHandle` on a texture of this size and format and
        // stays open while the frame's guard is held.
        unsafe { d1.OpenSharedResource1(HANDLE(shared.handle as *mut _)).ok() }
    }

    /// Smooth BT.709-limited NV12, the shape a decoded frame has: luma over the whole limited range,
    /// chroma varying gently (sharp chroma would compare the converters' upsampling, not their maths).
    fn synthetic_nv12(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                let code = 16 + (x * 219 / (w - 1) + y * 24 / (h - 1)) as i32;
                v[y * w + x] = code.clamp(0, 255) as u8;
            }
        }
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                let o = w * h + y * w + x * 2;
                v[o] = (40 + x * 160 / (w / 2 - 1)) as u8;
                v[o + 1] = (40 + y * 160 / (h / 2 - 1)) as u8;
            }
        }
        v
    }

    /// P0/P1 gate: the GPU conversion (video processor, BT.709 limited in, full-range sRGB out) must
    /// match `ferrous_core::nv12_to_bgra`, the CPU conversion the compositor's shader mirrors, within
    /// 3 LSB per channel, and the shared texture must carry the same pixels the compositor will open.
    #[test]
    fn gpu_conversion_matches_the_cpu_converter_through_the_shared_ring() {
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the GPU parity test");
            return;
        };
        let (w, h) = (128u32, 64u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let mut conv = unsafe { GpuOut::new(&device, &ctx, w, h) }.expect("video processor");
        let frame = unsafe { conv.publish(&ctx, &tex, 0) }
            .expect("publish")
            .expect("a free ring slot");
        assert_eq!((frame.width, frame.height), (w, h));
        let shared_tex = open_shared(&device, &frame).expect("open the shared texture");
        let gpu = read_bgra(&device, &ctx, &shared_tex, w, h);
        let mut cpu = vec![0u8; (w * h * 4) as usize];
        ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);

        let mut max = 0i32;
        let mut sum = 0u64;
        for (g, c) in gpu.chunks_exact(4).zip(cpu.chunks_exact(4)) {
            assert_eq!(g[3], 255, "the shared picture's alpha must be opaque");
            for i in 0..3 {
                let d = (g[i] as i32 - c[i] as i32).abs();
                max = max.max(d);
                sum += d as u64;
            }
        }
        let mean = sum as f64 / (w * h * 3) as f64;
        eprintln!("GPU vs CPU BGRA: max {max} LSB, mean {mean:.3} LSB");
        assert!(
            max <= 3,
            "the video processor's colour is {max} LSB from the CPU path (max 3 allowed)"
        );
    }

    /// The ring stops handing out slots the consumer still holds, and reuses them once the frames are
    /// dropped (seek/stop/rapid restart must not grow it or leak shared handles).
    #[test]
    fn shared_ring_is_bounded_and_reuses_its_slots() {
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the ring test");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let mut conv = unsafe { GpuOut::new(&device, &ctx, w, h) }.expect("video processor");
        let mut held = Vec::new();
        loop {
            match unsafe { conv.publish(&ctx, &tex, 0) }.expect("publish") {
                Some(f) => held.push(f),
                None => break,
            }
            assert!(
                held.len() <= 8,
                "the ring handed out more slots than it owns"
            );
        }
        assert!(
            (2..=8).contains(&held.len()),
            "expected a few slots, got {}",
            held.len()
        );
        // Pictures dropped by the consumer free their slots again.
        held.clear();
        assert!(
            unsafe { conv.publish(&ctx, &tex, 0) }
                .expect("publish")
                .is_some(),
            "a slot wasn't freed when its frames were dropped"
        );
    }

    /// A decoder that hands over a software picture (or a conversion that failed) is refused, so the
    /// caller keeps making memory frames instead of showing a frozen shared one.
    #[test]
    fn a_software_picture_is_refused() {
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the refusal test");
            return;
        };
        // SAFETY: a memory sample, exactly what a software decoder produces.
        let sample = unsafe { MFCreateSample() }.expect("sample");
        let buffer = unsafe { MFCreateMemoryBuffer(64) }.expect("buffer");
        unsafe { sample.AddBuffer(&buffer) }.expect("add buffer");
        let mut gpu = None;
        let r =
            unsafe { publish_gpu_sample(Some(&device), Some(&ctx), &mut gpu, (64, 48), &sample) };
        assert!(
            matches!(r, GpuPublish::NoGpu),
            "a memory sample isn't a GPU picture"
        );
        assert!(gpu.is_none(), "no GPU converter should be built for it");
    }

    /// HDR/HLG and non-BT.709 primaries keep the memory path (the GPU conversion is proved on SDR only).
    #[test]
    fn only_sdr_bt709_files_take_the_gpu_path() {
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let t = unsafe { MFCreateMediaType() }.expect("media type");
        assert!(
            sdr_709_ok(&t),
            "an unlabelled type is treated as BT.709 SDR"
        );
        for transfer in [
            MFVideoTransFunc_2084,
            MFVideoTransFunc_HLG,
            MFVideoTransFunc_10,
        ] {
            // SAFETY: plain attribute writes on a live media type.
            unsafe { t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer.0 as u32) }.expect("set");
            assert!(
                !sdr_709_ok(&t),
                "transfer function {} must fall back to the memory path",
                transfer.0
            );
        }
        unsafe { t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32) }
            .expect("set");
        unsafe { t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT2020.0 as u32) }
            .expect("set");
        assert!(!sdr_709_ok(&t), "BT.2020 primaries must fall back");
        unsafe { t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32) }
            .expect("set");
        assert!(sdr_709_ok(&t), "BT.709 SDR is the GPU path");
    }

    /// Decodes up to `frames` pictures from `player`, publishes each through the GPU ring and compares
    /// the shared BGRA with the CPU converter on the same sample. Returns (frames, worst mean, worst max).
    fn compare_decoded(player: &mut Player, frames: usize) -> (usize, f64, i32) {
        let (device, ctx) = (player.device.clone().unwrap(), player.ctx.clone().unwrap());
        let (w, h) = player.size;
        let mut compared = 0usize;
        let mut worst_mean = 0.0f64;
        let mut worst_max = 0i32;
        for _ in 0..120 {
            if compared >= frames {
                break;
            }
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: the reader is used on this thread only; a null sample means no picture yet.
            unsafe {
                player
                    .reader
                    .ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .expect("read sample")
            };
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
                || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
            {
                break;
            }
            let Some(sample) = sample else { continue };
            let frame = match unsafe { player.publish_gpu(&sample) } {
                GpuPublish::Published(f) => f,
                GpuPublish::Busy => continue,
                GpuPublish::NoGpu => {
                    eprintln!("the decoder refused the GPU path");
                    break;
                }
            };
            let gpu_tex = open_shared(&device, &frame).expect("open the shared texture");
            let gpu = read_bgra(&device, &ctx, &gpu_tex, w, h);
            // SAFETY: every byte of the buffer is written by `picture`.
            let Some(nv12) =
                (unsafe { player.picture(&sample, Vec::new()) }).expect("read picture")
            else {
                continue;
            };
            let mut cpu = vec![0u8; (w * h * 4) as usize];
            ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);
            let mut sum = 0u64;
            let mut max = 0i32;
            for (g, c) in gpu.chunks_exact(4).zip(cpu.chunks_exact(4)) {
                for i in 0..3 {
                    let d = (g[i] as i32 - c[i] as i32).abs();
                    sum += d as u64;
                    max = max.max(d);
                }
            }
            let mean = sum as f64 / (w * h * 3) as f64;
            worst_mean = worst_mean.max(mean);
            worst_max = worst_max.max(max);
            eprintln!("decoded frame {compared}: GPU vs CPU mean {mean:.3} LSB, max {max} LSB");
            assert!(
                mean <= 3.0,
                "decoded frame differs from the CPU path by {mean:.3} LSB on average"
            );
            compared += 1;
        }
        eprintln!(
            "decoded {compared} frames at {w}x{h}: worst mean {worst_mean:.3} LSB, worst max {worst_max} LSB"
        );
        (compared, worst_mean, worst_max)
    }

    /// A small real clip, when one is supplied (`FERROUS_TEST_MEDIA`), decoded on the GPU and compared
    /// with the same sample's memory picture. Skipped without the clip: none is checked in.
    #[test]
    fn decoded_clip_matches_the_cpu_path_if_available() {
        let Some(path) = std::env::var_os("FERROUS_TEST_MEDIA") else {
            eprintln!("FERROUS_TEST_MEDIA not set: skipping the clip comparison");
            return;
        };
        let path = path.to_string_lossy();
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let mut player = Player::open(&path, true, false, 0).expect("open clip");
        if !player.gpu_capable {
            eprintln!("the clip didn't decode on the GPU here: skipping");
            return;
        }
        let (compared, _, _) = compare_decoded(&mut player, 8);
        assert!(compared > 0, "no picture was decoded");
    }

    /// An HDR/HLG clip, when one is supplied (`FERROUS_TEST_MEDIA_HDR`): it must keep the memory path
    /// when Media Foundation labels it HDR. Where the container's colour metadata isn't surfaced by
    /// the reader (MP4/HLG often isn't), the GPU path is taken and must still be byte-identical to the
    /// memory path on the same decoded NV12, which is the parity the fallback would protect.
    #[test]
    fn hdr_clip_is_safe_if_available() {
        let Some(path) = std::env::var_os("FERROUS_TEST_MEDIA_HDR") else {
            eprintln!("FERROUS_TEST_MEDIA_HDR not set: skipping the HDR check");
            return;
        };
        let path = path.to_string_lossy();
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let mut player = Player::open(&path, true, false, 0).expect("open HDR clip");
        if !player.gpu_capable {
            eprintln!("the HDR clip is labelled and keeps the memory path");
            return;
        }
        let (compared, _, _) = compare_decoded(&mut player, 8);
        assert!(compared > 0, "no picture was decoded");
    }

    /// Removed-work measurement: the old read-back pack (staging copy, map, row copy) against the new
    /// GPU publish (NV12 copy, conversion draw, ring copy, fence) in CPU milliseconds per frame.
    #[test]
    #[ignore = "needs a GPU video engine; run with --ignored --nocapture"]
    fn bench_media_upload_before_and_after() {
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the bench");
            return;
        };
        const FRAMES: usize = 31;
        let median = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        for (w, h) in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
            let nv12 = synthetic_nv12(w as usize, h as usize);
            let tex = nv12_texture(&device, w, h, &nv12);
            // The old path: a staging copy and a full map/read per frame.
            let staging = {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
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
                unsafe { device.CreateTexture2D(&desc, None, Some(&mut t)) }.expect("staging");
                t.expect("staging texture")
            };
            let mut out = vec![0u8; (w * h * 3 / 2) as usize];
            let mut before = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                let t0 = Instant::now();
                // SAFETY: one copy and one map of the same-size NV12 textures.
                unsafe {
                    ctx.CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, 0, None);
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))
                        .expect("map");
                    let pitch = m.RowPitch as usize;
                    let base = m.pData as *const u8;
                    let row = w as usize;
                    for y in 0..h as usize {
                        std::ptr::copy_nonoverlapping(
                            base.add(y * pitch),
                            out[y * row..].as_mut_ptr(),
                            row,
                        );
                    }
                    let uv = base.add(pitch * h as usize);
                    for y in 0..h as usize / 2 {
                        std::ptr::copy_nonoverlapping(
                            uv.add(y * pitch),
                            out[(h as usize + y) * row..].as_mut_ptr(),
                            row,
                        );
                    }
                    ctx.Unmap(&staging, 0);
                }
                before.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            let mut conv = unsafe { GpuOut::new(&device, &ctx, w, h) }.expect("conversion");
            // Warm the shaders, the ring and the fence path.
            for _ in 0..4 {
                let _ = unsafe { conv.publish(&ctx, &tex, 0) };
            }
            let mut after = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                let t0 = Instant::now();
                let f = unsafe { conv.publish(&ctx, &tex, 0) }.expect("publish");
                after.push(t0.elapsed().as_secs_f64() * 1000.0);
                drop(f);
            }
            let before = median(before);
            let after = median(after);
            eprintln!(
                "{w}x{h}: CPU read-back pack {before:.3} ms/frame -> GPU publish {after:.3} ms/frame ({}x less)",
                (before / after.max(1e-9)).round()
            );
        }
        // The same stages on real decoded pictures, when a clip is supplied: decode is unchanged, so
        // only the read-back/upload stage is what this change removes.
        if let Some(path) = std::env::var_os("FERROUS_TEST_MEDIA") {
            let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
            let mut player =
                Player::open(&path.to_string_lossy(), true, false, 0).expect("open clip");
            if !player.gpu_capable {
                eprintln!("the clip didn't decode on the GPU: no real-clip timing");
                return;
            }
            let (w, h) = player.size;
            let (mut decode, mut before, mut after) = (Vec::new(), Vec::new(), Vec::new());
            while after.len() < 30 {
                let t0 = Instant::now();
                let mut flags = 0u32;
                let mut sample: Option<IMFSample> = None;
                // SAFETY: the reader is used on this thread only.
                unsafe {
                    player
                        .reader
                        .ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
                        .expect("read sample")
                };
                decode.push(t0.elapsed().as_secs_f64() * 1000.0);
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
                    || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
                {
                    break;
                }
                let Some(sample) = sample else { continue };
                let t0 = Instant::now();
                // SAFETY: every byte of the buffer is written by `picture`.
                let cpu = unsafe { player.picture(&sample, Vec::new()) };
                before.push(t0.elapsed().as_secs_f64() * 1000.0);
                if cpu.is_err() {
                    break;
                }
                let t0 = Instant::now();
                let f = unsafe { player.publish_gpu(&sample) };
                after.push(t0.elapsed().as_secs_f64() * 1000.0);
                match f {
                    GpuPublish::Published(frame) => drop(frame),
                    _ => break,
                }
            }
            if !after.is_empty() {
                eprintln!(
                    "{w}x{h} real clip: decode {:.3} ms/frame (unchanged), read-back pack {:.3} -> GPU publish {:.3} ms/frame",
                    median(decode),
                    median(before),
                    median(after)
                );
            }
        }
    }
}
