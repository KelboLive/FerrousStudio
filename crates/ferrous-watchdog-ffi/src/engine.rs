//! The watchdog state machine: one stats sample in, incidents out.
//!
//! There is no clock, no thread, no I/O and no randomness in here. `now_ms` is the shell's, the
//! series is replayed in order, so the same samples always produce the same incidents, ids and
//! evidence (see `tests::replay_is_deterministic`).
//!
//! Hysteresis is counted in **consecutive samples**, and the shell pushes one sample per second, so
//! `bad_seconds`/`good_seconds` are also seconds. A sample that does not carry a field does not
//! advance that field's streak. `encoder_drops` and `gpu_stalls` are deltas of the engine's totals,
//! converted to a per-minute rate with the sample timestamps, so a slow sample cannot turn one drop
//! into a minute's worth.

use serde_json::{json, Value};

use crate::config::Config;
use crate::sample::Sample;

/// An incident kind. The discriminant is the canonical order the UI and the output use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    LowFps = 0,
    LowBitrate = 1,
    Reconnecting = 2,
    EncoderDrops = 3,
    GpuStalls = 4,
    RenderOverrun = 5,
}

const KIND_COUNT: usize = 6;

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::LowFps => "low_fps",
            Self::LowBitrate => "low_bitrate",
            Self::Reconnecting => "reconnecting",
            Self::EncoderDrops => "encoder_drops",
            Self::GpuStalls => "gpu_stalls",
            Self::RenderOverrun => "render_overrun",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Severity {
    Warn,
    Error,
}

impl Severity {
    fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// The advice is plain language for a streamer, never a command: the watchdog cannot start, stop or
/// reconfigure anything.
const ADVICE_LOW_FPS: &str = "The stream is below its target frame rate. Lower the output resolution or frame rate, close GPU-heavy apps, or use a faster encoder preset.";
const ADVICE_LOW_BITRATE: &str = "The connection cannot carry the configured bitrate. Lower the bitrate in the output settings or choose a closer ingest server.";
const ADVICE_RECONNECTING: &str = "The stream lost its connection and is reconnecting. Check your internet connection and the ingest server.";
const ADVICE_ENCODER_DROPS: &str =
    "The encoder is dropping frames. Lower the bitrate or resolution, or switch to a GPU encoder.";
const ADVICE_GPU_STALLS: &str = "The GPU stalled while rendering. Update the graphics driver and reduce the canvas size, filters or game load.";
const ADVICE_RENDER_OVERRUN: &str = "Compositing takes longer than one frame. Simplify the scene (fewer sources and filters) or lower the output frame rate.";

/// The consecutive bad/good runs of one rule, and when the current bad run began.
#[derive(Clone, Copy, Debug, Default)]
struct Track {
    bad: u32,
    good: u32,
    first_bad_ms: u64,
}

/// A live or just-resolved incident. One per kind at a time: a worse sample updates it instead of
/// adding a second entry, and a resolved kind starts a fresh incident later with the same stable id.
#[derive(Clone, Debug)]
struct Incident {
    kind: Kind,
    severity: Severity,
    started_ms: u64,
    updated_ms: u64,
    resolved_ms: Option<u64>,
    evidence: Value,
    advice: Option<String>,
}

impl Incident {
    fn to_json(&self) -> Value {
        json!({
            "id": self.kind.as_str(),
            "kind": self.kind.as_str(),
            "severity": self.severity.as_str(),
            "started_ms": self.started_ms,
            "updated_ms": self.updated_ms,
            "resolved_ms": self.resolved_ms,
            "evidence": self.evidence,
            "advice": self.advice,
        })
    }
}

struct RuleInput<'a> {
    kind: Kind,
    bad: bool,
    bad_seconds: u32,
    good_seconds: u32,
    severity: Severity,
    evidence: Value,
    advice: &'a str,
}

/// The watchdog. Created once per app (or per stream) and fed samples by the shell.
pub(crate) struct Engine {
    config: Config,
    last_now_ms: Option<u64>,
    /// Accepted samples.
    samples: u64,
    out_of_order: u64,
    duplicates: u64,
    started_total: u64,
    resolved_total: u64,
    last_encoder_drops: Option<u64>,
    last_gpu_stalls: Option<u64>,
    active: [Option<Incident>; KIND_COUNT],
    tracks: [Track; KIND_COUNT],
}

impl Engine {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            config,
            last_now_ms: None,
            samples: 0,
            out_of_order: 0,
            duplicates: 0,
            started_total: 0,
            resolved_total: 0,
            last_encoder_drops: None,
            last_gpu_stalls: None,
            active: Default::default(),
            tracks: Default::default(),
        }
    }

    /// Back to a fresh run, keeping the configuration.
    pub(crate) fn reset(&mut self) {
        *self = Self::new(self.config.clone());
    }

    pub(crate) fn config_json(&self) -> String {
        serde_json::to_string_pretty(&self.config).unwrap_or_default()
    }

    /// The current incidents, for a UI tick that did not push a sample.
    pub(crate) fn active_json(&self) -> Value {
        json!({
            "active": self.active_list(),
            "state": self.state(),
            "warnings": self.warnings(),
        })
    }

    /// Applies one sample and returns what that sample changed.
    pub(crate) fn push(&mut self, s: &Sample) -> Value {
        if let Some(prev) = self.last_now_ms {
            if s.now_ms < prev {
                self.out_of_order += 1;
                return self.result(&[], true);
            }
            if s.now_ms == prev {
                self.duplicates += 1;
                return self.result(&[], true);
            }
        }
        let dt_ms = self.last_now_ms.map_or(0, |prev| s.now_ms - prev);
        self.last_now_ms = Some(s.now_ms);
        self.samples += 1;

        let mut changed = Vec::new();
        if s.output.is_off() {
            // Nothing is being streamed: every symptom is moot and the next run starts clean.
            self.resolve_all(s.now_ms, &mut changed);
            self.clear_streaks();
            self.last_encoder_drops = None;
            self.last_gpu_stalls = None;
        } else if s.output.is_running() {
            self.run(s, dt_ms, &mut changed);
        } else {
            // Starting: no data yet. Keep the streaks clean and baseline the counters so warm-up
            // drops are not charged to the first running second.
            self.clear_streaks();
            self.last_encoder_drops = s.encoder_drops;
            self.last_gpu_stalls = s.gpu_stalls;
        }
        changed.sort_by_key(|i| i.kind as usize);
        self.result(&changed, false)
    }

    fn run(&mut self, s: &Sample, dt_ms: u64, changed: &mut Vec<Incident>) {
        let c = self.config.clone();
        let now = s.now_ms;

        // The baselines move even while reconnecting, so a reconnect does not bank a burst that
        // lands when the stream comes back.
        let drops = take_delta(s.encoder_drops, &mut self.last_encoder_drops);
        let stalls = take_delta(s.gpu_stalls, &mut self.last_gpu_stalls);

        if s.reconnecting == Some(true) {
            // The other signals are meaningless while the connection is down.
            let run = self.tracks[Kind::Reconnecting as usize].bad + 1;
            self.step(
                now,
                RuleInput {
                    kind: Kind::Reconnecting,
                    bad: true,
                    bad_seconds: c.reconnect.bad_seconds,
                    good_seconds: c.reconnect.good_seconds,
                    severity: Severity::Warn,
                    evidence: json!({ "reconnecting": true, "samples": run }),
                    advice: ADVICE_RECONNECTING,
                },
                changed,
            );
            return;
        }
        self.step(
            now,
            RuleInput {
                kind: Kind::Reconnecting,
                bad: false,
                bad_seconds: c.reconnect.bad_seconds,
                good_seconds: c.reconnect.good_seconds,
                severity: Severity::Warn,
                evidence: json!({ "reconnecting": false }),
                advice: ADVICE_RECONNECTING,
            },
            changed,
        );

        if let (Some(fps), Some(target)) = (s.fps, s.target_fps) {
            if target > 0.0 {
                let ratio = fps / target;
                let bad = ratio < c.fps.min_ratio;
                let severity = if ratio <= c.fps.min_ratio * 0.5 {
                    Severity::Error
                } else {
                    Severity::Warn
                };
                self.step(
                    now,
                    RuleInput {
                        kind: Kind::LowFps,
                        bad,
                        bad_seconds: c.fps.bad_seconds,
                        good_seconds: c.fps.good_seconds,
                        severity,
                        evidence: json!({
                            "fps": round(fps, 3),
                            "target_fps": round(target, 3),
                            "ratio": round(ratio, 4),
                            "threshold": c.fps.min_ratio,
                            "samples": self.tracks[Kind::LowFps as usize].bad + 1,
                        }),
                        advice: ADVICE_LOW_FPS,
                    },
                    changed,
                );
            }
        }

        if let (Some(kbps), Some(configured)) = (s.bitrate_kbps, s.configured_kbps) {
            if configured > 0.0 {
                let ratio = kbps / configured;
                let bad = ratio < c.bitrate.min_ratio;
                let severity = if ratio <= c.bitrate.min_ratio * 0.5 {
                    Severity::Error
                } else {
                    Severity::Warn
                };
                self.step(
                    now,
                    RuleInput {
                        kind: Kind::LowBitrate,
                        bad,
                        bad_seconds: c.bitrate.bad_seconds,
                        good_seconds: c.bitrate.good_seconds,
                        severity,
                        evidence: json!({
                            "bitrate_kbps": round(kbps, 1),
                            "configured_kbps": round(configured, 1),
                            "ratio": round(ratio, 4),
                            "threshold": c.bitrate.min_ratio,
                            "samples": self.tracks[Kind::LowBitrate as usize].bad + 1,
                        }),
                        advice: ADVICE_LOW_BITRATE,
                    },
                    changed,
                );
            }
        }

        if let Some(delta) = drops {
            let rate_per_min = if dt_ms > 0 {
                delta as f64 * 60_000.0 / dt_ms as f64
            } else {
                0.0
            };
            let allowed = f64::from(c.encoder_drops.per_minute);
            let bad = rate_per_min > allowed;
            let severity = if rate_per_min > 4.0 * allowed.max(1.0) {
                Severity::Error
            } else {
                Severity::Warn
            };
            self.step(
                now,
                RuleInput {
                    kind: Kind::EncoderDrops,
                    bad,
                    bad_seconds: 1,
                    good_seconds: 1,
                    severity,
                    evidence: json!({
                        "drops": delta,
                        "rate_per_min": round(rate_per_min, 1),
                        "allowed_per_min": c.encoder_drops.per_minute,
                        "total": s.encoder_drops.unwrap_or(0),
                    }),
                    advice: ADVICE_ENCODER_DROPS,
                },
                changed,
            );
        }

        if let Some(delta) = stalls {
            let bad = delta > u64::from(c.gpu_stalls.max);
            self.step(
                now,
                RuleInput {
                    kind: Kind::GpuStalls,
                    bad,
                    bad_seconds: 1,
                    good_seconds: 1,
                    severity: Severity::Error,
                    evidence: json!({
                        "stalls": delta,
                        "allowed": c.gpu_stalls.max,
                        "total": s.gpu_stalls.unwrap_or(0),
                    }),
                    advice: ADVICE_GPU_STALLS,
                },
                changed,
            );
        }

        if let (Some(render), Some(budget)) = (s.render_ms, s.frame_budget_ms) {
            if budget > 0.0 {
                let ratio = render / budget;
                let bad = ratio > c.render_overrun.ratio;
                let severity = if ratio > c.render_overrun.ratio * 2.0 {
                    Severity::Error
                } else {
                    Severity::Warn
                };
                self.step(
                    now,
                    RuleInput {
                        kind: Kind::RenderOverrun,
                        bad,
                        bad_seconds: c.render_overrun.bad_seconds,
                        good_seconds: c.render_overrun.good_seconds,
                        severity,
                        evidence: json!({
                            "render_ms": round(render, 3),
                            "frame_budget_ms": round(budget, 3),
                            "ratio": round(ratio, 4),
                            "threshold": c.render_overrun.ratio,
                            "samples": self.tracks[Kind::RenderOverrun as usize].bad + 1,
                        }),
                        advice: ADVICE_RENDER_OVERRUN,
                    },
                    changed,
                );
            }
        }
    }

    /// One rule, one sample: bad runs count towards `bad_seconds`, good runs towards
    /// `good_seconds`, and an active incident is only ever updated or resolved here.
    fn step(&mut self, now: u64, input: RuleInput<'_>, changed: &mut Vec<Incident>) {
        let idx = input.kind as usize;
        let mut track = self.tracks[idx];
        let advice = self.config.advice.then(|| input.advice.to_string());
        if input.bad {
            track.good = 0;
            if track.bad == 0 {
                track.first_bad_ms = now;
            }
            track.bad = track.bad.saturating_add(1);
            let bad_run = track.bad;
            if let Some(inc) = &mut self.active[idx] {
                let escalated = inc.severity != input.severity;
                inc.severity = input.severity;
                inc.updated_ms = now;
                inc.evidence = input.evidence;
                inc.advice = advice;
                if escalated {
                    changed.push(inc.clone());
                }
            } else if bad_run >= input.bad_seconds {
                let inc = Incident {
                    kind: input.kind,
                    severity: input.severity,
                    started_ms: track.first_bad_ms,
                    updated_ms: now,
                    resolved_ms: None,
                    evidence: input.evidence,
                    advice,
                };
                self.active[idx] = Some(inc.clone());
                self.started_total += 1;
                changed.push(inc);
            }
        } else {
            track.bad = 0;
            track.good = track.good.saturating_add(1);
            if track.good >= input.good_seconds {
                if let Some(mut inc) = self.active[idx].take() {
                    inc.resolved_ms = Some(now);
                    inc.updated_ms = now;
                    self.resolved_total += 1;
                    changed.push(inc);
                }
            }
        }
        self.tracks[idx] = track;
    }

    fn resolve_all(&mut self, now: u64, changed: &mut Vec<Incident>) {
        for slot in &mut self.active {
            if let Some(mut inc) = slot.take() {
                inc.resolved_ms = Some(now);
                inc.updated_ms = now;
                self.resolved_total += 1;
                changed.push(inc);
            }
        }
    }

    fn clear_streaks(&mut self) {
        self.tracks = Default::default();
    }

    fn active_list(&self) -> Vec<Value> {
        self.active
            .iter()
            .flatten()
            .map(Incident::to_json)
            .collect()
    }

    fn warnings(&self) -> Value {
        json!({
            "out_of_order": self.out_of_order,
            "duplicate": self.duplicates,
        })
    }

    /// The opaque `state` member: counters for the shell's own diagnostics (never fed back in).
    fn state(&self) -> Value {
        let active: Vec<&str> = self
            .active
            .iter()
            .flatten()
            .map(|i| i.kind.as_str())
            .collect();
        json!({
            "now_ms": self.last_now_ms,
            "samples": self.samples,
            "started": self.started_total,
            "resolved": self.resolved_total,
            "out_of_order": self.out_of_order,
            "duplicates": self.duplicates,
            "active": active,
        })
    }

    fn result(&self, changed: &[Incident], ignored: bool) -> Value {
        json!({
            "incidents": changed.iter().map(Incident::to_json).collect::<Vec<_>>(),
            "active": self.active_list(),
            "state": self.state(),
            "warnings": self.warnings(),
            "ignored": ignored,
        })
    }
}

/// The delta between two totals. A total that went backwards was reset (the encoder restarted), so
/// the baseline moves and this sample claims nothing: a wrap-around must never look like a burst.
fn take_delta(total: Option<u64>, last: &mut Option<u64>) -> Option<u64> {
    let total = total?;
    let delta = match *last {
        Some(prev) if total >= prev => total - prev,
        Some(_) => 0,
        None => 0,
    };
    *last = Some(total);
    Some(delta)
}

fn round(v: f64, places: i32) -> f64 {
    let p = 10f64.powi(places);
    let r = (v * p).round() / p;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_total_is_a_zero_delta_not_a_wrap() {
        let mut last = Some(1000);
        assert_eq!(take_delta(Some(3), &mut last), Some(0));
        assert_eq!(last, Some(3));
        assert_eq!(take_delta(Some(4), &mut last), Some(1));
        assert_eq!(take_delta(None, &mut last), None);
        assert_eq!(last, Some(4));
    }

    #[test]
    fn rounding_is_stable() {
        assert_eq!(round(0.30000000000000004, 4), 0.3);
        assert_eq!(round(-0.00001, 4), 0.0);
    }
}
