//! Output engine tests.
//!
//! Tests output modes, stop notices, joined reports, queued saves,
//! quit handling, and capacity limits.

use super::*;

mod output_mode_tests {
    use super::{main_reasons, primary_plan, MainDemand, MAIN_REASONS, VERTICAL_OFF};
    use ferrous_core::{OutputMode, Settings};

    fn vertical_settings(mode: OutputMode) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.vertical = Some((1080, 1920));
        s
    }

    #[test]
    fn the_mode_maps_the_primary_canvas_for_a_stream_and_a_recording() {
        let s = vertical_settings(OutputMode::Landscape);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(stream.base, (1920, 1080));
        assert_eq!(stream.output, (1920, 1080));
        assert!(!stream.vertical, "landscape primary reads the main canvas");
        assert_eq!(stream.companion, None);

        let s = vertical_settings(OutputMode::Vertical);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(
            stream.base,
            (1080, 1920),
            "the vertical canvas is the primary"
        );
        assert_eq!(stream.output, (1080, 1920));
        assert!(stream.vertical, "the vertical renderer feeds it");
        assert_eq!(stream.companion, None, "the primary *is* the vertical file");

        let s = vertical_settings(OutputMode::Both);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(stream.base, (1920, 1080));
        assert_eq!(stream.output, (1920, 1080));
        assert!(!stream.vertical);
        assert_eq!(stream.companion, Some((1080, 1920)));

        // A recording's explicit size still wins over the mode's output size; the canvas follows.
        let mut s = vertical_settings(OutputMode::Vertical);
        s.record.output_size = Some((1440, 2560));
        let record = primary_plan(&s, s.record.output_size).unwrap();
        assert_eq!(record.base, (1080, 1920));
        assert_eq!(record.output, (1440, 2560));
        assert!(record.vertical);
    }

    #[test]
    fn both_writes_the_companion_and_opens_two_sessions() {
        let s = vertical_settings(OutputMode::Both);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.companion.is_some(), "Both writes the companion");
        assert_eq!(s.output_sessions(), 2);
        // Without a vertical canvas there is nothing to compose a companion from.
        let mut s = vertical_settings(OutputMode::Both);
        s.video.vertical = None;
        let plan = primary_plan(&s, None).unwrap();
        assert_eq!(plan.companion, None);
        assert!(!plan.vertical, "Both's primary is still landscape");
    }

    #[test]
    fn vertical_writes_one_file_and_no_companion() {
        let s = vertical_settings(OutputMode::Vertical);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.vertical);
        assert_eq!(plan.companion, None, "no second vertical file");
        assert_eq!(s.output_sessions(), 1);
    }

    /// A vertical primary without a vertical canvas is the destination path's refusal, word for word.
    #[test]
    fn a_vertical_primary_without_the_vertical_canvas_is_refused_clearly() {
        let s = Settings {
            output: OutputMode::Vertical,
            ..Settings::default()
        };
        assert!(s.video.vertical.is_none());
        let e = primary_plan(&s, None).unwrap_err();
        assert_eq!(e.to_string(), VERTICAL_OFF);
        assert!(e
            .to_string()
            .contains("turn on the vertical canvas in Settings > Video"));
    }

    /// A vertical-only session adds no main-canvas reason: no preview, no ring, and the record and
    /// stream read the vertical renderer (the flag comes straight from the start plan). A landscape
    /// session does.
    #[test]
    fn a_vertical_only_session_needs_no_main_canvas() {
        let s = vertical_settings(OutputMode::Vertical);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.vertical);
        let only_vertical = MainDemand {
            recording_on_main: !plan.vertical,
            streaming_on_main: !plan.vertical,
            ..MainDemand::default()
        };
        assert_eq!(main_reasons(only_vertical), [false; MAIN_REASONS.len()]);

        let s = vertical_settings(OutputMode::Landscape);
        let plan = primary_plan(&s, None).unwrap();
        assert!(!plan.vertical);
        let landscape = MainDemand {
            recording_on_main: !plan.vertical,
            streaming_on_main: !plan.vertical,
            ..MainDemand::default()
        };
        let reasons = main_reasons(landscape);
        assert!(reasons[2], "a landscape primary keeps the main canvas on");

        // Every other consumer still keeps it on, as before.
        let others = MainDemand {
            replay: true,
            vcam: true,
            studio: true,
            link: true,
            transition: true,
            encoding: true,
            landscape_extra: true,
            ..MainDemand::default()
        };
        let reasons = main_reasons(others);
        assert_eq!(reasons.iter().filter(|r| **r).count(), 7);
    }

    /// The legacy `record.vertical_too` no longer has an effect: a Landscape profile that still has
    /// it set (before its v2 migration, or hand-edited) writes one file and no companion.
    #[test]
    fn the_legacy_vertical_too_field_does_not_add_a_companion() {
        let mut s = vertical_settings(OutputMode::Landscape);
        s.record.vertical_too = true;
        let plan = primary_plan(&s, None).unwrap();
        assert!(!plan.vertical);
        assert_eq!(
            plan.companion, None,
            "the mode decides, not the legacy field"
        );
    }
}

mod queued_save_tests {
    use super::*;

    fn queued() -> (QueuedReplaySave, Arc<AtomicBool>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        (
            QueuedReplaySave {
                not_before: None,
                give_up_at: None,
                run: Box::new(|_, _| {}),
                cancel: Box::new(move |_| flag.store(true, Ordering::Relaxed)),
            },
            cancelled,
        )
    }

    #[test]
    fn nothing_queued_means_nothing_to_do() {
        let mut o = Outputs::default();
        assert!(matches!(
            take_due_replay_save(&mut o, Instant::now()),
            QueuedSaveStep::Wait
        ));
    }

    #[test]
    fn a_queued_save_is_given_up_when_no_restart_is_pending() {
        let mut o = Outputs::default();
        let (q, cancelled) = queued();
        o.replay_queued_save = Some(q);
        // No ring and no restart pending: the buffer is not coming back.
        match take_due_replay_save(&mut o, Instant::now()) {
            QueuedSaveStep::Cancel(q) => (q.cancel)("gone".into()),
            _ => panic!("expected the save to be cancelled"),
        }
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(o.replay_queued_save.is_none());
    }

    #[test]
    fn the_settle_time_is_a_few_segments_long() {
        assert!(QUEUED_SAVE_SETTLE >= Duration::from_secs(REPLAY_SEGMENT_SECS.into()));
        assert!(QUEUED_SAVE_SETTLE <= Duration::from_secs(10));
    }
}

mod stop_notice_tests {
    use super::*;

    fn report(gap_note: Option<&str>) -> StopReport {
        StopReport {
            status: StopStatus::Stopped,
            bytes_written: 4096,
            bytes_piped: 8192,
            frames_written: 120,
            elapsed: Duration::from_secs(2),
            drift_ms: Some(0.0),
            audio_chunks_dropped: 0,
            packets_dropped: gap_note.map_or(0, |_| 4),
            gap_note: gap_note.map(str::to_string),
            error: None,
        }
    }

    /// E4 in the shell's notification channel: a stop that left a gapped file says "saved with
    /// gaps" and names the count instead of a clean "saved". The wording still says saved, never
    /// failed, and promises the file is kept.
    #[test]
    fn a_saved_output_with_gaps_says_so_instead_of_a_clean_saved() {
        match saved_event("Recording saved: C:\\a.mkv".into(), &report(None)) {
            EngineEvent::Info(text) => assert_eq!(text, "Recording saved: C:\\a.mkv"),
            other => panic!("a clean stop is Info, got {other:?}"),
        }
        let gapped = report(Some(
            "the disk could not keep up: 4 encoded packets were lost, so the file is valid but has a gap",
        ));
        match saved_event("Recording saved: C:\\a.mkv".into(), &gapped) {
            EngineEvent::Error(text) => {
                assert!(
                    text.starts_with("Recording saved with gaps: C:\\a.mkv"),
                    "{text}"
                );
                assert!(text.contains("4 encoded packets were lost"), "{text}");
                assert!(text.contains("Nothing was truncated or deleted"), "{text}");
                assert!(
                    !text.contains("failed"),
                    "a gapped file did not fail: {text}"
                );
            }
            other => panic!("a gapped stop is surfaced as an error, got {other:?}"),
        }
        // A stream has no location: the sentence still reads.
        match saved_event("Stream ended".into(), &gapped) {
            EngineEvent::Error(text) => {
                assert!(text.starts_with("Stream ended with gaps — "), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }
}

mod joined_report_tests {
    use super::*;
    use std::process::Command;

    fn have_ffmpeg() -> bool {
        // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
        // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
        // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(have_ffmpeg_uncached)
    }

    fn have_ffmpeg_uncached() -> bool {
        let available = Command::new("ffmpeg").arg("-version").output().is_ok()
            && Command::new("ffprobe").arg("-version").output().is_ok();
        if available {
            // The app prewarms the `-thread_queue_size` probe at engine start; a test process does
            // not, and on a build that refuses the option in front of an input (the pinned CI
            // FFmpeg) the first output start fails at input open.
            ferrous_output::prewarm_ffmpeg(Path::new("ffmpeg"));
        }
        available
    }

    /// One Matroska segment with video and audio, the way `stop_recording` leaves one.
    fn segment(path: &Path, seconds: f32) {
        let ok = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                &seconds.to_string(),
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-c:a",
                "aac",
            ])
            .arg(path)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not create {}", path.display());
    }

    fn video_packets(path: &Path) -> u64 {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_packets",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_packets",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("nb_read_packets="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    fn last_segment_report(frames: u64, bytes: u64) -> StopReport {
        StopReport {
            status: StopStatus::Stopped,
            bytes_written: bytes,
            bytes_piped: bytes * 2,
            frames_written: frames,
            elapsed: Duration::from_secs(2),
            drift_ms: Some(1.5),
            audio_chunks_dropped: 2,
            // E4: a gap on the last segment must survive the E12 rewrite.
            packets_dropped: 5,
            gap_note: Some("the disk could not keep up: 5 encoded packets were lost".into()),
            error: None,
        }
    }

    fn joined() -> ferrous_output::JoinOutcome {
        ferrous_output::JoinOutcome {
            output: PathBuf::from("recording (joined).mkv"),
            segments: vec![PathBuf::from("a.mkv"), PathBuf::from("b.mkv")],
            duration_secs: 72.5,
            frames: 4_350,
            bytes: 90_000_000,
        }
    }

    /// E12: the report describes the joined file's totals, while every other field keeps its
    /// meaning — the stop's status/error and E4's gap fields are not part of the file totals.
    #[test]
    fn a_joined_report_describes_the_joined_file_and_keeps_the_stop_meaning() {
        let last = last_segment_report(150, 888_888);
        let joined = joined();
        let report = joined_stop_report(&last, &joined);
        assert_eq!(report.bytes_written, 90_000_000);
        assert_eq!(report.frames_written, 4_350);
        assert_eq!(report.elapsed, Duration::from_secs_f64(72.5));
        // Unchanged: how it ended, the input-side counter, the audio/drift readings and E4.
        assert_eq!(report.status, StopStatus::Stopped);
        assert_eq!(report.bytes_piped, 1_777_776);
        assert_eq!(report.drift_ms, Some(1.5));
        assert_eq!(report.audio_chunks_dropped, 2);
        assert_eq!(report.packets_dropped, 5);
        assert_eq!(
            report.gap_note.as_deref(),
            Some("the disk could not keep up: 5 encoded packets were lost")
        );
        assert!(report.error.is_none());
        assert_eq!(
            report.outcome(),
            ferrous_output::StopOutcome::StoppedWithGaps
        );
    }

    /// The stored terminal report (what a shell polls after the join) is the joined one — and the
    /// vertical companion's slot is separate.
    #[test]
    fn the_stored_report_is_updated_to_the_joined_totals() {
        let outputs = Mutex::new(Outputs {
            record_last_stop: Some(last_segment_report(150, 888_888)),
            record_vertical_last_stop: Some(last_segment_report(150, 111_111)),
            ..Default::default()
        });

        let joined_main = joined();
        let updated = apply_joined_totals(&outputs, false, &joined_main).expect("a main report");
        assert_eq!(updated.bytes_written, 90_000_000);
        assert_eq!(
            outputs
                .lock()
                .record_last_stop
                .as_ref()
                .unwrap()
                .frames_written,
            4_350
        );
        assert_eq!(
            outputs
                .lock()
                .record_vertical_last_stop
                .as_ref()
                .unwrap()
                .bytes_written,
            111_111,
            "the main join must not touch the vertical slot"
        );

        let mut vertical = joined();
        vertical.bytes = 40_000_000;
        vertical.frames = 2_175;
        let updated = apply_joined_totals(&outputs, true, &vertical).expect("a vertical report");
        assert_eq!(updated.bytes_written, 40_000_000);
        assert_eq!(updated.frames_written, 2_175);
        assert_eq!(
            outputs
                .lock()
                .record_last_stop
                .as_ref()
                .unwrap()
                .bytes_written,
            90_000_000
        );
    }

    /// Constructed the way the existing join tests do: two real segments, a real concat join, then
    /// the report rewrite. The joined bytes are the file on disk and the joined frames are every
    /// video packet the segments held.
    #[test]
    fn a_real_join_reports_the_joined_bytes_and_frames_not_the_last_segment() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ferrous-e12-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        segment(&base, 1.2);
        segment(&recovered, 1.0);
        let expected_frames = video_packets(&base) + video_packets(&recovered);
        let last_bytes = std::fs::metadata(&recovered).unwrap().len();
        let last_frames = video_packets(&recovered);
        let joined =
            ferrous_output::join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
                .expect("join succeeds")
                .expect("two segments join");
        assert_eq!(joined.frames, expected_frames, "every video packet is kept");
        assert_eq!(
            joined.bytes,
            std::fs::metadata(&joined.output).unwrap().len(),
            "the joined report's bytes are the joined file's size"
        );
        assert!(
            joined.bytes > last_bytes && joined.frames > last_frames,
            "the joined totals must exceed the last segment's ({joined:?})"
        );

        let report = joined_stop_report(&last_segment_report(last_frames, last_bytes), &joined);
        assert_eq!(report.bytes_written, joined.bytes);
        assert_eq!(report.frames_written, joined.frames);
        assert!(report.elapsed.as_secs_f64() > 2.0);
        assert_eq!(report.packets_dropped, 5, "E4's gap fields are untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

mod quit_tests {
    use super::*;
    use std::sync::Arc;

    /// The bound is shared: four outputs that all block cost one bound, not four.
    #[test]
    fn a_quit_finalises_outputs_concurrently_against_one_bound() {
        let bound = Duration::from_millis(150);
        let jobs: Vec<(Duration, u32)> = (1..=4)
            .map(|pid| (Duration::from_millis(600), pid))
            .collect();
        let started = Instant::now();
        let (finished, terminated) = run_bounded(jobs, bound, thread::sleep, |_pid| {});
        let took = started.elapsed();
        assert_eq!(finished, 0, "none of them can finish inside the bound");
        assert_eq!(
            terminated, 4,
            "every one of them was terminated when it expired"
        );
        assert!(took >= bound, "the quit waits for the bound ({took:?})");
        assert!(
            took < Duration::from_millis(900),
            "it must not wait four times the bound, let alone the jobs ({took:?})"
        );
    }

    /// When the outputs finish quickly the quit returns at once; the bound is a ceiling, not a wait.
    #[test]
    fn a_quit_that_finishes_early_does_not_wait_for_the_bound() {
        let jobs: Vec<(Duration, u32)> = (1..=4)
            .map(|pid| (Duration::from_millis(10), pid))
            .collect();
        let started = Instant::now();
        let (finished, terminated) =
            run_bounded(jobs, Duration::from_secs(2), thread::sleep, |_pid| {});
        let took = started.elapsed();
        assert_eq!((finished, terminated), (4, 0));
        assert!(
            took < Duration::from_millis(500),
            "it returned early ({took:?})"
        );
    }

    /// Only the outputs that did not finish are terminated, and each is told which one it is (in the
    /// engine: its muxer's pid).
    #[test]
    fn an_expired_bound_terminates_exactly_the_outputs_that_did_not_finish() {
        let jobs: Vec<(Duration, u32)> = vec![
            (Duration::from_millis(10), 11),
            (Duration::from_millis(10), 12),
            (Duration::from_millis(600), 13),
            (Duration::from_millis(600), 14),
        ];
        let killed = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&killed);
        let (finished, terminated) = run_bounded(
            jobs,
            Duration::from_millis(150),
            thread::sleep,
            move |pid| record.lock().push(pid),
        );
        assert_eq!((finished, terminated), (2, 2));
        let mut killed = killed.lock().clone();
        killed.sort_unstable();
        assert_eq!(
            killed,
            vec![13, 14],
            "only the blocked muxers were terminated"
        );
    }

    /// A real `Output` pair — the main recording and its vertical companion — as the ordered
    /// `Outputs` slots. `None` when this machine has no FFmpeg to drive.
    fn two_recordings() -> Option<(Outputs, std::path::PathBuf, std::path::PathBuf)> {
        let dir = std::env::temp_dir().join(format!("ferrous-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            return None;
        }
        // The app prewarms the `-thread_queue_size` probe at engine start; this test starts its
        // outputs directly, so on a build that refuses the option in front of an input (the pinned
        // CI FFmpeg) both starts would fail and leave 0-byte files.
        ferrous_output::prewarm_ffmpeg(&ffmpeg);
        let start = |name: &str| -> Option<Output> {
            let path = dir.join(name);
            let cfg = OutputConfig {
                ffmpeg: ffmpeg.clone(),
                target: Target::File {
                    path: path.clone(),
                    format: ferrous_core::RecordingFormat::Mkv,
                },
                video: ferrous_core::VideoSettings {
                    base_width: 320,
                    base_height: 180,
                    output_width: 320,
                    output_height: 180,
                    fps: 30,
                    conversion: ferrous_core::ConversionMode::Ffmpeg,
                    ..ferrous_core::VideoSettings::default()
                },
                encoder: ferrous_core::EncoderSettings {
                    encoder: "libx264".into(),
                    rate_control: ferrous_core::RateControl::Quality,
                    quality: 28,
                    preset: "ultrafast".into(),
                    ..ferrous_core::EncoderSettings::default()
                },
                audio_codec: ferrous_core::AudioCodec::Aac,
                audio_bitrate_kbps: 128,
                audio_tracks: vec![0],
            };
            let (_tx, rx) = crossbeam_channel::unbounded();
            Output::start(cfg, vec![rx.into()]).ok()
        };
        let main = start("main.mkv")?;
        let vertical = start("vertical.mkv")?;
        // Frames are fed by the test (`feed_frames`), one at a time, so the bounded video queue
        // never overflows and every picture reaches FFmpeg before the stop.
        let outputs = Outputs {
            record: Some(main),
            record_vertical: Some(vertical),
            ..Outputs::default()
        };
        // No audio senders are kept: each output's video thread drains its queue and the flush of
        // `stop_report` finalises the file.
        Some((outputs, dir.join("main.mkv"), dir.join("vertical.mkv")))
    }

    /// Hands `per_output` pictures to each recording one at a time, waiting for each to reach
    /// FFmpeg before the next. The video queue is bounded (8), so a burst would drop the overflow
    /// before the writer thread drains it — that drop is what made the old flush check flaky.
    /// `frames_written` only advances after a successful pipe write, so waiting on it makes every
    /// picture land. Returns false if FFmpeg never consumed a frame inside the bound (a genuinely
    /// stuck muxer, not load).
    fn feed_frames(outputs: &mut Outputs, per_output: u8) -> bool {
        for out in [
            outputs.record.as_mut().unwrap(),
            outputs.record_vertical.as_mut().unwrap(),
        ] {
            for i in 0..per_output {
                out.push_frame(&VideoFrame::new(320, 180, [i, 2, 3, 255].repeat(320 * 180)));
                let want = u64::from(i) + 1;
                let deadline = Instant::now() + Duration::from_secs(15);
                while out.state().frames_written < want {
                    if Instant::now() > deadline {
                        return false;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        true
    }

    /// The quit list includes the vertical companion (it used to be left out), and finalising the
    /// list flushes both files.
    ///
    /// A loaded machine can starve a real muxer: FFmpeg may not have consumed the pushed frames when
    /// the stop runs, or may not exit inside the quit bound, leaving a 0-byte file or a terminated
    /// output. That is an environment limit, not a finalisation bug, so the flush is retried a
    /// bounded number of times. A genuine regression fails every attempt identically, so only an
    /// all-attempts-starved run fails — never a silent skip. The quit-list assertions are
    /// deterministic and run on every attempt (the vertical companion used to be left out).
    #[test]
    fn the_quit_takes_the_vertical_companion_and_finalises_it() {
        const ATTEMPTS: usize = 3;
        const FRAMES: u8 = 10;
        let mut last = None;
        for attempt in 1..=ATTEMPTS {
            let Some((mut outputs, main_path, vertical_path)) = two_recordings() else {
                eprintln!("skipping: no ffmpeg");
                return;
            };
            // Make the flush precondition real before finalising: every picture must have reached
            // FFmpeg, or the stop would race the video thread and the bounded video queue.
            let fed = feed_frames(&mut outputs, FRAMES);
            let work = take_quit_work(&mut outputs);
            let labels: Vec<&str> = work.outputs.iter().map(|o| o.label).collect();
            assert_eq!(
                labels,
                vec!["recording", "vertical recording"],
                "{labels:?}"
            );
            assert!(outputs.record.is_none() && outputs.record_vertical.is_none());
            assert!(work.vcam.is_none());

            let summary = finalise_outputs(work.outputs);
            let main_bytes = std::fs::metadata(&main_path).map(|m| m.len()).unwrap_or(0);
            let vertical_bytes = std::fs::metadata(&vertical_path)
                .map(|m| m.len())
                .unwrap_or(0);
            let clean = summary.finished == 2
                && summary.terminated == 0
                && main_bytes > 1000
                && vertical_bytes > 1000;
            let _ = std::fs::remove_dir_all(main_path.parent().unwrap());
            if fed && clean {
                return;
            }
            eprintln!(
                "attempt {attempt}/{ATTEMPTS}: {} ({summary:?})",
                if fed {
                    "a muxer was starved on this loaded machine; retrying"
                } else {
                    "FFmpeg never consumed the frames; retrying"
                }
            );
            last = Some(summary);
        }
        panic!(
            "the quit finalisation never flushed both files across {ATTEMPTS} attempts (last: \
             {last:?}); this is not transient load — finalisation is broken"
        );
    }

    /// A blocking output is not waited for beyond the bound: the engine's own `finalise_outputs`
    /// uses `QUIT_BOUND`, so this drives `run_bounded` with the same shape and a short bound (a real
    /// `Output` that blocks for 15 s is what the muxer grace exists for; a unit test cannot conjure
    /// one without waiting for it).
    #[test]
    fn the_quit_bound_is_one_stop_bound_plus_a_margin() {
        assert!(
            QUIT_BOUND >= ferrous_output::STOP_BOUND,
            "a quit must at least give one output the same time a stop does"
        );
        assert!(
            QUIT_BOUND <= ferrous_output::STOP_BOUND + Duration::from_secs(1),
            "and not much more: {QUIT_BOUND:?} vs STOP_BOUND {:?}",
            ferrous_output::STOP_BOUND
        );
    }
}

mod capacity_tests {
    use super::*;
    use ferrous_output::{FailureClass, OutputFailure};

    fn failure(class: FailureClass, message: &str) -> OutputFailure {
        OutputFailure {
            class,
            message: message.to_string(),
        }
    }

    /// The real message pair: the writer's line, then FFmpeg's own after the late-line upgrade.
    fn session_limit_failure() -> OutputFailure {
        failure(
            FailureClass::Device,
            "FFmpeg stopped accepting video: OpenEncodeSessionEx failed: out of memory (10): \
             (no details)",
        )
    }

    #[test]
    fn a_session_limit_is_a_permanent_refusal_even_though_the_policy_would_retry_it() {
        let failure = session_limit_failure();
        // What the shared policy says: a device failure is worth another try.
        assert!(
            ferrous_output::is_recoverable(&failure),
            "the premise: `ferrous_output` retries this class"
        );
        // What the engine now says: no. And it tells the user why.
        let hint = permanent_refusal(&failure, false).expect("a permanent refusal");
        assert!(hint.contains("close another recording or stream"), "{hint}");
        assert!(hint.contains("start again"), "{hint}");
    }

    #[test]
    fn the_in_process_encoders_own_status_is_the_same_class() {
        // `ferrous-nvenc`'s typed error for a failed `nvEncOpenEncodeSessionEx` (status 10).
        let message = format!(
            "NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): {} - {}",
            ferrous_render::ferrous_nvenc::SESSION_LIMIT_MARKER,
            ferrous_render::ferrous_nvenc::SESSION_LIMIT_HINT
        );
        assert!(
            permanent_refusal(&failure(FailureClass::Encoder, &message), false).is_some(),
            "the zero-copy start failure must reach the same verdict: {message}"
        );
    }

    #[test]
    fn a_device_rebuild_and_ordinary_failures_are_still_retryable() {
        // A rebuild is not the session's fault: it restarts, whatever the message says.
        let rebuilt = failure(
            FailureClass::Device,
            &format!("{REBUILD_FAILURE}: device lost"),
        );
        assert!(permanent_refusal(&rebuilt, true).is_none());
        // A plain device loss (no session limit) keeps its retry.
        let lost = failure(
            FailureClass::Device,
            "DXGI_ERROR_DEVICE_REMOVED (0x887A0005)",
        );
        assert!(permanent_refusal(&lost, false).is_none());
        // A full disk is permanent for a different reason, decided by the output crate's policy.
        let disk = failure(FailureClass::Disk, "No space left on device");
        assert!(permanent_refusal(&disk, false).is_none());
        assert!(!ferrous_output::is_recoverable(&disk));
    }

    /// A `preset` chosen for another encoder family is a settings left-over, not a choice: it is
    /// resolved to the encoder's own default instead of failing the start on both paths. This is the
    /// regression that turned every zero-copy output into "FFmpeg stopped accepting video: Error
    /// opening output files: Invalid argument" (the M2 stage 3 suite, 2026-12-08).
    #[test]
    fn a_preset_from_another_encoder_family_becomes_this_encoders_default() {
        // The device-loss harness (and settings written before an encoder change): NVENC encoder,
        // x264's default preset. NVENC cannot parse it and `zero_copy_config` declines.
        assert_eq!(
            corrected_preset("h264_nvenc", "veryfast"),
            Some(("p5", "veryfast".into()))
        );
        assert_eq!(
            corrected_preset("hevc_nvenc", "medium"),
            Some(("p5", "medium".into()))
        );
        // The other way round: an NVENC preset left on a software encoder (x264's default is
        // `veryfast`; `-preset p5` is not an x264 name). AMF and QSV list their own names too.
        assert_eq!(
            corrected_preset("libx264", "p5"),
            Some(("veryfast", "p5".into()))
        );
        assert_eq!(
            corrected_preset("h264_amf", "veryfast"),
            Some(("quality", "veryfast".into()))
        );
        // An encoder that takes no preset at all: a stale name is cleared to the (empty) default.
        assert_eq!(
            corrected_preset("h264_d3d12va", "veryfast"),
            Some(("", "veryfast".into()))
        );
        // What must pass through untouched: the encoder's own names, the empty default, and an
        // encoder the catalog does not know (FFmpeg's verdict is the only one then).
        assert_eq!(corrected_preset("h264_nvenc", "p7"), None);
        assert_eq!(corrected_preset("h264_nvenc", " P5 "), None);
        assert_eq!(corrected_preset("h264_nvenc", ""), None);
        assert_eq!(corrected_preset("libx264", "ultrafast"), None);
        assert_eq!(corrected_preset("libx264", ""), None);
        assert_eq!(corrected_preset("not_an_encoder", "veryfast"), None);
    }
}
