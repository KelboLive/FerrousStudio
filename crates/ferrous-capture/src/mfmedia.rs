//! Media files and streams played in this process through Media Foundation: video as NV12 frames for the
//! GPU compositor, audio as 48 kHz stereo f32, paced at native speed and looped without a helper process.
//!
//! The FFmpeg route decodes in another process, converts to BGRA and pipes 8 MB a frame back (and decodes in
//! software unless "hardware decoding" is on). Here the GPU's decoder (DXVA) is used when the source asks for
//! hardware decoding, the picture stays NV12, and nothing is piped.
//!
//! ## Where the picture goes
//!
//! With hardware decoding the decoder hands over an `ID3D11Texture2D` (NV12) through `IMFDXGIBuffer`. That
//! texture cannot be shared with the compositor as-is: Media Foundation's decoder surfaces do not carry an NT
//! handle, and the compositor opens shared frames as `Bgra8Unorm`. So the picture is converted **once on the
//! GPU** by the D3D11 video processor into the next free slot of a shared BGRA ring (the same ring contract
//! [`crate::gpu_ring`] uses for display capture), and published as [`VideoFrame::from_gpu`] with the ring's
//! shared fence. There is no `Map`, no staging texture and no CPU plane copy in the steady state; the decoder's
//! sample is held until an event query says the video processor has finished reading it. CPU planes are only
//! built when a consumer asks for them (a filter or plugin, or the CPU compositor), and that readback keeps
//! working exactly as before.
//!
//! Hardware decoding off, or a GPU frame path that fails (no video processor, no shared textures, a different
//! adapter), falls back to the original CPU path: copy to a staging texture, `Map`, publish NV12 planes. The
//! reason is logged once.
//!
//! Windows' own demuxers cover MP4/MOV/M4V, WMV/ASF, AVI, MPEG-TS and common audio; anything else (MKV, WebM,
//! codecs without a Windows decoder) fails to open here and the caller uses FFmpeg instead. Those FFmpeg-only
//! formats stay a **CPU fallback**: the helper process pipes BGRA to this process, so there is no GPU frame to
//! share (see `ffsource.rs`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use parking_lot::{Condvar, Mutex};
use windows::core::{Interface, BOOL, GUID, HSTRING};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::gpu_ring::Ring;
use crate::mfcam::FramePacer;
use crate::{AudioSink, Source};

/// How long a CPU picture stays wanted after [`Source::latest_frame`] is called. A consumer polled once a
/// second still keeps the readback warm; a purely GPU consumer never asks, so nothing is read back.
const CPU_GRACE: Duration = Duration::from_secs(2);

/// Published pictures the decoder may not reuse yet: the decoder's sample, the video-processor input view
/// made from it, and the event query that says the GPU has finished reading it. Three is enough to keep the
/// decoder one or two frames ahead of the compositor without growing an unbounded pool.
const MAX_HELD: usize = 3;

/// How often [`Player`] logs its counters with `FERROUS_CAPTURE_STATS=1`.
const STATS_INTERVAL: Duration = Duration::from_secs(5);

/// Which publication paths a decoded video frame takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Paths {
    /// Publish a shared GPU frame (one NV12→BGRA conversion on the video processor).
    gpu: bool,
    /// Publish CPU NV12 planes through the staging copy and `Map`.
    cpu: bool,
}

/// The GPU path runs whenever it is available, so the newest GPU frame never goes stale. CPU planes
/// are produced too only when a consumer asked for them recently (or when there is no GPU path).
fn paths_for(gpu_available: bool, cpu_wanted: bool) -> Paths {
    Paths {
        gpu: gpu_available,
        cpu: cpu_wanted || !gpu_available,
    }
}

/// The newest pictures and whether a CPU one is wanted, shared between the source handle and the playback
/// thread.
#[derive(Clone)]
struct Publish {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    /// Milliseconds since `epoch` when `latest_frame` was last asked for (sticky for [`CPU_GRACE`]).
    cpu_wanted: Arc<AtomicU64>,
    /// A shared GPU frame has been published at least once. Before that, a `latest_frame` poll is
    /// just the engine asking before the first picture is ready, not a request for CPU pixels.
    gpu_live: Arc<AtomicBool>,
    /// Advances only when a sample with a new presentation time is published, so a paused/ended
    /// video does not force the scene's static skip off. Duplicate delivery of the same sample does
    /// not advance it.
    serial: Arc<AtomicU64>,
    last_sample_time: Arc<AtomicI64>,
    /// What the engine needs (AUDIT-CAPTURE finding 5). Hidden + audio-monitored deselects the video
    /// stream; hidden + unmonitored pauses the reader.
    activity: Arc<crate::ActivityGate>,
    /// Set when a non-looping file has reached its end: the last picture is the correct picture and
    /// must survive a hide (a live source's pre-hide picture is cleared on resume instead).
    finished: Arc<AtomicBool>,
    epoch: Instant,
}

impl Publish {
    fn new() -> Self {
        Self {
            latest: Arc::default(),
            latest_gpu: Arc::default(),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            gpu_live: Arc::new(AtomicBool::new(false)),
            serial: Arc::new(AtomicU64::new(0)),
            last_sample_time: Arc::new(AtomicI64::new(i64::MIN)),
            activity: Arc::new(crate::ActivityGate::new()),
            finished: Arc::new(AtomicBool::new(false)),
            epoch: Instant::now(),
        }
    }

    /// Drops the published pictures. Called when video stops so a re-show cannot draw the last frame
    /// from before the hide; the first resumed sample republishes.
    fn clear_frames(&self) {
        *self.latest.lock() = None;
        *self.latest_gpu.lock() = None;
    }

    /// A picture reached the shared slot. The presentation time is the identity MF gives a decoded
    /// sample: the same time again is a duplicate publish of the same picture, not a new one.
    fn note_picture(&self, sample: &IMFSample) {
        self.finished.store(false, Ordering::Relaxed);
        let time = unsafe { sample.GetSampleTime() }.ok();
        let new = match time {
            Some(time) => self.last_sample_time.swap(time, Ordering::Relaxed) != time,
            None => true,
        };
        if new {
            self.serial.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }

    fn want_cpu(&self) {
        self.cpu_wanted.store(
            (self.epoch.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
    }

    fn cpu_wanted(&self) -> bool {
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0
            && self
                .epoch
                .elapsed()
                .as_millis()
                .saturating_sub(u128::from(last))
                < CPU_GRACE.as_millis()
    }
}

/// Whether a [`Source::latest_frame`] poll means "I want CPU pixels" (and should keep the readback
/// warm). With GPU publication live, a poll is a real CPU request; before the first shared frame it
/// is just the engine looking too early, and warming the readback would cost two seconds of CPU work
/// at every source start.
fn stamps_cpu_wanted(gpu_capture: bool, gpu_frame_published: bool) -> bool {
    !gpu_capture || gpu_frame_published
}

pub struct MfMediaSource {
    publish: Publish,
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
        let publish = Publish::new();
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let wake: Arc<(Mutex<()>, Condvar)> = Arc::default();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (publish, alive, stop, wake) =
                (publish.clone(), alive.clone(), stop.clone(), wake.clone());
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
                let stats_on = std::env::var("FERROUS_CAPTURE_STATS").is_ok_and(|v| v == "1");
                let player = match Player::open(&input, hw_decode, audio.is_some(), fps, stats_on) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        alive.store(false, Ordering::Relaxed);
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                if let Err(e) = player.run(looping, &publish, audio.as_ref(), &stop, &wake) {
                    log::warn!("media '{input}': playback stopped: {e:#}");
                    alive.store(false, Ordering::Relaxed);
                }
            })?
        };
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                crate::stuck::reap_or_keep("media start", thread, crate::stuck::CANCEL_GRACE);
                return Err(e);
            }
            Err(_) => {
                // Cancel and give the worker the cancel grace; if it is still inside MF/driver
                // setup, keep its handle (counted) rather than detaching it (AUDIT-HANDLES.md R2).
                stop.store(true, Ordering::Relaxed);
                crate::stuck::reap_or_keep("media start", thread, crate::stuck::CANCEL_GRACE);
                return Err(anyhow!("the file didn't open in time"));
            }
        }
        Ok(Self {
            publish,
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
        // A consumer the GPU path can't serve wants pixels: keep CPU pictures coming.
        if stamps_cpu_wanted(
            crate::gpu_capture(),
            self.publish.gpu_live.load(Ordering::Relaxed),
        ) {
            self.publish.want_cpu();
        }
        let f = self.publish.latest.lock().clone()?;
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
        // The shared GPU frame when the publication path is live.
        if crate::gpu_capture() {
            if let Some(f) = self.publish.latest_gpu.lock().clone() {
                return Some(f);
            }
        } else {
            // Publication is off: forget the last shared frame so it can never be drawn stale if it
            // is turned back on before the playback thread publishes a new one.
            *self.publish.latest_gpu.lock() = None;
        }
        // No shared frame (GPU publication unavailable): the NV12 planes, as before, for the GPU
        // compositor's own upload + shader conversion. This keeps the CPU fallback unchanged.
        self.publish
            .latest
            .lock()
            .clone()
            .filter(|f| f.src_nv12.is_some())
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(self.publish.serial())
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        if self.publish.activity.matches(activity) {
            return;
        }
        // Under the wake lock so a playback thread that is pausing/looping sees the change and is
        // notified (the same rule as `Drop`).
        let _held = self.wake.0.lock();
        if activity.video && !self.publish.finished.load(Ordering::Relaxed) {
            // A live source must not show the frame from before the hide; the first resumed sample
            // replaces this (one blank compose at most). An ended file keeps its final picture.
            // Clear before opening the gate so a sample published after the resume is not discarded.
            self.publish.clear_frames();
            self.bgra = None;
        }
        self.publish.activity.set(activity);
        self.wake.1.notify_all();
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
        // Bounded join; a player stuck in an MF/driver call is kept for later reaping instead of
        // being detached with its reader and decoder (AUDIT-HANDLES.md R2).
        if let Some(t) = self.thread.take() {
            crate::stuck::reap_or_keep("media", t, crate::stuck::JOIN_BOUND);
        }
    }
}

const VIDEO: u32 = 0xFFFF_FFFC; // MF_SOURCE_READER_FIRST_VIDEO_STREAM
const AUDIO: u32 = 0xFFFF_FFFD; // MF_SOURCE_READER_FIRST_AUDIO_STREAM
const ANY: u32 = 0xFFFF_FFFE; // MF_SOURCE_READER_ANY_STREAM

/// Counters for `FERROUS_CAPTURE_STATS=1` (read once when the source opens; off does no per-frame work).
#[derive(Default)]
struct Stats {
    /// Frames published as shared GPU frames (no readback).
    gpu_frames: u64,
    /// NV12 planes read back through `Map` (the CPU path).
    readbacks: u64,
    /// CPU planes produced while the GPU path was available because a consumer asked for pixels.
    fallbacks: u64,
    /// Frames dropped because every ring slot was still held by a consumer.
    dropped: u64,
    last_log: Option<Instant>,
}

/// One picture the decoder may not reuse yet: its sample (which owns the decoder surface), the video
/// processor input view made from that surface, and an event query that completes once the GPU has
/// finished reading it. The sample is released only after the query completes, so the decoder cannot
/// write a new frame into a surface that is still being converted.
struct Held {
    _sample: IMFSample,
    _input: ID3D11VideoProcessorInputView,
    query: ID3D11Query,
}

/// The GPU publication path: the decoder's NV12 picture is converted once into the next free shared
/// BGRA ring slot by the D3D11 video processor, then published with the ring's shared fence. The
/// compositor opens the slot directly; no plane is mapped or copied on the CPU.
struct GpuOut {
    ring: Ring,
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    size: (u32, u32),
    /// The output view for each ring slot, made once and reused (a ring rebuild makes a new `GpuOut`).
    out_views: Vec<Option<ID3D11VideoProcessorOutputView>>,
}

impl GpuOut {
    fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        fps: u32,
    ) -> anyhow::Result<Self> {
        let video: ID3D11VideoDevice = device
            .cast()
            .context("the D3D11 device has no video processing")?;
        let vctx: ID3D11VideoContext = ctx
            .cast()
            .context("the D3D11 context has no video processing")?;
        let rate = DXGI_RATIONAL {
            // The content rate only describes the stream; 0 (unknown canvas) becomes 30 rather than
            // claiming a 1 fps video.
            Numerator: if fps == 0 { 30 } else { fps },
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: rate,
            OutputWidth: w,
            OutputHeight: h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: every object is on this device, and the descriptions are locals that outlive the calls.
        unsafe {
            let enumerator = video
                .CreateVideoProcessorEnumerator(&desc)
                .context("the GPU has no video processor for NV12")?;
            let input = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12)?;
            let output = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)?;
            if input & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0
                || output & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0
            {
                bail!("the GPU video processor can't convert NV12 to BGRA");
            }
            let processor = video
                .CreateVideoProcessor(&enumerator, 0)
                .context("no GPU video processor")?;
            // BT.709 limited-range NV12 in, full-range opaque BGRA out: the same conversion the CPU
            // path makes (`VideoFrame::to_bgra`) and the compositor's NV12 shader approximates.
            let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x14 };
            let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x22 };
            vctx.VideoProcessorSetStreamColorSpace(&processor, 0, &stream_cs);
            vctx.VideoProcessorSetOutputColorSpace(&processor, &output_cs);
            vctx.VideoProcessorSetOutputAlphaFillMode(
                &processor,
                D3D11_VIDEO_PROCESSOR_ALPHA_FILL_MODE_OPAQUE,
                0,
            );
            vctx.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            vctx.VideoProcessorSetStreamOutputRate(
                &processor,
                0,
                D3D11_VIDEO_PROCESSOR_OUTPUT_RATE_NORMAL,
                false,
                None,
            );
            let rect = RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            vctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&rect));
            let ring = Ring::new(device, ctx, w, h).context("no shared GPU ring")?;
            Ok(Self {
                ring,
                video,
                vctx,
                enumerator,
                processor,
                size: (w, h),
                out_views: Vec::new(),
            })
        }
    }

    /// The output view for ring slot `i`, made on first use. The ring only hands out a slot when its
    /// previous frame is released, so a cached view never aliases a picture a consumer still holds.
    fn output_view(&mut self, i: usize) -> anyhow::Result<ID3D11VideoProcessorOutputView> {
        while self.out_views.len() <= i {
            self.out_views.push(None);
        }
        if let Some(view) = &self.out_views[i] {
            return Ok(view.clone());
        }
        let texture = self.ring.slot_texture(i);
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        // SAFETY: the slot is a BGRA8 render target on this device, in a format checked above.
        unsafe {
            self.video.CreateVideoProcessorOutputView(
                &texture,
                &self.enumerator,
                &desc,
                Some(&mut view),
            )?;
        }
        let view = view.ok_or_else(|| anyhow!("no video processor output view"))?;
        self.out_views[i] = Some(view.clone());
        Ok(view)
    }

    /// Converts `texture`'s `subresource` NV12 surface into the next free shared slot and publishes it.
    /// `None` when every slot is still held by a consumer: the frame is dropped without any GPU work.
    fn publish(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        sample: &IMFSample,
        texture: &ID3D11Texture2D,
        subresource: u32,
    ) -> anyhow::Result<Option<(VideoFrame, Held)>> {
        let Some(slot) = self.ring.acquire() else {
            return Ok(None);
        };
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: subresource,
                },
            },
        };
        let mut input = None;
        // SAFETY: `texture` is the decoder surface for this sample on this device; the decoder format
        // was checked to be NV12 before this call.
        unsafe {
            self.video.CreateVideoProcessorInputView(
                texture,
                &self.enumerator,
                &desc,
                Some(&mut input),
            )?;
        }
        let input = input.ok_or_else(|| anyhow!("no video processor input view"))?;
        let output = self.output_view(slot)?;
        let mut query = None;
        // SAFETY: a plain event query for this device; `query` receives it.
        unsafe {
            device.CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )?;
        }
        let query = query.ok_or_else(|| anyhow!("no GPU query"))?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: BOOL(1),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        // SAFETY: one enabled stream, one output view on the same device. The blit and the event query
        // are both submitted on this context; `publish_current` then signals the shared fence and
        // flushes, which orders all three for the consumer's GPU.
        let blt = unsafe {
            self.vctx
                .VideoProcessorBlt(&self.processor, &output, 0, std::slice::from_ref(&stream))
        };
        let input = unsafe { std::mem::ManuallyDrop::take(&mut stream.pInputSurface) };
        // SAFETY: a query on this context; it completes once the blit (if any) is done.
        unsafe { ctx.End(&query) };
        blt?;
        let input = input.ok_or_else(|| anyhow!("the video processor input view went missing"))?;
        let frame = self.ring.publish_current(slot, ctx)?;
        Ok(Some((
            frame,
            Held {
                _sample: sample.clone(),
                _input: input,
                query,
            },
        )))
    }
}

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
    /// Whether the video stream is selected in the reader. A hidden + audio-monitored source
    /// deselects it so Media Foundation stops decoding video while audio keeps flowing.
    video_selected: bool,
    size: (u32, u32),
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// The shared BGRA ring and the video processor, built on the first GPU frame.
    gpu: Option<GpuOut>,
    /// Set when the GPU path failed once: CPU planes from then on (the reason is logged once).
    gpu_failed: bool,
    /// Decoder samples the GPU may still be reading (see [`Held`]).
    held: VecDeque<Held>,
    stats: Stats,
    stats_on: bool,
}

fn ratio(attr: u64) -> (u32, u32) {
    ((attr >> 32) as u32, attr as u32)
}

impl Player {
    fn open(
        input: &str,
        hw_decode: bool,
        want_audio: bool,
        fps: u32,
        stats_on: bool,
    ) -> anyhow::Result<Self> {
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
                video_selected: true,
                size: (w & !1, h & !1),
                staging: None,
                gpu: None,
                gpu_failed: false,
                held: VecDeque::new(),
                stats: Stats {
                    last_log: stats_on.then(Instant::now),
                    ..Stats::default()
                },
                stats_on,
            })
        }
    }

    /// Plays until stopped (or, for a file that doesn't loop, until it ends; the last picture stays).
    fn run(
        mut self,
        looping: bool,
        publish: &Publish,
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
            // Video work follows visibility (AUDIT-CAPTURE finding 5). With neither video nor audio
            // wanted, stop reading: no decode, no copy, and the file clock pauses. An audio-monitored
            // hidden source keeps the audio stream selected and deselects video, so Media Foundation
            // stops decoding video rather than merely dropping its output.
            let want_video = publish.activity.video();
            let want_audio = publish.activity.audio() && self.audio_index.is_some();
            if !want_video && !want_audio {
                pacer.reset();
                if !stop.load(Ordering::Relaxed) {
                    let mut guard = wake.0.lock();
                    while !publish.activity.video()
                        && !(publish.activity.audio() && self.audio_index.is_some())
                        && !stop.load(Ordering::Relaxed)
                    {
                        if wake
                            .1
                            .wait_for(&mut guard, Duration::from_millis(50))
                            .timed_out()
                        {
                            break;
                        }
                    }
                }
                continue;
            }
            if want_video != self.video_selected {
                // A failed selection falls through to the video branch's gate below: audio keeps
                // flowing and video samples are dropped instead of published.
                if unsafe { self.reader.SetStreamSelection(VIDEO, want_video) }.is_ok() {
                    self.video_selected = want_video;
                }
                pacer.reset();
                video_done = false;
            }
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
                if audio_done && (video_done || !self.video_selected) {
                    if !looping {
                        // Finished: keep the last picture on screen (the hidden gate must not clear
                        // it), and sleep until the source is dropped.
                        publish.finished.store(true, Ordering::Relaxed);
                        wait_for_stop(stop, wake);
                        return Ok(());
                    }
                    unsafe {
                        let pos =
                            windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(0i64);
                        self.reader.SetCurrentPosition(&GUID::zeroed(), &pos)?;
                    }
                    publish.finished.store(false, Ordering::Relaxed);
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
                if !publish.activity.video() {
                    // The stream selection failed or the hide raced the read. The decoder already
                    // produced the sample; do no conversion, readback or publication.
                    continue;
                }
                if !pacer.due(Instant::now()) {
                    continue;
                }
                // The GPU path is used while the compositor takes shared frames; CPU planes are added
                // only while a consumer asks for them. A failed GPU path leaves the readback in place.
                let gpu_available =
                    self.device.is_some() && crate::gpu_capture() && !self.gpu_failed;
                let paths = paths_for(gpu_available, publish.cpu_wanted());
                let mut cpu_done = false;
                if paths.gpu {
                    match self.publish_gpu(&sample, publish) {
                        Ok(()) => {}
                        Err(e) => {
                            self.gpu_failed = true;
                            self.gpu = None;
                            *publish.latest_gpu.lock() = None;
                            log::warn!(
                                "media: GPU frames unavailable ({e:#}); using the CPU readback instead"
                            );
                            self.publish_cpu(&sample, publish)?;
                            cpu_done = true;
                        }
                    }
                }
                if paths.cpu && !cpu_done {
                    if gpu_available && self.stats_on {
                        self.stats.fallbacks += 1;
                    }
                    self.publish_cpu(&sample, publish)?;
                }
                self.reap();
                self.log_stats();
            }
        }
        Ok(())
    }

    /// Reads the sample's planes back to the CPU and publishes them as NV12 (the original path).
    fn publish_cpu(&mut self, sample: &IMFSample, publish: &Publish) -> anyhow::Result<()> {
        let spare = publish
            .latest
            .lock()
            .take()
            .and_then(|f| f.src_nv12)
            .and_then(|a| Arc::try_unwrap(a).ok())
            .unwrap_or_default();
        match unsafe { self.picture(sample, spare) } {
            Ok(Some(buf)) => {
                let (w, h) = self.size;
                *publish.latest.lock() = Some(VideoFrame::from_nv12(w, h, Arc::new(buf)));
                publish.note_picture(sample);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => Err(e.context("a picture couldn't be read")),
        }
    }

    /// Converts the sample's decoder surface on the GPU and publishes it as a shared frame. This is the
    /// steady-state path: no staging texture, no `Map`, no CPU plane copy.
    fn publish_gpu(&mut self, sample: &IMFSample, publish: &Publish) -> anyhow::Result<()> {
        let (Some(device), Some(ctx)) = (self.device.clone(), self.ctx.clone()) else {
            bail!("a GPU picture without a GPU device");
        };
        let buffer = unsafe { sample.GetBufferByIndex(0)? };
        // Not an `IMFDXGIBuffer`: the decoder kept the picture in memory (a software codec). The CPU
        // path handles it unchanged; this is the documented fallback.
        let dxgi = buffer
            .cast::<IMFDXGIBuffer>()
            .context("the decoder did not produce a GPU surface")?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: the buffer owns the resource; the returned reference is released with `tex`.
        unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)? };
        // SAFETY: `GetResource` returned an owned reference to an `ID3D11Texture2D`.
        let texture = unsafe { ID3D11Texture2D::from_raw(raw) };
        let subresource = unsafe { dxgi.GetSubresourceIndex()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `texture` is live for this call.
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = self.size;
        if desc.Format != DXGI_FORMAT_NV12
            || (desc.Width as usize) < w as usize
            || (desc.Height as usize) < h as usize
        {
            bail!(
                "the decoded picture ({}x{}, {:?}) can't be shared as {w}x{h} NV12",
                desc.Width,
                desc.Height,
                desc.Format
            );
        }
        if self.gpu.as_ref().is_none_or(|g| g.size != (w, h)) {
            self.gpu = Some(GpuOut::new(&device, &ctx, w, h, self.fps)?);
            log::info!(
                "media: publishing decoded pictures as shared GPU frames ({w}x{h}), no CPU readback"
            );
        }
        self.reap();
        let Some((frame, held)) = self.gpu.as_mut().expect("made above").publish(
            &device,
            &ctx,
            sample,
            &texture,
            subresource,
        )?
        else {
            // Every slot is still held downstream: drop this frame without doing any GPU work.
            if self.stats_on {
                self.stats.dropped += 1;
            }
            return Ok(());
        };
        if self.held.len() >= MAX_HELD {
            self.wait_for_held(&ctx)?;
        }
        self.held.push_back(held);
        *publish.latest_gpu.lock() = Some(frame);
        publish.gpu_live.store(true, Ordering::Relaxed);
        publish.note_picture(sample);
        if self.stats_on {
            self.stats.gpu_frames += 1;
        }
        Ok(())
    }

    /// Drops held decoder samples whose GPU read has finished (a non-blocking query).
    fn reap(&mut self) {
        let Some(ctx) = self.ctx.clone() else {
            self.held.clear();
            return;
        };
        while let Some(held) = self.held.front() {
            let mut done = BOOL(0);
            // SAFETY: the query belongs to this context; `done` is a correctly sized out-parameter.
            let got = unsafe {
                ctx.GetData(
                    &held.query,
                    Some(&mut done as *mut BOOL as *mut _),
                    std::mem::size_of::<BOOL>() as u32,
                    0,
                )
            };
            if got.is_ok() && done.as_bool() {
                self.held.pop_front();
            } else {
                break;
            }
        }
    }

    /// Waits (briefly) for the oldest held sample, so the decoder can't run more than [`MAX_HELD`]
    /// frames ahead of the compositor. A GPU that never finishes is a broken device: fail over.
    fn wait_for_held(&mut self, ctx: &ID3D11DeviceContext) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(50);
        loop {
            self.reap();
            if self.held.len() < MAX_HELD {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("the GPU has not finished reading a decoded picture");
            }
            // SAFETY: plain flush on this device's immediate context.
            unsafe { ctx.Flush() };
            thread::sleep(Duration::from_micros(200));
        }
    }

    /// Logs the counters every [`STATS_INTERVAL`] with `FERROUS_CAPTURE_STATS=1`.
    fn log_stats(&mut self) {
        if !self.stats_on {
            return;
        }
        let now = Instant::now();
        let Some(last) = self.stats.last_log else {
            self.stats.last_log = Some(now);
            return;
        };
        let elapsed = now.duration_since(last);
        if elapsed < STATS_INTERVAL {
            return;
        }
        self.stats.last_log = Some(now);
        let per = |n: u64| n as f64 / elapsed.as_secs_f64().max(0.001);
        let path = if self.stats.gpu_frames > 0 && self.stats.readbacks == 0 {
            "gpu"
        } else if self.stats.gpu_frames == 0 && self.stats.readbacks > 0 {
            "cpu"
        } else if self.stats.gpu_frames > 0 {
            "gpu+cpu"
        } else {
            "none"
        };
        log::info!(
            "media: {}x{} gpu_frames {:.0}/s, readbacks {:.0}/s, fallbacks {}, dropped {}, slots_in_use {}, path {path}",
            self.size.0,
            self.size.1,
            per(self.stats.gpu_frames),
            per(self.stats.readbacks),
            self.stats.fallbacks,
            self.stats.dropped,
            self.held.len(),
        );
        self.stats.gpu_frames = 0;
        self.stats.readbacks = 0;
        self.stats.fallbacks = 0;
        self.stats.dropped = 0;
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
            if self.stats_on {
                self.stats.readbacks += 1;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_path_is_the_steady_state_and_cpu_planes_are_added_on_request() {
        // GPU available, nobody wants pixels: exactly one GPU publish, no readback.
        assert_eq!(
            paths_for(true, false),
            Paths {
                gpu: true,
                cpu: false
            }
        );
        // A consumer the GPU path can't serve asked for pixels: keep the GPU frame fresh and add
        // the CPU planes (the fallback), rather than letting the shared frame go stale.
        assert_eq!(
            paths_for(true, true),
            Paths {
                gpu: true,
                cpu: true
            }
        );
        // No GPU path (hardware decoding off, no video processor, a failed share): CPU only.
        for wanted in [false, true] {
            assert_eq!(
                paths_for(false, wanted),
                Paths {
                    gpu: false,
                    cpu: true
                }
            );
        }
    }

    #[test]
    fn asking_for_a_cpu_frame_keeps_the_readback_warm() {
        let publish = Publish::new();
        assert!(!publish.cpu_wanted(), "nothing asked yet");
        publish.want_cpu();
        assert!(publish.cpu_wanted(), "the poll that just happened counts");
    }

    #[test]
    fn an_early_cpu_poll_does_not_warm_the_readback() {
        // The engine asks for a CPU frame before the first GPU frame is ready: not a real request.
        assert!(!stamps_cpu_wanted(true, false));
        // Once shared frames flow, a CPU poll is a real request (a filter, or a rejection).
        assert!(stamps_cpu_wanted(true, true));
        // With no GPU capture at all, every poll is the CPU path by definition.
        assert!(stamps_cpu_wanted(false, false));
        assert!(stamps_cpu_wanted(false, true));
    }

    /// Real-hardware probe: opens a clip through Media Foundation with hardware decoding and checks
    /// that a shared GPU frame with a fence is published and that no CPU planes are read back until a
    /// consumer asks for them. Ignored because it needs a GPU with a decoder and a real clip:
    ///
    /// ```text
    /// set FERROUS_TEST_MEDIA=C:\clips\4k60.mp4
    /// cargo test -p ferrous-capture hardware_media -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a Windows GPU and FERROUS_TEST_MEDIA=/path/to/a/hardware-decodable/clip"]
    fn hardware_media_publishes_a_shared_gpu_frame_without_a_readback() {
        use std::time::{Duration, Instant};

        let path = std::env::var("FERROUS_TEST_MEDIA")
            .expect("set FERROUS_TEST_MEDIA to a hardware-decodable clip");
        crate::set_gpu_capture(true);
        let mut source =
            MfMediaSource::start(&path, true, true, None, 60).expect("the clip opens in process");

        let wait = |get: &mut dyn FnMut() -> Option<VideoFrame>| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if let Some(frame) = get() {
                    return Some(frame);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        };

        let gpu = wait(&mut || source.latest_gpu_frame()).expect("a shared GPU frame is published");
        assert!(gpu.is_gpu_only(), "the frame lives on the GPU");
        assert!(gpu.data.is_empty(), "no CPU pixels in the GPU path");
        assert!(gpu.gpu.is_some());
        assert!(
            gpu.gpu.as_ref().is_some_and(|s| s.fence.is_some()),
            "published with a fence"
        );

        // The GPU path must not read planes back for nobody.
        assert!(
            source.latest_frame().is_none(),
            "an unpolled source must not produce CPU pictures"
        );

        // A CPU consumer still works: asking makes the readback start.
        let cpu =
            wait(&mut || source.latest_frame()).expect("the CPU fallback publishes a picture");
        assert!(!cpu.is_gpu_only());
        assert_eq!(cpu.data.len(), (cpu.width * cpu.height * 4) as usize);

        crate::set_gpu_capture(false);
    }

    /// Process CPU time (kernel + user, 100 ns units) for the measurement probe below.
    fn process_cpu() -> Duration {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: the pseudo-handle is always valid and all four out-parameters are writable.
        let ok = unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        }
        .is_ok();
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        if !ok {
            return Duration::ZERO;
        }
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }

    /// Measures process CPU for the GPU publication path against the CPU readback path on the same
    /// clip. Ignored: needs the same clip as the probe above and a few seconds of wall time.
    ///
    /// ```text
    /// set FERROUS_TEST_MEDIA=C:\clips\4k60.mp4
    /// cargo test -p ferrous-capture measure_media_cpu -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs FERROUS_TEST_MEDIA and runs for several seconds"]
    fn measure_media_cpu_paths() {
        use std::time::{Duration, Instant};

        let path = std::env::var("FERROUS_TEST_MEDIA")
            .expect("set FERROUS_TEST_MEDIA to a hardware-decodable clip");
        // gpu: shared frames, no readback. nv12-readback: the old GPU-compositor fallback (staging
        // Map, NV12 planes uploaded by the compositor). cpu-bgra: staging Map plus the CPU
        // NV12→BGRA conversion a CPU compositor or CPU filter asks for.
        for (label, gpu_capture, poll_gpu) in [
            ("gpu", true, true),
            ("nv12-readback", false, true),
            ("cpu-bgra", false, false),
        ] {
            crate::set_gpu_capture(gpu_capture);
            let mut source =
                MfMediaSource::start(&path, true, true, None, 60).expect("the clip opens");
            // Let the source settle and the decoder fill its pool.
            std::thread::sleep(Duration::from_secs(1));
            let cpu = process_cpu();
            let started = Instant::now();
            let mut frames = 0u64;
            let mut last = None;
            while started.elapsed() < Duration::from_secs(4) {
                let frame = if poll_gpu {
                    source.latest_gpu_frame()
                } else {
                    source.latest_frame()
                };
                let id = frame.as_ref().map(|f| match &f.gpu {
                    Some(s) => (s.id, s.seq),
                    None => (std::sync::Arc::as_ptr(f.identity()) as u64, 0),
                });
                if id.is_some() && id != last {
                    frames += 1;
                    last = id;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let used = process_cpu().saturating_sub(cpu);
            let elapsed = started.elapsed().as_secs_f64();
            let pct = used.as_secs_f64() / elapsed * 100.0;
            println!(
                "media probe {label}: {frames} frames in {elapsed:.1}s, process CPU {pct:.1}% ({used:?})"
            );
        }
        crate::set_gpu_capture(false);
    }
}

#[cfg(test)]
mod ffmpeg_gpu_gap_probe {
    //! Phase 0 of `docs/wip/ffmpeg-gpu/DESIGN.md` (B7, second half): the real, per-file probe for
    //! "which path does this file take and why" — the deterministic container-support reference
    //! table lives instead in `crates/ferrous-capture/tests/ffmpeg_gpu_gap_probe.rs`, which needs no
    //! access to this module's private items. This one lives here, like the other hardware-only
    //! tests above, because it calls `MfMediaSource::start` directly and this module isn't `pub`.
    use super::MfMediaSource;

    /// For every file in `FERROUS_TEST_MEDIA_DIR`, try to open it through Media Foundation and
    /// report whether it opened and, from the `Err`, why not. This is the one piece of Phase 0 that
    /// needs a Windows machine and real files — codec support inside an MF-capable container (HEVC,
    /// AV1-in-MP4 in particular) depends on which optional codec extensions are installed, which is
    /// a fact about this machine, not about the source code (see the module doc comment at the top
    /// of this file and `docs/wip/ffmpeg-gpu/REPORT.md`).
    ///
    /// ```text
    /// set FERROUS_TEST_MEDIA_DIR=C:\Users\you\Videos
    /// cargo test -p ferrous-capture --lib ffmpeg_gpu_gap_probe -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a Windows machine and FERROUS_TEST_MEDIA_DIR=<folder of real sample files>"]
    fn probe_real_media_reports_which_path_is_chosen() {
        let dir = std::env::var("FERROUS_TEST_MEDIA_DIR")
            .expect("set FERROUS_TEST_MEDIA_DIR to a folder of sample media files");
        let entries =
            std::fs::read_dir(&dir).expect("FERROUS_TEST_MEDIA_DIR must be a real folder");

        println!("{:<40} {:<6} {:<5} path_chosen", "file", "ext", "opens");
        let mut any = false;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            any = true;
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let input = path.to_string_lossy().to_string();
            // hw_decode=true, no audio sink, 60 fps canvas: the brief's "typical streamer media
            // folder" case with hardware decoding on, the configuration this task cares about.
            let result = MfMediaSource::start(&input, false, true, None, 60);
            let (opens, detail) = match &result {
                Ok(_) => ("yes", String::new()),
                Err(e) => ("no", format!("{e:#}")),
            };
            let chosen = if opens == "yes" {
                "mfmedia (GPU)"
            } else {
                "ffsource (CPU)"
            };
            println!(
                "{:<40} {:<6} {:<5} {chosen}  {detail}",
                path.file_name().unwrap().to_string_lossy(),
                ext,
                opens,
            );
        }
        assert!(any, "FERROUS_TEST_MEDIA_DIR had no files to probe");
    }
}
