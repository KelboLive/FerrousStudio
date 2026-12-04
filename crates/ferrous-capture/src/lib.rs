//! Video sources.
//!
//! Every source exposes its most recent frame; the engine samples sources on
//! its own clock, so capture rate and output rate are independent (as in OBS).

#[cfg(windows)]
mod appaudio;
mod basic;
pub mod browser;
#[cfg(windows)]
mod cursor;
mod dxgi;
pub mod ffsource;
#[cfg(windows)]
mod gpu_ring;
#[cfg(windows)]
mod hdr;
pub mod obs;
pub mod text;
#[cfg(windows)]
mod wgc;

use std::path::PathBuf;
use std::sync::Arc;

use ferrous_core::{SourceConfig, VideoFrame};

pub use basic::{ColorSource, ImageSource, TestPatternSource};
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

pub fn gpu_capture() -> bool {
    GPU_CAPTURE.load(std::sync::atomic::Ordering::Relaxed)
}

pub trait Source: Send {
    /// Latest frame, or `None` if nothing has arrived yet.
    fn latest_frame(&mut self) -> Option<VideoFrame>;
    /// Latest frame as a shared GPU texture (see [`ferrous_core::SharedFrame`]), for sources that can
    /// hand one over. Asking for it instead of [`Source::latest_frame`] is what saves the CPU copy.
    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        None
    }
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
}

pub fn create_source(
    config: &SourceConfig,
    ctx: &SourceContext,
) -> anyhow::Result<Box<dyn Source>> {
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
        SourceConfig::Browser {
            url,
            width,
            height,
            fps,
            css,
        } => Box::new(browser::BrowserSource::start(
            url,
            *width,
            *height,
            if ctx.fps > 0 {
                (*fps).min(ctx.fps)
            } else {
                *fps
            },
            css,
        )?),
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
        SourceConfig::Scene { .. } | SourceConfig::Clone { .. } => {
            anyhow::bail!("scene and clone sources are rendered by the engine")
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
            if std::env::var_os("FERROUS_FFMPEG_MEDIA").is_none() {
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
            resolution,
            fps,
            audio_device,
        } => {
            if device.trim().is_empty() {
                anyhow::bail!("no device selected");
            }
            // A webcam without audio of its own can be read in this process (no helper process, no CPU colour
            // conversion). FFmpeg is the fallback when this can't start, or when FERROUS_FFMPEG_CAMERA is set.
            #[cfg(windows)]
            if audio_device.is_none() && std::env::var_os("FERROUS_FFMPEG_CAMERA").is_none() {
                match mfcam::MfCamSource::start(device, *resolution, *fps, ctx.fps) {
                    Ok(s) => return Ok(Box::new(s)),
                    Err(e) => log::warn!(
                        "camera '{device}': in-process capture failed ({e:#}); using FFmpeg"
                    ),
                }
            }
            Box::new(FfmpegSource::start(
                &ctx.ffmpeg,
                ffsource::Input::Device {
                    device,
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
            capture_cursor,
            max_fps,
        } => Box::new(wgc::WgcSource::monitor(
            *monitor_index,
            *capture_cursor,
            ctx.fps,
            *max_fps,
        )?),
        #[cfg(windows)]
        SourceConfig::DxgiDisplayCapture {
            monitor_index,
            capture_cursor,
            max_fps,
        } => Box::new(dxgi::DxgiDisplaySource::monitor(
            *monitor_index,
            *capture_cursor,
            ctx.fps,
            *max_fps,
        )?),
        #[cfg(windows)]
        SourceConfig::WindowCapture {
            title_contains,
            capture_cursor,
            max_fps,
        } => Box::new(wgc::WgcSource::window(
            title_contains,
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
/// `monitor_index` (it follows the same [`wgc::list_monitors`] order as the capture path).
/// `id`/`device_name` (`\\.\DISPLAY1`) survive reordering and are the stable key for a saved
/// layout; `name` is the user-facing monitor name when Windows reports one.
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
    /// The value `SourceConfig::VideoDevice::device` must hold: the device's friendly name.
    pub id: String,
    pub name: String,
    /// Media Foundation's symbolic link, when the device reports one. Informational: the engine
    /// and FFmpeg both address the device by [`CameraInfo::id`].
    pub device_path: Option<String>,
}

/// The cap `ferrous_capture_windows_json` applies to its window list (400). `list_capture_windows`
/// itself takes an explicit limit.
pub const MAX_CAPTURE_WINDOWS: usize = 400;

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

#[cfg(test)]
mod tests {
    use super::*;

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
