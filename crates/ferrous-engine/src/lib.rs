//! The engine: a fixed-rate render clock that samples sources, composes the
//! current scene, feeds the preview and every active output, and supervises
//! outputs (stream auto-reconnect, error reporting).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use ferrous_audio::soundboard::SoundboardEngine;
use ferrous_audio::{AudioEngine, Mixer};
use ferrous_capture::Source;
use ferrous_core::{PerformanceMode, SceneCollection, Settings, SourceConfig, VideoFrame};
use ferrous_output::{Output, OutputConfig, Target};
use ferrous_render::{Layer, Renderer};
use parking_lot::Mutex;

pub use ferrous_output::OutputStats;

/// Per-source cost, smoothed. CPU is measured; GPU is the compositor pass's
/// measured GPU time shared by covered area (estimate).
#[derive(Clone, Debug, Default)]
pub struct SourcePerf {
    /// Grabbing/decoding the frame plus filters, ms per output frame.
    pub source_ms: f32,
    /// Compositing (scaling, blending), ms per output frame.
    pub composite_ms: f32,
    pub gpu_ms: Option<f32>,
    /// Helper processes (FFmpeg, browser) whose CPU/GPU belongs to this source.
    pub pids: Vec<u32>,
}

/// What the UI wants from the preview: whether to make one at all, how
/// often (every rendered frame, or a lower cap), and how wide (the size it
/// is shown at, so a small dock costs little and a large one stays sharp).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewConfig {
    pub enabled: bool,
    /// The main canvas's preview is shown (off when only the vertical canvas is on screen: then the
    /// main preview isn't drawn at all).
    pub main: bool,
    /// The vertical canvas's preview is shown.
    pub vertical: bool,
    /// 0 = every rendered frame.
    pub max_fps: u32,
    /// Pixel width for the program/studio preview, and for the vertical one.
    pub width: u32,
    pub vertical_width: u32,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            main: true,
            vertical: true,
            max_fps: 0,
            width: 1280,
            vertical_width: 720,
        }
    }
}

impl PreviewConfig {
    /// Applies a performance mode's caps. A `0` in `caps` means "no automatic cap"; a lower user cap
    /// always wins. Widths are only ever reduced (a small dock stays small).
    fn capped(mut self, caps: PerformanceCaps) -> Self {
        if caps.preview_max_fps > 0 {
            self.max_fps = if self.max_fps == 0 {
                caps.preview_max_fps
            } else {
                self.max_fps.min(caps.preview_max_fps)
            };
        }
        if caps.preview_width > 0 {
            self.width = self.width.min(caps.preview_width);
        }
        if caps.vertical_preview_width > 0 {
            self.vertical_width = self.vertical_width.min(caps.vertical_preview_width);
        }
        self
    }
}

/// What a [`PerformanceMode`] allows Ferrous to cut from its preview and monitoring work.
///
/// There is deliberately no field for canvas/output size, frame rate, encoder recipe, HDR or
/// filters: the mode cannot express an output change, so it cannot make one by accident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceCaps {
    /// Preview rate cap; 0 = the app's own cap (or every frame).
    pub preview_max_fps: u32,
    /// Program/studio preview width cap; 0 = the dock's width.
    pub preview_width: u32,
    /// Vertical preview width cap; 0 = the dock's width.
    pub vertical_preview_width: u32,
    /// Milliseconds between multiview thumbnails.
    pub multiview_ms: u64,
    /// Multiview thumbnail width.
    pub multiview_width: u32,
    /// Milliseconds between source-projector pictures.
    pub projector_ms: u64,
    /// How long a source nobody can see keeps running.
    pub idle_grace: Duration,
    /// Whether multiview keeps the sources of scenes that are not live running.
    pub warm_offscreen_scenes: bool,
}

impl PerformanceCaps {
    pub fn for_mode(mode: PerformanceMode) -> Self {
        match mode {
            // Today's behaviour: the app already caps the preview and sizes it to the dock. Only Low
            // adds a further automatic cap; Quality and Off mean "do not reduce".
            PerformanceMode::Off | PerformanceMode::Balanced | PerformanceMode::Quality => Self {
                preview_max_fps: 0,
                preview_width: 0,
                vertical_preview_width: 0,
                multiview_ms: 100,
                multiview_width: MULTIVIEW_PREVIEW_WIDTH,
                projector_ms: 33,
                idle_grace: IDLE_GRACE,
                warm_offscreen_scenes: true,
            },
            PerformanceMode::Low => Self {
                preview_max_fps: 30,
                preview_width: 640,
                vertical_preview_width: 360,
                multiview_ms: 500,
                multiview_width: 240,
                projector_ms: 100,
                idle_grace: Duration::from_secs(3),
                warm_offscreen_scenes: false,
            },
        }
    }

    /// One adaptive step down. Only preview and monitor work is reduced; the preview is never
    /// turned off and never goes below 15 fps / 480 px.
    pub fn reduced(self, level: u8) -> Self {
        if level == 0 {
            return self;
        }
        let mut c = self;
        if c.preview_max_fps > 0 {
            c.preview_max_fps = (c.preview_max_fps / 2).max(15);
        }
        if c.preview_width > 0 {
            c.preview_width = (c.preview_width * 3 / 4).max(480).min(c.preview_width);
        }
        if c.vertical_preview_width > 0 {
            c.vertical_preview_width = (c.vertical_preview_width * 3 / 4)
                .max(360)
                .min(c.vertical_preview_width);
        }
        // Half the monitor rates at level 1; multiview bottoms out at 1/s and the projector at 2/s.
        c.multiview_ms = c.multiview_ms.saturating_mul(2).max(1000);
        c.projector_ms = c.projector_ms.saturating_mul(2);
        if level >= 2 {
            c.projector_ms = c.projector_ms.saturating_mul(2).min(500);
        }
        c
    }
}

/// Low mode's automatic step-down for preview/monitor work.
///
/// One decision per second: two over-budget seconds step down, 30 under-budget seconds step back up,
/// and at most one recovery step happens per 30 s. It only ever feeds [`PerformanceCaps::reduced`],
/// so it cannot reach an encoder, canvas or output setting.
#[derive(Debug)]
struct AdaptivePreview {
    level: u8,
    over: u8,
    under_since: Option<Instant>,
    last_step: Instant,
}

impl AdaptivePreview {
    fn new(now: Instant) -> Self {
        Self {
            level: 0,
            over: 0,
            under_since: None,
            last_step: now,
        }
    }

    fn reset(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    fn level(&self) -> u8 {
        self.level
    }

    /// `over` = this second missed the frame budget, `under` = it had plenty of room.
    fn observe(&mut self, over: bool, under: bool, now: Instant) -> u8 {
        if over {
            self.under_since = None;
            self.over = self.over.saturating_add(1);
            let needed = if self.level == 0 { 2 } else { 3 };
            if self.level < 2
                && self.over >= needed
                && now.duration_since(self.last_step) >= Duration::from_secs(1)
            {
                self.level += 1;
                self.over = 0;
                self.last_step = now;
            }
            return self.level;
        }
        self.over = 0;
        if under {
            let since = *self.under_since.get_or_insert(now);
            if self.level > 0
                && now.duration_since(since) >= Duration::from_secs(30)
                && now.duration_since(self.last_step) >= Duration::from_secs(30)
            {
                self.level -= 1;
                // The next step, if the room lasts, needs another full 30 s from now.
                self.under_since = Some(now);
                self.last_step = now;
            }
        } else {
            self.under_since = None;
        }
        self.level
    }
}

/// Timing of one rendered frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameSample {
    /// Time since the previous frame started (ideal: the frame period).
    pub interval_ms: f32,
    /// Time spent rendering this frame.
    pub work_ms: f32,
    /// Where it went: see [`FRAME_STAGES`].
    pub stages_ms: [f32; 6],
}

/// Names of [`FrameSample::stages_ms`].
pub const FRAME_STAGES: [&str; 6] = [
    "sources + compose",
    "vertical canvas",
    "outputs",
    "Ferrous Link",
    "previews",
    "housekeeping",
];

/// Stopwatch splitting a frame into stages.
struct Laps {
    t: Instant,
    ms: [f32; 6],
}

impl Laps {
    fn new() -> Self {
        Self {
            t: Instant::now(),
            ms: [0.0; 6],
        }
    }
    fn lap(&mut self, stage: usize) {
        let now = Instant::now();
        self.ms[stage] += (now - self.t).as_secs_f32() * 1000.0;
        self.t = now;
    }
}

/// Rolling frame-time summary for `FERROUS_PERF_LOG=1`: every 5 seconds one log line with the frame
/// rate, how long frames took (average, 95th percentile, worst), where the time went, and how long the
/// render thread sat blocked on the GPU. Off by default, so it costs nothing in normal use.
struct PerfLog {
    since: Instant,
    work: Vec<f32>,
    interval: Vec<f32>,
    stages: [f32; 6],
    wait: f32,
    lagged_at_start: u64,
    /// Frames in which the main (horizontal) canvas was composed, and how many frames each reason kept it on.
    main_frames: u32,
    main_reasons: [u32; MAIN_REASONS.len()],
    /// GPU time sums and sample counts (see [`GPU_PASSES`]); a pass is only timed on frames it ran.
    gpu: [(f32, u32); GPU_PASSES.len()],
}

/// The GPU passes whose time the perf log reports.
const GPU_PASSES: [&str; 4] = [
    "main canvas",
    "vertical canvas",
    "NV12 conversion (main)",
    "NV12 conversion (vertical)",
];

/// What can keep the main (horizontal) canvas rendering when its preview is hidden.
const MAIN_REASONS: [&str; 9] = [
    "main preview or projector window",
    "stream or recording",
    "replay buffer",
    "virtual camera",
    "studio mode",
    "Ferrous Link output",
    "scene transition",
    "GPU encoder",
    "non-vertical extra output",
];

impl PerfLog {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            work: Vec::new(),
            interval: Vec::new(),
            stages: [0.0; 6],
            wait: 0.0,
            lagged_at_start: 0,
            main_frames: 0,
            main_reasons: [0; MAIN_REASONS.len()],
            gpu: [(0.0, 0); GPU_PASSES.len()],
        }
    }

    /// Notes whether this frame composed the main canvas, and what kept it on.
    fn main_canvas(&mut self, rendered: bool, reasons: [bool; MAIN_REASONS.len()]) {
        self.main_frames += u32::from(rendered);
        for (n, on) in self.main_reasons.iter_mut().zip(reasons) {
            *n += u32::from(on);
        }
    }

    /// GPU pass times measured this frame (None where the pass didn't run or can't be timed).
    fn gpu_passes(&mut self, times: [Option<f32>; GPU_PASSES.len()]) {
        for (slot, t) in self.gpu.iter_mut().zip(times) {
            if let Some(ms) = t {
                slot.0 += ms;
                slot.1 += 1;
            }
        }
    }

    fn frame(
        &mut self,
        interval_ms: f32,
        work_ms: f32,
        stages: [f32; 6],
        gpu_wait_ms: f32,
        lagged: u64,
    ) {
        if self.work.is_empty() {
            self.lagged_at_start = lagged;
        }
        self.work.push(work_ms);
        self.interval.push(interval_ms);
        for (a, b) in self.stages.iter_mut().zip(stages) {
            *a += b;
        }
        self.wait += gpu_wait_ms;
        if self.since.elapsed() < Duration::from_secs(5) {
            return;
        }
        let n = self.work.len() as f32;
        let mut sorted = self.work.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p95 = sorted[((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1)];
        let mut line = format!(
            "perf: {:.1} fps, work avg {:.2} ms / p95 {:.2} ms / max {:.2} ms, gpu wait avg {:.2} ms, missed {} | ",
            n / self.since.elapsed().as_secs_f32(),
            self.work.iter().sum::<f32>() / n,
            p95,
            sorted[sorted.len() - 1],
            self.wait / n,
            lagged.saturating_sub(self.lagged_at_start),
        );
        for (name, ms) in FRAME_STAGES.iter().zip(self.stages) {
            line.push_str(&format!("{name} {:.2} ms; ", ms / n));
        }
        let timed: Vec<String> = GPU_PASSES
            .iter()
            .zip(self.gpu)
            .filter(|(_, (_, c))| *c > 0)
            .map(|(name, (sum, c))| format!("{name} {:.2} ms x{c}", sum / c as f32))
            .collect();
        line.push_str(&format!(
            "| GPU per pass: {} ",
            if timed.is_empty() {
                "not measured".to_string()
            } else {
                timed.join(", ")
            }
        ));
        line.push_str(&format!(
            "| main canvas rendered {:.0}% of frames",
            100.0 * self.main_frames as f32 / n
        ));
        let on: Vec<String> = MAIN_REASONS
            .iter()
            .zip(self.main_reasons)
            .filter(|(_, c)| *c > 0)
            .map(|(r, c)| format!("{r} {:.0}%", 100.0 * c as f32 / n))
            .collect();
        line.push_str(&if on.is_empty() {
            "; nothing needs it".to_string()
        } else {
            format!("; kept on by: {}", on.join(", "))
        });
        log::info!("{line}");
        *self = Self::new();
    }
}

/// See [`Engine::window_preview`].
#[derive(Clone)]
pub struct WindowPreview {
    /// Plain RGBA8 holding sRGB-encoded values, like egui's own textures.
    pub texture: ferrous_render::wgpu::Texture,
    /// Changes when the texture is replaced (a new size): the window must register the new one.
    pub generation: u64,
    /// Changes with every new picture drawn into it.
    pub serial: u64,
}

pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub serial: u64,
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    Info(String),
    Error(String),
}

#[derive(Clone, Debug, Default)]
pub struct OutputStatus {
    pub active: bool,
    pub reconnecting: bool,
    pub elapsed: Duration,
    pub bitrate_kbps: f32,
    pub speed: f32,
    pub frames_written: u64,
    pub frames_skipped: u64,
}

#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    pub render_ms: f32,
    pub fps: f32,
    /// Frames the compositor itself missed its deadline on.
    pub lagged_frames: u64,
    pub recording: OutputStatus,
    pub streaming: OutputStatus,
    pub recording_path: Option<PathBuf>,
    /// "GPU: `<adapter>`" or "CPU".
    pub renderer: String,
    /// GPU time of the main compositing pass (GPU compositor with timestamp support).
    pub gpu_ms: Option<f32>,
    /// Worst frame time in the last second.
    pub max_frame_ms: f32,
    /// Milliseconds the render thread last spent blocked waiting for the GPU read-back.
    pub gpu_wait_ms: f32,
    /// Frames given up because the GPU didn't finish them in time (0 on a healthy system).
    pub gpu_stalls: u64,
}

struct CachedSource {
    config: SourceConfig,
    source: Option<Box<dyn Source>>,
    /// For an auto-sized browser: the live size its capture is taken at (see `CaptureSize`).
    capture: Option<ferrous_capture::browser::CaptureSize>,
    last_attempt: Instant,
    error: Option<String>,
    size: (u32, u32),
    /// The source's own mixer channel, kept alive with the source.
    audio: Option<Arc<ferrous_audio::AudioChannel>>,
    filters: ferrous_render::filters::VideoFilterChain,
    filter_error: Option<String>,
    perf: SourcePerf,
    /// This frame's accumulated cost (source, composite, gpu).
    acc: (f32, f32, f32, bool),
    /// Since when the source hasn't been needed (not on screen).
    idle_since: Option<Instant>,
    /// A start running on a helper thread: the settings it was started with, its mixer channel and
    /// where its result arrives. Dropping this abandons the start (the source is dropped on arrival).
    starting: Option<PendingStart>,
    /// Last seen visibility and when it changed, for show / hide transitions.
    shown: Option<(bool, Instant)>,
}

struct LaunchedSource {
    source: Box<dyn Source>,
    /// Set for an auto-sized browser, whose capture size can follow the item while it runs.
    capture: Option<ferrous_capture::browser::CaptureSize>,
}

type StartResult = anyhow::Result<LaunchedSource>;

struct PendingStart {
    config: SourceConfig,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    rx: crossbeam_channel::Receiver<StartResult>,
}

/// Sources that start instantly are made on the render thread; everything else (capture, media,
/// devices, browser, plugins, images to decode, a Link to connect) starts on a helper thread, so a
/// slow driver, a hung window or a big file can never hold up rendering, and with it every recording,
/// stream and Link.
fn starts_instantly(config: &SourceConfig) -> bool {
    matches!(
        config,
        SourceConfig::Color { .. } | SourceConfig::TestPattern { .. } | SourceConfig::Text { .. }
    )
}

/// How long an unseen source keeps running, so switching back and forth
/// between scenes (or toggling an item) stays instant.
const IDLE_GRACE: Duration = Duration::from_secs(10);

/// Sources that can bring sound with them. They keep running while visible on either layout, because
/// what is heard doesn't depend on which canvas draws the picture.
fn may_have_audio(config: &SourceConfig) -> bool {
    matches!(
        config,
        SourceConfig::Media { .. }
            | SourceConfig::VideoDevice { .. }
            | SourceConfig::ApplicationAudio { .. }
            | SourceConfig::LinkReceiver { .. }
            | SourceConfig::ObsPlugin { .. }
            | SourceConfig::GameCapture {
                capture_audio: true,
                ..
            }
    )
}

/// Which canvases are being drawn, from the last frame: the program scene's items only need to run for
/// a canvas that shows them (an item can be visible on the main layout and hidden on the vertical one, or
/// the other way round).
#[derive(Clone, Copy, PartialEq, Debug)]
struct CanvasUse {
    main: bool,
    vertical: bool,
}

impl CanvasUse {
    /// Both, which is the safe reading when nothing is known yet (or nothing is drawn at all).
    const BOTH: Self = Self {
        main: true,
        vertical: true,
    };

    fn from_frame(main_drawn: bool, vertical_drawn: bool) -> Self {
        // Nothing drawn is a real state after the first frame (minimised/preview off): sources can
        // rest. The caller starts with `BOTH` before it knows what will be drawn.
        Self {
            main: main_drawn,
            vertical: vertical_drawn,
        }
    }
}

/// Items whose sources should be running: the visible items of every scene
/// on screen (program, studio preview, a transition's outgoing scene, and
/// whatever Ferrous Link outputs send), through nested scenes.
#[cfg(test)]
fn shown_items(
    scenes: &SceneCollection,
    program: usize,
    studio: Option<usize>,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
) -> HashSet<u64> {
    shown_items_for(scenes, program, studio, from, links, CanvasUse::BOTH)
}

fn shown_items_for(
    scenes: &SceneCollection,
    program: usize,
    studio: Option<usize>,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
    canvases: CanvasUse,
) -> HashSet<u64> {
    // `canvases` is Some for the program scene itself (the one drawn by canvas layout); scenes inside it
    // are drawn with the main layout on both canvases.
    fn walk<'a>(
        sc: &'a ferrous_core::Scene,
        all: &'a SceneCollection,
        seen: &mut Vec<&'a str>,
        out: &mut HashSet<u64>,
        canvases: Option<CanvasUse>,
    ) {
        if seen.contains(&sc.name.as_str()) {
            return;
        }
        seen.push(&sc.name);
        for item in sc.items.iter().filter(|i| match canvases {
            None => i.visible,
            Some(c) => {
                (c.main && i.visible)
                    || (c.vertical && sc.vertical_layout(i, (1, 1), (1, 1)).1)
                    || (i.visible && may_have_audio(&i.source))
            }
        }) {
            out.insert(item.id);
            match &item.source {
                SourceConfig::Scene { name } => {
                    if let Some(inner) = all.scenes.iter().find(|s| s.name == *name) {
                        walk(inner, all, seen, out, None);
                    }
                }
                // A clone keeps its original running.
                SourceConfig::Clone { source } => {
                    out.insert(*source);
                }
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    let mut roots: Vec<&ferrous_core::Scene> = Vec::new();
    roots.extend(studio.and_then(|i| scenes.scenes.get(i)));
    roots.extend(from);
    for l in links {
        match l {
            ferrous_core::LinkSourceTarget::Scene { name } => {
                roots.extend(scenes.scenes.iter().find(|s| s.name == *name))
            }
            ferrous_core::LinkSourceTarget::Source { name } => {
                out.extend(
                    scenes
                        .scenes
                        .iter()
                        .flat_map(|s| &s.items)
                        .filter(|i| i.name == *name)
                        .map(|i| i.id),
                );
            }
            ferrous_core::LinkSourceTarget::Program => {}
        }
    }
    for sc in roots {
        walk(sc, scenes, &mut Vec::new(), &mut out, None);
    }
    if let Some(sc) = scenes.scenes.get(program) {
        walk(sc, scenes, &mut Vec::new(), &mut out, Some(canvases));
    }
    out
}

struct StreamRetry {
    config: OutputConfig,
    attempts: u32,
    at: Instant,
    /// A reconnect is running on a helper thread.
    starting: bool,
}

struct ExtraStream {
    name: String,
    vertical: bool,
    cfg: OutputConfig,
    output: Option<Output>,
    attempts: u32,
    retry_at: Option<Instant>,
    /// A reconnect is running on a helper thread.
    starting: bool,
}

/// The virtual camera while it's on: frames go to a worker that converts
/// them to the camera's NV12 format and writes the shared region.
struct VirtualCamera {
    tx: crossbeam_channel::Sender<VideoFrame>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    status: Arc<VcamStats>,
    last_sent: Instant,
    #[cfg(windows)]
    camera: Option<ferrous_vcam::win::Camera>,
}

/// Virtual camera state for the UI.
#[derive(Default)]
pub struct VcamStats {
    /// A camera app has the camera open (the shared region is connected).
    pub connected: std::sync::atomic::AtomicBool,
    pub frames: std::sync::atomic::AtomicU64,
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        #[cfg(windows)]
        if let Some(c) = self.camera.take() {
            c.stop();
        }
    }
}

#[derive(Default)]
struct Outputs {
    vcam: Option<VirtualCamera>,
    extras: Vec<ExtraStream>,
    replay_vertical: Option<(Output, PathBuf)>,
    replay: Option<(Output, PathBuf)>,
    record: Option<Output>,
    record_path: Option<PathBuf>,
    stream: Option<Output>,
    stream_retry: Option<StreamRetry>,
}

/// A source's (size, last error) for the UI.
type SourceInfo = ((u32, u32), Option<String>);

/// Counters for the GPU NV12 output path (see [`Engine::nv12_stats`]). A frame with more than one
/// NV12 geometry (two outputs at different sizes) counts one conversion per geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nv12Stats {
    /// Program conversions made to a size other than the canvas (a scaled conversion for an output
    /// smaller than the canvas).
    pub scaled_frames: u64,
    /// Program conversions made at the canvas size.
    pub canvas_frames: u64,
    /// Program frames read back as full-canvas BGRA for a CPU consumer.
    pub bgra_readbacks: u64,
}

struct Shared {
    /// Replaced (not mutated) on change, so the render loop takes a
    /// pointer copy each frame instead of deep-cloning every scene.
    scenes: Mutex<Arc<SceneCollection>>,
    preview: Mutex<Option<Arc<PreviewFrame>>>,
    /// The program preview as a texture on the window's own device, when the compositor shares it.
    window_preview: Mutex<Option<WindowPreview>>,
    /// The same for the vertical canvas.
    window_vertical_preview: Mutex<Option<WindowPreview>>,
    source_info: Mutex<HashMap<u64, SourceInfo>>,
    outputs: Mutex<Outputs>,
    status: Mutex<EngineStatus>,
    /// Last started stream, for auto-reconnect. `None` once the user stops.
    stream_config: Mutex<Option<OutputConfig>>,
    /// Ferrous Link outputs.
    links: Mutex<Vec<ActiveLink>>,
    perf: Mutex<HashMap<u64, SourcePerf>>,
    sysmon: ferrous_sysmon::SystemMonitor,
    /// Whether the Stats/Performance docks are open: the render loop runs GPU pass timings only
    /// then, so the docks still get `gpu_ms` without every composition paying for it.
    timings: AtomicBool,
    /// Studio mode preview scene index, and its rendered frame.
    studio_scene: Mutex<Option<usize>>,
    studio_preview: Mutex<Option<Arc<PreviewFrame>>>,
    preview_cfg: Mutex<PreviewConfig>,
    /// The preview/monitor policy (see [`PerformanceMode`]); applied live, without a restart.
    performance: Mutex<PerformanceMode>,
    /// The last few seconds of frame timings.
    frame_times: Mutex<std::collections::VecDeque<FrameSample>>,
    /// Called after a new preview is published (the UI wakes on it rather
    /// than polling at the preview rate).
    frame_notify: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    vertical_preview: Mutex<Option<Arc<PreviewFrame>>>,
    /// Multiview: while on, every scene is rendered small, one every 100 ms.
    multiview: AtomicBool,
    multiview_thumbs: Mutex<Vec<Option<Arc<PreviewFrame>>>>,
    /// Source projectors and source screenshots: the item being watched, and its picture (filters
    /// applied, at its own size up to the canvas size).
    source_watch: Mutex<Option<u64>>,
    source_view: Mutex<Option<Arc<PreviewFrame>>>,
    stop: AtomicBool,
    /// Outputs waiting for the render thread to start their GPU encoder (it owns the compositor).
    encoder_requests: Mutex<Vec<EncoderRequest>>,
    /// Live encoder reconfigurations waiting for the render thread (it owns the encoder).
    reconfigure_requests: Mutex<Vec<ReconfigureRequest>>,
    /// Live shared encoders, keyed by canvas and exact encoded recipe (see [`EncoderKey`]).
    encoder_hubs: Mutex<Vec<EncoderHubEntry>>,
    /// See [`Engine::nv12_stats`].
    nv12_stats: Nv12Counters,
    events: Sender<EngineEvent>,
}

/// The atomics behind [`Nv12Stats`].
#[derive(Default)]
struct Nv12Counters {
    scaled_frames: AtomicU64,
    canvas_frames: AtomicU64,
    bgra_readbacks: AtomicU64,
}

pub struct Engine {
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    soundboard: Arc<SoundboardEngine>,
    render: Option<JoinHandle<()>>,
    events: Receiver<EngineEvent>,
    settings: Settings,
}

const MAX_RECONNECTS: u32 = 10;
const REPLAY_SEGMENT_SECS: u32 = 2;
/// Packets a shared-encoder subscriber may fall behind before it is skipped to the next keyframe.
/// Sized like the output's own queue (see `Output::start_with`) so normal write jitter never drops.
const HUB_QUEUE_LIVE: usize = 16;
const HUB_QUEUE_FILE: usize = 240;
/// A Link receiver is expected to be slower than a file; its own join state handles gaps.
const HUB_QUEUE_LINK: usize = 64;

/// The exact identity of an encoder's bitstream recipe: two outputs share one encoder only when
/// every field here is equal. It is `ferrous_nvenc::Config` after the same clamps
/// `Session::initialize` applies, so two requests that differ only in a value the encoder ignores
/// (or clamps away) still share.
#[derive(Clone, Debug, PartialEq, Eq)]
struct EncoderKey {
    codec: u8,
    input: (u32, u32),
    /// Encoded size, even and non-zero (the video processor requires even dimensions).
    output: (u32, u32),
    fps: u32,
    /// Rate-control mode and its bitrate/quality, clamped like `apply_rate_control`.
    rate: (u8, u32),
    preset: u8,
    keyframe_interval_frames: u32,
    /// Effective look-ahead depth (`Config::effective_lookahead_depth`), not the boolean.
    lookahead_depth: u32,
    multipass: ferrous_render::ferrous_nvenc::Multipass,
    /// Spatial AQ and its effective strength (0 when disabled).
    aq: (bool, u8),
    /// NVENC tuning profile.
    tuning: u8,
    /// Effective B-frames (`Config::effective_bframes`: AV1 has none, others cap at 4).
    bframes: u32,
    /// Whether B-frames are used as references; only HEVC with two or more B-frames.
    b_ref: bool,
}

impl EncoderKey {
    fn new(c: &ferrous_render::ferrous_nvenc::Config) -> Self {
        use ferrous_render::ferrous_nvenc::{Codec, Rate, Tuning};
        let codec = match c.codec {
            Codec::H264 => 0,
            Codec::Hevc => 1,
            Codec::Av1 => 2,
        };
        let rate = match c.rate {
            Rate::Cbr(k) => (0, k),
            Rate::Vbr(k) => (1, k),
            Rate::Quality(q) => (2, u32::from(q.clamp(1, 51))),
            Rate::Cqp(q) => (3, u32::from(q.min(51))),
        };
        let tuning = match c.tuning {
            Tuning::Hq => 0,
            Tuning::Ll => 1,
            Tuning::Ull => 2,
        };
        let even = |v: u32| (v & !1).max(2);
        let bframes = c.effective_bframes();
        Self {
            codec,
            input: (c.input.0.max(1), c.input.1.max(1)),
            output: (even(c.output.0), even(c.output.1)),
            fps: c.fps.max(1),
            rate,
            preset: c.preset.clamp(1, 7),
            keyframe_interval_frames: c.keyframe_interval_frames.max(1),
            lookahead_depth: c.effective_lookahead_depth(),
            multipass: c.multipass,
            aq: if c.aq {
                (true, c.aq_strength.clamp(1, 15))
            } else {
                (false, 0)
            },
            tuning,
            bframes,
            b_ref: c.b_ref && c.codec == Codec::Hevc && bframes >= 2,
        }
    }
}

/// One live shared encoder: a `GpuEncoder` whose packets fan out through `hub`.
struct EncoderHubEntry {
    /// The program and vertical compositors are different pictures and never share.
    vertical: bool,
    key: EncoderKey,
    hub: Arc<ferrous_output::PacketHub>,
}

impl EncoderHubEntry {
    fn matches(&self, vertical: bool, key: &EncoderKey) -> bool {
        self.vertical == vertical && &self.key == key
    }
}

/// The hub a new consumer can join, if a live encoder already has exactly this recipe. Dead hubs
/// (no subscribers left) are pruned first, so a later start never attaches to a stopped encoder.
fn shared_hub(
    entries: &mut Vec<EncoderHubEntry>,
    vertical: bool,
    key: &EncoderKey,
) -> Option<Arc<ferrous_output::PacketHub>> {
    entries.retain(|e| e.hub.has_live_subscribers());
    entries
        .iter()
        .find(|e| e.matches(vertical, key))
        .map(|e| e.hub.clone())
}

/// A GPU encoder for the render thread to start on its compositor.
struct EncoderRequest {
    /// Attach to the vertical canvas's renderer instead of the program's.
    vertical: bool,
    /// The Ferrous Link it belongs to; `None` for an output, which is never removed by a Link change.
    tag: Option<u64>,
    config: ferrous_render::ferrous_nvenc::Config,
    sink: ferrous_render::ferrous_nvenc::Sink,
    reply: Sender<Result<(), String>>,
}

/// A live encoder change for the render thread to apply in place (it owns the encoder).
struct ReconfigureRequest {
    vertical: bool,
    /// The Ferrous Link, or `None` for an output.
    tag: Option<u64>,
    config: ferrous_render::ferrous_nvenc::Config,
    reply: Sender<anyhow::Result<ferrous_render::ferrous_nvenc::Reconfigured>>,
}

/// Where the GPU encoder's packets go before and after the FFmpeg muxer is up.
enum SinkState {
    /// Muxer not started yet: keep packets (the first is the keyframe everything depends on).
    Waiting(Vec<ferrous_output::EncodedFrame>),
    Ready(ferrous_output::PacketSink),
    Cancelled,
}

/// The zero-copy (in-process NVENC) settings for an output, if it can use that path: an NVIDIA
/// encoder, the setting on, the GPU renderer, no HDR and no custom FFmpeg encoder options.
fn zero_copy_config(
    cfg: &OutputConfig,
) -> Option<(ferrous_render::ferrous_nvenc::Config, &'static str)> {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Multipass, Rate, Tuning};
    let v = &cfg.video;
    let e = &cfg.encoder;
    if !v.zero_copy_encoding
        || v.renderer == ferrous_core::RendererMode::Cpu
        || !e.custom_args.trim().is_empty()
    {
        return None;
    }
    let (codec, format) = match e.encoder.as_str() {
        "h264_nvenc" => (Codec::H264, "h264"),
        "hevc_nvenc" => (Codec::Hevc, "hevc"),
        "av1_nvenc" => (Codec::Av1, "obu"),
        _ => return None,
    };
    let fps = v.fps.max(1);
    let q = e.quality.clamp(1, 51) as u8;
    let rate = match e.rate_control {
        ferrous_core::RateControl::Cbr => Rate::Cbr(e.bitrate_kbps.max(100)),
        ferrous_core::RateControl::Vbr => Rate::Vbr(e.bitrate_kbps.max(100)),
        ferrous_core::RateControl::Quality => Rate::Quality(q),
        ferrous_core::RateControl::Cqp => Rate::Cqp(q),
    };
    let mut keyint = e.keyframe_interval_secs.max(1);
    // The replay buffer cuts on segment boundaries, so it needs a keyframe at every one.
    if let Target::Replay { segment_secs, .. } = &cfg.target {
        keyint = keyint.min((*segment_secs).max(1));
    }
    let preset = e
        .preset
        .strip_prefix('p')
        .and_then(|p| p.parse::<u8>().ok())
        .filter(|p| (1..=7).contains(p))
        .unwrap_or(5);
    // Look-ahead spends latency for quality: recordings yes, live streams and the replay buffer no.
    // The replay buffer is a rolling capture of the recent past, not a quality master, and its cut
    // points are already keyframes, so waiting for future frames would only add delay.
    let live = matches!(cfg.target, Target::Stream { .. } | Target::Replay { .. });
    let config = Config {
        codec,
        input: (v.base_width, v.base_height),
        output: ferrous_output::encoder_input_size(v),
        fps,
        rate,
        preset,
        keyframe_interval_frames: keyint * fps,
        lookahead_depth: if !live && matches!(rate, Rate::Quality(_) | Rate::Vbr(_)) {
            20
        } else {
            0
        },
        // Preserve the historical effective mode: recordings asked for "multipass on", which meant
        // a full-resolution first pass at P6/P7 and a quarter-resolution one below.
        multipass: if !live {
            if preset >= 6 {
                Multipass::Full
            } else {
                Multipass::Qres
            }
        } else {
            Multipass::Off
        },
        aq: true,
        aq_strength: 8,
        bframes: e.b_frames.min(4),
        // Recordings only for now (see the note in ferrous-nvenc on the TikTok freeze).
        b_ref: matches!(cfg.target, Target::File { .. }),
        tuning: Tuning::Hq,
    };
    Some((config, format))
}

/// The output config for a recording of `settings` into `path`.
fn record_output_config(settings: &Settings, ffmpeg: PathBuf, path: PathBuf) -> OutputConfig {
    let s = settings;
    OutputConfig {
        ffmpeg,
        target: Target::File {
            path,
            format: s.record.format,
        },
        video: match s.record.output_size {
            Some((w, h)) => ferrous_core::VideoSettings {
                output_width: w & !1,
                output_height: h & !1,
                ..s.video.clone()
            },
            None => s.video.clone(),
        },
        encoder: s.effective_record_encoder().clone(),
        audio_codec: s.record.audio_codec,
        audio_bitrate_kbps: s.record.audio_bitrate_kbps,
        audio_tracks: ferrous_output::tracks_from_mask(s.record.audio_tracks),
    }
}

/// The output config for the main live stream of `settings`.
fn stream_output_config(settings: &Settings, ffmpeg: PathBuf) -> OutputConfig {
    let s = settings;
    OutputConfig {
        ffmpeg,
        target: Target::Stream {
            url: ferrous_output::stream_url(&s.stream.server, &s.stream.key),
        },
        video: s.video.clone(),
        encoder: s.stream.encoder.clone(),
        audio_codec: ferrous_core::AudioCodec::Aac,
        audio_bitrate_kbps: s.stream.audio_bitrate_kbps,
        audio_tracks: vec![s.stream.audio_track],
    }
}

/// The zero-copy NVENC config an output would start with under `settings`, if it uses the GPU path.
fn settings_encoder_config(
    settings: &Settings,
    target: LiveTarget,
) -> Option<ferrous_render::ferrous_nvenc::Config> {
    let ffmpeg = ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path);
    let cfg = match target {
        LiveTarget::Record => record_output_config(settings, ffmpeg, PathBuf::new()),
        LiveTarget::Stream => stream_output_config(settings, ffmpeg),
    };
    zero_copy_config(&cfg).map(|(c, _)| c)
}

/// Which single live output a settings change applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveTarget {
    Record,
    Stream,
}

/// Whether only rate-control-level encoder settings changed for the single live `target`: `Some`
/// with the old and new config when the live NVENC session can be reconfigured in place. `None`
/// when the recipes are equal, either side isn't on the GPU path, or the change is structural (the
/// caller has to start a new encoder).
fn live_encoder_plan(
    old: &Settings,
    new: &Settings,
    target: LiveTarget,
) -> Option<(
    ferrous_render::ferrous_nvenc::Config,
    ferrous_render::ferrous_nvenc::Config,
)> {
    use ferrous_render::ferrous_nvenc::ReconfigurePlan;
    let old_cfg = settings_encoder_config(old, target)?;
    let new_cfg = settings_encoder_config(new, target)?;
    if EncoderKey::new(&old_cfg) == EncoderKey::new(&new_cfg) {
        return None;
    }
    (old_cfg.reconfigure_plan(&new_cfg) == ReconfigurePlan::InPlace).then_some((old_cfg, new_cfg))
}

/// Starts an output, encoding on the GPU inside Ferrous when it can (see [`zero_copy_config`]) and
/// through FFmpeg otherwise; any failure on the GPU path falls back to FFmpeg.
fn start_output(shared: &Shared, audio: &AudioEngine, cfg: OutputConfig) -> anyhow::Result<Output> {
    start_output_on(shared, audio, cfg, false)
}

/// [`start_output`] for an output of the vertical canvas (`vertical`) or of the program picture.
fn start_output_on(
    shared: &Shared,
    audio: &AudioEngine,
    cfg: OutputConfig,
    vertical: bool,
) -> anyhow::Result<Output> {
    if let Some((config, format)) = zero_copy_config(&cfg) {
        match start_zero_copy(shared, audio, &cfg, config, format, vertical) {
            Ok(out) => return Ok(out),
            Err(e) => log::warn!("GPU encoder not used ({e}); encoding through FFmpeg"),
        }
    }
    Output::start(cfg.clone(), subscribe_all(audio, &cfg))
}

fn start_zero_copy(
    shared: &Shared,
    audio: &AudioEngine,
    cfg: &OutputConfig,
    config: ferrous_render::ferrous_nvenc::Config,
    format: &str,
    vertical: bool,
) -> anyhow::Result<Output> {
    let key = EncoderKey::new(&config);
    let queue = if cfg.target.is_live() {
        HUB_QUEUE_LIVE
    } else {
        HUB_QUEUE_FILE
    };
    let state = Arc::new(Mutex::new(SinkState::Waiting(Vec::new())));
    // Find or create the shared encoder under the registry lock, and subscribe while holding it:
    // another output starting at the same time must see this hub as live, never race it empty.
    let (hub, lease, created) = {
        let mut hubs = shared.encoder_hubs.lock();
        match shared_hub(&mut hubs, vertical, &key) {
            Some(hub) => {
                let lease = subscribe_output(&hub, &state, queue);
                (hub, lease, false)
            }
            None => {
                let hub = ferrous_output::PacketHub::new();
                let lease = subscribe_output(&hub, &state, queue);
                hubs.push(EncoderHubEntry {
                    vertical,
                    key,
                    hub: hub.clone(),
                });
                (hub, lease, true)
            }
        }
    };
    if created {
        let sink: ferrous_render::ferrous_nvenc::Sink = {
            let hub = hub.clone();
            Box::new(move |p: ferrous_render::ferrous_nvenc::Packet<'_>| {
                hub.publish(ferrous_output::EncodedFrame {
                    data: Arc::from(p.data),
                    pts: p.pts,
                    dts: p.dts,
                    keyframe: p.keyframe,
                })
            })
        };
        let (reply, rx) = crossbeam_channel::bounded(1);
        shared.encoder_requests.lock().push(EncoderRequest {
            vertical,
            tag: None,
            config,
            sink,
            reply,
        });
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                drop(lease);
                forget_hub_if_idle(shared, &hub);
                *state.lock() = SinkState::Cancelled;
                anyhow::bail!(e);
            }
            Err(_) => {
                drop(lease);
                forget_hub_if_idle(shared, &hub);
                *state.lock() = SinkState::Cancelled;
                anyhow::bail!("the render thread didn't start it in time");
            }
        }
    } else {
        log::info!(
            "{}: sharing a GPU encoder with an output that has the same settings",
            cfg.encoder.encoder
        );
    }
    match Output::start_encoded(cfg.clone(), subscribe_all(audio, cfg), format) {
        Ok((mut out, packets)) => {
            let mut st = state.lock();
            if let SinkState::Waiting(early) = std::mem::replace(&mut *st, SinkState::Cancelled) {
                for p in early {
                    if !packets.send(p) {
                        break;
                    }
                }
            }
            *st = SinkState::Ready(packets);
            drop(st);
            // The output owns the subscription from here on: stopping it detaches this sink, and
            // the encoder stops only after the last output using it has gone.
            out.add_stop_hook(Box::new(move || drop(lease)));
            log::info!(
                "{}: encoding on the GPU inside Ferrous Studio (zero copy)",
                cfg.encoder.encoder
            );
            Ok(out)
        }
        Err(e) => {
            drop(lease);
            forget_hub_if_idle(shared, &hub);
            *state.lock() = SinkState::Cancelled;
            Err(e)
        }
    }
}

/// Subscribes an output's per-sink state to a shared encoder. Delivery happens on the hub's
/// per-subscriber thread, so a slow muxer or FFmpeg never stalls the encoder or other outputs.
fn subscribe_output(
    hub: &Arc<ferrous_output::PacketHub>,
    state: &Arc<Mutex<SinkState>>,
    queue: usize,
) -> ferrous_output::HubLease {
    let state = state.clone();
    hub.subscribe(queue, move |frame| {
        let mut st = state.lock();
        match &mut *st {
            SinkState::Waiting(early) => {
                early.push(frame);
                // A muxer that never comes: give up after ~10 s of video.
                early.len() < 600
            }
            SinkState::Ready(out) => out.send(frame),
            SinkState::Cancelled => false,
        }
    })
}

/// Removes a hub from the registry once no subscriber is left (its encoder stops on the next
/// packet). A hub another output is still using is kept.
fn forget_hub_if_idle(shared: &Shared, hub: &Arc<ferrous_output::PacketHub>) {
    if hub.has_live_subscribers() {
        return;
    }
    shared
        .encoder_hubs
        .lock()
        .retain(|e| !Arc::ptr_eq(&e.hub, hub));
}

fn subscribe_all(
    audio: &AudioEngine,
    cfg: &OutputConfig,
) -> Vec<crossbeam_channel::Receiver<ferrous_output::AudioChunk>> {
    cfg.tracks()
        .into_iter()
        .map(|t| audio.subscribe_track(t))
        .collect()
}

fn chrono_like_now() -> String {
    // Seconds since the epoch keep names unique without another dependency.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    secs.to_string()
}
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// Installs `new` into `slot` only if it still holds `expected`, the snapshot the caller compared
/// against. Returns whether it swapped: an update that landed in between is newer, so it wins.
fn install_scenes(
    slot: &Mutex<Arc<SceneCollection>>,
    expected: &Arc<SceneCollection>,
    new: Arc<SceneCollection>,
) -> bool {
    let mut current = slot.lock();
    if !Arc::ptr_eq(&current, expected) {
        return false;
    }
    *current = new;
    true
}

/// Replaces `slot`'s collection when the content differs, without holding the lock for the deep
/// comparison or the clone.
fn replace_scenes(slot: &Mutex<Arc<SceneCollection>>, scenes: &SceneCollection) {
    let current = slot.lock().clone();
    if *current == *scenes {
        return;
    }
    install_scenes(slot, &current, Arc::new(scenes.clone()));
}

/// The PID in a replay buffer folder's name (`replay-<pid>`, or `replay-<pid>.vertical`).
fn replay_dir_pid(name: &str) -> Option<u32> {
    name.strip_prefix("replay-")?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Removes `replay-*` folders in `dir` that belonged to a process that is no longer running, so a
/// crashed instance's buffer doesn't sit in the settings folder forever. `me` is never removed, and
/// `running` decides whether any other PID is still alive.
fn remove_stale_replay_dirs(dir: &Path, me: u32, running: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(pid) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(replay_dir_pid)
        else {
            continue;
        };
        if pid == me || running(pid) || !path.is_dir() {
            continue;
        }
        if let Err(e) = std::fs::remove_dir_all(&path) {
            log::warn!(
                "could not remove the stale replay buffer {}: {e}",
                path.display()
            );
        } else {
            log::info!("removed the stale replay buffer {}", path.display());
        }
    }
}

/// Sweeps old replay buffers on a helper thread: it reads the whole config folder, which must never
/// hold up the first frame.
fn sweep_stale_replay_dirs() {
    let _ = thread::Builder::new()
        .name("replay-sweep".into())
        .spawn(|| {
            remove_stale_replay_dirs(
                &ferrous_core::paths::config_dir(),
                std::process::id(),
                process_running,
            );
        });
}

/// Whether a replay folder's PID is still running.
///
/// Reproduced PIDs are rare and only mean an old buffer is kept a while longer, which is harmless;
/// deleting a running instance's buffer is not.
#[cfg(windows)]
fn process_running(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: `OpenProcess` returns an owned handle (closed below) or an error; it takes no other
    // pointers.
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            // "No such process". Anything else (access denied for a system process, for one) means
            // the PID is in use, which is enough to leave the folder alone.
            Err(e) => (e.code().0 as u32) != ERROR_INVALID_PARAMETER.0,
        }
    }
}

/// Only Windows is shipped; elsewhere the check can't be made, so never sweep.
#[cfg(not(windows))]
fn process_running(_pid: u32) -> bool {
    true
}

impl Engine {
    pub fn start(settings: Settings, scenes: SceneCollection) -> Self {
        // Bounded: events are tiny and drained every UI frame; if nobody reads them, the newest are dropped.
        let (tx, rx) = crossbeam_channel::bounded(1024);
        // Load plugin DLLs once per process.
        static PLUGINS: std::sync::Once = std::sync::Once::new();
        PLUGINS.call_once(|| {
            for problem in ferrous_plugins::load_dirs(&ferrous_plugins::default_dirs()) {
                let _ = tx.try_send(EngineEvent::Error(format!("Plugin not loaded: {problem}")));
            }
        });
        let shared = Arc::new(Shared {
            scenes: Mutex::new(Arc::new(scenes)),
            preview: Mutex::new(None),
            window_preview: Mutex::new(None),
            window_vertical_preview: Mutex::new(None),
            source_info: Mutex::new(HashMap::new()),
            outputs: Mutex::new(Outputs::default()),
            status: Mutex::new(EngineStatus::default()),
            stream_config: Mutex::new(None),
            links: Mutex::new(Vec::new()),
            perf: Mutex::new(HashMap::new()),
            // Active by default for engine consumers; the app pauses it while no stats dock is shown
            // (`set_system_monitor_active`).
            sysmon: ferrous_sysmon::SystemMonitor::start(),
            // Until a dock asks for them: timings are off (unless the environment forces them).
            timings: AtomicBool::new(false),
            studio_scene: Mutex::new(None),
            studio_preview: Mutex::new(None),
            preview_cfg: Mutex::new(PreviewConfig::default()),
            performance: Mutex::new(settings.performance),
            frame_times: Mutex::new(std::collections::VecDeque::with_capacity(FRAME_HISTORY)),
            frame_notify: Mutex::new(None),
            vertical_preview: Mutex::new(None),
            multiview: AtomicBool::new(false),
            multiview_thumbs: Mutex::new(Vec::new()),
            source_watch: Mutex::new(None),
            source_view: Mutex::new(None),
            stop: AtomicBool::new(false),
            encoder_requests: Mutex::new(Vec::new()),
            reconfigure_requests: Mutex::new(Vec::new()),
            encoder_hubs: Mutex::new(Vec::new()),
            nv12_stats: Nv12Counters::default(),
            events: tx,
        });
        let audio = Arc::new(AudioEngine::start(&settings.audio));
        apply_device_audio(&audio, &settings);
        let soundboard = Arc::new(SoundboardEngine::start(audio.mixer.clone()));
        soundboard.set_ducking(
            settings.soundboard.duck_db,
            settings.soundboard.duck_channels.clone(),
        );
        shared.sysmon.set_disk_path(&settings.record.folder);
        // Replay buffers of earlier instances that crashed. Off-thread: the scan reads the config
        // folder and must not delay the first frame.
        sweep_stale_replay_dirs();
        let render = Some(spawn_render(shared.clone(), audio.clone(), &settings));
        // After the render thread is up. A Hardware Link only starts listening here: its in-process
        // GPU encoder is requested from the render loop once a receiver connects, so an enabled Link
        // nobody watches holds no NVENC session (and settings changes never wait 3 s for one).
        sync_links(&shared, &audio, &settings);
        Self {
            shared,
            audio,
            soundboard,
            render,
            events: rx,
            settings,
        }
    }

    /// The Soundboard: play/release/stop pads, and which are audible right now.
    pub fn soundboard(&self) -> Arc<SoundboardEngine> {
        self.soundboard.clone()
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Applies `config` to the live GPU encoder for `tag` (`None` for an output) in place, through
    /// the render thread that owns it. A rate-control change keeps the NVENC session (one forced
    /// IDR); a structural one answers [`ferrous_render::ferrous_nvenc::Reconfigured::NeedsReinit`]
    /// without touching it. Bounded: the caller waits at most a couple of seconds.
    pub fn reconfigure_encoder(
        &self,
        tag: Option<u64>,
        config: &ferrous_render::ferrous_nvenc::Config,
    ) -> anyhow::Result<ferrous_render::ferrous_nvenc::Reconfigured> {
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.shared
            .reconfigure_requests
            .lock()
            .push(ReconfigureRequest {
                vertical: false,
                tag,
                config: config.clone(),
                reply,
            });
        match answer.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => result,
            Err(_) => anyhow::bail!("the render thread didn't answer the encoder reconfiguration"),
        }
    }

    /// When the live stream or recording is the only output and only its encoder's rate control
    /// changed, applies the change in place and keeps the hub and its subscribers.
    ///
    /// A structural change (codec, size, preset, fps, GOP, a deeper look-ahead/B-frame pipeline)
    /// cannot be applied live: the running session is left encoding its old recipe and the caller
    /// has to stop and start the output, since replacing a live `GpuEncoder` behind a shared hub is
    /// a separate teardown path (reported, not guessed at here).
    fn apply_live_encoder_settings(&self, new: &Settings) {
        use ferrous_render::ferrous_nvenc::Reconfigured;
        let target = {
            let o = self.shared.outputs.lock();
            let live = usize::from(o.record.is_some()) + usize::from(o.stream.is_some());
            if live != 1
                || o.stream_retry.is_some()
                || o.replay.is_some()
                || o.replay_vertical.is_some()
                || o.vcam.is_some()
                || !o.extras.is_empty()
            {
                return;
            }
            match (&o.record, &o.stream) {
                (Some(r), _) if r.encoded() => Some(LiveTarget::Record),
                (_, Some(s)) if s.encoded() => Some(LiveTarget::Stream),
                _ => None,
            }
        };
        let Some(target) = target else { return };
        let Some((old_cfg, new_cfg)) = live_encoder_plan(&self.settings, new, target) else {
            // Either nothing the encoder sees changed, or it needs a new session. Say which when it
            // is the latter, so a live preset/size change isn't silently ignored.
            let structural = settings_encoder_config(&self.settings, target).is_some_and(|old| {
                settings_encoder_config(new, target).is_some_and(|new| {
                    old.reconfigure_plan(&new)
                        == ferrous_render::ferrous_nvenc::ReconfigurePlan::NeedsReinit
                })
            });
            if structural {
                log::info!(
                    "GPU encoder: the {target:?} change needs a new session; it applies on the next start"
                );
            }
            return;
        };
        match self.reconfigure_encoder(None, &new_cfg) {
            Ok(Reconfigured::Reconfigured) => {
                // The hub now runs the new recipe: a later output asking for it must share this
                // encoder instead of starting another one.
                let old_key = EncoderKey::new(&old_cfg);
                let new_key = EncoderKey::new(&new_cfg);
                for e in self.shared.encoder_hubs.lock().iter_mut() {
                    if !e.vertical && e.key == old_key {
                        e.key = new_key.clone();
                    }
                }
                log::info!(
                    "GPU encoder: {target:?} reconfigured in place (one forced IDR, no reconnect)"
                );
            }
            Ok(Reconfigured::NeedsReinit) => log::info!(
                "GPU encoder: the {target:?} change needs a new session; it applies on the next start"
            ),
            Err(e) => log::warn!("GPU encoder: live {target:?} reconfigure failed: {e:#}"),
        }
    }

    /// Applies new settings. Video/audio pipeline changes restart the render thread and audio devices, so they're refused while outputs are live.
    pub fn apply_settings(&mut self, settings: Settings) -> anyhow::Result<()> {
        let pipeline_changed = settings.video != self.settings.video
            || audio_devices_changed(&settings, &self.settings);
        if pipeline_changed {
            if self.is_recording() || self.is_streaming() {
                anyhow::bail!(
                    "stop recording and streaming before changing video or audio devices"
                );
            }
            self.shared.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.render.take() {
                let _ = h.join();
            }
            self.shared.stop.store(false, Ordering::Relaxed);
            if audio_devices_changed(&settings, &self.settings) {
                self.audio = Arc::new(AudioEngine::start(&settings.audio));
                // The old Soundboard pushed into the mixer that just went away with it.
                self.soundboard = Arc::new(SoundboardEngine::start(self.audio.mixer.clone()));
                self.soundboard.set_ducking(
                    settings.soundboard.duck_db,
                    settings.soundboard.duck_channels.clone(),
                );
            }
            self.render = Some(spawn_render(
                self.shared.clone(),
                self.audio.clone(),
                &settings,
            ));
        }
        apply_device_audio(&self.audio, &settings);
        if settings.soundboard.duck_db != self.settings.soundboard.duck_db
            || settings.soundboard.duck_channels != self.settings.soundboard.duck_channels
        {
            self.soundboard.set_ducking(
                settings.soundboard.duck_db,
                settings.soundboard.duck_channels.clone(),
            );
        }
        if settings.links != self.settings.links || pipeline_changed {
            sync_links(&self.shared, &self.audio, &settings);
        }
        // Encoder-only changes to the live stream or recording apply without a reconnect when the
        // NVENC session can take them in place.
        if !pipeline_changed {
            self.apply_live_encoder_settings(&settings);
        }
        // Preview policy only: applies live even while a stream or recording runs.
        *self.shared.performance.lock() = settings.performance;
        self.settings = settings;
        Ok(())
    }

    pub fn set_scenes(&self, scenes: &SceneCollection) {
        // The deep comparison and the clone happen outside the lock: the render loop takes this
        // lock every frame and a collection can hold many items.
        replace_scenes(&self.shared.scenes, scenes);
    }

    /// Called from the render thread whenever a new preview frame is ready.
    pub fn set_frame_notify(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.frame_notify.lock() = Some(f);
    }

    /// Timings of the most recent frames, oldest first.
    ///
    /// Only populated while `FERROUS_PERF_LOG` is set: the render loop doesn't keep the ring
    /// otherwise, since nothing in the app reads it.
    pub fn frame_times(&self) -> Vec<FrameSample> {
        self.shared.frame_times.lock().iter().copied().collect()
    }

    /// Turns the UI previews on or off and sets their rate and size.
    pub fn set_preview_config(&self, cfg: PreviewConfig) {
        *self.shared.preview_cfg.lock() = cfg;
    }

    /// Studio mode: `Some(scene)` renders that scene as the editable preview.
    pub fn set_studio_scene(&self, scene: Option<usize>) {
        *self.shared.studio_scene.lock() = scene;
    }

    /// Turns the multiview renderer on or off (every scene, small, a few
    /// times a second; it starts the sources of scenes that aren't live).
    pub fn set_multiview(&self, on: bool) {
        self.shared.multiview.store(on, Ordering::Relaxed);
    }

    /// The newest small picture of each scene, by scene index.
    pub fn multiview_thumbs(&self) -> Vec<Option<Arc<PreviewFrame>>> {
        self.shared.multiview_thumbs.lock().clone()
    }

    /// Renders one scene item on its own (for a source projector or screenshot), about 30 times a
    /// second, until set to `None`. It shares the running source: nothing is captured twice.
    pub fn watch_source(&self, id: Option<u64>) {
        let mut w = self.shared.source_watch.lock();
        if *w != id {
            *w = id;
            *self.shared.source_view.lock() = None;
        }
    }

    /// The watched item's newest picture (RGBA), once one has been rendered.
    pub fn source_view(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.source_view.lock().clone()
    }

    pub fn studio_preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.studio_preview.lock().clone()
    }

    pub fn preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.preview.lock().clone()
    }

    /// The program preview as a texture the window can draw directly (only when the compositor runs
    /// on the window's device; see `ferrous_render::share_window_device`).
    pub fn window_preview(&self) -> Option<WindowPreview> {
        self.shared.window_preview.lock().clone()
    }

    /// [`Engine::window_preview`] for the vertical canvas.
    pub fn window_vertical_preview(&self) -> Option<WindowPreview> {
        self.shared.window_vertical_preview.lock().clone()
    }

    /// Native size and last error of each source, by scene item id.
    pub fn source_info(&self, id: u64) -> Option<((u32, u32), Option<String>)> {
        self.shared.source_info.lock().get(&id).cloned()
    }

    /// Running Ferrous Link outputs: name, port, live stats.
    pub fn link_stats(&self) -> Vec<(String, u16, Arc<ferrous_link::SenderStats>)> {
        self.shared
            .links
            .lock()
            .iter()
            .map(|l| (l.cfg.name.clone(), l.sender.port, l.sender.stats.clone()))
            .collect()
    }

    /// Smoothed per-source cost by scene item id.
    pub fn perf(&self) -> HashMap<u64, SourcePerf> {
        self.shared.perf.lock().clone()
    }

    /// System, Ferrous and helper-process resource usage (1 Hz).
    pub fn system(&self) -> ferrous_sysmon::Snapshot {
        self.shared.sysmon.snapshot()
    }

    /// Turns the 1 Hz system/GPU/process sampling on or off. The app calls this with the current
    /// Stats/Performance dock state on startup and whenever that changes, so nothing is sampled
    /// while no dock needs it. Cheap and safe to call every UI frame.
    ///
    /// The same docks read GPU pass timings, so this also turns them on (both renderers) only while
    /// one is open: timestamps cost a resolve, two buffer copies and a map per composition.
    pub fn set_system_monitor_active(&self, active: bool) {
        self.shared.sysmon.set_active(active);
        self.shared.timings.store(active, Ordering::Relaxed);
    }

    /// Whether the system monitor is currently sampling.
    pub fn is_system_monitor_active(&self) -> bool {
        self.shared.sysmon.is_active()
    }

    /// Helper process ids of running outputs: (label, pid).
    pub fn output_pids(&self) -> Vec<(String, u32)> {
        let o = self.shared.outputs.lock();
        let mut v = Vec::new();
        if let Some(s) = &o.stream {
            v.push(("Stream encoder".to_string(), s.pid()));
        }
        if let Some(r) = &o.record {
            v.push(("Recording encoder".to_string(), r.pid()));
        }
        if let Some((r, _)) = &o.replay {
            v.push(("Replay buffer encoder".to_string(), r.pid()));
        }
        if let Some((r, _)) = &o.replay_vertical {
            v.push(("Vertical replay encoder".to_string(), r.pid()));
        }
        for e in &o.extras {
            if let Some(out) = &e.output {
                v.push((format!("{} encoder", e.name), out.pid()));
            }
        }
        v
    }

    pub fn mixer(&self) -> Arc<Mixer> {
        self.audio.mixer.clone()
    }

    pub fn status(&self) -> EngineStatus {
        let mut st = self.shared.status.lock().clone();
        let outs = self.shared.outputs.lock();
        st.recording = output_status(outs.record.as_ref(), false);
        st.recording_path = outs.record_path.clone();
        st.streaming = output_status(outs.stream.as_ref(), outs.stream_retry.is_some());
        st
    }

    /// What the GPU NV12 output path did since the engine started (or since
    /// [`Engine::reset_nv12_stats`]): scaled conversions, canvas-size conversions and full BGRA
    /// read-backs of the program picture.
    pub fn nv12_stats(&self) -> Nv12Stats {
        let c = &self.shared.nv12_stats;
        Nv12Stats {
            scaled_frames: c.scaled_frames.load(Ordering::Relaxed),
            canvas_frames: c.canvas_frames.load(Ordering::Relaxed),
            bgra_readbacks: c.bgra_readbacks.load(Ordering::Relaxed),
        }
    }

    /// Zeroes [`Engine::nv12_stats`] (for measuring one recording/streaming session).
    pub fn reset_nv12_stats(&self) {
        let c = &self.shared.nv12_stats;
        c.scaled_frames.store(0, Ordering::Relaxed);
        c.canvas_frames.store(0, Ordering::Relaxed);
        c.bgra_readbacks.store(0, Ordering::Relaxed);
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        self.events.try_iter().collect()
    }

    pub fn is_recording(&self) -> bool {
        self.shared.outputs.lock().record.is_some()
    }

    pub fn is_streaming(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.stream.is_some() || o.stream_retry.is_some() || !o.extras.is_empty()
    }

    /// How many shared GPU encoders are live (one per unique encoded recipe in use). Zero when no
    /// output is on the in-process path, and smaller than the output count when settings match.
    pub fn gpu_encoder_hub_count(&self) -> usize {
        let mut hubs = self.shared.encoder_hubs.lock();
        hubs.retain(|e| e.hub.has_live_subscribers());
        hubs.len()
    }

    /// Extra destinations: (name, live, reconnecting, kbps, skipped).
    pub fn destination_status(&self) -> Vec<(String, bool, bool, f32, u64)> {
        self.shared
            .outputs
            .lock()
            .extras
            .iter()
            .map(|e| {
                let live = e.output.as_ref().is_some_and(|o| o.is_running());
                let (kbps, skipped) = e
                    .output
                    .as_ref()
                    .map(|o| {
                        (
                            o.stats.bitrate_kbps(),
                            o.stats.frames_skipped.load(Ordering::Relaxed),
                        )
                    })
                    .unwrap_or((0.0, 0));
                (e.name.clone(), live, e.retry_at.is_some(), kbps, skipped)
            })
            .collect()
    }

    pub fn vertical_preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.vertical_preview.lock().clone()
    }

    /// A handle for starting and stopping outputs from another thread, so the window never waits for
    /// FFmpeg or the GPU encoder to come up. It uses the settings as they are now.
    pub fn control(&self) -> Control {
        Control {
            shared: self.shared.clone(),
            audio: self.audio.clone(),
            settings: self.settings.clone(),
        }
    }

    pub fn start_recording(&self) -> anyhow::Result<PathBuf> {
        self.control().start_recording()
    }
    pub fn stop_recording(&self) {
        self.control().stop_recording()
    }
    pub fn start_streaming(&self) -> anyhow::Result<()> {
        self.control().start_streaming()
    }
    pub fn start_streaming_with(
        &self,
        session_keys: &HashMap<String, (String, String)>,
    ) -> anyhow::Result<()> {
        self.control().start_streaming_with(session_keys)
    }
    /// Like [`Self::start_streaming_with`], with this session's server and key for the main stream
    /// instead of the saved ones (a TikTok LIVE room).
    pub fn start_streaming_as(
        &self,
        session_keys: &HashMap<String, (String, String)>,
        main: Option<(String, String)>,
    ) -> anyhow::Result<()> {
        self.control().start_streaming_as(session_keys, main)
    }
    pub fn start_virtual_camera(&self) -> anyhow::Result<()> {
        self.control().start_virtual_camera()
    }
    pub fn stop_virtual_camera(&self) {
        self.control().stop_virtual_camera()
    }
    pub fn is_virtual_camera_active(&self) -> bool {
        self.shared.outputs.lock().vcam.is_some()
    }
    pub fn virtual_camera_status(&self) -> Option<(bool, u64)> {
        self.shared.outputs.lock().vcam.as_ref().map(|v| {
            (
                v.status.connected.load(Ordering::Relaxed),
                v.status.frames.load(Ordering::Relaxed),
            )
        })
    }
    pub fn is_replay_active(&self) -> bool {
        self.shared.outputs.lock().replay.is_some()
    }
    pub fn start_replay(&self) -> anyhow::Result<()> {
        self.control().start_replay()
    }
    pub fn stop_replay(&self) {
        self.control().stop_replay()
    }
    pub fn save_replay(&self) -> anyhow::Result<PathBuf> {
        self.control().save_replay()
    }
    pub fn stop_streaming(&self) {
        self.control().stop_streaming()
    }
}

/// See [`Engine::control`].
#[derive(Clone)]
pub struct Control {
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    settings: Settings,
}

impl Control {
    pub fn is_streaming(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.stream.is_some() || o.stream_retry.is_some() || !o.extras.is_empty()
    }

    fn ffmpeg(&self) -> PathBuf {
        ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path)
    }

    pub fn start_recording(&self) -> anyhow::Result<PathBuf> {
        let s = &self.settings;
        self.shared.sysmon.set_disk_path(&s.record.folder);
        std::fs::create_dir_all(&s.record.folder)?;
        let path = ferrous_output::recording_path(
            &s.record.folder,
            &s.record.filename_format,
            s.record.format,
        );
        let cfg = record_output_config(s, self.ffmpeg(), path.clone());
        let out = start_output(&self.shared, &self.audio, cfg)?;
        let mut o = self.shared.outputs.lock();
        o.record = Some(out);
        o.record_path = Some(path.clone());
        Ok(path)
    }

    pub fn stop_recording(&self) {
        let (out, path) = {
            let mut o = self.shared.outputs.lock();
            (o.record.take(), o.record_path.take())
        };
        if let Some(out) = out {
            let events = self.shared.events.clone();
            // Finalising can take a few seconds; never block the UI on it.
            thread::spawn(move || match out.stop() {
                Ok(()) => {
                    let p = path.map(|p| p.display().to_string()).unwrap_or_default();
                    let _ = events.try_send(EngineEvent::Info(format!("Recording saved: {p}")));
                }
                Err(e) => {
                    let _ = events.try_send(EngineEvent::Error(format!("Recording failed: {e}")));
                }
            });
        }
    }

    pub fn start_streaming(&self) -> anyhow::Result<()> {
        self.start_streaming_with(&HashMap::new())
    }

    /// Starts the main stream (if a server is set) and every enabled extra
    /// destination. `session_keys` supplies server/key, by destination name,
    /// for destinations that ask each time.
    pub fn start_streaming_with(
        &self,
        session_keys: &HashMap<String, (String, String)>,
    ) -> anyhow::Result<()> {
        self.start_streaming_as(session_keys, None)
    }

    /// Starts streaming; `main` replaces the saved server and key of the main stream for this session.
    pub fn start_streaming_as(
        &self,
        session_keys: &HashMap<String, (String, String)>,
        main: Option<(String, String)>,
    ) -> anyhow::Result<()> {
        let owned = main.map(|(server, key)| {
            let mut s = self.settings.clone();
            s.stream.server = server;
            s.stream.key = key;
            s
        });
        let s = owned.as_ref().unwrap_or(&self.settings);
        let enabled: Vec<&ferrous_core::StreamDestination> =
            s.destinations.iter().filter(|d| d.enabled).collect();
        if s.stream.server.trim().is_empty() && enabled.is_empty() {
            anyhow::bail!("set a stream server in Settings > Stream first");
        }
        let mut errors = Vec::new();
        let mut extras = Vec::new();
        for d in enabled {
            let (server, key) = match session_keys.get(&d.name) {
                Some((sv, k)) => (sv.clone(), k.clone()),
                None if d.ask_each_time => {
                    errors.push(format!(
                        "{}: needs this session's server URL and stream key",
                        d.name
                    ));
                    continue;
                }
                None => (d.server.clone(), d.key.clone()),
            };
            if server.trim().is_empty() {
                errors.push(format!("{}: no server URL", d.name));
                continue;
            }
            let vertical = d.canvas == ferrous_core::Canvas::Vertical;
            let (bw, bh) = match (vertical, s.video.vertical) {
                (true, Some(v)) => v,
                (true, None) => {
                    errors.push(format!(
                        "{}: turn on the vertical canvas in Settings > Video",
                        d.name
                    ));
                    continue;
                }
                (false, _) => (s.video.base_width, s.video.base_height),
            };
            let (ow, oh) = if d.output_width == 0 || d.output_height == 0 {
                (bw, bh)
            } else {
                (d.output_width & !1, d.output_height & !1)
            };
            let cfg = OutputConfig {
                ffmpeg: self.ffmpeg(),
                target: Target::Stream {
                    url: ferrous_output::stream_url(&server, &key),
                },
                video: ferrous_core::VideoSettings {
                    base_width: bw,
                    base_height: bh,
                    output_width: ow,
                    output_height: oh,
                    ..s.video.clone()
                },
                encoder: d.encoder.clone(),
                audio_codec: ferrous_core::AudioCodec::Aac,
                audio_bitrate_kbps: d.audio_bitrate_kbps,
                audio_tracks: vec![d.audio_track],
            };
            let started = start_output_on(&self.shared, &self.audio, cfg.clone(), vertical);
            match started {
                Ok(out) => extras.push(ExtraStream {
                    name: d.name.clone(),
                    vertical,
                    cfg,
                    output: Some(out),
                    attempts: 0,
                    retry_at: None,
                    starting: false,
                }),
                Err(e) => errors.push(format!("{}: {e}", d.name)),
            }
        }
        if !extras.is_empty() {
            self.shared.outputs.lock().extras = extras;
        }
        for e in &errors {
            let _ = self
                .shared
                .events
                .try_send(EngineEvent::Error(format!("Destination not started: {e}")));
        }
        if s.stream.server.trim().is_empty() {
            return if self.is_streaming() {
                Ok(())
            } else {
                Err(anyhow::anyhow!(errors.join("; ")))
            };
        }
        let cfg = stream_output_config(s, self.ffmpeg());
        let out = start_output(&self.shared, &self.audio, cfg.clone())?;
        let mut o = self.shared.outputs.lock();
        o.stream = Some(out);
        o.stream_retry = None;
        drop(o);
        *self.shared.stream_config.lock() = Some(cfg);
        Ok(())
    }

    /// Starts the virtual camera ("Ferrous Studio Virtual Camera", 1080p30).
    /// On Windows this registers the camera with the system (Windows 11,
    /// camera source installed); frames flow once an app opens it.
    pub fn start_virtual_camera(&self) -> anyhow::Result<()> {
        if self.shared.outputs.lock().vcam.is_some() {
            return Ok(());
        }
        #[cfg(windows)]
        let camera = Some(ferrous_vcam::win::Camera::start()?);
        let (tx, rx) = crossbeam_channel::bounded::<VideoFrame>(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let status = Arc::new(VcamStats::default());
        let thread = {
            let (stop, status) = (stop.clone(), status.clone());
            thread::Builder::new()
                .name("virtual-camera".into())
                .spawn(move || vcam_worker(rx, stop, status))?
        };
        self.shared.outputs.lock().vcam = Some(VirtualCamera {
            tx,
            stop,
            thread: Some(thread),
            status,
            last_sent: Instant::now() - Duration::from_secs(1),
            #[cfg(windows)]
            camera,
        });
        let _ = self
            .shared
            .events
            .try_send(EngineEvent::Info("Virtual camera started".into()));
        Ok(())
    }

    pub fn stop_virtual_camera(&self) {
        let v = self.shared.outputs.lock().vcam.take();
        drop(v);
    }

    pub fn is_virtual_camera_active(&self) -> bool {
        self.shared.outputs.lock().vcam.is_some()
    }

    /// (connected to a camera app, frames sent) while the camera is on.
    pub fn virtual_camera_status(&self) -> Option<(bool, u64)> {
        self.shared.outputs.lock().vcam.as_ref().map(|v| {
            (
                v.status.connected.load(Ordering::Relaxed),
                v.status.frames.load(Ordering::Relaxed),
            )
        })
    }

    pub fn is_replay_active(&self) -> bool {
        self.shared.outputs.lock().replay.is_some()
    }

    /// Starts keeping the last `settings.replay.seconds` in rolling segments.
    pub fn start_replay(&self) -> anyhow::Result<()> {
        let s = &self.settings;
        let dir = ferrous_core::paths::config_dir().join(format!("replay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let seg = REPLAY_SEGMENT_SECS;
        let cfg = OutputConfig {
            ffmpeg: self.ffmpeg(),
            target: Target::Replay {
                dir: dir.clone(),
                segment_secs: seg,
                count: s.replay.seconds.div_ceil(seg) + 3,
            },
            video: s.video.clone(),
            encoder: s.effective_record_encoder().clone(),
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: s.record.audio_bitrate_kbps,
            audio_tracks: ferrous_output::tracks_from_mask(s.record.audio_tracks),
        };
        let out = start_output(&self.shared, &self.audio, cfg.clone())?;
        self.shared.outputs.lock().replay = Some((out, dir.clone()));
        if let (true, Some((vw, vh))) = (s.replay.vertical_too, s.video.vertical) {
            let vdir = dir.with_extension("vertical");
            let _ = std::fs::remove_dir_all(&vdir);
            std::fs::create_dir_all(&vdir)?;
            let vcfg = OutputConfig {
                target: Target::Replay {
                    dir: vdir.clone(),
                    segment_secs: seg,
                    count: s.replay.seconds.div_ceil(seg) + 3,
                },
                video: ferrous_core::VideoSettings {
                    base_width: vw,
                    base_height: vh,
                    output_width: vw,
                    output_height: vh,
                    ..s.video.clone()
                },
                ..cfg
            };
            let vout = start_output_on(&self.shared, &self.audio, vcfg.clone(), true)?;
            self.shared.outputs.lock().replay_vertical = Some((vout, vdir));
        }
        Ok(())
    }

    pub fn stop_replay(&self) {
        let rv = self.shared.outputs.lock().replay_vertical.take();
        if let Some((out, dir)) = rv {
            thread::spawn(move || {
                let _ = out.stop();
                let _ = std::fs::remove_dir_all(dir);
            });
        }
        let r = self.shared.outputs.lock().replay.take();
        if let Some((out, dir)) = r {
            thread::spawn(move || {
                let _ = out.stop();
                let _ = std::fs::remove_dir_all(dir);
            });
        }
    }

    /// Saves the buffered history to the recordings folder (in the background).
    pub fn save_replay(&self) -> anyhow::Result<PathBuf> {
        let dir = match &self.shared.outputs.lock().replay {
            Some((_, d)) => d.clone(),
            None => anyhow::bail!("the replay buffer isn't running"),
        };
        let s = &self.settings;
        std::fs::create_dir_all(&s.record.folder)?;
        let stem = format!("Replay {}", chrono_like_now());
        let out = s
            .record
            .folder
            .join(format!("{stem}.{}", s.replay.format.extension()));
        let (ffmpeg, secs, fmt, events, path) = (
            self.ffmpeg(),
            s.replay.seconds,
            s.replay.format,
            self.shared.events.clone(),
            out.clone(),
        );
        if let Some((_, vdir)) = &self.shared.outputs.lock().replay_vertical {
            let vpath = s
                .record
                .folder
                .join(format!("{stem} (vertical).{}", s.replay.format.extension()));
            let (ffmpeg, vdir, events) = (ffmpeg.clone(), vdir.clone(), events.clone());
            thread::spawn(move || {
                match ferrous_output::save_replay(
                    &ffmpeg,
                    &vdir,
                    secs,
                    REPLAY_SEGMENT_SECS,
                    &vpath,
                    fmt,
                ) {
                    Ok(()) => {
                        let _ = events.try_send(EngineEvent::Info(format!(
                            "Vertical clip saved: {}",
                            vpath.display()
                        )));
                    }
                    Err(e) => {
                        let _ = events
                            .try_send(EngineEvent::Error(format!("Vertical clip failed: {e}")));
                    }
                }
            });
        }
        thread::spawn(move || {
            match ferrous_output::save_replay(&ffmpeg, &dir, secs, REPLAY_SEGMENT_SECS, &path, fmt)
            {
                Ok(()) => {
                    let _ = events.try_send(EngineEvent::Info(format!(
                        "Replay saved: {}",
                        path.display()
                    )));
                }
                Err(e) => {
                    let _ = events.try_send(EngineEvent::Error(format!("Replay save failed: {e}")));
                }
            }
        });
        Ok(out)
    }

    pub fn stop_streaming(&self) {
        *self.shared.stream_config.lock() = None;
        let extras = std::mem::take(&mut self.shared.outputs.lock().extras);
        if !extras.is_empty() {
            thread::spawn(move || {
                for e in extras {
                    if let Some(o) = e.output {
                        let _ = o.stop();
                    }
                }
            });
        }
        let out = {
            let mut o = self.shared.outputs.lock();
            o.stream_retry = None;
            o.stream.take()
        };
        if let Some(out) = out {
            let events = self.shared.events.clone();
            thread::spawn(move || {
                if let Err(e) = out.stop() {
                    log::warn!("stream stop: {e}");
                }
                let _ = events.try_send(EngineEvent::Info("Stream ended".into()));
            });
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop_streaming();
        if let Some((r, dir)) = self.shared.outputs.lock().replay_vertical.take() {
            let _ = r.stop();
            let _ = std::fs::remove_dir_all(dir);
        }
        if let Some((r, dir)) = self.shared.outputs.lock().replay.take() {
            let _ = r.stop();
            let _ = std::fs::remove_dir_all(dir);
        }
        let rec = self.shared.outputs.lock().record.take();
        if let Some(rec) = rec {
            // On exit, finish the file synchronously so it isn't truncated.
            let _ = rec.stop();
        }
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.render.take() {
            let _ = h.join();
        }
    }
}

fn apply_device_audio(audio: &AudioEngine, settings: &Settings) {
    let a = &settings.audio;
    if let Some(c) = audio.mixer.channel("desktop") {
        c.set_volume(a.desktop_volume);
        c.set_muted(a.desktop_muted);
        c.set_filters(&a.desktop_filters);
        c.set_tracks(a.desktop_tracks);
        c.set_monitor(monitor_mode(a.desktop_monitor));
        c.set_delay_ms(a.desktop_delay_ms);
    }
    if let Some(c) = audio.mixer.channel("mic") {
        c.set_volume(a.mic_volume);
        c.set_muted(a.mic_muted);
        c.set_filters(&a.mic_filters);
        c.set_tracks(a.mic_tracks);
        c.set_monitor(monitor_mode(a.mic_monitor));
        c.set_delay_ms(a.mic_delay_ms);
    }
    // Everything about an extra channel except its device/loopback/enabled (which need the
    // stream reopened, see `audio_devices_changed`) is adjustable live, the same as above.
    for e in &a.extra_inputs {
        if let Some(c) = audio.mixer.channel(&e.id) {
            c.set_volume(e.volume);
            c.set_muted(e.muted);
            c.set_filters(&e.filters);
            c.set_tracks(e.tracks);
            c.set_monitor(monitor_mode(e.monitor));
            c.set_delay_ms(e.delay_ms);
        }
    }
}

fn monitor_mode(v: u8) -> ferrous_audio::MonitorMode {
    match v {
        1 => ferrous_audio::MonitorMode::MonitorOnly,
        2 => ferrous_audio::MonitorMode::MonitorAndOutput,
        _ => ferrous_audio::MonitorMode::Off,
    }
}

fn audio_devices_changed(a: &Settings, b: &Settings) -> bool {
    // Extra channels compared on id/device/loopback/enabled only: a volume or mute change (or
    // adding/removing a group label) must not restart every audio device and drop a few frames
    // of sound, the same as desktop/mic volume changes don't.
    let extra_shape = |s: &Settings| -> Vec<(String, String, bool, bool)> {
        s.audio
            .extra_inputs
            .iter()
            .map(|e| (e.id.clone(), e.device.clone(), e.loopback, e.enabled))
            .collect()
    };
    a.audio.desktop_device != b.audio.desktop_device
        || a.audio.mic_device != b.audio.mic_device
        || a.audio.desktop_enabled != b.audio.desktop_enabled
        || a.audio.mic_enabled != b.audio.mic_enabled
        || a.audio.monitor_device != b.audio.monitor_device
        || extra_shape(a) != extra_shape(b)
}

fn output_status(o: Option<&Output>, reconnecting: bool) -> OutputStatus {
    match o {
        Some(o) => OutputStatus {
            active: true,
            reconnecting,
            elapsed: o.elapsed(),
            bitrate_kbps: o.stats.bitrate_kbps(),
            speed: o.stats.speed(),
            frames_written: o.stats.frames_written.load(Ordering::Relaxed),
            frames_skipped: o.stats.frames_skipped.load(Ordering::Relaxed),
        },
        None => OutputStatus {
            reconnecting,
            ..Default::default()
        },
    }
}

fn spawn_render(
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    settings: &Settings,
) -> JoinHandle<()> {
    let video = settings.video.clone();
    let ffmpeg = ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path);
    thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            // The compositor's parallel work gets a pool of its own, which
            // this thread joins. On the shared global pool, Ferrous Link's JPEG
            // encoder, filters and previews queue alongside it, and a frame
            // could wait mid-composite for their work to finish.
            let threads = thread::available_parallelism().map_or(4, |n| n.get());
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .use_current_thread()
                .thread_name(|i| format!("compose-{i}"))
                .build()
                .map_err(|e| log::warn!("render pool: {e}; using the shared pool"))
                .ok();
            // Only this thread runs above normal priority. Raising the whole pool made every
            // compose worker compete with the sources it feeds (and with the OS), while the work
            // here is already bounded to one frame.
            raise_thread_priority();
            match &pool {
                Some(p) => p.install(|| render_loop(shared, audio, video, ffmpeg)),
                None => render_loop(shared, audio, video, ffmpeg),
            }
            drop(pool);
        })
        .expect("spawn render thread")
}

/// Converts program frames to 1080p NV12 and writes them for the camera.
fn vcam_worker(
    rx: crossbeam_channel::Receiver<VideoFrame>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    status: Arc<VcamStats>,
) {
    let mut producer: Option<ferrous_vcam::Producer> = None;
    let mut last_try = Instant::now() - Duration::from_secs(5);
    let mut conv: Option<((u32, u32), ferrous_output::convert::Converter)> = None;
    let mut nv12 = Vec::new();
    let mut last_src: Option<Arc<Vec<u8>>> = None;
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if producer.is_none() && last_try.elapsed() > Duration::from_secs(1) {
            last_try = Instant::now();
            producer = ferrous_vcam::Producer::open().ok();
            status
                .connected
                .store(producer.is_some(), Ordering::Relaxed);
        }
        let Some(p) = &producer else { continue };
        // The same buffer as last time (a static scene): the NV12 we
        // already have is still right, so just publish it again.
        if same_buffer(&last_src, &frame) && !nv12.is_empty() {
            p.write(&nv12);
            status.frames.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        last_src = Some(frame.data.clone());
        let size = (frame.width, frame.height);
        if conv.as_ref().map(|c| c.0) != Some(size) {
            conv = Some((
                size,
                ferrous_output::convert::Converter::new(
                    size,
                    (ferrous_vcam::WIDTH, ferrous_vcam::HEIGHT),
                    ferrous_output::convert::YuvLayout::Nv12,
                ),
            ));
        }
        conv.as_ref().unwrap().1.convert(&frame.data, &mut nv12);
        p.write(&nv12);
        status.frames.fetch_add(1, Ordering::Relaxed);
    }
}

/// True when `frame` is the very buffer last used (nothing new to show).
fn same_buffer(last: &Option<Arc<Vec<u8>>>, frame: &VideoFrame) -> bool {
    last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &frame.data))
}

/// Whether the program picture must be read back as BGRA for the virtual camera on this frame.
///
/// The camera takes whole frames at 30 fps, so only frames around its next send need the read-back.
/// Without pipelining the read-back is this frame's picture, so only a due frame asks for it. With
/// pipelined read-back the picture returned now was requested last frame, so a frame that is not
/// due but whose next frame will be asks now, and a due frame asks again only when the previous
/// frame asked for nothing (otherwise its picture is already on the way). At a canvas rate equal to
/// the camera's every frame is due, so each one requests the picture for the next.
fn vcam_wants_bgra(
    since_last: Duration,
    interval: Duration,
    period: Duration,
    pipelined: bool,
    previous_read_back: bool,
) -> bool {
    let due = since_last >= interval;
    if !pipelined {
        return due;
    }
    if due {
        period >= interval || !previous_read_back
    } else {
        since_last + period >= interval
    }
}

/// Frames between previews: every frame when uncapped, else the cap rounded down as a divisor of the
/// render rate (a 30 fps cap on a 60 fps canvas is every second frame).
fn preview_divisor(max_fps: u32, fps: u32) -> u64 {
    if max_fps == 0 {
        1
    } else {
        u64::from(fps.div_ceil(max_fps.max(1)))
    }
}

/// Whether a preview is made on this rendered frame.
fn preview_is_due(pcfg: &PreviewConfig, frame_no: u64, fps: u32) -> bool {
    pcfg.enabled && frame_no.is_multiple_of(preview_divisor(pcfg.max_fps, fps))
}

/// Whether this canvas must draw its GPU preview now, including the frame before a due one: with
/// pipelined read-back the frame returned now was drawn last time, so its preview must have been.
fn canvas_preview_soon(due: bool, next_due: bool, pipelined: bool, shown: bool) -> bool {
    shown && (due || (pipelined && next_due))
}

/// Whether the vertical canvas's own preview is due (it is drawn only when the UI shows it).
fn vertical_preview_due(preview_due: bool, pcfg: &PreviewConfig) -> bool {
    preview_due && pcfg.vertical
}

/// Whether the vertical canvas has anything to make this frame: an output or transition needs it,
/// or its preview is due. (Its preview's cap used to be ignored, so it composed every frame.)
fn vertical_needed(
    preview_due: bool,
    pcfg: &PreviewConfig,
    outputs: bool,
    transition: bool,
) -> bool {
    outputs || transition || vertical_preview_due(preview_due, pcfg)
}

/// Whether studio mode needs the studio canvas composed this frame (only when its preview is due).
fn studio_preview_on(studio: Option<usize>, preview_due: bool) -> bool {
    studio.is_some() && preview_due
}

/// One NV12 geometry a compositor must make this frame: the even-rounded output size and whether it
/// is JPEG's YCbCr (BT.601 full range) instead of video's (BT.709 limited). The two differ in the
/// bytes, so the same size in both is two geometries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Nv12Request {
    size: (u32, u32),
    jfif: bool,
}

impl Nv12Request {
    fn video(size: (u32, u32)) -> Self {
        Self {
            size: even_size(size),
            jfif: false,
        }
    }

    fn jfif(size: (u32, u32)) -> Self {
        Self {
            size: even_size(size),
            jfif: true,
        }
    }
}

/// 4:2:0 needs even sides; the GPU conversion rounds down the same way.
fn even_size(size: (u32, u32)) -> (u32, u32) {
    ((size.0 & !1).max(2), (size.1 & !1).max(2))
}

/// The distinct geometries in first-use order. Each gets one GPU conversion per frame, shared by
/// every consumer that asks for it ([`GpuCompositor::convert_nv12_for`]).
fn distinct_nv12(requests: impl IntoIterator<Item = Nv12Request>) -> Vec<Nv12Request> {
    let mut out: Vec<Nv12Request> = Vec::new();
    for r in requests {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// The program picture carrying the shared NV12 bytes for `request`, when this frame made them.
/// Without a request or a view the frame is handed over as composed: that is the single-geometry
/// path (whose frame already carries its NV12) or a consumer that truly needs BGRA.
fn frame_with_nv12(
    frame: &VideoFrame,
    request: Option<Nv12Request>,
    views: &[(Nv12Request, ferrous_render::Nv12View)],
) -> VideoFrame {
    let Some(req) = request else {
        return frame.clone();
    };
    let Some((_, view)) = views.iter().find(|(r, _)| *r == req) else {
        return frame.clone();
    };
    let mut out = frame.clone();
    out.nv12 = Some(view.data().clone());
    out.nv12_jfif = req.jfif;
    out
}

/// The NV12 a Program Link gets from the program picture: video NV12 at the canvas for a Hardware
/// Link fed the canvas (not an external stream input), and JPEG's YCbCr at the Link's own output
/// size for a 4:2:0 JPEG Link. The compositor scales that conversion in the same GPU pass, so a
/// 1440p canvas can feed a 1080p receiver without a canvas-sized JPEG and without a BGRA read-back
/// and CPU scale. Every other Link keeps its own conversion from BGRA (full chroma, or lossless).
fn program_link_nv12(
    cfg: &ferrous_core::LinkOutputSettings,
    external_input: bool,
    canvas: (u32, u32),
) -> Option<Nv12Request> {
    let target = if cfg.width == 0 || cfg.height == 0 {
        canvas
    } else {
        even_size((cfg.width, cfg.height))
    };
    match cfg.codec {
        ferrous_core::LinkCodec::Hardware { .. } if !external_input && target == canvas => {
            Some(Nv12Request::video(canvas))
        }
        ferrous_core::LinkCodec::Jpeg {
            full_chroma: false, ..
        } => Some(Nv12Request::jfif(target)),
        _ => None,
    }
}

/// Which preview a frame is for.
#[derive(Clone, Copy)]
enum PreviewKind {
    Program = 0,
    Vertical = 1,
    Studio = 2,
}

/// Per preview kind: the frame to show, the width to make it, its serial.
type PreviewSlots = [Option<(VideoFrame, u32, u64)>; 3];

/// A stinger/matte source that is either ready or still being created on a worker.
type StartedSource = (
    Option<Box<dyn Source>>,
    Option<Receiver<anyhow::Result<Box<dyn Source>>>>,
);

/// Makes the UI previews (downscale + RGBA) on its own thread, so the render
/// thread only hands over a frame pointer. Each kind has a one-frame slot:
/// if the worker falls behind, the newest frame wins.
struct PreviewWorker {
    jobs: Arc<Mutex<PreviewSlots>>,
    wake: crossbeam_channel::Sender<()>,
}

impl PreviewWorker {
    fn start(shared: Arc<Shared>) -> Self {
        let jobs: Arc<Mutex<PreviewSlots>> = Arc::default();
        let (wake, woken) = crossbeam_channel::bounded::<()>(1);
        let j = jobs.clone();
        let _ = thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                while woken.recv().is_ok() {
                    let pending = std::mem::take(&mut *j.lock());
                    for (kind, job) in pending.into_iter().enumerate() {
                        let Some((frame, width, serial)) = job else {
                            continue;
                        };
                        let (w, h, rgba) = ferrous_render::preview_rgba(&frame, width);
                        let p = Some(Arc::new(PreviewFrame {
                            width: w,
                            height: h,
                            rgba,
                            serial,
                        }));
                        match kind {
                            0 => *shared.preview.lock() = p,
                            1 => *shared.vertical_preview.lock() = p,
                            _ => *shared.studio_preview.lock() = p,
                        }
                    }
                    if let Some(f) = shared.frame_notify.lock().clone() {
                        f();
                    }
                }
            });
        Self { jobs, wake }
    }

    fn submit(&self, kind: PreviewKind, frame: &VideoFrame, width: u32, serial: u64) {
        self.jobs.lock()[kind as usize] = Some((frame.clone(), width, serial));
        let _ = self.wake.try_send(());
    }
}

/// Rendering ahead of encoders, previews and background work keeps frame
/// times steady when the CPU is busy (a game, encoders, Ferrous Link).
/// Windows: above-normal priority. Elsewhere raising needs privileges, so
/// threads stay at the default.
fn raise_thread_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Keeps Windows from sleeping or blanking the display while Ferrous is streaming or recording
/// (OBS does the same). The state belongs to the calling thread, so it is set and cleared there.
struct KeepAwake(bool);

impl KeepAwake {
    fn set(&mut self, on: bool) {
        if on == self.0 {
            return;
        }
        self.0 = on;
        #[cfg(windows)]
        // SAFETY: plain Win32 call that only changes this thread's execution-state request.
        unsafe {
            use windows::Win32::System::Power::{
                SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
            };
            SetThreadExecutionState(if on {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS
            });
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Asks Windows to schedule this process's GPU work ahead of other
/// programs' (the same call OBS makes): rendering lag shrinks when a game
/// uses the whole GPU. "Realtime" needs administrator rights, so "high" is
/// the fallback. No-op elsewhere.
fn raise_gpu_priority() {
    #[cfg(windows)]
    unsafe {
        #[link(name = "gdi32")]
        extern "system" {
            fn D3DKMTSetProcessSchedulingPriorityClass(process: isize, class: i32) -> i32;
        }
        let me = windows::Win32::System::Threading::GetCurrentProcess().0 as isize;
        for (class, name) in [(4, "high"), (5, "realtime")] {
            if D3DKMTSetProcessSchedulingPriorityClass(me, class) >= 0 {
                log::info!("GPU scheduling priority: {name}");
                return;
            }
        }
        log::warn!("couldn't raise the GPU scheduling priority");
    }
}

/// Frames of timing history kept (10 s at 60 fps).
const FRAME_HISTORY: usize = 600;

/// Whether GPU pass timings should run: while the Stats/Performance docks are open, or always when
/// the environment asked for the numbers (`FERROUS_GPU_STATS` / `FERROUS_PERF_LOG`, seen as `forced`
/// in the compositors' startup state) regardless of the docks.
fn timings_wanted(dock: bool, forced: bool) -> bool {
    dock || forced
}

/// What one deferred auxiliary preview key stands for. A multiview thumbnail is identified by its
/// scene's name, so reordering the scene list doesn't hand a scene's picture to another thumbnail;
/// the source projector is identified by the watched item's id, so switching sources gets a fresh
/// key instead of the old source's picture.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AuxPreviewId {
    Multiview(String),
    Projector(u64),
}

/// How many deferred auxiliary keys the engine keeps alive at once. It matches the renderer's own
/// bound (`AUX_DEFERRED_MAX`, 8): the engine never grows the key set past what the renderer can keep
/// in flight, so the renderer's LRU never evicts a key the engine still updates.
const AUX_PREVIEW_KEYS_MAX: usize = 32;

/// One stable key per auxiliary preview widget (P0-3). Keys are allocated the first time a widget
/// asks and reused on every later frame — never one key per frame, which would be a new widget to
/// the renderer on every call and leave its one-call-late picture never handed back. Keys are never
/// reused for a different widget either (that would hand one widget's picture to another); a widget
/// that fell out of the bounded live set simply primes again. The live set keeps its least recently
/// used `AUX_PREVIEW_KEYS_MAX` widgets, like the renderer's own LRU.
struct AuxPreviewKeys {
    next: u64,
    uses: u64,
    /// `(widget, key, last use)`.
    live: Vec<(AuxPreviewId, u64, u64)>,
}

impl AuxPreviewKeys {
    fn new() -> Self {
        Self {
            next: 1,
            uses: 0,
            live: Vec::new(),
        }
    }

    /// The key for `id`, allocated on first sight and stable afterwards.
    fn key(&mut self, id: AuxPreviewId) -> u64 {
        self.uses += 1;
        if let Some((_, key, used)) = self.live.iter_mut().find(|(w, _, _)| *w == id) {
            *used = self.uses;
            return *key;
        }
        let key = self.next;
        self.next += 1;
        self.live.push((id, key, self.uses));
        while self.live.len() > AUX_PREVIEW_KEYS_MAX {
            let Some((i, _)) = self
                .live
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, _, used))| *used)
            else {
                break;
            };
            self.live.swap_remove(i);
        }
        key
    }
}

fn render_loop(
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    video: ferrous_core::VideoSettings,
    ffmpeg_path: PathBuf,
) {
    let fps = video.fps.clamp(1, 240);
    let period = Duration::from_secs_f64(1.0 / fps as f64);
    let (mut compositor, gpu_error) = Renderer::new(
        video.base_width,
        video.base_height,
        video.renderer != ferrous_core::RendererMode::Cpu,
    );
    if let Some(e) = gpu_error {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "GPU compositor unavailable, using CPU: {e}"
        )));
    }
    shared.status.lock().renderer = compositor.describe();
    // Windows capture keeps frames on the GPU whenever this compositor can draw them (a DX12
    // compositor on the capture's GPU); otherwise captures make CPU frames only, not both.
    let mut gpu_capture = compositor.takes_gpu_frames();
    ferrous_capture::set_gpu_capture(gpu_capture);
    // Link pictures stay on the GPU when asked for and this compositor can draw shared textures.
    let mut gpu_link = video.gpu_link_frames && gpu_capture;
    ferrous_link::set_gpu_frames(if gpu_link {
        compositor.adapter_luid()
    } else {
        None
    });
    // GPU path: have it convert to NV12 for encoders (when one will use it)
    // and read results back a frame late instead of waiting on the GPU.
    if video.gpu_priority {
        raise_gpu_priority();
    }
    let on_gpu = compositor.is_gpu();
    ferrous_output::set_gpu_nv12(on_gpu);
    compositor.set_nv12(on_gpu);
    // Read GPU results a frame late instead of waiting for them (always: waiting only adds stalls).
    let pipelined_readback = on_gpu;
    let mut vertical: Option<((u32, u32), Renderer)> = video.vertical.map(|(w, h)| {
        let (w, h) = (w & !1, h & !1);
        (
            (w, h),
            Renderer::new(w, h, video.renderer != ferrous_core::RendererMode::Cpu).0,
        )
    });
    // Whether timings were on at startup because `FERROUS_GPU_STATS` / `FERROUS_PERF_LOG` asked for
    // them: the docks below can turn timings on and off, but never off when the environment did.
    let timings_forced = compositor.timings_enabled();
    let mut cache: HashMap<u64, CachedSource> = HashMap::new();
    let env = SourceEnv {
        fps,
        ffmpeg: ffmpeg_path,
        mixer: audio.mixer.clone(),
        canvas: (video.base_width, video.base_height),
        vertical_canvas: vertical.as_ref().map(|(size, _)| *size),
    };
    let mut next = Instant::now();
    let mut serial = 0u64;
    // Previews go out every `divisor`-th rendered frame. Counting frames
    // (not timing them) keeps the gaps even: a ">= 33 ms" timer against a
    // 33.3 ms frame period skipped whole frames whenever one came in early.
    let mut frame_no: u64 = 0;
    let mut last_supervise = Instant::now();
    let mut fps_window = (Instant::now(), 0u32);
    let mut lagged = 0u64;
    let mut render_ms_avg = 0f32;
    let mut max_frame_ms = 0f32;
    let mut stalls_seen = 0u64;
    // `FERROUS_PERF_LOG=1` writes a timing summary to the log every few seconds (see `PerfLog`).
    let mut perf_log = std::env::var_os("FERROUS_PERF_LOG")
        .filter(|v| !v.is_empty() && v != "0")
        .map(|_| PerfLog::new());
    // The program index and the collection it was taken from (a pointer
    // copy), so a transition can start from the scene as it was.
    let mut last_program: Option<(usize, Arc<SceneCollection>)> = None;
    let mut transition: Option<ActiveTransition> = None;
    // Reused by the vertical canvas's blend (the program one lives in `ActiveTransition`).
    let mut v_transition_scratch: Option<Arc<Vec<u8>>> = None;
    let mut last_synced: Option<Arc<SceneCollection>> = None;
    // Which canvases the last frame drew; decides which of the program scene's items need to run.
    let mut canvas_use = CanvasUse::BOTH;
    let mut last_sync = Instant::now();
    let (mut last_multiview, mut multiview_next) = (Instant::now(), 0usize);
    let mut last_source_view = Instant::now();
    // Low mode's automatic preview step-down, and the mode it was last reset for.
    let mut adaptive = AdaptivePreview::new(Instant::now());
    let mut adaptive_mode = *shared.performance.lock();
    // The stable one-per-widget keys the deferred auxiliary previews (multiview, projector) use.
    let mut aux_keys = AuxPreviewKeys::new();
    // Buffers the previews were last made from: an unchanged canvas (a
    // memoised static scene) needs no new preview and no texture upload.
    let mut preview_src: Option<Arc<Vec<u8>>> = None;
    let mut vpreview_src: Option<Arc<Vec<u8>>> = None;
    let mut studio_src: Option<Arc<Vec<u8>>> = None;
    // The last composed picture with CPU pixels: the virtual camera re-publishes it on frames where
    // no BGRA read-back was made (it takes whole frames at 30 fps, not every composed frame).
    let mut vcam_last: Option<VideoFrame> = None;
    let vcam_interval = Duration::from_millis(1000 / ferrous_vcam::FPS as u64 - 2);
    // Whether the last program picture was read back as BGRA: with pipelined read-back that is
    // this frame's picture, so the virtual camera's deadline can avoid asking for one already
    // on its way.
    let mut last_program_bgra = false;
    let mut last_start: Option<Instant> = None;
    let previews = PreviewWorker::start(shared.clone());
    let (mut keep_awake, mut awake_check) = (KeepAwake(false), Instant::now());

    while !shared.stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now.duration_since(awake_check) >= Duration::from_secs(1) {
            awake_check = now;
            let o = shared.outputs.lock();
            keep_awake.set(
                o.record.is_some()
                    || o.stream.is_some()
                    || o.stream_retry.is_some()
                    || !o.extras.is_empty(),
            );
        }
        if next > now {
            thread::sleep(next - now);
        } else if now - next > period * 2 {
            // Missed deadlines: skip ahead rather than burst, and count it. Advance the video clock
            // too: the NVENC frame number is what timestamps the output, so leaving it at one frame
            // per loop iteration makes video fall behind the real-time audio after any stall.
            let missed = ((now - next).as_secs_f64() / period.as_secs_f64()) as u64;
            lagged += missed;
            frame_no += missed;
            next = now;
        }
        next += period;
        let t0 = Instant::now();
        let interval_ms = last_start.map_or(0.0, |l: Instant| (t0 - l).as_secs_f32() * 1000.0);
        last_start = Some(t0);
        // Stage timing only feeds `FERROUS_PERF_LOG`; without it every `lap` is two clock reads
        // the app never shows.
        let mut laps = perf_log.is_some().then(Laps::new);
        frame_no += 1;
        // GPU pass timings only while a dock reads them (`set_system_monitor_active`), or when the
        // environment asked for them. Cheap when unchanged: `set_timings` returns at once.
        let timings = timings_wanted(shared.timings.load(Ordering::Relaxed), timings_forced);
        compositor.set_timings(timings);
        if let Some((_, vr)) = vertical.as_mut() {
            vr.set_timings(timings);
        }
        // GPU encoders for outputs that just started (the compositor lives on this thread).
        let requests = std::mem::take(&mut *shared.encoder_requests.lock());
        for r in requests {
            let target = if r.vertical {
                vertical.as_mut().map(|(_, vr)| vr)
            } else {
                Some(&mut compositor)
            };
            let res = match target {
                Some(t) => t
                    .add_gpu_encoder_tagged(r.tag, r.config, r.sink)
                    .map(|_| ())
                    .map_err(|e| format!("{e:#}")),
                None => Err("the vertical canvas is off".to_string()),
            };
            let _ = r.reply.send(res);
        }
        // Live encoder changes: applied in place, before this frame's picture reaches the encoder.
        let reconfigures = std::mem::take(&mut *shared.reconfigure_requests.lock());
        for r in reconfigures {
            let target = if r.vertical {
                vertical.as_mut().map(|(_, vr)| vr)
            } else {
                Some(&mut compositor)
            };
            let res = match target {
                Some(t) => match t.reconfigure_encoder(r.tag, r.config) {
                    Some(res) => res,
                    None => Err(anyhow::anyhow!(
                        "no GPU encoder is attached for this output any more"
                    )),
                },
                None => Err(anyhow::anyhow!("the vertical canvas is off")),
            };
            let _ = r.reply.send(res);
        }
        // An encoder that stopped (its output or Link went away) must leave even on a frame where
        // nothing is being encoded any more; before, it was only pruned while an output was active.
        compositor.encoders_prune();
        if let Some((_, vr)) = vertical.as_mut() {
            vr.encoders_prune();
        }
        // Ferrous Link GPU encoders: ask for one when its first receiver connects, so an enabled
        // Hardware Link nobody watches holds no NVENC session or slot textures. The render thread
        // attaches it at the top of the next frame; poll that answer without blocking.
        let mut failed_links = Vec::new();
        {
            let mut links = shared.links.lock();
            for l in links.iter_mut() {
                if l.gpu == LinkGpuState::Starting {
                    let reply = l.gpu_reply.take();
                    let polled = reply.as_ref().map(|rx| rx.try_recv());
                    match polled {
                        Some(Ok(Ok(()))) => {
                            l.gpu = LinkGpuState::Attached;
                            log::info!(
                                "Ferrous Link \"{}\": encoding on the GPU inside Ferrous Studio (zero copy)",
                                l.cfg.name
                            );
                        }
                        Some(Ok(Err(e))) => {
                            l.gpu = LinkGpuState::Ffmpeg;
                            log::warn!(
                                "Ferrous Link \"{}\": GPU encoder not used ({e}); using FFmpeg",
                                l.cfg.name
                            );
                            failed_links.push((l.tag, l.cfg.clone(), l.sc.clone(), l.interval));
                        }
                        Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => {
                            l.gpu = LinkGpuState::Ffmpeg;
                            log::warn!(
                                "Ferrous Link \"{}\": GPU encoder stopped before it started; using FFmpeg",
                                l.cfg.name
                            );
                            failed_links.push((l.tag, l.cfg.clone(), l.sc.clone(), l.interval));
                        }
                        Some(Err(crossbeam_channel::TryRecvError::Empty)) => {
                            l.gpu_reply = reply;
                        }
                        None => l.gpu = LinkGpuState::Ffmpeg,
                    }
                } else if link_gpu_encoder_due(l.sender.has_clients(), l.gpu) {
                    if let Some(plan) = l.gpu_plan.take() {
                        // Reuse a local encoder only for the Program picture and only when its
                        // effective recipe is byte-for-byte the same. A Link with a different
                        // bitrate, preset, size or GOP keeps its own low-latency encoder: sharing
                        // it would change what the receiver sees.
                        let key = EncoderKey::new(&plan.config);
                        let existing = {
                            let mut hubs = shared.encoder_hubs.lock();
                            shared_hub(&mut hubs, false, &key)
                        };
                        if let Some(hub) = existing {
                            l.gpu_lease = Some(hub.subscribe(HUB_QUEUE_LINK, link_hub_sink(&plan)));
                            l.gpu = LinkGpuState::Attached;
                            log::info!(
                                "Ferrous Link \"{}\": sharing a local GPU encoder with the same settings",
                                l.cfg.name
                            );
                        } else {
                            let (reply, rx) = crossbeam_channel::bounded(1);
                            shared.encoder_requests.lock().push(EncoderRequest {
                                vertical: false,
                                tag: Some(l.tag),
                                config: plan.config.clone(),
                                sink: link_encoder_sink(&plan),
                                reply,
                            });
                            l.gpu = LinkGpuState::Starting;
                            l.gpu_reply = Some(rx);
                        }
                    } else {
                        l.gpu = LinkGpuState::Ffmpeg;
                    }
                }
            }
        }
        // A Link's encoder goes when its Link does (removed, disabled, or restarted with a new tag);
        // outputs have no tag and are never removed here. Copy the tags under the lock and drop the
        // encoders after releasing it, so nothing that tears down NVENC holds up the Link list.
        let live_tags: Vec<u64> = shared.links.lock().iter().map(|l| l.tag).collect();
        let mut dropped = compositor.retain_encoders(|t| live_tags.contains(&t));
        if let Some((_, vr)) = vertical.as_mut() {
            dropped += vr.retain_encoders(|t| live_tags.contains(&t));
        }
        if dropped > 0 {
            log::info!("dropped {dropped} GPU encoder(s) of Links that are gone");
        }
        // A Link whose in-process encoder couldn't start is restarted through FFmpeg on a worker:
        // the port drain and encoder start never block a frame.
        for (tag, cfg, sc, interval) in failed_links {
            restart_link_with_ffmpeg(shared.clone(), audio.clone(), tag, cfg, sc, interval);
        }
        let mode = *shared.performance.lock();
        if mode != adaptive_mode {
            adaptive.reset(Instant::now());
            adaptive_mode = mode;
        }
        let caps = PerformanceCaps::for_mode(mode).reduced(if mode == PerformanceMode::Low {
            adaptive.level()
        } else {
            0
        });
        let pcfg = shared.preview_cfg.lock().capped(caps);
        let preview_due = preview_is_due(&pcfg, frame_no, fps);
        let next_preview_due = preview_is_due(&pcfg, frame_no + 1, fps);
        let main_due = preview_due && pcfg.main;
        if !pcfg.enabled {
            // Re-enabling must publish at once, even for a static scene.
            preview_src = None;
            vpreview_src = None;
        }

        let scenes = shared.scenes.lock().clone();
        // The studio scene, read once for this frame: it decides what sources run, whether the program
        // can keep its pipelined read-back, and whether a studio preview is made (only when due).
        let studio_idx = *shared.studio_scene.lock();
        // Diff sources against the scenes only when they changed, plus a
        // periodic pass to restart dead sources and retry failed ones.
        if !last_synced
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &scenes))
            || last_sync.elapsed() >= Duration::from_millis(250)
        {
            let program_idx = scenes.current.min(scenes.scenes.len().saturating_sub(1));
            let mut link_targets: Vec<_> = shared
                .links
                .lock()
                .iter()
                .filter(|l| l.sender.has_clients())
                .map(|l| l.cfg.target.clone())
                .collect();
            if shared.multiview.load(Ordering::Relaxed) && caps.warm_offscreen_scenes {
                link_targets.extend(scenes.scenes.iter().map(|s| {
                    ferrous_core::LinkSourceTarget::Scene {
                        name: s.name.clone(),
                    }
                }));
            }
            let shown = shown_items_for(
                &scenes,
                program_idx,
                studio_idx,
                transition.as_ref().map(|t| &t.from),
                &link_targets,
                canvas_use,
            );
            sync_sources(&mut cache, &scenes, &env, &shown, caps.idle_grace);
            last_synced = Some(scenes.clone());
            last_sync = Instant::now();
        }

        let program = scenes.current.min(scenes.scenes.len().saturating_sub(1));
        if last_program
            .as_ref()
            .is_some_and(|(idx, _)| *idx != program)
        {
            // A new program scene must draw once even if the memo already has it, so the preview
            // texture changes with the program picture.
            compositor.force_next_draw();
            if let Some((_, vr)) = vertical.as_mut() {
                vr.force_next_draw();
            }
            let (idx, prev) = last_program.take().unwrap();
            let from = prev.scenes[idx.min(prev.scenes.len().saturating_sub(1))].clone();
            // The scene going live may bring its own transition.
            let cfg = scenes.scenes[program]
                .transition
                .clone()
                .unwrap_or_else(|| scenes.transition.clone());
            if cfg.kind != ferrous_core::TransitionKind::Cut && cfg.duration_ms > 0 {
                // The stinger's decoder/FFmpeg starts on a helper thread, and the luma wipe's map
                // (a full-canvas allocation and image load the first time) is resolved once here
                // instead of looking it up on every transition frame.
                let (stinger, stinger_rx) = start_stinger(&cfg.kind, &env, video.fps);
                let luma = transition_luma(&cfg.kind, video.base_width, video.base_height);
                let v_luma = vertical
                    .as_ref()
                    .and_then(|((w, h), _)| transition_luma(&cfg.kind, *w, *h));
                transition = Some(ActiveTransition {
                    from,
                    cfg,
                    start: Instant::now(),
                    stinger,
                    stinger_rx,
                    scratch: None,
                    luma,
                    v_luma,
                });
            }
        }
        last_program = Some((program, scenes.clone()));

        // The program picture is the one steady stream of compositions, so it
        // is the one that can be read back a frame late; a transition or
        // anything else composed meanwhile goes through the waiting path.
        // The GPU's NV12 conversion (and its extra readback) only pays off when
        // something will encode this picture: skip it for a plain preview.
        // Studio mode only breaks the program's pipelined read-back when its preview is made this
        // frame; on the frames in between the program keeps reading back a frame late.
        let studio_on = studio_preview_on(studio_idx, preview_due);
        let mut program_pipelined = pipelined_readback
            && transition.is_none()
            && !studio_on
            && !shared.links.lock().iter().any(|l| {
                l.sender.has_clients()
                    && matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Scene { .. })
            });
        // The NV12 geometries this frame must make, and whether the picture is also read back as
        // BGRA; the counters after composing use both. A frame with more than one geometry composes
        // synchronously so the NV12 of the picture just submitted can be paired with the frame that
        // carries it (the pipelined read-back returns the previous frame's BGRA).
        let mut program_nv12: Vec<Nv12Request> = Vec::new();
        let mut program_nv12_views: Vec<(Nv12Request, ferrous_render::Nv12View)> = Vec::new();
        let mut program_multi_nv12 = false;
        let mut program_nv12_size: Option<(u32, u32)> = None;
        let mut program_bgra = false;
        if on_gpu {
            // What the program picture has to come back as, this frame:
            // - video NV12 (BT.709) for outputs that take the GPU's NV12 (hardware or software
            //   encoders), and Hardware links fed frames at canvas size: each consumer at its own
            //   size (a scaled GPU conversion when that is the output size, e.g. 1440p -> 1080p),
            //   shared per geometry;
            // - JPEG's YCbCr for 4:2:0 JPEG links at the Link's own output size (as OBS does for
            //   obs-teleport, but scaled in the same GPU pass instead of encoding the canvas); this
            //   is a second geometry even at the same size, because the bytes differ;
            // - BGRA (4 bytes a pixel, the GPU path's biggest per-frame cost) only when something on
            //   the CPU looks at the picture itself (the virtual camera on a frame it takes a
            //   picture, a CPU conversion), or for a Link that cannot take the canvas as it is (full
            //   chroma, or lossless).
            let canvas = (video.base_width, video.base_height);
            let (link_requests, links_bgra) = {
                let ls = shared.links.lock();
                let mut requests = Vec::new();
                let mut bgra = false;
                // A Link nobody is connected to encodes nothing, so it needs no read-back either.
                for l in ls.iter().filter(|l| {
                    matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
                        && l.sender.has_clients()
                }) {
                    match program_link_nv12(&l.cfg, l.sender.stream_input().is_some(), canvas) {
                        Some(req) => requests.push(req),
                        // An externally fed Hardware Link asks for no picture from this canvas at
                        // all (the historical behaviour); every other Link without a GPU geometry
                        // (full chroma, lossless, a Hardware Link at another size) converts from
                        // BGRA.
                        None if matches!(l.cfg.codec, ferrous_core::LinkCodec::Hardware { .. })
                            && l.sender.stream_input().is_some() => {}
                        None => bgra = true,
                    }
                }
                (requests, bgra)
            };
            let output_requests: Vec<Nv12Request> = {
                let o = shared.outputs.lock();
                o.record
                    .iter()
                    .chain(o.stream.iter())
                    .chain(o.replay.iter().map(|(x, _)| x))
                    .chain(
                        o.extras
                            .iter()
                            .filter(|e| !e.vertical)
                            .filter_map(|e| e.output.as_ref()),
                    )
                    .filter(|x| x.takes_nv12())
                    .map(|x| Nv12Request::video(x.nv12_size()))
                    .collect()
            };
            program_nv12 = distinct_nv12(link_requests.into_iter().chain(output_requests));
            program_multi_nv12 = program_nv12.len() > 1;
            if program_multi_nv12 {
                // One synchronous composition, then one conversion per geometry from the retained
                // canvas before any auxiliary composition can draw over it.
                program_pipelined = false;
            }
            // The virtual camera is handed whole frames at 30 fps, so its BGRA read-back (the GPU
            // path's biggest per-frame cost) is only needed around its send deadline; other frames
            // reuse the last picture.
            let outputs_bgra = {
                let o = shared.outputs.lock();
                let all: Vec<&Output> = o
                    .record
                    .iter()
                    .chain(o.stream.iter())
                    .chain(o.replay.iter().map(|(x, _)| x))
                    .chain(
                        o.extras
                            .iter()
                            .filter(|e| !e.vertical)
                            .filter_map(|e| e.output.as_ref()),
                    )
                    .collect();
                let vcam_bgra = o.vcam.as_ref().is_some_and(|v| {
                    vcam_wants_bgra(
                        v.last_sent.elapsed(),
                        vcam_interval,
                        period,
                        program_pipelined,
                        last_program_bgra,
                    )
                });
                // Every NV12 consumer now gets its own geometry, so only a consumer that truly needs
                // pixels on the CPU adds the full BGRA read-back.
                vcam_bgra || all.iter().any(|x| x.needs_bgra())
            };
            program_nv12_size = program_nv12.first().map(|r| r.size);
            match program_nv12.as_slice() {
                [] => {
                    compositor.set_nv12(false);
                    compositor.set_nv12_jfif(false);
                    compositor.set_nv12_size(None);
                }
                [one] => {
                    compositor.set_nv12(true);
                    compositor.set_nv12_jfif(one.jfif);
                    compositor.set_nv12_size(Some(one.size));
                }
                _ => {
                    compositor.set_nv12(false);
                    compositor.set_nv12_jfif(false);
                    compositor.set_nv12_size(None);
                }
            }
            // With pipelined read-back the frame returned now was drawn last time, so a preview due
            // next frame counts too.
            let preview_soon =
                canvas_preview_soon(preview_due, next_preview_due, program_pipelined, pcfg.main);
            // The preview is drawn at its own size on the GPU and read back on its own (a quarter of
            // the bytes or less, no CPU downscale), so it doesn't need the full picture.
            compositor.set_preview_width(preview_soon.then_some(pcfg.width));
            program_bgra = outputs_bgra || links_bgra || transition.is_some() || studio_on;
            compositor.set_bgra(program_bgra);
            last_program_bgra = program_bgra;
        }
        compositor.set_pipelined(program_pipelined);
        // GPU encoders copy the program picture as it is composed; during a transition the blend is
        // made on the CPU, so they get that instead (below).
        let in_transition = transition.is_some();
        // A clientless Link is not a consumer. A GPU encoder created for a zero-copy Hardware Link
        // outlives its receiver, so feed/tick it only while an output or a Program Link with a
        // receiver is actually active; otherwise an idle Link kept the canvas composing forever.
        let links_on = shared.links.lock().iter().any(|l| {
            matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
                && l.sender.has_clients()
        });
        let outputs_active = {
            let o = shared.outputs.lock();
            o.record.is_some()
                || o.stream.is_some()
                || o.replay.is_some()
                || o.replay_vertical.is_some()
                || o.vcam.is_some()
                || o.extras.iter().any(|e| e.output.is_some())
        };
        let encoding = compositor.gpu_encoder_count() > 0 && (outputs_active || links_on);
        if encoding && !in_transition {
            compositor.set_encode_pts(Some(frame_no));
        }
        // Nothing uses the main canvas this frame (vertical-only on screen, or the window minimised,
        // and no output, active Program Link, virtual camera, studio mode or transition): don't
        // composite it.
        let main_reasons = {
            let o = shared.outputs.lock();
            [
                main_due,
                o.record.is_some() || o.stream.is_some(),
                o.replay.is_some(),
                o.vcam.is_some(),
                studio_on,
                links_on,
                in_transition,
                encoding,
                o.extras.iter().any(|e| !e.vertical),
            ]
        };
        let main_idle = !main_reasons.iter().any(|r| *r);
        if let Some(p) = &mut perf_log {
            p.main_canvas(!main_idle, main_reasons);
        }
        let to = if main_idle {
            VideoFrame {
                width: video.base_width,
                height: video.base_height,
                data: Arc::new(Vec::new()),
                nv12: None,
                nv12_jfif: false,
                gpu: None,
                src_nv12: None,
            }
        } else {
            // The multi-geometry path converts from the canvas just submitted, so the memo must not
            // stand in for it (that would be an older picture).
            if program_multi_nv12 {
                compositor.force_next_draw();
            }
            compose_nested(
                &scenes.scenes[program],
                Some(&scenes),
                &mut cache,
                &mut compositor,
                0,
                None,
            )
            .0
        };
        // One conversion per NV12 geometry from the picture just composed, shared by its consumers.
        // This is before any auxiliary/preview composition draws over the canvas, and the frame is
        // current (the multi path composes synchronously), so its timestamp is this frame's.
        if on_gpu && program_multi_nv12 && !in_transition {
            for req in &program_nv12 {
                if let Some(view) = compositor.convert_nv12_for(req.size, req.jfif) {
                    program_nv12_views.push((*req, view));
                }
            }
        }
        compositor.set_encode_pts(None);
        // Everything composed after the program picture (studio preview, multiview, scenes for links)
        // is read back as plain BGRA.
        compositor.set_bgra(true);
        compositor.set_nv12(false);
        compositor.set_nv12_jfif(false);
        compositor.set_preview_width(None);
        let gpu_preview = compositor.take_preview();
        // Everything below is an auxiliary picture. It uses the read-back slot the program frame is
        // not in, so the next program frame keeps its one-frame-late read-back instead of re-priming
        // (and composing twice) after a drain.
        compositor.set_auxiliary(true);
        // Capture the program's preview now: Link Scene compositions below reuse the same compositor
        // and would clear its "preview drawn" state before it is published.
        let program_fresh = !compositor.last_was_memoized();
        let program_window_preview = if main_due && !in_transition && program_fresh {
            compositor.window_preview()
        } else {
            None
        };
        let canvas = match &mut transition {
            Some(t) => {
                poll_stinger(t);
                let elapsed = t.start.elapsed().as_secs_f32() * 1000.0;
                let p = elapsed / t.cfg.duration_ms as f32;
                if p >= 1.0 {
                    transition = None;
                    // The next composition must draw: the preview texture still holds the last
                    // blended frame, not the finished scene.
                    compositor.force_next_draw();
                    if let Some((_, vr)) = vertical.as_mut() {
                        vr.force_next_draw();
                    }
                    to
                } else {
                    let from = compose_nested(
                        &t.from,
                        Some(&scenes),
                        &mut cache,
                        &mut compositor,
                        0,
                        None,
                    )
                    .0;
                    match &t.cfg.kind {
                        ferrous_core::TransitionKind::Stinger { cut_point_ms, .. } => {
                            let under = if elapsed < *cut_point_ms as f32 {
                                from
                            } else {
                                to
                            };
                            match t.stinger.as_mut().and_then(|s| s.latest_frame()) {
                                Some(sf) => {
                                    let tf = ferrous_core::Transform::fit_to(
                                        sf.width,
                                        sf.height,
                                        video.base_width,
                                        video.base_height,
                                    );
                                    let mut layers = vec![Layer {
                                        frame: &under,
                                        transform: ferrous_core::Transform::default(),
                                        filters: &[],
                                    }];
                                    layers.push(Layer {
                                        frame: &sf,
                                        transform: tf,
                                        filters: &[],
                                    });
                                    compositor.compose(&layers)
                                }
                                None => under,
                            }
                        }
                        ferrous_core::TransitionKind::Matte { layout, invert, .. } => {
                            match t.stinger.as_mut().and_then(|s| s.latest_frame()) {
                                Some(sf) => {
                                    let (picture, matte) =
                                        ferrous_render::transitions::split_matte(&sf, *layout);
                                    let mixed = ferrous_render::transitions::matte_mix_reusing(
                                        &from,
                                        &to,
                                        &matte,
                                        *invert,
                                        &mut t.scratch,
                                    );
                                    match picture {
                                        Some(pic) => {
                                            let tf = ferrous_core::Transform::fit_to(
                                                pic.width,
                                                pic.height,
                                                video.base_width,
                                                video.base_height,
                                            );
                                            compositor.compose(&[
                                                Layer {
                                                    frame: &mixed,
                                                    transform: ferrous_core::Transform::default(),
                                                    filters: &[],
                                                },
                                                Layer {
                                                    frame: &pic,
                                                    transform: tf,
                                                    filters: &[],
                                                },
                                            ])
                                        }
                                        None => mixed,
                                    }
                                }
                                // Until the video's first frame arrives, hold the outgoing scene.
                                None => from,
                            }
                        }
                        kind => ferrous_render::transitions::apply_reusing(
                            kind,
                            &from,
                            &to,
                            p,
                            t.luma.as_deref().map(Vec::as_slice),
                            &mut t.scratch,
                        ),
                    }
                }
            }
            None => to,
        };
        // What the NV12 output path did (see `Engine::nv12_stats`): a picture converted to the
        // output size (scaled), at the canvas size, or a full BGRA read-back for the CPU.
        {
            let counters = &shared.nv12_stats;
            // Each geometry this frame made counts as one conversion: a scaled one, or the direct
            // canvas conversion.
            for (req, _) in &program_nv12_views {
                if req.size == (canvas.width, canvas.height) {
                    counters.canvas_frames.fetch_add(1, Ordering::Relaxed);
                } else {
                    counters.scaled_frames.fetch_add(1, Ordering::Relaxed);
                }
            }
            // The single-geometry path hands the NV12 back with the frame instead (see
            // `set_nv12_size`); count that conversion the same way.
            if canvas.nv12.as_ref().is_some_and(|n| !n.is_empty()) {
                if program_nv12_size == Some((canvas.width, canvas.height)) {
                    counters.canvas_frames.fetch_add(1, Ordering::Relaxed);
                } else if program_nv12_size.is_some() {
                    counters.scaled_frames.fetch_add(1, Ordering::Relaxed);
                }
            }
            if program_bgra && program_fresh && !canvas.data.is_empty() {
                counters.bgra_readbacks.fetch_add(1, Ordering::Relaxed);
            }
        }
        // Keep the last read-back picture for the virtual camera to re-publish when this frame was
        // composed without BGRA (see the `outputs_bgra` decision above).
        if !canvas.data.is_empty() {
            vcam_last = Some(canvas.clone());
        }
        if encoding && in_transition {
            compositor.set_encode_pts(Some(frame_no));
            let _ = compositor.compose(&[Layer {
                frame: &canvas,
                transform: Default::default(),
                filters: &[],
            }]);
            compositor.set_encode_pts(None);
        }
        if encoding {
            compositor.encoders_tick(frame_no);
        }

        if let Some(l) = &mut laps {
            l.lap(0);
        }
        // Vertical canvas: same program scene, its own layout.
        // Like the program picture: the full vertical picture is read back only when an output (or a
        // transition) needs it, and its preview is drawn at preview size on the GPU.
        let (v_outputs, v_nv12, v_bgra, v_multi) = {
            let o = shared.outputs.lock();
            let consumers: Vec<&Output> = o
                .replay_vertical
                .iter()
                .map(|(r, _)| r)
                .chain(
                    o.extras
                        .iter()
                        .filter(|e| e.vertical)
                        .filter_map(|e| e.output.as_ref()),
                )
                .collect();
            let nv12 = distinct_nv12(
                consumers
                    .iter()
                    .filter(|x| x.takes_nv12())
                    .map(|x| Nv12Request::video(x.nv12_size())),
            );
            let bgra = consumers.iter().any(|x| x.needs_bgra());
            let multi = nv12.len() > 1;
            (
                o.replay_vertical.is_some()
                    || o.extras.iter().any(|e| e.vertical && e.output.is_some()),
                nv12,
                bgra,
                multi,
            )
        };
        let mut v_nv12_views: Vec<(Nv12Request, ferrous_render::Nv12View)> = Vec::new();
        // A frame with more than one vertical NV12 geometry composes synchronously, like the program
        // picture, so each conversion belongs to the frame that is handed out.
        let v_pipelined = pipelined_readback && transition.is_none() && !v_multi;
        let v_preview_due = vertical_preview_due(preview_due, &pcfg);
        let v_preview_soon = on_gpu
            && transition.is_none()
            && canvas_preview_soon(preview_due, next_preview_due, v_pipelined, pcfg.vertical);
        let mut v_gpu_preview = None;
        let mut v_window_preview = None;
        // Composited when a vertical output or transition uses it, or its preview is due. The preview's
        // cap used to be ignored here, so the canvas was composed every frame it was visible.
        let v_needed = vertical_needed(preview_due, &pcfg, v_outputs, in_transition);
        let vcanvas = vertical.as_mut().filter(|_| v_needed).map(|(size, vr)| {
            // Like the program picture: read the vertical canvas back a frame late instead of waiting for the
            // GPU on every changed frame (a transition needs both pictures current, so it waits).
            vr.set_pipelined(v_pipelined);
            if on_gpu {
                // NV12 for FFmpeg outputs that take the GPU's conversion, each at its own size (a
                // scaled GPU conversion); a frame with two geometries composes synchronously and
                // converts after composing (see below). BGRA only for CPU consumers.
                match v_nv12.as_slice() {
                    [] => {
                        vr.set_nv12(false);
                        vr.set_nv12_size(None);
                        vr.set_nv12_jfif(false);
                    }
                    [one] => {
                        vr.set_nv12(true);
                        vr.set_nv12_size(Some(one.size));
                        vr.set_nv12_jfif(one.jfif);
                    }
                    _ => {
                        vr.set_nv12(false);
                        vr.set_nv12_size(None);
                        vr.set_nv12_jfif(false);
                    }
                }
                vr.set_bgra(v_bgra || transition.is_some());
                vr.set_preview_width(v_preview_soon.then_some(pcfg.vertical_width));
            }
            // GPU encoders copy the vertical picture as it is composed; during a transition the blend is
            // made on the CPU, so they get that instead (below), like the program picture.
            let v_encoding = on_gpu && vr.gpu_encoder_count() > 0;
            if v_encoding && transition.is_none() {
                vr.set_encode_pts(Some(frame_no));
            }
            // The multi-geometry path converts from the canvas just submitted: draw it for real.
            if v_multi && transition.is_none() {
                vr.force_next_draw();
            }
            let to = compose_vertical(
                &scenes.scenes[program],
                &scenes,
                &mut cache,
                vr,
                *size,
                (video.base_width, video.base_height),
            );
            if v_multi && transition.is_none() {
                for req in &v_nv12 {
                    if let Some(view) = vr.convert_nv12_for(req.size, req.jfif) {
                        v_nv12_views.push((*req, view));
                    }
                }
            }
            vr.set_encode_pts(None);
            if on_gpu {
                vr.set_preview_width(None);
                vr.set_bgra(true);
                let fresh = !vr.last_was_memoized();
                v_gpu_preview = vr.take_preview();
                // A memo hit drew nothing: the texture still holds what the UI already shows, so
                // publishing it again only wakes the window for the same picture.
                v_window_preview = if transition.is_none() && fresh {
                    vr.window_preview()
                } else {
                    None
                };
            }
            let out = match &transition {
                Some(t)
                    if !matches!(
                        t.cfg.kind,
                        ferrous_core::TransitionKind::Stinger { .. }
                            | ferrous_core::TransitionKind::Matte { .. }
                    ) =>
                {
                    let p =
                        t.start.elapsed().as_secs_f32() * 1000.0 / t.cfg.duration_ms.max(1) as f32;
                    let from = compose_vertical(
                        &t.from,
                        &scenes,
                        &mut cache,
                        vr,
                        *size,
                        (video.base_width, video.base_height),
                    );
                    ferrous_render::transitions::apply_reusing(
                        &t.cfg.kind,
                        &from,
                        &to,
                        p.min(1.0),
                        t.v_luma.as_deref().map(Vec::as_slice),
                        &mut v_transition_scratch,
                    )
                }
                _ => to,
            };
            if v_encoding && transition.is_some() {
                vr.set_encode_pts(Some(frame_no));
                let _ = vr.compose(&[Layer {
                    frame: &out,
                    transform: Default::default(),
                    filters: &[],
                }]);
                vr.set_encode_pts(None);
            }
            if v_encoding {
                vr.encoders_tick(frame_no);
            }
            out
        });
        // Next sync: sources only a canvas that isn't drawn would show can rest. A change of which canvas is
        // drawn re-checks at the next periodic sync (a quarter of a second).
        let drawn = CanvasUse::from_frame(!main_idle, vcanvas.is_some());
        if drawn != canvas_use {
            canvas_use = drawn;
            last_sync = Instant::now() - Duration::from_secs(1);
        }
        if let Some(l) = &mut laps {
            l.lap(1);
        }
        let v_gpu_preview_publish = v_preview_due && transition.is_none();
        if let (true, Some((texture, generation))) = (v_gpu_preview_publish, v_window_preview) {
            serial += 1;
            *shared.window_vertical_preview.lock() = Some(WindowPreview {
                texture,
                generation,
                serial,
            });
            vpreview_src = None;
            if let Some(f) = shared.frame_notify.lock().clone() {
                f();
            }
        } else if let (true, Some((w, h, rgba))) = (v_gpu_preview_publish, v_gpu_preview) {
            serial += 1;
            *shared.vertical_preview.lock() = Some(Arc::new(PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial,
            }));
            vpreview_src = None;
            if let Some(f) = shared.frame_notify.lock().clone() {
                f();
            }
        } else if let Some(v) = vcanvas.as_ref().filter(|v| !v.data.is_empty()) {
            if v_preview_due && !same_buffer(&vpreview_src, v) {
                vpreview_src = Some(v.data.clone());
                serial += 1;
                previews.submit(PreviewKind::Vertical, v, pcfg.vertical_width, serial);
            }
        }

        if let Some(l) = &mut laps {
            l.lap(4);
        }
        {
            let mut o = shared.outputs.lock();
            for e in &o.extras {
                if let Some(out) = &e.output {
                    match (&vcanvas, e.vertical) {
                        (Some(v), true) => {
                            let req = out
                                .takes_nv12()
                                .then(|| Nv12Request::video(out.nv12_size()));
                            out.push_frame(&frame_with_nv12(v, req, &v_nv12_views));
                        }
                        (_, false) => {
                            let req = out
                                .takes_nv12()
                                .then(|| Nv12Request::video(out.nv12_size()));
                            out.push_frame(&frame_with_nv12(&canvas, req, &program_nv12_views));
                        }
                        _ => {}
                    }
                }
            }
            if let (Some((r, _)), Some(v)) = (&o.replay_vertical, &vcanvas) {
                let req = r.takes_nv12().then(|| Nv12Request::video(r.nv12_size()));
                r.push_frame(&frame_with_nv12(v, req, &v_nv12_views));
            }
            if let Some(r) = &o.record {
                let req = r.takes_nv12().then(|| Nv12Request::video(r.nv12_size()));
                r.push_frame(&frame_with_nv12(&canvas, req, &program_nv12_views));
            }
            if let Some(v) = &mut o.vcam {
                if v.last_sent.elapsed() >= vcam_interval {
                    // A frame read back this turn when one was made, else the last picture (the
                    // camera worker republishes its NV12 unchanged for the same buffer).
                    let frame = if canvas.data.is_empty() {
                        vcam_last.clone()
                    } else {
                        Some(canvas.clone())
                    };
                    if let Some(frame) = frame {
                        v.last_sent = Instant::now();
                        let _ = v.tx.try_send(frame);
                    }
                }
            } else if vcam_last.is_some() {
                // No camera: don't keep a whole frame alive.
                vcam_last = None;
            }
            if let Some(s) = &o.stream {
                let req = s.takes_nv12().then(|| Nv12Request::video(s.nv12_size()));
                s.push_frame(&frame_with_nv12(&canvas, req, &program_nv12_views));
            }
            if let Some((r, _)) = &o.replay {
                let req = r.takes_nv12().then(|| Nv12Request::video(r.nv12_size()));
                r.push_frame(&frame_with_nv12(&canvas, req, &program_nv12_views));
            }
        }

        if let Some(l) = &mut laps {
            l.lap(2);
        }
        // Ferrous Link outputs. What each due Link needs is taken under the lock and the pictures are
        // composed after it is dropped: a scene composition takes milliseconds, and a settings
        // change (which replaces the whole Link list) must not wait for one. A Link removed in
        // between drops its clone; the send on the Arc is harmless.
        {
            let due = take_due_link_pushes(
                &mut shared.links.lock(),
                Instant::now(),
                (video.base_width, video.base_height),
            );
            for LinkPush {
                sender,
                target,
                nv12,
            } in due
            {
                match target {
                    ferrous_core::LinkSourceTarget::Program => {
                        sender.push_frame(&frame_with_nv12(&canvas, nv12, &program_nv12_views));
                    }
                    ferrous_core::LinkSourceTarget::Scene { name } => {
                        if let Some(sc) = scenes.scenes.iter().find(|s| s.name == name) {
                            let f = compose_nested(
                                sc,
                                Some(&scenes),
                                &mut cache,
                                &mut compositor,
                                0,
                                None,
                            )
                            .0;
                            sender.push_frame(&f);
                        }
                    }
                    ferrous_core::LinkSourceTarget::Source { name } => {
                        let id = scenes
                            .scenes
                            .iter()
                            .flat_map(|s| &s.items)
                            .find(|i| i.name == name)
                            .map(|i| i.id);
                        if let Some(f) = id
                            .and_then(|id| cache.get_mut(&id))
                            .and_then(|c| c.source.as_mut())
                            .and_then(|s| s.latest_frame())
                        {
                            sender.push_frame(&f);
                        }
                    }
                }
            }
        }

        if let Some(l) = &mut laps {
            l.lap(3);
        }
        // Program preview: every rendered frame unless capped. A memoised composition drew nothing,
        // so there is no new preview texture to publish.
        let window_tex = program_window_preview;
        if let Some((texture, generation)) = window_tex {
            serial += 1;
            *shared.window_preview.lock() = Some(WindowPreview {
                texture,
                generation,
                serial,
            });
            preview_src = None;
            if let Some(f) = shared.frame_notify.lock().clone() {
                f();
            }
        } else if let (true, Some((w, h, rgba)), false) = (main_due, gpu_preview, in_transition) {
            serial += 1;
            *shared.preview.lock() = Some(Arc::new(PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial,
            }));
            preview_src = None;
            if let Some(f) = shared.frame_notify.lock().clone() {
                f();
            }
        } else if main_due && !canvas.data.is_empty() && !same_buffer(&preview_src, &canvas) {
            preview_src = Some(canvas.data.clone());
            serial += 1;
            previews.submit(PreviewKind::Program, &canvas, pcfg.width, serial);
        }

        // Studio mode: also render the preview scene for the UI, only when its preview is due.
        match studio_idx {
            Some(idx) if idx < scenes.scenes.len() && studio_on => {
                let f = compose_nested(
                    &scenes.scenes[idx],
                    Some(&scenes),
                    &mut cache,
                    &mut compositor,
                    0,
                    None,
                )
                .0;
                if !same_buffer(&studio_src, &f) {
                    studio_src = Some(f.data.clone());
                    serial += 1;
                    previews.submit(PreviewKind::Studio, &f, pcfg.width, serial);
                }
            }
            None if studio_src.is_some() => {
                studio_src = None;
                *shared.studio_preview.lock() = None;
            }
            _ => {}
        }

        // Multiview: one scene at a time, so the cost stays at a few small renders a second. Only
        // the thumbnail is read back (not the whole canvas), so the program preview never sees it.
        if shared.multiview.load(Ordering::Relaxed) {
            if last_multiview.elapsed() >= Duration::from_millis(caps.multiview_ms)
                && !scenes.scenes.is_empty()
            {
                last_multiview = Instant::now();
                let (n, idx) = (scenes.scenes.len(), multiview_next % scenes.scenes.len());
                multiview_next += 1;
                // Keep the thumb list the right shape while each thumb's first deferred picture is
                // still in flight: a thumbs-only UI zips it with the scenes.
                shared.multiview_thumbs.lock().resize(n, None);
                // The size `preview_rgba(canvas, 360)` used to make (360x203 on a 1440p canvas),
                // narrowed further by a performance mode.
                let out = multiview_size(compositor.size(), caps.multiview_width);
                // One key per scene, kept while it is in the live set: never a key per frame.
                let key = aux_keys.key(AuxPreviewId::Multiview(scenes.scenes[idx].name.clone()));
                // One call late: `None` keeps the thumb's previous picture until the next one lands.
                if let Some((rgba, (w, h))) = compose_scene_auxiliary_preview_deferred(
                    key,
                    &scenes.scenes[idx],
                    Some(&scenes),
                    &mut cache,
                    &mut compositor,
                    out,
                    None,
                ) {
                    serial += 1;
                    {
                        let mut t = shared.multiview_thumbs.lock();
                        t[idx] = Some(Arc::new(PreviewFrame {
                            width: w,
                            height: h,
                            rgba,
                            serial,
                        }));
                    }
                    if let Some(f) = shared.frame_notify.lock().clone() {
                        f();
                    }
                }
            }
        } else if !shared.multiview_thumbs.lock().is_empty() {
            shared.multiview_thumbs.lock().clear();
        }

        // A source projector or screenshot: the one item alone, placed at the top-left at its own
        // size (shrunk to fit if it's bigger than the canvas), then read back at exactly that size.
        if let Some(id) = *shared.source_watch.lock() {
            if last_source_view.elapsed() >= Duration::from_millis(caps.projector_ms) {
                last_source_view = Instant::now();
                let item = scenes
                    .scenes
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .find(|i| i.id == id);
                let size = cache
                    .get(&id)
                    .map(|c| c.size)
                    .filter(|(w, h)| *w > 0 && *h > 0);
                if let (Some(item), Some((sw, sh))) = (item, size) {
                    let fit = (video.base_width as f32 / sw as f32)
                        .min(video.base_height as f32 / sh as f32)
                        .min(1.0);
                    let mut alone = item.clone();
                    alone.visible = true;
                    alone.transform = ferrous_core::Transform {
                        scale_x: fit,
                        scale_y: fit,
                        ..Default::default()
                    };
                    let scene = ferrous_core::Scene {
                        name: String::new(),
                        items: vec![alone],
                        vertical: Vec::new(),
                        transition: None,
                    };
                    let (w, h) = projector_size((sw, sh), fit, compositor.size());
                    if w > 0 && h > 0 {
                        // Only the item's own rectangle is read back, at 1:1, as RGBA: the same
                        // pixels the old full-canvas compose + row crop cut out. One key per watched
                        // item, kept while it is live; `None` keeps the previous frame until the
                        // next one lands, one 30 fps interval late.
                        let key = aux_keys.key(AuxPreviewId::Projector(id));
                        if let Some((rgba, _)) = compose_scene_auxiliary_preview_deferred(
                            key,
                            &scene,
                            Some(&scenes),
                            &mut cache,
                            &mut compositor,
                            (w, h),
                            Some((0, 0, w, h)),
                        ) {
                            serial += 1;
                            *shared.source_view.lock() = Some(Arc::new(PreviewFrame {
                                width: w,
                                height: h,
                                rgba,
                                serial,
                            }));
                            if let Some(f) = shared.frame_notify.lock().clone() {
                                f();
                            }
                        }
                    }
                }
            }
        }
        // The next frame's program picture must use the pipelined path again.
        compositor.set_auxiliary(false);

        if let Some(l) = &mut laps {
            l.lap(4);
        }

        if last_supervise.elapsed() >= Duration::from_millis(500) {
            last_supervise = Instant::now();
            // A capture on another GPU is only found out when its first frame can't be opened.
            if gpu_capture && !compositor.takes_gpu_frames() {
                gpu_capture = false;
                ferrous_capture::set_gpu_capture(false);
            }
            if gpu_link && !compositor.takes_gpu_frames() {
                gpu_link = false;
                ferrous_link::set_gpu_frames(None);
            }
            supervise(&shared, &audio);
            {
                let mut perf = shared.perf.lock();
                perf.clear();
                let mut pids: Vec<u32> = Vec::new();
                for (id, c) in cache.iter() {
                    let mut p = c.perf.clone();
                    p.pids = c.source.as_ref().map(|s| s.pids()).unwrap_or_default();
                    pids.extend(&p.pids);
                    perf.insert(*id, p);
                }
                {
                    let o = shared.outputs.lock();
                    pids.extend(o.stream.iter().chain(o.record.iter()).map(|x| x.pid()));
                    pids.extend(
                        o.replay
                            .iter()
                            .chain(o.replay_vertical.iter())
                            .map(|(x, _)| x.pid()),
                    );
                    pids.extend(
                        o.extras
                            .iter()
                            .filter_map(|e| e.output.as_ref())
                            .map(|x| x.pid()),
                    );
                }
                shared.sysmon.set_watched(pids);
            }
            let mut info = shared.source_info.lock();
            info.clear();
            for (id, c) in &cache {
                info.insert(
                    *id,
                    (c.size, c.error.clone().or_else(|| c.filter_error.clone())),
                );
            }
        }

        // Fold this frame's per-source costs into smoothed readouts.
        for c in cache.values_mut() {
            let (s, comp, g, seen) = std::mem::take(&mut c.acc);
            let a = 0.08;
            c.perf.source_ms += (s - c.perf.source_ms) * a;
            c.perf.composite_ms += (comp - c.perf.composite_ms) * a;
            if g > 0.0 || c.perf.gpu_ms.is_some() {
                let prev = c.perf.gpu_ms.unwrap_or(g);
                c.perf.gpu_ms = Some(prev + (g - prev) * a);
            }
            if !seen {
                c.perf.source_ms *= 0.9;
                c.perf.composite_ms *= 0.9;
            }
        }
        if let Some(l) = &mut laps {
            l.lap(5);
        }
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        // The ring is only kept for `FERROUS_PERF_LOG`/`Engine::frame_times`; the app doesn't read
        // it, so it isn't worth a mutex and a push every frame otherwise.
        if perf_log.is_some() {
            let mut ft = shared.frame_times.lock();
            if ft.len() == FRAME_HISTORY {
                ft.pop_front();
            }
            ft.push_back(FrameSample {
                interval_ms,
                work_ms: ms,
                stages_ms: laps.as_ref().map_or([0.0; 6], |l| l.ms),
            });
        }
        max_frame_ms = max_frame_ms.max(ms);
        render_ms_avg = render_ms_avg * 0.95 + ms * 0.05;
        if let Some(p) = &mut perf_log {
            let (main_pass, main_yuv) = compositor.take_perf_ms();
            let (vert_pass, vert_yuv) = vertical
                .as_mut()
                .map(|(_, vr)| vr.take_perf_ms())
                .unwrap_or((None, None));
            p.gpu_passes([main_pass, vert_pass, main_yuv, vert_yuv]);
            p.frame(
                interval_ms,
                ms,
                laps.as_ref().map_or([0.0; 6], |l| l.ms),
                compositor.gpu_wait_ms(),
                lagged,
            );
        }
        let (in_a_row, total) = compositor.gpu_stalls();
        if total != stalls_seen {
            stalls_seen = total;
            // Once when it starts, and again when it looks like more than a hiccup.
            if in_a_row == 1 || in_a_row == 3 {
                let msg = if in_a_row == 1 {
                    "The GPU didn't finish a frame in time and the frame was dropped. If this repeats, update your graphics driver."
                } else {
                    "The GPU has stopped answering. Streaming and recording are getting black frames: restart Ferrous Studio, and update your graphics driver if it happens again."
                };
                let _ = shared.events.try_send(EngineEvent::Error(msg.into()));
            }
        }
        fps_window.1 += 1;
        if fps_window.0.elapsed() >= Duration::from_secs(1) {
            // Adaptive preview reduction is a Low-mode policy only: balanced and quality modes keep
            // the preview the user asked for. The signals are the ones the Stats dock already shows.
            let budget_ms = period.as_secs_f32() * 1000.0;
            let over = render_ms_avg > 0.80 * budget_ms || max_frame_ms > 1.50 * budget_ms;
            let under = render_ms_avg < 0.50 * budget_ms;
            if mode == PerformanceMode::Low {
                adaptive.observe(over, under, Instant::now());
            }
            let mut st = shared.status.lock();
            st.fps = fps_window.1 as f32 / fps_window.0.elapsed().as_secs_f32();
            st.render_ms = render_ms_avg;
            st.lagged_frames = lagged;
            st.max_frame_ms = max_frame_ms;
            st.gpu_ms = compositor.last_gpu_ms();
            st.gpu_wait_ms = compositor.gpu_wait_ms();
            st.gpu_stalls = total;
            max_frame_ms = 0.0;
            fps_window = (Instant::now(), 0);
        }
    }
}

/// Where a Link's in-process GPU encoder is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkGpuState {
    /// No in-process encoder: the sender encodes through FFmpeg.
    Ffmpeg,
    /// The sender is up with its stream input, waiting for the first receiver.
    Waiting,
    /// Asked the render thread for the encoder; the reply is polled.
    Starting,
    /// The compositor feeds it.
    Attached,
}

/// Whether a Link should ask for its in-process encoder now: only on its first client, and only once.
/// An enabled Hardware Link with nobody watching must not hold an NVENC session.
fn link_gpu_encoder_due(has_clients: bool, state: LinkGpuState) -> bool {
    has_clients && state == LinkGpuState::Waiting
}

/// A Hardware Link's in-process encoder, built when its first receiver connects.
struct LinkGpuPlan {
    config: ferrous_render::ferrous_nvenc::Config,
    /// The sender's `external_stream` input: MPEG-TS from the in-process encoder.
    input: Sender<Vec<u8>>,
}

struct ActiveLink {
    /// Unique for each started sender: its GPU encoder carries it, so replacing the Link drops the
    /// old encoder (output encoders have no tag and are left alone).
    tag: u64,
    cfg: ferrous_core::LinkOutputSettings,
    sender: Arc<ferrous_link::LinkSender>,
    /// How the sender was started, kept so a failed GPU encoder can be retried through FFmpeg.
    sc: ferrous_link::sender::SenderConfig,
    interval: Duration,
    last_push: Instant,
    audio_stop: Arc<AtomicBool>,
    gpu: LinkGpuState,
    /// The encoder to attach when the first client connects (`Waiting` only).
    gpu_plan: Option<LinkGpuPlan>,
    /// The render thread's reply while `Starting`.
    gpu_reply: Option<Receiver<Result<(), String>>>,
    /// Set when this Link shares an output's encoder (no NVENC session of its own). Dropping the
    /// lease detaches only this Link; the shared encoder keeps running for the output.
    gpu_lease: Option<ferrous_output::HubLease>,
}

impl Drop for ActiveLink {
    fn drop(&mut self) {
        self.audio_stop.store(true, Ordering::Relaxed);
    }
}

/// What one due Link needs to compose and send this frame, taken under the Link lock so that the
/// composition itself (which can take milliseconds) happens after it is released.
struct LinkPush {
    sender: Arc<ferrous_link::LinkSender>,
    target: ferrous_core::LinkSourceTarget,
    /// The NV12 the program picture must carry for this Link when the target is the program (see
    /// [`program_link_nv12`]); `None` for a Link that converts from BGRA itself.
    nv12: Option<Nv12Request>,
}

/// Whether a watched Link is due for a frame now. The 2 ms slack keeps a Link at the canvas rate
/// from skipping every other frame when the frame clock runs slightly fast.
fn link_push_due(has_clients: bool, last_push: Instant, interval: Duration, now: Instant) -> bool {
    has_clients && now.saturating_duration_since(last_push) + Duration::from_millis(2) >= interval
}

/// Marks the due Links as pushed and returns what each needs. The caller holds the Link lock; the
/// composition and send happen after it is dropped.
fn take_due_link_pushes(
    links: &mut [ActiveLink],
    now: Instant,
    canvas: (u32, u32),
) -> Vec<LinkPush> {
    let mut due = Vec::new();
    for l in links {
        if !link_push_due(l.sender.has_clients(), l.last_push, l.interval, now) {
            continue;
        }
        l.last_push = now;
        let nv12 = matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
            .then(|| program_link_nv12(&l.cfg, l.sender.stream_input().is_some(), canvas))
            .flatten();
        due.push(LinkPush {
            sender: l.sender.clone(),
            target: l.cfg.target.clone(),
            nv12,
        });
    }
    due
}

/// Unique ids for Link senders (see [`ActiveLink::tag`]).
fn next_link_tag() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Subscribes a Link's audio thread to its mixer track and returns its stop flag.
fn spawn_link_audio(
    sender: &Arc<ferrous_link::LinkSender>,
    audio: &AudioEngine,
    cfg: &ferrous_core::LinkOutputSettings,
) -> Arc<AtomicBool> {
    let audio_stop = Arc::new(AtomicBool::new(false));
    if cfg.audio {
        let rx = audio.subscribe_track(cfg.audio_track);
        let (s, stop) = (sender.clone(), audio_stop.clone());
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
                    s.push_audio(&chunk);
                }
            }
        });
    }
    audio_stop
}

/// Starts/stops Ferrous Link outputs to match the settings.
fn sync_links(shared: &Shared, audio: &AudioEngine, settings: &Settings) {
    let old: Vec<ActiveLink> = std::mem::take(&mut *shared.links.lock());
    let mut links: Vec<ActiveLink> = Vec::new();
    // Shut the old senders down completely before starting new ones, so a restarted link gets its own
    // port back. Each link's audio thread holds a reference to its sender and lets go within ~100 ms of
    // being told to stop; starting the new sender before that found the port still taken and moved to
    // the next one, so receivers had to be pointed at a new port after every settings change.
    let deadline = Instant::now() + Duration::from_millis(500);
    for l in old {
        let sender = l.sender.clone();
        drop(l); // signals its audio thread to stop
        while Arc::strong_count(&sender) > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        drop(sender); // the last reference: closes the listener and records the port as just released
    }
    // (The new links are built without holding the lock.)
    let v = &settings.video;
    for cfg in settings.links.iter().filter(|l| l.enabled) {
        let fps = if cfg.fps == 0 {
            v.fps
        } else {
            cfg.fps.min(v.fps)
        };
        let (w, h) = if cfg.width == 0 || cfg.height == 0 {
            (v.base_width, v.base_height)
        } else {
            (cfg.width & !1, cfg.height & !1)
        };
        let sc = ferrous_link::sender::SenderConfig {
            name: cfg.name.clone(),
            codec: cfg.codec.clone(),
            width: w,
            height: h,
            fps,
            port: cfg.port,
            pin: cfg.pin.clone(),
            audio: cfg.audio,
            ffmpeg: ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path),
            external_stream: false,
        };
        // Kept on the Link so a GPU encoder that can't start at its first client can be replaced by
        // the FFmpeg path without waiting for the next settings change.
        let restart = sc.clone();
        match start_link_sender(sc, cfg, settings) {
            Ok((sender, plan)) => {
                let sender = Arc::new(sender);
                let audio_stop = spawn_link_audio(&sender, audio, cfg);
                let _ = shared.events.try_send(EngineEvent::Info(format!(
                    "Ferrous Link \"{}\" ready on port {}",
                    cfg.name, sender.port
                )));
                links.push(ActiveLink {
                    tag: next_link_tag(),
                    cfg: cfg.clone(),
                    sender,
                    sc: restart,
                    interval: Duration::from_secs_f64(1.0 / fps.max(1) as f64),
                    last_push: Instant::now() - Duration::from_secs(1),
                    audio_stop,
                    gpu: if plan.is_some() {
                        LinkGpuState::Waiting
                    } else {
                        LinkGpuState::Ffmpeg
                    },
                    gpu_plan: plan,
                    gpu_reply: None,
                    gpu_lease: None,
                });
            }
            Err(e) => {
                let _ = shared.events.try_send(EngineEvent::Error(format!(
                    "Ferrous Link \"{}\" failed: {e}",
                    cfg.name
                )));
            }
        }
    }
    // The render loop drops the encoders of the Links that are gone (by tag) as soon as it sees this
    // list; output encoders have no tag and are left alone.
    *shared.links.lock() = links;
}

/// Starts a link's sender. A Hardware link of the program picture with an NVIDIA encoder is fed by an
/// in-process GPU encoder straight from the canvas (no read-back, no FFmpeg on this PC), the way
/// recording is; anything else uses the FFmpeg encoder. The GPU encoder itself is created only when
/// the first receiver connects (the render loop asks for it), so an idle Link holds no NVENC session.
fn start_link_sender(
    mut sc: ferrous_link::sender::SenderConfig,
    cfg: &ferrous_core::LinkOutputSettings,
    settings: &Settings,
) -> anyhow::Result<(ferrous_link::LinkSender, Option<LinkGpuPlan>)> {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Multipass, Rate, Tuning};
    let v = &settings.video;
    let gpu = match &cfg.codec {
        ferrous_core::LinkCodec::Hardware {
            encoder,
            bitrate_kbps,
            preset,
        } if v.zero_copy_encoding
            && v.renderer != ferrous_core::RendererMode::Cpu
            && matches!(cfg.target, ferrous_core::LinkSourceTarget::Program)
            && sc.fps == v.fps =>
        {
            let codec = match encoder.as_str() {
                "h264_nvenc" => Some(Codec::H264),
                "hevc_nvenc" => Some(Codec::Hevc),
                _ => None,
            };
            codec.map(|codec| Config {
                codec,
                input: (v.base_width, v.base_height),
                output: (sc.width & !1, sc.height & !1),
                fps: sc.fps.max(1),
                // Variable bitrate around the target; no look-ahead, no B-frames: each frame leaves as
                // soon as it is encoded.
                rate: Rate::Vbr((*bitrate_kbps).max(1000)),
                // p6: cleaner detail at the same bitrate; NVENC runs on its own engine, so the game's
                // frame rate is unaffected.
                preset: (*preset).clamp(1, 7),
                // A keyframe every 2 s: fewer bitrate pulses; a new receiver waits at most 2 s to join.
                keyframe_interval_frames: sc.fps.max(1) * 2,
                lookahead_depth: 0,
                aq: true,
                aq_strength: 8,
                multipass: Multipass::Off,
                bframes: 0,
                b_ref: false,
                tuning: Tuning::Hq,
            })
        }
        _ => None,
    };
    if let Some(config) = gpu {
        // The sender accepts the in-process encoder's MPEG-TS; the encoder is requested later.
        sc.external_stream = true;
        let sender = ferrous_link::LinkSender::start(sc)?;
        let input = sender.stream_input().expect("external stream requested");
        return Ok((sender, Some(LinkGpuPlan { config, input })));
    }
    Ok((ferrous_link::LinkSender::start(sc)?, None))
}

/// An `EsMux` and the sender stream input for a Link's in-process encoder.
fn link_mux_parts(
    plan: &LinkGpuPlan,
) -> (
    ferrous_output::es_mux::EsMux,
    crossbeam_channel::Sender<Vec<u8>>,
) {
    use ferrous_render::ferrous_nvenc::Codec;
    let kind = if plan.config.codec == Codec::Hevc {
        ferrous_output::es_mux::EsKind::Hevc
    } else {
        ferrous_output::es_mux::EsKind::H264
    };
    let mux = ferrous_output::es_mux::EsMux::new(kind, plan.config.fps, plan.config.output);
    (mux, plan.input.clone())
}

/// The sink for a Link's in-process encoder: MPEG-TS into its sender's stream input.
fn link_encoder_sink(plan: &LinkGpuPlan) -> ferrous_render::ferrous_nvenc::Sink {
    let (mut mux, input) = link_mux_parts(plan);
    Box::new(move |p| {
        let mut buf = Vec::with_capacity(p.data.len() + p.data.len() / 180 * 8 + 1024);
        mux.frame(p.data, p.pts, p.dts, p.keyframe, &mut buf);
        match input.send_timeout(buf, Duration::from_millis(500)) {
            Ok(()) => true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => true, // a stalled receiver; it rejoins at a keyframe
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
        }
    })
}

/// The same sink for a Link that shares an output's encoder: packets arrive already owned by the
/// hub (and rebased to this Link's join keyframe).
fn link_hub_sink(
    plan: &LinkGpuPlan,
) -> impl FnMut(ferrous_output::EncodedFrame) -> bool + Send + 'static {
    let (mut mux, input) = link_mux_parts(plan);
    move |p: ferrous_output::EncodedFrame| {
        let mut buf = Vec::with_capacity(p.data.len() + p.data.len() / 180 * 8 + 1024);
        mux.frame(&p.data, p.pts, p.dts, p.keyframe, &mut buf);
        match input.send_timeout(buf, Duration::from_millis(500)) {
            Ok(()) => true,
            Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => true, // a stalled receiver; it rejoins at a keyframe
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
        }
    }
}

/// Restarts a Link through FFmpeg when its in-process GPU encoder couldn't start, on a worker so the
/// render thread never waits for the port to drain or for FFmpeg. If a settings change rebuilt the
/// Link meanwhile, the rebuilt one wins.
fn restart_link_with_ffmpeg(
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    tag: u64,
    cfg: ferrous_core::LinkOutputSettings,
    mut sc: ferrous_link::sender::SenderConfig,
    interval: Duration,
) {
    let name = cfg.name.clone();
    let spawned = thread::Builder::new()
        .name("link-ffmpeg".into())
        .spawn(move || {
            sc.external_stream = false;
            // The sender holds the port, so it must be stopped before its replacement can listen.
            let old = {
                let mut links = shared.links.lock();
                links
                    .iter()
                    .position(|l| l.tag == tag)
                    .map(|i| links.remove(i))
            };
            let Some(old) = old else { return };
            old.audio_stop.store(true, Ordering::Relaxed);
            let sender = old.sender.clone();
            drop(old);
            let deadline = Instant::now() + Duration::from_millis(500);
            while Arc::strong_count(&sender) > 1 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            drop(sender);
            let sender = match ferrous_link::LinkSender::start(sc.clone()) {
                Ok(s) => Arc::new(s),
                Err(e) => {
                    let _ = shared.events.try_send(EngineEvent::Error(format!(
                        "Ferrous Link \"{}\" failed: {e}",
                        cfg.name
                    )));
                    return;
                }
            };
            let audio_stop = spawn_link_audio(&sender, &audio, &cfg);
            let port = sender.port;
            {
                let mut links = shared.links.lock();
                if links.iter().any(|l| l.cfg.name == cfg.name) {
                    audio_stop.store(true, Ordering::Relaxed);
                    return;
                }
                links.push(ActiveLink {
                    tag: next_link_tag(),
                    cfg: cfg.clone(),
                    sender,
                    sc,
                    interval,
                    last_push: Instant::now() - Duration::from_secs(1),
                    audio_stop,
                    gpu: LinkGpuState::Ffmpeg,
                    gpu_plan: None,
                    gpu_reply: None,
                    gpu_lease: None,
                });
            }
            let _ = shared.events.try_send(EngineEvent::Info(format!(
                "Ferrous Link \"{}\" ready on port {}",
                cfg.name, port
            )));
        });
    if let Err(e) = spawned {
        log::warn!("couldn't restart Ferrous Link \"{name}\" through FFmpeg: {e}");
    }
}

struct ActiveTransition {
    from: ferrous_core::Scene,
    cfg: ferrous_core::Transition,
    start: Instant,
    stinger: Option<Box<dyn Source>>,
    /// The stinger source still starting on a helper thread (the transition holds the outgoing
    /// scene until its first frame arrives).
    stinger_rx: Option<Receiver<anyhow::Result<Box<dyn Source>>>>,
    /// Reused BGRA output buffer for the blended frame (see `transitions::apply_reusing`).
    scratch: Option<Arc<Vec<u8>>>,
    /// The luma wipe's map at the program size, resolved when the transition starts.
    luma: Option<Arc<Vec<u8>>>,
    /// The same at the vertical canvas's size.
    v_luma: Option<Arc<Vec<u8>>>,
}

impl Drop for ActiveTransition {
    fn drop(&mut self) {
        // A source (a hardware decoder and its FFmpeg) can take hundreds of milliseconds to drop;
        // the render thread has a frame to draw. The pending start, if any, is dropped by its helper
        // thread when the receiver goes away.
        if let Some(s) = self.stinger.take() {
            let _ = thread::Builder::new()
                .name("stinger-drop".into())
                .spawn(move || drop(s));
        }
    }
}

/// Resolves a transition's luma wipe map once (the render crate caches it; this saves a lock and a
/// key allocation per frame).
fn transition_luma(kind: &ferrous_core::TransitionKind, w: u32, h: u32) -> Option<Arc<Vec<u8>>> {
    match kind {
        ferrous_core::TransitionKind::Luma { wipe, image, .. } => Some(
            ferrous_render::transitions::luma_map(wipe, image.as_deref(), w, h),
        ),
        _ => None,
    }
}

/// Starts a stinger/matte video's source on a helper thread, so creating its decoder doesn't hold
/// up the frame where the scene changes.
fn start_stinger(kind: &ferrous_core::TransitionKind, env: &SourceEnv, fps: u32) -> StartedSource {
    let path = match kind {
        ferrous_core::TransitionKind::Stinger { path, .. }
        | ferrous_core::TransitionKind::Matte { path, .. } => path,
        _ => return (None, None),
    };
    let config = SourceConfig::Media {
        input: path.display().to_string(),
        looping: false,
        hw_decode: true,
    };
    let ctx = ferrous_capture::SourceContext {
        ffmpeg: env.ffmpeg.clone(),
        audio: None,
        item_id: 0,
        fps,
    };
    let (tx, rx) = crossbeam_channel::bounded(1);
    let spawned = thread::Builder::new()
        .name("stinger-start".into())
        .spawn(move || {
            let _ = tx.send(ferrous_capture::create_source(&config, &ctx));
        });
    match spawned {
        Ok(_) => (None, Some(rx)),
        Err(e) => {
            log::warn!("stinger: couldn't start its source thread: {e}");
            (None, None)
        }
    }
}

/// Takes a stinger source's result once its helper thread finishes.
fn poll_stinger(t: &mut ActiveTransition) {
    let Some(rx) = &t.stinger_rx else { return };
    match rx.try_recv() {
        Ok(Ok(s)) => {
            t.stinger = Some(s);
            t.stinger_rx = None;
        }
        Ok(Err(e)) => {
            log::warn!("stinger: {e}");
            t.stinger_rx = None;
        }
        Err(crossbeam_channel::TryRecvError::Empty) => {}
        Err(crossbeam_channel::TryRecvError::Disconnected) => t.stinger_rx = None,
    }
}

/// A frame waiting for its source's video filters.
struct FilterJob<'a> {
    slot: usize,
    id: u64,
    frame: VideoFrame,
    filters: &'a ferrous_core::filters::VideoFilters,
}

/// Runs each job's filter chain. With several filtered sources in a scene the
/// chains run side by side (each source has its own state), instead of one
/// after another on the render thread. Returns `(slot, filtered frame)`.
fn run_filters(
    cache: &mut HashMap<u64, CachedSource>,
    jobs: Vec<FilterJob<'_>>,
) -> Vec<(usize, VideoFrame)> {
    use rayon::prelude::*;
    fn one(
        c: &mut CachedSource,
        frame: VideoFrame,
        filters: &ferrous_core::filters::VideoFilters,
    ) -> VideoFrame {
        let t = Instant::now();
        let (out, err) = c.filters.apply(frame, filters);
        c.filter_error = err;
        c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
        out
    }
    if jobs.len() < 2 {
        return jobs
            .into_iter()
            .filter_map(|j| {
                cache
                    .get_mut(&j.id)
                    .map(|c| (j.slot, one(c, j.frame, j.filters)))
            })
            .collect();
    }
    let mut refs: HashMap<u64, &mut CachedSource> = cache
        .iter_mut()
        .filter(|(id, _)| jobs.iter().any(|j| j.id == **id))
        .map(|(k, v)| (*k, v))
        .collect();
    let work: Vec<_> = jobs
        .into_iter()
        .filter_map(|j| refs.remove(&j.id).map(|c| (j.slot, c, j.frame, j.filters)))
        .collect();
    work.into_par_iter()
        .map(|(slot, c, frame, filters)| (slot, one(c, frame, filters)))
        .collect()
}

/// Samples, filters and composes one scene's visible items.
///
/// `outer` is the transform of the item that references this scene, so a nested result can be
/// bounded to what the parent shows. The second value, when set, is the transform to draw the
/// returned frame with instead of `outer` (the frame is smaller and already folded its placement).
/// Max depth for scenes nested in scenes (also stops cycles).
const MAX_NESTING: usize = 4;

/// The frames a scene's visible items produced this composition, in draw order, with the ids they
/// belong to.
struct SceneLayers {
    frames: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )>,
    ids: Vec<u64>,
}

impl SceneLayers {
    /// One [`Layer`] per frame, borrowing the frames (call the compositor before dropping this).
    fn layers(&self) -> Vec<Layer<'_>> {
        self.frames
            .iter()
            .map(|(frame, transform, plan)| Layer {
                frame,
                transform: *transform,
                filters: plan,
            })
            .collect()
    }
}

/// Samples, filters and gathers one scene's visible items, ready to compose. `depth` is how deep in
/// scenes-nested-in-scenes this is; only the top level may take GPU-resident frames.
fn collect_scene_layers(
    scene: &ferrous_core::Scene,
    all: Option<&SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
) -> SceneLayers {
    // One slot per drawn item, in order; filtered frames are dropped into
    // their slots once every chain has run.
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    for item in &scene.items {
        // Shown or hidden with a transition: still drawn while it plays, with its animated transform.
        let Some(transform) = presence(cache, item) else {
            continue;
        };
        if let (SourceConfig::Scene { name }, Some(all)) = (&item.source, all) {
            if depth < MAX_NESTING && *name != scene.name {
                if let Some(inner) = all.scenes.iter().find(|s| s.name == *name) {
                    let (f, fitted) = compose_nested(
                        inner,
                        Some(all),
                        cache,
                        compositor,
                        depth + 1,
                        Some(transform),
                    );
                    if let Some(c) = cache.get_mut(&item.id) {
                        // The nested scene's own canvas, not the (possibly bounded) picture it
                        // composed to: hit-testing and show/hide transitions use this size.
                        c.size = compositor.size();
                    }
                    slots.push((f, fitted.unwrap_or(transform), Vec::new()));
                    ids.push(item.id);
                }
            }
            continue;
        }
        let t = Instant::now();
        // Nested scenes compose on the CPU, so only the top level may take GPU-resident frames.
        let gpu = depth == 0
            && (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
            && gpu_resident_ok(&item.video_filters);
        let mut latest = item_frame_with(cache, item, gpu);
        if latest
            .as_ref()
            .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
        {
            latest = item_frame_with(cache, item, false);
        }
        if let Some(c) = cache.get_mut(&item.id) {
            if let Some(f) = latest {
                // An auto-sized browser's frame is smaller than its page: report and draw it at
                // the page's own size, so hit-testing, transitions and the picture all agree
                // with what the viewer saw before the capture was shrunk.
                let native = auto_browser_native(item, all);
                c.size = native.unwrap_or((f.width, f.height));
                let mut plan = Vec::new();
                if item.video_filters.iter().any(|f| f.enabled) {
                    // On the GPU the filters run as passes over the layer's texture; a chain with a
                    // plugin (CPU only), or the CPU compositor, filters the frame here instead.
                    match compositor
                        .is_gpu()
                        .then(|| c.filters.plan(&f, &item.video_filters))
                        .flatten()
                    {
                        Some((p, err)) => {
                            c.filter_error = err;
                            plan = p;
                        }
                        None => jobs.push(FilterJob {
                            slot: slots.len(),
                            id: item.id,
                            frame: f.to_bgra(),
                            filters: &item.video_filters,
                        }),
                    }
                } else {
                    c.filter_error = None;
                }
                let draw_t = transform_for_frame(item, &f, all, transform);
                slots.push((f, draw_t, plan));
                ids.push(item.id);
            }
            c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
            c.acc.3 = true;
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    SceneLayers { frames: slots, ids }
}

fn compose_nested(
    scene: &ferrous_core::Scene,
    all: Option<&SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    outer: Option<ferrous_core::Transform>,
) -> (VideoFrame, Option<ferrous_core::Transform>) {
    let collected = collect_scene_layers(scene, all, cache, compositor, depth);
    let layers = collected.layers();
    if depth > 0 {
        match outer {
            Some(outer) => {
                let nf = compositor.compose_nested(&layers, compositor.size(), outer);
                (nf.frame, Some(nf.transform))
            }
            // A nested scene drawn by the vertical layout gets no parent transform to fold in.
            None => (compositor.compose_transparent(&layers), None),
        }
    } else {
        let out = compositor.compose_timed(&layers);
        attribute(cache, &collected.ids, &out);
        (out.frame, None)
    }
}

/// Composes a scene for an auxiliary picture and reads back only an RGBA preview, without touching
/// the program preview or the memo. `key` is the widget's stable deferred key (see
/// [`AuxPreviewKeys`]): the renderer submits `out_size`'s picture now and returns the previous call's
/// for `key`, so the render thread never waits on the read-back. `out_size` is the preview size;
/// `crop` is a canvas rectangle sampled into it (`None` for the whole canvas).
fn compose_scene_auxiliary_preview_deferred(
    key: u64,
    scene: &ferrous_core::Scene,
    all: Option<&SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    out_size: (u32, u32),
    crop: Option<(u32, u32, u32, u32)>,
) -> Option<(Vec<u8>, (u32, u32))> {
    let collected = collect_scene_layers(scene, all, cache, compositor, 0);
    let layers = collected.layers();
    compositor.compose_auxiliary_preview_deferred(key, &layers, out_size, crop)
}

/// The multiview thumbnail width (the UI shows them at 360 pixels across).
const MULTIVIEW_PREVIEW_WIDTH: u32 = 360;

/// The multiview thumbnail size for `canvas`: exactly what `preview_rgba(&canvas, 360)` made
/// (a 1440p canvas gives 360x203, not 360x202).
fn multiview_size(canvas: (u32, u32), width: u32) -> (u32, u32) {
    ferrous_render::preview_size(canvas.0, canvas.1, width)
}

/// The source projector's picture size on `canvas`: the source scaled by `fit`, in whole pixels,
/// never larger than the canvas (the old path's crop out of the canvas).
fn projector_size(size: (u32, u32), fit: f32, canvas: (u32, u32)) -> (u32, u32) {
    (
        ((size.0 as f32 * fit).round() as u32).min(canvas.0),
        ((size.1 as f32 * fit).round() as u32).min(canvas.1),
    )
}

/// Where to draw an item this frame, or `None` when it's hidden. Tracks when its visibility last
/// changed so its show / hide transition can play (the first sighting never animates).
fn presence(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<ferrous_core::Transform> {
    let plain = item.visible.then_some(item.transform);
    let Some(c) = cache.get_mut(&item.id) else {
        return plain;
    };
    let since = match c.shown {
        Some((v, at)) if v == item.visible => at,
        prev => {
            let at = if prev.is_none() {
                Instant::now() - Duration::from_secs(3600)
            } else {
                Instant::now()
            };
            c.shown = Some((item.visible, at));
            at
        }
    };
    let Some(tr) = (if item.visible {
        item.show_transition
    } else {
        item.hide_transition
    }) else {
        return plain;
    };
    let p = since.elapsed().as_secs_f32() * 1000.0 / tr.ms.max(1) as f32;
    if p >= 1.0 {
        return plain;
    }
    let shown = if item.visible { p } else { 1.0 - p };
    Some(tr.apply(&item.transform, shown, c.size))
}

/// An item's newest raw frame. A clone reads its original's frame; cloning a
/// clone (or yourself) shows nothing, which also rules out cycles.
#[cfg(test)]
fn item_frame(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<VideoFrame> {
    item_frame_with(cache, item, false)
}

/// Whether the GPU compositor can run all of an item's filters without the picture on the CPU
/// (plugins and background removal read pixels, so they need CPU frames).
fn gpu_resident_ok(filters: &ferrous_core::filters::VideoFilters) -> bool {
    use ferrous_core::filters::VideoFilter;
    !filters.iter().any(|f| {
        f.enabled
            && matches!(
                f.filter,
                VideoFilter::Plugin { .. } | VideoFilter::BackgroundRemoval { .. }
            )
    })
}

/// [`item_frame`], preferring a frame that lives only on the GPU when `gpu` is set and the source has one.
fn item_frame_with(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
    gpu: bool,
) -> Option<VideoFrame> {
    let id = match &item.source {
        SourceConfig::Clone { source } => {
            if *source == item.id || matches!(cache.get(source)?.config, SourceConfig::Clone { .. })
            {
                return None;
            }
            *source
        }
        _ => item.id,
    };
    let src = cache.get_mut(&id)?.source.as_mut()?;
    if gpu {
        if let Some(f) = src.latest_gpu_frame() {
            return Some(f);
        }
    }
    src.latest_frame()
}

/// Adds a composition's per-layer costs to each item's frame accumulator.
fn attribute(cache: &mut HashMap<u64, CachedSource>, ids: &[u64], out: &ferrous_render::Composed) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(c) = cache.get_mut(id) {
            c.acc.1 += out.cpu_ms.get(i).copied().unwrap_or(0.0);
            c.acc.2 += out.gpu_ms.get(i).copied().unwrap_or(0.0);
        }
    }
}

/// Composes a scene on the vertical canvas using its vertical layout.
fn compose_vertical(
    scene: &ferrous_core::Scene,
    all: &SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    canvas: (u32, u32),
    main: (u32, u32),
) -> VideoFrame {
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    for item in &scene.items {
        let mut filtered = false;
        let frame = if let SourceConfig::Scene { name } = &item.source {
            all.scenes
                .iter()
                .find(|s| s.name == *name && s.name != scene.name)
                .map(|inner| compose_nested(inner, Some(all), cache, compositor, 1, None).0)
        } else {
            let gpu = (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
                && gpu_resident_ok(&item.video_filters);
            let mut f = item_frame_with(cache, item, gpu);
            if f.as_ref()
                .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
            {
                f = item_frame_with(cache, item, false);
            }
            f.inspect(|_| filtered = item.video_filters.iter().any(|f| f.enabled))
        };
        let Some(f) = frame else { continue };
        // The size the UI hit-tests with and OBS-imported layouts resolve against. The main canvas
        // records it too, but it isn't composed while only the vertical canvas is on screen.
        // Auto-sized browser frames are smaller than the page, so report the page's size.
        let native = auto_browser_native(item, Some(all));
        if let Some(c) = cache.get_mut(&item.id) {
            c.size = native.unwrap_or((f.width, f.height));
        }
        let (t, visible) = scene.vertical_layout(item, canvas, main);
        if visible {
            let mut plan = Vec::new();
            if filtered {
                let planned = if compositor.is_gpu() {
                    cache.get_mut(&item.id).and_then(|c| {
                        c.filters
                            .plan(&f, &item.video_filters)
                            .map(|(p, err)| (c, p, err))
                    })
                } else {
                    None
                };
                match planned {
                    Some((c, p, err)) => {
                        c.filter_error = err;
                        plan = p;
                    }
                    None => jobs.push(FilterJob {
                        slot: slots.len(),
                        id: item.id,
                        frame: f.to_bgra(),
                        filters: &item.video_filters,
                    }),
                }
            }
            let draw_t = transform_for_frame(item, &f, Some(all), t);
            slots.push((f, draw_t, plan));
            ids.push(item.id);
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    let frames = slots;
    let layers: Vec<Layer<'_>> = frames
        .iter()
        .map(|(frame, transform, plan)| Layer {
            frame,
            transform: *transform,
            filters: plan,
        })
        .collect();
    let out = compositor.compose_timed(&layers);
    attribute(cache, &ids, &out);
    out.frame
}

struct SourceEnv {
    fps: u32,
    ffmpeg: PathBuf,
    mixer: Arc<Mixer>,
    /// The program canvas (base resolution), for resolving vertical layouts.
    canvas: (u32, u32),
    /// The vertical canvas, when one is configured.
    vertical_canvas: Option<(u32, u32)>,
}

/// The page size an auto-sized browser item is laid out at (its configured viewport), following a
/// Source Clone to the original item.
fn auto_browser_native(
    item: &ferrous_core::SceneItem,
    all: Option<&SceneCollection>,
) -> Option<(u32, u32)> {
    let source = match &item.source {
        SourceConfig::Clone { source } => {
            &all?
                .scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == *source)?
                .source
        }
        source => source,
    };
    match source {
        SourceConfig::Browser {
            width,
            height,
            auto_size: true,
            ..
        } => Some(((*width).clamp(16, 3840), (*height).clamp(16, 2160))),
        _ => None,
    }
}

/// The transform to hand the compositor for `frame`. An auto-sized browser captures fewer pixels
/// than its page's viewport, so scale and crop are mapped back into the page's own pixels: the
/// picture lands exactly where the full-size capture did.
fn transform_for_frame(
    item: &ferrous_core::SceneItem,
    frame: &VideoFrame,
    all: Option<&SceneCollection>,
    t: ferrous_core::Transform,
) -> ferrous_core::Transform {
    let Some((nw, nh)) = auto_browser_native(item, all) else {
        return t;
    };
    if frame.width == 0
        || frame.height == 0
        || (frame.width, frame.height) == (nw.max(1), nh.max(1))
    {
        return t;
    }
    let (kx, ky) = (
        nw as f32 / frame.width as f32,
        nh as f32 / frame.height as f32,
    );
    // The item's crop is in page pixels; the frame has fewer, so map it down too.
    let crop = [
        (t.crop[0] as f32 / kx).round() as u32,
        (t.crop[1] as f32 / ky).round() as u32,
        (t.crop[2] as f32 / kx).round() as u32,
        (t.crop[3] as f32 / ky).round() as u32,
    ];
    ferrous_core::Transform {
        scale_x: t.scale_x * kx,
        scale_y: t.scale_y * ky,
        crop,
        ..t
    }
}

/// The scale a browser item is shown at: the larger of its program and vertical placements.
fn shown_scale(
    item: &ferrous_core::SceneItem,
    scene: &ferrous_core::Scene,
    env: &SourceEnv,
) -> (f32, f32) {
    let mut scale = (item.transform.scale_x, item.transform.scale_y);
    if let Some(vc) = env.vertical_canvas {
        let (vt, _) = scene.vertical_layout(item, vc, env.canvas);
        scale.0 = scale.0.max(vt.scale_x);
        scale.1 = scale.1.max(vt.scale_y);
    }
    scale
}

/// The capture size for every auto-sized browser, keyed by its item id. A Source Clone shares the
/// original's capture, so the largest placement of any clone (and of the original) decides it: a
/// big clone must not end up upscaling a capture sized for a small original.
fn auto_capture_sizes(scenes: &SceneCollection, env: &SourceEnv) -> HashMap<u64, (u32, u32)> {
    let mut max_scale: HashMap<u64, (f32, f32)> = HashMap::new();
    let mut native: HashMap<u64, (u32, u32)> = HashMap::new();
    for scene in &scenes.scenes {
        for item in &scene.items {
            let (id, source) = match &item.source {
                SourceConfig::Clone { source } => {
                    let Some(original) = scenes
                        .scenes
                        .iter()
                        .flat_map(|s| &s.items)
                        .find(|i| i.id == *source)
                    else {
                        continue;
                    };
                    if !matches!(
                        original.source,
                        SourceConfig::Browser {
                            auto_size: true,
                            ..
                        }
                    ) {
                        continue;
                    }
                    (*source, &original.source)
                }
                source @ SourceConfig::Browser {
                    auto_size: true, ..
                } => (item.id, source),
                _ => continue,
            };
            let SourceConfig::Browser { width, height, .. } = source else {
                continue;
            };
            native.insert(id, ((*width).clamp(16, 3840), (*height).clamp(16, 2160)));
            let scale = shown_scale(item, scene, env);
            let e = max_scale.entry(id).or_insert((0.0, 0.0));
            e.0 = e.0.max(scale.0);
            e.1 = e.1.max(scale.1);
        }
    }
    native
        .into_iter()
        .map(|(id, size)| {
            let scale = max_scale.get(&id).copied().unwrap_or((1.0, 1.0));
            (id, ferrous_core::scene::browser_capture_size(size, scale))
        })
        .collect()
}

/// Starts a source, auto-sizing browsers through their live capture handle.
fn start_config_source(
    config: &SourceConfig,
    ctx: &ferrous_capture::SourceContext,
    auto_capture: Option<(u32, u32)>,
) -> StartResult {
    if let SourceConfig::Browser {
        url,
        width,
        height,
        fps,
        css,
        auto_size: true,
    } = config
    {
        let fps = if ctx.fps > 0 {
            (*fps).min(ctx.fps)
        } else {
            *fps
        };
        let capture = auto_capture.unwrap_or((*width, *height));
        let (source, size) = ferrous_capture::browser::BrowserSource::start_auto(
            url,
            (*width, *height),
            capture,
            fps,
            css,
        )?;
        return Ok(LaunchedSource {
            source: Box::new(source),
            capture: Some(size),
        });
    }
    Ok(LaunchedSource {
        source: ferrous_capture::create_source(config, ctx)?,
        capture: None,
    })
}

/// Creates, recreates and drops sources so the cache matches every item in
/// every scene. Sources stay warm across scene switches, like OBS.
fn sync_sources(
    cache: &mut HashMap<u64, CachedSource>,
    scenes: &SceneCollection,
    env: &SourceEnv,
    shown: &HashSet<u64>,
    idle_grace: Duration,
) {
    let mut wanted: HashMap<u64, (&ferrous_core::SceneItem, &ferrous_core::Scene)> = HashMap::new();
    for scene in &scenes.scenes {
        for item in &scene.items {
            wanted.insert(item.id, (item, scene));
        }
    }
    // Sources (and filter chains) can take hundreds of milliseconds to drop; do it off the render
    // thread, like failed outputs.
    let mut retired_sources: Vec<Box<dyn Source>> = Vec::new();
    let mut retired_entries: Vec<CachedSource> = Vec::new();
    let auto_sizes = auto_capture_sizes(scenes, env);
    let gone: Vec<u64> = cache
        .keys()
        .filter(|id| !wanted.contains_key(id))
        .copied()
        .collect();
    for id in gone {
        if let Some(c) = cache.remove(&id) {
            retired_entries.push(c);
        }
    }
    for (id, (item, _scene)) in wanted {
        let config = &item.source;
        let auto_capture = auto_sizes.get(&id).copied();
        let entry = cache.entry(id).or_insert_with(|| CachedSource {
            config: config.clone(),
            source: None,
            capture: None,
            last_attempt: Instant::now() - Duration::from_secs(60),
            error: None,
            size: (0, 0),
            audio: None,
            filters: Default::default(),
            filter_error: None,
            perf: SourcePerf::default(),
            acc: (0.0, 0.0, 0.0, false),
            idle_since: None,
            starting: None,
            shown: None,
        });
        // Sources nobody can see stop after a grace period (and don't start).
        let needed = item.keep_running
            || shown.contains(&id)
            || matches!(
                config,
                SourceConfig::Scene { .. } | SourceConfig::Clone { .. }
            );
        let sleeping = if needed {
            entry.idle_since = None;
            false
        } else {
            let since = *entry.idle_since.get_or_insert_with(Instant::now);
            since.elapsed() >= idle_grace
        };
        if sleeping {
            entry.starting = None;
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                log::debug!("source {id} ({}) idle, stopped", item.name);
                retired_sources.push(s);
            }
            // Release the mixer channel too: otherwise its filters keep processing silence forever.
            entry.audio = None;
            entry.config = config.clone();
            continue;
        }
        if entry.config != *config {
            // Some sources (OBS plugins) take new settings without a restart.
            let updated = entry.source.as_mut().is_some_and(|s| s.update(config));
            entry.config = config.clone();
            if !updated {
                entry.capture = None;
                if let Some(s) = entry.source.take() {
                    retired_sources.push(s);
                }
                entry.starting = None;
                entry.last_attempt = Instant::now() - Duration::from_secs(60);
            }
        }
        let dead = entry.source.as_ref().is_some_and(|s| !s.is_alive());
        if dead {
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                retired_sources.push(s);
            }
        }
        // The item was resized (or the vertical layout changed): take the new capture size while
        // the page keeps running, its layout and state untouched.
        if let (Some(size), Some(capture)) = (auto_capture, &entry.capture) {
            capture.set(size.0, size.1);
        }
        if matches!(
            config,
            SourceConfig::Scene { .. } | SourceConfig::Clone { .. }
        ) {
            continue; // composed by the engine itself
        }
        // A start on a helper thread: take its result once it's there.
        if let Some(p) = &entry.starting {
            match p.rx.try_recv() {
                Ok(res) => {
                    let p = entry.starting.take().expect("checked above");
                    if p.config == *config {
                        finish_start(entry, item, res, p.channel);
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => entry.starting = None,
            }
        }
        // Not yet seen: wait to be shown rather than starting it.
        if entry.source.is_none()
            && entry.starting.is_none()
            && needed
            && entry.last_attempt.elapsed() >= Duration::from_secs(2)
        {
            entry.last_attempt = Instant::now();
            let has_audio = may_have_audio(config);
            let channel = has_audio.then(|| {
                env.mixer
                    .source_channel(&format!("source-{id}"), &item.name)
            });
            let sink: Option<ferrous_capture::AudioSink> = channel.clone().map(|c| {
                let f: ferrous_capture::AudioSink =
                    Arc::new(move |samples: &[f32]| c.push(samples));
                f
            });
            let ctx = ferrous_capture::SourceContext {
                ffmpeg: env.ffmpeg.clone(),
                audio: sink,
                item_id: id,
                fps: env.fps,
            };
            if starts_instantly(config) {
                let res = start_config_source(config, &ctx, auto_capture);
                finish_start(entry, item, res, channel);
            } else {
                let (tx, rx) = crossbeam_channel::bounded::<StartResult>(1);
                let cfg = config.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("start source {id}"))
                    .spawn(move || {
                        // Nobody waiting any more: the source is dropped here.
                        let _ = tx.send(start_config_source(&cfg, &ctx, auto_capture));
                    });
                match spawned {
                    Ok(_) => {
                        entry.starting = Some(PendingStart {
                            config: config.clone(),
                            channel,
                            rx,
                        })
                    }
                    Err(e) => finish_start(entry, item, Err(e.into()), channel),
                }
            }
        }
        if let Some(ch) = &entry.audio {
            ch.set_filters(&item.audio_filters);
            ch.set_tracks(item.audio_tracks);
            ch.set_monitor(monitor_mode(item.audio_monitor));
            ch.set_delay_ms(item.audio_sync_ms);
            if *ch.name.lock() != item.name {
                *ch.name.lock() = item.name.clone();
            }
        }
    }
    if !retired_sources.is_empty() || !retired_entries.is_empty() {
        let _ = std::thread::Builder::new()
            .name("source-stop".into())
            .spawn(move || {
                // Filter chains and sources may join threads or kill helper processes.
                drop(retired_entries);
                for s in retired_sources {
                    drop(s);
                }
            });
    }
}

/// Puts a newly started source (or its error) in place.
fn finish_start(
    entry: &mut CachedSource,
    item: &ferrous_core::SceneItem,
    res: StartResult,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
) {
    match res {
        Ok(started) => {
            entry.source = Some(started.source);
            entry.capture = started.capture;
            entry.error = None;
            if let Some(ch) = &channel {
                ch.set_volume(item.audio_volume);
                ch.set_muted(item.audio_muted);
            }
            entry.audio = channel;
        }
        Err(e) => {
            if entry.error.as_deref() != Some(&e.to_string()) {
                log::warn!("source {}: {e}", item.id);
            }
            entry.error = Some(e.to_string());
        }
    }
}

/// Notices outputs that stopped and schedules reconnects. Runs on the render thread, so it only looks
/// at state: starting FFmpeg (and, for zero-copy, asking this very thread for a GPU encoder) happens on
/// a helper thread, and the outputs lock is never held while something starts.
fn supervise(shared: &Arc<Shared>, audio: &Arc<AudioEngine>) {
    let mut starts: Vec<Restart> = Vec::new();
    // Failed outputs are stopped off the render thread: dropping one waits for its FFmpeg
    // process/threads (up to the 15 s stop grace), which would freeze every output and the UI.
    let mut retired = Vec::new();
    {
        let mut o = shared.outputs.lock();
        // Extra destinations: report drops and reconnect (up to MAX_RECONNECTS).
        for e in o.extras.iter_mut() {
            if e.output.as_ref().is_some_and(|out| !out.is_running()) {
                let out = e.output.take().unwrap();
                let err = out
                    .stats
                    .error()
                    .unwrap_or_else(|| "connection closed".into());
                let _ = shared.events.try_send(EngineEvent::Error(format!(
                    "{} disconnected: {err}",
                    e.name
                )));
                e.retry_at = Some(Instant::now() + RECONNECT_DELAY);
                retired.push(out);
            }
            if e.output.is_none() && !e.starting && e.retry_at.is_some_and(|t| Instant::now() >= t)
            {
                e.attempts += 1;
                e.starting = true;
                starts.push(Restart::Extra {
                    name: e.name.clone(),
                    vertical: e.vertical,
                    cfg: e.cfg.clone(),
                    attempt: e.attempts,
                });
            }
        }
        o.extras
            .retain(|e| e.output.is_some() || e.retry_at.is_some() || e.starting);
        if o.replay.as_ref().is_some_and(|(r, _)| !r.is_running()) {
            let (r, _) = o.replay.take().unwrap();
            let err = r.stats.error().unwrap_or_else(|| "FFmpeg exited".into());
            let _ = shared
                .events
                .try_send(EngineEvent::Error(format!("Replay buffer stopped: {err}")));
            retired.push(r);
        }
        if o.record.as_ref().is_some_and(|r| !r.is_running()) {
            let rec = o.record.take().unwrap();
            let err = rec.stats.error().unwrap_or_else(|| "FFmpeg exited".into());
            let _ = shared
                .events
                .try_send(EngineEvent::Error(format!("Recording stopped: {err}")));
            retired.push(rec);
            o.record_path = None;
        }
        if o.stream.as_ref().is_some_and(|s| !s.is_running()) {
            let stream = o.stream.take().unwrap();
            let err = stream
                .stats
                .error()
                .unwrap_or_else(|| "connection closed".into());
            let _ = shared
                .events
                .try_send(EngineEvent::Error(format!("Stream disconnected: {err}")));
            retired.push(stream);
            let cfg = shared.stream_config.lock().clone();
            match (cfg, o.stream_retry.as_mut()) {
                // Died again during a reconnect's probation: keep counting.
                (Some(_), Some(r)) => r.at = Instant::now() + RECONNECT_DELAY,
                (Some(config), None) => {
                    o.stream_retry = Some(StreamRetry {
                        config,
                        attempts: 0,
                        at: Instant::now() + RECONNECT_DELAY,
                        starting: false,
                    })
                }
                (None, _) => o.stream_retry = None,
            }
        }
        if o.stream.is_none() {
            if let Some(retry) = o.stream_retry.as_mut() {
                if !retry.starting && Instant::now() >= retry.at {
                    retry.attempts += 1;
                    retry.starting = true;
                    starts.push(Restart::Stream {
                        cfg: retry.config.clone(),
                        attempt: retry.attempts,
                    });
                }
            }
        } else if let Some(r) = &o.stream_retry {
            // Reconnected stream has been stable past its probation window.
            if !r.starting && Instant::now() >= r.at {
                o.stream_retry = None;
                let _ = shared
                    .events
                    .try_send(EngineEvent::Info("Stream reconnected".into()));
            }
        }
    }
    if !retired.is_empty() {
        for out in retired {
            // Dropping waits for FFmpeg/threads; do it away from the render loop.
            let _ = thread::Builder::new()
                .name("output-stop".into())
                .spawn(move || drop(out));
        }
    }
    if starts.is_empty() {
        return;
    }
    let (shared, audio) = (shared.clone(), audio.clone());
    let spawned = thread::Builder::new()
        .name("reconnect".into())
        .spawn(move || {
            for s in starts {
                restart(&shared, &audio, s);
            }
        });
    if let Err(e) = spawned {
        log::warn!("reconnect thread: {e}");
    }
}

/// A reconnect to run off the render thread (see [`supervise`]).
enum Restart {
    Stream {
        cfg: OutputConfig,
        attempt: u32,
    },
    Extra {
        name: String,
        vertical: bool,
        cfg: OutputConfig,
        attempt: u32,
    },
}

fn restart(shared: &Shared, audio: &AudioEngine, r: Restart) {
    match r {
        Restart::Stream { cfg, attempt } => {
            // The usual start, zero-copy GPU encoding included (it used to fall back to FFmpeg here).
            let started = start_output(shared, audio, cfg);
            let mut o = shared.outputs.lock();
            let Some(retry) = o.stream_retry.as_mut() else {
                return; // stopped meanwhile: a new output is dropped here
            };
            retry.starting = false;
            match started {
                Ok(out) if o.stream.is_none() => {
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "Reconnecting (attempt {attempt})…"
                    )));
                    o.stream = Some(out);
                    // Stay in retry mode until it has survived a while.
                    if let Some(r) = o.stream_retry.as_mut() {
                        r.at = Instant::now() + Duration::from_secs(30);
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = shared
                        .events
                        .try_send(EngineEvent::Error(format!("Reconnect failed: {e}")));
                    if let Some(r) = o.stream_retry.as_mut() {
                        r.at = Instant::now() + RECONNECT_DELAY;
                    }
                }
            }
            if attempt >= MAX_RECONNECTS && o.stream.is_none() {
                o.stream_retry = None;
                let _ = shared
                    .events
                    .try_send(EngineEvent::Error("Gave up reconnecting".into()));
            }
        }
        Restart::Extra {
            name,
            vertical,
            cfg,
            attempt,
        } => {
            let started = start_output_on(shared, audio, cfg, vertical);
            let mut o = shared.outputs.lock();
            let Some(e) = o.extras.iter_mut().find(|e| e.name == name && e.starting) else {
                return; // stopped meanwhile
            };
            e.starting = false;
            match started {
                Ok(out) => {
                    e.output = Some(out);
                    e.retry_at = None;
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "{name}: reconnecting (attempt {attempt})…"
                    )));
                }
                Err(_) if attempt < MAX_RECONNECTS => {
                    e.retry_at = Some(Instant::now() + RECONNECT_DELAY)
                }
                Err(err) => {
                    e.retry_at = None;
                    let _ = shared.events.try_send(EngineEvent::Error(format!(
                        "{name}: gave up reconnecting: {err}"
                    )));
                }
            }
        }
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;
    use ferrous_core::{SceneCollection, SourceConfig};

    fn color() -> SourceConfig {
        SourceConfig::Color {
            bgra: [1, 2, 3, 255],
            width: 16,
            height: 16,
        }
    }

    /// A: item (visible), hidden item, nested scene B.  B: one item.  C: one item.
    fn collection() -> (SceneCollection, [u64; 5]) {
        let mut c = SceneCollection::default();
        let a = 0;
        let b = c.add_scene("B");
        let cc = c.add_scene("C");
        c.scenes[a].name = "A".into();
        let shown = c.add_item_to(a, "shown", color());
        let hidden = c.add_item_to(a, "hidden", color());
        c.scenes[a]
            .items
            .iter_mut()
            .find(|i| i.id == hidden)
            .unwrap()
            .visible = false;
        let inb = c.add_item_to(b, "inb", color());
        let nest = c.add_item_to(a, "nest", SourceConfig::Scene { name: "B".into() });
        let inc = c.add_item_to(cc, "inc", color());
        let _ = inb;
        (c, [shown, hidden, nest, inb, inc])
    }

    #[test]
    fn only_what_is_on_screen_is_shown() {
        let (c, [shown, hidden, nest, inb, inc]) = collection();
        let s = shown_items(&c, 0, None, None, &[]);
        assert!(
            s.contains(&shown) && s.contains(&nest) && s.contains(&inb),
            "{s:?}"
        );
        assert!(!s.contains(&hidden) && !s.contains(&inc));
        // The studio preview scene and a Link scene target count too.
        let s = shown_items(&c, 0, Some(2), None, &[]);
        assert!(s.contains(&inc));
        let s = shown_items(
            &c,
            0,
            None,
            None,
            &[ferrous_core::LinkSourceTarget::Scene { name: "C".into() }],
        );
        assert!(s.contains(&inc));
        // A scene that nests itself can't loop.
        let mut c2 = c.clone();
        c2.add_item_to(1, "self", SourceConfig::Scene { name: "B".into() });
        let _ = shown_items(&c2, 1, None, None, &[]);
    }

    /// With only the vertical canvas drawn, an item that only the main layout shows (and has no sound)
    /// rests, and one only the vertical layout shows runs; with only the main canvas drawn it is the
    /// other way round. Sources that bring sound follow either layout.
    #[test]
    fn only_the_canvas_being_drawn_decides_what_runs() {
        let mut c = SceneCollection::default();
        let main_only = c.add_item_to(0, "main only", color());
        let vert_only = c.add_item_to(0, "vertical only", color());
        let both = c.add_item_to(0, "both", color());
        let sound = c.add_item_to(
            0,
            "sound",
            SourceConfig::Media {
                input: "x.mp4".into(),
                looping: false,
                hw_decode: false,
            },
        );
        let sc = &mut c.scenes[0];
        for (id, vis) in [
            (main_only, false),
            (vert_only, true),
            (both, true),
            (sound, false),
        ] {
            sc.vertical.push(ferrous_core::scene::VerticalPlacement {
                item_id: id,
                visible: vis,
                transform: Default::default(),
            });
        }
        sc.items
            .iter_mut()
            .find(|i| i.id == vert_only)
            .unwrap()
            .visible = false;
        let run = |use_: CanvasUse| shown_items_for(&c, 0, None, None, &[], use_);
        let v = run(CanvasUse {
            main: false,
            vertical: true,
        });
        assert!(
            !v.contains(&main_only)
                && v.contains(&vert_only)
                && v.contains(&both)
                && v.contains(&sound),
            "vertical only: {v:?}"
        );
        let m = run(CanvasUse {
            main: true,
            vertical: false,
        });
        assert!(
            m.contains(&main_only)
                && !m.contains(&vert_only)
                && m.contains(&both)
                && m.contains(&sound),
            "main only: {m:?}"
        );
        let b = run(CanvasUse::BOTH);
        assert!(b.contains(&main_only) && b.contains(&vert_only) && b.contains(&both));
        // Nothing drawn is a real state after the first frame: nothing needs to run.
        let none = CanvasUse::from_frame(false, false);
        assert!(!none.main && !none.vertical);
    }

    /// A filtered source composes to the same picture whether its filters run as GPU passes or on the
    /// CPU (the GPU path is only taken on a real or forced GPU; skipped when there is none).
    #[test]
    fn filtered_sources_compose_the_same_on_gpu_and_cpu() {
        use ferrous_core::filters::{Filter, VideoFilter};
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut gpu, err) = Renderer::new(128, 72, true);
        if err.is_some() || !gpu.is_gpu() {
            eprintln!("no GPU; skipping");
            return;
        }
        let (mut cpu, _) = Renderer::new(128, 72, false);
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        // Static sources, so both renderers see exactly the same frames: a skin-toned card through colour
        // correction, with a green card keyed out on top of it.
        let skin = c.add_item_to(
            0,
            "skin",
            SourceConfig::Color {
                bgra: [120, 150, 220, 255],
                width: 128,
                height: 72,
            },
        );
        let green = c.add_item_to(
            0,
            "green",
            SourceConfig::Color {
                bgra: [30, 200, 40, 255],
                width: 64,
                height: 72,
            },
        );
        for it in c.scenes[0].items.iter_mut() {
            if it.id == skin {
                it.video_filters = vec![Filter {
                    enabled: true,
                    filter: VideoFilter::ColorCorrection {
                        gamma: 0.2,
                        contrast: 0.2,
                        brightness: 0.05,
                        saturation: 0.5,
                        hue_shift: 30.0,
                        opacity: 0.9,
                    },
                }];
            } else if it.id == green {
                it.video_filters = vec![Filter {
                    enabled: true,
                    filter: VideoFilter::ChromaKey {
                        key_rgb: [0, 255, 0],
                        similarity: 400,
                        smoothness: 80,
                        spill: 100,
                    },
                }];
            }
        }
        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        let mut cache = HashMap::new();
        sync_sources(
            &mut cache,
            &c,
            &env,
            &shown_items(&c, 0, None, None, &[]),
            IDLE_GRACE,
        );
        for it in c.scenes[0].items.clone() {
            for _ in 0..100 {
                if item_frame(&mut cache, &it).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let a = compose_nested(&c.scenes[0], Some(&c), &mut cache, &mut gpu, 0, None).0;
        let b = compose_nested(&c.scenes[0], Some(&c), &mut cache, &mut cpu, 0, None).0;
        let worst = a
            .data
            .iter()
            .zip(b.data.iter())
            .map(|(x, y)| (*x as i32 - *y as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 4, "GPU and CPU filtered scenes differ by {worst}");
    }

    #[test]
    fn a_clone_shares_its_originals_picture_and_keeps_it_running() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let orig = c.add_item_to(
            0,
            "cam",
            SourceConfig::TestPattern {
                width: 64,
                height: 36,
            },
        );
        let copy = c.add_item_to(1, "cam (clone)", SourceConfig::Clone { source: orig });
        let again = c.add_item_to(1, "clone of clone", SourceConfig::Clone { source: copy });
        let me = c.add_item_to(1, "self", SourceConfig::Clone { source: 0 });
        c.scenes[1]
            .items
            .iter_mut()
            .find(|i| i.id == me)
            .unwrap()
            .source = SourceConfig::Clone { source: me };

        // Only scene B is on screen, yet the original (in A) must run.
        let on_screen = shown_items(&c, 1, None, None, &[]);
        assert!(on_screen.contains(&orig));

        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &on_screen, IDLE_GRACE);
        assert!(cache[&orig].source.is_some());
        assert!(cache[&copy].source.is_none(), "a clone never captures");

        let item = |id: u64| {
            c.scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == id)
                .unwrap()
                .clone()
        };
        let mut frame = None;
        for _ in 0..100 {
            frame = item_frame(&mut cache, &item(copy));
            if frame.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let f = frame.expect("the clone shows the original's frame");
        assert_eq!((f.width, f.height), (64, 36));
        assert!(
            item_frame(&mut cache, &item(again)).is_none(),
            "a clone of a clone shows nothing"
        );
        assert!(
            item_frame(&mut cache, &item(me)).is_none(),
            "a self-clone shows nothing"
        );
    }

    /// Slow sources start on a helper thread: the render thread's pass returns at once and a later
    /// pass picks up the result (here an error), and a start abandoned by a settings change is ignored.
    #[test]
    fn slow_sources_start_off_the_render_thread() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(
            0,
            "pic",
            SourceConfig::Image {
                path: "/no/such/picture.png".into(),
            },
        );
        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        let mut cache = HashMap::new();
        let shown = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &shown, IDLE_GRACE);
        assert!(cache[&id].starting.is_some(), "started on a helper thread");
        assert!(
            cache[&id].error.is_none(),
            "no result yet on the render thread"
        );
        let mut done = false;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            sync_sources(&mut cache, &c, &env, &shown, IDLE_GRACE);
            if cache[&id].error.is_some() {
                done = true;
                break;
            }
        }
        assert!(done, "the start's result arrives on a later pass");
        assert!(cache[&id].starting.is_none() && cache[&id].source.is_none());

        // New settings while a start runs: that start is dropped and the new one goes ahead at once.
        let mut c2 = c.clone();
        cache.get_mut(&id).unwrap().last_attempt = Instant::now() - Duration::from_secs(60);
        sync_sources(&mut cache, &c2, &env, &shown, IDLE_GRACE);
        assert!(cache[&id].starting.is_some());
        c2.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = SourceConfig::Image {
            path: "/another/missing.png".into(),
        };
        sync_sources(&mut cache, &c2, &env, &shown, IDLE_GRACE);
        let p = cache[&id]
            .starting
            .as_ref()
            .expect("restarted with the new settings");
        assert!(
            matches!(&p.config, SourceConfig::Image { path } if path.to_string_lossy().contains("another"))
        );
    }

    #[test]
    fn unseen_sources_neither_start_nor_survive_the_grace_period() {
        let (c, [shown, hidden, ..]) = collection();
        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        let mut cache = HashMap::new();
        let on_screen = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &on_screen, IDLE_GRACE);
        assert!(cache[&shown].source.is_some(), "a shown source starts");
        assert!(cache[&hidden].source.is_none(), "a hidden one doesn't");

        // Showing it starts it; hiding it again keeps it through the grace
        // period, then stops it.
        let all: HashSet<u64> = cache.keys().copied().collect();
        sync_sources(&mut cache, &c, &env, &all, IDLE_GRACE);
        assert!(cache[&hidden].source.is_some());
        sync_sources(&mut cache, &c, &env, &on_screen, IDLE_GRACE);
        assert!(
            cache[&hidden].source.is_some(),
            "kept during the grace period"
        );
        cache.get_mut(&hidden).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        sync_sources(&mut cache, &c, &env, &on_screen, IDLE_GRACE);
        assert!(
            cache[&hidden].source.is_none(),
            "stopped once idle for long enough"
        );

        // "Keep running" exempts an item.
        let mut c = c;
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == hidden)
            .unwrap()
            .keep_running = true;
        cache.get_mut(&hidden).unwrap().last_attempt = Instant::now() - Duration::from_secs(60); // past the retry throttle
        sync_sources(&mut cache, &c, &env, &on_screen, IDLE_GRACE);
        assert!(cache[&hidden].source.is_some());
    }
}

#[cfg(test)]
mod preview_and_vertical_tests {
    use super::*;

    fn config(max_fps: u32) -> PreviewConfig {
        PreviewConfig {
            max_fps,
            ..PreviewConfig::default()
        }
    }

    /// Each NV12 consumer gets its own geometry: sizes are distinct keys, the JFIF flag is part of
    /// the key, odd sizes round like the GPU, and Links ask for what they can take (JPEG at the
    /// receiver's geometry, Hardware at the canvas) and otherwise keep their own BGRA conversion.
    #[test]
    fn nv12_geometries_are_distinct_per_size_and_jfif() {
        let canvas = (2560, 1440);
        assert!(distinct_nv12([]).is_empty(), "nothing wants NV12");
        let same = distinct_nv12([Nv12Request::video((1920, 1080)); 2]);
        assert_eq!(
            same,
            vec![Nv12Request::video((1920, 1080))],
            "two 1080p outputs share one geometry"
        );
        let two = distinct_nv12([
            Nv12Request::video((1920, 1080)),
            Nv12Request::video((1280, 720)),
        ]);
        assert_eq!(
            two,
            vec![
                Nv12Request::video((1920, 1080)),
                Nv12Request::video((1280, 720))
            ],
            "1080p and 720p are each their own conversion"
        );
        // The same size in JPEG's YCbCr is a second geometry: the bytes differ.
        assert_eq!(
            distinct_nv12([
                Nv12Request::video(canvas),
                Nv12Request::jfif(canvas),
                Nv12Request::video(canvas),
            ]),
            vec![Nv12Request::video(canvas), Nv12Request::jfif(canvas)]
        );
        // 4:2:0 rounds down like `convert_nv12_for`.
        assert_eq!(Nv12Request::video((321, 181)).size, (320, 180));
        assert_eq!(Nv12Request::video((0, 0)).size, (2, 2));

        let hw = ferrous_core::LinkOutputSettings {
            codec: ferrous_core::LinkCodec::Hardware {
                encoder: "h264_nvenc".into(),
                bitrate_kbps: 6000,
                preset: 5,
            },
            ..Default::default()
        };
        assert_eq!(
            program_link_nv12(&hw, false, canvas),
            Some(Nv12Request::video(canvas)),
            "a canvas Hardware Link takes the GPU's video NV12"
        );
        assert_eq!(
            program_link_nv12(&hw, true, canvas),
            None,
            "an externally fed Hardware Link needs no picture from the canvas"
        );
        let scaled = ferrous_core::LinkOutputSettings {
            width: 1280,
            height: 720,
            ..hw
        };
        assert_eq!(
            program_link_nv12(&scaled, false, canvas),
            None,
            "a scaled Link converts from BGRA itself"
        );
        let jpeg = ferrous_core::LinkOutputSettings::default();
        assert_eq!(
            program_link_nv12(&jpeg, false, canvas),
            Some(Nv12Request::jfif(canvas)),
            "a 4:2:0 JPEG Link takes the GPU's JFIF YCbCr"
        );
        let jpeg_scaled = ferrous_core::LinkOutputSettings {
            width: 1281,
            height: 721,
            ..Default::default()
        };
        assert_eq!(
            program_link_nv12(&jpeg_scaled, false, canvas),
            Some(Nv12Request::jfif((1280, 720))),
            "a JPEG Link asks for its receiver's geometry, even-rounded, not the canvas"
        );
        let full = ferrous_core::LinkOutputSettings {
            codec: ferrous_core::LinkCodec::Jpeg {
                quality: 92,
                full_chroma: true,
            },
            ..Default::default()
        };
        assert_eq!(
            program_link_nv12(&full, false, canvas),
            None,
            "full chroma needs its own conversion"
        );
    }

    /// The vertical canvas composes on a due preview (its cap honoured) or when an output/transition
    /// needs it; a preview the UI doesn't show doesn't keep it composing.
    #[test]
    fn the_vertical_canvas_composes_only_when_it_is_used() {
        let mut p = config(30);
        assert!(!preview_is_due(&p, 1, 60), "capped: odd frame is off");
        assert!(preview_is_due(&p, 2, 60), "capped: due on the even frame");
        assert!(!vertical_needed(false, &p, false, false));
        assert!(
            vertical_needed(true, &p, false, false),
            "a due vertical preview is enough"
        );
        assert!(vertical_preview_due(true, &p));
        p.vertical = false;
        assert!(!vertical_preview_due(true, &p));
        assert!(
            !vertical_needed(true, &p, false, false),
            "hidden vertical preview composes nothing"
        );
        assert!(
            vertical_needed(false, &p, true, false),
            "an output needs it"
        );
        assert!(
            vertical_needed(false, &p, false, true),
            "a transition needs it"
        );
        p.vertical = true;
        assert!(vertical_needed(true, &p, false, false));
        assert_eq!(preview_divisor(0, 60), 1, "uncapped: every frame");
    }

    /// Preview composition is gated on the cap, on which canvas the UI shows, and (with pipelining)
    /// on the frame before a due one; the studio canvas only composes when its preview is due.
    #[test]
    fn previews_are_gated_on_being_due_and_shown() {
        assert!(!canvas_preview_soon(false, false, true, true));
        assert!(canvas_preview_soon(true, false, false, true));
        assert!(
            canvas_preview_soon(false, true, true, true),
            "pipelined: the frame before a due one draws with the preview"
        );
        assert!(
            !canvas_preview_soon(false, true, false, true),
            "synchronous read-back needs no look-ahead"
        );
        assert!(
            !canvas_preview_soon(true, true, true, false),
            "a hidden preview draws none"
        );
        let mut off = config(30);
        off.enabled = false;
        assert!(!preview_is_due(&off, 2, 60), "no preview at all");
        assert!(preview_is_due(&config(0), 7, 60), "uncapped: every frame");

        assert!(!studio_preview_on(None, true), "studio mode is off");
        assert!(
            !studio_preview_on(Some(2), false),
            "no studio preview on an off frame (the program keeps pipelining)"
        );
        assert!(studio_preview_on(Some(2), true));
    }
}

#[cfg(test)]
mod link_encoder_tests {
    use super::*;

    /// An enabled Hardware Link with nobody watching must not create its in-process encoder; the
    /// first receiver asks for it once, and further clients don't ask again.
    #[test]
    fn a_hardware_link_creates_its_encoder_only_for_its_first_client() {
        assert!(
            !link_gpu_encoder_due(false, LinkGpuState::Waiting),
            "an idle Link holds no NVENC session"
        );
        assert!(
            link_gpu_encoder_due(true, LinkGpuState::Waiting),
            "the first client asks for it"
        );
        assert!(
            !link_gpu_encoder_due(true, LinkGpuState::Starting),
            "one request at a time"
        );
        assert!(
            !link_gpu_encoder_due(true, LinkGpuState::Attached),
            "an attached encoder isn't asked for again"
        );
        assert!(
            !link_gpu_encoder_due(true, LinkGpuState::Ffmpeg),
            "the FFmpeg path has no in-process encoder"
        );
    }

    /// Only a watched Link is pushed, and only once its interval has elapsed (with the 2 ms slack
    /// that keeps a 60 Hz Link at its own rate on a slightly fast frame clock).
    #[test]
    fn a_link_is_pushed_only_when_watched_and_due() {
        let now = Instant::now();
        let interval = Duration::from_millis(100);
        assert!(link_push_due(true, now - interval, interval, now));
        assert!(
            link_push_due(
                true,
                now - interval + Duration::from_millis(2),
                interval,
                now
            ),
            "2 ms early still counts as due"
        );
        assert!(!link_push_due(
            true,
            now - interval + Duration::from_millis(3),
            interval,
            now
        ));
        assert!(
            !link_push_due(false, now - interval, interval, now),
            "nobody is connected"
        );
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn timings_run_for_the_docks_or_when_the_environment_asked() {
        assert!(
            !timings_wanted(false, false),
            "a running app with no dock must not collect timings"
        );
        assert!(
            timings_wanted(true, false),
            "the Stats/Performance docks read gpu_ms"
        );
        assert!(
            timings_wanted(false, true),
            "FERROUS_GPU_STATS/FERROUS_PERF_LOG force them on"
        );
        assert!(timings_wanted(true, true));
    }
}

#[cfg(test)]
mod perf_log_tests {
    use super::*;

    #[test]
    fn perf_log_summarises_without_panicking() {
        let mut p = PerfLog::new();
        p.since = Instant::now() - Duration::from_secs(6);
        p.gpu_passes([Some(1.5), None, Some(0.25), None]);
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert!(
            p.work.is_empty(),
            "a summary was written and the window reset"
        );
        assert_eq!(p.gpu[0].1, 0, "the window reset, timings included");
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert_eq!(p.work.len(), 1);
    }
}

#[cfg(test)]
mod scene_swap_tests {
    use super::*;

    fn slot(c: SceneCollection) -> Mutex<Arc<SceneCollection>> {
        Mutex::new(Arc::new(c))
    }

    fn named(name: &str) -> SceneCollection {
        let mut c = SceneCollection::default();
        c.scenes[0].name = name.into();
        c
    }

    #[test]
    fn unchanged_scenes_keep_the_arc_the_render_loop_holds() {
        let c = named("A");
        let slot = slot(c.clone());
        let before = slot.lock().clone();
        replace_scenes(&slot, &c);
        assert!(
            Arc::ptr_eq(&slot.lock(), &before),
            "an equal collection is not replaced"
        );
    }

    #[test]
    fn changed_scenes_are_installed_and_a_newer_update_wins() {
        let a = named("A");
        let slot = slot(a);
        // The snapshot a caller compared against before it was descheduled.
        let seen = slot.lock().clone();

        replace_scenes(&slot, &named("B"));
        assert_eq!(slot.lock().scenes[0].name, "B");

        // Installing a collection compared against the now-stale A must not undo B.
        assert!(!install_scenes(&slot, &seen, Arc::new(named("C"))));
        assert_eq!(slot.lock().scenes[0].name, "B");
    }
}

#[cfg(test)]
mod replay_sweep_tests {
    use super::*;

    #[test]
    fn replay_folder_names_yield_their_pid() {
        assert_eq!(replay_dir_pid("replay-1234"), Some(1234));
        assert_eq!(replay_dir_pid("replay-1234.vertical"), Some(1234));
        assert_eq!(replay_dir_pid("replay-"), None);
        assert_eq!(replay_dir_pid("replay-abc"), None);
        assert_eq!(replay_dir_pid("profiles"), None);
    }

    #[test]
    fn only_replay_folders_of_dead_processes_are_removed() {
        let dir = std::env::temp_dir().join(format!("ferrous-replay-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for n in [
            "replay-11",
            "replay-12",
            "replay-12.vertical",
            "replay-13",
            "profiles",
        ] {
            std::fs::create_dir_all(dir.join(n)).unwrap();
        }
        // 11 is gone; 12 is still running; 13 is this test process.
        remove_stale_replay_dirs(&dir, 13, |pid| pid == 12);
        assert!(!dir.join("replay-11").exists(), "dead PID's folder removed");
        assert!(dir.join("replay-12").is_dir(), "a running PID is kept");
        assert!(dir.join("replay-12.vertical").is_dir());
        assert!(dir.join("replay-13").is_dir(), "our own PID is kept");
        assert!(dir.join("profiles").is_dir(), "unrelated folders are kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod zero_copy_tests {
    use super::*;

    fn tiktok(w: u32, h: u32) -> OutputConfig {
        OutputConfig {
            ffmpeg: PathBuf::from("ffmpeg"),
            target: Target::Stream {
                url: "rtmp://example.invalid/live/key".into(),
            },
            video: ferrous_core::VideoSettings {
                base_width: w,
                base_height: h,
                output_width: w,
                output_height: h,
                fps: 60,
                zero_copy_encoding: true,
                ..Default::default()
            },
            encoder: ferrous_core::EncoderSettings {
                encoder: "hevc_nvenc".into(),
                rate_control: ferrous_core::RateControl::Cbr,
                bitrate_kbps: 10000,
                quality: 23,
                preset: "p7".into(),
                keyframe_interval_secs: 2,
                b_frames: 3,
                custom_args: String::new(),
            },
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: 128,
            audio_tracks: vec![0],
        }
    }

    /// A vertical destination (TikTok) takes the in-process encoder at the vertical canvas's size, with the
    /// preset, bitrate and B-frames it was given.
    #[test]
    fn a_vertical_stream_gets_a_gpu_encoder_at_the_vertical_size() {
        let (config, format) = zero_copy_config(&tiktok(1080, 1920)).expect("zero copy applies");
        assert_eq!(format, "hevc");
        assert_eq!(config.input, (1080, 1920));
        assert_eq!(
            (
                config.fps,
                config.preset,
                config.bframes,
                config.keyframe_interval_frames
            ),
            (60, 7, 3, 120)
        );
        assert!(matches!(
            config.rate,
            ferrous_render::ferrous_nvenc::Rate::Cbr(10000)
        ));
        assert_eq!(
            config.lookahead_depth, 0,
            "a live stream doesn't look ahead"
        );
    }

    #[test]
    fn the_replay_buffer_is_encoded_without_lookahead() {
        let mut cfg = tiktok(1080, 1920);
        cfg.target = Target::Replay {
            dir: PathBuf::from("replay"),
            segment_secs: 2,
            count: 3,
        };
        // Quality would otherwise turn look-ahead on.
        cfg.encoder.rate_control = ferrous_core::RateControl::Quality;
        let (config, _) = zero_copy_config(&cfg).expect("zero copy applies");
        assert_eq!(
            config.lookahead_depth, 0,
            "the replay buffer must not wait for future frames"
        );
        assert_eq!(
            config.multipass,
            ferrous_render::ferrous_nvenc::Multipass::Off
        );
        assert_eq!(
            config.keyframe_interval_frames, 120,
            "a keyframe at every segment boundary"
        );
    }

    #[test]
    fn custom_ffmpeg_options_keep_an_output_on_ffmpeg() {
        let mut cfg = tiktok(1080, 1920);
        cfg.encoder.custom_args = "-x 1".into();
        assert!(zero_copy_config(&cfg).is_none());
        cfg.encoder.custom_args.clear();
        cfg.video.zero_copy_encoding = false;
        assert!(zero_copy_config(&cfg).is_none());
    }

    // ---- shared encoder keys -------------------------------------------------------------

    fn base_config() -> ferrous_render::ferrous_nvenc::Config {
        use ferrous_render::ferrous_nvenc::{Codec, Config, Multipass, Rate, Tuning};
        Config {
            codec: Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Cbr(6000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead_depth: 0,
            aq: true,
            aq_strength: 8,
            multipass: Multipass::Off,
            bframes: 2,
            b_ref: false,
            tuning: Tuning::Hq,
        }
    }

    #[test]
    fn encoder_key_ignores_values_the_encoder_clamps_away() {
        use ferrous_render::ferrous_nvenc::{Codec, Rate};
        let base = base_config();
        let key = EncoderKey::new(&base);

        // fps is `max(1)`.
        let (mut a, mut b) = (base.clone(), base.clone());
        a.fps = 0;
        b.fps = 1;
        assert_eq!(EncoderKey::new(&a), EncoderKey::new(&b));
        // Keyframe interval is `max(1)`.
        a.keyframe_interval_frames = 0;
        b.keyframe_interval_frames = 1;
        assert_eq!(EncoderKey::new(&a), EncoderKey::new(&b));
        // Preset is clamped to 1–7.
        a.preset = 99;
        b.preset = 7;
        assert_eq!(EncoderKey::new(&a), EncoderKey::new(&b));
        // Output is even (the video processor requires it).
        a.output = (1921, 1079);
        b.output = (1920, 1078);
        assert_eq!(EncoderKey::new(&a), EncoderKey::new(&b));
        // H.264/HEVC cap at four B-frames.
        a.bframes = 9;
        b.bframes = 4;
        assert_eq!(EncoderKey::new(&a), EncoderKey::new(&b));
        assert_ne!(EncoderKey::new(&a), key, "four B-frames is not two");

        // Quality clamps to 1–51 and CQP to 51, exactly like `apply_rate_control`.
        let mut q = base.clone();
        q.rate = Rate::Quality(0);
        let mut q2 = base.clone();
        q2.rate = Rate::Quality(1);
        assert_eq!(EncoderKey::new(&q), EncoderKey::new(&q2));
        let mut cqp = base.clone();
        cqp.rate = Rate::Cqp(80);
        let mut cqp2 = base.clone();
        cqp2.rate = Rate::Cqp(51);
        assert_eq!(EncoderKey::new(&cqp), EncoderKey::new(&cqp2));
        assert_ne!(EncoderKey::new(&q), EncoderKey::new(&cqp));

        // AV1 has no B-frames, so a requested depth does not make a distinct recipe.
        let mut av1 = base.clone();
        av1.codec = Codec::Av1;
        av1.bframes = 3;
        let mut av1b = av1.clone();
        av1b.bframes = 0;
        assert_eq!(EncoderKey::new(&av1), EncoderKey::new(&av1b));

        // AQ strength only matters while AQ is on.
        let mut off1 = base.clone();
        off1.aq = false;
        off1.aq_strength = 1;
        let mut off2 = base.clone();
        off2.aq = false;
        off2.aq_strength = 15;
        assert_eq!(EncoderKey::new(&off1), EncoderKey::new(&off2));
        // Look-ahead is capped to 31 - B-frames, exactly like `effective_lookahead_depth`.
        let mut deep = base.clone();
        deep.bframes = 4;
        deep.lookahead_depth = 31;
        let mut capped = base.clone();
        capped.bframes = 4;
        capped.lookahead_depth = 27;
        assert_eq!(EncoderKey::new(&deep), EncoderKey::new(&capped));
        assert_ne!(EncoderKey::new(&deep), EncoderKey::new(&base));
    }

    /// A live rate-control change reconfigures the running NVENC session; a structural one must
    /// start a new encoder instead. The same decision the engine makes from `apply_settings`.
    #[test]
    fn a_live_rate_control_change_is_in_place_but_a_preset_change_is_structural() {
        use ferrous_render::ferrous_nvenc::{Rate, ReconfigurePlan};
        let mut old = Settings::default();
        old.video.zero_copy_encoding = true;
        old.video.renderer = ferrous_core::RendererMode::Auto;
        old.stream.encoder.encoder = "h264_nvenc".into();
        old.stream.encoder.preset = "p5".into();

        let mut bitrate = old.clone();
        bitrate.stream.encoder.bitrate_kbps += 2000;
        let (before, after) =
            live_encoder_plan(&old, &bitrate, LiveTarget::Stream).expect("an in-place change");
        assert_eq!(before.rate, Rate::Cbr(6000));
        assert_eq!(after.rate, Rate::Cbr(8000));

        let mut preset = old.clone();
        preset.stream.encoder.preset = "p6".into();
        assert!(
            live_encoder_plan(&old, &preset, LiveTarget::Stream).is_none(),
            "a preset change was accepted as a live reconfigure"
        );
        assert_eq!(
            settings_encoder_config(&old, LiveTarget::Stream)
                .unwrap()
                .reconfigure_plan(&settings_encoder_config(&preset, LiveTarget::Stream).unwrap()),
            ReconfigurePlan::NeedsReinit
        );

        // No change at all, or a CPU/FFmpeg output, is not a reconfigure either.
        assert!(live_encoder_plan(&old, &old, LiveTarget::Stream).is_none());
        let mut cpu = old.clone();
        cpu.video.renderer = ferrous_core::RendererMode::Cpu;
        assert!(live_encoder_plan(&old, &cpu, LiveTarget::Stream).is_none());

        // A recording resolution change is structural even though only rate control differs.
        let mut rec = old.clone();
        rec.record.encoder.encoder = "h264_nvenc".into();
        rec.record.encoder.preset = "p5".into();
        rec.record.output_size = None;
        let mut smaller = rec.clone();
        smaller.record.output_size = Some((1280, 720));
        assert!(live_encoder_plan(&rec, &smaller, LiveTarget::Record).is_none());
    }

    #[test]
    fn encoder_key_separates_every_effective_difference() {
        use ferrous_render::ferrous_nvenc::{Codec, Rate};
        let base = base_config();
        let key = EncoderKey::new(&base);
        #[allow(clippy::type_complexity)] // a literal table of config edits
        let changes: Vec<(
            &str,
            Box<dyn Fn(&mut ferrous_render::ferrous_nvenc::Config)>,
        )> = vec![
            ("codec", Box::new(|c| c.codec = Codec::Hevc)),
            ("canvas", Box::new(|c| c.input = (1280, 720))),
            ("encoded size", Box::new(|c| c.output = (1280, 720))),
            ("fps", Box::new(|c| c.fps = 30)),
            ("rate mode", Box::new(|c| c.rate = Rate::Vbr(6000))),
            ("bitrate", Box::new(|c| c.rate = Rate::Cbr(8000))),
            ("quality", Box::new(|c| c.rate = Rate::Quality(20))),
            ("preset", Box::new(|c| c.preset = 6)),
            ("gop", Box::new(|c| c.keyframe_interval_frames = 240)),
            ("look-ahead", Box::new(|c| c.lookahead_depth = 20)),
            ("look-ahead depth", Box::new(|c| c.lookahead_depth = 8)),
            (
                "multipass",
                Box::new(|c| c.multipass = ferrous_render::ferrous_nvenc::Multipass::Qres),
            ),
            (
                "multipass resolution",
                Box::new(|c| c.multipass = ferrous_render::ferrous_nvenc::Multipass::Full),
            ),
            ("AQ off", Box::new(|c| c.aq = false)),
            ("AQ strength", Box::new(|c| c.aq_strength = 12)),
            (
                "tuning",
                Box::new(|c| c.tuning = ferrous_render::ferrous_nvenc::Tuning::Ll),
            ),
            ("b-frames", Box::new(|c| c.bframes = 3)),
        ];
        for (what, change) in changes {
            let mut c = base.clone();
            change(&mut c);
            assert_ne!(EncoderKey::new(&c), key, "{what} must not share");
        }
    }

    #[test]
    fn b_frame_references_only_count_for_hevc_with_two_b_frames() {
        use ferrous_render::ferrous_nvenc::Codec;
        let mut base = base_config();
        base.b_ref = true;
        let h264 = EncoderKey::new(&base);
        base.codec = Codec::Hevc;
        let hevc = EncoderKey::new(&base);
        assert!(!h264.b_ref, "H.264 never uses B-frame references");
        assert!(hevc.b_ref);
        base.bframes = 1;
        assert!(!EncoderKey::new(&base).b_ref, "needs two B-frames");
    }

    #[test]
    fn a_cbr_stream_and_replay_share_while_the_recording_stays_separate() {
        let stream = tiktok(1080, 1920);
        let mut replay = stream.clone();
        replay.target = Target::Replay {
            dir: PathBuf::from("replay"),
            segment_secs: 2,
            count: 3,
        };
        let mut record = stream.clone();
        record.target = Target::File {
            path: PathBuf::from("out.mkv"),
            format: ferrous_core::RecordingFormat::Mkv,
        };
        let (stream, _) = zero_copy_config(&stream).expect("zero copy applies");
        let (replay, _) = zero_copy_config(&replay).expect("zero copy applies");
        let (record, _) = zero_copy_config(&record).expect("zero copy applies");
        let keys = [
            EncoderKey::new(&stream),
            EncoderKey::new(&replay),
            EncoderKey::new(&record),
        ];
        // With CBR, 2 s GOP, no look-ahead and the same B-frames, the replay buffer's recipe is
        // exactly the stream's, so it attaches instead of opening a third session.
        assert_eq!(keys[0], keys[1], "replay shares the stream's exact recipe");
        // A recording uses B-frame references and multipass, so it keeps its own encoder.
        assert_ne!(keys[0], keys[2]);
        let mut unique: Vec<&EncoderKey> = Vec::new();
        for k in &keys {
            if !unique.contains(&k) {
                unique.push(k);
            }
        }
        assert_eq!(unique.len(), 2, "three consumers, two encoder sessions");

        // Two identical extra destinations share one encoder as well.
        let extra = tiktok(1080, 1920);
        let (extra_a, _) = zero_copy_config(&extra).expect("zero copy applies");
        let (extra_b, _) = zero_copy_config(&extra).expect("zero copy applies");
        assert_eq!(EncoderKey::new(&extra_a), EncoderKey::new(&extra_b));
    }

    #[test]
    fn shared_hub_matches_only_the_same_canvas_and_recipe() {
        use ferrous_render::ferrous_nvenc::{Codec, Rate};
        let base = base_config();
        let key = EncoderKey::new(&base);
        let hub = ferrous_output::PacketHub::new();
        let lease = hub.subscribe(4, |_| true);
        let mut entries = vec![EncoderHubEntry {
            vertical: false,
            key: key.clone(),
            hub: hub.clone(),
        }];

        let found = shared_hub(&mut entries, false, &key).expect("same recipe shares");
        assert!(Arc::ptr_eq(&found, &hub));

        // A different bitrate is a different encoder (a Link must never downgrade to share).
        let mut faster = base.clone();
        faster.rate = Rate::Vbr(40000);
        assert!(shared_hub(&mut entries, false, &EncoderKey::new(&faster)).is_none());
        // Program and vertical are different pictures even at the same size.
        assert!(shared_hub(&mut entries, true, &key).is_none());
        // A Link's low-latency config at the same bitrate is still distinct (no B-frames here).
        let mut link = base.clone();
        link.codec = Codec::H264;
        link.rate = Rate::Vbr(6000);
        link.preset = 6;
        link.keyframe_interval_frames = 120;
        link.bframes = 0;
        assert!(shared_hub(&mut entries, false, &EncoderKey::new(&link)).is_none());

        // A Link whose config is exactly a running output's does share it (Program only).
        let link_hub = ferrous_output::PacketHub::new();
        let link_lease = link_hub.subscribe(4, |_| true);
        let link_key = EncoderKey::new(&link);
        entries.push(EncoderHubEntry {
            vertical: false,
            key: link_key.clone(),
            hub: link_hub.clone(),
        });
        let found = shared_hub(&mut entries, false, &link_key).expect("an exact match shares");
        assert!(Arc::ptr_eq(&found, &link_hub));
        drop(link_lease);

        // Once the last subscriber leaves, the dead hubs are pruned and never joined.
        drop(lease);
        assert!(shared_hub(&mut entries, false, &key).is_none());
        assert!(entries.is_empty(), "dead hubs are pruned");
    }
}

#[cfg(test)]
mod vcam_tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn bgra_only_around_the_camera_deadline() {
        let interval = ms(31); // 1000 / 30 - 2
        let period = ms(16); // a 60 fps canvas
                             // Right after a send: nothing due, nothing requested.
        assert!(!vcam_wants_bgra(ms(0), interval, period, true, true));
        // The frame before the deadline asks for the picture the send will use (pipelined
        // read-back returns the picture drawn a frame ago).
        assert!(vcam_wants_bgra(ms(16), interval, period, true, true));
        // The due frame already has that picture on its way, so it doesn't ask again...
        assert!(!vcam_wants_bgra(ms(33), interval, period, true, true));
        // ...unless the previous frame asked for nothing, in which case it must recover one.
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
        // A late frame is due; it keeps the camera fed even between requests.
        assert!(vcam_wants_bgra(ms(500), interval, period, true, false));
        // Without pipelining the read-back is this frame's picture, so only a due frame asks.
        assert!(!vcam_wants_bgra(ms(16), interval, period, false, true));
        assert!(!vcam_wants_bgra(ms(0), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
    }

    #[test]
    fn a_30_fps_canvas_reads_back_every_frame() {
        // At 30 fps every frame is due, so each one requests the picture for the next: the
        // camera's rate and the canvas rate are the same, and no frame may be skipped.
        let interval = ms(31);
        let period = ms(33);
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
    }

    #[test]
    fn every_request_is_followed_by_a_feed_frame() {
        // Simulates the 60 fps loop: each request supplies the picture for the due send one frame
        // later, and no two frames in a row go without a request (which could starve the camera).
        let interval = ms(31);
        let period = ms(16);
        let mut since = interval;
        let mut requested_last = false;
        let mut requests = 0;
        let mut sends = 0;
        for _ in 0..40 {
            let ask = vcam_wants_bgra(since, interval, period, true, requested_last);
            // This frame's picture was requested on the previous one.
            let has_data = requested_last;
            if has_data && since >= interval {
                sends += 1;
                since = ms(0);
            }
            since += period;
            if ask {
                requests += 1;
            }
            requested_last = ask;
        }
        assert!(requests >= 15, "asked {requests} times for 40 frames");
        assert!(sends >= 15, "fed the camera {sends} times for 40 frames");
    }
}

#[cfg(test)]
mod auxiliary_preview_tests {
    use super::*;

    /// Multiview thumbnails keep the exact size `preview_rgba(canvas, 360)` made: 360x203 on a
    /// 1440p canvas (1440 * 360/2560 = 202.5, rounded up), never 360x202.
    #[test]
    fn multiview_thumbs_keep_preview_rgba_s_size() {
        assert_eq!(multiview_size((2560, 1440), 360), (360, 203));
        assert_eq!(multiview_size((1920, 1080), 360), (360, 203));
        assert_eq!(multiview_size((854, 480), 360), (360, 202));
        // A canvas narrower than the thumbnail width is not upscaled.
        assert_eq!(multiview_size((320, 180), 360), (320, 180));
        // Low mode's narrower thumbnails.
        assert_eq!(multiview_size((2560, 1440), 240), (240, 135));
    }

    /// A browser item's auto capture is the largest of its program/vertical placements, never
    /// bigger than the page itself, and only when the source opts in.
    #[test]
    fn auto_browser_capture_follows_the_shown_size_without_upscaling() {
        let mut c = SceneCollection::default();
        let id = c.add_item(
            "page",
            SourceConfig::Browser {
                url: "https://example.com".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                css: String::new(),
                auto_size: true,
            },
        );
        let set_scale = |c: &mut SceneCollection, sx: f32, sy: f32| {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.transform.scale_x = sx;
            item.transform.scale_y = sy;
        };
        let env = |vertical_canvas| SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas,
        };
        let off = env(None);
        let capture =
            |c: &SceneCollection, env: &SourceEnv| auto_capture_sizes(c, env).get(&id).copied();

        // A third of its size on the canvas: two samples per shown pixel.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        assert_eq!(capture(&c, &off), Some((1280, 720)));

        // Larger than the page: no upscale.
        set_scale(&mut c, 2.0, 2.0);
        assert_eq!(capture(&c, &off), Some((1920, 1080)));

        // A big vertical placement wins, so one capture serves both canvases.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        c.scenes[0]
            .vertical
            .push(ferrous_core::scene::VerticalPlacement {
                item_id: id,
                visible: true,
                transform: ferrous_core::Transform {
                    scale_x: 0.5,
                    scale_y: 0.5,
                    ..Default::default()
                },
            });
        let vertical = env(Some((720, 1280)));
        assert_eq!(capture(&c, &vertical), Some((1920, 1080)));

        // Opting out keeps the old full-size capture.
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = SourceConfig::Browser {
            url: "https://example.com".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            css: String::new(),
            auto_size: false,
        };
        assert_eq!(capture(&c, &vertical), None);
    }

    /// A Source Clone shares its original's capture: a big clone must size the capture, or it
    /// would upscale a picture sized for a small original.
    #[test]
    fn a_clone_sizes_the_shared_browser_capture() {
        let mut c = SceneCollection::default();
        let page = c.add_item(
            "page",
            SourceConfig::Browser {
                url: "https://example.com".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                css: String::new(),
                auto_size: true,
            },
        );
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == page)
            .unwrap()
            .transform
            .scale_x = 0.25;
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == page)
            .unwrap()
            .transform
            .scale_y = 0.25;
        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        // Only the small original: a capture for it.
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page), Some(&(960, 540)));

        // A clone shown at full size needs a full-size capture.
        let clone = c.add_item("clone", SourceConfig::Clone { source: page });
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == clone)
            .unwrap()
            .transform
            .scale_x = 1.0;
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == clone)
            .unwrap()
            .transform
            .scale_y = 1.0;
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page), Some(&(1920, 1080)));
    }

    /// A smaller auto-sized frame is mapped back to the page's own pixels, so it lands where the
    /// full-size capture did (scale and crop included).
    #[test]
    fn auto_browser_frames_map_back_to_the_page_size() {
        let mut c = SceneCollection::default();
        let id = c.add_item(
            "page",
            SourceConfig::Browser {
                url: "https://example.com".into(),
                width: 1920,
                height: 1080,
                fps: 30,
                css: String::new(),
                auto_size: true,
            },
        );
        let mut item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .expect("added")
            .clone();
        item.transform.scale_x = 1.0 / 3.0;
        item.transform.scale_y = 1.0 / 3.0;
        item.transform.crop = [30, 0, 0, 0];
        let frame = VideoFrame::new(640, 360, vec![0; 640 * 360 * 4]);
        let t = transform_for_frame(&item, &frame, Some(&c), item.transform);
        let (w, h) = t.output_size(frame.width, frame.height);
        let (want_w, want_h) = item.transform.output_size(1920, 1080);
        assert!((w - want_w).abs() < 1.0, "{w} vs {want_w}");
        assert!((h - want_h).abs() < 1.0, "{h} vs {want_h}");
        assert_eq!(t.crop, [10, 0, 0, 0], "crop moves into capture pixels");

        // A non-auto browser (or a frame already at the page size) is left alone.
        item.source = SourceConfig::Browser {
            url: "https://example.com".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            css: String::new(),
            auto_size: false,
        };
        assert_eq!(
            transform_for_frame(&item, &frame, Some(&c), item.transform),
            item.transform
        );
    }

    /// The projector reads back its item's whole rectangle at the top-left, at the size the old
    /// full-canvas crop used (source size * fit, rounded, clamped to the canvas).
    #[test]
    fn the_projector_rect_is_the_item_s_at_the_top_left() {
        let canvas = (1920, 1080);
        assert_eq!(projector_size((1920, 1080), 1.0, canvas), (1920, 1080));
        assert_eq!(projector_size((3840, 2160), 0.5, canvas), (1920, 1080));
        assert_eq!(projector_size((1000, 1000), 1.0, canvas), (1000, 1000));
        assert_eq!(projector_size((640, 360), 1.0, canvas), (640, 360));
        // 333 * 0.75 = 249.75 -> 250; 177 * 0.75 = 132.75 -> 133 (the old crop's rounding).
        assert_eq!(projector_size((333, 177), 0.75, canvas), (250, 133));
        assert_eq!(projector_size((4000, 3000), 1.0, canvas), (1920, 1080));
    }

    /// P0-3: the engine hands the deferred renderer one key per widget, not one per frame. The same
    /// widget keeps its key on every frame, different widgets never share one (a picture would be
    /// handed across), and the live set never grows past the renderer's own LRU bound.
    #[test]
    fn deferred_preview_keys_are_per_widget_and_bounded() {
        let mut keys = AuxPreviewKeys::new();
        let projector = AuxPreviewId::Projector(7);
        let cam = keys.key(projector.clone());
        // 120 frames of the same projector keep the same key: no per-frame growth.
        for _ in 0..120 {
            assert_eq!(keys.key(projector.clone()), cam);
        }
        let thumb = AuxPreviewId::Multiview("Scene 1".to_owned());
        let first_thumb = keys.key(thumb.clone());
        assert_ne!(first_thumb, cam, "two widgets must not share a key");
        for _ in 0..120 {
            assert_eq!(keys.key(thumb.clone()), first_thumb);
        }
        // A rename is a different widget: it gets a new key, never the old scene's picture.
        let renamed = AuxPreviewId::Multiview("Scene 1 (renamed)".to_owned());
        assert_ne!(keys.key(renamed), first_thumb);
        // Widgets past the renderer's cap do not grow the key set.
        for i in 0..64 {
            keys.key(AuxPreviewId::Multiview(format!("Scene {i}")));
            assert!(
                keys.live.len() <= AUX_PREVIEW_KEYS_MAX,
                "{} live keys",
                keys.live.len()
            );
        }
        assert_eq!(keys.live.len(), AUX_PREVIEW_KEYS_MAX);
    }

    /// P0-3: two consecutive deferred calls for one key return nothing the first time (the widget
    /// keeps the picture it had) and the first picture the second time, at the requested size.
    /// Skipped without a GPU: the CPU path has nothing to pipeline and answers every call.
    #[test]
    fn two_deferred_preview_calls_yield_a_frame_on_the_second() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut compositor, err) = Renderer::new(160, 90, true);
        if err.is_some() || !compositor.is_gpu() {
            eprintln!("no GPU; skipping");
            return;
        }
        let mut scenes = SceneCollection::default();
        scenes.scenes = vec![ferrous_core::Scene::new("A")];
        scenes.add_item_to(
            0,
            "card",
            SourceConfig::Color {
                bgra: [20, 40, 60, 255],
                width: 160,
                height: 90,
            },
        );
        let env = SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            canvas: (1920, 1080),
            vertical_canvas: None,
        };
        let mut cache = HashMap::new();
        let shown = shown_items(&scenes, 0, None, None, &[]);
        sync_sources(&mut cache, &scenes, &env, &shown, IDLE_GRACE);
        for item in scenes.scenes[0].items.clone() {
            for _ in 0..100 {
                if item_frame(&mut cache, &item).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let out = multiview_size(compositor.size(), MULTIVIEW_PREVIEW_WIDTH);
        let frame = |c: &mut HashMap<u64, CachedSource>, r: &mut Renderer| {
            compose_scene_auxiliary_preview_deferred(
                1,
                &scenes.scenes[0],
                Some(&scenes),
                c,
                r,
                out,
                None,
            )
        };
        assert!(
            frame(&mut cache, &mut compositor).is_none(),
            "the first deferred call must not wait for a picture"
        );
        let (rgba, (w, h)) = frame(&mut cache, &mut compositor)
            .expect("the second call returns the first call's picture");
        assert_eq!((w, h), out);
        assert_eq!(rgba.len(), (out.0 * out.1 * 4) as usize);
    }
}

#[cfg(test)]
mod performance_mode_tests {
    use super::*;

    fn capped(mode: PerformanceMode, cfg: PreviewConfig) -> PreviewConfig {
        cfg.capped(PerformanceCaps::for_mode(mode))
    }

    /// Low is the only mode that adds automatic preview/monitor caps. Balanced is today's behaviour,
    /// all the way down to the hidden-source grace and multiview warming.
    #[test]
    fn low_caps_preview_and_monitors_while_balanced_keeps_today() {
        let low = PerformanceCaps::for_mode(PerformanceMode::Low);
        assert_eq!((low.preview_max_fps, low.preview_width), (30, 640));
        assert_eq!(low.vertical_preview_width, 360);
        assert_eq!(low.multiview_ms, 500);
        assert_eq!(low.multiview_width, 240);
        assert_eq!(low.projector_ms, 100);
        assert_eq!(low.idle_grace, Duration::from_secs(3));
        assert!(!low.warm_offscreen_scenes);

        let today = PerformanceCaps::for_mode(PerformanceMode::Balanced);
        assert_eq!(today.preview_max_fps, 0, "no automatic preview cap");
        assert_eq!(today.preview_width, 0);
        assert_eq!(today.multiview_ms, 100);
        assert_eq!(today.multiview_width, MULTIVIEW_PREVIEW_WIDTH);
        assert_eq!(today.projector_ms, 33);
        assert_eq!(today.idle_grace, IDLE_GRACE);
        assert!(today.warm_offscreen_scenes);
        assert_eq!(today, PerformanceCaps::for_mode(PerformanceMode::Off));
        assert_eq!(today, PerformanceCaps::for_mode(PerformanceMode::Quality));
    }

    /// The mode narrows the preview the app asked for, never widens it, and leaves every other
    /// field of `PreviewConfig` (enabled, main, vertical) alone.
    #[test]
    fn the_mode_caps_the_preview_config_without_touching_its_flags() {
        let user = PreviewConfig {
            enabled: true,
            main: true,
            vertical: true,
            max_fps: 0,
            width: 1920,
            vertical_width: 1080,
        };
        let low = capped(PerformanceMode::Low, user);
        assert_eq!((low.max_fps, low.width, low.vertical_width), (30, 640, 360));
        assert!(low.enabled && low.main && low.vertical);

        // A lower user cap still wins, and a small dock is not upscaled.
        let smaller = PreviewConfig {
            max_fps: 15,
            width: 320,
            vertical_width: 180,
            ..user
        };
        let low = capped(PerformanceMode::Low, smaller);
        assert_eq!((low.max_fps, low.width, low.vertical_width), (15, 320, 180));

        // Off, Balanced and Quality hand back exactly what the app asked for.
        for mode in [
            PerformanceMode::Off,
            PerformanceMode::Balanced,
            PerformanceMode::Quality,
        ] {
            assert_eq!(capped(mode, user), user);
        }
    }

    /// The adaptive step only reduces preview/monitor work, and bottoms out at a visible preview.
    #[test]
    fn adaptive_steps_reduce_preview_and_monitors_only() {
        let low = PerformanceCaps::for_mode(PerformanceMode::Low);
        let one = low.reduced(1);
        assert_eq!((one.preview_max_fps, one.preview_width), (15, 480));
        assert_eq!(one.multiview_ms, 1000);
        assert_eq!(one.projector_ms, 200);
        assert_eq!(one.idle_grace, low.idle_grace);
        assert!(!one.warm_offscreen_scenes);

        let two = low.reduced(2);
        assert_eq!((two.preview_max_fps, two.preview_width), (15, 480));
        assert_eq!(two.multiview_ms, 1000, "1/s, and never slower");
        assert_eq!(two.projector_ms, 400, "2.5/s, at least 2/s");
        assert_eq!(low.reduced(0), low);
    }

    #[test]
    fn adaptive_needs_two_seconds_to_step_down_and_thirty_to_recover() {
        let t = Instant::now();
        let secs = Duration::from_secs;
        let mut a = AdaptivePreview::new(t);
        assert_eq!(
            a.observe(true, false, t),
            0,
            "one late second is not a trend"
        );
        assert_eq!(a.observe(true, false, t + secs(1)), 1);
        assert_eq!(a.observe(true, false, t + secs(2)), 1);
        assert_eq!(a.observe(true, false, t + secs(3)), 1);
        assert_eq!(a.observe(true, false, t + secs(4)), 2);

        // Recovery is slower and one step at a time.
        let start = t + secs(10);
        assert_eq!(a.observe(false, true, start), 2);
        assert_eq!(a.observe(false, true, start + secs(29)), 2);
        assert_eq!(a.observe(false, true, start + secs(30)), 1);
        assert_eq!(
            a.observe(false, true, start + secs(59)),
            1,
            "another full 30 s is needed"
        );
        assert_eq!(a.observe(false, true, start + secs(60)), 0);

        // A late second in the middle of recovery restarts the wait.
        let mut a = AdaptivePreview::new(t);
        assert_eq!(a.observe(true, false, t), 0);
        assert_eq!(a.observe(true, false, t + secs(1)), 1);
        let start = t + secs(2);
        assert_eq!(a.observe(false, true, start), 1);
        assert_eq!(a.observe(true, false, start + secs(20)), 1);
        assert_eq!(a.observe(false, true, start + secs(40)), 1);
    }

    /// The whole point of the PR: changing the mode must not change a single encoder or output
    /// setting. Low and Balanced produce the same NVENC recipe and the same stream/record configs.
    #[test]
    fn the_mode_never_changes_an_output_recipe() {
        let mut base = Settings::default();
        base.video.base_width = 2560;
        base.video.base_height = 1440;
        base.video.output_width = 1920;
        base.video.output_height = 1080;
        base.video.fps = 60;
        base.stream.encoder.encoder = "h264_nvenc".into();
        base.stream.encoder.preset = "p5".into();
        base.record.encoder.encoder = "h264_nvenc".into();
        base.record.encoder.preset = "p5".into();

        let stream = settings_encoder_config(&base, LiveTarget::Stream).expect("stream recipe");
        let record = settings_encoder_config(&base, LiveTarget::Record).expect("record recipe");
        let stream_out = stream_output_config(&base, PathBuf::new());
        let record_out = record_output_config(&base, PathBuf::new(), PathBuf::new());

        for mode in PerformanceMode::ALL {
            let mut s = base.clone();
            s.performance = mode;
            assert_eq!(s.video, base.video, "{mode:?} changed the video settings");
            assert_eq!(s.stream.encoder, base.stream.encoder);
            assert_eq!(s.record.encoder, base.record.encoder);
            assert_eq!(
                settings_encoder_config(&s, LiveTarget::Stream).as_ref(),
                Some(&stream),
                "{mode:?} changed the stream's NVENC recipe"
            );
            assert_eq!(
                settings_encoder_config(&s, LiveTarget::Record).as_ref(),
                Some(&record),
                "{mode:?} changed the recording's NVENC recipe"
            );
            let so = stream_output_config(&s, PathBuf::new());
            assert_eq!(so.video, stream_out.video);
            assert_eq!(so.encoder, stream_out.encoder);
            assert_eq!(so.audio_codec, stream_out.audio_codec);
            assert_eq!(so.audio_bitrate_kbps, stream_out.audio_bitrate_kbps);
            let ro = record_output_config(&s, PathBuf::new(), PathBuf::new());
            assert_eq!(ro.video, record_out.video);
            assert_eq!(ro.encoder, record_out.encoder);
            assert_eq!(ro.audio_codec, record_out.audio_codec);
        }
    }
}

#[cfg(test)]
mod jpeg_link_geometry_tests {
    use ferrous_core::{Transform, VideoFrame};
    use ferrous_link::codec::{self, JpegDecoder, JpegEncoder};
    use ferrous_render::{GpuCompositor, Layer};

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let (mut sum, mut n) = (0.0f64, 0u64);
        for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
            for c in 0..3 {
                let d = f64::from(pa[c]) - f64::from(pb[c]);
                sum += d * d;
                n += 1;
            }
        }
        if sum == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / (sum / n as f64)).log10()
        }
    }

    /// The quality gate for P0-4: a JPEG made from the GPU's scaled JFIF planes at the receiver's
    /// size must be the picture the old canvas-sized JPEG downscaled to that size was. A smooth
    /// picture with detail at a few scales, so a wrong scaler or colour matrix shows.
    #[test]
    fn a_scaled_jfif_jpeg_matches_the_canvas_jpeg_downscaled() {
        let (cw, ch) = (640u32, 360u32);
        let (ow, oh) = (320u32, 180u32);
        let Ok(mut gpu) = GpuCompositor::new(cw, ch) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut px = vec![0u8; (cw * ch * 4) as usize];
        let tau = std::f32::consts::TAU;
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (
                (i as u32 % cw) as f32 / cw as f32,
                (i as u32 / cw) as f32 / ch as f32,
            );
            p[0] = (127.5 + 100.0 * ((x + y) * 3.0 * tau).sin()) as u8;
            p[1] = (127.5 + 100.0 * ((y * 1.5 - x) * tau).cos()) as u8;
            p[2] = (127.5 + 100.0 * (x * 2.0 * tau).sin()) as u8;
            p[3] = 255;
        }
        let src = VideoFrame::new(cw, ch, px);
        // The JPEG Link's request: JFIF YCbCr, scaled to the receiver's size in the conversion pass.
        gpu.set_want_bgra(true);
        gpu.set_nv12_size(ow, oh);
        gpu.set_nv12_jfif(true);
        let out = gpu.compose_into(
            &[Layer {
                frame: &src,
                transform: Transform::default(),
                filters: &[],
            }],
            Vec::new(),
            true,
        );
        let planes = out.nv12.as_ref().expect("scaled JFIF planes");
        assert!(out.nv12_jfif);
        assert_eq!(
            planes.len(),
            ferrous_output::convert::frame_bytes(ow, oh),
            "the planes are the receiver's size, not the canvas's"
        );
        let mut enc = JpegEncoder::new().expect("JPEG encoder");
        let new_msg = enc.encode_jfif_nv12(ow, oh, planes, 85, 1).expect("encode");
        // The path this replaces: the canvas read back as BGRA, scaled on the CPU, then encoded.
        let old_frame = codec::scale(&out, ow, oh);
        let old_msg = enc.encode(&old_frame, 85, 1).expect("encode");
        let (_, _, _, new_jpeg) = codec::parse_header(&new_msg).expect("header");
        let (_, _, _, old_jpeg) = codec::parse_header(&old_msg).expect("header");
        let mut dec = JpegDecoder::new().expect("JPEG decoder");
        let a = dec.decode(new_jpeg, ow, oh).expect("decode new");
        let b = dec.decode(old_jpeg, ow, oh).expect("decode old");
        let db = psnr(&a.data, &b.data);
        println!("receiver-size JFIF JPEG vs canvas JPEG downscaled: {db:.2} dB");
        assert!(
            db >= 45.0,
            "receiver-size JPEG is only {db:.2} dB from the old canvas JPEG downscaled"
        );
    }
}
