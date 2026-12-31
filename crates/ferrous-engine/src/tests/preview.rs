//! Preview engine tests.
//!
//! Tests the preview pipeline: target gating, window preview clearing,
//! multiview grid layout, compose sizing, and preview tick scheduling.

use super::*;

mod preview_target_gate_tests {
    use super::preview_target_due;

    #[test]
    fn an_unheld_preview_target_does_not_compose() {
        // Ready, due, already published for this generation, nobody holds it: no work.
        assert!(!preview_target_due(true, false, true, true));
    }

    #[test]
    fn a_held_preview_target_composes_on_its_due_ticks_only() {
        assert!(preview_target_due(true, true, true, true));
        assert!(!preview_target_due(true, true, true, false));
    }

    #[test]
    fn a_generation_gets_one_frame_so_a_pane_can_acquire_it() {
        // Held or not, an unpublished generation gets a frame (otherwise nobody could ever hold it).
        assert!(preview_target_due(true, false, false, true));
    }

    #[test]
    fn no_ring_means_no_compose() {
        assert!(!preview_target_due(false, true, false, true));
        assert!(!preview_target_due(false, true, true, true));
    }

    /// The vertical shared target publishes under the same rule as the studio preview target: the
    /// first frame of a generation is published so a consumer can acquire the ring, then only a
    /// held target publishes, and only on its due ticks.
    #[test]
    fn an_unheld_vertical_target_publishes_only_the_first_frame_of_a_generation() {
        assert!(
            preview_target_due(true, false, false, true),
            "the first frame of a generation is published even while nobody holds it"
        );
        assert!(
            !preview_target_due(true, false, true, true),
            "a withheld vertical target publishes nothing after that first frame"
        );
        assert!(
            preview_target_due(true, true, true, true),
            "held: publishes"
        );
        assert!(
            !preview_target_due(true, true, true, false),
            "held: still rate-gated"
        );
        assert!(
            !preview_target_due(false, false, false, true),
            "no vertical ring, no publication"
        );
    }
}

mod multiview_grid_tests {
    use super::{
        tile_cell, tile_item, MultiviewFit, MultiviewGrid, MultiviewTileRequest,
        MultiviewTileSource, SceneCollection, SourceConfig,
    };

    fn grid(tiles: Vec<MultiviewTileRequest>) -> MultiviewGrid {
        MultiviewGrid {
            tile_width: 480,
            tile_height: 0,
            columns: 3,
            rows: 3,
            max_fps: 30,
            consumers: 1,
            tiles,
        }
    }

    #[test]
    fn the_sheet_is_the_tile_grid_at_the_canvas_aspect() {
        let g = grid(Vec::new());
        // 480 wide on a 1080p canvas: 480x270 tiles, 3x3 -> a 1440x810 sheet (16:9, like the canvas).
        assert_eq!(g.sheet_size((1920, 1080)), Some((1440, 810)));
        assert_eq!(g.sheet_size((1280, 720)), Some((1440, 810)));
        // A 4K base derives from its own aspect: still 16:9, so the same tile height.
        assert_eq!(g.sheet_size((3840, 2160)), Some((1440, 810)));
        // The tile size is the design's rule: canvas_width / 4 for a 1080p canvas.
        assert_eq!(g.tile_width, 1920 / 4);
        // An odd tile width is rounded down to an even one (a BGRA row and 4:2:0 divide evenly).
        let mut odd = grid(Vec::new());
        odd.tile_width = 481;
        assert_eq!(odd.sheet_size((1920, 1080)).map(|s| s.0), Some(1440));
        // No usable grid: no sheet, so nothing is allocated.
        let mut empty = grid(Vec::new());
        empty.columns = 0;
        assert_eq!(empty.sheet_size((1920, 1080)), None);
        let mut tiny = grid(Vec::new());
        tiny.tile_width = 8;
        assert_eq!(tiny.sheet_size((1920, 1080)), None);
    }

    #[test]
    fn a_cell_is_its_row_major_slot_in_the_sheet() {
        let tile = (480, 270);
        assert_eq!(tile_cell(0, 3, 3, tile), Some([0, 0, 480, 270]));
        assert_eq!(tile_cell(1, 3, 3, tile), Some([480, 0, 480, 270]));
        assert_eq!(tile_cell(2, 3, 3, tile), Some([960, 0, 480, 270]));
        assert_eq!(tile_cell(3, 3, 3, tile), Some([0, 270, 480, 270]));
        assert_eq!(tile_cell(8, 3, 3, tile), Some([960, 540, 480, 270]));
        // Cells outside the grid have no rectangle: the shell draws the schematic there instead.
        assert_eq!(tile_cell(9, 3, 3, tile), None);
        assert_eq!(tile_cell(0, 0, 3, tile), None);
    }

    #[test]
    fn a_tile_names_an_item_or_a_scenes_first_item() {
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let program = scenes.scenes.len();
        scenes.scenes.push(ferrous_core::Scene::new("Program"));
        let item = scenes.add_item_to(
            program,
            "Game",
            SourceConfig::TestPattern {
                width: 320,
                height: 180,
            },
        );
        let second = scenes.scenes.len();
        scenes.scenes.push(ferrous_core::Scene::new("Tile B"));
        let other = scenes.add_item_to(
            second,
            "Cam",
            SourceConfig::TestPattern {
                width: 640,
                height: 360,
            },
        );
        let source = MultiviewTileSource::Item(item);
        assert_eq!(
            tile_item(&scenes, &source).map(|i| i.id),
            Some(item),
            "an item id resolves directly"
        );
        assert_eq!(
            tile_item(&scenes, &MultiviewTileSource::Scene("Tile B".into())).map(|i| i.id),
            Some(other),
            "a scene tile is the scene's first item"
        );
        assert!(
            tile_item(&scenes, &MultiviewTileSource::Scene("Nope".into())).is_none(),
            "a missing scene serves no picture (the panel keeps the schematic there)"
        );
        assert!(tile_item(&scenes, &MultiviewTileSource::Item(0)).is_none());
    }

    #[test]
    fn the_default_fit_is_contain() {
        assert_eq!(MultiviewFit::default(), MultiviewFit::Contain);
    }
}

mod window_preview_clear_tests {
    use std::time::{Duration, Instant};

    use ferrous_core::{RendererMode, SceneCollection, Settings, VideoSettings};

    use super::{Engine, PreviewConfig};

    /// Lends the engine a DX12 device as "the window's" (the real shell does this with eframe's
    /// device). `false` on a machine with no GPU, where the test must skip.
    fn lend_a_window_device() -> bool {
        // A previous test (or a failed one) may have left a loan: start clean so this test's probe
        // creates its own device rather than reusing someone else's.
        ferrous_render::share_window_device(None);
        let (probe, _) = ferrous_render::Renderer::new(320, 180, true);
        let Some(handoff) = probe.device_handoff() else {
            return false;
        };
        ferrous_render::share_window_device(Some((
            handoff.adapter.clone(),
            handoff.device.clone(),
            handoff.queue.clone(),
        )));
        true
    }

    #[allow(clippy::field_reassign_with_default)] // the settings shape the other engine tests use
    fn settings(renderer: RendererMode) -> Settings {
        let mut settings = Settings::default();
        settings.video = VideoSettings {
            base_width: 320,
            base_height: 180,
            output_width: 320,
            output_height: 180,
            fps: 30,
            renderer,
            vertical: None,
            conversion: Default::default(),
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: true,
            gpu_link_frames: false,
        };
        settings.audio.desktop_enabled = false;
        settings.audio.mic_enabled = false;
        settings
    }

    /// The published generation, once the slot says what `want` asks for (or the last value at the
    /// deadline, so a failure reports what it actually saw).
    fn wait_for_preview(engine: &Engine, want: bool) -> Option<u64> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let got = engine.window_preview();
            if got.is_some() == want {
                return got.map(|p| p.generation);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        engine.window_preview().map(|p| p.generation)
    }

    /// GPU → CPU drops the registration; CPU → GPU publishes a generation the shell has never
    /// registered; stopping the render thread unpublishes again.
    #[test]
    fn a_cpu_switch_unpublishes_the_window_preview_and_a_gpu_switch_publishes_a_new_generation() {
        if !lend_a_window_device() {
            eprintln!("skip window-preview clear test: no DX12 device");
            return;
        }
        let mut engine = Engine::start(settings(RendererMode::Auto), SceneCollection::default());
        engine.set_preview_config(PreviewConfig {
            enabled: true,
            main: true,
            vertical: false,
            max_fps: 0,
            width: 320,
            vertical_width: 180,
        });
        let Some(first) = wait_for_preview(&engine, true) else {
            // No publication means the renderer is not on the lent device (a non-DX12 machine):
            // there is no state to assert, so skip rather than fail on setup.
            drop(engine);
            ferrous_render::share_window_device(None);
            eprintln!("skip window-preview clear test: no window-device publication");
            return;
        };
        let shared = engine.shared.clone();

        // GPU → CPU: `apply_settings` stops and joins the thread that produced the texture, and its
        // exit clears the slot. Nothing publishes a replacement (a CPU compositor has no window
        // texture), so the shell must see "none" and fall back to the uploaded frame.
        engine
            .apply_settings(settings(RendererMode::Cpu))
            .expect("the CPU switch restarts the render thread");
        assert!(
            engine.window_preview().is_none(),
            "a CPU renderer produced no window texture: the last one must not stay published"
        );

        // CPU → GPU: the new compositor takes the lent device again and publishes its own texture
        // under a generation the shell has never registered, so egui re-points.
        engine
            .apply_settings(settings(RendererMode::Auto))
            .expect("the GPU switch restarts the render thread");
        let Some(second) = wait_for_preview(&engine, true) else {
            panic!("the GPU compositor never published a window preview after the switch back");
        };
        assert_ne!(
            first, second,
            "the rebuilt compositor reused a generation the shell had already registered"
        );

        // The render thread stopping is the same statement: nothing may be left published.
        drop(engine);
        assert!(
            shared.window_preview.lock().is_none(),
            "the render thread's exit must unpublish the window previews"
        );
        ferrous_render::share_window_device(None);
    }
}

mod window_multiview_sheet_tests {
    use super::{multiview_sheet_due, window_sheet_slot};

    #[test]
    fn a_displayed_sheet_keeps_publishing_without_a_lease() {
        // (ring ready, a lease held, the shell displays it, it has published, the rate gate is due)
        //
        // This is the egui window: it samples the published slot and never acquires the ring, so
        // "displayed" is its "a window holds it". Without it an open dock would publish one frame
        // and stop, because nobody holds the ring.
        assert!(
            multiview_sheet_due(true, false, true, true, true),
            "an open dock keeps the sheet publishing"
        );
        // A closed/hidden dock says so, and idle stays idle (one frame of a generation is the only
        // exception, so a consumer can acquire a ring it has never been handed).
        assert!(!multiview_sheet_due(true, false, false, true, true));
        assert!(multiview_sheet_due(true, false, false, false, true));
        // The preview target's rules still hold unchanged.
        assert!(
            multiview_sheet_due(true, true, false, true, true),
            "a lease counts"
        );
        assert!(
            !multiview_sheet_due(true, false, true, true, false),
            "the grid's fps gate is still the bound"
        );
        assert!(
            !multiview_sheet_due(false, false, true, true, true),
            "no ring (withdrawn, CPU, or a failed allocation) is no compose"
        );
    }

    #[test]
    fn the_window_sheet_slot_is_empty_without_a_window_or_a_sheet() {
        // No grid request: no picture, whatever the compositor still holds (the withdraw drops it).
        assert!(window_sheet_slot::<u32>(false, Some((7, 11)), 3).is_none());
        // A compositor that does not draw on the window's device hands out nothing at all: the
        // shell has no texture to sample and keeps its programme picture in every tile.
        assert!(window_sheet_slot::<u32>(true, None, 0).is_none());
        // The window's device, after a sheet compose: the published slot and its identity.
        assert_eq!(
            window_sheet_slot(true, Some((7, 11)), 3),
            Some((7, 11, 3)),
            "the slot is (picture, generation, publication serial)"
        );
        // Closing the grid stops it in the same frame: the render loop's next pass sees no request
        // and no compositor texture, so the accessor answers `None` again.
        assert!(window_sheet_slot::<u32>(false, None, 0).is_none());
    }
}

mod program_studio_penalty_tests {
    use super::{preview_ring_serves_pane, studio_costs_program_readback};

    /// A ring the engine applied, on an adapter that accepted it, with one consumer: the shape the
    /// Qt pane's shared-preview path has while studio mode is on.
    fn ring_live() -> bool {
        preview_ring_serves_pane(true, true, 1)
    }

    #[test]
    fn a_studio_pane_served_by_its_ring_costs_the_program_nothing() {
        // A1: studio on, but the pane is fed by the preview target. The program keeps its pipelined
        // read-back and asks for no BGRA, so the read-back counter stays where it was.
        assert!(ring_live());
        assert!(!studio_costs_program_readback(true, ring_live()));
    }

    #[test]
    fn the_cpu_studio_fallback_keeps_the_program_readback_and_the_stall() {
        // No ring: the CPU compositor, an adapter that refused one, or a shell that never enabled
        // the target. The staging scene is composed on the CPU after the program's picture, so the
        // old penalties stay exactly as they were.
        assert!(studio_costs_program_readback(true, false));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(false, true, 1)
        ));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(true, false, 1)
        ));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(true, true, 0)
        ));
    }

    #[test]
    fn studio_off_never_pays_the_penalty() {
        // Studio off is the unchanged path whatever the preview target is doing.
        assert!(!studio_costs_program_readback(false, false));
        assert!(!studio_costs_program_readback(false, ring_live()));
    }

    #[test]
    fn a_ring_needs_a_consumer_and_adapter_support_to_serve_the_pane() {
        assert!(preview_ring_serves_pane(true, true, 1));
        assert!(
            !preview_ring_serves_pane(true, true, 0),
            "a ring with no consumer is not serving the pane"
        );
        assert!(
            !preview_ring_serves_pane(true, false, 1),
            "the CPU compositor cannot publish a ring"
        );
        assert!(
            !preview_ring_serves_pane(false, true, 1),
            "an unapplied target has no ring"
        );
    }
}

mod compose_size_tests {
    use super::*;

    #[test]
    fn a_base_consumer_keeps_the_base_canvas() {
        let base = (3840, 2160);
        assert_eq!(compose_size(base, true, Some(1280), &[(1920, 1080)]), base);
    }

    #[test]
    fn the_largest_output_wins_over_the_preview() {
        let base = (3840, 2160);
        assert_eq!(
            compose_size(base, false, Some(1280), &[(1920, 1080)]),
            (1920, 1080)
        );
        // A preview wider than the encoder output still sets the floor.
        assert_eq!(
            compose_size(base, false, Some(2560), &[(1280, 720)]),
            (2560, 1440)
        );
    }

    #[test]
    fn preview_only_composes_at_the_preview_width() {
        assert_eq!(
            compose_size((1920, 1080), false, Some(1280), &[]),
            (1280, 720)
        );
    }

    #[test]
    fn an_odd_or_cross_aspect_output_falls_back_to_base() {
        let base = (1920, 1080);
        assert_eq!(compose_size(base, false, None, &[(1024, 768)]), base);
        assert_eq!(compose_size(base, false, None, &[(1920, 1080)]), base);
        // Never above base.
        assert_eq!(compose_size(base, false, None, &[(3840, 2160)]), base);
    }

    #[test]
    fn a_small_odd_output_rounds_to_even() {
        assert_eq!(
            compose_size((1920, 1080), false, None, &[(1367, 769)]),
            (1366, 768)
        );
    }
}

mod preview_compose_width_tests {
    use super::*;

    /// The 480-pane case the cost document measured: 2x the pane, which measured 0.03 + 0.01
    /// against 0.062-0.070 for composing at the pane itself.
    #[test]
    fn a_pane_under_half_the_canvas_composes_at_twice_its_width() {
        assert_eq!(preview_compose_width(480, 1920), 960);
        assert_eq!(
            preview_compose_width(240, 1920),
            640,
            "2x 240 is below the floor"
        );
        assert_eq!(preview_compose_width(640, 2160), 1280);
    }

    /// 2x the pane would be above the canvas: keep the pane's own width. There the source is
    /// minified 2x or less, which is the same cheap regime; the canvas would only add pixels.
    #[test]
    fn a_pane_over_half_the_canvas_keeps_its_own_width() {
        assert_eq!(preview_compose_width(1280, 1920), 1280);
        assert_eq!(preview_compose_width(1920, 1920), 1920);
        // Exactly half: 2x is the canvas, which is not an upscale but is also not cheaper than a
        // 1:1 pass over a half-size canvas, so the canvas is not grown for it.
        assert_eq!(preview_compose_width(960, 1920), 960);
    }

    /// Never above the canvas (no upscale) and never below the floor, including a canvas smaller
    /// than the floor itself.
    #[test]
    fn the_canvas_is_the_ceiling_and_the_floor_is_what_fits_it() {
        assert_eq!(preview_compose_width(1024, 1280), 1024);
        assert_eq!(preview_compose_width(3840, 1920), 1920);
        assert_eq!(
            preview_compose_width(320, 480),
            480,
            "the floor clamps to the canvas"
        );
        assert_eq!(preview_compose_width(16, 16), 16);
        assert_eq!(
            preview_compose_width(480, 0),
            16,
            "a degenerate base is not a panic"
        );
    }

    /// The compose it feeds is the 2x size with the canvas' aspect, never above the base.
    #[test]
    fn the_policy_and_the_compose_size_agree() {
        let base = (1920, 1080);
        let w = preview_compose_width(480, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (960, 540));
        let w = preview_compose_width(1280, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (1280, 720));
        let w = preview_compose_width(240, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (640, 360));
    }
}

mod gpu_display_tests {
    use super::*;

    /// The figure is time per second, whatever the interval was, and absent until measured: a dock
    /// that shows "0 ms" before the first reading would claim a measurement that never happened.
    #[test]
    fn gpu_busy_is_a_rate_and_absent_until_measured() {
        let mut busy = GpuBusy::default();
        busy.frame(false, 0.0, None, [None; 4]);
        assert_eq!(busy.take(true, 1.0), None, "no timing has been read");
        busy.frame(true, 1.0, Some(3.0), [None; 4]);
        assert_eq!(busy.take(true, 2.0), Some(2.0), "4 ms over 2 s");
        // Measured since: a second with no work is a real zero.
        assert_eq!(busy.take(true, 1.0), Some(0.0));
        // Collection off forgets, so switching it back on cannot show a stale zero.
        assert_eq!(busy.take(false, 1.0), None);
        assert_eq!(busy.take(true, 1.0), None);
        // A device that times passes only: their sum stands in for the whole submission.
        busy.frame(false, 0.0, None, [Some(1.0), None, Some(0.5), None]);
        assert_eq!(busy.take(true, 1.0), Some(1.5));
    }

    /// Every setting that silently sends an NVIDIA recording through FFmpeg is named in the log.
    #[test]
    fn a_blocked_gpu_encode_says_which_setting_blocked_it() {
        let mut cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::Stream {
                url: "rtmp://x".into(),
            },
            video: Default::default(),
            encoder: Default::default(),
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: 160,
            audio_tracks: Vec::new(),
        };
        cfg.encoder.encoder = "libx264".into();
        cfg.video.zero_copy_encoding = false;
        assert_eq!(zero_copy_blocker(&cfg), None, "not an NVIDIA encoder");
        cfg.encoder.encoder = "h264_nvenc".into();
        cfg.encoder.preset = "p5".into();
        cfg.encoder.custom_args.clear();
        assert!(zero_copy_blocker(&cfg).is_some_and(|w| w.contains("off in Settings")));
        cfg.video.zero_copy_encoding = true;
        cfg.video.renderer = ferrous_core::RendererMode::Auto;
        assert_eq!(zero_copy_blocker(&cfg), None);
        cfg.encoder.custom_args = "-bf 2".into();
        assert!(zero_copy_blocker(&cfg).is_some_and(|w| w.contains("custom")));
    }
}

// `CursorOverlay` and `cursor_transform` are Windows-only in `ferrous-capture`; without this the
// crate's tests could not be built anywhere else.
#[cfg(windows)]
mod cursor_overlay_tests {
    use super::*;

    fn overlay(
        width: u32,
        height: u32,
        hotspot: (i32, i32),
        position: (i32, i32),
    ) -> ferrous_capture::CursorOverlay {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for px in pixels.as_chunks_mut::<4>().0.iter_mut() {
            px.copy_from_slice(&[0, 0, 255, 255]);
        }
        ferrous_capture::CursorOverlay {
            position,
            origin: (0, 0),
            image: std::sync::Arc::new(ferrous_capture::CursorImage {
                width,
                height,
                hotspot,
                invert: false,
                pixels,
            }),
        }
    }

    /// The pointer is placed at `position - origin - hotspot` in the source, then scaled with the
    /// source's transform. This is what makes the compositor's quad sit under the real pointer.
    #[test]
    fn the_cursor_follows_the_source_transform() {
        let o = overlay(8, 8, (2, 3), (100, 120));
        let t = cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o)
            .expect("inside the source");
        // Top-left = position - origin - hotspot: (100 - 0 - 2, 120 - 0 - 3).
        assert_eq!((t.x, t.y), (98.0, 117.0));
        assert_eq!((t.scale_x, t.scale_y), (1.0, 1.0));
        assert_eq!(t.crop, [0, 0, 0, 0]);
        assert!(matches!(t.scale_filter, ferrous_core::ScaleFilter::Point));

        // A source scaled and offset on the canvas: the pointer moves with it.
        let scaled = ferrous_core::Transform {
            x: 10.0,
            y: 20.0,
            scale_x: 2.0,
            scale_y: 0.5,
            ..ferrous_core::Transform::default()
        };
        let t = cursor_transform(&scaled, (1920, 1080), &o).expect("inside");
        assert_eq!((t.x, t.y), (10.0 + 98.0 * 2.0, 20.0 + 117.0 * 0.5));
        assert_eq!((t.scale_x, t.scale_y), (2.0, 0.5));
    }

    /// A pointer half off the source (or off the crop) draws only the visible part: the sprite's
    /// crop is the overflow, in its own pixels.
    #[test]
    fn a_pointer_at_the_edge_is_clipped_not_dropped() {
        let o = overlay(8, 8, (2, 0), (0, 10)); // image top-left at x = -2
        let t = cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o)
            .expect("partly inside");
        assert_eq!((t.x, t.y), (0.0, 10.0));
        assert_eq!(t.crop, [2, 0, 0, 0]);

        // A source cropped on its left also clips the pointer.
        let cropped = ferrous_core::Transform {
            crop: [100, 0, 0, 0],
            ..ferrous_core::Transform::default()
        };
        let o = overlay(8, 8, (0, 0), (98, 10)); // 2 px left of the visible area
        let t = cursor_transform(&cropped, (1920, 1080), &o).expect("partly inside");
        assert_eq!(t.crop[0], 2);
    }

    /// A pointer on another monitor (or outside a cropped source) draws nothing.
    #[test]
    fn a_pointer_outside_the_source_is_not_drawn() {
        let o = overlay(8, 8, (0, 0), (5000, 10));
        assert!(cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o).is_none());
        let o = overlay(8, 8, (0, 0), (10, 10));
        let cropped = ferrous_core::Transform {
            crop: [0, 0, 1910, 0], // only the left 10 px of the source is visible
            ..ferrous_core::Transform::default()
        };
        assert!(cursor_transform(&cropped, (1920, 1080), &o).is_none());
    }
}

mod preview_tick_tests {
    use super::{preview_draw_due, preview_tick_due};

    #[test]
    fn only_pipelined_readback_prepares_the_next_preview_tick() {
        assert!(!preview_draw_due(false, true, true, true));
        assert!(!preview_draw_due(false, true, false, false));
        assert!(preview_draw_due(false, true, true, false));
        assert!(preview_draw_due(true, false, true, true));

        let passes = (1..=60)
            .filter(|&tick| {
                preview_draw_due(
                    preview_tick_due(tick, 60, 30),
                    preview_tick_due(tick + 1, 60, 30),
                    true,
                    true,
                )
            })
            .count();
        assert_eq!(
            passes, 30,
            "no extra GPU preview passes between visible updates"
        );
    }

    #[test]
    fn preview_ticks_keep_the_requested_rate_and_evenly_space_updates() {
        let ticks = |fps, cap| {
            (1..=u64::from(fps))
                .filter(|&tick| preview_tick_due(tick, fps, cap))
                .collect::<Vec<_>>()
        };
        assert_eq!(ticks(60, 30), (2..=60).step_by(2).collect::<Vec<_>>());
        assert_eq!(ticks(50, 0).len(), 50);
        assert_eq!(ticks(50, 60).len(), 50);
        let due = ticks(50, 30);
        assert_eq!(due.len(), 30);
        assert!(due
            .windows(2)
            .all(|pair| (1..=2).contains(&(pair[1] - pair[0]))));
        assert_eq!(due[0] + 50 - due[29], 2);
    }
}
