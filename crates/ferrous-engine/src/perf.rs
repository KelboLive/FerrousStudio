//! The rolling frame-time summary: `FERROUS_PERF_LOG=1` writes one log line every 5 seconds with the
//! frame rate, how long frames took (average, 95th percentile, worst), where the time went, and how
//! long the render thread sat blocked on the GPU. Off by default, so it costs nothing in normal use.
//!
//! The render loop keeps its method *calls*; this module is where the accumulator and the line live.
//! The stage names ([`FRAME_STAGES`]) and the main-canvas demand vocabulary (`MAIN_REASONS`, in
//! `lib.rs`) stay where the render loop and the public API name them.

use std::time::{Duration, Instant};

use ferrous_render::{PipelineCounters, SEGMENTS};

use crate::{FRAME_STAGES, MAIN_REASONS};

/// Rolling frame-time summary for `FERROUS_PERF_LOG=1`: every 5 seconds one log line with the frame
/// rate, how long frames took (average, 95th percentile, worst), where the time went, and how long the
/// render thread sat blocked on the GPU. Off by default, so it costs nothing in normal use.
pub(super) struct PerfLog {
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
    /// The compose submission's segment spans summed over the interval, in the order the marks are
    /// written: copy+restore, read-back copy, NV12 conversion, preview, encoder feed. These are what
    /// `other` used to swallow; `seg_frames` counts the frames that reported one.
    segs: [f32; SEGMENTS],
    seg_frames: u32,
    /// Pipeline work counters summed over the interval (see [`ferrous_render::PipelineCounters`]).
    pipe: PipelineCounters,
    /// Frames in which each kind of consumer needed an NV12 surface (E10).
    nv12_encode: u64,
    nv12_output: u64,
    nv12_preview: u64,
    /// Why the program compositor was asked for CPU BGRA pixels. A frame can have several reasons.
    bgra_reasons: [u64; 6],
    scene_link_composes: u64,
    scene_link_pipeline_blocks: u64,
    /// The app shell's UI-pass GPU time (microseconds) and sample count over the interval.
    ui_us: u64,
    ui_samples: u64,
}

/// The GPU passes whose time the perf log reports.
const GPU_PASSES: [&str; 6] = [
    "main canvas",
    "vertical canvas",
    "compose total",
    "NV12 conversion (main)",
    "NV12 conversion (vertical)",
    "preview pass",
];

impl PerfLog {
    pub(super) fn new() -> Self {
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
            segs: [0.0; SEGMENTS],
            seg_frames: 0,
            pipe: PipelineCounters::default(),
            nv12_encode: 0,
            nv12_output: 0,
            nv12_preview: 0,
            bgra_reasons: [0; 6],
            scene_link_composes: 0,
            scene_link_pipeline_blocks: 0,
            ui_us: 0,
            ui_samples: 0,
        }
    }

    /// Adds the app shell's UI-pass samples for this interval (microseconds, count).
    pub(super) fn ui(&mut self, us: u64, samples: u64) {
        self.ui_us = self.ui_us.saturating_add(us);
        self.ui_samples = self.ui_samples.saturating_add(samples);
    }

    /// D8 / GPU-STRESS: the app's own GPU cost per second, from timestamp deltas only.
    ///
    /// `ui` is the shell's UI pass (reported through `Engine::report_ui_gpu`); the rest come from
    /// the compositors' timestamp pairs. `compose total` brackets the whole compose submission (the
    /// timed passes, the copies and restore passes between them, and the encoder feed), so `other`
    /// is measured work, not a guess: busy = ui + compose-total, and other = the part the named
    /// passes do not cover.
    /// When the device cannot write timestamps on an encoder there is no total, and busy is the sum
    /// of the timed passes with `other` 0.
    ///
    /// `ts pairs` counts the timestamp pairs read in the interval (UI samples included): a number
    /// well below the frame count means reads were dropped, which is an instrument bug, not GPU work.
    fn gpu_busy_line(&self, interval_s: f32) -> String {
        let secs = interval_s.max(1e-6);
        let per_s = |ms_sum: f32| ms_sum / secs;
        let ui = self.ui_us as f32 / 1000.0 / secs;
        let compose = per_s(self.gpu[0].0 + self.gpu[1].0);
        let total = per_s(self.gpu[2].0);
        let convert = per_s(self.gpu[3].0 + self.gpu[4].0);
        let (busy, other) = if self.gpu[2].1 > 0 {
            (ui + total, (total - compose - convert).max(0.0))
        } else {
            (ui + compose + convert, 0.0)
        };
        let pairs: u64 = self.gpu.iter().map(|(_, c)| u64::from(*c)).sum::<u64>() + self.ui_samples;
        // The segment spans split what used to be `other` into work a reader can name. They are
        // summed across both canvases, like `compose total`, so they subtract cleanly from it.
        let seg = |i: usize| self.segs[i] / secs;
        let seg_sum: f32 = (0..SEGMENTS).map(seg).sum();
        let other = if self.seg_frames > 0 {
            (other - seg_sum).max(0.0)
        } else {
            other
        };
        let segs = if self.seg_frames > 0 {
            format!(
                ", copy {:.2}, readback {:.2}, nv12 {:.2}, preview {:.2}, feed {:.2}",
                seg(0),
                seg(1),
                seg(2),
                seg(3),
                seg(4)
            )
        } else {
            String::new()
        };
        format!(
            "| gpu busy {busy:.2} ms/s (ui {ui:.2}, compose {compose:.2}, encode {convert:.2}{segs}, other {other:.2}), ts pairs {pairs} (ui {}) ",
            self.ui_samples
        )
    }

    /// Notes which consumers the NV12 surfaces were made for this frame (E10).
    ///
    /// `encode` is the in-process encoder's own BGRA→NV12 conversion (the ring's video-processor
    /// blit), `output` is the compositor's NV12 pass serving FFmpeg/Link outputs, `preview` is the
    /// same pass serving a JPEG/YUV Link. The line makes a *duplicate* visible: two conversions of
    /// one picture show up as `encode 1, output 1`.
    pub(super) fn nv12_consumers(&mut self, encode: bool, output: bool, preview: bool) {
        self.nv12_encode += u64::from(encode);
        self.nv12_output += u64::from(output);
        self.nv12_preview += u64::from(preview);
    }

    pub(super) fn bgra_consumers(&mut self, reasons: [bool; 6]) {
        for (count, needed) in self.bgra_reasons.iter_mut().zip(reasons) {
            *count += u64::from(needed);
        }
    }

    fn bgra_consumers_line(&self, frames: f32) -> String {
        const NAMES: [&str; 6] = [
            "outputs/camera",
            "hardware Link",
            "lossless Link",
            "unserved JPEG Link",
            "transition",
            "studio fallback",
        ];
        let active: Vec<String> = NAMES
            .iter()
            .zip(self.bgra_reasons)
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| format!("{name} {:.2}", count as f32 / frames.max(1.0)))
            .collect();
        if active.is_empty() {
            " | program BGRA requests: none".into()
        } else {
            format!(" | program BGRA requests/frame: {}", active.join(", "))
        }
    }

    pub(super) fn scene_links(&mut self, composes: usize, blocks_pipeline: bool) {
        self.scene_link_composes += composes as u64;
        self.scene_link_pipeline_blocks += u64::from(blocks_pipeline);
    }

    /// The per-frame consumer breakdown, for the summary line and its test.
    fn nv12_consumers_line(&self, frames: f32) -> String {
        let frames = frames.max(1.0);
        format!(
            " | nv12 consumers/frame: encode {:.2}, output {:.2}, preview {:.2}",
            self.nv12_encode as f32 / frames,
            self.nv12_output as f32 / frames,
            self.nv12_preview as f32 / frames
        )
    }

    /// Pipeline work measured this frame (main and vertical compositors together).
    pub(super) fn pipeline(&mut self, c: PipelineCounters) {
        self.pipe += c;
    }

    /// Notes whether this frame composed the main canvas, and what kept it on.
    pub(super) fn main_canvas(&mut self, rendered: bool, reasons: [bool; MAIN_REASONS.len()]) {
        self.main_frames += u32::from(rendered);
        for (n, on) in self.main_reasons.iter_mut().zip(reasons) {
            *n += u32::from(on);
        }
    }

    /// GPU pass times measured this frame (None where the pass didn't run or can't be timed).
    pub(super) fn gpu_passes(&mut self, times: [Option<f32>; GPU_PASSES.len()]) {
        for (slot, t) in self.gpu.iter_mut().zip(times) {
            if let Some(ms) = t {
                slot.0 += ms;
                slot.1 += 1;
            }
        }
    }

    /// The submission's segment spans for this frame, in milliseconds.
    ///
    /// A segment is only counted on frames that reported one, so a canvas that submits nothing does
    /// not dilute the average.
    pub(super) fn gpu_segments(&mut self, segs: [Option<f32>; SEGMENTS]) {
        if segs.iter().all(Option::is_none) {
            return;
        }
        for (slot, t) in self.segs.iter_mut().zip(segs) {
            if let Some(ms) = t {
                *slot += ms;
            }
        }
        self.seg_frames += 1;
    }

    pub(super) fn frame(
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
        line.push_str(&self.gpu_busy_line(self.since.elapsed().as_secs_f32()));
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
        line.push_str(&format!(" | pipe/frame: {}", self.pipe.summary(n as u64)));
        line.push_str(&self.nv12_consumers_line(n));
        line.push_str(&self.bgra_consumers_line(n));
        line.push_str(&format!(
            " | scene Link composes/frame {:.2}, pipelined readback blocked {:.0}%",
            self.scene_link_composes as f32 / n,
            100.0 * self.scene_link_pipeline_blocks as f32 / n,
        ));
        log::info!("{line}");
        *self = Self::new();
    }
}

#[cfg(test)]
mod perf_log_tests {
    use super::*;

    #[test]
    fn program_bgra_requests_name_the_consumers() {
        let mut p = PerfLog::new();
        p.bgra_consumers([true, false, false, true, false, false]);
        p.bgra_consumers([true, false, false, false, false, false]);
        let line = p.bgra_consumers_line(2.0);
        assert!(line.contains("outputs/camera 1.00"), "{line}");
        assert!(line.contains("unserved JPEG Link 0.50"), "{line}");
        assert!(!line.contains("hardware Link"), "{line}");
    }

    #[test]
    fn scene_link_metrics_count_composes_and_pipeline_blocks_separately() {
        let mut p = PerfLog::new();
        p.scene_links(2, true);
        p.scene_links(0, false);
        assert_eq!(p.scene_link_composes, 2);
        assert_eq!(p.scene_link_pipeline_blocks, 1);
    }

    #[test]
    fn perf_log_summarises_without_panicking() {
        let mut p = PerfLog::new();
        p.since = Instant::now() - Duration::from_secs(6);
        p.gpu_passes([Some(1.5), None, Some(1.6), Some(0.25), None, Some(0.1)]);
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert!(
            p.work.is_empty(),
            "a summary was written and the window reset"
        );
        assert_eq!(p.gpu[0].1, 0, "the window reset, timings included");
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert_eq!(p.work.len(), 1);
    }

    /// D8: `gpu busy` is the app's own measured cost per second, from timestamp deltas only. The
    /// named buckets account for the timed passes; `other` is the rest of the submission (copies,
    /// restore passes), measured by the encoder pair, not estimated. `ts pairs` makes a dropped
    /// read visible.
    #[test]
    fn gpu_busy_is_the_measured_cost_per_second() {
        let mut p = PerfLog::new();
        // Ten frames of one second: 2 ms main canvas, 1 ms vertical, 4 ms for each whole
        // submission, 0.5 ms of NV12 conversion, and 2 ms of UI pass.
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), Some(1.0), Some(4.0), Some(0.5), None, None]);
            p.ui(2000, 1);
        }
        let line = p.gpu_busy_line(1.0);
        assert!(line.contains("gpu busy 60.00 ms/s"), "{line}");
        assert!(line.contains("ui 20.00"), "{line}");
        assert!(line.contains("compose 30.00"), "{line}");
        assert!(line.contains("encode 5.00"), "{line}");
        // 40 ms of submission - 30 compose - 5 convert = 5 ms of untimed submission work.
        assert!(line.contains("other 5.00"), "{line}");
        assert!(line.contains("ts pairs 50 (ui 10)"), "{line}");
    }

    /// The segment spans name the work `other` used to swallow, and are subtracted from it: what is
    /// left is the part no mark covers.
    #[test]
    fn gpu_segments_split_other_into_named_spans() {
        let mut p = PerfLog::new();
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), Some(1.0), Some(4.0), Some(0.5), None, None]);
            // copy+restore, read-back, NV12, preview, feed: 0.05 ms each, 0.25 ms per submission.
            p.gpu_segments([Some(0.05); SEGMENTS]);
            p.ui(2000, 1);
        }
        let line = p.gpu_busy_line(1.0);
        for (name, want) in [
            ("copy", "0.50"),
            ("readback", "0.50"),
            ("nv12", "0.50"),
            ("preview", "0.50"),
            ("feed", "0.50"),
        ] {
            assert!(
                line.contains(&format!("{name} {want}")),
                "{name} missing from: {line}"
            );
        }
        // 40 ms/s of submission - 30 compose - 5 convert = 5 ms unnamed; the spans take 2.5 of it.
        assert!(line.contains("other 2.50"), "{line}");
    }

    /// Without the encoder feature there is no submission total: busy is the sum of the timed
    /// passes, and `other` is 0 rather than a fabricated number.
    #[test]
    fn gpu_busy_falls_back_to_the_timed_passes() {
        let mut p = PerfLog::new();
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), None, None, Some(0.5), None, None]);
        }
        let line = p.gpu_busy_line(1.0);
        assert!(line.contains("gpu busy 25.00 ms/s"), "{line}");
        assert!(line.contains("other 0.00"), "{line}");
    }

    /// E10's counter: the line says which consumers an NV12 surface was made for, so two
    /// conversions of one picture read as `encode 1.00, output 1.00`.
    #[test]
    fn the_nv12_consumer_line_names_each_consumer() {
        let mut p = PerfLog::new();
        // Two frames: the encoder alone, then the encoder and an output at once (the duplicate).
        p.nv12_consumers(true, false, false);
        p.nv12_consumers(true, true, false);
        let line = p.nv12_consumers_line(2.0);
        assert!(line.contains("encode 1.00"), "{line}");
        assert!(line.contains("output 0.50"), "{line}");
        assert!(line.contains("preview 0.00"), "{line}");
        // A frame with no consumers does not move any of them.
        p.nv12_consumers(false, false, false);
        assert!(p.nv12_consumers_line(3.0).contains("encode 0.67"));
    }
}
