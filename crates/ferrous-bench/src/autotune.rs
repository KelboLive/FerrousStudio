//! First-run / on-demand auto-tune (BEYOND-OBS B12).
//!
//! Encodes a short, representative clip (the same deterministic synthetic scene the
//! recording benchmark uses, or a clip the user picks) with every usable encoder and a
//! small preset matrix, measures encode speed, time to first packet, real-time frame
//! drops and quality against the lossless source (VMAF when FFmpeg has `libvmaf`,
//! otherwise SSIM), then chooses the best setting that keeps real-time headroom.
//!
//! The result is **advisory**. This module never touches live output settings; the
//! caller decides whether to show or apply the returned [`Choice`]. Run it with
//! [`run`], serialise [`AutotuneResult`] with `serde_json`, and show
//! [`AutotuneResult::summary`] to a person.
//!
//! Auto-tune is reproducible: the synthetic source, frame rate, clip length and the
//! candidate matrix are deterministic, and every input is echoed in the JSON. It can be
//! disabled with `AutotuneConfig::enabled = false` or `FERROUS_AUTOTUNE=0`.

use std::fmt::Write as _;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrous_core::{EncoderSettings, RateControl};
use ferrous_encode::catalog::{self, EncoderInfo};
use ferrous_encode::{args, ffmpeg};
use serde::{Deserialize, Serialize};

use crate::compare::{self, Source, Spec};

/// Schema identifier written into the JSON result.
pub const SCHEMA: &str = "ferrous.autotune/1";

/// Where the representative clip comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TuneSource {
    /// Deterministic built-in scene: fine detail plus constant motion.
    #[default]
    Synthetic,
    /// A clip supplied by the user (a gameplay clip is the best evidence).
    Clip(PathBuf),
}

impl TuneSource {
    fn to_compare(&self) -> Source {
        match self {
            TuneSource::Synthetic => Source::Synthetic,
            TuneSource::Clip(p) => Source::Clip(p.clone()),
        }
    }

    fn describe(&self) -> String {
        match self {
            TuneSource::Synthetic => "built-in synthetic scene".into(),
            TuneSource::Clip(p) => p.display().to_string(),
        }
    }
}

/// Everything the auto-tune needs. The defaults are deliberately conservative:
/// 1080p60 for two seconds, 75 s overall, and a 1.2× real-time floor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutotuneConfig {
    /// Turn the whole routine off (the result then says it was disabled).
    pub enabled: bool,
    /// FFmpeg binary; `ffmpeg` on `PATH` by default.
    pub ffmpeg: PathBuf,
    pub width: u32,
    pub height: u32,
    /// The frame rate the live output is expected to run at.
    pub fps: u32,
    /// Length of the representative clip.
    pub clip_secs: f32,
    /// Hard ceiling for the whole run, including encoder probing and the reference.
    pub time_budget_secs: f32,
    /// Ceiling for one candidate encode.
    pub per_trial_timeout_secs: f32,
    /// Required multiple of real time (1.2 = 20% headroom).
    pub headroom: f32,
    /// Quality target when VMAF is available (0–100).
    pub quality_target_vmaf: f32,
    /// Quality target when only SSIM is available, in dB (−10·log10(1−SSIM)).
    pub quality_target_ssim_db: f32,
    /// A faster candidate this close to the best quality is preferred.
    pub quality_tolerance: f32,
    /// Presets tried per encoder (fastest/default/better, in that order).
    pub presets_per_encoder: usize,
    /// Upper bound on timed candidates, so the matrix stays inside the budget.
    pub max_candidates: usize,
    /// Test every hardware path instead of the best one per codec.
    pub all_hardware_paths: bool,
    /// Use VMAF when this FFmpeg has `libvmaf`.
    pub measure_vmaf: bool,
    /// Rate control, quality/bitrate and keyframe/B-frame policy. Encoder and preset
    /// are overwritten per candidate.
    pub base: EncoderSettings,
    pub source: TuneSource,
    /// Re-feed the finalists at real time to measure actual frame drops.
    pub verify_realtime: bool,
    /// Length of that real-time feed.
    pub verify_secs: f32,
}

impl Default for AutotuneConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ffmpeg: PathBuf::from("ffmpeg"),
            width: 1920,
            height: 1080,
            fps: 60,
            clip_secs: 2.0,
            time_budget_secs: 75.0,
            per_trial_timeout_secs: 25.0,
            headroom: 1.2,
            quality_target_vmaf: 93.0,
            quality_target_ssim_db: 23.0,
            quality_tolerance: 1.0,
            presets_per_encoder: 3,
            max_candidates: 16,
            all_hardware_paths: false,
            measure_vmaf: true,
            base: EncoderSettings {
                // Recording-style constant quality; a streaming run can set CBR here.
                quality: 20,
                ..EncoderSettings::recording_default()
            },
            source: TuneSource::Synthetic,
            verify_realtime: true,
            verify_secs: 1.0,
        }
    }
}

impl AutotuneConfig {
    /// Checks the values [`run`] would reject, without running anything.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.width >= 320 && self.height >= 180,
            "clip must be at least 320×180"
        );
        anyhow::ensure!(
            self.width.is_multiple_of(2) && self.height.is_multiple_of(2),
            "clip dimensions must be even"
        );
        anyhow::ensure!(
            (1..=240).contains(&self.fps),
            "frame rate must be between 1 and 240"
        );
        anyhow::ensure!(
            (0.5..=60.0).contains(&self.clip_secs),
            "clip length must be between 0.5 and 60 seconds"
        );
        anyhow::ensure!(
            self.time_budget_secs >= 10.0,
            "time budget must be at least 10 seconds"
        );
        anyhow::ensure!(self.headroom >= 1.0, "headroom must be at least 1.0×");
        anyhow::ensure!(
            (1..=4).contains(&self.presets_per_encoder),
            "presets_per_encoder must be 1–4"
        );
        anyhow::ensure!(self.max_candidates >= 1, "need at least one candidate");
        anyhow::ensure!(self.verify_secs > 0.0, "verify_secs must be positive");
        Ok(())
    }
}

/// Outcome of one candidate encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Failed,
    Timeout,
    Skipped,
}

/// One encoder × preset candidate and its measurements.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CandidateResult {
    pub label: String,
    pub encoder: String,
    pub codec: String,
    pub vendor: String,
    pub preset: String,
    pub settings: EncoderSettings,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub status: Status,
    /// Why the candidate was skipped or failed (when it did).
    pub reason: Option<String>,
    /// Sustained encode rate in frames per second.
    pub achieved_fps: f32,
    /// Sustained rate ÷ target frame rate (1.0 = exactly real time).
    pub speed_x: f32,
    /// Whether `speed_x` clears the configured headroom.
    pub realtime: bool,
    /// Wall-clock time from launch to the first encoded frame, when reported.
    pub first_packet_ms: Option<f32>,
    pub encoded_frames: u32,
    pub expected_frames: u32,
    /// Frames per second the encoder is short of real time (derived, not measured).
    pub estimated_dropped_fps: f32,
    /// Frames not produced within a real-time feed, measured for finalists.
    pub dropped_frames_realtime: Option<u32>,
    /// Detail about the real-time verification, including when it was skipped.
    pub realtime_note: Option<String>,
    pub vmaf: Option<f32>,
    pub ssim: Option<f32>,
    /// Average bitrate of this encode.
    pub measured_bitrate_kbps: Option<f32>,
    pub quality_metric: String,
    pub quality_target: f32,
    /// VMAF, or SSIM in dB when VMAF is unavailable.
    pub quality_value: Option<f32>,
    pub meets_quality: Option<bool>,
    /// Why quality was not measured (too slow, budget exhausted, …).
    pub quality_note: Option<String>,
}

/// The chosen setting plus the evidence behind it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    pub encoder: String,
    pub codec: String,
    pub vendor: String,
    pub preset: String,
    pub rate_control: RateControl,
    pub quality_setting: u32,
    pub quality_metric: String,
    /// VMAF, or SSIM in dB — `None` when quality was not measured (never a fabricated 0.0).
    pub quality_value: Option<f32>,
    pub quality_target: f32,
    pub achieved_fps: f32,
    pub speed_x: f32,
    pub headroom: f32,
    pub first_packet_ms: Option<f32>,
    pub dropped_frames_realtime: Option<u32>,
    pub measured_bitrate_kbps: Option<f32>,
    /// The exact settings a caller could apply after asking the user.
    pub settings: EncoderSettings,
    pub rationale: Vec<String>,
}

/// An encoder that was deliberately not tested.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skipped {
    pub encoder: String,
    pub reason: String,
}

/// Machine and FFmpeg facts recorded with an auto-tune result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostInfo {
    pub os: String,
    pub arch: String,
    pub cpu_threads: usize,
    pub ffmpeg_version: String,
}

/// The complete, reproducible auto-tune result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutotuneResult {
    pub schema: String,
    pub generated_unix_secs: u64,
    pub enabled: bool,
    pub host: HostInfo,
    pub config: AutotuneConfig,
    pub quality_metric: String,
    pub quality_target: f32,
    pub candidates: Vec<CandidateResult>,
    pub skipped: Vec<Skipped>,
    pub chosen: Option<Choice>,
    pub notes: Vec<String>,
    pub runtime_secs: f32,
}

impl AutotuneResult {
    fn empty(config: &AutotuneConfig) -> Self {
        Self {
            schema: SCHEMA.into(),
            generated_unix_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            enabled: config.enabled,
            host: HostInfo {
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                cpu_threads: std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(0),
                ffmpeg_version: String::new(),
            },
            config: config.clone(),
            quality_metric: String::new(),
            quality_target: 0.0,
            candidates: Vec::new(),
            skipped: Vec::new(),
            chosen: None,
            notes: Vec::new(),
            runtime_secs: 0.0,
        }
    }

    /// Pretty JSON for saving, the setup wizard, or a support bundle.
    pub fn to_json_pretty(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// Human-readable evidence: what ran, what won and why.
    pub fn summary(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "Ferrous auto-tune — {}",
            if self.enabled { "enabled" } else { "disabled" }
        );
        let _ = writeln!(
            s,
            "Host: {} {} / {} threads / {}",
            self.host.os,
            self.host.arch,
            self.host.cpu_threads,
            if self.host.ffmpeg_version.is_empty() {
                "FFmpeg not started"
            } else {
                &self.host.ffmpeg_version
            }
        );
        let c = &self.config;
        let _ = writeln!(
            s,
            "Clip: {}×{} @ {} fps, {:.1} s, {}",
            c.width,
            c.height,
            c.fps,
            c.clip_secs,
            c.source.describe()
        );
        if !self.quality_metric.is_empty() {
            let _ = writeln!(
                s,
                "Quality: {} against the lossless source, target {:.1}",
                self.quality_metric, self.quality_target
            );
        }
        let _ = writeln!(
            s,
            "Headroom floor: {:.2}× real time   budget: {:.0} s   runtime: {:.1} s",
            c.headroom, c.time_budget_secs, self.runtime_secs
        );

        if !self.candidates.is_empty() {
            let _ = writeln!(s, "\nCandidates ({}):", self.candidates.len());
            let _ = writeln!(
                s,
                "  {:<28} {:>9} {:>7} {:>10} {:>8}  status",
                "encoder/preset", "speed", "×real", "quality", "bitrate"
            );
            for r in &self.candidates {
                let speed = if r.status == Status::Ok {
                    format!("{:.0} fps", r.achieved_fps)
                } else {
                    "—".into()
                };
                let ratio = if r.status == Status::Ok {
                    format!("{:.2}×", r.speed_x)
                } else {
                    "—".into()
                };
                let quality = match (r.quality_value, r.quality_metric.as_str()) {
                    (Some(q), "VMAF") => format!("VMAF {q:.1}"),
                    (Some(q), _) => format!("{q:.1} dB"),
                    _ => "—".into(),
                };
                let bitrate = r
                    .measured_bitrate_kbps
                    .map(|b| format!("{:.1} Mbps", b / 1000.0))
                    .unwrap_or_else(|| "—".into());
                let status = match r.status {
                    Status::Ok => {
                        let mut t = if r.realtime {
                            "realtime".to_string()
                        } else {
                            "too slow".to_string()
                        };
                        if r.meets_quality == Some(false) {
                            t.push_str(", below target");
                        } else if r.meets_quality.is_none() {
                            t.push_str(", quality n/a");
                        }
                        t
                    }
                    Status::Failed => "failed".into(),
                    Status::Timeout => "timeout".into(),
                    Status::Skipped => "skipped".into(),
                };
                let _ = writeln!(
                    s,
                    "  {:<28} {:>9} {:>7} {:>10} {:>8}  {}{}",
                    r.label,
                    speed,
                    ratio,
                    quality,
                    bitrate,
                    status,
                    r.reason
                        .as_ref()
                        .map(|x| format!(" ({x})"))
                        .unwrap_or_default()
                );
            }
        }

        match &self.chosen {
            Some(ch) => {
                let _ = writeln!(s, "\nChosen: {}", ch.label);
                let _ = writeln!(
                    s,
                    "  {} {} via {}, preset {}",
                    ch.vendor, ch.codec, ch.encoder, ch.preset
                );
                // Only claim met/not-met for a measured quality; an unmeasured one is not "met"
                // just because a 0.0 placeholder would clear a 0.0 target.
                match ch.quality_value {
                    Some(q) => {
                        let _ = writeln!(
                            s,
                            "  {} {} (target {:.1}, {})",
                            ch.quality_metric,
                            q,
                            ch.quality_target,
                            if q >= ch.quality_target {
                                "met"
                            } else {
                                "not met"
                            }
                        );
                    }
                    None => {
                        let _ = writeln!(
                            s,
                            "  {} not measured (target {:.1})",
                            ch.quality_metric, ch.quality_target
                        );
                    }
                }
                let _ = writeln!(
                    s,
                    "  {:.0} fps ({:.2}× real time, floor {:.2}×)",
                    ch.achieved_fps, ch.speed_x, ch.headroom
                );
                if let Some(ms) = ch.first_packet_ms {
                    let _ = writeln!(s, "  first encoded frame: {ms:.0} ms");
                }
                if let Some(d) = ch.dropped_frames_realtime {
                    let _ = writeln!(s, "  real-time feed: {d} dropped frame(s)");
                }
                if let Some(b) = ch.measured_bitrate_kbps {
                    let _ = writeln!(s, "  measured bitrate: {:.2} Mbps", b / 1000.0);
                }
                let _ = writeln!(s, "  why:");
                for line in &ch.rationale {
                    let _ = writeln!(s, "    - {line}");
                }
            }
            None => {
                let _ = writeln!(s, "\nNo setting was chosen.");
            }
        }

        if !self.skipped.is_empty() {
            let _ = writeln!(s, "\nNot tested ({}):", self.skipped.len());
            for r in &self.skipped {
                let _ = writeln!(s, "  {:<24} {}", r.encoder, r.reason);
            }
        }
        if !self.notes.is_empty() {
            let _ = writeln!(s, "\nNotes:");
            for n in &self.notes {
                let _ = writeln!(s, "  - {n}");
            }
        }
        s
    }
}

impl std::fmt::Display for AutotuneResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary())
    }
}

/// Chooses the best candidate index: headroom first, then a quality floor, then
/// the fastest setting within `quality_tolerance` of the best quality.
///
/// When nothing clears the quality target it still returns the best-quality
/// candidate that kept headroom; when nothing keeps headroom it returns the
/// fastest measured setting, so the caller always gets an explanation.
pub fn pick(
    candidates: &[CandidateResult],
    headroom: f32,
    quality_tolerance: f32,
) -> Option<usize> {
    let ok: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.status == Status::Ok && c.achieved_fps > 0.0)
        .map(|(i, _)| i)
        .collect();
    if ok.is_empty() {
        return None;
    }

    let with_headroom: Vec<usize> = ok
        .iter()
        .copied()
        .filter(|&i| candidates[i].quality_value.is_some() && candidates[i].speed_x >= headroom)
        .collect();
    let meets: Vec<usize> = with_headroom
        .iter()
        .copied()
        .filter(|&i| {
            candidates[i]
                .quality_value
                .is_some_and(|q| q >= candidates[i].quality_target)
        })
        .collect();
    let pool = if meets.is_empty() {
        with_headroom
    } else {
        meets
    };
    if pool.is_empty() {
        return ok
            .into_iter()
            .max_by(|&a, &b| candidates[a].speed_x.total_cmp(&candidates[b].speed_x));
    }

    let best = pool.iter().copied().max_by(|&a, &b| {
        let qa = candidates[a].quality_value.unwrap_or(f32::MIN);
        let qb = candidates[b].quality_value.unwrap_or(f32::MIN);
        qa.total_cmp(&qb)
            .then(candidates[a].speed_x.total_cmp(&candidates[b].speed_x))
    })?;
    let floor = candidates[best].quality_value.unwrap_or(0.0) - quality_tolerance;
    pool.iter()
        .copied()
        .filter(|&i| candidates[i].quality_value.unwrap_or(f32::MIN) >= floor)
        .max_by(|&a, &b| candidates[a].speed_x.total_cmp(&candidates[b].speed_x))
        .or(Some(best))
}

/// Builds the explainable [`Choice`] for a candidate returned by [`pick`].
pub fn choice_for(index: usize, candidates: &[CandidateResult], headroom: f32) -> Choice {
    let c = &candidates[index];
    let quality = c.quality_value;
    let target_met = quality.is_some_and(|q| q >= c.quality_target);
    let headroom_met = c.speed_x >= headroom;

    let best_quality = candidates
        .iter()
        .filter(|x| x.status == Status::Ok)
        .filter_map(|x| x.quality_value)
        .fold(f32::MIN, f32::max);
    let fastest = candidates
        .iter()
        .filter(|x| x.status == Status::Ok)
        .map(|x| x.speed_x)
        .fold(f32::MIN, f32::max);

    let mut rationale = Vec::new();
    rationale.push(format!(
        "{} {} ({}) sustained {:.0} fps, {:.2}× the {} fps target.",
        c.vendor, c.codec, c.encoder, c.achieved_fps, c.speed_x, c.target_fps
    ));
    if let Some(ms) = c.first_packet_ms {
        rationale.push(format!("First encoded frame arrived after {ms:.0} ms."));
    }
    match c.dropped_frames_realtime {
        Some(0) => rationale.push(
            "A real-time feed completed without dropping frames.".into(),
        ),
        Some(d) => rationale.push(format!(
            "{d} frame(s) were not produced within the real-time feed; a live output would drop or repeat them."
        )),
        None => {}
    }
    match quality {
        Some(q) => rationale.push(format!(
            "Quality {} {:.1} against the source ({} target {:.1}) — {}.",
            c.quality_metric,
            q,
            c.quality_metric,
            c.quality_target,
            if target_met { "met" } else { "not met" }
        )),
        None => rationale.push(format!(
            "Quality {} was not measured ({} target {:.1}){}.",
            c.quality_metric,
            c.quality_metric,
            c.quality_target,
            c.quality_note
                .as_deref()
                .map(|n| format!(": {n}"))
                .unwrap_or_default()
        )),
    }
    if let Some(b) = c.measured_bitrate_kbps {
        rationale.push(format!(
            "Measured {:.2} Mbps at {} {}.",
            b / 1000.0,
            rate_control_label(c.settings.rate_control),
            c.settings.quality
        ));
    }
    if !headroom_met {
        rationale.push(format!(
            "No candidate cleared the {headroom:.2}× headroom floor, so this is the fastest measured setting; expect frame drops at {} fps.",
            c.target_fps
        ));
    } else if !target_met {
        // Only call it "the best quality that did" when quality was actually measured.
        if quality.is_some() {
            rationale.push(format!(
                "No candidate met the quality target while keeping {headroom:.2}× headroom, so this is the best quality that did."
            ));
        }
    } else if (c.speed_x - fastest).abs() < f32::EPSILON {
        rationale.push("Fastest candidate that met both constraints.".into());
    } else if quality.is_some_and(|q| (q - best_quality).abs() < f32::EPSILON) {
        rationale.push("Highest quality among candidates that met both constraints.".into());
    } else if let Some(q) = quality {
        rationale.push(format!(
            "Within {:.1} of the best measured quality but with more speed headroom, so it is the safer choice for live encoding.",
            best_quality - q
        ));
    }

    Choice {
        label: c.label.clone(),
        encoder: c.encoder.clone(),
        codec: c.codec.clone(),
        vendor: c.vendor.clone(),
        preset: c.preset.clone(),
        rate_control: c.settings.rate_control,
        quality_setting: c.settings.quality,
        quality_metric: c.quality_metric.clone(),
        quality_value: c.quality_value,
        quality_target: c.quality_target,
        achieved_fps: c.achieved_fps,
        speed_x: c.speed_x,
        headroom,
        first_packet_ms: c.first_packet_ms,
        dropped_frames_realtime: c.dropped_frames_realtime,
        measured_bitrate_kbps: c.measured_bitrate_kbps,
        settings: c.settings.clone(),
        rationale,
    }
}

fn rate_control_label(rc: RateControl) -> &'static str {
    match rc {
        RateControl::Cbr => "CBR",
        RateControl::Vbr => "VBR",
        RateControl::Quality => "constant quality",
        RateControl::Cqp => "CQP",
    }
}

/// A phase of a running auto-tune, reported to an [`Observer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Locating FFmpeg and probing which encoders work on this PC.
    Probing,
    /// Preparing the lossless reference clip.
    Preparing,
    /// Timing candidate `done` (0-based) of `total`.
    Encoding {
        done: u32,
        total: u32,
        label: String,
    },
    /// Measuring picture quality for candidate `done` (0-based) of `total`.
    Measuring { done: u32, total: u32 },
    /// Real-time verification of the finalists.
    Verifying,
}

/// Receives progress from [`run_observed`] and can ask it to stop.
///
/// Both methods are called on the thread running the auto-tune. Cancellation is checked between
/// steps, so a stop request takes effect after the encode or measurement in flight (bounded by
/// `per_trial_timeout_secs`); the temporary files are always removed.
pub trait Observer {
    fn progress(&self, progress: Progress);
    /// Return `true` to stop; [`run_observed`] then fails with [`Cancelled`].
    fn cancelled(&self) -> bool {
        false
    }
}

/// The observer [`run`] uses: ignores progress and never cancels.
struct NoObserver;

impl Observer for NoObserver {
    fn progress(&self, _progress: Progress) {}
}

/// The error [`run_observed`] returns when [`Observer::cancelled`] asked it to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("auto-tune was cancelled")
    }
}

impl std::error::Error for Cancelled {}

fn check_cancelled(obs: &dyn Observer) -> anyhow::Result<()> {
    if obs.cancelled() {
        Err(Cancelled.into())
    } else {
        Ok(())
    }
}

/// Runs the auto-tune. Returns an advisory result; it never applies settings.
pub fn run(config: &AutotuneConfig) -> anyhow::Result<AutotuneResult> {
    run_observed(config, &NoObserver)
}

/// Like [`run`], reporting progress and honouring cancellation through `obs`. A cancelled run
/// returns an error that downcasts to [`Cancelled`].
pub fn run_observed(config: &AutotuneConfig, obs: &dyn Observer) -> anyhow::Result<AutotuneResult> {
    let started = Instant::now();
    let mut result = AutotuneResult::empty(config);

    if !config.enabled {
        result
            .notes
            .push("Auto-tune is disabled (config.enabled = false); nothing was run.".into());
        result.runtime_secs = started.elapsed().as_secs_f32();
        return Ok(result);
    }
    if env_disabled() {
        result.enabled = false;
        result
            .notes
            .push("Auto-tune is disabled by FERROUS_AUTOTUNE; nothing was run.".into());
        result.runtime_secs = started.elapsed().as_secs_f32();
        return Ok(result);
    }
    config.validate()?;

    let ffmpeg_path = ffmpeg::locate(&config.ffmpeg.to_string_lossy());
    let dir = std::env::temp_dir().join(format!("ferrous-autotune-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let outcome = run_inner(config, &ffmpeg_path, &dir, &mut result, started, obs);
    let _ = std::fs::remove_dir_all(&dir);
    outcome?;
    result.runtime_secs = started.elapsed().as_secs_f32();
    Ok(result)
}

fn env_disabled() -> bool {
    matches!(
        std::env::var("FERROUS_AUTOTUNE").as_deref(),
        Ok("0") | Ok("false") | Ok("off")
    )
}

fn run_inner(
    cfg: &AutotuneConfig,
    ffmpeg_path: &Path,
    dir: &Path,
    result: &mut AutotuneResult,
    started: Instant,
    obs: &dyn Observer,
) -> anyhow::Result<()> {
    obs.progress(Progress::Probing);
    check_cancelled(obs)?;
    result.host.ffmpeg_version = ffmpeg::version(ffmpeg_path)?;
    let probed = ferrous_encode::probe::probe(ffmpeg_path)?;
    check_cancelled(obs)?;

    // Every catalog encoder that cannot take part gets a reason in the JSON.
    for info in catalog::ENCODERS {
        if let Some((_, why)) = probed.failed.iter().find(|(e, _)| e.name == info.name) {
            result.skipped.push(Skipped {
                encoder: info.name.into(),
                reason: format!("unavailable on this PC: {why}"),
            });
        } else if !probed.working.iter().any(|e| e.name == info.name) {
            result.skipped.push(Skipped {
                encoder: info.name.into(),
                reason: "not provided by this FFmpeg build".into(),
            });
        }
    }

    let use_vmaf = cfg.measure_vmaf && compare::has_vmaf(ffmpeg_path);
    result.quality_metric = if use_vmaf { "VMAF" } else { "SSIM-dB" }.into();
    result.quality_target = quality_target(cfg, &result.quality_metric);

    let mut matrix = build_matrix(&probed.working, cfg);
    result.skipped.append(&mut matrix.skipped);
    result.notes.push(format!(
        "{} working encoder(s), {} candidate(s); {} unavailable/deliberately skipped.",
        probed.working.len(),
        matrix.candidates.len(),
        result.skipped.len()
    ));
    result.notes.push(format!(
        "Quality metric: {} (target {:.1}).",
        result.quality_metric, result.quality_target
    ));
    if !use_vmaf && cfg.measure_vmaf {
        result
            .notes
            .push("This FFmpeg has no libvmaf; falling back to SSIM.".into());
    }

    if matrix.candidates.is_empty() {
        result
            .notes
            .push("No usable encoder was found, so there is nothing to tune.".into());
        return Ok(());
    }

    let spec = Spec {
        width: cfg.width,
        height: cfg.height,
        fps: cfg.fps,
        secs: cfg.clip_secs,
        source: cfg.source.to_compare(),
    };
    obs.progress(Progress::Preparing);
    check_cancelled(obs)?;
    let reference = compare::prepare_reference(ffmpeg_path, &spec, dir)?;
    check_cancelled(obs)?;
    result.notes.push(format!(
        "Reference prepared from {} before timing so it cannot skew the encoders.",
        cfg.source.describe()
    ));
    let expected_frames = (spec.secs * spec.fps as f32).round() as u32;

    // Phase 1: one timed encode per candidate. The files stay on disk for quality.
    let mut files: Vec<Option<PathBuf>> = vec![None; matrix.candidates.len()];
    let total = matrix.candidates.len() as u32;
    for (i, cand) in matrix.candidates.iter_mut().enumerate() {
        check_cancelled(obs)?;
        obs.progress(Progress::Encoding {
            done: i as u32,
            total,
            label: cand.label.clone(),
        });
        let left = budget_left(started, cfg);
        if left < Duration::from_millis(400) {
            cand.reason = Some("time budget exhausted before the encode started".into());
            continue;
        }
        let timeout =
            Duration::from_secs_f32(cfg.per_trial_timeout_secs.min(left.as_secs_f32()).max(0.2));
        let path = dir.join(format!("trial-{i}.mkv"));
        let cmd = encode_command(ffmpeg_path, &spec, &reference, &cand.settings, Some(&path));
        match run_timed(cmd, timeout) {
            Ok(run) => {
                cand.first_packet_ms = first_frame_ms(&run.lines);
                cand.encoded_frames = last_frame_count(&run.lines).unwrap_or(0);
                cand.expected_frames = expected_frames;
                if run.timed_out {
                    cand.status = Status::Timeout;
                    cand.reason = Some(format!(
                        "encode did not finish within {:.1} s",
                        timeout.as_secs_f32()
                    ));
                } else if !run.success {
                    cand.status = Status::Failed;
                    cand.reason = Some(last_stderr_line(&run.stderr));
                } else if let Some(speed) = crate::parse_speed(&run.stderr).or_else(|| {
                    let secs = run.elapsed.as_secs_f32();
                    (secs > 0.0 && cand.encoded_frames > 0)
                        .then_some(cand.encoded_frames as f32 / secs / spec.fps as f32)
                }) {
                    cand.achieved_fps = speed * spec.fps as f32;
                    cand.speed_x = speed;
                    cand.realtime = cand.speed_x >= cfg.headroom;
                    cand.estimated_dropped_fps = (spec.fps as f32 - cand.achieved_fps).max(0.0);
                    cand.status = Status::Ok;
                    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if bytes > 0 {
                        cand.measured_bitrate_kbps =
                            Some(bytes as f32 * 8.0 / spec.secs.max(0.1) / 1000.0);
                    }
                    files[i] = Some(path);
                } else {
                    cand.status = Status::Failed;
                    cand.reason = Some("FFmpeg did not report an encode speed".into());
                }
            }
            Err(e) => {
                cand.status = Status::Failed;
                cand.reason = Some(e.to_string());
            }
        }
    }

    // Phase 2: picture quality, only for candidates that could run live.
    for (i, cand) in matrix.candidates.iter_mut().enumerate() {
        if cand.status != Status::Ok {
            continue;
        }
        check_cancelled(obs)?;
        obs.progress(Progress::Measuring {
            done: i as u32,
            total,
        });
        if cand.speed_x < 1.0 {
            cand.quality_note = Some("not measured: the encode is below real time".into());
            continue;
        }
        let Some(path) = files[i].as_deref() else {
            cand.quality_note = Some("not measured: no encoded file".into());
            continue;
        };
        let left = budget_left(started, cfg);
        if left < Duration::from_millis(700) {
            cand.quality_note = Some("not measured: time budget exhausted".into());
            continue;
        }
        let timeout = Duration::from_secs_f32(left.as_secs_f32().min(20.0));
        let norm = "[0:v]format=yuv420p[d];[1:v]format=yuv420p[r];";
        if let Some(text) = measure_filter(
            ffmpeg_path,
            path,
            &reference,
            &format!("{norm}[d][r]ssim"),
            timeout,
        ) {
            cand.ssim = compare::parse_ssim(&text);
            if cand.ssim.is_none() {
                cand.quality_note = Some("SSIM produced no summary".into());
            }
        } else {
            cand.quality_note = Some("SSIM measurement timed out".into());
        }
        if use_vmaf {
            if let Some(text) = measure_filter(
                ffmpeg_path,
                path,
                &reference,
                &format!("{norm}[d][r]libvmaf=n_threads=4:n_subsample=2"),
                timeout,
            ) {
                cand.vmaf = compare::parse_vmaf(&text);
            }
        }
        cand.quality_metric = result.quality_metric.clone();
        cand.quality_target = result.quality_target;
        cand.quality_value = if use_vmaf {
            cand.vmaf
        } else {
            cand.ssim.map(compare::ssim_db)
        };
        cand.meets_quality = cand.quality_value.map(|q| q >= cand.quality_target);
        let _ = std::fs::remove_file(path);
    }

    // If libvmaf was advertised but never produced a score, fall back cleanly.
    if use_vmaf && !matrix.candidates.iter().any(|c| c.vmaf.is_some()) {
        result.quality_metric = "SSIM-dB".into();
        result.quality_target = quality_target(cfg, &result.quality_metric);
        for c in &mut matrix.candidates {
            c.quality_metric = result.quality_metric.clone();
            c.quality_target = result.quality_target;
            c.quality_value = c.ssim.map(compare::ssim_db);
            c.meets_quality = c.quality_value.map(|q| q >= c.quality_target);
        }
        result
            .notes
            .push("libvmaf was present but returned no score; using SSIM.".into());
    }

    result.candidates = matrix.candidates;
    let chosen = pick(&result.candidates, cfg.headroom, cfg.quality_tolerance);
    if let Some(i) = chosen {
        // Phase 3: real-time feed for the finalists, so "dropped frames" is measured.
        if cfg.verify_realtime
            && budget_left(started, cfg) > Duration::from_secs_f32(cfg.verify_secs + 2.0)
        {
            check_cancelled(obs)?;
            obs.progress(Progress::Verifying);
            verify_candidate(
                cfg,
                ffmpeg_path,
                &spec,
                &reference,
                started,
                &mut result.candidates[i],
            );
            if let Some(j) = runner_up(i, &result.candidates) {
                check_cancelled(obs)?;
                verify_candidate(
                    cfg,
                    ffmpeg_path,
                    &spec,
                    &reference,
                    started,
                    &mut result.candidates[j],
                );
            }
        } else if cfg.verify_realtime {
            for c in &mut result.candidates {
                c.realtime_note = Some("real-time verification skipped: time budget".into());
            }
        }
        result.chosen = Some(choice_for(i, &result.candidates, cfg.headroom));
    } else {
        result
            .notes
            .push("No encode completed, so there is no recommendation.".into());
    }
    Ok(())
}

fn quality_target(cfg: &AutotuneConfig, metric: &str) -> f32 {
    if metric == "VMAF" {
        cfg.quality_target_vmaf
    } else {
        cfg.quality_target_ssim_db
    }
}

/// Best-quality real-time candidate other than `chosen`, for verification.
fn runner_up(chosen: usize, candidates: &[CandidateResult]) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(i, c)| {
            *i != chosen && c.status == Status::Ok && c.quality_value.is_some() && c.realtime
        })
        .max_by(|(_, a), (_, b)| {
            a.quality_value
                .unwrap_or(f32::MIN)
                .total_cmp(&b.quality_value.unwrap_or(f32::MIN))
        })
        .map(|(i, _)| i)
}

fn verify_candidate(
    cfg: &AutotuneConfig,
    ffmpeg_path: &Path,
    spec: &Spec,
    reference: &Path,
    started: Instant,
    cand: &mut CandidateResult,
) {
    let left = budget_left(started, cfg);
    if left < Duration::from_secs_f32(cfg.verify_secs + 1.0) {
        cand.realtime_note = Some("real-time verification skipped: time budget".into());
        return;
    }
    let timeout = Duration::from_secs_f32(cfg.verify_secs + 2.0).min(left);
    match verify_realtime(
        ffmpeg_path,
        spec,
        reference,
        &cand.settings,
        cfg.verify_secs,
        timeout,
    ) {
        Ok(Some(dropped)) => {
            cand.dropped_frames_realtime = Some(dropped);
            cand.realtime_note = Some(format!("{:.1} s real-time feed", cfg.verify_secs));
        }
        Ok(None) => {
            cand.realtime_note = Some("real-time feed produced no frames".into());
        }
        Err(e) => {
            cand.realtime_note = Some(format!("real-time verification failed: {e}"));
        }
    }
}

fn budget_left(started: Instant, cfg: &AutotuneConfig) -> Duration {
    Duration::from_secs_f32(cfg.time_budget_secs).saturating_sub(started.elapsed())
}

/// Presets to try, most useful first: default, a faster one, then a better-quality one.
///
/// x264/x265/NVENC/QSV presets get faster as the number goes down. SVT-AV1 and
/// libaom are the opposite (0 is the slowest), so their "faster" index goes up.
fn presets_for(info: &EncoderInfo, max: usize) -> Vec<String> {
    if info.presets.is_empty() {
        return vec![String::new()];
    }
    let n = info.presets.len();
    let default = info
        .presets
        .iter()
        .position(|p| *p == info.default_preset)
        .unwrap_or(n / 2);
    let descending = matches!(info.name, "libsvtav1" | "libaom-av1");
    let faster = if descending {
        (default + 2).min(n - 1)
    } else {
        0
    };
    let better = if descending {
        default.saturating_sub(2)
    } else {
        (default + 2).min(n - 1)
    };
    let mut idx = vec![default];
    if faster != default {
        idx.push(faster);
    }
    if !idx.contains(&better) {
        idx.push(better);
    }
    idx.truncate(max.max(1));
    idx.into_iter()
        .map(|i| info.presets[i].to_string())
        .collect()
}

struct Matrix {
    candidates: Vec<CandidateResult>,
    skipped: Vec<Skipped>,
}

/// Builds a bounded, vendor-aware matrix: the best hardware encoder per codec plus
/// every software encoder, round-robin over presets so each encoder is represented
/// before a second preset is added.
fn build_matrix(working: &[&'static EncoderInfo], cfg: &AutotuneConfig) -> Matrix {
    let mut kept: Vec<&'static EncoderInfo> = Vec::new();
    let mut skipped = Vec::new();
    for info in working {
        if info.name == "libaom-av1" {
            skipped.push(Skipped {
                encoder: info.name.into(),
                reason: "libaom is far too slow for live use; not part of the auto-tune matrix"
                    .into(),
            });
            continue;
        }
        if info.vendor.is_hardware()
            && !cfg.all_hardware_paths
            && kept
                .iter()
                .any(|k| k.vendor.is_hardware() && k.codec == info.codec && k.name != info.name)
        {
            let first = kept
                .iter()
                .find(|k| k.vendor.is_hardware() && k.codec == info.codec)
                .map(|k| k.name)
                .unwrap_or("another encoder");
            skipped.push(Skipped {
                encoder: info.name.into(),
                reason: format!(
                    "same {} hardware codec already covered by {first}; enable all_hardware_paths to test it",
                    info.codec.label()
                ),
            });
            continue;
        }
        kept.push(info);
    }

    // Round-robin: every encoder's default preset, then fastest, then better quality.
    let mut planned: Vec<(&'static EncoderInfo, String)> = Vec::new();
    for round in 0..cfg.presets_per_encoder {
        for info in &kept {
            if let Some(name) = presets_for(info, cfg.presets_per_encoder).get(round) {
                planned.push((info, name.clone()));
            }
        }
    }

    let mut candidates = Vec::new();
    for (i, (info, preset)) in planned.into_iter().enumerate() {
        if i >= cfg.max_candidates {
            let label = if preset.is_empty() {
                info.name.to_string()
            } else {
                format!("{} {}", info.name, preset)
            };
            skipped.push(Skipped {
                encoder: label,
                reason: format!(
                    "not run: candidate cap reached (max_candidates = {})",
                    cfg.max_candidates
                ),
            });
            continue;
        }
        let settings = EncoderSettings {
            encoder: info.name.to_string(),
            preset,
            ..cfg.base.clone()
        };
        candidates.push(candidate_for(info, settings, cfg));
    }
    Matrix {
        candidates,
        skipped,
    }
}

fn candidate_for(
    info: &EncoderInfo,
    settings: EncoderSettings,
    cfg: &AutotuneConfig,
) -> CandidateResult {
    let label = if settings.preset.is_empty() {
        settings.encoder.clone()
    } else {
        format!("{} {}", settings.encoder, settings.preset)
    };
    CandidateResult {
        label,
        encoder: info.name.into(),
        codec: info.codec.label().into(),
        vendor: info.vendor.label().into(),
        preset: settings.preset.clone(),
        settings,
        width: cfg.width,
        height: cfg.height,
        target_fps: cfg.fps,
        status: Status::Skipped,
        reason: None,
        achieved_fps: 0.0,
        speed_x: 0.0,
        realtime: false,
        first_packet_ms: None,
        encoded_frames: 0,
        expected_frames: 0,
        estimated_dropped_fps: 0.0,
        dropped_frames_realtime: None,
        realtime_note: None,
        vmaf: None,
        ssim: None,
        measured_bitrate_kbps: None,
        quality_metric: String::new(),
        quality_target: 0.0,
        quality_value: None,
        meets_quality: None,
        quality_note: None,
    }
}

fn encode_command(
    ffmpeg_path: &Path,
    spec: &Spec,
    reference: &Path,
    settings: &EncoderSettings,
    out: Option<&Path>,
) -> Command {
    let hw = args::hw_upload(&settings.encoder);
    let mut vf = format!("format={}", args::encoder_pix_fmt(&settings.encoder));
    if let Some((_, filter)) = &hw {
        vf.push(',');
        vf.push_str(filter);
    }
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-stats",
        "-stats_period",
        "0.05",
        "-y",
    ]);
    if let Some((global, _)) = &hw {
        cmd.args(global);
    }
    cmd.arg("-i")
        .arg(reference)
        .args(["-an", "-vf", &vf])
        .args(args::video_args(settings, spec.fps, false));
    match out {
        Some(path) => {
            cmd.arg(path);
        }
        None => {
            cmd.args(["-f", "null", "-"]);
        }
    }
    cmd
}

/// Feeds the reference at real time (`-re`) and reports frames not produced in
/// the window. Returns `None` when the run produced no frame at all.
fn verify_realtime(
    ffmpeg_path: &Path,
    spec: &Spec,
    reference: &Path,
    settings: &EncoderSettings,
    secs: f32,
    timeout: Duration,
) -> anyhow::Result<Option<u32>> {
    let hw = args::hw_upload(&settings.encoder);
    let mut vf = format!("format={}", args::encoder_pix_fmt(&settings.encoder));
    if let Some((_, filter)) = &hw {
        vf.push(',');
        vf.push_str(filter);
    }
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-stats",
        "-stats_period",
        "0.05",
    ]);
    if let Some((global, _)) = &hw {
        cmd.args(global);
    }
    cmd.args(["-re", "-i"])
        .arg(reference)
        .args(["-t", &format!("{secs:.3}"), "-an", "-vf", &vf])
        .args(args::video_args(settings, spec.fps, false))
        .args(["-f", "null", "-"]);
    let run = run_timed(cmd, timeout)?;
    let encoded = last_frame_count(&run.lines).unwrap_or(0);
    if encoded == 0 {
        return Ok(None);
    }
    let window = spec.secs.min(secs);
    let expected = (window * spec.fps as f32).round() as u32;
    Ok(Some(expected.saturating_sub(encoded)))
}

fn measure_filter(
    ffmpeg_path: &Path,
    encoded: &Path,
    reference: &Path,
    filter: &str,
    timeout: Duration,
) -> Option<String> {
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-nostats", "-i"])
        .arg(encoded)
        .arg("-i")
        .arg(reference)
        .args(["-lavfi", filter, "-f", "null", "-"]);
    let run = run_timed(cmd, timeout).ok()?;
    (!run.timed_out).then_some(run.stderr)
}

type ProgressLine = (Duration, String);

struct TimedRun {
    stderr: String,
    lines: Vec<ProgressLine>,
    elapsed: Duration,
    timed_out: bool,
    success: bool,
}

/// Runs a command with a wall-clock timeout and timestamps each progress line.
/// FFmpeg separates its stats with `\r`, so the reader splits on both `\r` and `\n`.
fn run_timed(mut cmd: Command, timeout: Duration) -> anyhow::Result<TimedRun> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("child process has no stderr"))?;
    let reader = std::thread::spawn(move || read_progress(stderr, start));

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let lines = reader.join().unwrap_or_default();
    let stderr = lines
        .iter()
        .map(|(_, line)| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(TimedRun {
        stderr,
        lines,
        elapsed: start.elapsed(),
        timed_out,
        success: status.success() && !timed_out,
    })
}

fn read_progress(stderr: impl std::io::Read, start: Instant) -> Vec<ProgressLine> {
    let mut reader = std::io::BufReader::new(stderr);
    let mut lines = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let (separator, used) = {
            let buf = match reader.fill_buf() {
                Ok(buf) => buf,
                Err(_) => break,
            };
            if buf.is_empty() {
                break;
            }
            match buf.iter().position(|b| *b == b'\r' || *b == b'\n') {
                Some(i) => {
                    pending.extend_from_slice(&buf[..i]);
                    (true, i + 1)
                }
                None => {
                    pending.extend_from_slice(buf);
                    (false, buf.len())
                }
            }
        };
        reader.consume(used);
        if separator && !pending.is_empty() {
            lines.push((
                start.elapsed(),
                String::from_utf8_lossy(&pending).trim().to_string(),
            ));
            pending.clear();
        }
    }
    if !pending.is_empty() {
        lines.push((
            start.elapsed(),
            String::from_utf8_lossy(&pending).trim().to_string(),
        ));
    }
    lines
}

fn frame_count(line: &str) -> Option<u32> {
    let rest = line.split("frame=").nth(1)?;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn first_frame_ms(lines: &[ProgressLine]) -> Option<f32> {
    lines.iter().find_map(|(at, line)| {
        (frame_count(line).unwrap_or(0) >= 1).then_some(at.as_secs_f32() * 1000.0)
    })
}

fn last_frame_count(lines: &[ProgressLine]) -> Option<u32> {
    lines.iter().filter_map(|(_, line)| frame_count(line)).max()
}

fn last_stderr_line(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or_else(|| "FFmpeg failed without a message".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_encode::catalog::find;

    fn result(label: &str, speed_x: f32, quality: Option<f32>) -> CandidateResult {
        CandidateResult {
            label: label.into(),
            encoder: "libx264".into(),
            codec: "H.264".into(),
            vendor: "Software (CPU)".into(),
            preset: "veryfast".into(),
            settings: EncoderSettings::default(),
            width: 1920,
            height: 1080,
            target_fps: 60,
            status: Status::Ok,
            reason: None,
            achieved_fps: speed_x * 60.0,
            speed_x,
            realtime: speed_x >= 1.2,
            first_packet_ms: Some(40.0),
            encoded_frames: 120,
            expected_frames: 120,
            estimated_dropped_fps: 0.0,
            dropped_frames_realtime: Some(0),
            realtime_note: None,
            vmaf: quality,
            ssim: Some(0.995),
            measured_bitrate_kbps: Some(8000.0),
            quality_metric: "VMAF".into(),
            quality_target: 93.0,
            quality_value: quality,
            meets_quality: quality.map(|q| q >= 93.0),
            quality_note: None,
        }
    }

    #[test]
    fn parses_progress_and_first_frame() {
        assert_eq!(
            frame_count("frame=   12 fps=0.0 q=20.0 speed=2.0x"),
            Some(12)
        );
        assert_eq!(frame_count("no counter here"), None);
        let lines = vec![
            (Duration::from_millis(10), "frame=    0 fps=0.0".to_string()),
            (
                Duration::from_millis(60),
                "frame=    3 fps=50.0".to_string(),
            ),
            (
                Duration::from_millis(200),
                "frame=   20 fps=100.0".to_string(),
            ),
        ];
        assert_eq!(first_frame_ms(&lines), Some(60.0));
        assert_eq!(last_frame_count(&lines), Some(20));
    }

    #[test]
    fn presets_start_with_default_then_fastest_and_better() {
        assert_eq!(
            presets_for(find("h264_nvenc").unwrap(), 3),
            ["p5", "p1", "p7"]
        );
        assert_eq!(
            presets_for(find("libx264").unwrap(), 3),
            ["veryfast", "ultrafast", "fast"]
        );
        assert_eq!(
            presets_for(find("h264_amf").unwrap(), 3),
            ["quality", "speed"]
        );
        // SVT-AV1 numbers run the other way: higher is faster.
        assert_eq!(presets_for(find("libsvtav1").unwrap(), 3), ["8", "10", "6"]);
        assert_eq!(presets_for(find("hevc_vulkan").unwrap(), 3), [""]);
    }

    #[test]
    fn picks_faster_setting_when_quality_is_close() {
        let r = [
            result("best", 2.0, Some(96.0)),
            result("value", 5.0, Some(95.2)),
            result("too-slow", 1.1, Some(99.0)),
            result("too-soft", 6.0, Some(80.0)),
        ];
        // The within-1.0-point candidate is much faster than the best.
        assert_eq!(pick(&r, 1.2, 1.0), Some(1));
    }

    #[test]
    fn falls_back_when_no_quality_target_is_met() {
        let r = [
            result("a", 3.0, Some(80.0)),
            result("b", 2.0, Some(85.0)),
            result("slow", 1.0, Some(99.0)),
        ];
        assert_eq!(pick(&r, 1.2, 1.0), Some(1));
    }

    #[test]
    fn falls_back_to_fastest_when_nothing_keeps_headroom() {
        let r = [
            result("fast-slow", 0.9, Some(99.0)),
            result("slower", 0.5, Some(80.0)),
        ];
        assert_eq!(pick(&r, 1.2, 1.0), Some(0));
        assert_eq!(pick(&[], 1.2, 1.0), None);
    }

    #[test]
    fn choice_explains_speed_quality_and_bitrate() {
        let r = [result("libx264 veryfast", 4.0, Some(95.0))];
        let c = choice_for(0, &r, 1.2);
        assert_eq!(c.encoder, "libx264");
        assert_eq!(c.quality_value, Some(95.0));
        assert!(c.rationale.iter().any(|line| line.contains("sustained")));
        assert!(c.rationale.iter().any(|line| line.contains("VMAF")));
        assert!(c.rationale.iter().any(|line| line.contains("Mbps")));
        assert_eq!(c.rate_control, RateControl::Cbr);
    }

    #[test]
    fn config_round_trips_through_json() {
        let cfg = AutotuneConfig {
            width: 2560,
            height: 1440,
            source: TuneSource::Clip("clip.mkv".into()),
            ..AutotuneConfig::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: AutotuneConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn disabled_config_does_not_touch_ffmpeg() {
        let cfg = AutotuneConfig {
            enabled: false,
            // Deliberately nonexistent so any attempt to run would fail.
            ffmpeg: PathBuf::from("definitely-not-ffmpeg"),
            ..AutotuneConfig::default()
        };
        let r = run(&cfg).unwrap();
        assert!(!r.enabled);
        assert!(r.chosen.is_none());
        assert!(r.candidates.is_empty());
        assert!(r.notes.iter().any(|n| n.contains("disabled")));
        assert_eq!(r.schema, SCHEMA);
    }

    #[test]
    fn rejects_invalid_config() {
        let cfg = AutotuneConfig {
            width: 100,
            ..AutotuneConfig::default()
        };
        assert!(run(&cfg).is_err());
    }

    struct Recorder {
        seen: std::cell::RefCell<Vec<Progress>>,
        cancel: bool,
    }

    impl Observer for Recorder {
        fn progress(&self, progress: Progress) {
            self.seen.borrow_mut().push(progress);
        }
        fn cancelled(&self) -> bool {
            self.cancel
        }
    }

    #[test]
    fn disabled_run_reports_no_progress() {
        let obs = Recorder {
            seen: Default::default(),
            cancel: false,
        };
        let cfg = AutotuneConfig {
            enabled: false,
            ..AutotuneConfig::default()
        };
        let r = run_observed(&cfg, &obs).unwrap();
        assert!(!r.enabled);
        assert!(obs.seen.borrow().is_empty());
    }

    #[test]
    fn a_cancelled_run_stops_at_the_first_checkpoint_and_says_so() {
        let obs = Recorder {
            seen: Default::default(),
            cancel: true,
        };
        let err = run_observed(&AutotuneConfig::default(), &obs).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some(), "{err:#}");
        assert_eq!(*obs.seen.borrow(), vec![Progress::Probing]);
    }

    /// Optional end-to-end check on a real FFmpeg. Tiny clip, no VMAF, no
    /// real-time feed, a three-candidate matrix.
    #[test]
    #[ignore = "runs the real encoder probe and a short encode; run explicitly"]
    fn real_run_on_this_pc() {
        let cfg = AutotuneConfig {
            width: 320,
            height: 180,
            fps: 30,
            clip_secs: 0.6,
            time_budget_secs: 40.0,
            max_candidates: 3,
            presets_per_encoder: 1,
            measure_vmaf: false,
            verify_realtime: false,
            ..AutotuneConfig::default()
        };
        let r = run(&cfg).unwrap();
        println!("{}", r.summary());
        assert!(!r.candidates.is_empty());
        assert!(r.chosen.is_some());
        let json = r.to_json_pretty().unwrap();
        assert!(json.contains("ferrous.autotune/1"));
    }
}
