//! The pre-flight check and plain-language errors.
//!
//! Before Start Recording / Start Streaming is acted on from the buttons,
//! the things that most often go wrong are looked at (no stream key, a muted
//! microphone, a monitor that's gone, a nearly full drive…). Each problem
//! says what is wrong in plain words and, where one click can fix it, offers
//! that click. Raw engine errors get the same treatment in [`friendly`].

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{RateControl, Settings};

use crate::helper::{
    Advice as EricAdvice, Fix as EricFix, SettingsTab as EricTab, Severity as EricSeverity,
};

/// What is about to start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Record,
    Stream,
}

/// How serious a preflight finding is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Severity {
    /// Starting would fail or produce something useless.
    Error,
    /// Starting works, but this is probably not what you want.
    Warn,
}

/// A one-click remedy.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fix {
    /// Open Settings on a tab: "stream", "recording", "video", "audio", "advanced".
    Settings(&'static str),
    /// Open the properties of a source.
    Source(u64),
    /// Unmute a mixer channel ("mic", "desktop").
    Unmute(&'static str),
    /// Open the Add Source window.
    AddSource,
}

impl Fix {
    /// Button label for this fix.
    pub fn label(&self) -> &'static str {
        match self {
            Fix::Settings("stream") => "Open Stream settings",
            Fix::Settings("recording") => "Open Recording settings",
            Fix::Settings("video") => "Open Video settings",
            Fix::Settings("audio") => "Open Audio settings",
            Fix::Settings(_) => "Open settings",
            Fix::Source(_) => "Fix this source",
            Fix::Unmute(_) => "Unmute",
            Fix::AddSource => "Add a source",
        }
    }
}

/// One preflight finding.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Check {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub fix: Option<Fix>,
}

fn problem(
    severity: Severity,
    title: impl Into<String>,
    detail: impl Into<String>,
    fix: Option<Fix>,
) -> Check {
    Check {
        severity,
        title: title.into(),
        detail: detail.into(),
        fix,
    }
}

/// What one source in the scene being shown looks like.
#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    /// The engine's complaint about this source, if it has one.
    pub error: Option<String>,
    /// A display capture's monitor number.
    pub display: Option<usize>,
    /// Draws something (not an audio-only source).
    pub video: bool,
}

/// Inputs for a preflight run.
pub struct Inputs<'a> {
    pub kind: Kind,
    pub settings: &'a Settings,
    /// Encoders that passed their test, once the probe has run.
    pub working_encoders: Option<Vec<String>>,
    pub ffmpeg_found: bool,
    pub items: Vec<ItemInfo>,
    pub monitors: usize,
    /// `Some(muted)` for a mixer channel that exists and is in use.
    pub mic_muted: Option<bool>,
    pub desktop_muted: Option<bool>,
    pub free_bytes: Option<u64>,
    pub folder_ok: bool,
}

/// Runs all preflight checks over `i`.
pub fn run(i: &Inputs) -> Vec<Check> {
    use Severity::{Error, Warn};
    let mut out = Vec::new();
    let s = i.settings;

    // ---- the picture
    let shown: Vec<&ItemInfo> = i.items.iter().filter(|it| it.video && it.visible).collect();
    if i.items.is_empty() {
        out.push(problem(
            Warn,
            "Your scene is empty",
            "You would record a blank picture. Add a screen, window, game or camera first.",
            Some(Fix::AddSource),
        ));
    } else if shown.is_empty() {
        out.push(problem(
            Warn,
            "Everything in this scene is hidden",
            "Click the eye next to a source in the Sources list to show it.",
            None,
        ));
    }
    for it in &i.items {
        if let Some(n) = it.display.filter(|n| *n >= i.monitors.max(1)) {
            out.push(problem(Error, format!("“{}” points at a monitor that isn't there", it.name), format!("It is set to display {}, but only {} found. Pick another display in its properties.", n + 1, i.monitors), Some(Fix::Source(it.id))));
        } else if let Some(e) = &it.error {
            out.push(problem(
                Warn,
                format!("“{}” isn't working", it.name),
                friendly(e).map(|f| f.0).unwrap_or_else(|| e.clone()),
                Some(Fix::Source(it.id)),
            ));
        }
    }

    // ---- sound
    match (i.mic_muted, i.desktop_muted) {
        (Some(true), Some(true)) => out.push(problem(Warn, "All your audio is muted", "Nobody will hear anything. Unmute the microphone or desktop audio in the Audio Mixer.", Some(Fix::Unmute("mic")))),
        (Some(true), _) => out.push(problem(Warn, "Your microphone is muted", "Click the speaker in the Audio Mixer to unmute it, or ignore this if you want no voice.", Some(Fix::Unmute("mic")))),
        _ => {}
    }

    // ---- the encoder
    let enc = match i.kind {
        Kind::Stream => &s.stream.encoder,
        Kind::Record if s.record.same_as_stream => &s.stream.encoder,
        Kind::Record => &s.record.encoder,
    };
    let tab = if i.kind == Kind::Stream {
        "stream"
    } else {
        "recording"
    };
    if !i.ffmpeg_found && !enc.encoder.starts_with("mf_") {
        out.push(problem(Error, "FFmpeg wasn't found", "Ferrous Studio needs ffmpeg.exe to encode. Put it next to Ferrous Studio.exe, or point to it in Settings → Advanced.", Some(Fix::Settings("advanced"))));
    } else if let Some(w) = &i.working_encoders {
        if !w.contains(&enc.encoder) {
            out.push(problem(Error, "The chosen video encoder doesn't work on this PC", format!("“{}” failed its test (often a missing graphics driver or card). Pick another quality profile or Software (x264).", enc.encoder), Some(Fix::Settings(tab))));
        }
    }

    match i.kind {
        Kind::Record => {
            if !i.folder_ok {
                out.push(problem(
                    Error,
                    "Can't save to the recording folder",
                    format!(
                        "Ferrous Studio can't write to {}. Choose another folder.",
                        s.record.folder.display()
                    ),
                    Some(Fix::Settings("recording")),
                ));
            } else if let Some(b) = i.free_bytes {
                let gb = b as f64 / 1e9;
                let rate = per_hour_gb(enc.bitrate_kbps, s.record.audio_bitrate_kbps).max(1.0);
                if gb < 1.0 {
                    out.push(problem(
                        Error,
                        "Your drive is almost full",
                        format!("Only {gb:.1} GB is free where recordings are saved."),
                        Some(Fix::Settings("recording")),
                    ));
                } else if enc.rate_control != RateControl::Quality && gb < rate * 0.5 {
                    out.push(problem(Warn, "Not much room left", format!("{gb:.0} GB free is under 30 minutes of recording at this quality (about {rate:.0} GB per hour)."), Some(Fix::Settings("recording"))));
                }
            }
        }
        Kind::Stream => {
            let rtmp_key_missing =
                s.stream.key.trim().is_empty() && s.stream.server.starts_with("rtmp");
            let any_dest = s.destinations.iter().any(|d| d.enabled);
            if rtmp_key_missing && !any_dest {
                out.push(problem(Error, "No stream key yet", "Copy your stream key from the streaming site's dashboard and paste it into Settings → Stream.", Some(Fix::Settings("stream"))));
            }
            if s.stream.server.trim().is_empty() && !any_dest {
                out.push(problem(
                    Error,
                    "No server address",
                    "Pick your streaming service in Settings → Stream.",
                    Some(Fix::Settings("stream")),
                ));
            }
            let twitch = s.stream.server.contains("twitch");
            if twitch && enc.bitrate_kbps > 8500 {
                out.push(problem(Warn, "Bitrate is above Twitch's limit", format!("{} kbps is more than Twitch accepts reliably (about 8500). Lower it to avoid disconnects.", enc.bitrate_kbps), Some(Fix::Settings("stream"))));
            }
            if twitch && enc.rate_control != RateControl::Cbr {
                out.push(problem(
                    Warn,
                    "Twitch prefers a constant bitrate",
                    "Set Rate control to CBR in the stream encoder for the smoothest stream.",
                    Some(Fix::Settings("stream")),
                ));
            }
            // Twitch's RTMP ingest takes H.264 only: HEVC or AV1 is refused as the stream connects
            // (FFmpeg reports a bare "I/O error"), for the main stream and for any destination.
            let not_h264 = |e: &str| e.contains("hevc") || e.contains("265") || e.contains("av1");
            let main_twitch = twitch && (!s.stream.key.trim().is_empty() || !any_dest);
            let mut refused: Vec<String> = Vec::new();
            if main_twitch && not_h264(&enc.encoder) {
                refused.push("your main stream".into());
            }
            for d in s.destinations.iter().filter(|d| {
                d.enabled && d.server.contains("twitch") && not_h264(&d.encoder.encoder)
            }) {
                refused.push(format!("“{}”", d.name));
            }
            if !refused.is_empty() {
                out.push(problem(
                    Warn,
                    "Twitch won't accept this video format",
                    format!("{} sends HEVC or AV1 to Twitch, which only takes H.264: Twitch will refuse the connection. Pick an H.264 encoder (h264_nvenc, or x264) for Twitch.", capitalize(&refused.join(" and "))),
                    Some(Fix::Settings("stream")),
                ));
            }
            let need = enc.bitrate_kbps + s.stream.audio_bitrate_kbps;
            if need > 12_000 {
                out.push(problem(Warn, "That needs a fast upload", format!("About {:.0} Mbps of upload speed, with some spare. Check your connection or lower the bitrate.", need as f32 * 1.3 / 1000.0), Some(Fix::Settings("stream"))));
            }
        }
    }
    out.sort_by_key(|c| c.severity);
    out
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Gigabytes written per hour at a constant bitrate.
pub fn per_hour_gb(video_kbps: u32, audio_kbps: u32) -> f64 {
    (video_kbps + audio_kbps) as f64 * 1000.0 * 3600.0 / 8.0 / 1e9
}

/// Can recordings be written to `dir` (created if needed)?
pub fn folder_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".ferrous-write-test");
    let ok = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

/// Free space on the drive holding `dir`.
#[cfg(windows)]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            avail: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let mut d = dir;
    while !d.exists() {
        d = d.parent()?;
    }
    let wide: Vec<u16> = d
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail = 0u64;
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated and the out pointers are valid for the call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some(avail)
}

/// Free bytes on the filesystem holding `dir`.
#[cfg(not(windows))]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let mut d = dir;
    while !d.exists() {
        d = d.parent()?;
    }
    let out = std::process::Command::new("df")
        .args(["-Pk"])
        .arg(d)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kb: u64 = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()?;
    Some(kb * 1024)
}

/// A raw error in words a person can act on: (what to tell them, a fix).
/// `None` when nothing recognisable was in it.
pub fn friendly(raw: &str) -> Option<(String, Option<Fix>)> {
    let l = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    let r = if has(&[
        "server returned 4",
        "unauthorized",
        "forbidden",
        "invalid stream key",
        "authentication failed",
        "stream key",
    ]) {
        ("The streaming service turned down your stream key. Copy it again from your dashboard into Settings → Stream.", Some(Fix::Settings("stream")))
    } else if has(&[
        "connection refused",
        "timed out",
        "could not resolve",
        "name or service not known",
        "network is unreachable",
        "no route to host",
        "failed to connect",
        "getaddrinfo",
    ]) {
        ("Couldn't reach the streaming server. Check your internet connection and the server address in Settings → Stream.", Some(Fix::Settings("stream")))
    } else if l.contains("ffmpeg")
        && has(&[
            "not found",
            "no such file",
            "cannot find",
            "program not found",
            "failed to start",
            "couldn't start",
            "could not start",
        ])
    {
        ("FFmpeg wasn't found. Put ffmpeg.exe next to Ferrous Studio.exe, or point to it in Settings → Advanced.", Some(Fix::Settings("advanced")))
    } else if has(&[
        "nvenc",
        "openencodesession",
        "no capable devices",
        "cuda",
        "amf",
        "qsv",
        "mfx",
    ]) {
        ("Your graphics card's video encoder isn't available. Choose a different quality profile or Software (x264) in Settings → Recording.", Some(Fix::Settings("recording")))
    } else if has(&[
        "permission denied",
        "access is denied",
        "read-only file system",
    ]) {
        (
            "Ferrous Studio isn't allowed to save there. Choose another recording folder.",
            Some(Fix::Settings("recording")),
        )
    } else if has(&["no space left", "disk full", "not enough space"]) {
        ("Your drive is full. Free up some space or pick another folder in Settings → Recording.", Some(Fix::Settings("recording")))
    } else if has(&[
        "broken pipe",
        "encoder exited",
        "encoder stopped",
        "pipe closed",
    ]) {
        (
            "The encoder stopped unexpectedly. Try the Light quality profile, or Software (x264).",
            Some(Fix::Settings("recording")),
        )
    } else {
        return None;
    };
    Some((r.0.to_string(), r.1))
}

// =============================================================================================
// Live setup probes ("Check my setup")
//
// The rules above are settings assertions: cheap, but they cannot see a wrong key, a server
// that is down today, a full disk, a silent microphone or an encoder the driver will not open.
// These probes do. They are bounded, they run off the UI thread, and they come back as the same
// `helper::Advice` shape so Eric's panel renders them unchanged.
//
// `app.rs` already calls `preflight::run(&Inputs)` for the Go Live gate. Rust has no overloads,
// so the probe runner is `run_probes`; the old gate is untouched.
// =============================================================================================

/// The total wall-clock budget for one "Check my setup" run.
pub const DEFAULT_BUDGET: Duration = Duration::from_millis(1500);
const MIN_BUDGET: Duration = Duration::from_millis(100);
const MAX_BUDGET: Duration = Duration::from_millis(5000);

/// Per-probe bounds. A probe that is still running at its bound (or at the total budget, if that
/// is sooner) is reported as [`ProbeResult::TimedOut`] and its worker is detached: its late
/// answer is discarded, so no probe can hang the check.
const ENCODER_BOUND: Duration = Duration::from_millis(600);
const DESTINATION_BOUND: Duration = Duration::from_millis(2000);
const DISK_BOUND: Duration = Duration::from_millis(300);
const MIC_BOUND: Duration = Duration::from_millis(500);
const CANVAS_BOUND: Duration = Duration::from_millis(50);
const PORT_BOUND: Duration = Duration::from_millis(200);
/// How long the destination probe is allowed to spend on the TCP connect itself.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The audio window the mic probe samples.
const MIC_WINDOW: Duration = Duration::from_millis(300);
/// Disk headroom below this fails the check.
const DISK_FLOOR_SECS: u64 = 10 * 60;

/// What a probe found. `Checking` only appears while a [`Job`] is still running.
#[derive(Clone, Debug, PartialEq)]
pub enum ProbeResult {
    Checking,
    Ok(String),
    Warn(String),
    Fail(String),
    /// The probe did not answer inside its bound; the worker is detached.
    TimedOut,
    /// The probe does not apply to this output.
    Skipped(String),
}

impl ProbeResult {
    /// User-facing text for this result.
    #[cfg(test)]
    pub fn text(&self) -> &str {
        match self {
            Self::Ok(t) | Self::Warn(t) | Self::Fail(t) | Self::Skipped(t) => t,
            Self::Checking => "checking…",
            Self::TimedOut => "did not answer in time",
        }
    }

    /// Whether this result passed.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

/// One row of the setup check.
#[derive(Clone, Debug, PartialEq)]
pub struct Probe {
    /// Stable id: `encoder`, `destination`, `disk`, `mic`, `canvas`, `port`.
    pub name: &'static str,
    pub result: ProbeResult,
    /// Time this probe took (or, for TimedOut, the time it was given).
    pub ms: u64,
    /// The bound this probe was given.
    pub bound_ms: u64,
    /// Eric's fix for a failure, when there is one. `None` for the pass summary.
    pub fix: Option<EricFix>,
}

impl Probe {
    /// Display title for this probe.
    pub fn title(&self) -> &'static str {
        match self.name {
            "encoder" => "Encoder",
            "destination" => "Stream server",
            "disk" => "Disk space",
            "mic" => "Microphone",
            "canvas" => "Canvas picture",
            "port" => "Local UDP port",
            _ => "Setup",
        }
    }
}

/// What the cached encoder/hardware test says about one encoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncoderVerdict {
    Working {
        codec: String,
        preset: String,
    },
    Failed {
        reason: String,
    },
    /// The startup probe had not finished (or did not list this encoder).
    Unknown {
        reason: String,
    },
}

/// Result of a TCP connect probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectOutcome {
    Connected,
    Refused(String),
    TimedOut,
    Error(String),
}

/// Tests one encoder; returns its verdict.
pub type EncoderTest = dyn Fn() -> EncoderVerdict + Send + Sync;
/// Connects to `host:port` within `timeout`.
pub type Connector = dyn Fn(&str, u16, Duration) -> ConnectOutcome + Send + Sync;
/// Free bytes on the output disk.
pub type DiskFree = dyn Fn() -> Option<u64> + Send + Sync;
/// Taps the microphone level.
pub type MicTap = dyn Fn() -> f32 + Send + Sync;

/// Everything the probe runner needs from the shell. All methods return owned snapshots or
/// `'static` closures; the host is borrowed only while [`start`] snapshots them.
pub trait Host: Send + Sync {
    fn encoder_test(&self, encoder: &str) -> Arc<EncoderTest>;
    fn connector(&self) -> Arc<Connector>;
    fn disk_free(&self, folder: &Path) -> Arc<DiskFree>;
    fn mic_tap(&self, channel: &str) -> Option<Arc<MicTap>>;
    /// The current scene's first `scene-*` advice, reusing Eric's rule instead of duplicating it.
    fn scene_advice(&self, settings: &Settings) -> Option<EricAdvice>;
    fn udp_busy(&self, port: u16) -> bool;
}

#[derive(Clone, Copy, Debug)]
struct Spec {
    name: &'static str,
    bound: Duration,
}

fn specs() -> [Spec; 6] {
    [
        Spec {
            name: "encoder",
            bound: ENCODER_BOUND,
        },
        Spec {
            name: "destination",
            bound: DESTINATION_BOUND,
        },
        Spec {
            name: "disk",
            bound: DISK_BOUND,
        },
        Spec {
            name: "mic",
            bound: MIC_BOUND,
        },
        Spec {
            name: "canvas",
            bound: CANVAS_BOUND,
        },
        Spec {
            name: "port",
            bound: PORT_BOUND,
        },
    ]
}

/// A running check. Poll it from the UI; each [`poll`](Self::poll) returns every row, with
/// `Checking` for the ones still in flight. It never blocks.
pub struct Job {
    rx: Receiver<(usize, Probe)>,
    slots: Vec<Option<Probe>>,
    specs: [Spec; 6],
    started: Instant,
    budget: Duration,
    secrets: Vec<String>,
}

impl Job {
    /// Current rows in probe order. Cheap: one channel drain, a deadline check and six clones.
    pub fn poll(&mut self) -> Vec<Probe> {
        while let Ok((index, probe)) = self.rx.try_recv() {
            if let Some(slot) = self.slots.get_mut(index) {
                if slot.is_none() {
                    *slot = Some(probe);
                }
            }
        }
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.started);
        for (index, spec) in self.specs.iter().enumerate() {
            if self.slots[index].is_some() {
                continue;
            }
            let bound = spec.bound.min(self.budget);
            if elapsed >= bound {
                self.slots[index] = Some(Probe {
                    name: spec.name,
                    result: ProbeResult::TimedOut,
                    ms: bound.as_millis() as u64,
                    bound_ms: bound.as_millis() as u64,
                    fix: probe_fix(spec.name),
                });
            }
        }
        self.rows()
    }

    /// Whether every probe has reported.
    pub fn finished(&self) -> bool {
        self.slots.iter().all(Option::is_some)
    }

    fn rows(&self) -> Vec<Probe> {
        let elapsed = self.started.elapsed().as_millis() as u64;
        self.specs
            .iter()
            .enumerate()
            .map(|(index, spec)| {
                let mut probe = self.slots[index].clone().unwrap_or(Probe {
                    name: spec.name,
                    result: ProbeResult::Checking,
                    ms: elapsed,
                    bound_ms: spec.bound.min(self.budget).as_millis() as u64,
                    fix: probe_fix(spec.name),
                });
                probe.result = redact_result(probe.result, &self.secrets);
                probe
            })
            .collect()
    }
}

/// Starts every probe and returns immediately. The blocking four (encoder verdict, TCP connect,
/// disk read, mic sample) run on their own detached threads; canvas and the UDP bind are cheap
/// and are already resolved. The returned [`Job`] never blocks the caller.
pub fn start(host: &dyn Host, settings: &Settings, budget: Duration) -> Job {
    let started = Instant::now();
    let budget = if budget.is_zero() {
        DEFAULT_BUDGET
    } else {
        budget
    };
    let budget = budget.clamp(MIN_BUDGET, MAX_BUDGET);
    let specs = specs();
    let mut slots: Vec<Option<Probe>> = vec![None; specs.len()];
    let (tx, rx) = mpsc::channel();

    // 1. Encoder: the existing hardware/encoder verdict, formatted on a worker. No FFmpeg
    //    process is spawned here; the startup probe already did the real test encode.
    let encoder = primary_encoder(settings).to_string();
    let preset = primary_preset(settings);
    let verdict = host.encoder_test(&encoder);
    let name = encoder.clone();
    spawn_probe(tx.clone(), 0, specs[0], move || {
        encoder_result(&name, &preset, verdict())
    });

    // 2. Destination + 6. local UDP port come from the same parsed server.
    let plan = destination_plan(settings);
    match &plan {
        DestPlan::Remote(dest) => {
            let host_name = dest.host.clone();
            let port = dest.port;
            let connector = host.connector();
            let timeout = CONNECT_TIMEOUT.min(specs[1].bound.min(budget));
            spawn_probe(tx.clone(), 1, specs[1], move || {
                destination_result(
                    &host_name,
                    port,
                    timeout,
                    connector(&host_name, port, timeout),
                )
            });
        }
        DestPlan::Local(dest) => {
            slots[1] = Some(ready(
                "destination",
                ProbeResult::Skipped(format!(
                    "this stream listens on UDP {}; there is no server to connect to",
                    dest.local_udp.unwrap_or(dest.port)
                )),
                started,
                specs[1].bound,
            ));
        }
        DestPlan::Prompt => {
            slots[1] = Some(ready(
                "destination",
                ProbeResult::Skipped(
                    "the platform supplies the server and key when you go live".into(),
                ),
                started,
                specs[1].bound,
            ));
        }
        DestPlan::Missing | DestPlan::Bad(_) => {
            let text = match &plan {
                DestPlan::Bad(why) => why.clone(),
                _ => "No stream server is set. Add one in Settings → Stream.".to_string(),
            };
            slots[1] = Some(ready(
                "destination",
                ProbeResult::Fail(text),
                started,
                specs[1].bound,
            ));
        }
    }

    // 3. Disk: free space vs ten minutes at the recording bitrate.
    let free = host.disk_free(&settings.record.folder);
    let bytes_per_sec = recording_bytes_per_sec(settings);
    spawn_probe(tx.clone(), 2, specs[2], move || {
        disk_result(free(), bytes_per_sec)
    });

    // 4. Microphone: 300 ms of the post-fader peak.
    if settings.audio.mic_enabled && settings.audio.mic_muted {
        let mut muted = ready(
            "mic",
            ProbeResult::Warn(MIC_MUTED.into()),
            started,
            specs[3].bound,
        );
        muted.fix = Some(EricFix::Unmute {
            channel: "mic",
            label: "Unmute".into(),
        });
        slots[3] = Some(muted);
    } else if settings.audio.mic_enabled {
        match host.mic_tap("mic") {
            Some(tap) => {
                let bound = specs[3].bound.min(budget);
                spawn_probe(tx.clone(), 3, specs[3], move || {
                    sample_mic(&*tap, MIC_WINDOW, bound)
                });
            }
            None => {
                slots[3] = Some(ready(
                    "mic",
                    ProbeResult::Skipped("the microphone channel is not running".into()),
                    started,
                    specs[3].bound,
                ));
            }
        }
    } else {
        slots[3] = Some(ready(
            "mic",
            ProbeResult::Skipped("the microphone is off in Settings → Audio".into()),
            started,
            specs[3].bound,
        ));
    }

    // 5. Canvas: reuse Eric's scene rule.
    let scene = host.scene_advice(settings);
    let canvas_fix = scene.as_ref().map(|a| a.fix.clone());
    let mut canvas = ready(
        "canvas",
        match &scene {
            Some(advice) => ProbeResult::Fail(format!("{}: {}", advice.title, advice.detail)),
            None => ProbeResult::Ok("the current scene has a visible picture".into()),
        },
        started,
        specs[4].bound,
    );
    if canvas_fix.is_some() {
        canvas.fix = canvas_fix;
    }
    slots[4] = Some(canvas);

    // 6. UDP: only when the SRT URL is a local listener.
    let local = match &plan {
        DestPlan::Local(dest) => dest.local_udp,
        _ => None,
    };
    slots[5] = Some(match local {
        Some(port) => {
            let busy = host.udp_busy(port);
            ready(
                "port",
                if busy {
                    ProbeResult::Fail(format!(
                        "UDP port {port} is already in use. Another program or a second output is listening; change the port in the SRT URL or stop the other output."
                    ))
                } else {
                    ProbeResult::Ok(format!("UDP {port} is free"))
                },
                started,
                specs[5].bound,
            )
        }
        None => ready(
            "port",
            ProbeResult::Skipped("this stream does not listen on a local UDP port".into()),
            started,
            specs[5].bound,
        ),
    });

    Job {
        rx,
        slots,
        specs,
        started,
        budget,
        secrets: secret_values(settings),
    }
}

/// Runs every probe and waits (on this thread) until all have answered or their bounds expire.
/// The call is bounded by `budget`; use [`start`] from a UI thread and poll the [`Job`].
#[cfg(test)]
pub fn run_probes(host: &dyn Host, settings: &Settings, budget: Duration) -> Vec<Probe> {
    let mut job = start(host, settings, budget);
    loop {
        let rows = job.poll();
        if job.finished() {
            return rows;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn spawn_probe(
    tx: Sender<(usize, Probe)>,
    index: usize,
    spec: Spec,
    work: impl FnOnce() -> ProbeResult + Send + 'static,
) {
    let started = Instant::now();
    let _ = std::thread::Builder::new()
        .name(format!("eric-probe-{}", spec.name))
        .spawn(move || {
            let result = work();
            let _ = tx.send((
                index,
                Probe {
                    name: spec.name,
                    result,
                    ms: started.elapsed().as_millis() as u64,
                    bound_ms: spec.bound.as_millis() as u64,
                    fix: probe_fix(spec.name),
                },
            ));
        });
}

fn ready(name: &'static str, result: ProbeResult, started: Instant, bound: Duration) -> Probe {
    Probe {
        name,
        result,
        ms: started.elapsed().as_millis() as u64,
        bound_ms: bound.as_millis() as u64,
        fix: probe_fix(name),
    }
}

pub(crate) fn probe_fix(name: &'static str) -> Option<EricFix> {
    let settings = |tab: EricTab, field: Option<&'static str>, label: &str| EricFix::Settings {
        tab,
        field,
        label: label.to_string(),
    };
    Some(match name {
        "encoder" => settings(EricTab::Advanced, Some("encoders"), "Re-test the encoders"),
        "destination" => settings(
            EricTab::Stream,
            Some("stream.server"),
            "Open Stream settings",
        ),
        "disk" => settings(
            EricTab::Recording,
            Some("record.folder"),
            "Open Recording settings",
        ),
        "mic" => settings(
            EricTab::Audio,
            Some("audio.mic_device"),
            "Open Audio settings",
        ),
        "canvas" => EricFix::AddSource {
            label: "Add a source".into(),
        },
        "port" => settings(EricTab::Stream, None, "Open Stream settings"),
        _ => EricFix::None {
            label: "No action".into(),
        },
    })
}

// ---------------------------------------------------------------------------------------------
// Encoder

fn primary_encoder(s: &Settings) -> &str {
    if s.stream.server.trim().is_empty() {
        if let Some(d) = s.destinations.iter().find(|d| d.enabled) {
            return &d.encoder.encoder;
        }
    }
    &s.stream.encoder.encoder
}

fn primary_preset(s: &Settings) -> String {
    if s.stream.server.trim().is_empty() {
        if let Some(d) = s.destinations.iter().find(|d| d.enabled) {
            if !d.encoder.preset.is_empty() {
                return d.encoder.preset.clone();
            }
        }
    }
    s.stream.encoder.preset.clone()
}

fn encoder_result(encoder: &str, preset: &str, verdict: EncoderVerdict) -> ProbeResult {
    match verdict {
        EncoderVerdict::Working {
            codec,
            preset: default_preset,
        } => {
            let preset = if preset.is_empty() {
                default_preset
            } else {
                preset.to_string()
            };
            let preset = if preset.is_empty() {
                "its default preset".to_string()
            } else {
                format!("preset {preset}")
            };
            ProbeResult::Ok(format!("“{encoder}” opens ({codec}, {preset})"))
        }
        EncoderVerdict::Failed { reason } => ProbeResult::Fail(format!(
            "“{encoder}” cannot open: {reason}. Pick a working encoder in Settings → Stream, or re-test the hardware in Settings → Advanced → Encoders on this PC."
        )),
        EncoderVerdict::Unknown { reason } => ProbeResult::Warn(format!(
            "“{encoder}” has not been tested yet: {reason}. Open Settings → Advanced → Encoders on this PC to test it."
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Destination and the local port

/// A stream destination parsed for probing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub host: String,
    pub port: u16,
    /// Set when this SRT URL is a listener; the UDP port it binds.
    pub local_udp: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DestPlan {
    Remote(Destination),
    Local(Destination),
    /// A platform that asks for the server/key at go-live.
    Prompt,
    Missing,
    Bad(String),
}

fn destination_plan(s: &Settings) -> DestPlan {
    if !s.stream.server.trim().is_empty() {
        return match parse_destination(&s.stream.server) {
            Ok(dest) if dest.local_udp.is_some() => DestPlan::Local(dest),
            Ok(dest) => DestPlan::Remote(dest),
            Err(e) => DestPlan::Bad(e),
        };
    }
    // A platform that supplies the server/key at go-live has no fixed server to probe.
    if s.destinations.iter().any(|d| d.enabled && d.ask_each_time) {
        return DestPlan::Prompt;
    }
    match s
        .destinations
        .iter()
        .find(|d| d.enabled && !d.server.trim().is_empty())
    {
        Some(d) => match parse_destination(&d.server) {
            Ok(dest) if dest.local_udp.is_some() => DestPlan::Local(dest),
            Ok(dest) => DestPlan::Remote(dest),
            Err(e) => DestPlan::Bad(e),
        },
        None => DestPlan::Missing,
    }
}

/// Parses the bits of an RTMP/RTMPS/SRT/WHIP URL the probe needs. It never keeps the path, the
/// key or a passphrase.
pub fn parse_destination(server: &str) -> Result<Destination, String> {
    let raw = server.trim();
    let (scheme, rest) = raw.split_once("://").ok_or_else(|| {
        format!("“{raw}” has no scheme; use rtmp://, rtmps://, srt:// or https://")
    })?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "rtmp" => 1935,
        "rtmps" => 443,
        "srt" => 9000,
        "http" | "whip" => 80,
        "https" => 443,
        other => {
            return Err(format!(
                "“{other}://” is not a stream scheme this app knows (RTMP, RTMPS, SRT or WHIP)."
            ));
        }
    };
    let (authority, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let authority = authority.split('/').next().unwrap_or("");
    // Drop any userinfo, and never carry it into a message.
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port_text) = split_host_port(authority);
    let port = if port_text.is_empty() {
        query_param(query, "port")
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port)
    } else {
        port_text
            .parse::<u16>()
            .map_err(|_| format!("“{authority}” has a port that is not a number"))?
    };
    let local = scheme == "srt"
        && query_param(query, "mode").is_some_and(|m| m.eq_ignore_ascii_case("listener"));
    if !local && host.is_empty() {
        return Err("The server address has no host name.".into());
    }
    Ok(Destination {
        host: host.to_string(),
        port,
        local_udp: local.then_some(port),
    })
}

fn split_host_port(authority: &str) -> (&str, &str) {
    if let Some(rest) = authority.strip_prefix('[') {
        // [v6]:port
        if let Some(end) = rest.find(']') {
            let host = &rest[..end];
            let port = rest[end + 1..].strip_prefix(':').unwrap_or("");
            return (host, port);
        }
        return (authority, "");
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
            (host, port)
        }
        _ => (authority, ""),
    }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k.eq_ignore_ascii_case(key) {
            Some(v)
        } else {
            None
        }
    })
}

fn destination_result(
    host: &str,
    port: u16,
    timeout: Duration,
    outcome: ConnectOutcome,
) -> ProbeResult {
    let label = format!("{host}:{port}");
    match outcome {
        ConnectOutcome::Connected => ProbeResult::Ok(format!(
            "{label} accepted a TCP connection (timeout {} ms)",
            timeout.as_millis()
        )),
        ConnectOutcome::Refused(why) => ProbeResult::Fail(format!(
            "Could not reach {label}: {why}. Check the server address and your network, then try again."
        )),
        ConnectOutcome::TimedOut => ProbeResult::Fail(format!(
            "{label} did not answer within {} ms. The server may be down or your connection may be blocked.",
            timeout.as_millis()
        )),
        ConnectOutcome::Error(why) => ProbeResult::Fail(format!(
            "Could not connect to {label}: {why}. Check the server address and your network."
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Disk

fn recording_bytes_per_sec(s: &Settings) -> u64 {
    let encoder = s.effective_record_encoder();
    (u64::from(encoder.bitrate_kbps) + u64::from(s.record.audio_bitrate_kbps)) * 1000 / 8
}

/// Free bytes against ten minutes at `bytes_per_sec`. Exactly ten minutes passes; 9:59 fails.
pub fn disk_result(free: Option<u64>, bytes_per_sec: u64) -> ProbeResult {
    let Some(free) = free else {
        return ProbeResult::Warn(
            "Could not read the free space where recordings are saved. Check the folder in Settings → Recording."
                .into(),
        );
    };
    if bytes_per_sec == 0 {
        return ProbeResult::Ok("no video bitrate to plan for".into());
    }
    let headroom = free / bytes_per_sec;
    let kbps = bytes_per_sec * 8 / 1000;
    if headroom < DISK_FLOOR_SECS {
        let mins = headroom / 60;
        let secs = headroom % 60;
        return ProbeResult::Fail(format!(
            "Only {mins}:{secs:02} of recording headroom at {kbps} kbps. Free space, lower the recording bitrate, or pick another Recording folder before you start."
        ));
    }
    let mins = headroom / 60;
    let gb = free as f64 / 1e9;
    ProbeResult::Ok(format!(
        "{mins} min of recording headroom at {kbps} kbps ({gb:.1} GB free)"
    ))
}

// ---------------------------------------------------------------------------------------------
// Microphone

/// −50 dB: quieter than this is not a voice anybody would hear.
const MIC_ENOUGH: f32 = 0.00316;
// Not a failure: a noise gate sends nothing at all between two sentences.
const MIC_NOTHING: &str = "I heard nothing at all. Say something and I'll notice. If it stays quiet, pick another microphone or raise its fader in the Audio Mixer.";
const MIC_MUTED: &str = "It's muted, so nobody will hear you.";
const MIC_QUIET: &str = "It's very quiet";

/// Turns a linear post-fader peak into a verdict, with the actual dBFS in the text.
///
/// See [`heard`] for how a warning about too little goes away again.
pub fn mic_result(peak: f32) -> ProbeResult {
    if !peak.is_finite() || peak <= 1e-5 {
        return ProbeResult::Warn(MIC_NOTHING.into());
    }
    if peak >= 0.999 {
        return ProbeResult::Fail(
            "It's so loud that it distorts, and that can't be repaired later. Turn the microphone down or move back from it."
                .into(),
        );
    }
    let db = 20.0 * peak.log10();
    if peak < MIC_ENOUGH {
        ProbeResult::Warn(format!(
            "{MIC_QUIET} ({db:.0} dB at its loudest). Raise its fader in the Audio Mixer."
        ))
    } else if peak > 0.89 {
        ProbeResult::Warn(format!(
            "It's close to distorting ({db:.0} dB at its loudest). Turn it down a little."
        ))
    } else {
        ProbeResult::Ok(format!("microphone peak {db:.1} dBFS"))
    }
}

/// Whether `rows` warns of a microphone that is too quiet or muted, so it is worth listening on.
pub fn wants_to_hear(rows: &[Probe]) -> bool {
    let quiet =
        |text: &str| [MIC_NOTHING, MIC_MUTED].contains(&text) || text.starts_with(MIC_QUIET);
    rows.iter()
        .any(|p| p.name == "mic" && matches!(&p.result, ProbeResult::Warn(t) if quiet(t)))
}

/// Settles such a warning once the microphone reaches a normal level. True when it did. One that is
/// too loud stays: it is always quiet between two words.
pub fn heard(rows: &mut [Probe], peak: f32) -> bool {
    if !wants_to_hear(rows) || !peak.is_finite() || peak < MIC_ENOUGH {
        return false;
    }
    if let Some(mic) = rows.iter_mut().find(|p| p.name == "mic") {
        mic.result = ProbeResult::Ok("heard".into());
    }
    true
}

fn sample_mic(tap: &MicTap, window: Duration, bound: Duration) -> ProbeResult {
    let start = Instant::now();
    let deadline = start + window.min(bound);
    let mut peak = 0.0f32;
    while Instant::now() < deadline {
        let value = tap();
        if value.is_finite() {
            peak = peak.max(value.max(0.0));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(Duration::from_millis(10).min(left));
    }
    mic_result(peak)
}

// ---------------------------------------------------------------------------------------------
// Redaction and the Eric mapping

fn secret_values(s: &Settings) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |value: &str| {
        let value = value.trim();
        if value.len() >= 4 && !out.iter().any(|v| v == value) {
            out.push(value.to_string());
        }
    };
    add(&s.stream.key);
    for d in s.destinations.iter().filter(|d| d.enabled) {
        add(&d.key);
        if let Some(pass) = query_param(&d.server, "passphrase") {
            add(pass);
        }
    }
    if let Some(pass) = query_param(&s.stream.server, "passphrase") {
        add(pass);
    }
    out
}

/// Replaces `secrets` and passphrases in `text` with `<redacted>`.
pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        out = out.replace(secret.as_str(), "<redacted>");
    }
    if let Some(index) = out.find("passphrase=") {
        let start = index + "passphrase=".len();
        let end = out[start..]
            .find(['&', ' ', '"'])
            .map(|offset| start + offset)
            .unwrap_or(out.len());
        out.replace_range(start..end, "<redacted>");
    }
    out
}

fn redact_result(result: ProbeResult, secrets: &[String]) -> ProbeResult {
    match result {
        ProbeResult::Ok(text) => ProbeResult::Ok(redact(&text, secrets)),
        ProbeResult::Warn(text) => ProbeResult::Warn(redact(&text, secrets)),
        ProbeResult::Fail(text) => ProbeResult::Fail(redact(&text, secrets)),
        ProbeResult::Skipped(text) => ProbeResult::Skipped(redact(&text, secrets)),
        other => other,
    }
}

/// Maps the probe rows into Eric's rows: Fail and TimedOut are Blockers, Warn is a Warning,
/// skipped checks are not shown, and the passed checks become one compact Tip. The pass row has
/// [`EricFix::None`], so the panel shows it without a "Fix it" button.
pub fn probe_advice(probes: &[Probe]) -> Vec<EricAdvice> {
    let mut out = Vec::new();
    let mut passed: Vec<&Probe> = Vec::new();
    for probe in probes {
        match &probe.result {
            ProbeResult::Ok(_) => passed.push(probe),
            ProbeResult::Warn(text) => {
                out.push(advice_for(probe, EricSeverity::Warning, text.clone()))
            }
            ProbeResult::Fail(text) => {
                out.push(advice_for(probe, EricSeverity::Blocker, text.clone()))
            }
            ProbeResult::TimedOut => out.push(advice_for(
                probe,
                EricSeverity::Blocker,
                format!(
                    "No answer after {:.1} seconds, so I stopped waiting. Try again.",
                    f64::from(probe.bound_ms as u32) / 1000.0
                ),
            )),
            ProbeResult::Skipped(_) => {}
            ProbeResult::Checking => {
                let mut advice = advice_for(probe, EricSeverity::Tip, "Checking…".into());
                advice.id = "probe-checking";
                advice.fix = EricFix::None {
                    label: "No action".into(),
                };
                out.push(advice);
            }
        }
    }
    if !passed.is_empty() {
        let total = passed.len();
        let all_ok = probes
            .iter()
            .all(|p| matches!(&p.result, ProbeResult::Ok(_) | ProbeResult::Skipped(_)));
        let considered = probes
            .iter()
            .filter(|p| !matches!(&p.result, ProbeResult::Skipped(_)))
            .count();
        let title = if all_ok {
            format!("{total} setup checks passed")
        } else {
            format!("{total} of {considered} checks passed")
        };
        let names: Vec<_> = passed.iter().map(|p| p.title()).collect();
        let detail = match names.as_slice() {
            [one] => format!("{one} looks good."),
            [most @ .., last] => format!("{} and {last} look good.", most.join(", ")),
            [] => String::new(),
        };
        out.push(EricAdvice {
            id: "probe-pass",
            severity: EricSeverity::Tip,
            title,
            detail,
            fix: EricFix::None {
                label: "No action".into(),
            },
        });
    }
    // Blockers first, then warnings, then checking/pass tips; stable within a severity.
    out.sort_by_key(|a| a.severity);
    out
}

fn advice_for(probe: &Probe, severity: EricSeverity, detail: String) -> EricAdvice {
    EricAdvice {
        // Not the settings rule of the same name, which is about a missing key.
        id: match probe.name {
            "destination" => "server",
            name => name,
        },
        severity,
        title: probe.title().to_string(),
        detail,
        fix: probe.fix.clone().unwrap_or_else(|| EricFix::None {
            label: "No action".into(),
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// The real host

/// The live shell adapter: the engine's mixer, the cached encoder probe and the app's scene
/// verdict. `scene` is the first `scene-*` advice from `helper::check_my_setup` (or `None`).
pub struct LiveHost<'a> {
    pub engine: &'a ferrous_engine::Engine,
    pub probe: Option<&'a ferrous_encode::ProbeResult>,
    pub scene: Option<EricAdvice>,
}

impl Host for LiveHost<'_> {
    fn encoder_test(&self, encoder: &str) -> Arc<EncoderTest> {
        let mut map: HashMap<String, EncoderVerdict> = HashMap::new();
        let mut known = false;
        if let Some(probe) = self.probe {
            known = true;
            for info in &probe.working {
                map.insert(
                    info.name.to_string(),
                    EncoderVerdict::Working {
                        codec: info.codec.label().to_string(),
                        preset: info.default_preset.to_string(),
                    },
                );
            }
            for (info, why) in &probe.failed {
                map.insert(
                    info.name.to_string(),
                    EncoderVerdict::Failed {
                        reason: why.clone(),
                    },
                );
            }
        }
        let name = encoder.to_string();
        Arc::new(move || {
            map.get(&name)
                .cloned()
                .unwrap_or_else(|| EncoderVerdict::Unknown {
                    reason: if known {
                        "it was not in the encoder test's list".into()
                    } else {
                        "the startup encoder test is still running".into()
                    },
                })
        })
    }

    fn connector(&self) -> Arc<Connector> {
        Arc::new(system_connector)
    }

    fn disk_free(&self, folder: &Path) -> Arc<DiskFree> {
        let folder = folder.to_path_buf();
        Arc::new(move || free_bytes(&folder))
    }

    fn mic_tap(&self, channel: &str) -> Option<Arc<MicTap>> {
        let channel = self.engine.mixer().channel(channel)?;
        Some(Arc::new(move || channel.peak()))
    }

    fn scene_advice(&self, _settings: &Settings) -> Option<EricAdvice> {
        self.scene.clone()
    }

    fn udp_busy(&self, port: u16) -> bool {
        match UdpSocket::bind(("0.0.0.0", port)) {
            Ok(_) => false,
            Err(e) => e.kind() == std::io::ErrorKind::AddrInUse,
        }
    }
}

fn system_connector(host: &str, port: u16, timeout: Duration) -> ConnectOutcome {
    let addrs = match (host, port).to_socket_addrs() {
        Ok(addrs) => addrs.collect::<Vec<_>>(),
        Err(e) => return ConnectOutcome::Error(format!("could not resolve {host}: {e}")),
    };
    if addrs.is_empty() {
        return ConnectOutcome::Error(format!("{host} resolved to no addresses"));
    }
    let mut last = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(_) => return ConnectOutcome::Connected,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return ConnectOutcome::TimedOut;
            }
            Err(e) => last = e.to_string(),
        }
    }
    ConnectOutcome::Refused(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(kind: Kind, s: &Settings) -> Inputs<'_> {
        Inputs {
            kind,
            settings: s,
            working_encoders: None,
            ffmpeg_found: true,
            items: vec![ItemInfo {
                id: 1,
                name: "Screen".into(),
                visible: true,
                error: None,
                display: Some(0),
                video: true,
            }],
            monitors: 1,
            mic_muted: Some(false),
            desktop_muted: Some(false),
            free_bytes: Some(500_000_000_000),
            folder_ok: true,
        }
    }

    #[test]
    fn hevc_or_av1_to_twitch_is_flagged() {
        let mut s = Settings::default();
        s.stream.key = "live_123".into();
        s.stream.encoder.encoder = "hevc_nvenc".into();
        assert!(run(&base(Kind::Stream, &s))
            .iter()
            .any(|c| c.title.contains("Twitch won't accept")
                && c.detail.starts_with("Your main stream")));
        s.stream.encoder.encoder = "h264_nvenc".into();
        assert!(!run(&base(Kind::Stream, &s))
            .iter()
            .any(|c| c.title.contains("Twitch won't accept")));
        s.destinations.push(ferrous_core::StreamDestination {
            enabled: true,
            name: "Twitch alt".into(),
            server: "rtmp://live.twitch.tv/app".into(),
            encoder: ferrous_core::EncoderSettings {
                encoder: "av1_nvenc".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(run(&base(Kind::Stream, &s))
            .iter()
            .any(|c| c.detail.contains("“Twitch alt”")));
    }

    #[test]
    fn healthy_setup_has_no_problems() {
        let s = Settings::default();
        assert!(run(&base(Kind::Record, &s)).is_empty());
    }

    #[test]
    fn missing_key_blocks_streaming_and_points_at_settings() {
        let s = Settings::default();
        let c = run(&base(Kind::Stream, &s));
        assert_eq!(c[0].severity, Severity::Error);
        assert_eq!(c[0].fix, Some(Fix::Settings("stream")));
    }

    #[test]
    fn empty_scene_muted_mic_and_gone_monitor() {
        let s = Settings::default();
        let mut i = base(Kind::Record, &s);
        i.items.clear();
        i.mic_muted = Some(true);
        let c = run(&i);
        assert!(c
            .iter()
            .any(|c| c.title.contains("empty") && c.fix == Some(Fix::AddSource)));
        assert!(c.iter().any(|c| c.fix == Some(Fix::Unmute("mic"))));
        let mut i = base(Kind::Record, &s);
        i.items[0].display = Some(2);
        let c = run(&i);
        assert_eq!(c[0].severity, Severity::Error);
        assert_eq!(c[0].fix, Some(Fix::Source(1)));
    }

    #[test]
    fn broken_encoder_and_full_drive_are_errors() {
        let s = Settings::default();
        let mut i = base(Kind::Record, &s);
        i.working_encoders = Some(vec!["something_else".into()]);
        i.free_bytes = Some(200_000_000);
        let c = run(&i);
        assert_eq!(
            c.iter().filter(|c| c.severity == Severity::Error).count(),
            2
        );
    }

    #[test]
    fn errors_sort_before_warnings() {
        let s = Settings::default();
        let mut i = base(Kind::Stream, &s);
        i.mic_muted = Some(true);
        let c = run(&i);
        assert!(c.windows(2).all(|w| w[0].severity <= w[1].severity));
    }

    #[test]
    fn friendly_errors() {
        assert!(friendly("rtmp: server returned 403 Forbidden")
            .unwrap()
            .0
            .contains("stream key"));
        assert!(friendly("Connection refused").unwrap().0.contains("reach"));
        assert!(
            friendly("OpenEncodeSessionEx failed: no capable devices found")
                .unwrap()
                .1
                == Some(Fix::Settings("recording"))
        );
        assert!(friendly("something odd happened").is_none());
    }

    #[test]
    fn size_per_hour() {
        assert!((per_hour_gb(6000, 160) - 2.772).abs() < 0.01);
    }

    #[test]
    fn folder_check_works() {
        let d = std::env::temp_dir().join("ferrous-preflight-test");
        assert!(folder_writable(&d));
        assert!(free_bytes(&d).is_some());
        let _ = std::fs::remove_dir_all(d);
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    struct FakeHost {
        encoder: EncoderVerdict,
        connector: Arc<Connector>,
        mic: Option<Arc<MicTap>>,
        free: Option<u64>,
        scene: Option<EricAdvice>,
        busy: bool,
    }

    fn accept() -> Arc<Connector> {
        Arc::new(|_, _, _| ConnectOutcome::Connected)
    }

    fn refuse() -> Arc<Connector> {
        Arc::new(|_, _, _| ConnectOutcome::Refused("connection refused".into()))
    }

    fn hang() -> Arc<Connector> {
        Arc::new(|_, _, _| {
            std::thread::sleep(Duration::from_millis(900));
            ConnectOutcome::Connected
        })
    }

    fn mic(peak: f32) -> Option<Arc<MicTap>> {
        Some(Arc::new(move || peak))
    }

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.stream.server = "rtmp://127.0.0.1:1935/live".into();
        s.stream.key = "live_SECRET_KEY_123456".into();
        s.stream.encoder.encoder = "h264_nvenc".into();
        s.stream.encoder.preset = "p5".into();
        s
    }

    fn good() -> FakeHost {
        FakeHost {
            encoder: EncoderVerdict::Working {
                codec: "H.264".into(),
                preset: "p5".into(),
            },
            connector: accept(),
            mic: mic(0.501),
            free: Some(1_000_000_000_000),
            scene: None,
            busy: false,
        }
    }

    impl Host for FakeHost {
        fn encoder_test(&self, _encoder: &str) -> Arc<EncoderTest> {
            let verdict = self.encoder.clone();
            Arc::new(move || verdict.clone())
        }
        fn connector(&self) -> Arc<Connector> {
            self.connector.clone()
        }
        fn disk_free(&self, _folder: &Path) -> Arc<DiskFree> {
            let free = self.free;
            Arc::new(move || free)
        }
        fn mic_tap(&self, _channel: &str) -> Option<Arc<MicTap>> {
            self.mic.clone()
        }
        fn scene_advice(&self, _settings: &Settings) -> Option<EricAdvice> {
            self.scene.clone()
        }
        fn udp_busy(&self, _port: u16) -> bool {
            self.busy
        }
    }

    fn probe<'a>(probes: &'a [Probe], name: &str) -> &'a Probe {
        probes.iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn all_pass_becomes_one_compact_tip() {
        let s = settings();
        let probes = run_probes(&good(), &s, Duration::from_millis(500));
        assert_eq!(probes.len(), 6);
        assert_eq!(probes.iter().filter(|p| p.result.is_ok()).count(), 5);
        assert!(matches!(
            &probe(&probes, "port").result,
            ProbeResult::Skipped(_)
        ));
        let advice = probe_advice(&probes);
        assert_eq!(advice.len(), 1);
        assert_eq!(advice[0].id, "probe-pass");
        assert_eq!(advice[0].severity, EricSeverity::Tip);
        assert!(advice[0].title.contains("5 setup checks passed"));
        assert!(advice[0].fix.is_none());
    }

    #[test]
    fn refused_destination_names_the_host_and_port() {
        let mut host = good();
        host.connector = refuse();
        let probes = run_probes(&host, &settings(), Duration::from_millis(500));
        let dest = probe(&probes, "destination");
        assert!(matches!(&dest.result, ProbeResult::Fail(_)));
        let text = dest.result.text();
        assert!(text.contains("127.0.0.1:1935"), "{text}");
        assert!(text.contains("refused"), "{text}");
        let advice = probe_advice(&probes);
        let row = advice.iter().find(|a| a.id == "server").unwrap();
        assert_eq!(row.severity, EricSeverity::Blocker);
    }

    #[test]
    fn a_hanging_connector_times_out_inside_the_budget() {
        let mut host = good();
        host.connector = hang();
        let started = Instant::now();
        let probes = run_probes(&host, &settings(), Duration::from_millis(250));
        let elapsed = started.elapsed();
        assert_eq!(probe(&probes, "destination").result, ProbeResult::TimedOut);
        assert!(
            elapsed < Duration::from_millis(400),
            "the check took {elapsed:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(200),
            "it gave up too early"
        );
    }

    #[test]
    fn the_job_shows_checking_then_arrives() {
        let mut host = good();
        host.connector = hang();
        let mut job = start(&host, &settings(), Duration::from_millis(200));
        let first = job.poll();
        assert_eq!(probe(&first, "destination").result, ProbeResult::Checking);
        while !job.finished() {
            let _ = job.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        let last = job.poll();
        assert_eq!(probe(&last, "destination").result, ProbeResult::TimedOut);
        assert!(last.iter().all(|p| p.result != ProbeResult::Checking));
    }

    #[test]
    fn a_failed_encoder_is_a_blocker_with_the_retest_fix() {
        let mut host = good();
        host.encoder = EncoderVerdict::Failed {
            reason: "no capable devices".into(),
        };
        let probes = run_probes(&host, &settings(), Duration::from_millis(500));
        let encoder = probe(&probes, "encoder");
        assert!(matches!(&encoder.result, ProbeResult::Fail(_)));
        assert!(encoder.result.text().contains("no capable devices"));
        let advice = probe_advice(&probes);
        let row = advice.iter().find(|a| a.id == "encoder").unwrap();
        assert_eq!(row.severity, EricSeverity::Blocker);
        assert!(matches!(
            &row.fix,
            EricFix::Settings {
                tab: EricTab::Advanced,
                field: Some("encoders"),
                ..
            }
        ));
    }

    #[test]
    fn the_key_never_appears_in_any_probe_text() {
        let s = settings();
        let key = s.stream.key.clone();
        let mut host = good();
        host.encoder = EncoderVerdict::Failed {
            reason: format!("the driver rejected {key}"),
        };
        host.scene = Some(EricAdvice {
            id: "scene-hidden",
            severity: EricSeverity::Blocker,
            title: "Everything is hidden".into(),
            detail: format!("the scene {key} is empty"),
            fix: EricFix::AddSource {
                label: "Add a source".into(),
            },
        });
        let probes = run_probes(&host, &s, Duration::from_millis(500));
        for p in &probes {
            assert!(
                !p.result.text().contains(&key),
                "{} leaked the key: {}",
                p.name,
                p.result.text()
            );
        }
        assert!(
            probes
                .iter()
                .any(|p| p.result.text().contains("<redacted>")),
            "nothing was redacted"
        );
        for advice in probe_advice(&probes) {
            assert!(!advice.detail.contains(&key));
        }
    }

    #[test]
    fn disk_boundary_is_exactly_ten_minutes() {
        let bps = 10_000;
        assert!(matches!(
            disk_result(Some(bps * 599), bps),
            ProbeResult::Fail(_)
        ));
        assert!(matches!(
            disk_result(Some(bps * 600), bps),
            ProbeResult::Ok(_)
        ));
        assert!(matches!(
            disk_result(Some(bps * 601), bps),
            ProbeResult::Ok(_)
        ));
        let text = disk_result(Some(bps * 599), bps).text().to_string();
        assert!(text.contains("9:59"), "{text}");
    }

    #[test]
    fn mic_silence_and_clipping_fail_with_the_db() {
        let silent = mic_result(0.0);
        assert!(
            matches!(silent, ProbeResult::Warn(_)),
            "a pause is not a fault"
        );
        assert!(silent.text().contains("nothing"));

        let six = mic_result(0.501);
        assert!(matches!(six, ProbeResult::Ok(_)));
        assert!(six.text().contains("-6.0 dBFS"), "{}", six.text());

        let clipped = mic_result(1.0);
        assert!(matches!(clipped, ProbeResult::Fail(_)));
        assert!(clipped.text().contains("distorts"));

        assert!(matches!(mic_result(0.9), ProbeResult::Warn(_)));
    }

    #[test]
    fn a_quiet_microphone_is_settled_by_a_voice_and_a_loud_one_is_not() {
        let rows = |peak: f32| {
            let mut host = good();
            host.mic = mic(peak);
            run_probes(&host, &settings(), Duration::from_millis(500))
        };
        for quiet in [0.0, 0.001] {
            let mut rows = rows(quiet);
            assert!(wants_to_hear(&rows));
            assert!(!heard(&mut rows, 0.0) && !heard(&mut rows, 0.002));
            assert!(heard(&mut rows, 0.2));
            assert!(!wants_to_hear(&rows));
            let advice = probe_advice(&rows);
            assert_eq!(advice.len(), 1, "{advice:?}");
            assert_eq!(advice[0].id, "probe-pass");
        }
        for loud in [0.95, 1.0] {
            let mut rows = rows(loud);
            assert!(!heard(&mut rows, 0.2) && !probe(&rows, "mic").result.is_ok());
        }
        // Muted: asked for before anything is listened to.
        let mut s = settings();
        s.audio.mic_muted = true;
        let mut rows = run_probes(&good(), &s, Duration::from_millis(500));
        let fix = probe(&rows, "mic").fix.clone();
        assert!(matches!(fix, Some(EricFix::Unmute { channel: "mic", .. })));
        assert!(heard(&mut rows, 0.2));
    }

    #[test]
    fn destination_parser_handles_rtmp_rtmps_srt_and_ipv6() {
        let d = parse_destination("rtmp://live.twitch.tv/app").unwrap();
        assert_eq!(
            (d.host.as_str(), d.port, d.local_udp),
            ("live.twitch.tv", 1935, None)
        );
        let d = parse_destination("rtmps://a.rtmps.youtube.com:443/live2").unwrap();
        assert_eq!(d.port, 443);
        let d = parse_destination("srt://0.0.0.0:9000?mode=listener").unwrap();
        assert_eq!(d.local_udp, Some(9000));
        let d = parse_destination("srt://host:9001?mode=caller").unwrap();
        assert_eq!(d.local_udp, None);
        assert_eq!(d.port, 9001);
        let d = parse_destination("http://[::1]:8080/whip").unwrap();
        assert_eq!(d.host, "::1");
        assert_eq!(d.port, 8080);
        assert!(parse_destination("not a url").is_err());
    }

    #[test]
    fn a_busy_local_udp_port_fails_the_check() {
        let mut s = settings();
        s.stream.server = "srt://0.0.0.0:9000?mode=listener".into();
        let mut host = good();
        host.busy = true;
        let probes = run_probes(&host, &s, Duration::from_millis(500));
        let port = probe(&probes, "port");
        assert!(matches!(&port.result, ProbeResult::Fail(_)));
        assert!(port.result.text().contains("9000"));
        let advice = probe_advice(&probes);
        let row = advice.iter().find(|a| a.id == "port").unwrap();
        assert_eq!(row.severity, EricSeverity::Blocker);
    }

    #[test]
    fn the_canvas_probe_reuses_the_scene_fix() {
        let fix = EricFix::Source {
            id: 7,
            label: "Select the source".into(),
        };
        let mut host = good();
        host.scene = Some(EricAdvice {
            id: "scene-hidden",
            severity: EricSeverity::Blocker,
            title: "Everything in “Main” is hidden".into(),
            detail: "Click the eye next to a source.".into(),
            fix: fix.clone(),
        });
        let probes = run_probes(&host, &settings(), Duration::from_millis(500));
        let canvas = probe(&probes, "canvas");
        assert!(matches!(&canvas.result, ProbeResult::Fail(_)));
        assert_eq!(canvas.fix, Some(fix.clone()));
        let advice = probe_advice(&probes);
        let row = advice.iter().find(|a| a.id == "canvas").unwrap();
        assert_eq!(row.fix, fix);
    }
}
