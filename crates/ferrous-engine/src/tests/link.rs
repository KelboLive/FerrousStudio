//! Link engine tests.
//!
//! Tests Ferrous Link GPU paths, sync behavior, and encoder trouble handling.

use super::*;
use crate::links::{apply_link_settings, link_fps, link_sender_config};

mod link_gpu_tests {
    use super::*;
    use ferrous_link::gpu_path::GpuPathStatus;

    fn status(state: &'static str) -> GpuPathStatus {
        GpuPathStatus {
            adapter_luid: Some(7),
            state,
            ..Default::default()
        }
    }

    /// A consumer's poll must not downgrade the path for the rest of the session: the engine keeps
    /// its own intent, shows why, and re-asserts the adapter once the request is `GRACE` old.
    #[test]
    fn a_poll_is_a_request_for_pixels_not_the_setting_being_turned_off() {
        let mut watch = LinkGpuWatch::default();
        let t0 = Instant::now();
        // Not cleared: nothing to do.
        assert_eq!(watch.step(true, Some(7), Some(7), t0), None);
        // A poll cleared the preference while the engine still wants it: it is honoured, not undone.
        assert_eq!(watch.step(true, None, Some(7), t0), None);
        assert_eq!(watch.requests, 1);
        // The grace is a minimum, not a poll of the tick: nothing happens in the meantime.
        assert_eq!(
            watch.step(true, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE / 2),
            None
        );
        assert_eq!(watch.requests, 1, "one request, not one per tick");
        // After the grace the engine's own choice is re-asserted once.
        assert_eq!(
            watch.step(true, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE),
            Some(7)
        );
        assert_eq!(watch.rearms, 1);
        assert_eq!(
            watch.step(true, Some(7), Some(7), t0 + LINK_GPU_REQUEST_GRACE),
            None
        );
        assert_eq!(watch.rearms, 1, "and not again while the preference is on");
    }

    /// A poll that got a picture which is already in memory never clears anything, so the engine
    /// never even sees a request.
    #[test]
    fn a_setting_that_is_off_clears_on_its_own_poll_and_is_never_re_asserted() {
        let mut watch = LinkGpuWatch::default();
        let t0 = Instant::now();
        // The engine's intent is off: a cleared preference is not a request and stays cleared.
        assert_eq!(watch.step(false, None, Some(7), t0), None);
        assert_eq!(
            watch.step(false, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE * 2),
            None
        );
        assert_eq!((watch.requests, watch.rearms), (0, 0));
        // The same when the compositor has no adapter to offer.
        assert_eq!(watch.step(true, None, None, t0), None);
        assert_eq!((watch.requests, watch.rearms), (0, 0));
    }

    /// The aggregate: one decoder that gave up is never hidden by another that works.
    #[test]
    fn the_worst_decoder_state_is_what_the_status_shows() {
        let watch = LinkGpuWatch::default();
        let mut on = status("on");
        on.on_gpu = 10;
        on.direct = 10;
        let mut cooling = status("cooling");
        cooling.failures = 2;
        cooling.consecutive_failures = 2;
        cooling.retry_in_ms = 250;
        cooling.last_error = Some("blit failed".into());
        let st = link_gpu_state(true, Some(7), &watch, &[on.clone(), cooling]);
        assert_eq!(st.state, "cooling");
        assert_eq!(st.receivers, 2);
        assert_eq!(st.failures, 2);
        assert_eq!(st.retry_in_ms, 250);
        assert_eq!(st.on_gpu, 10);
        assert_eq!(st.direct, 10);
        assert_eq!(st.last_error.as_deref(), Some("blit failed"));
        // One gave-up decoder outranks everything.
        let st = link_gpu_state(true, Some(7), &watch, &[status("on"), status("gave-up")]);
        assert_eq!(st.state, "gave-up");
        // Wanted, no decoder: nothing is on the GPU to describe.
        let st = link_gpu_state(true, Some(7), &watch, &[]);
        assert_eq!((st.state, st.enabled, st.receivers), ("off", true, 0));
        // Wanted, decoders fine, but a consumer asked: the engine's own view (the preference is
        // cleared while it wants it) is what the shell shows.
        let mut asked = LinkGpuWatch::default();
        asked.step(true, None, Some(7), Instant::now());
        let st = link_gpu_state(true, Some(7), &asked, &[status("off")]);
        assert_eq!(st.state, "cpu-requested");
        let st = link_gpu_state(true, Some(7), &asked, &[status("on")]);
        assert_eq!(st.state, "cpu-requested");
        // The setting off is the only way to see "off" with a healthy decoder.
        let st = link_gpu_state(false, Some(7), &watch, &[status("off")]);
        assert_eq!((st.state, st.enabled), ("off", false));
    }
}

mod link_sync_tests {
    use super::*;

    fn video() -> ferrous_core::VideoSettings {
        ferrous_core::VideoSettings {
            base_width: 320,
            base_height: 180,
            fps: 30,
            ..Default::default()
        }
    }

    fn link_cfg(quality: u8) -> ferrous_core::LinkOutputSettings {
        ferrous_core::LinkOutputSettings {
            enabled: true,
            name: "Engine hot apply".into(),
            codec: ferrous_core::LinkCodec::Jpeg {
                quality,
                full_chroma: false,
            },
            ..Default::default()
        }
    }

    /// One running Link, built exactly the way `sync_links` builds it (same sender config, same
    /// cadence fields) but without the rest of the engine.
    fn running(
        cfg: &ferrous_core::LinkOutputSettings,
        v: &ferrous_core::VideoSettings,
    ) -> ActiveLink {
        let sc = link_sender_config(cfg, v, Path::new("ffmpeg"));
        let sender = Arc::new(ferrous_link::LinkSender::start(sc).expect("sender"));
        ActiveLink {
            cfg: cfg.clone(),
            sender,
            _encoder_lease: None,
            fps: link_fps(cfg, v).max(1),
            canvas_fps: v.fps.max(1),
            last_due: u64::MAX,
            audio_stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn quality(sender: &ferrous_link::LinkSender) -> u8 {
        match sender.config().codec {
            ferrous_core::LinkCodec::Jpeg { quality, .. } => quality,
            other => panic!("expected a JPEG link, got {other:?}"),
        }
    }

    fn frame(seed: u8) -> ferrous_core::VideoFrame {
        let mut d = vec![0u8; 320 * 180 * 4];
        for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[seed, (i % 320) as u8, 200, 255]);
        }
        ferrous_core::VideoFrame::new(320, 180, d)
    }

    /// Push pictures for a while; true once the consumer has seen one.
    fn pump(sender: &ferrous_link::LinkSender, r: &ferrous_link::LinkReceiver, n: usize) -> bool {
        let mut seen = false;
        for i in 0..n {
            sender.push_frame(&frame(i as u8));
            thread::sleep(Duration::from_millis(33));
            seen |= r.latest_frame().is_some();
        }
        seen
    }

    /// The finding's headline: applying a quality change through the engine path leaves the receiver
    /// connected and still showing pictures.
    #[test]
    fn a_quality_only_change_applies_without_a_reconnect() {
        let v = video();
        let cfg = link_cfg(92);
        let mut link = running(&cfg, &v);
        let r = ferrous_link::LinkReceiver::start(
            &format!("127.0.0.1:{}", link.sender.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(
            pump(&link.sender, &r, 30),
            "the receiver never saw a picture"
        );
        assert_eq!(link.sender.stats.clients.load(Ordering::Relaxed), 1);

        let mut next = cfg.clone();
        next.codec = ferrous_core::LinkCodec::Jpeg {
            quality: 60,
            full_chroma: false,
        };
        assert!(
            apply_link_settings(&mut link, &next, &v, Path::new("ffmpeg")).is_none(),
            "a quality change must be hot"
        );
        assert_eq!(
            quality(&link.sender),
            60,
            "the live sender took the new value"
        );
        assert_eq!(link.cfg, next, "the engine's copy follows it");

        assert!(
            pump(&link.sender, &r, 30),
            "the receiver stopped getting pictures after the hot apply"
        );
        assert_eq!(
            r.stats.reconnects.load(Ordering::Relaxed),
            0,
            "a hot apply must not reconnect anyone"
        );
        assert_eq!(
            r.stats.unexpected_disconnects.load(Ordering::Relaxed),
            0,
            "a hot apply is not a dropped session"
        );
        assert_eq!(link.sender.stats.clients.load(Ordering::Relaxed), 1);
    }

    /// A codec or port change is still a rebuild, and a hot field travelling with it is not applied to
    /// the sender that is about to be replaced.
    #[test]
    fn a_codec_or_port_change_still_restarts_and_is_not_half_applied() {
        let v = video();
        let cfg = link_cfg(92);
        let mut link = running(&cfg, &v);

        let mut codec = cfg.clone();
        codec.codec = ferrous_core::LinkCodec::Lossless;
        codec.audio = false;
        assert!(
            apply_link_settings(&mut link, &codec, &v, Path::new("ffmpeg")).is_some(),
            "a codec change is a new session"
        );
        assert_eq!(
            quality(&link.sender),
            92,
            "the audio flag was not leaked in"
        );
        assert!(link.sender.audio_enabled(), "nothing was half-applied");
        assert_eq!(link.cfg, cfg, "the engine's copy did not move");

        let mut port = cfg.clone();
        port.port = 47_999;
        port.codec = ferrous_core::LinkCodec::Jpeg {
            quality: 61,
            full_chroma: false,
        };
        assert!(
            apply_link_settings(&mut link, &port, &v, Path::new("ffmpeg")).is_some(),
            "a port change is a new listener"
        );
        assert_eq!(
            quality(&link.sender),
            92,
            "the quality travelling with the port change was not half-applied"
        );
        assert_eq!(link.cfg, cfg);
    }

    /// The engine-owned fields: the target, the mixer track and the resolved frame rate each restart
    /// the Link, with a reason naming the field.
    #[test]
    fn a_target_track_or_resolved_fps_change_restarts() {
        let mut v = video();
        let cfg = link_cfg(85);

        let mut link = running(&cfg, &v);
        let mut target = cfg.clone();
        target.target = ferrous_core::LinkSourceTarget::Scene {
            name: "Game".into(),
        };
        let reason = apply_link_settings(&mut link, &target, &v, Path::new("ffmpeg"))
            .expect("a target change must restart");
        assert!(reason.contains("target"), "{reason}");

        let mut link = running(&cfg, &v);
        let mut track = cfg.clone();
        track.audio_track = 2;
        let reason = apply_link_settings(&mut link, &track, &v, Path::new("ffmpeg"))
            .expect("a track change must restart");
        assert!(reason.contains("track"), "{reason}");

        // 0 = the canvas rate, so a canvas fps change is a resolved fps change for the sender's Hello
        // and the engine's cadence.
        let mut link = running(&cfg, &v);
        v.fps = 60;
        let reason = apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg"))
            .expect("a resolved fps change must restart");
        assert!(reason.contains("frame rate"), "{reason}");
    }

    /// An unchanged Link is left alone: the diff is empty, so the sender is not restarted and every
    /// receiver stays connected.
    #[test]
    fn an_unchanged_link_is_left_alone() {
        let v = video();
        let cfg = link_cfg(85);
        let mut link = running(&cfg, &v);
        assert!(
            apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg")).is_none(),
            "no settings changed: nothing to do"
        );
        assert_eq!(
            link.sender.stats.clients.load(Ordering::Relaxed),
            0,
            "the test has no receiver; the sender was not restarted either"
        );
        // The sender is still the same one and still takes the same config: the apply above changed
        // nothing, so the next apply is equally a no-op.
        assert!(apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg")).is_none());
        assert_eq!(quality(&link.sender), 85);
    }

    struct SerialSource(Option<u64>);

    impl Source for SerialSource {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn frame_serial(&self) -> Option<u64> {
            self.0
        }
    }

    fn cached_with_serial(serial: Option<u64>) -> CachedSource {
        CachedSource {
            config: SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 4,
                height: 4,
            },
            source: Some(Box::new(SerialSource(serial))),
            capture: None,
            last_attempt: Instant::now(),
            error: None,
            size: (4, 4),
            audio: None,
            audio_applied: None,
            filters: ferrous_render::filters::VideoFilterChain::default(),
            filters_preview: ferrous_render::filters::VideoFilterChain::default(),
            filter_error: None,
            perf: SourcePerf::default(),
            acc: (0.0, 0.0, 0.0, false),
            idle_since: None,
            starting: None,
            shown: None,
            #[cfg(windows)]
            cursor: None,
            frame_serial: None,
            cursor_key: None,
            activity: ferrous_capture::SourceActivity::VISIBLE,
        }
    }

    /// Lever A: a still source asks for one compose, then none until its serial moves. A source that
    /// cannot report a serial is always-changing, so it can never freeze the preview.
    #[test]
    fn an_unchanged_source_stops_asking_for_a_compose() {
        let mut cache = HashMap::new();
        cache.insert(1, cached_with_serial(Some(4)));
        assert!(
            sources_new_picture(&mut cache),
            "the first sighting composes once"
        );
        assert!(
            !sources_new_picture(&mut cache),
            "the same serial is a still picture"
        );
        cache.get_mut(&1).unwrap().source = Some(Box::new(SerialSource(Some(5))));
        assert!(
            sources_new_picture(&mut cache),
            "a new serial resumes composition"
        );
        cache.get_mut(&1).unwrap().source = Some(Box::new(SerialSource(None)));
        assert!(sources_new_picture(&mut cache));
        assert!(
            sources_new_picture(&mut cache),
            "a source that cannot tell is treated as always-changing"
        );
        // Off screen, neither a new picture nor "cannot tell" keeps the scene awake.
        cache.get_mut(&1).unwrap().activity = ferrous_capture::SourceActivity::AUDIO_ONLY;
        assert!(!sources_new_picture(&mut cache));
    }

    /// A 30 fps preview of a 60 fps canvas draws every other frame. Its sources stay on screen
    /// throughout; only a canvas nobody has drawn for a while lets them rest.
    #[test]
    fn a_canvas_drawn_every_other_frame_stays_in_use() {
        let start = Instant::now();
        let mut seen = CanvasSeen::new(start);
        let at = |frame: u64| start + Duration::from_micros(16_667 * frame);
        for frame in 0..240 {
            let drawn = CanvasUse::from_frame(frame % 2 == 0, false);
            let used = seen.frame(at(frame), drawn);
            assert!(used.main, "frame {frame}");
            assert_eq!(used.vertical, frame < 60, "frame {frame}");
        }
        let later = at(240) + CanvasSeen::HOLD;
        assert!(!seen.frame(later, CanvasUse::from_frame(false, false)).main);
        assert!(seen.frame(later, CanvasUse::from_frame(true, false)).main);
    }

    /// A still source with a filter that moves by itself is not a still picture.
    #[test]
    fn a_filter_that_moves_keeps_the_static_gate_off() {
        use ferrous_core::filters::{Filter, VideoFilter};
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let id = scenes.add_item(
            "still",
            SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 8,
                height: 8,
            },
        );
        let mut cache = HashMap::new();
        cache.insert(id, cached_with_serial(Some(0)));
        assert!(!filters_animating(&scenes, &cache));
        let scroll = |speed_x| VideoFilter::Scroll {
            speed_x,
            speed_y: 0.0,
        };
        let set = |scenes: &mut SceneCollection, filter| {
            scenes.scenes[0].items[0].video_filters = vec![Filter::new(filter)];
        };
        set(&mut scenes, scroll(0.0));
        assert!(!filters_animating(&scenes, &cache), "a parked scroll");
        set(&mut scenes, scroll(50.0));
        assert!(filters_animating(&scenes, &cache));
        scenes.scenes[0].items[0].video_filters[0].enabled = false;
        assert!(!filters_animating(&scenes, &cache), "switched off");
        scenes.scenes[0].items[0].video_filters[0].enabled = true;
        cache.get_mut(&id).unwrap().activity = ferrous_capture::SourceActivity::AUDIO_ONLY;
        assert!(!filters_animating(&scenes, &cache), "not on screen");
    }

    /// A show/hide transition animates by time even when the source frame is still, so the gate must
    /// stay off while one runs.
    #[test]
    fn a_visibility_transition_keeps_the_static_gate_off() {
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let id = scenes.add_item(
            "still",
            SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 8,
                height: 8,
            },
        );
        scenes.scenes[0]
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .unwrap()
            .show_transition = Some(ferrous_core::ItemTransition {
            kind: ferrous_core::ItemTransitionKind::Fade,
            ms: 300,
        });
        let mut cache = HashMap::new();
        let mut cached = cached_with_serial(Some(0));
        cached.shown = Some((true, Instant::now()));
        cache.insert(id, cached);
        assert!(presence_animating(&scenes, &cache));
        cache.get_mut(&id).unwrap().shown = Some((true, Instant::now() - Duration::from_secs(1)));
        assert!(!presence_animating(&scenes, &cache));
    }
}

mod link_encoder_trouble_tests {
    use super::*;

    #[test]
    fn an_encoder_is_given_up_on_when_it_stops_twice_in_a_minute() {
        let t = Instant::now();
        let mut f = LinkEncoderFailures::default();
        assert!(!f.note("h264_nvenc", t), "once may be the card being reset");
        assert!(!f.given_up("h264_nvenc"));
        assert!(f.note("h264_nvenc", t + Duration::from_secs(3)));
        assert!(f.given_up("h264_nvenc"));
        assert!(!f.given_up("hevc_nvenc"), "the others still work");
        // It stays that way.
        assert!(f.note("h264_nvenc", t + Duration::from_secs(900)));

        let mut f = LinkEncoderFailures::default();
        f.note("h264_nvenc", t);
        assert!(!f.note("h264_nvenc", t + Duration::from_secs(600)));
    }

    #[test]
    fn a_starved_encoder_is_told_about_once() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let mut w = StarvedWatch::default();
        assert!(!w.step(100, 60, at(0)), "what came before does not count");
        assert!(
            !w.step(170, 60, at(5)),
            "14 a second, but only for five seconds"
        );
        assert!(w.step(240, 60, at(10)));
        assert!(!w.step(310, 60, at(15)), "said already");
        // A session that ended lowers the total; a few missing pictures are not worth a word.
        assert!(!w.step(0, 60, at(1000)));
        assert!(!w.step(10, 60, at(1005)));
        assert!(!w.step(20, 60, at(1010)));
        // And again later.
        assert!(!w.step(90, 60, at(1015)));
        assert!(w.step(160, 60, at(1020)));
    }

    #[test]
    fn the_message_names_the_setting_only_while_it_is_off() {
        assert!(starved_message(false).contains("go first on the graphics card"));
        assert!(!starved_message(true).contains("go first"));
    }
}

mod nv12_plan_tests {
    use super::*;

    #[test]
    fn a_scaled_jpeg_link_plans_jfif_at_the_link_size() {
        let s = plan_nv12_served(
            (1920, 1080),
            false,
            &[],
            &[JpegLinkNeed {
                size: (1280, 720),
                full_chroma: false,
            }],
            true,
        );
        assert_eq!(
            s.plan,
            Nv12Plan::Scaled((1280, 720)),
            "the pass writes the Link's size, so its NV12 is the picture the sender encodes"
        );
        assert!(s.jfif && !s.full_chroma);
        assert_eq!(s.unserved_jpeg, 0);
    }

    #[test]
    fn a_canvas_420_link_is_the_same_plan_as_before() {
        for (canvas, size) in [((1920, 1080), (1920, 1080)), ((1280, 720), (1280, 720))] {
            let s = plan_nv12_served(
                canvas,
                false,
                &[],
                &[JpegLinkNeed {
                    size,
                    full_chroma: false,
                }],
                true,
            );
            assert_eq!(s.plan, Nv12Plan::Canvas);
            assert!(s.jfif, "the common case still takes the GPU YCbCr path");
            assert!(!s.full_chroma);
            assert_eq!(s.unserved_jpeg, 0);
        }
    }

    #[test]
    fn a_444_jpeg_link_gets_full_chroma_but_a_mixed_pair_serves_420() {
        let all_444 = plan_nv12_served(
            (1920, 1080),
            false,
            &[],
            &[JpegLinkNeed {
                size: (1280, 720),
                full_chroma: true,
            }],
            true,
        );
        assert_eq!(all_444.plan, Nv12Plan::Scaled((1280, 720)));
        assert!(all_444.jfif && all_444.full_chroma);

        let mixed = plan_nv12_served(
            (1920, 1080),
            false,
            &[],
            &[
                JpegLinkNeed {
                    size: (1280, 720),
                    full_chroma: true,
                },
                JpegLinkNeed {
                    size: (1280, 720),
                    full_chroma: false,
                },
            ],
            true,
        );
        assert!(
            mixed.jfif && !mixed.full_chroma,
            "one pass cannot be two chroma layouts; the default format is served"
        );
        assert_eq!(
            mixed.unserved_jpeg, 1,
            "the 4:4:4 link keeps its BGRA fallback instead of an upsampled 4:2:0 picture"
        );
    }

    #[test]
    fn a_video_consumer_wins_the_single_pass_over_a_jpeg_link() {
        let s = plan_nv12_served(
            (1920, 1080),
            false,
            &[(1920, 1080)],
            &[JpegLinkNeed {
                size: (1280, 720),
                full_chroma: false,
            }],
            true,
        );
        assert_eq!(s.plan, Nv12Plan::Canvas);
        assert!(
            !s.jfif,
            "one pass, one colour formula: the encoders' NV12 wins"
        );
        assert_eq!(s.unserved_jpeg, 1, "the JPEG link falls back to BGRA");
    }

    #[test]
    fn two_jpeg_links_at_different_sizes_fall_back_rather_than_guessing() {
        let s = plan_nv12_served(
            (1920, 1080),
            false,
            &[],
            &[
                JpegLinkNeed {
                    size: (1280, 720),
                    full_chroma: false,
                },
                JpegLinkNeed {
                    size: (960, 540),
                    full_chroma: false,
                },
            ],
            true,
        );
        assert_eq!(s.plan, Nv12Plan::Off);
        assert!(!s.jfif);
        assert_eq!(s.unserved_jpeg, 2);
    }
}
