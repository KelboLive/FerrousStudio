//! Settings engine tests.
//!
//! Tests settings change detection and apply guards.

use super::*;

mod settings_change_tests {
    use super::{
        publish_video, read_video, step_video, vertical_size, video_actions, video_apply,
        video_change_path, VideoActions, VideoApply, VideoChange, VideoStep,
    };
    use ferrous_core::{ConversionMode, RendererMode, VideoSettings};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn base() -> VideoSettings {
        VideoSettings::default()
    }

    #[test]
    fn nothing_changed_restarts_nothing() {
        assert_eq!(video_change_path(&base(), &base()), VideoChange::Same);
    }

    #[test]
    fn a_backend_or_device_owner_change_rebuilds_the_device() {
        let old = base();
        let mut new = old.clone();
        new.renderer = RendererMode::Cpu;
        assert_eq!(
            video_change_path(&old, &new),
            VideoChange::Rebuild,
            "the renderer mode picks the backend (and therefore the device)"
        );
        let mut new = old.clone();
        new.gpu_preview = !old.gpu_preview;
        assert_eq!(
            video_change_path(&old, &new),
            VideoChange::Rebuild,
            "gpu_preview decides whether the device is the window's"
        );
    }

    #[test]
    fn every_other_video_field_reuses_the_device() {
        // The exact cheap-path field list (R7). A new field added to `VideoSettings` must be
        // classified here deliberately: the last arm fails until it is.
        type Change = fn(&mut VideoSettings);
        let changes: [(&str, Change); 10] = [
            ("base_width", |v| v.base_width += 2),
            ("base_height", |v| v.base_height += 2),
            ("output_width", |v| v.output_width += 2),
            ("output_height", |v| v.output_height += 2),
            ("fps", |v| v.fps += 1),
            ("vertical", |v| v.vertical = Some((1080, 1920))),
            ("conversion", |v| v.conversion = ConversionMode::Ferrous),
            ("zero_copy_encoding", |v| {
                v.zero_copy_encoding = !v.zero_copy_encoding
            }),
            ("gpu_priority", |v| v.gpu_priority = !v.gpu_priority),
            ("gpu_link_frames", |v| {
                v.gpu_link_frames = !v.gpu_link_frames
            }),
        ];
        let old = base();
        for (name, change) in changes {
            let mut new = old.clone();
            change(&mut new);
            assert_ne!(new, old, "{name}: the change did not apply");
            assert_eq!(
                video_change_path(&old, &new),
                VideoChange::Reconfigure,
                "{name} must reuse the device"
            );
        }
    }

    /// R7 follow-up: the pure diff names exactly the loop steps a change needs.
    #[test]
    fn the_video_diff_names_exactly_the_steps_to_take() {
        let old = base();
        let none = video_actions(&old, &old);
        assert_eq!(none, VideoActions::default(), "neither: no step at all");
        assert!(!none.any());

        let mut faster = old.clone();
        faster.fps = 120;
        assert_eq!(
            video_actions(&old, &faster),
            VideoActions {
                fps: true,
                ..Default::default()
            },
            "fps only moves the clock"
        );

        let mut bigger = old.clone();
        bigger.base_width += 2;
        assert_eq!(
            video_actions(&old, &bigger),
            VideoActions {
                canvas: true,
                ..Default::default()
            },
            "a canvas change resizes the program canvas only"
        );

        let mut both = bigger.clone();
        both.fps = 30;
        assert_eq!(
            video_actions(&old, &both),
            VideoActions {
                fps: true,
                canvas: true,
                ..Default::default()
            },
            "both: two steps, one frame boundary"
        );

        // The vertical canvas, including its even rounding: 1921 and 1920 rows are one canvas.
        let mut odd = old.clone();
        odd.vertical = Some((1080, 1921));
        assert!(video_actions(&old, &odd).vertical);
        let mut even = old.clone();
        even.vertical = Some((1080, 1920));
        assert!(
            !video_actions(&odd, &even).vertical,
            "an odd row rounds down to the same renderer"
        );
        assert_eq!(vertical_size(Some((1080, 1921))), Some((1080, 1920)));
        assert!(
            !video_actions(&old, &even).canvas,
            "the program canvas is untouched"
        );

        // Not loop state: outputs carry their own size, and conversion/zero-copy are read by the
        // output that starts next. Changing them in the snapshot alone does nothing.
        let mut outputs = old.clone();
        outputs.output_width += 2;
        outputs.output_height += 2;
        outputs.conversion = ConversionMode::Ferrous;
        outputs.zero_copy_encoding = !old.zero_copy_encoding;
        assert_eq!(video_actions(&old, &outputs), VideoActions::default());

        // Priority is a one-way call: only turning it on is an action.
        let mut off = old.clone();
        off.gpu_priority = false;
        let mut on = off.clone();
        on.gpu_priority = true;
        assert!(video_actions(&off, &on).gpu_priority);
        assert!(
            !video_actions(&on, &off).gpu_priority,
            "there is no call that lowers it again"
        );

        let mut links = old.clone();
        links.gpu_link_frames = !old.gpu_link_frames;
        assert!(video_actions(&old, &links).link_frames);
    }

    /// R7 follow-up, mechanism: a published snapshot is applied once, even though the loop reads
    /// the slot every frame, and the generation is what decides it.
    #[test]
    fn a_generation_bump_is_applied_once() {
        let slot = Mutex::new(Arc::new(base()));
        let generation = AtomicU64::new(1);
        let (mut applied, mut applied_generation) = read_video(&slot, &generation);
        assert_eq!(applied_generation, 1);
        assert_eq!(applied.fps, base().fps);

        let mut faster = base();
        faster.fps = 30;
        publish_video(&slot, &generation, faster);
        assert_eq!(generation.load(Ordering::Acquire), 2);

        let (mut diffs, mut applied_steps) = (0u32, 0u32);
        for _ in 0..5 {
            let wanted = read_video(&slot, &generation);
            match step_video(&mut applied, &mut applied_generation, wanted, |old, new| {
                diffs += 1;
                Ok(video_actions(old, new))
            }) {
                VideoStep::Applied(actions) => {
                    assert!(actions.fps, "the only diff is the clock");
                    applied_steps += 1;
                }
                VideoStep::Idle => {}
                VideoStep::Deferred(why) => panic!("nothing refuses here: {why}"),
            }
        }
        assert_eq!(diffs, 1, "the bump is diffed exactly once");
        assert_eq!(applied_steps, 1);
        assert_eq!(applied_generation, 2);
        assert_eq!(applied.fps, 30, "the applied snapshot is the published one");
    }

    /// R7 follow-up: a resize the compositor refuses (a ring or an in-process encoder owns the
    /// canvas) applies nothing at all and is retried — it never half-moves the loop.
    #[test]
    fn a_refused_canvas_resize_defers_and_is_retried() {
        let slot = Mutex::new(Arc::new(base()));
        let generation = AtomicU64::new(1);
        let (mut applied, mut applied_generation) = read_video(&slot, &generation);

        let mut bigger = base();
        bigger.base_width = 2560;
        bigger.base_height = 1440;
        publish_video(&slot, &generation, bigger);

        // The compositor's answer while a ring is attached (`GpuCompositor::reconfigure`).
        let refused = step_video(
            &mut applied,
            &mut applied_generation,
            read_video(&slot, &generation),
            |_old, _new| {
                anyhow::bail!("a shared preview ring is attached");
            },
        );
        assert!(
            matches!(refused, VideoStep::Deferred(_)),
            "a ring-attached resize is a deferral, not an apply: {refused:?}"
        );
        assert_eq!(
            (applied.base_width, applied.base_height),
            (1920, 1080),
            "nothing moved while the output owns the canvas"
        );
        assert_eq!(applied_generation, 1, "the same generation is retried");

        // Next frame, ring gone: the identical generation now applies, once.
        let retried = step_video(
            &mut applied,
            &mut applied_generation,
            read_video(&slot, &generation),
            |old, new| Ok(video_actions(old, new)),
        );
        match retried {
            VideoStep::Applied(actions) => assert!(actions.canvas),
            other => panic!("the retry must apply the deferred resize: {other:?}"),
        }
        assert_eq!((applied.base_width, applied.base_height), (2560, 1440));
        assert_eq!(applied_generation, 2);
    }

    /// R7 follow-up: the device/owner fields keep the restart path; everything else applies in the
    /// running loop, and the A/B switch restores today's restart.
    #[test]
    fn a_renderer_or_gpu_preview_change_still_restarts() {
        let old = base();
        let mut cpu = old.clone();
        cpu.renderer = RendererMode::Cpu;
        let mut preview = old.clone();
        preview.gpu_preview = !old.gpu_preview;
        for (name, new) in [("renderer", cpu), ("gpu_preview", preview)] {
            assert_eq!(
                video_change_path(&old, &new),
                VideoChange::Rebuild,
                "{name}"
            );
            assert_eq!(
                video_apply(video_change_path(&old, &new), false, true),
                VideoApply::Restart,
                "{name} picks the device or its owner: it must re-spawn the loop"
            );
        }

        let mut faster = old.clone();
        faster.fps = 30;
        let path = video_change_path(&old, &faster);
        assert_eq!(
            video_apply(path, false, true),
            VideoApply::InPlace,
            "an fps change is applied by the running loop"
        );
        assert_eq!(
            video_apply(path, false, false),
            VideoApply::Restart,
            "FERROUS_NO_LOOP_RESTART=0 restores the restart arm of the measurement"
        );

        // Audio devices still restart, and so does an audio change that accompanies a video one.
        assert_eq!(
            video_apply(VideoChange::Same, true, true),
            VideoApply::Restart
        );
        assert_eq!(video_apply(path, true, true), VideoApply::Restart);
        assert_eq!(
            video_apply(VideoChange::Same, false, true),
            VideoApply::Nothing
        );
    }
}

mod apply_guard_tests {
    use super::*;

    /// Every live output appears in the refusal, so a caller learns what to stop. This is the
    /// predicate `Engine::apply_settings` consults before it touches the renderer/audio engine.
    #[test]
    fn a_pipeline_apply_is_refused_for_every_live_output() {
        assert_eq!(LiveOutputs::default().restart_refusal(), None);
        for (live, name) in [
            (
                LiveOutputs {
                    record: true,
                    ..Default::default()
                },
                "recording",
            ),
            (
                LiveOutputs {
                    stream: true,
                    ..Default::default()
                },
                "streaming",
            ),
            (
                LiveOutputs {
                    replay: true,
                    ..Default::default()
                },
                "the replay buffer",
            ),
            (
                LiveOutputs {
                    vcam: true,
                    ..Default::default()
                },
                "the virtual camera",
            ),
        ] {
            let refusal = live.restart_refusal().expect("a live output refuses");
            assert!(refusal.contains("before changing video or audio devices"));
            assert!(refusal.contains(name), "{refusal} names {name}");
        }
        let all = LiveOutputs {
            record: true,
            stream: true,
            replay: true,
            vcam: true,
            rehearsal: false,
        };
        assert_eq!(
            all.restart_refusal().unwrap(),
            "stop recording, streaming, the replay buffer and the virtual camera before changing \
             video or audio devices"
        );
    }

    /// A fresh `Outputs` has nothing live: an apply with no output running may restart the pipeline.
    #[test]
    fn an_idle_engine_has_no_live_outputs() {
        let live = Outputs::default().live();
        assert_eq!(live, LiveOutputs::default());
        assert_eq!(live.restart_refusal(), None);
    }
}
