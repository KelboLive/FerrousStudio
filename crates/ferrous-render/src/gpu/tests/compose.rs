//! GPU compose tests.
//!
//! Tests scene composition, layer rendering, and transform application.
use super::*;

/// A 60 fps game under a 30 fps filtered webcam: the webcam is uploaded and filtered once per
/// webcam picture, not once per composition.
#[test]
fn a_slow_filtered_source_is_filtered_once_per_picture() {
    let Some(mut g) = gpu(64, 48) else { return };
    let f = chain();
    let cams: Vec<_> = (0..3)
        .map(|i| VideoFrame::solid(32, 24, [40 * i, 90, 160, 255]))
        .collect();
    let step = |g: &mut GpuCompositor, i: u8| {
        let game = VideoFrame::solid(64, 48, [i, 40, 80, 255]);
        let cam = Layer {
            frame: &cams[usize::from(i / 2 % 3)],
            transform: Transform::default(),
            filters: &f,
        };
        let _ = g.compose_into(&[layer(&game), cam], Vec::new(), false);
    };
    for i in 0..10 {
        step(&mut g, i);
    }
    let (passes, uploads) = (g.pipe.filter_passes, g.uploads);
    for i in 10..30 {
        step(&mut g, i);
    }
    assert_eq!(g.pipe.filter_passes - passes, 10, "20 frames, 10 pictures");
    assert_eq!(g.uploads - uploads, 20 + 10, "the game every frame");
    assert!(
        g.store.vram_bytes() <= 4 * 32 * 24 * 4,
        "a moving source goes round a few textures"
    );
}

/// A picture that does not change is sent to the GPU once, filtered or not.
#[test]
fn a_still_layer_is_uploaded_once() {
    let Some(mut g) = gpu(64, 48) else { return };
    let still = VideoFrame::solid(20, 20, [9, 8, 7, 255]);
    let mut place = Transform::default();
    for i in 0..12u8 {
        let game = VideoFrame::solid(64, 48, [i, 40, 80, 255]);
        place.x = f32::from(i);
        let mut above = layer(&still);
        above.transform = place;
        let _ = g.compose_into(&[layer(&game), above], Vec::new(), false);
    }
    assert_eq!(g.uploads, 12 + 1);
}

/// The other canvas on the same device draws what the first one made.
#[test]
fn the_second_canvas_uploads_and_filters_nothing_again() {
    let Some(mut main) = gpu(64, 48) else { return };
    let mut vertical = main.new_sharing(48, 64).expect("the same device");
    let f = chain();
    for i in 0..12u8 {
        let game = VideoFrame::solid(64, 48, [i * 9, 40, 80, 255]);
        let cam = VideoFrame::solid(32, 24, [i * 3, 90, 160, 255]);
        let layers = [
            layer(&game),
            Layer {
                frame: &cam,
                transform: Transform::default(),
                filters: &f,
            },
        ];
        let _ = main.compose_into(&layers, Vec::new(), false);
        let _ = vertical.compose_into(&layers, Vec::new(), false);
    }
    assert_eq!((main.uploads, vertical.uploads), (24, 0));
    assert_eq!(vertical.pipe.filter_passes, 0);
    assert_eq!(main.pipe.filter_passes, 12);
}

/// Random scenes on two canvases of one device, with sharing and without it: the same bytes
/// (see `ROUNDING`).
///
/// Sources change at different rates, come and go, swap places, repeat, change size and change
/// filters, and either canvas may skip a frame. Any reuse of a texture that was, or is about to
/// be, overwritten would show as a wrong picture here.
#[test]
fn sharing_never_changes_a_pixel() {
    for seed in 0..4 {
        if let Err(e) = share_random_scenes(seed, true) {
            // Tells a fault in sending changed rows from one that was there without it.
            let whole = share_random_scenes(seed, false);
            panic!("sequence {seed}: {e}\nwith whole pictures: {whole:?}");
        }
    }
}

/// Windows' software renderer (WARP) rounds a see-through filtered pixel one step differently
/// now and then when the filter ran for the other canvas, with or without partial updates. A
/// picture that is out of date is off by far more, and everywhere else it has to be exact.
const ROUNDING: u8 = if cfg!(windows) { 1 } else { 0 };

/// `said`: the sharing canvases are told which rows changed.
fn share_random_scenes(seed: u64, said: bool) -> Result<(), String> {
    use rand_like::Rng;
    mod rand_like {
        /// xorshift: a fixed sequence, so a failure repeats.
        pub struct Rng(pub u64);
        impl Rng {
            /// Deterministic value in `[0, n)` (xorshift).
            pub fn below(&mut self, n: u64) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 >> 11) % n
            }
        }
    }
    let Some(mut main) = gpu(96, 64) else {
        return Ok(());
    };
    let mut vertical = main.new_sharing(48, 80).expect("the same device");
    let mut plain_main = main.new_sharing(96, 64).expect("the same device");
    let mut plain_vertical = main.new_sharing(48, 80).expect("the same device");
    plain_main.share_sources = false;
    plain_vertical.share_sources = false;
    let mut r = Rng(0x9e37_79b9_7f4a_7c15 ^ seed.wrapping_mul(0x1234_5678_9abc_def1));
    let picture = |r: &mut Rng, size: (u32, u32)| {
        let c = [r.below(256), r.below(256), r.below(256)].map(|v| v as u8);
        let mut d = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        for i in 0..size.0 * size.1 {
            let k = (i * 7) as u8;
            d.extend_from_slice(&[c[0] ^ k, c[1].wrapping_add(k), c[2], 255]);
        }
        VideoFrame::new(size.0, size.1, d)
    };
    let nv12 = |r: &mut Rng, (w, h): (u32, u32)| {
        let n = (w * h) as usize;
        let mut d: Vec<u8> = (0..n).map(|i| (i as u64 + r.0 % 200) as u8 | 16).collect();
        d.resize(n * 3 / 2, 90 + r.below(80) as u8);
        VideoFrame::from_nv12(w, h, Arc::new(d))
    };
    let sizes = [(40, 30), (24, 24), (40, 30), (32, 20)];
    let chains = [vec![], chain().to_vec(), chain()[1..].to_vec(), vec![]];
    let mut sources: Vec<VideoFrame> = sizes.iter().map(|s| picture(&mut r, *s)).collect();
    let mut filters: Vec<usize> = vec![0, 1, 2, 3];
    for frame in 0..600 {
        for i in 0..sources.len() {
            // Source 3 is a camera in NV12; the others are pixels.
            if r.below(1 + i as u64) == 0 {
                sources[i] = if i == 3 {
                    nv12(&mut r, sizes[i])
                } else if r.below(3) != 0 {
                    // A page where only a few rows moved, and the source says which.
                    let mut data = sources[i].data.to_vec();
                    let line = sizes[i].0 as usize * 4;
                    for _ in 0..1 + r.below(2) {
                        let y = r.below(u64::from(sizes[i].1)) as usize;
                        data[y * line..][..line].fill(r.below(256) as u8);
                    }
                    let mut f = VideoFrame::new(sizes[i].0, sizes[i].1, data);
                    if said {
                        f.compare_with(&sources[i]);
                    }
                    f
                } else {
                    picture(&mut r, sizes[i])
                };
            }
        }
        if r.below(9) == 0 {
            let i = r.below(4) as usize;
            filters[i] = r.below(4) as usize;
        }
        let unsaid: Vec<VideoFrame> = sources
            .iter()
            .map(|f| VideoFrame {
                changes: None,
                ..f.clone()
            })
            .collect();
        let mut order: Vec<usize> = (0..4).filter(|_| r.below(5) != 0).collect();
        if r.below(6) == 0 {
            order.reverse();
        }
        if r.below(7) == 0 {
            order.push(r.below(4) as usize); // the same source twice
        }
        let mut layers: Vec<Layer<'_>> = order
            .iter()
            .map(|&i| Layer {
                frame: &sources[i],
                transform: Transform {
                    x: r.below(60) as f32 - 12.0,
                    y: r.below(50) as f32 - 12.0,
                    ..Default::default()
                },
                filters: &chains[filters[i]],
            })
            .collect();
        for (name, a, b) in [
            ("main", &mut main, &mut plain_main),
            ("vertical", &mut vertical, &mut plain_vertical),
        ] {
            if r.below(5) == 0 {
                continue;
            }
            let got = a.compose_into(&layers, Vec::new(), false);
            // The plain ones are not told what changed either.
            for (l, &i) in layers.iter_mut().zip(&order) {
                l.frame = &unsaid[i];
            }
            let want = b.compose_into(&layers, Vec::new(), false);
            let wrong = got
                .data
                .iter()
                .zip(want.data.iter())
                .any(|(a, b)| a.abs_diff(*b) > ROUNDING);
            if wrong {
                // A canvas that has drawn nothing yet settles which of the two is wrong.
                let mut new = b
                    .new_sharing(got.width, got.height)
                    .expect("the same device");
                new.share_sources = false;
                let truth = new.compose_into(&layers, Vec::new(), false);
                let off = |f: &VideoFrame| {
                    let line = f.width as usize * 4;
                    let wrong: Vec<(usize, u8, u8)> = f
                        .data
                        .iter()
                        .zip(truth.data.iter())
                        .enumerate()
                        .filter(|(_, (a, b))| a != b)
                        .map(|(i, (a, b))| (i, *a, *b))
                        .collect();
                    let worst = wrong.iter().map(|w| w.1.abs_diff(w.2)).max();
                    let some: Vec<_> = wrong
                        .iter()
                        .step_by(wrong.len() / 6 + 1)
                        .map(|w| (w.0 % line / 4, w.0 / line, w.0 % 4, w.1, w.2))
                        .collect();
                    format!("{} bytes off, worst {worst:?}: {some:?}", wrong.len())
                };
                let placed: Vec<_> = layers
                    .iter()
                    .map(|l| (l.transform.x, l.transform.y))
                    .collect();
                return Err(format!(
                    "frame {frame}, {name}: {order:?} at {placed:?}, filters {filters:?}\n\
                         sharing: {}\nplain: {}",
                    off(&got),
                    off(&want)
                ));
            }
            for (l, &i) in layers.iter_mut().zip(&order) {
                l.frame = &sources[i];
            }
        }
    }
    assert!(main.uploads + vertical.uploads < plain_main.uploads + plain_vertical.uploads);
    let rows = |a: &GpuCompositor| a.uploaded_rows as f64 / a.uploads as f64;
    assert!(
        !said || rows(&main) < 0.8 * rows(&plain_main),
        "only what changed is sent: {} rows a picture against {}",
        rows(&main),
        rows(&plain_main)
    );
    let passes = |a: &GpuCompositor, b: &GpuCompositor| a.pipe.filter_passes + b.pipe.filter_passes;
    assert!(passes(&main, &vertical) < passes(&plain_main, &plain_vertical));
    Ok(())
}

/// D5 of `docs/archive/AUDIT-CPU.md` §6: a moving CPU source is a new `Arc` every frame, but the
/// compositor's spare pool hands the same texture (and view) back, so the layer's bind group is
/// reused instead of being recreated per frame. Before the live-view retain this grew by one per
/// layer per frame.
#[test]
fn a_moving_source_reuses_its_layer_bind_group() {
    let Some(mut g) = gpu(64, 48) else { return };
    let mut after_warmup = 0;
    for i in 0..12u8 {
        let frame = VideoFrame::solid(64, 48, [i.saturating_mul(10), 40, 80, 255]);
        let _ = g.compose_into(&[layer(&frame)], Vec::new(), false);
        if i == 4 {
            after_warmup = g.pipe.layer_bind_groups_created;
        }
    }
    assert!(after_warmup >= 1, "the first frame creates the group");
    assert!(
        after_warmup <= 2,
        "one plan slot keeps one texture, not one per frame ({after_warmup})"
    );
    assert_eq!(
        g.pipe.layer_bind_groups_created, after_warmup,
        "frames after the warm-up reuse the group; a per-frame recreate would keep counting"
    );
}

/// A genuinely different texture (a new size needs a new view) gets its own group; the same
/// size does not.
#[test]
fn a_new_texture_size_gets_a_new_bind_group() {
    let Some(mut g) = gpu(64, 48) else { return };
    let a = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = g.compose_into(&[layer(&a)], Vec::new(), false);
    let first = g.pipe.layer_bind_groups_created;
    let b = VideoFrame::solid(64, 48, [40, 50, 60, 255]);
    let _ = g.compose_into(&[layer(&b)], Vec::new(), false);
    assert_eq!(
        g.pipe.layer_bind_groups_created, first,
        "a same-size frame reuses the spare view"
    );
    let c = VideoFrame::solid(32, 24, [70, 80, 90, 255]);
    let _ = g.compose_into(&[layer(&c)], Vec::new(), false);
    assert_eq!(
        g.pipe.layer_bind_groups_created,
        first + 1,
        "a different size is a different texture and needs a new bind group"
    );
}

/// #25: the BGRA read-back slots are lazy. A compositor with no BGRA consumer holds none of
/// that host-visible memory, and the **first frame after a consumer appears carries its
/// picture** — the buffer is allocated inside `record` before the copy is queued, so laziness
/// costs no frame. Also pins the gauge: the slots are reported as host read-back bytes, never
/// inside the VRAM estimate.
#[test]
fn the_first_frame_after_a_bgra_consumer_appears_has_its_picture() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = gpu(w, h) else { return };
    assert_eq!(
        g.host_readback_gauge(),
        (0, 0),
        "the constructor allocates no read-back slots"
    );
    g.set_want_bgra(false);
    let red = VideoFrame::solid(w, h, [0, 0, 255, 255]);
    let warm = g.compose_into(&[layer(&red)], Vec::new(), false);
    assert!(warm.data.is_empty(), "no BGRA consumer: no CPU picture");
    let after_warm = g.take_pipeline_counters();
    assert_eq!(
        (
            after_warm.host_readback_bytes,
            after_warm.host_readback_slots
        ),
        (0, 0)
    );
    let vram_before = after_warm.vram_bytes;
    // A consumer appears mid-run.
    g.set_want_bgra(true);
    let first = g.compose_into(&[layer(&red)], Vec::new(), false);
    assert_eq!(
        first.data.len(),
        (w * h * 4) as usize,
        "the first frame after the flip carries its BGRA read-back"
    );
    assert_eq!(
        &first.data[..4],
        &[0, 0, 255, 255],
        "and it is the composed picture, not an empty buffer"
    );
    let after = g.take_pipeline_counters();
    assert_eq!(
        after.bgra_readbacks, 1,
        "the flipped frame's copy was read back"
    );
    let padded_row =
        (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let want = u64::from(padded_row) * u64::from(h);
    assert_eq!(
        (after.host_readback_bytes, after.host_readback_slots),
        (want, 1),
        "the slot that copied is now counted as host-visible memory"
    );
    assert_eq!(
        after.vram_bytes, vram_before,
        "the read-back slot is host memory, not a VRAM term"
    );
    // Pipelining primes both slots, so both end up with a read-back buffer.
    let _ = g.compose_pipelined(&[layer(&red)], Vec::new(), false);
    g.discard_pending();
    assert_eq!(g.host_readback_gauge(), (2 * want, 2));
}

/// #25: a released canvas drops its read-back slots with everything else sized for it, and the
/// next allocation starts lazy again (a vertical-only or idle session pays 0).
#[test]
fn releasing_the_canvas_frees_the_readback_slots() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = gpu(w, h) else { return };
    let red = VideoFrame::solid(w, h, [0, 0, 255, 255]);
    let _ = g.compose_into(&[layer(&red)], Vec::new(), false);
    assert!(g.host_readback_gauge().0 > 0, "the default wants BGRA");
    assert!(g.set_canvas_usage(false, false), "released");
    let after = g.take_pipeline_counters();
    assert_eq!(
        (after.host_readback_bytes, after.host_readback_slots),
        (0, 0)
    );
    assert_eq!(after.vram_canvas_bytes, 0, "the canvas is gone");
    // The source cache is keyed by source identity, not canvas size: it stays (AUDIT-VRAM V1).
    // Back, with no BGRA consumer: the canvas allocates but the read-back slots stay lazy.
    assert!(g.set_canvas_usage(true, false), "reallocated");
    g.set_want_bgra(false);
    let _ = g.compose_into(&[layer(&red)], Vec::new(), false);
    assert_eq!(g.host_readback_gauge(), (0, 0));
}

/// The group cache follows the live textures: many sources stay inside live sources plus the
/// bounded spare pool, and the second frame of a 50-source scene does not grow it.
#[test]
fn a_fifty_source_scene_keeps_the_bind_group_cache_bounded() {
    let Some(mut g) = gpu(128, 72) else { return };
    for round in 0..2 {
        let frames: Vec<VideoFrame> = (0..50u8)
            .map(|i| VideoFrame::solid(128, 72, [i, round * 40, 90, 255]))
            .collect();
        let layers: Vec<Layer<'_>> = frames.iter().map(layer).collect();
        let _ = g.compose_into(&layers, Vec::new(), false);
    }
    assert!(
        g.layer_binds.len() <= 50 + SPARE_TEXTURES,
        "{} groups for 50 sources plus at most {SPARE_TEXTURES} spares",
        g.layer_binds.len()
    );
}

/// The lifetime rule: a group is kept only while its view is still one of the live textures. A
/// size change on the same slot replaces the texture, so the old view (and its group) is gone by
/// the end of that composition - a bind group never outlives the texture it samples.
#[test]
fn a_replaced_slot_texture_drops_its_bind_group_in_the_same_frame() {
    let Some(mut g) = gpu(64, 48) else { return };
    let a = VideoFrame::solid(64, 48, [9, 9, 9, 255]);
    let _ = g.compose_into(&[layer(&a)], Vec::new(), false);
    assert_eq!(g.layer_binds.len(), 1);
    let b = VideoFrame::solid(32, 24, [7, 7, 7, 255]);
    let _ = g.compose_into(&[layer(&b)], Vec::new(), false);
    assert_eq!(
        g.layer_binds.len(),
        1,
        "the replaced view's group went with its texture"
    );
    assert!(
        g.cache.keys().all(|k| *k >= SLOT_KEY),
        "the slot owns one texture, sized for the current frame"
    );
}

/// The reused texture and bind group draw the picture of the frame being composed, never the
/// one that was in the slot before it, byte for byte like a compositor that never drew the
/// old picture.
#[test]
fn a_reused_slot_draws_the_new_picture() {
    let (Some(mut g), Some(mut cold)) = (gpu(64, 48), gpu(64, 48)) else {
        return;
    };
    g.set_want_bgra(true);
    cold.set_want_bgra(true);
    let red = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
    let green = VideoFrame::solid(64, 48, [0, 255, 0, 255]);
    let first = g.compose_into(&[layer(&red)], Vec::new(), false);
    let centre = (24 * 64 + 32) * 4;
    assert_eq!(
        &first.data[centre..centre + 4],
        &[0, 0, 255, 255],
        "the first frame is red"
    );
    let reused = g.compose_into(&[layer(&green)], Vec::new(), false);
    assert_eq!(
        &reused.data[centre..centre + 4],
        &[0, 255, 0, 255],
        "the reused slot shows the new picture, not the old one"
    );
    let cold_green = cold.compose_into(&[layer(&green)], Vec::new(), false);
    assert_eq!(
        reused.data, cold_green.data,
        "a reused slot is byte-identical to a compositor that never saw the old picture"
    );
}

/// R5 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: a prefix rebuilt at the same size re-renders
/// into the texture it already has. Only the first build and the first build after a canvas
/// resize allocate one.
#[test]
fn a_prefix_rebuild_reuses_its_texture_and_a_resize_reallocates_once() {
    fn fn_l() -> fn(&VideoFrame, f32) -> Layer<'_> {
        |f, x| Layer {
            frame: f,
            transform: Transform {
                x,
                ..Transform::default()
            },
            filters: &[],
        }
    }
    let Some(mut g) = gpu(64, 48) else { return };
    let bg = varied(64, 48);
    let box_ = VideoFrame::solid(8, 8, [30, 90, 200, 255]);
    let top = VideoFrame::solid(8, 8, [200, 30, 90, 255]);
    let l = fn_l();
    // Alternating layer *counts* over the same bottom layers: after the first, every frame is a
    // Build (the cached prefix's `total_layers` no longer matches) — the "layer toggling every
    // frame" case.
    let three = [l(&bg, 0.0), l(&box_, 8.0), l(&top, 16.0)];
    let four = [l(&bg, 0.0), l(&box_, 8.0), l(&top, 16.0), l(&top, 24.0)];
    let _ = g.compose(&three);
    let _ = g.compose(&four);
    let c = g.take_pipeline_counters();
    assert_eq!(c.prefix_builds, 1, "the first build: {c:?}");
    assert_eq!(
        c.prefix_reallocations, 1,
        "the first build allocates the prefix texture"
    );
    // A toggling scene rebuilds the prefix, and none of those rebuilds allocates.
    let _ = g.compose(&three);
    let _ = g.compose(&four);
    let c = g.take_pipeline_counters();
    assert!(
        c.prefix_builds >= 1,
        "the alternating scene rebuilt the prefix: {c:?}"
    );
    assert_eq!(
        c.prefix_reallocations, 0,
        "a rebuild at the same size reuses the texture"
    );
    // Pixels and VRAM across the rebuilds: every rebuild frame is byte-identical to the same
    // layers composed with no prefix at all (a second compositor), and the prefix texture's VRAM
    // term does not grow across them (R5's contract).
    let Some(mut plain) = gpu(64, 48) else { return };
    plain.prefix_enabled = false;
    plain.damage_enabled = false;
    let first_cache = g.take_pipeline_counters().vram_cache_bytes;
    assert!(first_cache > 0, "the prefix texture is counted");
    for i in 0..8 {
        let layers: &[Layer<'_>] = if i % 2 == 0 { &three } else { &four };
        let got = g.compose(layers);
        let want = plain.compose(layers);
        assert_eq!(
            got.data, want.data,
            "rebuild frame {i} differs from the same layers with no prefix"
        );
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.vram_cache_bytes, first_cache,
            "the prefix texture's VRAM grew at frame {i}"
        );
        assert_eq!(
            c.prefix_reallocations, 0,
            "a rebuild allocated a texture at frame {i}"
        );
    }
    // A canvas resize is the one case that needs a new texture: exactly one.
    g.reconfigure(96, 64).expect("resize");
    let _ = g.compose(&three);
    let _ = g.compose(&four);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.prefix_reallocations, 1,
        "the resize reallocated exactly once: {c:?}"
    );
}

/// R6 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the preview pipeline depends on the shader,
/// the bindings and the target format — not on the pass's size — so resizing the preview
/// compiles **one** pipeline and allocates only a texture per size.
#[test]
fn a_resized_preview_reuses_its_pipeline() {
    let Some(mut g) = gpu(320, 240) else { return };
    let frame = varied(320, 240);
    let layers = [layer(&frame)];
    for width in [320u32, 240, 160] {
        g.set_preview_width(Some(width));
        let _ = g.compose(&layers);
    }
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.preview_pipelines_created, 1,
        "one pipeline for every width: {c:?}"
    );
    assert_eq!(
        c.preview_targets_created, 3,
        "a texture per preview size: {c:?}"
    );
}

/// R8 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the per-frame temporaries live in the
/// compositor's scratch and are cleared, not reallocated, so a steady frame grows none of them.
#[test]
fn a_steady_frame_grows_no_scratch() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let one = [layer(&frames[0])];
    let _ = g.compose(&one);
    let c = g.take_pipeline_counters();
    assert!(
        c.scratch_growths > 0,
        "the first frame has to allocate the scratch: {c:?}"
    );
    let _ = g.compose(&one);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.scratch_growths, 0,
        "a steady frame reuses every scratch buffer: {c:?}"
    );
    // Positive control: a scene with more layers needs more capacity again.
    let more: Vec<Layer<'_>> = frames.iter().map(layer).collect();
    let _ = g.compose(&more);
    let c = g.take_pipeline_counters();
    assert!(
        c.scratch_growths > 0,
        "a bigger scene grows the scratch: {c:?}"
    );
}

#[test]
fn gpu_transition_fade_matches_the_cpu_blend() {
    let Some(mut g) = gpu(64, 48) else { return };
    g.set_want_bgra(true);
    let a = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
    let b = VideoFrame::solid(64, 48, [255, 0, 0, 255]);
    let out = g
        .compose_transition(
            &[layer(&a)],
            &[layer(&b)],
            &TransitionKind::Fade,
            0.5,
            None,
            &[],
            Vec::new(),
            false,
        )
        .expect("a fade mixes on the GPU");
    assert_eq!((out.width, out.height), (64, 48));
    let want = crate::transitions::apply(&TransitionKind::Fade, &a, &b, 0.5);
    let worst = out
        .data
        .iter()
        .zip(want.data.iter())
        .map(|(got, expected)| (*got as i32 - *expected as i32).abs())
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 1,
        "the GPU fade differs from the CPU reference by {worst} (AC-1 allows 1)"
    );
    // The picture came back without a second read-back of either scene.
    let counters = g.take_pipeline_counters();
    assert_eq!(counters.readbacks, 1, "one program read-back, not three");
    assert_eq!(
        counters.compose_passes, 3,
        "two scene composes + one mix pass"
    );
}

/// R3 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: a transition mask is uploaded when its
/// identity changes, not every frame. `id` is the luma map's process-unique version (the engine
/// passes it), and 0 means "rebuilt every frame" (a matte video), which uploads every time.
#[test]
fn a_transition_mask_is_uploaded_once_per_version() {
    let Some(mut g) = gpu(64, 48) else { return };
    let a = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
    let b = VideoFrame::solid(64, 48, [255, 0, 0, 255]);
    let mask = vec![128u8; 64 * 48];
    let kind = TransitionKind::Luma {
        wipe: "linear-h".into(),
        image: None,
        softness: 0.08,
        invert: false,
    };
    let run = |g: &mut GpuCompositor, id: u64| {
        let _ = g.compose_transition(
            &[layer(&a)],
            &[layer(&b)],
            &kind,
            0.5,
            Some((64, 48, id, &mask)),
            &[],
            Vec::new(),
            false,
        );
        g.take_pipeline_counters().mask_uploads
    };
    assert_eq!(run(&mut g, 7), 1, "the first frame uploads the mask");
    assert_eq!(run(&mut g, 7), 0, "the same version is not uploaded again");
    assert_eq!(run(&mut g, 8), 1, "a new version uploads once");
    assert_eq!(
        run(&mut g, 0) + run(&mut g, 0),
        2,
        "id 0 (a mask rebuilt every frame) uploads every time"
    );
}

/// R3's parity proof (`CLAUDE.md`: a transition is a pixel path, so a change to it needs
/// evidence): the same frames with the mask uploaded every frame (id 0 — the old path, and still
/// the matte's path) and with it uploaded once (a stable version — what the engine passes for a
/// luma wipe) are **byte-identical**. Two compositors, so the paths never share a mask texture:
/// the first frame uploads both ways, frames 2..8 skip the upload only on the new one.
#[test]
fn skipping_a_mask_upload_leaves_every_transition_frame_identical() {
    let (w, h) = (160u32, 90u32);
    let (Some(mut old), Some(mut new)) = (gpu(w, h), gpu(w, h)) else {
        return;
    };
    let a = text_scene(w, h, 3);
    let b = VideoFrame::solid(w, h, [20, 200, 90, 255]);
    // Exactly what the engine hands the pass: the cached luma map and its version, and (for the
    // matte) a mask rebuilt per frame, which production identifies with id 0.
    let (luma, luma_version) = crate::transitions::luma_map_versioned("linear-h", None, w, h);
    let matte: Vec<u8> = (0..w * h).map(|i| ((i % w) * 255 / w) as u8).collect();
    let cases: [(&str, TransitionKind, &[u8], u64); 2] = [
        (
            "luma wipe",
            TransitionKind::Luma {
                wipe: "linear-h".into(),
                image: None,
                softness: 0.1,
                invert: false,
            },
            &luma,
            luma_version,
        ),
        (
            "matte",
            TransitionKind::Matte {
                path: std::path::PathBuf::new(),
                layout: ferrous_core::scene::MatteLayout::Luma,
                invert: false,
            },
            &matte,
            0xA11CE,
        ),
    ];
    for (name, kind, mask, version) in cases {
        let (mut uploaded_old, mut uploaded_new) = (0u64, 0u64);
        for step in 0..8 {
            let p = (step as f32 + 1.0) / 9.0;
            let o = old
                .compose_transition(
                    &[layer(&a)],
                    &[layer(&b)],
                    &kind,
                    p,
                    Some((w, h, 0, mask)),
                    &[],
                    Vec::new(),
                    false,
                )
                .expect("the every-frame path composes");
            uploaded_old += old.take_pipeline_counters().mask_uploads;
            let n = new
                .compose_transition(
                    &[layer(&a)],
                    &[layer(&b)],
                    &kind,
                    p,
                    Some((w, h, version, mask)),
                    &[],
                    Vec::new(),
                    false,
                )
                .expect("the version-keyed path composes");
            uploaded_new += new.take_pipeline_counters().mask_uploads;
            assert_eq!(
                o.data, n.data,
                "{name}: frame {step} at p={p} is not byte-identical"
            );
        }
        assert_eq!(uploaded_old, 8, "{name}: the old path uploads every frame");
        assert_eq!(
            uploaded_new, 1,
            "{name}: the version-keyed path uploads once"
        );
    }
}

/// R8's parity and truncation: a compositor that has grown its scratch on a 5-layer scene must
/// draw **exactly** the current scene after a change to 2 layers — a reused vector that was not
/// truncated would keep a stale layer on screen — and a warmed compositor's picture is
/// byte-identical to a cold one's for the same layers.
#[test]
fn a_reused_compose_scratch_draws_exactly_the_current_scene() {
    let Some(mut warm) = gpu(64, 48) else { return };
    let Some(mut cold) = gpu(64, 48) else { return };
    let frames: Vec<VideoFrame> = (0..5)
        .map(|i| VideoFrame::solid(16, 16, [30 + i * 40, 200 - i * 30, 60 + i * 25, 255]))
        .collect();
    let place = |i: usize| Layer {
        frame: &frames[i],
        transform: Transform {
            x: 4.0 + 10.0 * i as f32,
            y: 6.0,
            ..Transform::default()
        },
        filters: &[],
    };
    let big: Vec<Layer<'_>> = (0..5).map(place).collect();
    let small: Vec<Layer<'_>> = (0..2).map(place).collect();

    // Grow the scratch on the 5-layer scene, then change to two layers.
    let _ = warm.compose(&big);
    let _ = warm.take_pipeline_counters();
    let got = warm.compose(&small);
    let want = cold.compose(&small);
    assert_eq!(
        got.data, want.data,
        "a reused compose scratch kept a layer the scene no longer has"
    );
    let c = warm.take_pipeline_counters();
    assert_eq!(c.layer_draws, 2, "only the two current layers were drawn");

    // The big scene again, on the same warmed scratch: identical to a cold compositor's.
    let a = warm.compose(&big);
    let b = cold.compose(&big);
    assert_eq!(a.data, b.data, "a reused scratch changed the picture");
}

/// R6's parity and cost: a preview resize reuses the pipeline, draws the same pixels a fresh pass
/// at that size draws, and the resize costs a texture (no compile). The compile it skips is
/// measured for the report.
#[test]
fn a_preview_resize_reuses_the_pipeline_and_draws_the_same_pixels() {
    let Some(mut g) = gpu(320, 240) else { return };
    let Some(mut fresh) = gpu(320, 240) else {
        return;
    };
    let frame = varied(320, 240);
    let layers = [layer(&frame)];

    g.set_preview_width(Some(320));
    let _ = g.compose(&layers);
    let first = g.take_pipeline_counters();
    assert_eq!(
        first.preview_pipelines_created, 1,
        "the first preview compiles the one pipeline"
    );
    g.set_preview_width(Some(240));
    let _ = g.compose(&layers);
    let (w, h) = g.preview_size().expect("a preview target");
    let after_resize = read_preview(&g, w, h);

    fresh.set_preview_width(Some(240));
    let _ = fresh.compose(&layers);
    let (fw, fh) = fresh.preview_size().expect("a preview target");
    assert_eq!((fw, fh), (w, h), "the two passes are the same size");
    let fresh_pixels = read_preview(&fresh, fw, fh);
    assert_eq!(
        after_resize, fresh_pixels,
        "a resized preview differs from a fresh pass at the new size"
    );

    let c = g.take_pipeline_counters();
    assert_eq!(
        c.preview_pipelines_created, 0,
        "the resize compiled nothing"
    );
    assert_eq!(c.preview_targets_created, 1, "the resize's new texture");

    // What a size change costs now (a texture + a bind group) vs what it used to pay (a pipeline
    // compile). Apples to apples: `ensure_preview_pass` is the resize path exactly.
    let t = std::time::Instant::now();
    for i in 0..8u32 {
        g.ensure_preview_pass(200 + i * 8, 150 + i * 6);
    }
    let resize_ms = t.elapsed().as_secs_f64() * 1000.0 / 8.0;
    let device = &g.device;
    let t = std::time::Instant::now();
    for _ in 0..8 {
        let _ = PreviewPipeline::new(device, wgpu::TextureFormat::Rgba8Unorm);
    }
    let compile_ms = t.elapsed().as_secs_f64() * 1000.0 / 8.0;
    eprintln!(
        "preview: size change {resize_ms:.3} ms (texture + bind group) vs {compile_ms:.3} ms \
             per pipeline compile (the work it no longer does)"
    );
    assert!(
        resize_ms < compile_ms.max(0.5),
        "a resize should be a texture, not a compile: {resize_ms:.3} vs {compile_ms:.3} ms"
    );
}

// ---- the preview compose size against an exact box reference ----

/// A deliberately hard card for the compose-size comparison: a 1-px checker (worst case for a
/// sparse tap), a frequency sweep, and a vertical ramp. BGRA, as a `VideoFrame` carries it.
fn hard_card(w: u32, h: u32) -> VideoFrame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let checker = if (x + y) % 2 == 0 { 255 } else { 0 };
            let sweep = ((f64::from(x) / f64::from(w) * 41.0).fract() * 255.0) as u8;
            let ramp = (u64::from(y) * 255 / u64::from(h.max(1))) as u8;
            d[i..i + 4].copy_from_slice(&[sweep, ramp, checker, 255]);
        }
    }
    VideoFrame::new(w, h, d)
}

/// The exact area average of a `src_w x src_h` card at `out_w x out_h`, sampled where the
/// output pixel's footprint falls, in the preview target's channel order (RGBA).
///
/// Each output pixel averages the 4x4 (or 2x2) grid of *bilinear* samples that a correct box
/// kernel takes. With `shift` in source texels the grid lands off the texel centres, which is
/// the moving-source alignment the preview actually sees. This is the "box kernel" reference
/// the cost document compares against, computed on the CPU.
fn box_reference(src: &VideoFrame, out_w: u32, out_h: u32, shift: f64) -> Vec<u8> {
    let (sw, sh) = (src.width, src.height);
    let fx = f64::from(sw) / f64::from(out_w);
    let fy = f64::from(sh) / f64::from(out_h);
    let taps = fx.round().max(1.0) as u32;
    let texel = |x: i64, y: i64| {
        let x = x.clamp(0, i64::from(sw) - 1) as u32;
        let y = y.clamp(0, i64::from(sh) - 1) as u32;
        let i = ((y * sw + x) * 4) as usize;
        // BGRA -> RGBA, the preview's order.
        [
            f64::from(src.data[i + 2]),
            f64::from(src.data[i + 1]),
            f64::from(src.data[i]),
        ]
    };
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];
    for oy in 0..out_h {
        for ox in 0..out_w {
            let mut acc = [0.0f64; 3];
            for j in 0..taps {
                for i in 0..taps {
                    // The sample's position in source texel coordinates (texel centres sit at
                    // k + 0.5), relative to the output pixel's own centre.
                    let sx =
                        (f64::from(ox) + (f64::from(i) + 0.5) / f64::from(taps)) * fx - 0.5 + shift;
                    let sy = (f64::from(oy) + (f64::from(j) + 0.5) / f64::from(taps)) * fy - 0.5;
                    let (x0, y0) = (sx.floor(), sy.floor());
                    let (ax, ay) = (sx - x0, sy - y0);
                    let (x0, y0) = (x0 as i64, y0 as i64);
                    let p00 = texel(x0, y0);
                    let p10 = texel(x0 + 1, y0);
                    let p01 = texel(x0, y0 + 1);
                    let p11 = texel(x0 + 1, y0 + 1);
                    for c in 0..3 {
                        let top = p00[c] * (1.0 - ax) + p10[c] * ax;
                        let bottom = p01[c] * (1.0 - ax) + p11[c] * ax;
                        acc[c] += top * (1.0 - ay) + bottom * ay;
                    }
                }
            }
            let n = f64::from(taps * taps);
            let o = ((oy * out_w + ox) * 4) as usize;
            for c in 0..3 {
                out[o + c] = (acc[c] / n).round().clamp(0.0, 255.0) as u8;
            }
            out[o + 3] = 255;
        }
    }
    out
}

/// PSNR over the colour channels of two RGBA buffers.
fn psnr_rgb(a: &[u8], b: &[u8]) -> f64 {
    let mut sum = 0.0;
    let mut n = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        for c in 0..3 {
            let d = f64::from(pa[c]) - f64::from(pb[c]);
            sum += d * d;
            n += 1;
        }
    }
    let mse = sum / n.max(1) as f64;
    if mse <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

/// The preview's compose-size policy (P0-6) buys 3D time with an extra area pass; this is the
/// picture half of that trade, measured against the exact box kernel rather than argued.
///
/// Both shapes draw the same 1920x1080 card into a 480x270 pane: composing at the pane (the old
/// policy) minifies 4x inside the compose's layer scaler; composing at 2x the pane (960) then
/// reducing 2x in the preview pass averages in two steps. Checked aligned and with the source
/// sitting 1.2 texels off the tap grid (the moving-source case).
#[test]
fn a_2x_preview_compose_is_at_least_as_good_as_a_1x_one_against_the_box_kernel() {
    let (sw, sh) = (1920u32, 1080u32);
    let src = hard_card(sw, sh);
    let (pw, ph) = (480u32, 270u32);
    let canvas = |g: &mut GpuCompositor, w: u32, h: u32, shift: f64| {
        g.set_preview_width(Some(pw));
        let t = ferrous_core::Transform {
            // A source offset of `shift` texels, expressed in this canvas' pixels.
            x: (shift * f64::from(w) / f64::from(sw)) as f32,
            y: 0.0,
            ..ferrous_core::Transform::fit_to(sw, sh, w, h)
        };
        let out = g.compose(&[Layer {
            frame: &src,
            transform: t,
            filters: &[],
        }]);
        assert!(out.data.len() > 4, "the compose ran");
        read_preview(g, pw, ph)
    };
    for shift in [0.0f64, 1.2] {
        let Some(mut one) = gpu(pw, ph) else { return };
        let Some(mut two) = gpu(pw * 2, ph * 2) else {
            return;
        };
        let a = canvas(&mut one, pw, ph, shift);
        let b = canvas(&mut two, pw * 2, ph * 2, shift);
        let want = box_reference(&src, pw, ph, shift);
        let (pa, pb, ab) = (psnr_rgb(&a, &want), psnr_rgb(&b, &want), psnr_rgb(&a, &b));
        eprintln!(
            "preview picture, source {sw}x{sh} -> pane {pw}x{ph}, shift {shift} texels, vs the \
                 exact box kernel: compose at {pw} {pa:.2} dB, compose at {} + 2x pass {pb:.2} dB, \
                 the two against each other {ab:.2} dB",
            pw * 2
        );
        assert!(
            pb + 0.5 >= pa,
            "the 2x compose lost picture quality at shift {shift}: {pb:.2} dB vs {pa:.2}"
        );
        assert!(pb > 20.0, "the 2x path is not a picture: {pb:.2} dB");
    }
}

/// R13's still-open half, tested on the compositor: an **auxiliary** composition on the same
/// compositor costs the next program frame its one compose (it overwrote the canvas — A4's cost)
/// but **not** a second one or a prefix rebuild, and the program picture is byte-identical.
#[test]
fn an_aux_compose_costs_the_program_frame_one_compose_not_two() {
    let Some(mut g) = gpu(64, 48) else { return };
    let Some(mut cold) = gpu(64, 48) else { return };
    let bg = varied(64, 48);
    let box_ = VideoFrame::solid(8, 8, [30, 90, 200, 255]);
    let program = [
        layer(&bg),
        Layer {
            frame: &box_,
            transform: Transform {
                x: 8.0,
                ..Transform::default()
            },
            filters: &[],
        },
    ];
    // Two identical program frames: the second draws nothing (tile mode / prefix reuse).
    let _ = g.compose(&program);
    let steady = g.compose(&program);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.compose_draws, 1,
        "the second identical program frame drew nothing: {c:?}"
    );
    let want = cold.compose(&program);
    assert_eq!(steady.data, want.data, "the steady program picture");

    // An auxiliary composition of a different picture, on this compositor, then a program frame.
    let _ = g.compose(&[layer(&box_)]);
    let aux = g.take_pipeline_counters();
    assert_eq!(aux.compose_draws, 1, "the aux compose is one draw: {aux:?}");
    let after = g.compose(&program);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.compose_draws, 1,
        "the aux compose cost the program frame more than one compose: {c:?}"
    );
    assert_eq!(c.prefix_builds, 0, "no prefix rebuild was forced: {c:?}");
    assert_eq!(
        after.data, want.data,
        "the program picture after an aux compose is not the program's"
    );
}

/// R7 follow-up: the vertical canvas's renderer shares the program's **device** — the toggle that
/// used to create a second D3D12 device (seconds of driver/GPU work, two devices at the peak)
/// now creates none. Holds the test-only device-creation lock so the process-wide counter cannot
/// move under another test's device.
#[test]
fn a_shared_vertical_renderer_creates_no_device() {
    let Some(program) = gpu(64, 48) else { return };
    let _creating = device_creation_lock();
    let before = super::device_creations();
    let mut previous = program.device_serial();
    for i in 0..5u32 {
        let shared = program
            .new_sharing(1080, 1920)
            .expect("a sibling on the program's device");
        assert_eq!(
            shared.device_serial(),
            program.device_serial(),
            "toggle {i}: a different device"
        );
        assert_eq!(shared.adapter_name(), program.adapter_name());
        previous = shared.device_serial();
    }
    assert_eq!(
        previous,
        program.device_serial(),
        "the same device throughout"
    );
    assert_eq!(
        super::device_creations(),
        before,
        "a vertical toggle created a device"
    );
}

/// R7 follow-up parity: the vertical canvas on the shared device draws exactly what it drew on a
/// device of its own — same scene, same layers, byte for byte.
#[test]
fn a_shared_device_draws_the_same_pixels_as_its_own_device() {
    let Some(program) = gpu(64, 48) else { return };
    let Some(mut fresh) = gpu(64, 48) else { return };
    let mut shared = program
        .new_sharing(64, 48)
        .expect("a sibling on the program's device");
    let a = varied(64, 48);
    let b = VideoFrame::solid(16, 16, [10, 200, 90, 255]);
    let layers = [
        layer(&a),
        Layer {
            frame: &b,
            transform: Transform {
                x: 12.0,
                y: 8.0,
                ..Transform::default()
            },
            filters: &[],
        },
    ];
    let shared_out = shared.compose(&layers);
    let fresh_out = fresh.compose(&layers);
    assert_eq!(
        shared_out.data, fresh_out.data,
        "the shared-device canvas differs from a dedicated device's"
    );
}

/// What a vertical toggle costs now vs what it used to: the shared-device build (its pipelines,
/// canvas, read-back slots) against a full `Renderer::new` at the same size (a second device plus
/// the same pipelines). The number goes to `--nocapture`; the test only keeps them in the same
/// order of magnitude so a regression to a device per toggle shows up.
#[test]
fn a_vertical_toggle_does_not_create_a_device_timing() {
    let Some(program) = gpu(64, 48) else { return };
    let (w, h) = (1080u32, 1920u32);
    let t = std::time::Instant::now();
    let shared = program.new_sharing(w, h).expect("a sibling");
    let shared_ms = t.elapsed().as_secs_f64() * 1000.0;
    drop(shared);
    let t = std::time::Instant::now();
    let own = Renderer::new(w, h, true);
    let own_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(
        own.0.device_serial() != program.device_serial() || !own.0.is_gpu(),
        "the comparison must build its own device (or fall back to the CPU)"
    );
    eprintln!(
        "vertical toggle: shared device {shared_ms:.3} ms (pipelines + canvas, no device) vs \
             own device {own_ms:.3} ms (device + pipelines)"
    );
    assert!(
        shared_ms < 250.0,
        "a shared-device toggle took {shared_ms:.3} ms: it must not be a device init"
    );
}

#[test]
fn a_cut_never_makes_the_mix_pipeline() {
    let Some(mut g) = gpu(64, 48) else { return };
    let a = VideoFrame::solid(64, 48, [0, 0, 0, 255]);
    let b = VideoFrame::solid(64, 48, [255, 255, 255, 255]);
    assert!(g
        .compose_transition(
            &[layer(&a)],
            &[layer(&b)],
            &TransitionKind::Cut,
            0.5,
            None,
            &[],
            Vec::new(),
            false,
        )
        .is_none());
    assert!(
        g.transition.is_none(),
        "a cut allocates no scratch pictures"
    );
}

#[test]
fn nv12_matches_a_reference_conversion() {
    let Some(mut g) = nv12_gpu(64, 48) else {
        return;
    };
    let frames = scene();
    let out = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    let nv12 = out.nv12.expect("nv12 requested");
    assert_eq!(nv12.len(), 64 * 48 * 3 / 2);
    let bgra = &out.data;
    let mut worst = 0i32;
    for y in 0..48usize {
        for x in 0..64usize {
            let i = (y * 64 + x) * 4;
            let (b, gg, r) = (
                bgra[i] as f32 / 255.0,
                bgra[i + 1] as f32 / 255.0,
                bgra[i + 2] as f32 / 255.0,
            );
            let want = 16.0 + 219.0 * (0.2126 * r + 0.7152 * gg + 0.0722 * b);
            worst = worst.max((nv12[y * 64 + x] as f32 - want).abs().round() as i32);
        }
    }
    assert!(worst <= 2, "luma off by {worst}");
    // Chroma of a 2x2 block: the average colour, converted.
    let (mut cb_worst, mut cr_worst) = (0i32, 0i32);
    for by in 0..24usize {
        for bx in 0..32usize {
            let (mut r, mut gg, mut b) = (0.0, 0.0, 0.0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let i = ((by * 2 + dy) * 64 + bx * 2 + dx) * 4;
                b += bgra[i] as f32 / 255.0 / 4.0;
                gg += bgra[i + 1] as f32 / 255.0 / 4.0;
                r += bgra[i + 2] as f32 / 255.0 / 4.0;
            }
            let y = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
            let (cb, cr) = (
                128.0 + 224.0 * (b - y) / 1.8556,
                128.0 + 224.0 * (r - y) / 1.5748,
            );
            let o = 64 * 48 + (by * 32 + bx) * 2;
            cb_worst = cb_worst.max((nv12[o] as f32 - cb).abs().round() as i32);
            cr_worst = cr_worst.max((nv12[o + 1] as f32 - cr).abs().round() as i32);
        }
    }
    assert!(
        cb_worst <= 3 && cr_worst <= 3,
        "chroma off by {cb_worst}/{cr_worst}"
    );
}

/// R10 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the NV12 encode's two passes write every
/// texel of their targets, so their `LoadOp::Clear` was dead fill (3.11 MB per converted frame at
/// 1080p). The fill-and-check proof: encode pure **blue**, then encode pure **red** over it, and
/// require the red output to be byte-identical to a red encode over a cleared target. The two
/// colours' Y and UV planes differ at *every* byte (red vs blue in BT.709 limited range), so a
/// texel the quad failed to rewrite would keep blue's value and the comparison would fail.
#[test]
fn the_nv12_encode_overwrites_every_texel_of_both_planes() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = nv12_gpu(w, h) else { return };
    let red = VideoFrame::solid(w, h, [0, 0, 255, 255]);
    let blue = VideoFrame::solid(w, h, [255, 0, 0, 255]);
    let encode = |g: &mut GpuCompositor, f: &VideoFrame| {
        let out = g.compose_into(&[layer(f)], Vec::new(), true);
        (
            out.data.to_vec(),
            out.nv12.as_ref().expect("nv12 requested").to_vec(),
        )
    };
    let red_ref = encode(&mut g, &red);
    let blue_ref = encode(&mut g, &blue);
    // Whatever the second encode does not rewrite keeps blue's value. Verify the two
    // conversions really do differ at every byte of both planes, so that is a complete proof.
    let (y_r, uv_r, _) = nv12_reference(&red_ref.0, w, h);
    let (y_b, uv_b, _) = nv12_reference(&blue_ref.0, w, h);
    assert!(
        y_r.iter().zip(&y_b).all(|(a, b)| a != b),
        "the two Y planes must differ at every byte"
    );
    assert!(
        uv_r.iter().zip(&uv_b).all(|(a, b)| a != b),
        "the two UV planes must differ at every byte"
    );
    // Red encoded over a target that holds blue: still exactly the red picture.
    let over = encode(&mut g, &red);
    assert_eq!(
        over.1, red_ref.1,
        "a texel the quad did not rewrite kept blue's value: the clear was doing work"
    );
    assert_ne!(
        red_ref.1, blue_ref.1,
        "the two encodings are different pictures"
    );
    // And the planes are still the reference conversion of the canvas.
    let (_, uv_worst, _) = plane_diff(&over.1[(w * h) as usize..], &uv_r);
    assert!(
        uv_worst <= 2,
        "the UV plane is not the block average: {uv_worst}"
    );
}

/// R11 (preview): the preview pass is one triangle strip at the clip-space corners, so its quad
/// covers every pixel centre of the target and the `LoadOp::Clear` was dead fill. This is the
/// geometry half of the proof and it needs no device, so it always runs: for every preview size
/// the dock can ask for, every pixel centre of the target maps inside one of the strip's two
/// triangles. The rasteriser's top-left rule then fills each of them exactly once (the two
/// triangles share only an edge, and for even-sized targets no pixel centre lands on it).
#[test]
fn the_preview_quad_covers_every_pixel_centre_at_every_size() {
    // `PREVIEW_SHADER`'s `vs`: i = 0..4 -> (x, y) in {0,1}^2 -> clip space, top-left origin.
    let corner = |i: u32| {
        let x = (i & 1) as f32;
        let y = ((i >> 1) & 1) as f32;
        (x * 2.0 - 1.0, 1.0 - y * 2.0)
    };
    let v: Vec<(f32, f32)> = (0..4).map(corner).collect();
    assert_eq!(
        v,
        vec![(-1.0, 1.0), (1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)],
        "the strip's corners are the clip-space corners"
    );

    // The strip's two triangles: (v0, v1, v2) and (v2, v1, v3).
    let tris = [(v[0], v[1], v[2]), (v[2], v[1], v[3])];
    let edge = |a: (f32, f32), b: (f32, f32), p: (f32, f32)| {
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
    };
    // Inside or on: all three edge functions agree in sign (or are zero), whichever way the
    // triangle wound. `cull_mode` is `None`, so winding does not matter to the rasteriser.
    let covers = |p: (f32, f32)| {
        tris.iter().any(|(a, b, c)| {
            let (e0, e1, e2) = (edge(*a, *b, p), edge(*b, *c, p), edge(*c, *a, p));
            (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0)
        })
    };

    // The dock's sizes (`fit()` and the preview width cap), the vertical pane's, and an odd one
    // to show the argument is not about the tested sizes.
    for (w, h) in [
        (320u32, 180u32),
        (480, 270),
        (640, 360),
        (1080, 1920),
        (1279, 721),
    ] {
        for y in 0..h {
            for x in 0..w {
                let p = (
                    2.0 * (x as f32 + 0.5) / w as f32 - 1.0,
                    1.0 - 2.0 * (y as f32 + 0.5) / h as f32,
                );
                assert!(
                    covers(p),
                    "pixel centre ({x}, {y}) of {w}x{h} is outside the quad: NDC {p:?}"
                );
            }
        }
    }
}

/// Pre-fills the preview target with `rgba` (it carries `COPY_DST` for exactly this).
fn fill_preview(g: &GpuCompositor, w: u32, h: u32, rgba: [u8; 4]) {
    let pass = g.preview_pass.as_ref().expect("a preview target");
    let data = rgba.repeat((w * h) as usize);
    g.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &pass.tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

/// Draws the preview pass standalone, with the old (`preview_load_op(true)`) or new load op.
fn draw_preview_pass(g: &GpuCompositor, clear: bool) {
    let pass = g.preview_pass.as_ref().expect("a preview target");
    let mut enc = g
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    pass.draw(&mut enc, preview_load_op(clear), None);
    leave_readable(&mut enc, &pass.tex);
    g.queue.submit([enc.finish()]);
}

/// The preview target's pixels, row padding stripped.
fn read_preview(g: &GpuCompositor, w: u32, h: u32) -> Vec<u8> {
    let pass = g.preview_pass.as_ref().expect("a preview target");
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row = (w * 4).div_ceil(align) * align;
    let buffer = g.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("preview readback"),
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = g
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &pass.tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    g.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = g.device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_secs(5)),
    });
    rx.recv().expect("the map callback ran").expect("mapped");
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("the preview pixels");
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        out.extend_from_slice(&mapped[y * row as usize..y * row as usize + (w * 4) as usize]);
    }
    drop(mapped);
    buffer.unmap();
    out
}

/// What the window preview pass costs on the 3D engine, in isolation. The pass is one full-screen
/// triangle strip with the 4x4 bilinear reduction at a 4:1 downscale; this times it in batches so
/// the number is the pass, not a submit or a poll. `#[ignore]`d: it prints, it asserts nothing.
///
/// `cargo test -p ferrous-render --lib --release -- --ignored preview_pass_cost --nocapture`
#[test]
#[ignore = "needs a GPU; prints the preview pass cost per frame"]
fn preview_pass_cost_probe() {
    for (canvas, preview) in [
        ((1920u32, 1080u32), (480u32, 270u32)),
        ((1920, 1080), (640, 360)),
        ((1920, 1080), (1280, 720)),
        ((480, 270), (480, 270)),
        ((1280, 720), (1280, 720)),
    ] {
        let Some(mut g) = gpu(canvas.0, canvas.1) else {
            return;
        };
        g.set_preview_width(Some(preview.0));
        let (pw, ph) = g.preview_size().expect("a preview size");
        g.ensure_preview_pass(pw, ph);
        let pass = g.preview_pass.as_ref().expect("a preview target");
        let batches = 500u32;
        // Warm the pipeline and the source texture.
        for _ in 0..3 {
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            for _ in 0..batches {
                pass.draw(&mut enc, wgpu::LoadOp::Load, None);
            }
            g.queue.submit([enc.finish()]);
        }
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        });
        let started = std::time::Instant::now();
        for _ in 0..5 {
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            for _ in 0..batches {
                pass.draw(&mut enc, wgpu::LoadOp::Load, None);
            }
            g.queue.submit([enc.finish()]);
        }
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        });
        let ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(5 * batches);
        println!(
                "preview pass {}x{} <- canvas {}x{}: {:.4} ms/pass = {:.2} ms/s at 60 fps, {:.2} ms/s at 30 fps",
                pw,
                ph,
                canvas.0,
                canvas.1,
                ms,
                ms * 60.0,
                ms * 30.0
            );
    }
}

/// The preview pass's coverage proof on a real adapter, at the dock's three preview sizes: fill
/// the target with a value the output cannot contain, draw, and require every texel to be the
/// picture. The sentinel's alpha byte is `0x00`, which the fragment shader can never emit (it
/// returns `vec4(c.rgb, 1.0)`), and its RGB bytes (`0xDE, 0xAD, 0xBE`) are not the solid test
/// picture's (`0x1E, 0xDC, 0x3C`), so a single missed texel is visible byte-wise.
///
/// The same frame is then drawn the old way (over the sentinel, with the clear) and the new way
/// (over the sentinel, `LoadOp::Load`): the two read-backs must be identical, and equal to the
/// picture.
#[test]
fn the_preview_pass_overwrites_every_texel_at_every_dock_size() {
    // A 640x360 canvas gives exactly the dock's 320x180, 480x270 and 640x360 preview sizes
    // (`preview_size` keeps the canvas aspect).
    let (cw, ch) = (640u32, 360u32);
    let Some(mut g) = gpu(cw, ch) else { return };
    // BGRA [30, 220, 60, 255] -> the preview's RGBA is [60, 220, 30, 255].
    let solid = VideoFrame::solid(cw, ch, [30, 220, 60, 255]);
    let expect = [60u8, 220, 30, 255];
    let sentinel = [0xDEu8, 0xAD, 0xBE, 0x00];

    for pw in [320u32, 480, 640] {
        g.set_preview_width(Some(pw));
        let _ = g.compose_into(&[layer(&solid)], Vec::new(), false);
        let (w, h) = g.preview_size().expect("a preview target");
        assert_eq!(
            (w, h),
            (pw, ch * pw / cw),
            "the preview target keeps the canvas aspect"
        );

        fill_preview(&g, w, h, sentinel);
        draw_preview_pass(&g, true);
        let cleared = read_preview(&g, w, h);

        fill_preview(&g, w, h, sentinel);
        draw_preview_pass(&g, false);
        let loaded = read_preview(&g, w, h);

        assert_eq!(
            loaded, cleared,
            "{w}x{h}: Load and Clear must produce the same preview"
        );
        assert!(
            !cleared.as_chunks::<4>().0.contains(&sentinel),
            "{w}x{h}: the clear path left the sentinel"
        );
        for (i, px) in loaded.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(
                *px, expect,
                "{w}x{h}: texel {i} is not the picture (the quad missed it)"
            );
        }
    }

    // The production passes above went through `PREVIEW_CLEAR` (off): no clear was issued.
    let counters = g.take_pipeline_counters();
    assert_eq!(
        counters.preview_clears, 0,
        "the preview pass must not clear its target"
    );
    assert_eq!(
        counters.preview_targets_created, 3,
        "one target per preview size"
    );
    assert_eq!(
        counters.preview_pipelines_created, 1,
        "one pipeline for all three sizes (R6: it does not depend on the size)"
    );
}
