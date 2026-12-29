//! GPU prefix damage tests.
//!
//! Tests damage tracking and prefix-based optimization.
use super::*;

// ---- B4: static prefix ----

/// A small opaque box at `x`, the kind of dynamic layer that sits above a static background.
fn box_layer(f: &VideoFrame, x: f32) -> Layer<'_> {
    Layer {
        frame: f,
        transform: Transform {
            x,
            y: 8.0,
            ..Transform::default()
        },
        filters: &[],
    }
}

/// Our GPU prefix tests share the machine with the other GPU tests; one at a time keeps the
/// number of live devices the same as the rest of the suite.
static PREFIX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn prefix_test_lock() -> std::sync::MutexGuard<'static, ()> {
    PREFIX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True when `g` drew `layers` exactly like a full compose (prefix disabled for one frame,
/// with the compositor state restored afterwards).
fn assert_prefix_parity(g: &mut GpuCompositor, layers: &[Layer<'_>], what: &str) {
    let cached = g.compose_into(layers, Vec::new(), false);
    let full = g.compose_full_reference(layers);
    assert_eq!(
        cached.data, full.data,
        "{what}: cached prefix changed pixels"
    );
}

#[test]
fn static_prefix_hit_matches_full_compose_and_cuts_layer_draws() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    // Static background + a static overlay: two prefix layers, then one moving box.
    let logo = VideoFrame::solid(12, 10, [30, 60, 220, 255]);
    let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
    let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);
    fn set<'a>(
        bg: &'a VideoFrame,
        logo: &'a VideoFrame,
        box_: &'a VideoFrame,
        x: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            layer(bg),
            Layer {
                frame: logo,
                transform: Transform {
                    x: 4.0,
                    y: 4.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            box_layer(box_, x),
        ]
    }
    // First frame: no history, so both full-compose.
    assert_prefix_parity(&mut g, &set(&frames[0], &logo, &a, 8.0), "first frame");
    // Second: the bottom two layers are unchanged, the box moved: build the prefix once.
    assert_prefix_parity(&mut g, &set(&frames[0], &logo, &b, 12.0), "prefix build");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_builds, 1, "one precompose pass");
    assert_eq!(c.prefix_hits, 0);
    assert_eq!(c.prefix_misses, 2, "both frames had no usable cache");
    assert_eq!(c.compose_passes, 2, "one canvas pass per composed frame");
    // Full compose draws 3 layers twice; the build frame draws 1 prefix quad + 1 box
    // (the offscreen precompose is counted by prefix_builds, not layer_draws).
    assert_eq!(c.layer_draws, 3 + 2);
    // Third: a pure hit, with no upload/filter/quad for the two static layers.
    assert_prefix_parity(&mut g, &set(&frames[0], &logo, &a, 16.0), "prefix hit");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 1);
    assert_eq!(c.prefix_builds, 0);
    assert_eq!(c.prefix_misses, 0);
    assert_eq!(c.compose_passes, 1);
    assert_eq!(c.layer_draws, 2, "one prefix quad plus the moving box");
}

#[test]
fn static_prefix_invalidates_on_frame_transform_blend_and_filter_changes() {
    let Some(mut g) = gpu(64, 48) else { return };
    // This is about the passes themselves, so nothing may be answered from the store.
    g.share_sources = false;
    let _serial = prefix_test_lock();
    let frames = scene();
    let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
    let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);
    fn plain<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![layer(bg), box_layer(box_, x)]
    }
    fn moved<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform {
                    x: 3.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            box_layer(box_, x),
        ]
    }
    fn changed_blend<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform {
                    x: 3.0,
                    blend: ferrous_core::BlendMode::Screen,
                    ..Transform::default()
                },
                filters: &[],
            },
            box_layer(box_, x),
        ]
    }
    fn filtered<'a>(
        bg: &'a VideoFrame,
        filters: &'a [crate::filters::GpuFilter],
        box_: &'a VideoFrame,
        x: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform {
                    x: 3.0,
                    ..Transform::default()
                },
                filters,
            },
            box_layer(box_, x),
        ]
    }

    // Build a one-layer prefix (the background).
    assert_prefix_parity(&mut g, &plain(&frames[0], &a, 8.0), "frame change: first");
    assert_prefix_parity(&mut g, &plain(&frames[0], &b, 12.0), "frame change: build");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_builds, 1);

    // Same frame buffer, moved background: the prefix must not be reused.
    assert_prefix_parity(&mut g, &moved(&frames[0], &a, 16.0), "transform change");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 0, "a transform change is a miss");
    assert_eq!(
        c.prefix_builds, 0,
        "the first layer changed, so nothing is cached"
    );

    // A blend-mode change is part of the same transform and must also invalidate.
    assert_prefix_parity(&mut g, &moved(&frames[0], &b, 20.0), "recovery 1");
    assert_prefix_parity(&mut g, &changed_blend(&frames[0], &a, 24.0), "blend change");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 0, "a blend change is a miss");

    // Filters are part of the key and run only when the prefix is (re)built.
    let scroll = crate::filters::GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
    let filters = std::slice::from_ref(&scroll);
    assert_prefix_parity(
        &mut g,
        &filtered(&frames[0], filters, &b, 28.0),
        "filter first",
    );
    assert_prefix_parity(
        &mut g,
        &filtered(&frames[0], filters, &a, 32.0),
        "filter build",
    );
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.prefix_builds, 1,
        "the filtered background is in the prefix"
    );
    assert_eq!(c.filter_passes, 2, "the filter ran on both pre-hit frames");
    assert_prefix_parity(
        &mut g,
        &filtered(&frames[0], filters, &b, 36.0),
        "filter hit",
    );
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 1);
    assert_eq!(
        c.filter_passes, 0,
        "a hit does not re-run the prefix filter"
    );
    let scroll2 = crate::filters::GpuFilter::Scroll { dx: 9.0, dy: 0.0 };
    let filters2 = std::slice::from_ref(&scroll2);
    assert_prefix_parity(
        &mut g,
        &filtered(&frames[0], filters2, &a, 40.0),
        "filter parameter change",
    );
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 0, "a filter parameter change is a miss");
    assert_eq!(c.filter_passes, 1);
}

#[test]
fn static_prefix_invalidates_when_a_new_frame_arrives_or_layers_reorder() {
    let Some(mut g) = gpu(64, 48) else { return };
    let _serial = prefix_test_lock();
    let frames = scene();
    let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
    let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);

    // A static background, then a build, then a *new* background frame identity.
    fn set<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![layer(bg), box_layer(box_, x)]
    }
    fn reordered<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![box_layer(box_, x), layer(bg)]
    }
    assert_prefix_parity(&mut g, &set(&frames[0], &a, 8.0), "first");
    assert_prefix_parity(&mut g, &set(&frames[0], &b, 12.0), "build");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_builds, 1);
    assert_prefix_parity(&mut g, &set(&frames[1], &a, 16.0), "new background frame");
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.prefix_hits, 0,
        "a new background frame identity is a miss"
    );
    assert_eq!(c.prefix_builds, 0);

    // Reorder: the dynamic box moved below the old prefix. The common prefix is empty.
    assert_prefix_parity(&mut g, &set(&frames[1], &b, 20.0), "recovery");
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_builds, 1, "the recovery frame rebuilds the prefix");
    assert_prefix_parity(&mut g, &reordered(&frames[1], &a, 24.0), "reorder");
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.prefix_hits, 0,
        "reorder moves a dynamic layer below the prefix"
    );
    assert_eq!(c.prefix_builds, 0);
}

#[test]
fn static_prefix_falls_back_when_the_bottom_layer_is_dynamic() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let overlay = VideoFrame::solid(12, 10, [220, 220, 40, 255]);
    fn set<'a>(game: &'a VideoFrame, overlay: &'a VideoFrame) -> Vec<Layer<'a>> {
        vec![
            layer(game),
            Layer {
                frame: overlay,
                transform: Transform {
                    x: 10.0,
                    y: 10.0,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    }
    // A full-canvas game picture changes every frame: there is no static bottom layer.
    for game in [&frames[0], &frames[1], &frames[0], &frames[1]] {
        let _ = g.compose_into(&set(game, &overlay), Vec::new(), false);
    }
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 0);
    assert_eq!(c.prefix_builds, 0, "never cache the dynamic bottom layer");
    assert_eq!(c.layer_draws, 8, "every frame still draws both layers");
}

/// R14: the canvas is released when no consumer needs it, and allocated again at the same size
/// when one does. The gauge follows (`vram_canvas_bytes` is 0 while released), and composing in
/// the released state is an empty picture rather than a panic or a stale read.
#[test]
fn releasing_the_canvas_frees_its_texture_and_reallocates_it() {
    let Some(mut g) = gpu(64, 48) else { return };
    let bytes = canvas_texture_size(64, 48);
    assert!(g.canvas_in_use());
    assert_eq!(g.canvas_texture_bytes(), bytes);
    assert!(g.set_canvas_usage(false, false), "the state changed");
    assert!(!g.canvas_in_use());
    assert_eq!(g.canvas_texture_bytes(), 0);
    let frame = g.compose(&[]);
    assert!(frame.data.is_empty(), "no canvas means no picture");
    let c = g.take_pipeline_counters();
    assert_eq!(c.vram_canvas_bytes, 0, "the gauge sees the released canvas");
    assert!(
        !g.set_canvas_usage(false, false),
        "already released: no change"
    );
    assert!(
        g.set_canvas_usage(true, false),
        "a consumer brought it back"
    );
    assert!(g.canvas_in_use());
    assert_eq!(g.canvas_texture_bytes(), bytes);
    let c = g.take_pipeline_counters();
    assert_eq!(c.vram_canvas_bytes, bytes);
}

/// The reported saving: one BGRA8 canvas texture, ~15 MB at 1440p and ~8 MB at either 1080p
/// orientation.
#[test]
fn the_canvas_texture_bytes_are_the_reported_saving() {
    assert_eq!(canvas_texture_size(2560, 1440), 14_745_600);
    assert_eq!(canvas_texture_size(1920, 1080), 8_294_400);
    assert_eq!(canvas_texture_size(1080, 1920), 8_294_400);
}

#[test]
fn prefix_matching_is_anchored_to_the_canvas_size_and_layer_count() {
    let frames = scene();
    let layers = [layer(&frames[0])];
    let keys = vec![PrefixLayerKey::of(&layers[0])];
    assert!(prefix_matches(&keys, (64, 48), (64, 48), 1, &layers));
    assert!(
        !prefix_matches(&keys, (64, 48), (63, 48), 1, &layers),
        "resize"
    );
    assert!(
        !prefix_matches(&keys, (64, 48), (64, 47), 1, &layers),
        "resize"
    );
    assert!(
        !prefix_matches(&keys, (64, 48), (64, 48), 2, &layers),
        "layer count changed"
    );
    assert!(
        !prefix_matches(&keys, (64, 48), (64, 48), 1, &[]),
        "layer removed"
    );
    assert!(
        PrefixLayerKey::of(&layers[0]).matches(&layers[0]),
        "the same layer matches itself"
    );
}

// ---- B3: damage / tile compositing ----

const DW: u32 = 640;

const DH: u32 = 480;

/// A filtered static background, two static overlays and a handful of moving-box frames: the B4
/// fixture at a size that still has several 128 px tiles.
fn damage_frames() -> (VideoFrame, VideoFrame, VideoFrame, Vec<VideoFrame>) {
    let mut bg_data = vec![0u8; (DW * DH * 4) as usize];
    for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % DW as usize, i / DW as usize);
        px.copy_from_slice(&[(x % 251) as u8, (y % 241) as u8, ((x + y) % 199) as u8, 255]);
    }
    let bg = VideoFrame::new(DW, DH, bg_data);
    let logo = VideoFrame::solid(140, 90, [30, 60, 220, 255]);
    let bar = VideoFrame::solid(560, 24, [220, 180, 30, 255]);
    let boxes = (0..3)
        .map(|i| VideoFrame::solid(96, 72, [40 + i as u8 * 60, 200 - i as u8 * 50, 80, 255]))
        .collect();
    (bg, logo, bar, boxes)
}

fn damage_set<'a>(
    bg: &'a VideoFrame,
    filters: &'a [crate::filters::GpuFilter],
    logo: &'a VideoFrame,
    bar: &'a VideoFrame,
    b: &'a VideoFrame,
    x: f32,
    y: f32,
) -> Vec<Layer<'a>> {
    vec![
        Layer {
            frame: bg,
            transform: Transform::default(),
            filters,
        },
        Layer {
            frame: logo,
            transform: Transform {
                x: 24.0,
                y: 24.0,
                ..Transform::default()
            },
            filters: &[],
        },
        Layer {
            frame: bar,
            transform: Transform {
                x: 40.0,
                y: 440.0,
                ..Transform::default()
            },
            filters: &[],
        },
        Layer {
            frame: b,
            transform: Transform {
                x,
                y,
                ..Transform::default()
            },
            filters: &[],
        },
    ]
}

fn damage_bg_filter() -> crate::filters::GpuFilter {
    crate::filters::GpuFilter::ColorCorrection {
        gamma: 1.1,
        contrast: 1.05,
        brightness: 0.0,
        saturation: 1.1,
        hue_shift: 0.0,
        opacity: 1.0,
    }
}

#[test]
fn damage_rects_union_clip_and_layer_boxes() {
    let mut r = DamageRect::default();
    assert!(r.is_empty());
    r = r.union(DamageRect {
        x0: -10,
        y0: 5,
        x1: 20,
        y1: 25,
    });
    assert_eq!(
        r.clip(640, 480),
        DamageRect {
            x0: 0,
            y0: 5,
            x1: 20,
            y1: 25
        }
    );
    assert_eq!(r.union(DamageRect::default()), r, "empty union");

    // A 100x50 layer at (300,200) covers the box plus the two-pixel raster margin.
    let t = Transform {
        x: 300.0,
        y: 200.0,
        ..Transform::default()
    };
    assert_eq!(
        layer_damage(&t, 100, 50, (640, 480)),
        DamageRect {
            x0: 298,
            y0: 198,
            x1: 402,
            y1: 252
        }
    );
    // Rotation grows to the circumscribed radius (plus the shader's antialias padding).
    let rotated = Transform {
        rotation: 45.0,
        ..t
    };
    let d = layer_damage(&rotated, 100, 50, (640, 480));
    assert!(d.x0 < 298 && d.y0 < 198 && d.x1 > 402 && d.y1 > 252);
    // Fully offscreen clips away; a non-finite transform conservatively damages everything.
    let off = Transform {
        x: -500.0,
        y: -500.0,
        ..Transform::default()
    };
    assert!(layer_damage(&off, 100, 50, (640, 480)).is_empty());
    let nan = Transform {
        x: f32::NAN,
        ..Transform::default()
    };
    assert_eq!(
        layer_damage(&nan, 100, 50, (640, 480)),
        DamageRect {
            x0: 0,
            y0: 0,
            x1: 640,
            y1: 480
        }
    );
    // Cropped layers use the cropped size.
    let cropped = Transform {
        x: 0.0,
        y: 0.0,
        crop: [10, 10, 10, 10],
        ..Transform::default()
    };
    assert_eq!(
        layer_damage(&cropped, 100, 50, (640, 480)),
        DamageRect {
            x0: 0,
            y0: 0,
            x1: 82,
            y1: 32
        }
    );
}

#[test]
fn damage_tiles_match_full_compose_for_a_moving_box() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(DW, DH) else { return };
    let (bg, logo, bar, boxes) = damage_frames();
    let filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&filter);
    for i in 0..40 {
        let b = &boxes[i % boxes.len()];
        let x = 40.0 + ((i * 53) % 480) as f32;
        let y = 150.0 + ((i * 17) % 200) as f32;
        let layers = damage_set(&bg, bgf, &logo, &bar, b, x, y);
        let got = g.compose_into(&layers, Vec::new(), false);
        let want = g.compose_full_reference(&layers);
        assert_eq!(
            got.data, want.data,
            "frame {i}: tile compose changed pixels"
        );
    }
    let c = g.take_pipeline_counters();
    assert!(
        c.damage_tile_frames >= 30,
        "tile mode should engage after the first two frames: {c:?}"
    );
    assert!(
        c.damage_full_fallbacks <= 8,
        "only small damage should tile (a 50%-of-canvas hit falls back by design): {c:?}"
    );
    assert!(c.prefix_hits >= 35, "the static prefix should hit: {c:?}");
    let ratio = c.damage_tiles_drawn as f64 / c.damage_canvas_tiles_sum.max(1) as f64;
    assert!(
        ratio < 0.25,
        "a 96x72 box should damage a small part of the canvas, got {ratio:.3}"
    );
}

#[test]
fn damage_tiles_work_without_a_static_prefix() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(DW, DH) else { return };
    g.prefix_enabled = false;
    let (bg, logo, bar, boxes) = damage_frames();
    // No prefix and no filter on the bottom layer (a filter would be a dynamic layer and tile
    // mode correctly refuses it).
    let nof: &[crate::filters::GpuFilter] = &[];
    for i in 0..20 {
        let b = &boxes[i % boxes.len()];
        let x = 40.0 + ((i * 43) % 480) as f32;
        let y = 150.0 + ((i * 19) % 200) as f32;
        let layers = damage_set(&bg, nof, &logo, &bar, b, x, y);
        let got = g.compose_into(&layers, Vec::new(), false);
        let want = g.compose_full_reference(&layers);
        assert_eq!(got.data, want.data, "no-prefix frame {i}");
    }
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_hits, 0, "the prefix was disabled");
    assert_eq!(c.prefix_builds, 0);
    assert!(
        c.damage_tile_frames >= 15,
        "the clear+all-layers tile path should engage: {c:?}"
    );
}

#[test]
fn damage_tiles_stay_stale_free_over_a_long_run() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(DW, DH) else { return };
    let (bg, logo, bar, boxes) = damage_frames();
    let bg2 = VideoFrame::solid(DW, DH, [12, 160, 70, 255]);
    let filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&filter);
    for i in 0..132 {
        // A new background identity half-way through forces the full invalidation path.
        let bg_now = if i >= 66 { &bg2 } else { &bg };
        let b = &boxes[i % boxes.len()];
        let x = 40.0 + ((i * 29) % 480) as f32;
        let y = 150.0 + ((i * 11) % 200) as f32;
        let layers = damage_set(bg_now, bgf, &logo, &bar, b, x, y);
        let got = g.compose_into(&layers, Vec::new(), false);
        // Compare often through the run, and every frame at the end (where a stale region
        // would have had the most frames to persist).
        if i % 3 == 0 || i > 120 {
            let want = g.compose_full_reference(&layers);
            assert_eq!(got.data, want.data, "frame {i}: stale region");
        }
    }
    let c = g.take_pipeline_counters();
    assert!(
        c.damage_tile_frames > 100,
        "the long run should stay in tile mode: {c:?}"
    );
}

/// Warm a compositor until the static prefix hits and a moving box is composed by damage tiles.
fn warm_damage_mode(
    g: &mut GpuCompositor,
    bg: &VideoFrame,
    bgf: &[crate::filters::GpuFilter],
    logo: &VideoFrame,
    bar: &VideoFrame,
    b: &VideoFrame,
) {
    for i in 0..6 {
        let layers = damage_set(bg, bgf, logo, bar, b, 40.0 + i as f32 * 30.0, 150.0);
        g.compose_into(&layers, Vec::new(), false);
    }
    let c = g.take_pipeline_counters();
    assert!(
        c.damage_tile_frames > 0,
        "warm-up never reached tile mode: {c:?}"
    );
}

#[test]
fn damage_tile_mode_falls_back_for_rotation_blend_filters_and_transitions() {
    let _serial = prefix_test_lock();
    let (bg, logo, bar, boxes) = damage_frames();
    let filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&filter);
    let b = &boxes[0];

    // Rotated dynamic layer.
    {
        let Some(mut g) = gpu(DW, DH) else { return };
        warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
        let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 300.0, 150.0);
        layers[3].transform.rotation = 15.0;
        let got = g.compose_into(&layers, Vec::new(), false);
        let c = g.take_pipeline_counters();
        assert_eq!(c.damage_tile_frames, 0, "rotation must full-compose");
        assert!(c.damage_full_fallbacks >= 1);
        let want = g.compose_full_reference(&layers);
        assert_eq!(got.data, want.data, "rotation fallback parity");
    }
    // Non-normal blend.
    {
        let Some(mut g) = gpu(DW, DH) else { return };
        warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
        let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 330.0, 150.0);
        layers[3].transform.blend = ferrous_core::BlendMode::Screen;
        let got = g.compose_into(&layers, Vec::new(), false);
        let c = g.take_pipeline_counters();
        assert_eq!(c.damage_tile_frames, 0, "blend must full-compose");
        assert!(c.damage_full_fallbacks >= 1);
        let want = g.compose_full_reference(&layers);
        assert_eq!(got.data, want.data, "blend fallback parity");
    }
    // A filter on the moving layer (the stand-in for a spatial filter: any dynamic filter falls
    // back in this pass).
    {
        let Some(mut g) = gpu(DW, DH) else { return };
        warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
        let scroll = crate::filters::GpuFilter::Scroll { dx: 3.0, dy: 0.0 };
        let boxf = std::slice::from_ref(&scroll);
        let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 360.0, 150.0);
        layers[3].filters = boxf;
        let got = g.compose_into(&layers, Vec::new(), false);
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.damage_tile_frames, 0,
            "a filtered layer must full-compose"
        );
        assert!(c.damage_full_fallbacks >= 1);
        let want = g.compose_full_reference(&layers);
        assert_eq!(got.data, want.data, "filter fallback parity");
    }
    // Scene transition.
    {
        let Some(mut g) = gpu(DW, DH) else { return };
        warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
        g.set_transition_active(true);
        let layers = damage_set(&bg, bgf, &logo, &bar, b, 390.0, 150.0);
        let got = g.compose_into(&layers, Vec::new(), false);
        let c = g.take_pipeline_counters();
        assert_eq!(c.damage_tile_frames, 0, "a transition must full-compose");
        assert!(c.damage_full_fallbacks >= 1);
        let want = g.compose_full_reference(&layers);
        g.set_transition_active(false);
        assert_eq!(got.data, want.data, "transition fallback parity");
    }
}

/// P1-4 gives `compose_pipelined` a stale branch: a pending frame older than `PENDING_STALE_AFTER`
/// is dropped and the *current* frame is returned, so the first frame after an idle pause is the
/// new one. Two compositors fed the same frames stay in lockstep only while they cross that
/// threshold together; on a loaded machine one can drain while the other does not, and the pair
/// is then a frame apart for one iteration. Comparing those frames to each other made the test
/// fail forever once that happened, so this compares only frames where both returned the same
/// generation (their `is_current` flags agree). The stale branch is forced twice, and the
/// one-sided drain once, so both paths are covered even on an idle machine.
#[test]
fn damage_tiles_agree_with_full_compose_under_pipelining() {
    let _serial = prefix_test_lock();
    let Some(mut on) = gpu(DW, DH) else { return };
    let Some(mut off) = gpu(DW, DH) else { return };
    off.prefix_enabled = false;
    off.damage_enabled = false;
    let (bg, logo, bar, boxes) = damage_frames();
    let filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&filter);
    let idle =
        || std::time::Instant::now() - PENDING_STALE_AFTER - std::time::Duration::from_secs(1);
    let mut compared = 0usize;
    let mut stale = 0usize;
    let mut split_seen = false;
    let mut natural_skips = 0usize;
    for i in 0..24 {
        let b = &boxes[i % boxes.len()];
        let x = 40.0 + ((i * 47) % 480) as f32;
        let y = 150.0 + ((i * 13) % 200) as f32;
        let layers = damage_set(&bg, bgf, &logo, &bar, b, x, y);
        // Frames 8 and 16: both compositors sat idle past the threshold, so both drop the frame
        // in flight and hand back the current one. Frame 20: only the reference compositor
        // drained, the exact split the scheduling gap used to produce (the other one is stamped
        // fresh so this is deterministic).
        let forced_stale = i == 8 || i == 16;
        let forced_split = i == 20;
        if forced_stale {
            on.pending_since = Some(idle());
            off.pending_since = Some(idle());
        } else if forced_split {
            on.pending_since = Some(std::time::Instant::now());
            off.pending_since = Some(idle());
        }
        let (tiled, tiled_current) = on.compose_pipelined(&layers, Vec::new(), false);
        let (full, full_current) = off.compose_pipelined(&layers, Vec::new(), false);
        if forced_stale {
            assert!(
                tiled_current && full_current,
                "frame {i}: a pending frame older than the threshold must be dropped"
            );
            stale += 1;
        }
        if forced_split {
            assert!(
                !tiled_current && full_current,
                "frame {i}: only the compositor past the threshold drops its pending frame"
            );
        }
        if tiled_current != full_current {
            // One compositor crossed the threshold and the other did not. Their next frames
            // line up again (both hand back this frame), so there is nothing to compare here.
            if forced_split {
                split_seen = true;
            } else {
                natural_skips += 1;
            }
            eprintln!("frame {i}: compositors took different pipelining paths; not compared");
            continue;
        }
        if let Some(first) = tiled
            .data
            .iter()
            .zip(full.data.iter())
            .position(|(a, b)| a != b)
        {
            let differing = tiled
                .data
                .iter()
                .zip(full.data.iter())
                .filter(|(a, b)| a != b)
                .count();
            let end = (first + 4).min(tiled.data.len());
            panic!(
                "pipelined frame {i} differs at byte {first} ({differing} bytes differ): \
                     tiled {:?} vs full {:?}, both returned their current frame: {tiled_current}",
                &tiled.data[first..end],
                &full.data[first..end],
            );
        }
        compared += 1;
    }
    assert_eq!(stale, 2, "the stale branch must have been exercised");
    assert!(split_seen, "the one-sided drain must have been exercised");
    assert!(
        compared >= 18,
        "too few same-generation frames compared: {compared} of 24 ({natural_skips} natural skips)"
    );
    let counters = on.take_pipeline_counters();
    assert!(
        counters.damage_tile_frames > 0,
        "the tiled compositor never entered tile mode: {counters:?}"
    );
}

#[test]
fn damage_debug_tint_never_leaks_into_the_next_frame() {
    let _serial = prefix_test_lock();
    let Some(mut g) = gpu(DW, DH) else { return };
    let Some(mut reference) = gpu(DW, DH) else {
        return;
    };
    reference.prefix_enabled = false;
    reference.damage_enabled = false;
    let (bg, logo, bar, boxes) = damage_frames();
    let filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&filter);
    warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, &boxes[0]);

    let layers = damage_set(&bg, bgf, &logo, &bar, &boxes[1], 320.0, 150.0);
    let want = reference.compose_into(&layers, Vec::new(), false);
    g.damage_debug = true;
    let tinted = g.compose_into(&layers, Vec::new(), false);
    let c = g.take_pipeline_counters();
    assert!(c.damage_tile_frames >= 1, "debug frame should tile");
    assert_ne!(
        tinted.data, want.data,
        "the debug tint should be visible in the output"
    );
    g.damage_debug = false;
    // Same layers: no damage, so the output is the restored canvas, untouched by the tint.
    let after = g.compose_into(&layers, Vec::new(), false);
    assert_eq!(
        after.data, want.data,
        "debug tint persisted in the composed canvas"
    );
}

/// B4 measurement: a 1080p static background + two static overlays + one small moving box.
/// Run with:
/// `cargo test -p ferrous-render --release --lib static_prefix_work_report -- --ignored --nocapture`
#[test]
#[ignore = "benchmark: prints static-prefix work; run manually with --ignored --nocapture"]
fn static_prefix_work_report() {
    let _serial = prefix_test_lock();
    const W: u32 = 1920;
    const H: u32 = 1080;
    const N: usize = 180;
    let Some(mut on) = gpu(W, H) else { return };
    let Some(mut off) = gpu(W, H) else { return };
    off.prefix_enabled = false;
    off.damage_enabled = false;
    // This report measures B4 alone; B3 has its own `damage_work_report`.
    on.damage_enabled = false;
    on.set_want_bgra(false);
    off.set_want_bgra(false);
    // The report prints GPU pass time, so collect it (P1-4 keeps it off by default).
    on.set_timestamp_collection(true);
    off.set_timestamp_collection(true);

    let mut bg_data = vec![0u8; (W * H * 4) as usize];
    for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % W as usize, i / W as usize);
        px.copy_from_slice(&[
            (x * 255 / W as usize) as u8,
            (y * 255 / H as usize) as u8,
            64,
            255,
        ]);
    }
    let bg = VideoFrame::new(W, H, bg_data);
    let logo = VideoFrame::solid(480, 200, [30, 60, 220, 255]);
    let bar = VideoFrame::solid(1760, 32, [220, 180, 30, 255]);
    let bg_filter = crate::filters::GpuFilter::ColorCorrection {
        gamma: 1.1,
        contrast: 1.05,
        brightness: 0.0,
        saturation: 1.1,
        hue_shift: 0.0,
        opacity: 1.0,
    };
    let bg_filters = std::slice::from_ref(&bg_filter);
    let boxes: Vec<VideoFrame> = (0..4)
        .map(|i| VideoFrame::solid(320, 180, [40 + i as u8 * 50, 200 - i as u8 * 40, 80, 255]))
        .collect();
    fn set<'a>(
        bg: &'a VideoFrame,
        bg_filters: &'a [crate::filters::GpuFilter],
        logo: &'a VideoFrame,
        bar: &'a VideoFrame,
        box_: &'a VideoFrame,
        x: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform::default(),
                filters: bg_filters,
            },
            Layer {
                frame: logo,
                transform: Transform {
                    x: 80.0,
                    y: 70.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: bar,
                transform: Transform {
                    x: 80.0,
                    y: 1000.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: box_,
                transform: Transform {
                    x,
                    y: 700.0,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    }

    let run = |g: &mut GpuCompositor, label: &str| {
        for i in 0..30 {
            let f = &boxes[i % boxes.len()];
            let x = (i * 37 % (W as usize - 320)) as f32;
            g.compose_into(&set(&bg, bg_filters, &logo, &bar, f, x), Vec::new(), false);
        }
        // Reset the counters so the measured window is clean.
        let _ = g.take_pipeline_counters();
        let mut gpu_ms = 0.0f32;
        let mut gpu_n = 0u32;
        let t = std::time::Instant::now();
        for i in 0..N {
            let f = &boxes[(i + 30) % boxes.len()];
            let x = ((i + 30) * 37 % (W as usize - 320)) as f32;
            g.compose_into(&set(&bg, bg_filters, &logo, &bar, f, x), Vec::new(), false);
            if let Some(ms) = g.last_gpu_ms() {
                gpu_ms += ms;
                gpu_n += 1;
            }
        }
        let wall = t.elapsed().as_secs_f64() * 1000.0 / N as f64;
        // `take_pipeline_counters` returns the work since the previous take; the warmup's take
        // was reset above, so this is the measured window alone.
        let c = g.take_pipeline_counters();
        let per = |v: u64| v as f64 / N as f64;
        let gpu = (gpu_n > 0).then(|| format!(", compose GPU {:.3} ms", gpu_ms / gpu_n as f32));
        println!(
                "static prefix {label:<3} | wall {wall:6.3} ms/frame{} | compose {:.2} ({} passes), layer draws {:.2} ({}), filter {:.2}, prefix hits {:.3} ({}), misses {:.3}, builds {:.3}",
                gpu.unwrap_or_default(),
                per(c.compose_passes),
                c.compose_passes,
                per(c.layer_draws),
                c.layer_draws,
                per(c.filter_passes),
                per(c.prefix_hits),
                c.prefix_hits,
                per(c.prefix_misses),
                per(c.prefix_builds),
            );
    };
    // Baseline first, so a warm clock doesn't flatter the prefix.
    run(&mut off, "off");
    run(&mut on, "on");
}

/// P1-4 measurement: what the timestamp gate saves. The same 1080p composition is submitted N
/// times with GPU pass timestamp collection on (a Stats/Performance dock or the perf log is
/// watching) and off (nothing reads `gpu_ms`), and the render thread's wall cost per frame is
/// printed beside the per-frame resolves and reads.
/// Run with:
/// `cargo test -p ferrous-render --release --lib timestamps_work_report -- --ignored --nocapture`
#[test]
#[ignore = "benchmark: prints the cost of GPU pass timestamps; run manually with --ignored --nocapture"]
fn timestamps_work_report() {
    let _serial = prefix_test_lock();
    const W: u32 = 1920;
    const H: u32 = 1080;
    let Some(mut g) = gpu(W, H) else { return };

    let mut bg_data = vec![0u8; (W * H * 4) as usize];
    for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % W as usize, i / W as usize);
        px.copy_from_slice(&[
            (x * 255 / W as usize) as u8,
            (y * 255 / H as usize) as u8,
            64,
            255,
        ]);
    }
    let bg = VideoFrame::new(W, H, bg_data);
    let logo = VideoFrame::solid(480, 200, [30, 60, 220, 255]);
    let bar = VideoFrame::solid(1760, 32, [220, 180, 30, 255]);
    let boxes: Vec<VideoFrame> = (0..4)
        .map(|i| VideoFrame::solid(320, 180, [40 + i as u8 * 50, 200 - i as u8 * 40, 80, 255]))
        .collect();
    fn set<'a>(
        bg: &'a VideoFrame,
        logo: &'a VideoFrame,
        bar: &'a VideoFrame,
        box_: &'a VideoFrame,
        x: f32,
        y: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform::default(),
                filters: &[],
            },
            Layer {
                frame: logo,
                transform: Transform {
                    x: 40.0,
                    y: 40.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: bar,
                transform: Transform {
                    x: 80.0,
                    y: 1000.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: box_,
                transform: Transform {
                    x,
                    y,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    }

    let mut measured_gpu = true;
    // One compositor, alternating blocks: the machine may be busy with other work, so a paired
    // A/B over many short blocks is the only way to see a cost this small.
    let block = |g: &mut GpuCompositor, on: bool, frames: usize| -> (f64, f64, f64) {
        // Toggling drops any pending read; the block starts from a clean state.
        g.set_timestamp_collection(on);
        let _ = g.take_pipeline_counters();
        let t = std::time::Instant::now();
        for i in 0..frames {
            let f = &boxes[(i + 30) % boxes.len()];
            let x = ((i + 30) * 37 % (W as usize - 320)) as f32;
            g.compose_into(&set(&bg, &logo, &bar, f, x, 700.0), Vec::new(), false);
        }
        let wall = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        let c = g.take_pipeline_counters();
        let per = |v: u64| v as f64 / frames as f64;
        (wall, per(c.timestamp_resolves), per(c.timestamp_reads))
    };
    // Warm up the device and the fixture (both modes) before any block is measured.
    for _ in 0..2 {
        let _ = block(&mut g, false, 30);
        let _ = block(&mut g, true, 30);
    }
    const PAIRS: usize = 8;
    const FRAMES: usize = 60;
    let (mut sum_off, mut sum_on) = (0.0f64, 0.0f64);
    for k in 0..PAIRS {
        let (off_wall, off_ts, _) = block(&mut g, false, FRAMES);
        let (on_wall, on_ts, on_reads) = block(&mut g, true, FRAMES);
        measured_gpu = measured_gpu && on_ts > 0.0;
        sum_off += off_wall;
        sum_on += on_wall;
        println!(
                "timestamps pair {k:2} | off {off_wall:6.3} ms/frame (ts {off_ts:.2}) | on {on_wall:6.3} ms/frame (ts {on_ts:.2} resolves, {on_reads:.2} reads)"
            );
    }
    let (off_wall, on_wall) = (sum_off / PAIRS as f64, sum_on / PAIRS as f64);
    if !measured_gpu {
        eprintln!("adapter cannot write timestamps on an encoder; no timing work to show");
    }
    let delta = on_wall - off_wall;
    println!(
        "timestamps | mean off {off_wall:.3} ms/frame, on {on_wall:.3} ms/frame: the gate saves \
             {delta:.3} ms/frame of render-thread work ({:.1} ms/s at 60 fps)",
        delta * 60.0
    );
}

/// B3 measurement: the B4 fixture (filtered 1440p background, logo, bar, moving 320x180 box) with
/// a camera-like pan, comparing no-prefix, B4 and B4 + damage tiles.
/// Run with:
/// `cargo test -p ferrous-render --release --lib damage_work_report -- --ignored --nocapture`
#[test]
#[ignore = "benchmark: prints damage-tile work; run manually with --ignored --nocapture"]
fn damage_work_report() {
    let _serial = prefix_test_lock();
    const W: u32 = 2560;
    const H: u32 = 1440;
    const N: usize = 180;
    let Some(mut none) = gpu(W, H) else { return };
    let Some(mut prefix) = gpu(W, H) else { return };
    let Some(mut tiles) = gpu(W, H) else { return };
    none.prefix_enabled = false;
    none.damage_enabled = false;
    prefix.damage_enabled = false;
    for g in [&mut none, &mut prefix, &mut tiles] {
        g.set_want_bgra(false);
        // The report prints GPU pass time, so collect it (P1-4 keeps it off by default).
        g.set_timestamp_collection(true);
    }

    let mut bg_data = vec![0u8; (W * H * 4) as usize];
    for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % W as usize, i / W as usize);
        px.copy_from_slice(&[
            (x * 255 / W as usize) as u8,
            (y * 255 / H as usize) as u8,
            64,
            255,
        ]);
    }
    let bg = VideoFrame::new(W, H, bg_data);
    let logo = VideoFrame::solid(480, 200, [30, 60, 220, 255]);
    let bar = VideoFrame::solid(1760, 32, [220, 180, 30, 255]);
    let bg_filter = damage_bg_filter();
    let bgf = std::slice::from_ref(&bg_filter);
    let boxes: Vec<VideoFrame> = (0..4)
        .map(|i| VideoFrame::solid(320, 180, [40 + i as u8 * 50, 200 - i as u8 * 40, 80, 255]))
        .collect();
    fn set<'a>(
        bg: &'a VideoFrame,
        bgf: &'a [crate::filters::GpuFilter],
        logo: &'a VideoFrame,
        bar: &'a VideoFrame,
        box_: &'a VideoFrame,
        x: f32,
        y: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform::default(),
                filters: bgf,
            },
            Layer {
                frame: logo,
                transform: Transform {
                    x: 80.0,
                    y: 70.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: bar,
                transform: Transform {
                    x: 80.0,
                    y: 1360.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: box_,
                transform: Transform {
                    x,
                    y,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    }
    // A slow diagonal pan: the box moves 3x1 px per frame, like a camera or talking head.
    let pos = |i: usize| {
        (
            ((i * 3) % (W as usize - 320)) as f32,
            650.0 + ((i % 120) as f32),
        )
    };

    let run = |g: &mut GpuCompositor, label: &str, frames: &[VideoFrame]| {
        for i in 0..30 {
            let (x, y) = pos(i);
            let f = &frames[i % frames.len()];
            g.compose_into(&set(&bg, bgf, &logo, &bar, f, x, y), Vec::new(), false);
        }
        let _ = g.take_pipeline_counters();
        let mut gpu_ms = 0.0f32;
        let mut gpu_n = 0u32;
        let t = std::time::Instant::now();
        for i in 0..N {
            let (x, y) = pos(i + 30);
            let f = &frames[(i + 30) % frames.len()];
            g.compose_into(&set(&bg, bgf, &logo, &bar, f, x, y), Vec::new(), false);
            if let Some(ms) = g.last_gpu_ms() {
                gpu_ms += ms;
                gpu_n += 1;
            }
        }
        let wall = t.elapsed().as_secs_f64() * 1000.0 / N as f64;
        let c = g.take_pipeline_counters();
        let per = |v: u64| v as f64 / N as f64;
        let gpu = if gpu_n > 0 {
            format!(" | compose GPU {:.3} ms", gpu_ms / gpu_n as f32)
        } else {
            String::new()
        };
        let tile_frames = c.damage_tile_frames.max(1) as f64;
        let fraction =
            c.damage_tiles_drawn as f64 / c.damage_canvas_tiles_sum.max(1) as f64 * 100.0;
        println!(
                "damage {label:<5} | wall {wall:6.3} ms/frame{gpu} | layer draws {:.2} | tiles {:.2}/frame ({fraction:.2}% of {}), fallbacks {:.2}, prefix hits {:.2}",
                per(c.layer_draws),
                c.damage_tiles_drawn.saturating_sub(c.damage_fallback_tiles) as f64 / tile_frames,
                c.damage_canvas_tiles,
                per(c.damage_full_fallbacks),
                per(c.prefix_hits),
            );
    };
    run(&mut none, "none", &boxes);
    run(&mut prefix, "B4", &boxes);
    run(&mut tiles, "tile", &boxes);
    // The acceptance shape: a 320x240 webcam over the same static 1440p scene.
    let cam = vec![VideoFrame::solid(320, 240, [90, 160, 220, 255])];
    run(&mut tiles, "tile240", &cam);
}
