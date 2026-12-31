//! Scene engine tests.
//!
//! Tests scene synchronization, idle behavior, source lifecycle,
//! ring gating, and scene swaps.

use super::*;

mod program_ring_gate_tests {
    use super::{
        preview_tick_due, ring_frame, ring_is_the_only_main_reason, RingFrame, RingInputs,
        MAIN_REASONS, MAIN_REASON_RING,
    };

    fn only(index: usize) -> [bool; MAIN_REASONS.len()] {
        let mut reasons = [false; MAIN_REASONS.len()];
        reasons[index] = true;
        reasons
    }

    /// A requested, live ring on a 60 Hz loop with the given rate, alone on the canvas.
    fn loop_run(fps: u32, frames: u32) -> (u32, u32, u32, u32) {
        let mut published = 0;
        let mut gated = 0;
        let mut skipped = 0;
        let mut composed = 0;
        for frame in 0..frames {
            let due = preview_tick_due(u64::from(frame), 60, fps);
            let f = ring_frame(RingInputs {
                due,
                live: true,
                requested: true,
                ring_is_the_only_reason: true,
                can_reuse_last: true,
            });
            published += u32::from(f.published);
            gated += u32::from(f.gated);
            skipped += u32::from(f.skip_compose);
            composed += u32::from(!f.skip_compose);
        }
        (published, gated, skipped, composed)
    }

    #[test]
    fn the_ring_slot_is_the_one_the_list_names() {
        // The helper indexes MAIN_REASONS; a reordered list must not silently move the gate.
        assert_eq!(MAIN_REASONS[MAIN_REASON_RING], "program ring request");
    }

    #[test]
    fn a_ring_only_frame_reuses_its_picture() {
        assert!(ring_is_the_only_main_reason(only(MAIN_REASON_RING)));
    }

    #[test]
    fn every_other_reason_keeps_the_compose() {
        for (i, name) in MAIN_REASONS.iter().enumerate() {
            if i != MAIN_REASON_RING {
                assert!(
                    !ring_is_the_only_main_reason(only(i)),
                    "{name} alone must still compose"
                );
            }
        }
        assert!(!ring_is_the_only_main_reason([false; MAIN_REASONS.len()]));
    }

    #[test]
    fn the_ring_plus_any_consumer_keeps_the_compose() {
        // The shape that must never regress: a 30 fps ring and an output (or a Link, the camera,
        // studio mode, a transition, an encoder, an extra output, a read-back) on the same frame.
        for (i, name) in MAIN_REASONS.iter().enumerate() {
            if i == MAIN_REASON_RING {
                continue;
            }
            let mut reasons = only(MAIN_REASON_RING);
            reasons[i] = true;
            assert!(
                !ring_is_the_only_main_reason(reasons),
                "the ring with {name} must still compose every frame"
            );
        }
    }

    /// R1's measurement, as arithmetic the code itself runs: a 30 fps program ring on a 60 Hz loop
    /// composes **30 of 60 frames**, publishes 30, suppresses 30, and skips exactly the suppressed
    /// ones. That is the ratio the bench row has to show (`compose passes/frame` 0.50).
    #[test]
    fn a_30_fps_ring_in_a_60_hz_loop_composes_30_frames() {
        let (published, gated, skipped, composed) = loop_run(30, 60);
        assert_eq!(
            (published, gated, skipped, composed),
            (30, 30, 30, 30),
            "published / gated / skipped / composed"
        );
        assert_eq!(
            composed as f32 / published as f32,
            1.0,
            "one compose per published frame"
        );
        assert_eq!(
            composed as f32 / 60.0,
            0.5,
            "compose passes/frame is the ring rate over the loop rate"
        );
    }

    /// At the loop's own rate the gate is always due: every frame publishes and composes, nothing is
    /// gated. This is the `light` baseline the 30 fps row is compared against.
    #[test]
    fn a_60_fps_ring_composes_every_frame() {
        assert_eq!(loop_run(60, 60), (60, 0, 0, 60));
    }

    /// A live transition or an attached encoder in the reason list keeps every frame composed even
    /// on the ring's not-due frames: the ring's publication is still suppressed, but the picture is
    /// needed by somebody else (brief 7.9). `compose skips` must stay 0 and `ring gated` must not.
    #[test]
    fn a_transition_or_an_encoder_keeps_every_frame_while_the_ring_is_gated() {
        for name in ["scene transition", "GPU encoder", "Ferrous Link output"] {
            let i = MAIN_REASONS
                .iter()
                .position(|r| *r == name)
                .expect("the reason exists");
            let mut reasons = only(MAIN_REASON_RING);
            reasons[i] = true;
            let (mut gated, mut skipped, mut composed) = (0, 0, 0);
            for frame in 0..60u32 {
                let f = ring_frame(RingInputs {
                    due: frame % 2 == 0,
                    live: true,
                    requested: true,
                    ring_is_the_only_reason: ring_is_the_only_main_reason(reasons),
                    can_reuse_last: true,
                });
                gated += u32::from(f.gated);
                skipped += u32::from(f.skip_compose);
                composed += u32::from(!f.skip_compose);
            }
            assert_eq!(skipped, 0, "{name}: no compose may be skipped");
            assert_eq!(composed, 60, "{name}: every frame composes");
            assert_eq!(gated, 30, "{name}: the ring is still gated to its rate");
        }
    }

    /// Nothing requested: no publication, no gate, no skip. An idle canvas composes nothing and the
    /// counters stay zero, so a still app cannot look busy in the pipe line.
    #[test]
    fn an_idle_loop_counts_nothing() {
        assert_eq!(
            ring_frame(RingInputs::default()),
            RingFrame::default(),
            "no request: no publish, no gate, no skip"
        );
        // Requested but not live yet (the first frames of a generation): still no skip.
        let f = ring_frame(RingInputs {
            due: false,
            live: false,
            requested: true,
            ring_is_the_only_reason: true,
            can_reuse_last: true,
        });
        assert!(f.gated && !f.published && !f.skip_compose);
    }

    /// The reused picture must be the canvas's own size: after a resize there is nothing to reuse,
    /// so the frame composes even though the ring is alone and not due.
    #[test]
    fn a_resize_keeps_the_compose_until_a_picture_matches() {
        let f = ring_frame(RingInputs {
            due: false,
            live: true,
            requested: true,
            ring_is_the_only_reason: true,
            can_reuse_last: false,
        });
        assert!(f.gated && !f.published && !f.skip_compose);
    }
}

mod scene_swap_tests {
    use super::*;
    use ferrous_core::{Scene, SceneCollection};
    use std::sync::atomic::AtomicU64;

    /// A collection big enough for the deep compare/clone to dominate a swap: `scenes` scenes of
    /// `items` items each, cloned from one real `SceneItem` (strings, source config, filters).
    fn big_collection(scenes: usize, items: usize) -> SceneCollection {
        let mut c = SceneCollection::default();
        let template = c.scenes[0]
            .items
            .first()
            .cloned()
            .expect("the default collection has one item");
        let base = c.scenes[0].clone();
        c.scenes.clear();
        for s in 0..scenes {
            let mut scene = base.clone();
            scene.name = format!("Scene {s}");
            scene.items.clear();
            for i in 0..items {
                let mut item = template.clone();
                item.id = (s * items + i) as u64 + 1;
                item.name = format!("Item {s}/{i}");
                scene.items.push(item);
            }
            c.scenes.push(scene);
        }
        c.current = 0;
        c
    }

    /// The probe is one static, so the tests that swap (and read it) run one at a time.
    fn serial() -> parking_lot::MutexGuard<'static, ()> {
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        LOCK.lock()
    }

    /// The point of R12: the old critical section (compare + clone under the lock) is O(collection);
    /// the new one is the `Arc` swap plus the studio reconcile (here empty). Measured with the same
    /// collection, on this machine, over 21 swaps (the timer's resolution is ~100 ns on Windows, so
    /// a single sample can read 0).
    #[test]
    fn a_scene_swap_holds_the_lock_for_the_swap_not_for_the_clone() {
        let _serial = serial();
        let a = big_collection(300, 20);
        let mut b = a.clone();
        b.scenes.push(Scene::new("Added"));
        b.scenes[0].name = "Renamed".into();
        let slot = Mutex::new(Arc::new(a.clone()));

        // What the old `set_scenes` held the lock for: the deep equality check and the deep clone.
        let old_critical = {
            let t = Instant::now();
            {
                let guard = slot.lock();
                let same = **guard == a;
                let cloned = Arc::new(a.clone());
                drop(cloned);
                drop(guard);
                let _ = same;
            }
            t.elapsed()
        };
        // The same old section for a typical project (a handful of scenes, a few items each): the
        // hold scaled with the collection, which is the point.
        let typical = big_collection(8, 4);
        let typical_old = {
            let slot = Mutex::new(Arc::new(typical.clone()));
            let t = Instant::now();
            {
                let guard = slot.lock();
                let _ = **guard == typical;
                let cloned = Arc::new(typical.clone());
                drop(cloned);
                drop(guard);
            }
            t.elapsed()
        };

        let mut holds = Vec::new();
        for k in 0..21 {
            let next = if k % 2 == 0 { &b } else { &a };
            assert!(install_scenes(&slot, next, |_, _| {}));
            holds.push(Duration::from_nanos(
                LAST_SCENE_SWAP_HOLD_NS.load(Ordering::Relaxed),
            ));
        }
        holds.sort_unstable();
        let median = holds[holds.len() / 2];
        let max = *holds.last().expect("sampled");
        eprintln!(
            "R12 scene swap: old critical section {old_critical:?} at {} scenes x 20 items, {typical_old:?} at 8 x 4; new hold median {median:?}, max {max:?} over 21 swaps",
            a.scenes.len()
        );
        assert!(
            old_critical > Duration::from_micros(50),
            "the fixture must be big enough to measure: {old_critical:?}"
        );
        assert!(
            max * 10 < old_critical,
            "the swap still holds the lock for the deep work: max {max:?} vs old {old_critical:?}"
        );
        assert!(
            max < Duration::from_micros(50),
            "a swap must be far below a frame: {max:?}"
        );
    }

    /// The render loop's read (`shared.scenes.lock().clone()`) must see a whole collection: the old
    /// one or the new one, never a partial or inconsistent one, while swaps land. The writer runs on
    /// its own thread so the reader and the writer really interleave.
    #[test]
    fn a_reader_sees_the_old_or_the_new_collection_never_a_partial_one() {
        let _serial = serial();
        let small = big_collection(2, 1);
        let large = big_collection(50, 3);
        let slot = Arc::new(Mutex::new(Arc::new(small.clone())));
        let stop = Arc::new(AtomicBool::new(false));
        let (writer_slot, writer_stop) = (slot.clone(), stop.clone());
        let writer = std::thread::spawn(move || {
            for k in 0..60 {
                if writer_stop.load(Ordering::Relaxed) {
                    break;
                }
                let next = if k % 2 == 0 { &large } else { &small };
                install_scenes(&writer_slot, next, |_, _| {});
                std::thread::sleep(Duration::from_millis(1));
            }
        });

        // The reader is the render loop's shape: take the lock, clone the `Arc`, check the collection.
        let mut sizes = Vec::new();
        let mut bad = 0usize;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !writer.is_finished() {
            let snapshot = slot.lock().clone();
            let whole = snapshot.scenes.iter().enumerate().all(|(i, s)| {
                s.name == format!("Scene {i}")
                    && s.items.iter().enumerate().all(|(j, item)| {
                        item.name.starts_with(&format!("Item {i}/"))
                            && item.id == (i * s.items.len() + j) as u64 + 1
                    })
            }) && snapshot.current < snapshot.scenes.len();
            if !whole || !(snapshot.scenes.len() == 2 || snapshot.scenes.len() == 50) {
                bad += 1;
            }
            sizes.push(snapshot.scenes.len());
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().expect("writer");
        assert!(
            sizes.len() > 10,
            "the reader must actually run: {}",
            sizes.len()
        );
        assert_eq!(
            bad, 0,
            "the reader saw a partial or inconsistent collection"
        );
        assert!(
            sizes.contains(&2) && sizes.contains(&50),
            "both collections must have been observed: {sizes:?}"
        );
    }

    /// No behaviour change: an equal collection is not republished (same `Arc`, no callback), and a
    /// changed one swaps once and reports the old/new pair the studio reconcile needs.
    #[test]
    fn an_unchanged_collection_is_not_republished_and_a_changed_one_reports_the_pair() {
        let _serial = serial();
        let a = big_collection(3, 2);
        let slot = Mutex::new(Arc::new(a.clone()));
        let before = slot.lock().clone();

        let callbacks: AtomicU64 = AtomicU64::new(0);
        assert!(!install_scenes(&slot, &a, |_, _| {
            callbacks.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(callbacks.load(Ordering::Relaxed), 0);
        assert!(
            Arc::ptr_eq(&slot.lock().clone(), &before),
            "an equal collection must not be re-published"
        );

        let mut b = a.clone();
        b.scenes.push(Scene::new("Added"));
        let mut saw = None;
        assert!(install_scenes(&slot, &b, |old, new| {
            saw = Some((old.scenes.len(), new.scenes.len()));
        }));
        assert_eq!(saw, Some((3, 4)));
        assert_eq!(slot.lock().scenes.len(), 4);
        assert_eq!(
            slot.lock().current,
            0,
            "the collection is published as given"
        );
    }
}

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

    /// A `SourceEnv` for source syncing in tests: no event receiver, a private retry set.
    fn test_env() -> SourceEnv {
        let (events, _rx) = crossbeam_channel::bounded(16);
        SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            events,
            retry: Arc::new(Mutex::new(HashSet::new())),
            media_controls: Arc::new(Mutex::new(Vec::new())),
            link_receivers: Arc::new(Mutex::new(HashMap::new())),
            canvas: (1920, 1080),
            vertical_canvas: None,
        }
    }

    /// Offline probe for periodic source-sync stalls in a large imported collection. No capture
    /// device, browser or network source is started; only the active scene's colour items run.
    #[test]
    #[ignore = "prints local source-sync timing for a synthetic 500-item collection"]
    fn probe_large_scene_source_sync() {
        let mut scenes = SceneCollection::default();
        for scene in 1..20 {
            scenes.add_scene(format!("Scene {scene}"));
        }
        for scene in 0..20 {
            for item in 0..25 {
                scenes.add_item_to(scene, format!("Item {scene}-{item}"), color());
            }
        }
        let env = test_env();
        let shown = shown_items(&scenes, 0, None, None, &[]);
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &scenes, &env, &shown);
        let mut samples = Vec::new();
        for _ in 0..200 {
            let started = Instant::now();
            let shown = shown_items(&scenes, 0, None, None, &[]);
            let video = video_items_for(&scenes, 0, None, None, &[], CanvasUse::BOTH, None);
            let heard = heard_items(&scenes, 0, None, &[], CanvasUse::BOTH);
            sync_sources_with_video(&mut cache, &scenes, &env, &shown, &video);
            std::hint::black_box(heard);
            samples.push(started.elapsed());
        }
        samples.sort();
        eprintln!(
            "500 items: source-sync median {:.3} ms, p95 {:.3} ms, max {:.3} ms",
            samples[100].as_secs_f64() * 1000.0,
            samples[190].as_secs_f64() * 1000.0,
            samples[199].as_secs_f64() * 1000.0,
        );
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
        // Lined up in studio mode it runs, but nobody hears it until it is on air.
        let mut two = c.clone();
        two.scenes.push(ferrous_core::Scene::new("Next"));
        let next = two.add_item_to(1, "Song", two.scenes[0].items[0].source.clone());
        let both_on = CanvasUse::BOTH;
        let runs = shown_items_for(&two, 0, Some(1), None, &[], both_on, None);
        assert!(runs.contains(&next));
        assert!(!heard_items(&two, 0, None, &[], both_on).contains(&next));
        assert!(heard_items(&two, 1, None, &[], both_on).contains(&next));
        two.scenes[1].items[0].audio_monitor = 1;
        assert!(heard_items(&two, 0, None, &[], both_on).contains(&next));

        let run = |use_: CanvasUse| shown_items_for(&c, 0, None, None, &[], use_, None);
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
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for it in c.scenes[0].items.clone() {
            for _ in 0..100 {
                if item_frame(&mut cache, &it).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut warnings = NestWarnings::default();
        let mut path = Vec::new();
        let no_overrides = ferrous_render::TransformOverrides::new();
        let a = compose_nested(
            &c.scenes[0],
            Some(&c),
            &mut cache,
            &mut gpu,
            0,
            &mut path,
            &mut warnings,
            &no_overrides,
        );
        path.clear();
        let b = compose_nested(
            &c.scenes[0],
            Some(&c),
            &mut cache,
            &mut cpu,
            0,
            &mut path,
            &mut warnings,
            &no_overrides,
        );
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

        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &on_screen);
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

    /// The vertical canvas composed small for its pane shows the same layout as the whole one, with a
    /// nested scene that has to be drawn on its own included.
    #[test]
    fn a_small_vertical_canvas_shows_the_same_layout() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let colour = |bgra, width, height| SourceConfig::Color {
            bgra,
            width,
            height,
        };
        c.add_item_to(0, "back", colour([200, 40, 10, 255], 160, 80));
        c.add_item_to(1, "one", colour([30, 90, 210, 255], 80, 80));
        c.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        // See-through, so it goes through a picture of its own.
        c.scenes[0].items[1].transform.opacity = 0.5;
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for i in c.scenes.iter().flat_map(|s| &s.items) {
            for _ in 0..100 {
                if matches!(i.source, SourceConfig::Scene { .. })
                    || item_frame(&mut cache, i).is_some()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let (canvas, main) = ((80, 160), (160, 80));
        let mut r = Renderer::new(canvas.0, canvas.1, false).0;
        let mut draw = |r: &mut Renderer| {
            compose_vertical(
                &c.scenes[0],
                &c,
                &mut cache,
                r,
                canvas,
                main,
                &mut NestWarnings::default(),
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let whole = draw(&mut r);
        r.set_canvas_size(40, 80).unwrap();
        let small = draw(&mut r);
        assert_eq!((small.width, small.height), (40, 80));
        // Away from the edges, every pixel is the one twice as far along in the whole picture.
        let at = |f: &VideoFrame, x: u32, y: u32| {
            let i = ((y * f.width + x) * 4) as usize;
            [f.data[i], f.data[i + 1], f.data[i + 2]]
        };
        for (x, y) in [(5, 5), (10, 38), (30, 38), (18, 40), (24, 40), (20, 75)] {
            let (a, b) = (at(&small, x, y), at(&whole, x * 2, y * 2));
            let worst = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max();
            assert!(worst <= Some(3), "at {x},{y}: {a:?} against {b:?}");
        }
        assert_ne!(
            at(&small, 10, 40),
            at(&small, 30, 40),
            "the inner scene shows"
        );
    }

    /// A nested scene drawn in place gives the picture composing it on its own first gives, and
    /// anything that would differ goes the old way.
    #[test]
    fn a_nested_scene_drawn_in_place_is_the_same_picture() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let colour = |bgra, width, height| SourceConfig::Color {
            bgra,
            width,
            height,
        };
        c.add_item_to(0, "back", colour([200, 40, 10, 255], 64, 64));
        c.add_item_to(1, "one", colour([30, 90, 210, 255], 40, 32));
        c.add_item_to(1, "two", colour([10, 220, 60, 128], 16, 16));
        c.scenes[1].items[1].transform.x = 32.0;
        c.scenes[1].items[1].transform.y = 24.0;
        c.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for i in c.scenes.iter().flat_map(|s| &s.items) {
            for _ in 0..100 {
                if matches!(i.source, SourceConfig::Scene { .. })
                    || item_frame(&mut cache, i).is_some()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let none = ferrous_render::TransformOverrides::new();
        let mut renderer = Renderer::new(64, 64, false).0;
        let mut check = |c: &SceneCollection, in_place: bool| {
            let whole = compose_nested(
                &c.scenes[0],
                Some(c),
                &mut cache,
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &none,
            );
            let outer = &c.scenes[0].items[1];
            assert_eq!(
                draws_in_place(
                    &c.scenes[1],
                    c,
                    &cache,
                    outer,
                    &outer.transform,
                    (64, 64),
                    (64, 64),
                    0
                ),
                in_place
            );
            let inner = compose_nested(
                &c.scenes[1],
                Some(c),
                &mut cache,
                &mut renderer,
                1,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &none,
            );
            let back = item_frame(&mut cache, &c.scenes[0].items[0]).unwrap();
            let expected = renderer.compose(&[
                Layer {
                    frame: &back,
                    transform: c.scenes[0].items[0].transform,
                    filters: &[],
                },
                Layer {
                    frame: &inner,
                    transform: outer.transform,
                    filters: &[],
                },
            ]);
            let worst = whole
                .data
                .iter()
                .zip(expected.data.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(2), "differs by {worst:?}");
        };
        check(&c, true);
        // Moved and halved, everything still inside.
        let t = &mut c.scenes[0].items[1].transform;
        (t.x, t.y, t.scale_x, t.scale_y) = (8.0, 4.0, 0.5, 0.5);
        check(&c, true);
        // Half see-through: overlapping sources would show through each other.
        c.scenes[0].items[1].transform.opacity = 0.5;
        check(&c, false);
        c.scenes[0].items[1].transform.opacity = 1.0;
        // A source over the inner scene's edge is cut there.
        c.scenes[1].items[0].transform.x = 40.0;
        check(&c, false);
    }

    /// A nested-scene item's filter chain is the item's own chain, like any other layer: it draws
    /// filtered (it used to be dropped silently), and it matches the same source + filter flattened
    /// into the scene.
    #[test]
    fn a_nested_scene_item_applies_its_own_filters() {
        use ferrous_core::filters::{Filter, VideoFilter};
        let chain = vec![Filter {
            enabled: true,
            filter: VideoFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.2,
                brightness: 0.15,
                saturation: 0.4,
                hue_shift: 25.0,
                opacity: 1.0,
            },
        }];
        let colour = SourceConfig::Color {
            bgra: [30, 90, 210, 255],
            width: 32,
            height: 32,
        };

        // Nested: A holds nested scene B; B holds the colour; the nested item carries the filter.
        let mut nested = SceneCollection::default();
        nested.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let inner = nested.add_item_to(1, "colour", colour.clone());
        nested.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        nested.scenes[0].items[0].video_filters = chain.clone();

        // Flattened: A holds the same colour with the same filter.
        let mut flat = SceneCollection::default();
        flat.scenes = vec![ferrous_core::Scene::new("A")];
        let flat_item = flat.add_item_to(0, "colour", colour);
        flat.scenes[0].items[0].video_filters = chain;

        let env = test_env();
        let mut ncache = HashMap::new();
        let mut fcache = HashMap::new();
        sync_sources(
            &mut ncache,
            &nested,
            &env,
            &shown_items(&nested, 0, None, None, &[]),
        );
        sync_sources(
            &mut fcache,
            &flat,
            &env,
            &shown_items(&flat, 0, None, None, &[]),
        );
        let wait = |cache: &mut HashMap<u64, CachedSource>, item: &ferrous_core::SceneItem| {
            for _ in 0..100 {
                if item_frame(cache, item).is_some() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(
            wait(
                &mut ncache,
                nested.scenes[1]
                    .items
                    .iter()
                    .find(|i| i.id == inner)
                    .unwrap()
            ),
            "the nested colour produced a frame"
        );
        assert!(
            wait(
                &mut fcache,
                flat.scenes[0]
                    .items
                    .iter()
                    .find(|i| i.id == flat_item)
                    .unwrap()
            ),
            "the flattened colour produced a frame"
        );

        let compose = |c: &SceneCollection, cache: &mut HashMap<u64, CachedSource>| {
            let mut renderer = Renderer::new(32, 32, false).0;
            compose_nested(
                &c.scenes[0],
                Some(c),
                cache,
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let filtered = compose(&nested, &mut ncache);
        let flattened = compose(&flat, &mut fcache);
        let worst = filtered
            .data
            .iter()
            .zip(flattened.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            worst <= 1,
            "a filtered nested scene differs from the flattened source by {worst}"
        );

        // The same nested scene without the chain must look different: proves it was applied, not
        // dropped (the old behaviour).
        nested.scenes[0].items[0].video_filters.clear();
        let unfiltered = compose(&nested, &mut ncache);
        let changed = filtered
            .data
            .iter()
            .zip(unfiltered.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            changed > 4,
            "the nested item's filter must change the picture (difference {changed})"
        );
    }

    /// The depth cap cuts a path, reports it exactly once (engine event) naming the scenes and the
    /// depth, and keeps drawing the levels below the cap deterministically. It does not draw the
    /// truncated layer silently.
    #[test]
    fn the_nesting_depth_cap_is_reported_once_per_path() {
        let names = ["A", "B", "C", "D", "E", "F"];
        let mut c = SceneCollection::default();
        c.scenes = names.iter().map(|n| ferrous_core::Scene::new(*n)).collect();
        for (i, next) in names.iter().skip(1).enumerate() {
            c.add_item_to(
                i,
                "nest",
                SourceConfig::Scene {
                    name: (*next).into(),
                },
            );
        }
        let (events, rx) = crossbeam_channel::bounded(8);
        let mut warnings = NestWarnings::with_events(events);
        let mut renderer = Renderer::new(16, 16, false).0;
        let mut first: Option<VideoFrame> = None;
        for _ in 0..5 {
            let f = compose_nested(
                &c.scenes[0],
                Some(&c),
                &mut HashMap::new(),
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut warnings,
                &ferrous_render::TransformOverrides::new(),
            );
            match &first {
                Some(f0) => assert_eq!(f.data, f0.data, "truncated paths render deterministically"),
                None => first = Some(f),
            }
        }
        let raised: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            raised.len(),
            1,
            "one warning, not one per frame: {raised:?}"
        );
        match &raised[0] {
            EngineEvent::Error(message) => {
                for needle in ["\"E\"", "\"F\"", "depth 5", "A -> B -> C -> D -> E -> F"] {
                    assert!(message.contains(needle), "missing {needle:?}: {message}");
                }
            }
            other => panic!("expected an error event, got {other:?}"),
        }
    }

    /// A cycle already in a hand-edited collection is not removed: it renders deterministically
    /// (the depth cap stops the recursion), and the scene doctor reports `scene_cycle`.
    #[test]
    fn a_hand_edited_cycle_still_renders_deterministically() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        c.add_item_to(0, "nest B", SourceConfig::Scene { name: "B".into() });
        c.add_item_to(1, "nest A", SourceConfig::Scene { name: "A".into() });
        let mut renderer = Renderer::new(16, 16, false).0;
        let mut warnings = NestWarnings::default();
        let mut compose = || {
            compose_nested(
                &c.scenes[0],
                Some(&c),
                &mut HashMap::new(),
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut warnings,
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let first = compose();
        let again = compose();
        drop(compose);
        assert_eq!(
            first.data, again.data,
            "a hand-built cycle renders the same picture every time"
        );
        assert_eq!(
            warnings.reported.len(),
            1,
            "the truncated cycle is reported"
        );
    }

    /// A clone whose original was removed keeps the old id (it is not retargeted or cleared) and
    /// draws nothing. This pins the corrected `ferrous_source_remove` documentation.
    #[test]
    fn a_clone_whose_original_was_removed_draws_nothing() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let orig = c.add_item_to(
            0,
            "cam",
            SourceConfig::TestPattern {
                width: 32,
                height: 18,
            },
        );
        let clone = c.add_item_to(0, "cam clone", SourceConfig::Clone { source: orig });
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &shown);
        let item = |c: &SceneCollection, id| {
            c.scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == id)
                .unwrap()
                .clone()
        };
        let mut ready = false;
        for _ in 0..100 {
            if item_frame(&mut cache, &item(&c, clone)).is_some() {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready, "the clone shows the original before it is removed");

        c.scenes[0].items.retain(|i| i.id != orig);
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        let kept = item(&c, clone);
        assert!(
            matches!(kept.source, SourceConfig::Clone { source } if source == orig),
            "the clone keeps pointing at the removed id"
        );
        assert!(
            item_frame(&mut cache, &kept).is_none(),
            "the clone draws nothing, and no error channel exists for the layer"
        );
    }

    /// A 160x160 scene with one 64x64 solid block whose top-left corner is (8, 8) on the program
    /// canvas. It needs no capture device: a `Color` source has its picture at once.
    fn drag_fixture() -> (SceneCollection, u64) {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(
            0,
            "block",
            SourceConfig::Color {
                bgra: [0, 0, 255, 255],
                width: 64,
                height: 64,
            },
        );
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .transform = ferrous_core::Transform {
            x: 8.0,
            y: 8.0,
            ..ferrous_core::Transform::default()
        };
        (c, id)
    }

    fn drag_cache(c: &SceneCollection) -> HashMap<u64, CachedSource> {
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(c, 0, None, None, &[]);
        sync_sources(&mut cache, c, &env, &shown);
        for it in c.scenes[0].items.iter() {
            for _ in 0..100 {
                if item_frame(&mut cache, it).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        cache
    }

    /// One program compose through the real layer path on a caller-owned renderer, so the memo and
    /// the static prefix are the ones a second call sees.
    fn compose_program(
        c: &SceneCollection,
        cache: &mut HashMap<u64, CachedSource>,
        renderer: &mut Renderer,
        overrides: &ferrous_render::TransformOverrides,
    ) -> VideoFrame {
        compose_nested(
            &c.scenes[0],
            Some(c),
            cache,
            renderer,
            0,
            &mut Vec::new(),
            &mut NestWarnings::default(),
            overrides,
        )
    }

    fn px(f: &VideoFrame, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * f.width + x) * 4) as usize;
        [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
    }

    /// The gesture draws where the pointer is, the scene is not written, and clearing the override
    /// gives back the same bytes. The last part is also the memo answer: both the scene memo and the
    /// static prefix key on the composed layer set (which carries the transform), so the override
    /// needs no bypass — a moved layer is a different key, and the scene's key is served again once
    /// the override is gone. Were the key blind to the transform, this would come back as the
    /// *moved* picture.
    #[test]
    fn a_drag_override_moves_the_picture_and_clearing_it_restores_the_scene() {
        let (c, id) = drag_fixture();
        let mut cache = drag_cache(&c);
        let mut renderer = Renderer::new(160, 160, false).0;
        let now = Instant::now();

        let base = compose_program(
            &c,
            &mut cache,
            &mut renderer,
            &ferrous_render::TransformOverrides::new(),
        );
        let background = px(&base, 150, 150);
        assert_ne!(px(&base, 12, 12), background, "the block is drawn at (8,8)");

        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id,
            ferrous_core::Transform {
                x: 88.0,
                y: 8.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        let moved = compose_program(&c, &mut cache, &mut renderer, &o);
        assert_eq!(
            px(&moved, 92, 12),
            px(&base, 12, 12),
            "the picture is at the dragged place"
        );
        assert_eq!(px(&moved, 12, 12), background, "and no longer where it was");
        assert_eq!(
            c.scenes[0].items[0].transform.x, 8.0,
            "the override never reaches the scene"
        );

        o.remove(CanvasTarget::Program, id);
        let cleared = compose_program(&c, &mut cache, &mut renderer, &o);
        assert_eq!(
            cleared.data, base.data,
            "clearing restores the scene's own picture, byte for byte"
        );
    }

    /// The canvas in the entry is the one that moves: a program override leaves the vertical
    /// picture alone, a vertical override leaves the program picture alone, and an entry for
    /// another item changes nothing.
    #[test]
    fn an_override_only_moves_its_own_canvas_and_item() {
        let (c, id) = drag_fixture();
        let mut cache = drag_cache(&c);
        let mut main = Renderer::new(160, 160, false).0;
        let mut vert = Renderer::new(90, 160, false).0;
        let (mw, mh) = (160u32, 160u32);
        let (vw, vh) = (90u32, 160u32);
        let now = Instant::now();
        let no = || ferrous_render::TransformOverrides::new();

        let vbase = compose_vertical(
            &c.scenes[0],
            &c,
            &mut cache,
            &mut vert,
            (vw, vh),
            (mw, mh),
            &mut NestWarnings::default(),
            &no(),
        );
        let pbase = compose_program(&c, &mut cache, &mut main, &no());

        // Where the vertical layout puts the block, then 20 px right of that.
        let auto = c.scenes[0]
            .vertical_layout(&c.scenes[0].items[0], (vw, vh), (mw, mh))
            .0;
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Vertical,
            id,
            ferrous_core::Transform {
                x: auto.x + 20.0,
                ..auto
            },
            now,
        );
        let v = compose_vertical(
            &c.scenes[0],
            &c,
            &mut cache,
            &mut vert,
            (vw, vh),
            (mw, mh),
            &mut NestWarnings::default(),
            &o,
        );
        assert_ne!(v.data, vbase.data, "the vertical picture follows it");
        assert_eq!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data,
            "the program picture does not"
        );

        // A program override: the program picture moves, the vertical one does not.
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id,
            ferrous_core::Transform {
                x: 88.0,
                y: 8.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        assert_ne!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data,
            "the program picture follows it"
        );
        assert_eq!(
            compose_vertical(
                &c.scenes[0],
                &c,
                &mut cache,
                &mut vert,
                (vw, vh),
                (mw, mh),
                &mut NestWarnings::default(),
                &o,
            )
            .data,
            vbase.data,
            "the vertical picture does not"
        );

        // An entry for an item that is not in the scene: nothing moves.
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id + 10_000,
            ferrous_core::Transform {
                x: 40.0,
                y: 40.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        assert_eq!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data
        );
    }

    /// The safety net the engine calls on a collection swap and on a device rebuild drops every
    /// entry, so a gesture the shell never finished cannot keep a picture displaced.
    #[test]
    fn a_scene_change_drops_every_drag_override() {
        let slot = Mutex::new(Arc::new(ferrous_render::TransformOverrides::new()));
        {
            let mut o = ferrous_render::TransformOverrides::new();
            o.set(
                CanvasTarget::Program,
                1,
                ferrous_core::Transform {
                    x: 10.0,
                    ..ferrous_core::Transform::default()
                },
                Instant::now(),
            );
            o.set(
                CanvasTarget::Vertical,
                1,
                ferrous_core::Transform {
                    y: 10.0,
                    ..ferrous_core::Transform::default()
                },
                Instant::now(),
            );
            *slot.lock() = Arc::new(o);
        }
        assert_eq!(slot.lock().len(), 2);

        clear_drag_overrides(&slot);
        let after = slot.lock();
        assert!(
            after.is_empty(),
            "no stale placement survives a scene change"
        );
        assert_eq!(after.get(CanvasTarget::Program, 1), None);
        assert_eq!(after.get(CanvasTarget::Vertical, 1), None);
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
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &shown);
        assert!(cache[&id].starting.is_some(), "started on a helper thread");
        assert!(
            cache[&id].error.is_none(),
            "no result yet on the render thread"
        );
        let mut done = false;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            sync_sources(&mut cache, &c, &env, &shown);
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
        sync_sources(&mut cache, &c2, &env, &shown);
        assert!(cache[&id].starting.is_some());
        c2.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = SourceConfig::Image {
            path: "/another/missing.png".into(),
        };
        sync_sources(&mut cache, &c2, &env, &shown);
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
        let env = test_env();
        let mut cache = HashMap::new();
        let on_screen = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(cache[&shown].source.is_some(), "a shown source starts");
        assert!(cache[&hidden].source.is_none(), "a hidden one doesn't");

        // Showing it starts it; hiding it again keeps it through the grace
        // period, then stops it.
        let all: HashSet<u64> = cache.keys().copied().collect();
        sync_sources(&mut cache, &c, &env, &all);
        assert!(cache[&hidden].source.is_some());
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(
            cache[&hidden].source.is_some(),
            "kept during the grace period"
        );
        cache.get_mut(&hidden).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        sync_sources(&mut cache, &c, &env, &on_screen);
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
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(cache[&hidden].source.is_some());
    }

    // ---- FILTERS-AB: the pane's second chain shares the item's one model ----

    /// FILTERS-AB step 2: an item's A/B chain is a *second* chain (its own LUT cache) that plans
    /// against the applied chain's background-removal model, so a comparison never starts a second
    /// ONNX worker for one item.
    #[test]
    fn a_cached_source_plans_the_ab_on_a_second_chain_sharing_one_model() {
        let env = test_env();
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Cam", media());
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        let entry = cache.get(&id).expect("the item is cached");
        assert!(
            entry.filters.shares_matte_with(&entry.filters_preview),
            "the A/B chain plans against the applied chain's background-removal model"
        );
    }

    // ---- per-source audio write path (DESIGN-AUDIO-PARITY slice 1) ----

    fn media() -> SourceConfig {
        SourceConfig::Media {
            input: "missing.mp4".into(),
            looping: false,
            hw_decode: false,
        }
    }

    /// Finding 5's decision table at the source boundary: visible -> video+audio; hidden and
    /// audio-monitored -> audio only; hidden otherwise -> neither, whether or not `keep_running`
    /// holds the source alive.
    #[test]
    fn a_hidden_source_is_audio_only_only_when_monitored() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(0, "Media", media());
        let mut item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .clone();
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::HIDDEN
        );
        assert_eq!(
            source_activity(&item, true, true),
            ferrous_capture::SourceActivity::VISIBLE
        );

        item.audio_monitor = 1;
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::AUDIO_ONLY
        );

        item.audio_monitor = 0;
        item.keep_running = true;
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::HIDDEN,
            "keep_running keeps the source alive, not its video"
        );
    }

    struct RecordActivity(std::sync::Arc<parking_lot::Mutex<Vec<ferrous_capture::SourceActivity>>>);

    impl Source for RecordActivity {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn set_activity(&mut self, activity: ferrous_capture::SourceActivity) {
            self.0.lock().push(activity);
        }
    }

    /// The integration half of the state table: `sync_sources` actually tells the live source when
    /// it is hidden, audio-only or visible, and reports a video resume so the render loop composes.
    #[test]
    fn a_hidden_source_is_told_audio_only_and_a_resume_is_reported() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(0, "Media", media());
        let env = test_env();
        let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .clone();
        let mut entry = audio_cache(&env, &item);
        entry.source = Some(Box::new(RecordActivity(seen.clone())));
        let mut cache = HashMap::new();
        cache.insert(id, entry);

        let nobody = HashSet::new();
        assert!(!sync_sources(&mut cache, &c, &env, &nobody));
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::HIDDEN)
        );

        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .audio_monitor = 1;
        assert!(!sync_sources(&mut cache, &c, &env, &nobody));
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::AUDIO_ONLY)
        );

        let shown: HashSet<u64> = [id].into_iter().collect();
        assert!(
            sync_sources_with_video(&mut cache, &c, &env, &shown, &shown),
            "returning to video is reported so the render loop composes once"
        );
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::VISIBLE)
        );
    }

    /// A cached source with its mixer channel but no running capture, and a start throttle that
    /// keeps `sync_sources` from spawning one: the audio apply still runs at the end of the pass.
    fn audio_cache(env: &SourceEnv, item: &ferrous_core::SceneItem) -> CachedSource {
        let filters = ferrous_render::filters::VideoFilterChain::default();
        let mut filters_preview = ferrous_render::filters::VideoFilterChain::default();
        filters_preview.set_matte_share(filters.matte_share());
        CachedSource {
            config: item.source.clone(),
            source: None,
            capture: None,
            last_attempt: Instant::now(),
            error: None,
            size: (0, 0),
            audio: Some(
                env.mixer
                    .source_channel(&format!("source-{}", item.id), &item.name),
            ),
            audio_applied: None,
            filters,
            filters_preview,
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

    /// The snap-back regression: an item edit reaches the channel; a channel-only edit is not
    /// reverted by the next pass; a later collection edit still reaches the channel.
    #[test]
    fn an_item_audio_edit_reaches_the_channel_and_channel_edits_are_not_reverted() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Game audio", media());
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.visible = false; // off canvas: the apply must not depend on visibility
            item.audio_volume = 0.5;
            item.audio_muted = true;
            item.audio_balance = -0.5;
            item.audio_tracks = 0b100;
            item.audio_monitor = 1;
            item.audio_sync_ms = 80;
        }
        let env = test_env();
        let mut cache = HashMap::new();
        {
            let item = c.scenes[0].items.iter().find(|i| i.id == id).unwrap();
            cache.insert(id, audio_cache(&env, item));
        }
        let nobody = HashSet::new();
        sync_sources(&mut cache, &c, &env, &nobody);

        let ch = cache[&id].audio.clone().expect("channel kept during grace");
        assert_eq!(ch.volume(), 0.5);
        assert!(ch.muted());
        assert_eq!(ch.balance(), -0.5);
        assert_eq!(ch.tracks(), 0b100);
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::MonitorOnly);
        assert_eq!(ch.delay_ms(), 80);

        // A channel-only edit (Qt strip, hotkey, remote) sticks: the next pass does not re-apply
        // the unchanged item block over it.
        ch.set_volume(0.25);
        ch.set_muted(false);
        ch.set_balance(0.75);
        ch.set_tracks(0b010);
        ch.set_delay_ms(0);
        ch.set_monitor(ferrous_audio::MonitorMode::Off);
        sync_sources(&mut cache, &c, &env, &nobody);
        assert_eq!(ch.volume(), 0.25, "a sync pass must not revert the fader");
        assert!(!ch.muted(), "a sync pass must not revert mute");
        assert_eq!(ch.balance(), 0.75, "a sync pass must not revert balance");
        assert_eq!(ch.tracks(), 0b010, "a sync pass must not revert tracks");
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::Off);
        assert_eq!(ch.delay_ms(), 0);

        // A collection edit (reload, OBS import, undo, another pane) still reaches the channel
        // because the item block now differs from the last one applied.
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.audio_volume = 0.75;
            item.audio_muted = false;
            item.audio_balance = 0.25;
            item.audio_tracks = 0b001;
            item.audio_monitor = 2;
            item.audio_sync_ms = 250;
        }
        sync_sources(&mut cache, &c, &env, &nobody);
        assert_eq!(ch.volume(), 0.75);
        assert!(!ch.muted());
        assert_eq!(ch.balance(), 0.25);
        assert_eq!(ch.tracks(), 0b001);
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::MonitorAndOutput);
        assert_eq!(ch.delay_ms(), 250);
    }

    /// Monitoring keeps a source alive off canvas; clearing it restores the ordinary idle policy.
    #[test]
    fn a_monitored_source_never_goes_idle_but_an_unmonitored_one_still_does() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Game audio", media());
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.visible = false;
            item.audio_monitor = 1;
        }
        let env = test_env();
        let mut cache = HashMap::new();
        {
            let item = c.scenes[0].items.iter().find(|i| i.id == id).unwrap();
            cache.insert(id, audio_cache(&env, item));
        }
        // Long past the grace: an unmonitored item would be released on this pass.
        cache.get_mut(&id).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        let nobody = HashSet::new();
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(
            cache[&id].audio.is_some(),
            "a monitored source keeps its channel"
        );
        assert!(
            cache[&id].idle_since.is_none(),
            "monitoring resets the idle clock"
        );

        // No monitoring, still unseen: kept through the grace, then released exactly as before.
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .audio_monitor = 0;
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(cache[&id].audio.is_some(), "kept during the grace period");
        cache.get_mut(&id).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(
            cache[&id].audio.is_none(),
            "an unmonitored idle source still sleeps"
        );
    }

    // ---- Ferrous Link receiver quality (published for the shell) ----

    /// A synthetic quality window: every field a value a test can recognise.
    fn synthetic_quality() -> LinkQuality {
        LinkQuality {
            jitter_ms_p95: 1.5,
            jitter_ms_std: 0.75,
            loss_permille: 12,
            late_permille: 34,
            decode_p50_ms: 2.0,
            decode_p95_ms: 5.0,
            decode_p99_ms: 9.0,
            reordered: 3,
            window_ms: 4_950.0,
            samples: 298,
            displayed: 297,
            decodes: 296,
        }
    }

    /// A fixed snapshot, so the engine path can be tested without a real receiver.
    struct FixedQuality {
        quality: LinkQuality,
        state: LinkReceiverState,
    }

    impl FixedQuality {
        fn new(quality: LinkQuality) -> Self {
            Self {
                quality,
                state: LinkReceiverState::default(),
            }
        }
    }

    impl LinkQualitySource for FixedQuality {
        fn quality(&self) -> LinkQuality {
            self.quality
        }

        fn state(&self) -> LinkReceiverState {
            self.state.clone()
        }

        fn reset_quality(&self) {}
    }

    /// A window a test can clear, to prove a reset touches only the measurement.
    struct ResettableQuality(Mutex<LinkQuality>);

    impl LinkQualitySource for ResettableQuality {
        fn quality(&self) -> LinkQuality {
            *self.0.lock()
        }

        fn state(&self) -> LinkReceiverState {
            LinkReceiverState::default()
        }

        fn reset_quality(&self) {
            *self.0.lock() = LinkQuality::default();
        }
    }

    /// A source that only has a receiver's stats (no capture), like a real `LinkSource`.
    struct FakeLink(Arc<ferrous_link::ReceiverStats>);

    impl Source for FakeLink {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn link_receiver_stats(&self) -> Option<Arc<ferrous_link::ReceiverStats>> {
            Some(self.0.clone())
        }
    }

    /// One scene with a Link receiver (id returned) and a colour source.
    fn link_collection() -> (SceneCollection, u64, u64) {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let link = c.add_item_to(
            0,
            "Gaming PC",
            SourceConfig::LinkReceiver {
                sender: "10.0.0.2:47778".into(),
                pin: String::new(),
            },
        );
        let colour = c.add_item_to(0, "Red", color());
        (c, link, colour)
    }

    #[test]
    fn receiver_quality_resolves_by_id_and_name_with_the_live_window() {
        let (c, id, _) = link_collection();
        let state = LinkReceiverState {
            connected: true,
            error: None,
            fps: 60.0,
            rtt_ms: 4,
            latency_ms: 31,
            kbps: 14_200,
            frames_dropped: 2,
            frames_late: 1,
            frames_idle_skipped: 3,
            stale_frame_polls: 4,
            decode_errors: 0,
            decode_backlog_drops: 7,
            audio_chunks_dropped: 1,
            audio_samples_cut: 960,
            audio_chunks_received: 1_200,
            audio_chunks_played: 1_198,
            audio_late_chunks: 3,
            audio_underruns: 1,
            audio_silence_ms: 40,
            audio_buffer_ms: 35,
            audio_hold_ms: 0,
            audio_jitter_ms: 2,
            audio_late_play_ms: 1,
            audio_drift_ppm: -12,
            timeline_frames: 3,
            timeline_bytes: 3 * 8_294_400,
            timeline_cap: 5,
            timeline_cap_p95_ms: 29.0,
            socket_send_bytes: 65_536,
            socket_recv_bytes: 65_536,
            state: "live",
            attempts: 2,
            retry_in_ms: 0,
            awaiting_picture: false,
            orderer_stalls: 1,
            orderer_stall_ms: 1_050,
            handoff_ms_p50: 24.5,
            handoff_ms_p95: 30.25,
            handoff_ms_max: 31.0,
            connected_secs: 42,
            connect_ms: 95,
            reconnect_ms: 2_100,
            reconnects: 2,
            unexpected_disconnects: 1,
        };
        let mut receivers: LinkReceivers = HashMap::new();
        receivers.insert(
            id,
            Arc::new(FixedQuality {
                quality: synthetic_quality(),
                state: state.clone(),
            }) as Arc<dyn LinkQualitySource>,
        );

        for query in [id.to_string(), "Gaming PC".into(), "gaming pc".into()] {
            let (item, stats) =
                resolve_link_receiver(&c, &receivers, &query).expect("the receiver by id or name");
            let info = link_receiver_quality_of(item, &*stats);
            assert_eq!(info.id, id);
            assert_eq!(info.name, "Gaming PC");
            assert_eq!(info.sender, "10.0.0.2:47778");
            assert_eq!(info.state, state, "query {query:?}");
            assert_eq!(info.quality, synthetic_quality(), "query {query:?}");
        }
    }

    /// The engine reads the receiver's live state from the real `ReceiverStats`, so "connected",
    /// the error text and the live rates are the link crate's own numbers, not a second estimate.
    #[test]
    fn a_receiver_stats_snapshot_carries_its_live_state() {
        let stats = ferrous_link::ReceiverStats::default();
        stats.connected.store(true, Ordering::Relaxed);
        *stats.error.lock() = Some("pairing confirmation failed".to_string());
        stats.fps.store(59, Ordering::Relaxed);
        stats.kbps.store(8_000, Ordering::Relaxed);
        stats.rtt_ms.store(7, Ordering::Relaxed);
        stats.latency_ms.store(42, Ordering::Relaxed);
        stats.frames_dropped.store(5, Ordering::Relaxed);
        stats.frames_late.store(3, Ordering::Relaxed);
        stats.frames_idle_skipped.store(2, Ordering::Relaxed);
        stats.stale_frame_polls.store(11, Ordering::Relaxed);
        stats.decode_errors.store(1, Ordering::Relaxed);
        stats.decode_backlog_drops.store(6, Ordering::Relaxed);
        stats.audio_chunks_dropped.store(3, Ordering::Relaxed);
        stats.audio_samples_cut.store(2_880, Ordering::Relaxed);
        stats.audio_chunks_received.store(1_500, Ordering::Relaxed);
        stats.audio_chunks_played.store(1_497, Ordering::Relaxed);
        stats.audio_late_chunks.store(4, Ordering::Relaxed);
        stats.audio_underruns.store(2, Ordering::Relaxed);
        stats.audio_silence_ms.store(60, Ordering::Relaxed);
        stats.audio_buffer_ms.store(35, Ordering::Relaxed);
        stats.audio_hold_ms.store(12, Ordering::Relaxed);
        stats.audio_jitter_ms.store(17, Ordering::Relaxed);
        stats.audio_late_play_ms.store(1, Ordering::Relaxed);
        stats.audio_drift_ppm.store(-12, Ordering::Relaxed);
        stats.timeline_frames.store(4, Ordering::Relaxed);
        stats.timeline_bytes.store(4 * 8_294_400, Ordering::Relaxed);
        stats.timeline_cap.store(6, Ordering::Relaxed);
        stats.timeline_cap_p95_us.store(31_500, Ordering::Relaxed);
        stats.socket_send_bytes.store(1_048_576, Ordering::Relaxed);
        stats.socket_recv_bytes.store(524_288, Ordering::Relaxed);
        stats.orderer_stalls.store(2, Ordering::Relaxed);
        stats.orderer_stall_ms.store(1_234, Ordering::Relaxed);
        stats.connect_ms.store(87, Ordering::Relaxed);
        stats.reconnect_ms.store(2_050, Ordering::Relaxed);
        stats.reconnects.store(4, Ordering::Relaxed);
        stats.unexpected_disconnects.store(2, Ordering::Relaxed);

        let source: &dyn LinkQualitySource = &stats;
        let state = source.state();
        assert!(state.connected);
        assert_eq!(
            state.error.as_deref(),
            Some("pairing confirmation failed"),
            "the receiver's own error string is passed through unchanged"
        );
        assert_eq!(state.fps, 59.0);
        assert_eq!(state.kbps, 8_000);
        assert_eq!(state.rtt_ms, 7);
        assert_eq!(state.latency_ms, 42);
        assert_eq!(state.frames_dropped, 5);
        assert_eq!(state.frames_late, 3);
        assert_eq!(state.frames_idle_skipped, 2);
        assert_eq!(state.stale_frame_polls, 11);
        assert_eq!(state.decode_errors, 1);
        assert_eq!(state.decode_backlog_drops, 6);
        assert_eq!(state.audio_chunks_dropped, 3);
        assert_eq!(state.audio_samples_cut, 2_880);
        assert_eq!(state.audio_chunks_received, 1_500);
        assert_eq!(state.audio_chunks_played, 1_497);
        assert_eq!(state.audio_late_chunks, 4);
        assert_eq!(state.audio_underruns, 2);
        assert_eq!(state.audio_silence_ms, 60);
        assert_eq!(state.audio_buffer_ms, 35);
        assert_eq!(state.audio_hold_ms, 12);
        assert_eq!(state.audio_jitter_ms, 17);
        assert_eq!(state.audio_late_play_ms, 1);
        assert_eq!(state.audio_drift_ppm, -12);
        assert_eq!(state.timeline_frames, 4);
        assert_eq!(state.timeline_bytes, 4 * 8_294_400);
        assert_eq!(state.timeline_cap, 6);
        assert_eq!(state.timeline_cap_p95_ms, 31.5);
        assert_eq!(state.socket_send_bytes, 1_048_576);
        assert_eq!(state.socket_recv_bytes, 524_288);
        // C10: the derived session state, not just the raw flag, reaches the shell.
        assert_eq!(state.state, "connecting", "no session yet");
        assert!(!state.awaiting_picture);
        assert_eq!(state.orderer_stalls, 2);
        assert_eq!(state.orderer_stall_ms, 1_234);
        assert_eq!(state.connect_ms, 87);
        assert_eq!(state.reconnect_ms, 2_050);
        assert_eq!(state.reconnects, 4);
        assert_eq!(state.unexpected_disconnects, 2);
        // No displayed picture and no `record_connected` in this synthetic setup: the accessors
        // report "nothing measured" rather than a fabricated number.
        assert_eq!(state.handoff_ms_p50, 0.0);
        assert_eq!(state.handoff_ms_p95, 0.0);
        assert_eq!(state.handoff_ms_max, 0.0);
        assert_eq!(state.connected_secs, 0);
    }

    #[test]
    fn an_unknown_wrong_or_stopped_source_reports_which_it_is() {
        let (c, _, colour) = link_collection();
        let mut receivers: LinkReceivers = HashMap::new();

        match resolve_link_receiver(&c, &receivers, "no such source") {
            Err(LinkQualityError::UnknownSource(query)) => assert_eq!(query, "no such source"),
            _ => panic!("an unknown name must be UnknownSource"),
        }
        assert!(LinkQualityError::UnknownSource("no such source".into())
            .to_string()
            .contains("no source named"));

        match resolve_link_receiver(&c, &receivers, &colour.to_string()) {
            Err(LinkQualityError::NotALinkReceiver(name)) => assert_eq!(name, "Red"),
            _ => panic!("a colour source must be NotALinkReceiver"),
        }
        let message = LinkQualityError::NotALinkReceiver("Red".into()).to_string();
        assert!(message.contains("not a Ferrous Link receiver"), "{message}");

        // A configured link receiver with no published stats is not running.
        match resolve_link_receiver(&c, &receivers, "Gaming PC") {
            Err(LinkQualityError::NotRunning(name)) => assert_eq!(name, "Gaming PC"),
            _ => panic!("a receiver that hasn't started must be NotRunning"),
        }

        // Publishing it makes the same query succeed.
        let id = c.scenes[0]
            .items
            .iter()
            .find(|i| i.name == "Gaming PC")
            .unwrap()
            .id;
        receivers.insert(id, Arc::new(FixedQuality::new(LinkQuality::default())));
        assert!(resolve_link_receiver(&c, &receivers, "Gaming PC").is_ok());
    }

    #[test]
    fn a_running_source_publishes_its_receiver_and_stopping_clears_it() {
        let env = test_env();
        let stats = Arc::new(ferrous_link::ReceiverStats::default());
        let link = FakeLink(stats.clone());

        publish_link_receiver(&env, 7, Some(&link));
        {
            let receivers = env.link_receivers.lock();
            assert!(
                receivers.contains_key(&7),
                "a link source publishes its stats"
            );
            assert_eq!(receivers[&7].quality(), LinkQuality::default());
        }

        // A non-link source (and a link source that stopped) owns no entry.
        publish_link_receiver(&env, 7, None);
        assert!(!env.link_receivers.lock().contains_key(&7));
    }

    #[test]
    fn reset_clears_only_the_quality_window() {
        let (c, id, _) = link_collection();
        let window = Arc::new(ResettableQuality(Mutex::new(synthetic_quality())));
        let mut receivers: LinkReceivers = HashMap::new();
        receivers.insert(id, window.clone() as Arc<dyn LinkQualitySource>);

        let (item, stats) = resolve_link_receiver(&c, &receivers, "Gaming PC").unwrap();
        link_receiver_quality_of(item, &*stats);
        stats.reset_quality();

        let (item, stats) = resolve_link_receiver(&c, &receivers, "Gaming PC")
            .expect("the receiver is still published: only its window was cleared");
        let info = link_receiver_quality_of(item, &*stats);
        assert_eq!(info.quality, LinkQuality::default());
        assert_eq!(info.id, id);
        assert_eq!(info.name, "Gaming PC");
        assert_eq!(info.sender, "10.0.0.2:47778");
        // Only the measurement was cleared: the receiver is still published, same handle.
        assert!(receivers.contains_key(&id));
    }
}
