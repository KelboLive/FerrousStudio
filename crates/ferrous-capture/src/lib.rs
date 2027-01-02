//! Video sources.
//!
//! Every source exposes its most recent frame; the engine samples sources on
//! its own clock, so capture rate and output rate are independent (as in OBS).

pub mod activity;
#[cfg(windows)]
mod appaudio;
mod basic;
pub mod browser;
#[cfg(windows)]
mod cursor;
#[cfg(windows)]
mod dxgi;
pub mod ffsource;
#[cfg(windows)]
mod gpu_ring;
#[cfg(windows)]
mod hdr;
pub mod obs;
mod pool;
pub mod resolve;
#[cfg(windows)]
mod screen;
pub mod stuck;
pub mod text;
#[cfg(windows)]
mod wait_timer;
#[cfg(windows)]
pub mod webview_host;
#[cfg(windows)]
mod wgc;
#[cfg(windows)]
pub use wgc::{close_report, open_report, CloseReport, OpenReport};

use std::path::PathBuf;
use std::sync::Arc;

use ferrous_core::{DisplayId, SourceConfig, VideoFrame, WindowId};

pub use activity::{ActivityGate, SourceActivity};
pub use basic::{ColorSource, ImageSource, TestPatternSource};
#[cfg(windows)]
pub use cursor::{CursorImage, CursorOverlay};
#[cfg(windows)]
mod gpu_convert;
#[cfg(windows)]
mod mfcam;
#[cfg(windows)]
mod mfmedia;
pub use ffsource::{list_audio_devices, list_video_devices, FfmpegSource};

/// Video and audio from another Ferrous (Ferrous Link). Reconnects by itself.
pub struct LinkSource(ferrous_link::LinkReceiver);

impl LinkSource {
    /// The receiver's connection-quality window (arrival jitter, missing slots, reorders, late
    /// pictures and decode percentiles over the last 300 frames). Forwards to
    /// [`ferrous_link::LinkReceiver::quality`]; see `ferrous_link::quality`.
    ///
    /// Cheap enough for a timer or a stats dock, not for a per-frame call: it copies and sorts the
    /// window.
    pub fn quality(&self) -> ferrous_link::LinkQuality {
        self.0.quality()
    }

    /// Forgets the receiver's quality window (a user asking for fresh numbers). The lifetime frame
    /// counters and the advertised frame rate stay; the next session resets it anyway.
    pub fn reset_quality(&self) {
        self.0.stats.reset_quality();
    }
}

impl Source for LinkSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        self.0.latest_frame()
    }

    /// A hardware-codec link's picture as NV12 planes, for the GPU compositor to convert (see
    /// [`ferrous_core::VideoFrame::src_nv12`]); `None` for the other link codecs.
    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        self.0.latest_nv12_frame()
    }

    fn begin_frame(&mut self) {
        self.0.next_turn();
    }

    fn poll(&mut self) {
        self.0.watched();
    }

    /// Changes when the picture to show does, which is some milliseconds after it arrived. An unchanged
    /// or stalled Link lets the scene rest.
    fn frame_serial(&self) -> Option<u64> {
        Some(self.0.turns())
    }

    /// Lets the engine publish this receiver's stats so the shell can read the quality window while
    /// the source itself lives on the render thread (see [`Source::link_receiver_stats`]).
    fn link_receiver_stats(&self) -> Option<Arc<ferrous_link::ReceiverStats>> {
        Some(self.0.stats.clone())
    }
}

/// A video source implemented by a plugin DLL.
pub struct PluginSource(ferrous_plugins::Instance);

impl Source for PluginSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        self.0.render_source()
    }
}

/// Receives a source's own audio as interleaved 48 kHz stereo f32.
pub type AudioSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// Something a source wants the user to know (a helper process crashed and is restarting, …).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceNotice {
    Info(String),
    Error(String),
}

/// Where a source posts its [`SourceNotice`]s. The engine turns them into `EngineEvent`s.
pub type NoticeSink = Arc<dyn Fn(SourceNotice) + Send + Sync>;

/// What a source may need from the outside world.
#[derive(Clone)]
pub struct SourceContext {
    pub ffmpeg: PathBuf,
    pub audio: Option<AudioSink>,
    /// The scene item this source is for (0 if none).
    pub item_id: u64,
    /// The canvas frame rate (0 if unknown): capture needn't run faster.
    pub fps: u32,
    /// Where to report recoverable trouble (a restarted plugin host, for instance). Optional: a
    /// source works the same without one.
    pub notice: Option<NoticeSink>,
}

static GPU_CAPTURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns GPU-resident capture on for sources created from now on (Windows display, window and game
/// capture; off by default). Harmless elsewhere.
pub fn set_gpu_capture(on: bool) {
    GPU_CAPTURE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether GPU-resident capture is currently on (see [`set_gpu_capture`]). Off by default.
pub fn gpu_capture() -> bool {
    GPU_CAPTURE.load(std::sync::atomic::Ordering::Relaxed)
}

/// A playback request for a media source (pause, seek, restart).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaControl {
    /// Pause if playing, resume if paused.
    TogglePause,
    /// Jump to this position from the start of the file.
    Seek(std::time::Duration),
    /// Jump back to the start and play.
    Restart,
}

/// Where a media source is in its file, for the properties controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaState {
    /// Position from the start of the file.
    pub position: std::time::Duration,
    /// Total length, when the source knows it.
    pub duration: Option<std::time::Duration>,
    /// Paused by the user (not merely hidden).
    pub paused: bool,
}

/// A picture (and optionally audio) source the engine can poll.
pub trait Source: Send {
    /// Latest frame, or `None` if nothing has arrived yet.
    fn latest_frame(&mut self) -> Option<VideoFrame>;
    /// Latest frame as a shared GPU texture (see [`ferrous_core::SharedFrame`]), for sources that can
    /// hand one over. Asking for it instead of [`Source::latest_frame`] is what saves the CPU copy.
    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        None
    }
    /// A monotonic count of pictures the source has actually produced, when it can tell cheaply.
    ///
    /// The engine compares it per frame and skips the compose while every source's count is
    /// unchanged. `None` means "cannot tell" and is treated as always-changing, so a source that
    /// does not know can never freeze the preview. A source whose picture is fixed (colour, image,
    /// text) returns a constant; DXGI returns a count that advances only on a real desktop present,
    /// not on pointer-only frames.
    fn frame_serial(&self) -> Option<u64> {
        None
    }
    /// A frame begins. Called once per frame for a source on screen, before anything asks for its
    /// picture: every canvas drawn in this frame then gets the same one.
    fn begin_frame(&mut self) {}
    /// The engine is showing this source and only holds back because its picture has not changed.
    ///
    /// Called instead of [`Source::latest_frame`] on the frames a still scene skips. A source that
    /// rests when nobody samples it, or that does its own housekeeping while being sampled (a game
    /// capture looking for the game), must treat this as being sampled.
    fn poll(&mut self) {}
    /// False once the source has died (e.g. captured window closed); the
    /// engine will try to recreate it.
    fn is_alive(&self) -> bool {
        true
    }
    /// A line about this source for the UI (shown like an error), or `None` when all is well. A source
    /// that recovers by itself (a restarted plugin host) reports its attempt count here instead of
    /// dying, so the engine keeps it and the user sees what is happening.
    fn status(&self) -> Option<String> {
        None
    }
    /// Retries a source that gave up on its own (e.g. a plugin host that failed five times) without
    /// recreating it. Returns true if the source took the request.
    fn retry(&mut self) -> bool {
        false
    }
    /// Helper processes this source runs (for per-source CPU/GPU accounting).
    fn pids(&self) -> Vec<u32> {
        Vec::new()
    }
    /// The cursor to draw over this source's latest frame, when the source does not bake it in.
    ///
    /// DXGI desktop duplication returns the composed desktop without the pointer, so it hands the
    /// compositor a small BGRA image and a position here (updated on pointer-only ticks, when no new
    /// desktop image arrives). WGC bakes the cursor into its frames and returns `None`.
    #[cfg(windows)]
    fn cursor_overlay(&self) -> Option<CursorOverlay> {
        None
    }
    /// The live Ferrous Link receiver behind this source, when it is a
    /// [`SourceConfig::LinkReceiver`]: the receiver's own stats, including the connection-quality
    /// window ([`ferrous_link::ReceiverStats::quality_snapshot`]).
    ///
    /// The engine publishes this handle while the source runs, so the shell can read the quality
    /// without owning the source (which only the render thread may touch). `None` for every other
    /// source.
    fn link_receiver_stats(&self) -> Option<Arc<ferrous_link::ReceiverStats>> {
        None
    }
    /// Applies changed settings in place (no restart). Returns false if the
    /// source must be recreated instead.
    fn update(&mut self, _config: &SourceConfig) -> bool {
        false
    }
    /// Tells the source what the engine currently needs (see [`SourceActivity`]).
    ///
    /// Called on the render thread when visibility or audio monitoring changes, not per frame.
    /// Implementations only set flags and wake their own threads; they must not join a thread,
    /// close a device or otherwise block. The default keeps the previous behaviour for sources
    /// whose video and audio cannot be separated (plugins, Link, OBS's host transport).
    fn set_activity(&mut self, _activity: SourceActivity) {}
    /// Handles a playback request for a media source. Returns false when the source does not
    /// play media files. Implementations only queue the request and wake their own thread;
    /// the actual seek or pause happens on the playback thread.
    fn media_control(&mut self, _control: MediaControl) -> bool {
        false
    }
    /// Where a media source is in its file, when it can tell. `None` for non-media sources.
    fn media_state(&self) -> Option<MediaState> {
        None
    }
}

/// Build the source described by `config`, sharing resources through `ctx`.
///
/// Also reaps any capture threads that outlived their bound (a hung driver): every new source is a
/// chance to clean them up, since this is the only process-wide trigger that exists without an
/// engine timer (see `stuck::reap_stuck_captures`).
pub fn create_source(
    config: &SourceConfig,
    ctx: &SourceContext,
) -> anyhow::Result<Box<dyn Source>> {
    // A capture thread that outlived its bound (a hung driver) is kept in `stuck`; every new source
    // is a chance to reap the ones that have ended since. This is the only process-wide trigger that
    // exists without an engine timer (see `stuck::reap_stuck_captures`).
    let _ = stuck::reap_stuck_captures();
    Ok(match config {
        SourceConfig::Text {
            text,
            from_file,
            font,
            size,
            bgra,
            outline,
            background,
            align,
            wrap_width,
        } => Box::new(text::TextSource::new(
            text,
            from_file.clone(),
            font,
            text::TextStyleConfig {
                size: *size,
                bgra: *bgra,
                outline: *outline,
                background: *background,
                align: *align,
                wrap_width: *wrap_width,
            },
        )?),
        SourceConfig::Clock {
            mode,
            duration_secs,
            use_24h,
            font,
            size,
            bgra,
            outline,
            background,
            align,
            wrap_width,
        } => Box::new(text::ClockSource::new(
            *mode,
            *duration_secs,
            *use_24h,
            font,
            text::TextStyleConfig {
                size: *size,
                bgra: *bgra,
                outline: *outline,
                background: *background,
                align: *align,
                wrap_width: *wrap_width,
            },
        )?),
        SourceConfig::Browser {
            url,
            width,
            height,
            fps,
            css,
            // `auto_size` only changes how many pixels are captured; a plain source (no engine
            // capture handle) always captures its full viewport.
            gpu_path,
            ..
        } => Box::new(
            browser::BrowserSource::start(
                url,
                *width,
                *height,
                if ctx.fps > 0 {
                    (*fps).min(ctx.fps)
                } else {
                    *fps
                },
                css,
                *gpu_path,
            )?
            .on_canvas(ctx.fps),
        ),
        SourceConfig::LinkReceiver { sender, pin } => {
            let sink: Option<ferrous_link::receiver::AudioSink> = ctx.audio.clone().map(|a| {
                let f: ferrous_link::receiver::AudioSink = a;
                f
            });
            Box::new(LinkSource(ferrous_link::LinkReceiver::start(
                sender,
                pin,
                ctx.ffmpeg.clone(),
                sink,
            )))
        }
        SourceConfig::ObsPlugin {
            type_id, settings, ..
        } => Box::new(obs::ObsPluginSource::start(
            type_id,
            settings,
            ctx.audio.clone(),
            ctx.item_id,
            ctx.notice.clone(),
        )?),
        SourceConfig::Plugin { plugin, settings } => Box::new(PluginSource(
            ferrous_plugins::Instance::new(plugin, settings, ferrous_plugins::Kind::VideoSource)?,
        )),
        // Nested scenes are composed by the engine, not created here.
        SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group => {
            anyhow::bail!("scene, clone and group items are composed by the engine")
        }
        SourceConfig::Media {
            input,
            looping,
            hw_decode,
        } => {
            if input.trim().is_empty() {
                anyhow::bail!("no media file selected");
            }
            // Played in this process when Windows can (no helper process, hardware decoding straight to the
            // compositor's NV12 path); FFmpeg when it can't, or when FERROUS_FFMPEG_MEDIA is set.
            #[cfg(windows)]
            if std::env::var_os("FERROUS_FFMPEG_MEDIA").is_none()
                && !ffsource::needs_ffmpeg_for_alpha(&ctx.ffmpeg, input)
            {
                match mfmedia::MfMediaSource::start(
                    input,
                    *looping,
                    *hw_decode,
                    ctx.audio.clone(),
                    ctx.fps,
                ) {
                    Ok(s) => return Ok(Box::new(s)),
                    Err(e) => log::info!(
                        "media '{input}': in-process playback unavailable ({e:#}); using FFmpeg"
                    ),
                }
            }
            Box::new(FfmpegSource::start(
                &ctx.ffmpeg,
                ffsource::Input::Media {
                    input,
                    looping: *looping,
                    hw_decode: *hw_decode,
                    fps: ctx.fps,
                    source_fps: None,
                },
                ctx.audio.clone(),
            )?)
        }
        #[cfg(windows)]
        SourceConfig::ApplicationAudio { process } => {
            let sink = ctx
                .audio
                .clone()
                .ok_or_else(|| anyhow::anyhow!("no audio mixer"))?;
            Box::new(appaudio::AppAudioSource::start(process, sink)?)
        }
        #[cfg(not(windows))]
        SourceConfig::ApplicationAudio { .. } => {
            anyhow::bail!("application audio capture is only available on Windows")
        }
        SourceConfig::VideoDevice {
            device,
            device_path,
            resolution,
            fps,
            audio_device,
        } => {
            let device_path = device_path.as_deref().filter(|p| !p.trim().is_empty());
            if device.trim().is_empty() && device_path.is_none() {
                anyhow::bail!("no device selected");
            }
            // A stored symbolic link is resolved by Media Foundation. A link that misses is a
            // refusal, never a fall-through to the friendly name: FFmpeg (and the name tier) would
            // open whatever camera carries that name now, which is the silent retarget.
            let mut ffmpeg_device = device.clone();
            #[cfg(windows)]
            if let Some(path) = device_path {
                ffmpeg_device = mfcam::friendly_name_of_path(path)?.ok_or_else(|| {
                    anyhow::anyhow!("device not found: camera \"{device}\" (path {path})")
                })?;
            }
            #[cfg(not(windows))]
            if let Some(path) = device_path {
                anyhow::bail!("device not found: camera \"{device}\" (path {path})");
            }
            // A webcam without audio of its own can be read in this process (no helper process, no CPU colour
            // conversion). FFmpeg is the fallback when this can't start, or when FERROUS_FFMPEG_CAMERA is set.
            #[cfg(windows)]
            if audio_device.is_none() && std::env::var_os("FERROUS_FFMPEG_CAMERA").is_none() {
                match mfcam::MfCamSource::start(device, device_path, *resolution, *fps, ctx.fps) {
                    Ok(s) => return Ok(Box::new(s)),
                    // The link resolved above, so the device is present: FFmpeg gets its current
                    // friendly name, still the same physical camera.
                    Err(e) => log::warn!(
                        "camera '{device}': in-process capture failed ({e:#}); using FFmpeg"
                    ),
                }
            }
            Box::new(FfmpegSource::start(
                &ctx.ffmpeg,
                ffsource::Input::Device {
                    device: &ffmpeg_device,
                    resolution: *resolution,
                    fps: *fps,
                    canvas_fps: ctx.fps,
                    audio_device: audio_device.as_deref(),
                },
                ctx.audio.clone(),
            )?)
        }
        SourceConfig::Color {
            bgra,
            width,
            height,
        } => Box::new(ColorSource::new(*width, *height, *bgra)),
        SourceConfig::Image { path } => Box::new(ImageSource::open(path)?),
        SourceConfig::TestPattern { width, height } => {
            Box::new(TestPatternSource::new(*width, *height))
        }
        #[cfg(windows)]
        SourceConfig::DisplayCapture {
            monitor_index,
            display_id,
            capture_cursor,
            max_fps,
        } => Box::new(wgc::WgcSource::monitor(
            *monitor_index,
            display_id.as_ref(),
            *capture_cursor,
            ctx.fps,
            *max_fps,
        )?),
        #[cfg(windows)]
        SourceConfig::DxgiDisplayCapture {
            monitor_index,
            display_id,
            capture_cursor,
            max_fps,
        } => Box::new(dxgi::DxgiDisplaySource::monitor(
            *monitor_index,
            display_id.clone(),
            *capture_cursor,
            ctx.fps,
            *max_fps,
        )?),
        #[cfg(windows)]
        SourceConfig::WindowCapture {
            title_contains,
            window_id,
            capture_cursor,
            max_fps,
        } => Box::new(wgc::WgcSource::window(
            title_contains,
            window_id.as_ref(),
            *capture_cursor,
            ctx.fps,
            *max_fps,
        )?),
        #[cfg(windows)]
        SourceConfig::GameCapture {
            program,
            capture_cursor,
            capture_audio,
            max_fps,
        } => Box::new(wgc::GameSource::new(
            program,
            *capture_cursor,
            ctx.fps,
            *max_fps,
            capture_audio.then(|| ctx.audio.clone()).flatten(),
        )),
        #[cfg(not(windows))]
        SourceConfig::DisplayCapture { .. }
        | SourceConfig::DxgiDisplayCapture { .. }
        | SourceConfig::WindowCapture { .. }
        | SourceConfig::GameCapture { .. } => {
            anyhow::bail!("screen and window capture are only available on Windows")
        }
    })
}

/// One display, as the capture path and the shell see it.
///
/// `index` is the value `SourceConfig::DisplayCapture`/`DxgiDisplayCapture` stores in
/// `monitor_index` (it follows the same `wgc::list_monitors` order as the capture path).
/// `index` is positional and must not be treated as an identity: a saved source stores the id
/// [`MonitorInfo::display_id`] returns. `id`/`device_name` (`\\.\DISPLAY1`) are the GDI names and
/// are the weakest tier of that id; `name` is the user-facing monitor name when Windows reports
/// one.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub index: usize,
    /// Stable id: the Windows device name (for example `\\.\DISPLAY1`).
    pub id: String,
    /// User-facing name (for example `DELL U2720Q`); falls back to the device name.
    pub name: String,
    /// The GDI device name, the same value as `id`.
    pub device_name: String,
    /// Desktop coordinates of the top-left corner, in physical pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Effective DPI (96 = 100%).
    pub dpi: u32,
    pub primary: bool,
    /// Current refresh rate in Hz, or 0 when Windows does not report one.
    pub refresh_hz: u32,
}

/// One top-level window that can be captured by Windows Graphics Capture.
#[derive(Clone, Debug)]
pub struct WindowInfo {
    /// The `HWND` as an integer; the shell formats it as a string.
    pub hwnd: u64,
    pub title: String,
    /// The window class (`Chrome_WidgetWin_1`, `Notepad`, …).
    pub class: String,
    /// Image name of the owning process (for example `Code.exe`); empty when Windows refuses it.
    pub process: String,
    pub process_id: u32,
    /// True when WGC can take this window. [`list_capture_windows`] only returns these.
    pub capturable: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// One video capture device (webcam or capture card) as the engine's media path names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    /// The value `SourceConfig::VideoDevice::device` holds: the device's friendly name. A legacy
    /// address only; a new pick stores [`CameraInfo::device_path`] beside it.
    pub id: String,
    pub name: String,
    /// Media Foundation's symbolic link for the device instance. This is the stable address a
    /// saved camera stores: it follows a friendly-name rename, and two identical cameras (which
    /// share a name) still resolve individually. `None` when the device reports no link.
    pub device_path: Option<String>,
}

impl CameraInfo {
    /// A video-device source that stores both the stable path and the friendly-name mirror.
    pub fn camera_source(&self) -> SourceConfig {
        SourceConfig::VideoDevice {
            device: self.id.clone(),
            device_path: self.device_path.clone(),
            resolution: None,
            fps: None,
            audio_device: None,
        }
    }
}

impl MonitorInfo {
    /// The strongest identity Windows can give this display (design §2.1): the monitor's own
    /// device-interface path, the adapter LUID + target id of the output, and `\\.\DISPLAYn`.
    ///
    /// Queries the display configuration; call it from a worker thread, as the enumerations are.
    /// When the query does not know the display (virtual/RDP, or a failed query) only the GDI name
    /// is available — the weakest tier, but still resolvable.
    pub fn display_id(&self) -> DisplayId {
        let target = display_targets()
            .into_iter()
            .find(|t| t.device_name.eq_ignore_ascii_case(&self.device_name));
        match target {
            Some(target) => DisplayId {
                path: target.path,
                adapter_luid: target.adapter_luid,
                target_id: target.target_id,
                device_name: Some(self.device_name.clone()),
            },
            None => DisplayId {
                device_name: Some(self.device_name.clone()),
                ..Default::default()
            },
        }
    }

    /// A display-capture source that stores both the stable id and the legacy index mirror.
    pub fn display_source(&self) -> SourceConfig {
        SourceConfig::DisplayCapture {
            monitor_index: self.index,
            display_id: Some(self.display_id()),
            capture_cursor: true,
            max_fps: 0,
        }
    }

    /// The DXGI variant of [`MonitorInfo::display_source`].
    pub fn dxgi_display_source(&self) -> SourceConfig {
        SourceConfig::DxgiDisplayCapture {
            monitor_index: self.index,
            display_id: Some(self.display_id()),
            capture_cursor: true,
            max_fps: 0,
        }
    }
}

impl WindowInfo {
    /// The identity a saved window source stores: the handle, the class and process that validate
    /// it against handle reuse, and the exact title for disambiguation (design §2.1, §5.1).
    pub fn window_id(&self) -> WindowId {
        WindowId {
            hwnd: Some(self.hwnd),
            class: non_empty(self.class.clone()),
            process: non_empty(self.process.clone()),
            // A generation marker; the enumeration does not read the process creation time today,
            // so a pick leaves it empty and resolution compares what both sides have.
            process_started: None,
            title: non_empty(self.title.clone()),
        }
    }

    /// A window-capture source that stores both the stable id and the title mirror.
    pub fn window_source(&self) -> SourceConfig {
        SourceConfig::WindowCapture {
            title_contains: self.title.clone(),
            window_id: Some(self.window_id()),
            capture_cursor: true,
            max_fps: 0,
        }
    }
}

fn non_empty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

/// One active display output's identity, from Windows' display configuration. Kept separate from
/// [`MonitorInfo`] so a caller that needs the raw tiers (a picker, the scene doctor) can compare
/// them without a second query per monitor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayTarget {
    /// `\\.\DISPLAYn`, the GDI source name assigned to this output.
    pub device_name: String,
    /// `DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath`, when Windows reports one.
    pub path: Option<String>,
    /// The output adapter's `LUID`, as `(HighPart << 32) | LowPart`.
    pub adapter_luid: Option<i64>,
    /// `DISPLAYCONFIG_PATH_TARGET_INFO.id`.
    pub target_id: Option<u32>,
}

/// The cap `ferrous_capture_windows_json` applies to its window list (400). `list_capture_windows`
/// itself takes an explicit limit.
pub const MAX_CAPTURE_WINDOWS: usize = 400;

/// The monitors available for display capture. Empty where the platform has no display enumeration.
pub fn list_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        wgc::list_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Every active display output as Windows' display configuration describes it (path, adapter LUID
/// + target id, GDI name). Empty where the platform has no display configuration to query.
///
/// One `QueryDisplayConfig` per call; enumerating displays is worker-thread work.
pub fn display_targets() -> Vec<DisplayTarget> {
    #[cfg(windows)]
    {
        hdr::display_targets()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Process names of applications with windows, for Application Audio.
pub fn list_audio_apps() -> Vec<String> {
    let mut v: Vec<String> = list_windows()
        .into_iter()
        .map(|w| w.process)
        .filter(|p| !p.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The top-level windows available for window capture. Empty where the platform has no window
/// enumeration.
pub fn list_windows() -> Vec<WindowInfo> {
    #[cfg(windows)]
    {
        wgc::list_windows()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Top-level windows Windows Graphics Capture can take, most recently used first, capped at
/// `limit`. Returns `(windows, truncated)`; `truncated` is true when more capturable windows
/// existed than were returned. Cloaked (virtual-desktop/other-session), tool, minimized and
/// zero-area windows are skipped, as are windows without a title.
pub fn list_capture_windows(limit: usize) -> (Vec<WindowInfo>, bool) {
    #[cfg(windows)]
    {
        wgc::list_capture_windows(limit)
    }
    #[cfg(not(windows))]
    {
        let _ = limit;
        (Vec::new(), false)
    }
}

/// Video capture devices: Media Foundation friendly names on Windows, none elsewhere.
pub fn list_cameras() -> Vec<CameraInfo> {
    #[cfg(windows)]
    {
        mfcam::list_cameras()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Tests that create a D3D11 device or start Media Foundation (both spawn driver/platform threads
/// that outlive the call) take this lock, and so do the tests that count the process's threads: the
/// count is process-wide, so a GPU test running alongside the count would look like a leak.
#[cfg(test)]
pub(crate) mod gpu_test_lock {
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    /// Serialises GPU tests with the thread-count tests (a panic in an earlier holder is ignored).
    pub(crate) fn serial() -> MutexGuard<'static, ()> {
        lock().lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_pick_stores_both_the_id_and_the_index_mirror() {
        let monitor = MonitorInfo {
            index: 1,
            id: r"\\.\DISPLAY2".into(),
            name: "DELL U2720Q".into(),
            device_name: r"\\.\DISPLAY2".into(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            dpi: 96,
            primary: false,
            refresh_hz: 60,
        };
        let source = monitor.display_source();
        match source {
            SourceConfig::DisplayCapture {
                monitor_index,
                display_id,
                ..
            } => {
                assert_eq!(monitor_index, 1, "the legacy mirror is the pick's index");
                let id = display_id.expect("a pick writes the stable id");
                assert_eq!(id.device_name.as_deref(), Some(r"\\.\DISPLAY2"));
                assert!(!id.is_empty());
            }
            other => panic!("wrong kind: {other:?}"),
        }
        match monitor.dxgi_display_source() {
            SourceConfig::DxgiDisplayCapture {
                monitor_index,
                display_id,
                ..
            } => {
                assert_eq!(monitor_index, 1);
                assert!(display_id.is_some());
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    #[test]
    fn a_window_pick_stores_both_the_id_and_the_title_mirror() {
        let window = WindowInfo {
            hwnd: 0x1A2B3C,
            title: "Untitled - Notepad".into(),
            class: "Notepad".into(),
            process: "notepad.exe".into(),
            process_id: 4242,
            capturable: true,
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        match window.window_source() {
            SourceConfig::WindowCapture {
                title_contains,
                window_id,
                ..
            } => {
                assert_eq!(title_contains, "Untitled - Notepad");
                let id = window_id.expect("a pick writes the stable id");
                assert_eq!(id.hwnd, Some(0x1A2B3C));
                assert_eq!(id.class.as_deref(), Some("Notepad"));
                assert_eq!(id.process.as_deref(), Some("notepad.exe"));
                assert_eq!(id.title.as_deref(), Some("Untitled - Notepad"));
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    #[test]
    fn a_camera_pick_stores_both_the_path_and_the_name_mirror() {
        let camera = CameraInfo {
            id: "Logitech BRIO".into(),
            name: "Logitech BRIO".into(),
            device_path: Some(r"\\?\usb#vid_046d&pid_085e#1".into()),
        };
        match camera.camera_source() {
            SourceConfig::VideoDevice {
                device,
                device_path,
                ..
            } => {
                assert_eq!(device, "Logitech BRIO");
                assert_eq!(device_path.as_deref(), Some(r"\\?\usb#vid_046d&pid_085e#1"));
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    #[test]
    fn the_capture_window_list_is_bounded_and_reports_truncation() {
        #[cfg(windows)]
        {
            let (all, _) = list_capture_windows(MAX_CAPTURE_WINDOWS);
            if all.len() < 2 {
                // A headless session may have fewer windows; the bound itself is still correct.
                return;
            }
            let (one, truncated) = list_capture_windows(1);
            assert_eq!(one.len(), 1);
            assert!(truncated, "more windows existed than the limit allowed");
            let (none, truncated) = list_capture_windows(0);
            assert!(none.is_empty());
            assert!(truncated);
            // Nothing about the returned entries is invented: each has an HWND and a real rect.
            for window in one {
                assert_ne!(window.hwnd, 0);
                assert!(!window.title.trim().is_empty());
                assert!(window.width > 0 && window.height > 0);
            }
        }
    }
}
