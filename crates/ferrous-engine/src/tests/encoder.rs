//! Encoder engine tests.
//!
//! Tests NV12 planning, zero-copy paths, encoder leases, and timing.

use super::*;

mod timing_tests {
    use super::*;

    /// However often the render loop is held up, frame numbers and the clock agree: the picture may
    /// not slip behind the sound.
    #[test]
    fn hitches_do_not_add_up_to_a_lag() {
        let period = Duration::from_secs_f64(1.0 / 60.0);
        let start = Instant::now();
        let (mut next, mut now, mut frame_no) = (start, start, 0u64);
        for hitch in 0..1_000u32 {
            // 2.0 to 4.9 frames late each time.
            now = now.max(next) + period * 2 + period * (hitch % 30) / 10;
            frame_no += skip_missed(&mut next, now, period);
            next += period;
            frame_no += 1;
        }
        let frames = now.duration_since(start).as_secs_f64() / period.as_secs_f64();
        assert!(
            (frames - frame_no as f64).abs() <= 1.0,
            "{frame_no} of {frames:.1}"
        );
    }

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

    /// The environment's request is authoritative: the shell reports a dock closing as
    /// `set_gpu_timestamps(false)`, which must not take the numbers away from a run that asked for
    /// them at startup (the bench, `FERROUS_PERF_LOG`, `FERROUS_GPU_STATS`).
    #[test]
    fn a_dock_closing_cannot_turn_off_timings_the_environment_asked_for() {
        // `is_gpu_timestamps` and the render loop both resolve through this: dock asked (or not)
        // and the startup flag, in either order.
        assert!(timings_wanted(false, true), "forced survives a closed dock");
        assert!(!timings_wanted(false, false));
        assert!(timings_wanted(true, false));
    }
}

mod nv12_plan_tests {
    use super::*;

    /// P1-1: one NV12 pass serves one size. A scaled output is fused when it is the only size the
    /// encoders need; a base-size consumer keeps the canvas pass and the scaled one keeps BGRA.
    #[test]
    fn a_lone_scaled_output_is_fused() {
        let base = (3840, 2160);
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080)], true),
            Nv12Plan::Scaled((1920, 1080))
        );
        // Whatever the size, as long as it is the only one.
        assert_eq!(
            plan_nv12((1920, 1080), false, &[(1600, 900)], true),
            Nv12Plan::Scaled((1600, 900))
        );
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080), (1920, 1080)], true),
            Nv12Plan::Scaled((1920, 1080)),
            "record and stream at the same size share the one pass"
        );
    }

    #[test]
    fn a_canvas_consumer_keeps_the_old_canvas_pass() {
        let base = (3840, 2160);
        // An output at the canvas size needs the canvas's NV12 anyway.
        assert_eq!(
            plan_nv12(base, false, &[(3840, 2160), (1920, 1080)], true),
            Nv12Plan::Canvas
        );
        // A hardware Program Link reads the canvas's NV12.
        assert_eq!(
            plan_nv12(base, true, &[(1920, 1080)], true),
            Nv12Plan::Canvas
        );
        assert_eq!(plan_nv12(base, true, &[], true), Nv12Plan::Canvas);
        assert_eq!(
            plan_nv12(base, false, &[(base.0, base.1)], true),
            Nv12Plan::Canvas
        );
    }

    #[test]
    fn disagreeing_outputs_fall_back_to_bgra_without_a_pass() {
        let base = (3840, 2160);
        // One pass cannot write 1080p and 720p; reading BGRA back *and* converting would be
        // double work, so neither is fused (both keep the old path).
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080), (1280, 720)], true),
            Nv12Plan::Off
        );
        assert_eq!(plan_nv12(base, false, &[], true), Nv12Plan::Off);
    }

    /// `FERROUS_NV12_FUSE=0` is exactly the pre-P1-1 gate: only a canvas-size output takes NV12.
    #[test]
    fn the_ab_switch_restores_the_old_gate() {
        let base = (3840, 2160);
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080)], false),
            Nv12Plan::Off
        );
        assert_eq!(
            plan_nv12(base, false, &[(base.0, base.1)], false),
            Nv12Plan::Canvas
        );
        assert_eq!(
            plan_nv12(base, true, &[(1920, 1080)], false),
            Nv12Plan::Canvas
        );
    }

    /// A2: the vertical target is planned with the program's rule at the vertical canvas (no Link
    /// ever needs its NV12 by fiat), and the size the pass writes is the one the BGRA decision has
    /// to use as well, so the served output and the pass always agree.
    #[test]
    fn the_vertical_target_uses_the_program_rule() {
        let canvas = (1080, 1920);
        // The common case: a vertical record/stream at the vertical canvas size.
        let plan = plan_nv12(canvas, false, &[(1080, 1920)], true);
        assert_eq!(plan, Nv12Plan::Canvas);
        assert_eq!(nv12_served(plan, canvas), canvas);
        // A proportional destination size is fused, so the pass writes that size.
        let plan = plan_nv12(canvas, false, &[(540, 960)], true);
        assert_eq!(plan, Nv12Plan::Scaled((540, 960)));
        assert_eq!(nv12_served(plan, canvas), (540, 960));
        // `FERROUS_NV12_FUSE=0` is the pre-P1-1 gate here too: a canvas-size output keeps the pass
        // (that is the old behaviour), a scaled one does not. The engine also turns the pass off for
        // a transition, which blends both pictures on the CPU.
        assert_eq!(
            plan_nv12(canvas, false, &[(540, 960)], false),
            Nv12Plan::Off
        );
        assert_eq!(
            plan_nv12(canvas, false, &[(1080, 1920)], false),
            Nv12Plan::Canvas
        );
        assert_eq!(
            nv12_served(plan_nv12(canvas, false, &[], true), canvas),
            canvas
        );
    }

    /// The filter the engine passes today: `Auto`, the exact old tap, so an untouched setting
    /// cannot move a pixel (bicubic's SSIM/VMAF trade-off is documented on
    /// `Renderer::set_nv12_filter`).
    #[test]
    fn the_default_output_filter_keeps_the_old_tap() {
        assert_eq!(
            output_scale_filter(&ferrous_core::VideoSettings::default()),
            ferrous_core::ScaleFilter::Auto
        );
    }
}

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
                effort: ferrous_core::EncoderEffort::Auto,
            },
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: 128,
            audio_tracks: vec![0],
        }
    }

    /// M2 stage 3: how many copies of the last picture cover a rebuild's gap.
    #[test]
    fn the_gap_is_covered_with_the_last_picture_up_to_five_seconds() {
        let ms = Duration::from_millis;
        // A rebuild that fits inside one frame period has no gap to fill.
        assert_eq!(frames_to_repeat(ms(10), 60), 0);
        assert_eq!(frames_to_repeat(ms(33), 30), 0);
        // 500 ms at 30 fps is 15 periods since the last picture; the next real frame is the 15th, so 14
        // copies are missing.
        assert_eq!(frames_to_repeat(ms(500), 30), 14);
        assert_eq!(frames_to_repeat(ms(1000), 60), 59);
        // Capped at five seconds of picture, however long the rebuild took.
        assert_eq!(frames_to_repeat(Duration::from_secs(5), 30), 149);
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 30), 150);
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 60), 300);
        // A zero rate does not divide by zero.
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 0), 5);
    }

    /// M2 stage 3: only a failure the rebuild recorded is "caused by the rebuild" (restarts at once and does
    /// not use up the output's attempts); a crash or a disk error keeps M3's backoff and budget.
    #[test]
    fn only_the_rebuilds_own_failure_text_skips_the_backoff() {
        assert!(rebuild_caused(&format!(
            "{REBUILD_FAILURE}: device lost, the encoder session went with it"
        )));
        assert!(rebuild_caused(&format!(
            "{REBUILD_FAILURE} while this output was starting"
        )));
        assert!(!rebuild_caused("FFmpeg exited with exit code: 1"));
        assert!(!rebuild_caused("FFmpeg stopped accepting video"));
        assert!(!rebuild_caused(
            "no space left on device (GPU device rebuilt earlier)"
        ));
        // What the rebuild records classifies as a device failure whatever FFmpeg last printed, and M3
        // calls it recoverable.
        let message = format!("{REBUILD_FAILURE}: device lost, the encoder session went with it");
        assert_eq!(
            ferrous_output::classify_failure(&message),
            ferrous_output::FailureClass::Device
        );
        assert!(ferrous_output::is_recoverable(
            &ferrous_output::OutputFailure {
                class: ferrous_output::FailureClass::Device,
                message,
            }
        ));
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
        assert!(!config.lookahead, "a live stream doesn't look ahead");
    }

    /// P0-6 for the in-process encoder: the group's BGRA slots and the canvas→slot copy are made at
    /// `Config::input` when the encoder attaches, so `input` is the **encoded size**, not the base
    /// canvas. A 1080p stream on a 4K base therefore composes (and copies) at 1080p — measured as
    /// 118 MB of VRAM and 24 MB/frame of copies before this.
    #[test]
    fn a_stream_on_a_4k_canvas_encodes_at_its_output_size() {
        let mut cfg = tiktok(1920, 1080);
        cfg.video.base_width = 3840;
        cfg.video.base_height = 2160;
        let (config, _) = zero_copy_config(&cfg).expect("zero copy applies");
        assert_eq!(
            (config.input, config.output),
            ((1920, 1080), (1920, 1080)),
            "the encoder's slot and the canvas→slot copy are its output size, not the 4K base"
        );
    }

    /// P0-1/P0-2 can only share when both outputs have the same encoding identity. The target
    /// profiles deliberately differ today (a recording gets multipass and B-frame references, a live
    /// stream does not), so a recording does not join a running stream even when the user's encoder
    /// settings are identical. That is D5-correct; making them share is a product decision (align
    /// the profiles, or expose the knobs) and is reported as the remaining P0-1/P0-2 gap.
    #[test]
    fn recording_and_stream_profiles_hash_differently_so_they_do_not_share() {
        use ferrous_render::ferrous_nvenc::share::ConfigHash;

        let stream = tiktok(1920, 1080);
        let mut file = stream.clone();
        file.target = Target::File {
            path: PathBuf::from("probe.mkv"),
            format: ferrous_core::RecordingFormat::Mkv,
        };
        let (s, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        let (f, _) = zero_copy_config(&file).expect("the recording takes the GPU path");
        assert_eq!((s.multipass, s.b_ref), (false, false));
        assert_eq!((f.multipass, f.b_ref), (true, true));
        assert_ne!(
            ConfigHash::of(&s),
            ConfigHash::of(&f),
            "different target profiles must not share a session (D5)"
        );
    }

    /// The effort setting is the user's override of the target profile's latency knobs: `Auto`
    /// keeps the profile, `Quality` forces look-ahead/multipass/B-frame references on, and
    /// `Balanced` forces the measured low-GPU profile on. The difference also separates the
    /// session hashes, so a quality and a balanced output never share one encoder session.
    #[test]
    fn encoder_effort_overrides_the_target_profile_knobs() {
        use ferrous_render::ferrous_nvenc::share::ConfigHash;

        let mut file = tiktok(1920, 1080);
        file.target = Target::File {
            path: PathBuf::from("effort.mkv"),
            format: ferrous_core::RecordingFormat::Mkv,
        };
        file.encoder.effort = ferrous_core::EncoderEffort::Auto;
        let (auto, _) = zero_copy_config(&file).expect("the recording takes the GPU path");
        assert!(
            auto.lookahead && auto.multipass && auto.b_ref,
            "auto on a recording keeps the quality-first profile"
        );

        let mut balanced = file.clone();
        balanced.encoder.effort = ferrous_core::EncoderEffort::Balanced;
        let (low, _) = zero_copy_config(&balanced).expect("the recording takes the GPU path");
        assert!(!low.lookahead && !low.multipass && !low.b_ref);
        assert_eq!(low.bframes, 0, "balanced also removes B-frames");
        assert_ne!(
            ConfigHash::of(&auto),
            ConfigHash::of(&low),
            "a different effort must not share a session"
        );

        let mut stream = tiktok(1920, 1080);
        stream.encoder.effort = ferrous_core::EncoderEffort::Quality;
        let (quality, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        assert!(quality.lookahead && quality.multipass && quality.b_ref);
    }

    /// The target profile is applied at the one place the encoder config is constructed (P2-1):
    /// replay moves to the live-ish profile with its GOP capped at the segment, and every target
    /// reports the identity its settings actually implement.
    #[test]
    fn the_engine_applies_the_target_profile_to_the_encoder_config() {
        use ferrous_render::ferrous_nvenc::TargetProfile;

        let stream = tiktok(1920, 1080);
        let (s, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        assert_eq!(s.profile_label(), TargetProfile::Live.name());

        // A replay buffer in the same session as the stream, but with a long caller GOP: the profile
        // must cut it to the 2 s segment and use the live latency knobs and pool.
        let mut replay = stream.clone();
        replay.encoder.keyframe_interval_secs = 10;
        replay.target = Target::Replay {
            dir: PathBuf::from("."),
            segment_secs: 2,
            count: 6,
        };
        let (r, _) = zero_copy_config(&replay).expect("the replay takes the GPU path");
        assert_eq!(r.profile_label(), TargetProfile::Live.name());
        assert!(!r.lookahead && !r.multipass && !r.b_ref);
        assert_eq!(r.keyframe_interval_frames, r.fps * 2);
        assert_eq!(
            r.input_pool_size(),
            s.input_pool_size(),
            "replay uses the live profile's pool, not a recording's"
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
}

mod encoder_lease_tests {
    use super::*;
    use ferrous_render::ferrous_nvenc::share::{
        AttachOptions, ConfigHash, ConsumerHub, OverflowPolicy,
    };
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    fn config() -> ferrous_render::ferrous_nvenc::Config {
        ferrous_render::ferrous_nvenc::Config {
            codec: ferrous_render::ferrous_nvenc::Codec::H264,
            input: (64, 48),
            output: (64, 48),
            fps: 30,
            rate: ferrous_render::ferrous_nvenc::Rate::Cbr(1000),
            preset: 5,
            keyframe_interval_frames: 30,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
    }

    /// An output's drain thread delivers its queue to the muxer sink, and dropping the lease ends it
    /// without waiting for one more packet: the drain flushes the session, takes what it holds, and
    /// only then detaches (E3), so the last pictures are not refused.
    #[test]
    fn a_lease_detaches_without_waiting_for_a_packet() {
        let config = config();
        let hub = Arc::new(ConsumerHub::new(config.clone(), None));
        let consumer = hub
            .attach(
                &config,
                AttachOptions::new().with_overflow(OverflowPolicy::DropOldest),
            )
            .expect("consumer");
        let attachment = ferrous_render::EncoderAttachment {
            key: ferrous_render::EncoderGroupKey::bgra(64, 48),
            config_hash: ConfigHash::of(&config).raw(),
            stats: Arc::new(ferrous_render::ferrous_nvenc::Stats::default()),
            consumer,
            session_consumers: 1,
            shared: false,
            slot_shared: false,
        };
        let packets = Arc::new(AtomicU64::new(0));
        let seen = packets.clone();
        let sink: DrainSink = Box::new(move |_p| {
            seen.fetch_add(1, Ordering::Relaxed);
            true
        });
        let (stop, done) =
            spawn_packet_drain(attachment, sink, "test".into(), DropWatch::default());
        assert_eq!(hub.consumer_count(), 1);

        let packet = ferrous_render::ferrous_nvenc::Packet {
            data: &[1, 2, 3],
            pts: 0,
            dts: 0,
            keyframe: true,
            taken: Instant::now(),
        };
        assert!(hub.publish(packet));
        let deadline = Instant::now() + Duration::from_secs(2);
        while packets.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            packets.load(Ordering::Relaxed),
            1,
            "the sink got the packet"
        );

        // No further packet is published: the lease alone has to end the consumer.
        drop(EncoderLease {
            kind: EncoderKind::Record,
            stop,
            done: done.clone(),
        });
        while hub.consumer_count() > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        // `done` is the contract the quit path waits on (E8): it is stored last, after the drain
        // flushed and detached, so it must be the thing waited for here. `consumer_count` hits 0
        // inside the detach, a hair before that store.
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(hub.consumer_count(), 0, "the lease detached the consumer");
        assert!(hub.is_closed(), "the last detach closed the session");
        // The flush ran to the end before the detach: a stop path waiting on this flag (E3) is
        // released only after the tail has been delivered.
        assert!(
            done.load(Ordering::Relaxed),
            "the drain reported the flush complete"
        );
    }

    /// E4: the consumer's dropped-packet count is what says a file has holes. The drain must publish
    /// it into the output's stats — live per packet and once the stop protocol ends — so a stop
    /// report built afterwards carries the exact count. A muxer that stalls (the sink blocks on its
    /// first packet) makes the bounded queue refuse the rest; with capacity 2 and nine more packets
    /// published, exactly seven are dropped.
    #[test]
    fn the_drain_publishes_the_consumers_dropped_packets_into_the_stats() {
        let config = config();
        let hub = Arc::new(ConsumerHub::new(config.clone(), None));
        let consumer = hub
            .attach(
                &config,
                AttachOptions::new()
                    .with_queue_capacity(2)
                    .with_overflow(OverflowPolicy::DropNewest),
            )
            .expect("consumer");
        let attachment = ferrous_render::EncoderAttachment {
            key: ferrous_render::EncoderGroupKey::bgra(64, 48),
            config_hash: ConfigHash::of(&config).raw(),
            stats: Arc::new(ferrous_render::ferrous_nvenc::Stats::default()),
            consumer,
            session_consumers: 1,
            shared: false,
            slot_shared: false,
        };
        let stats = Arc::new(ferrous_output::OutputStats::default());
        let watch = DropWatch::default();
        watch.attach(&stats);

        // The sink takes one packet and then blocks, the way a slow disk would. The queue is what
        // has to refuse the packets that arrive meanwhile.
        let (gate_tx, gate_rx) = crossbeam_channel::bounded::<()>(1);
        let (entered_tx, entered_rx) = crossbeam_channel::bounded::<()>(1);
        let mut first = true;
        let sink: DrainSink = Box::new(move |_p| {
            if first {
                first = false;
                let _ = entered_tx.send(());
                let _ = gate_rx.recv();
            }
            true
        });
        let (stop, done) = spawn_packet_drain(attachment, sink, "test".into(), watch.clone());
        let packet = |pts: u64| ferrous_render::ferrous_nvenc::Packet {
            data: &[1, 2, 3],
            pts,
            dts: pts as i64,
            keyframe: pts == 0,
            taken: Instant::now(),
        };
        assert!(hub.publish(packet(0)));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the drain took the first packet and blocked in the sink");
        for pts in 1..=9 {
            assert!(hub.publish(packet(pts)), "the queue must refuse, not close");
        }
        let expected = 7; // capacity 2 holds two; the other seven are the drop
        let _ = gate_tx.send(());
        drop(EncoderLease {
            kind: EncoderKind::Record,
            stop,
            done: done.clone(),
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(done.load(Ordering::Relaxed), "the drain ended");
        assert_eq!(
            stats.packets_dropped.load(Ordering::Relaxed),
            expected,
            "the drain must publish the consumer's count into the output's stats"
        );
        assert_eq!(
            stats.failure(),
            None,
            "a slow muxer that drops packets is not a failure of its own"
        );
    }
}
