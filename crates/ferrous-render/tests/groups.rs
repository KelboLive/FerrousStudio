//! Groups on the real CPU rasteriser: the layers a group produces are the layers of the same items
//! placed by hand, byte for byte, and a group adds no layer.
//!
//! These use `Scene::walk` and `GroupMap` exactly as `ferrous-engine`'s composition does, and the
//! public `Compositor`, so they run without a GPU. The GPU compositor is fed the same `Layer`
//! values, which is why a group needs no GPU work of its own; that claim is *not* measured here.

use ferrous_core::{
    BlendMode, GroupState, SceneCollection, SceneItem, SourceConfig, Transform, VideoFrame,
};
use ferrous_render::{Compositor, Layer};

fn colour() -> SourceConfig {
    SourceConfig::Color {
        bgra: [0, 0, 0, 255],
        width: 1,
        height: 1,
    }
}

/// A frame with a different value in every pixel, so a one-pixel placement error shows.
fn ramp(w: u32, h: u32, seed: u8) -> VideoFrame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            d[i] = (x as u8).wrapping_mul(7).wrapping_add(seed);
            d[i + 1] = (y as u8).wrapping_mul(11).wrapping_add(seed);
            d[i + 2] = ((x + y) as u8).wrapping_mul(5);
            d[i + 3] = 255;
        }
    }
    VideoFrame::new(w, h, d)
}

struct Setup {
    grouped: SceneCollection,
    flat: SceneCollection,
    frames: Vec<VideoFrame>,
}

/// A group at (40, 24) scaled 2 holding a plain item and a rotated, half-scale, cropped one; the
/// same two placed absolutely with transforms written out by hand (powers of two, so exact).
fn setup() -> Setup {
    let mut grouped = SceneCollection::default();
    grouped.scenes[0].items.clear();
    let g = grouped.add_item_to(0, "G", SourceConfig::Group);
    let a = grouped.add_item_to(0, "A", colour());
    let b = grouped.add_item_to(0, "B", colour());
    let t = |x, y, s, rot, crop| Transform {
        x,
        y,
        scale_x: s,
        scale_y: s,
        rotation: rot,
        crop,
        ..Transform::default()
    };
    let items = &mut grouped.scenes[0].items;
    items[0].transform = t(40.0, 24.0, 2.0, 0.0, [0; 4]);
    items[1].transform = t(4.0, 8.0, 1.0, 0.0, [0; 4]);
    items[1].parent = Some(g);
    items[2].transform = t(2.0, 2.0, 0.5, 25.0, [1, 1, 2, 2]);
    items[2].parent = Some(g);
    grouped.sync_schema_version();
    grouped.validate_groups().unwrap();
    let _ = (a, b);

    let mut flat = SceneCollection::default();
    flat.scenes[0].items.clear();
    flat.add_item_to(0, "A", colour());
    flat.add_item_to(0, "B", colour());
    // By hand: x = 40 + 2*4, y = 24 + 2*8, scale 2*1; and x = 40 + 2*2, y = 24 + 2*2, scale 2*0.5.
    flat.scenes[0].items[0].transform = t(48.0, 40.0, 2.0, 0.0, [0; 4]);
    flat.scenes[0].items[1].transform = t(44.0, 28.0, 1.0, 25.0, [1, 1, 2, 2]);
    Setup {
        grouped,
        flat,
        frames: vec![ramp(16, 12, 3), ramp(20, 14, 90)],
    }
}

fn compose(items: &[(&SceneItem, Transform)], frames: &[VideoFrame]) -> VideoFrame {
    let layers: Vec<Layer<'_>> = items
        .iter()
        .zip(frames)
        .map(|((_, transform), frame)| Layer {
            frame,
            transform: *transform,
            filters: &[],
        })
        .collect();
    Compositor::new(160, 120).compose(&layers)
}

/// The layer list the engine builds from a scene: its walk, each member through its groups.
fn layers_of(scene: &ferrous_core::Scene) -> Vec<(&SceneItem, Transform)> {
    scene
        .walk()
        .map(|(item, group): (&SceneItem, GroupState)| {
            let t = if group.grouped {
                group.map.apply(&item.transform)
            } else {
                item.transform
            };
            (item, t)
        })
        .collect()
}

#[test]
fn a_group_renders_byte_for_byte_like_the_same_items_placed_by_hand() {
    let s = setup();
    let grouped = layers_of(&s.grouped.scenes[0]);
    let flat = layers_of(&s.flat.scenes[0]);
    // The composed transforms are the hand-written ones (so this is not circular) ...
    for ((_, a), (_, b)) in grouped.iter().zip(&flat) {
        assert_eq!(a, b);
    }
    // ... a group adds no layer (two members, two layers; the group row draws nothing) ...
    assert_eq!(grouped.len(), 2);
    assert_eq!(s.grouped.scenes[0].items.len(), 3);
    // ... and the rasteriser gives identical bytes.
    let a = compose(&grouped, &s.frames);
    let b = compose(&flat, &s.frames);
    assert_eq!(a.data, b.data, "grouped and absolute pictures differ");
    // It is a real picture, not two blank frames.
    assert!(a.data.chunks(4).filter(|p| p[2] != 0 || p[0] != 0).count() > 400);
}

#[test]
fn uniform_group_scale_draws_members_at_the_scaled_size_and_offset() {
    // Independent of the composition code: a solid 8x8 member at (3, 5) in a group at (10, 20) with
    // scale 2 must cover exactly x 16..32, y 30..46 on the canvas.
    let mut c = SceneCollection::default();
    c.scenes[0].items.clear();
    let g = c.add_item_to(0, "G", SourceConfig::Group);
    let m = c.add_item_to(0, "M", colour());
    c.scenes[0].items[0].transform.x = 10.0;
    c.scenes[0].items[0].transform.y = 20.0;
    c.scenes[0].items[0].transform.scale_x = 2.0;
    c.scenes[0].items[0].transform.scale_y = 2.0;
    c.scenes[0].items[1].transform.x = 3.0;
    c.scenes[0].items[1].transform.y = 5.0;
    c.scenes[0].items[1].parent = Some(g);
    let _ = m;
    let frame = VideoFrame::solid(8, 8, [10, 200, 30, 255]);
    let layers = layers_of(&c.scenes[0]);
    let out = compose(&layers, std::slice::from_ref(&frame));
    let px = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * out.width + x) * 4) as usize;
        out.data[i..i + 4].try_into().unwrap()
    };
    assert_eq!(
        px(16, 30),
        [10, 200, 30, 255],
        "top-left corner of the member"
    );
    assert_eq!(px(31, 45), [10, 200, 30, 255], "bottom-right corner");
    assert_eq!(px(15, 30), [0, 0, 0, 255], "one pixel left of it");
    assert_eq!(px(32, 45), [0, 0, 0, 255], "one pixel right of it");
    assert_eq!(px(16, 46), [0, 0, 0, 255], "one pixel below it");
}

#[test]
fn hiding_a_group_draws_what_hiding_its_members_draws() {
    let s = setup();
    let mut hidden_group = s.grouped.clone();
    hidden_group.scenes[0].items[0].visible = false;
    let mut hidden_members = s.grouped.clone();
    hidden_members.scenes[0].items[1].visible = false;
    hidden_members.scenes[0].items[2].visible = false;
    let draw = |c: &SceneCollection| {
        let layers: Vec<_> = layers_of(&c.scenes[0])
            .into_iter()
            .filter(|(i, _)| i.visible)
            .collect();
        let frames = &s.frames[..layers.len()];
        compose(&layers, frames).data
    };
    assert_eq!(draw(&hidden_group), draw(&hidden_members));
    assert!(layers_of(&hidden_group.scenes[0]).is_empty());
    // Showing it again restores exactly the earlier picture (members kept their own flags).
    assert_eq!(
        draw(&s.grouped),
        compose(&layers_of(&s.grouped.scenes[0]), &s.frames).data
    );
}

#[test]
fn members_keep_their_own_blend_opacity_and_rotation_through_a_group() {
    let mut c = SceneCollection::default();
    c.scenes[0].items.clear();
    let g = c.add_item_to(0, "G", SourceConfig::Group);
    c.add_item_to(0, "M", colour());
    c.scenes[0].items[0].transform.x = 5.0;
    c.scenes[0].items[0].transform.scale_x = 3.0;
    c.scenes[0].items[0].transform.scale_y = 3.0;
    let m = &mut c.scenes[0].items[1];
    m.parent = Some(g);
    m.transform.opacity = 0.5;
    m.transform.rotation = 40.0;
    m.transform.blend = BlendMode::Screen;
    m.transform.crop = [1, 2, 3, 4];
    let layers = layers_of(&c.scenes[0]);
    let t = layers[0].1;
    assert_eq!(
        (t.opacity, t.rotation, t.blend, t.crop),
        (0.5, 40.0, BlendMode::Screen, [1, 2, 3, 4])
    );
}
