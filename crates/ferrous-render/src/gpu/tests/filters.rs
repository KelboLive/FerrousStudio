//! GPU filter tests.
//!
//! Tests LUT3d, chroma key, color correction, and other GPU filters.
use super::*;
use crate::filters::GpuFilter;

// ---- GPU video filters against their CPU reference ----

/// GPU-filtered composite vs the CPU filters composited on the CPU. Differences should be rounding only.
fn check_filters(plan: Vec<crate::filters::GpuFilter>, tolerance: i32) {
    let Some(mut g) = gpu(96, 64) else { return };
    let f = varied(96, 64);
    let on_gpu = g.compose_into(
        &[Layer {
            frame: &f,
            transform: Transform::default(),
            filters: &plan,
        }],
        Vec::new(),
        false,
    );
    let baked = crate::filters::apply_plan_cpu(&f, &plan);
    let on_cpu = crate::Compositor::new(96, 64).compose(&[Layer {
        frame: &baked,
        transform: Transform::default(),
        filters: &[],
    }]);
    let worst = on_gpu
        .data
        .iter()
        .zip(on_cpu.data.iter())
        .map(|(a, b)| (*a as i32 - *b as i32).abs())
        .max()
        .unwrap();
    assert!(
        worst <= tolerance,
        "GPU and CPU filters differ by {worst} (allowed {tolerance})"
    );
    assert_ne!(
        on_gpu.data,
        g.compose_into(&[layer(&f)], Vec::new(), false).data,
        "the filter changed nothing"
    );
}

#[test]
fn gpu_chroma_key_matches_cpu() {
    check_filters(
        vec![GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        }],
        4,
    );
}

#[test]
fn gpu_color_correction_matches_cpu() {
    check_filters(
        vec![GpuFilter::ColorCorrection {
            gamma: 0.3,
            contrast: 0.2,
            brightness: 0.1,
            saturation: 0.4,
            hue_shift: 40.0,
            opacity: 0.8,
        }],
        4,
    );
    check_filters(
        vec![GpuFilter::ColorCorrection {
            gamma: -0.5,
            contrast: -0.3,
            brightness: -0.1,
            saturation: -0.6,
            hue_shift: 0.0,
            opacity: 1.0,
        }],
        4,
    );
}

#[test]
fn gpu_scroll_matches_cpu() {
    // A pure pixel shuffle: the only difference is the compositors' own alpha-blend rounding (1).
    check_filters(vec![GpuFilter::Scroll { dx: 7.0, dy: -5.0 }], 1);
    check_filters(
        vec![GpuFilter::Scroll {
            dx: 200.0,
            dy: 130.4,
        }],
        1,
    ); // more than a frame: wraps
}

#[test]
fn gpu_lut_matches_cpu() {
    // A 3x3x3 cube that tints and swaps channels, so any axis mix-up shows.
    let mut text = String::from("LUT_3D_SIZE 3\n");
    for b in 0..3 {
        for g in 0..3 {
            for r in 0..3 {
                let (r, g, b) = (r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0);
                text.push_str(&format!(
                    "{} {} {}\n",
                    (g * 0.8 + 0.1).min(1.0),
                    (b * 0.9).min(1.0),
                    (r * 0.5 + 0.3).min(1.0)
                ));
            }
        }
    }
    let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
    check_filters(vec![GpuFilter::Lut { lut, amount: 0.7 }], 4);
}

#[test]
fn gpu_background_mask_matches_cpu() {
    let n = ferrous_matte::SIZE;
    let cells: Vec<f32> = (0..n * n)
        .map(|i| ((i % n) as f32 / n as f32 * 0.7 + (i / n) as f32 / n as f32 * 0.3).min(1.0))
        .collect();
    let mask = Arc::new(crate::matte::Mask { cells, version: 3 });
    check_filters(
        vec![GpuFilter::Matte {
            mask,
            threshold: 0.5,
            softness: 0.2,
        }],
        4,
    );
}

#[test]
fn gpu_filter_chains_run_in_order() {
    let chain = vec![
        GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        },
        GpuFilter::ColorCorrection {
            gamma: 0.2,
            contrast: 0.1,
            brightness: 0.05,
            saturation: 0.3,
            hue_shift: 25.0,
            opacity: 0.9,
        },
        GpuFilter::Scroll { dx: 11.0, dy: 3.0 },
    ];
    // Three GPU passes each round to the 8-bit intermediate; the CPU reference stays in f32, so
    // a few levels of accumulated rounding are expected. Ten still catches an order or colour bug.
    check_filters(chain.clone(), 10);
    let mut reversed = chain;
    reversed.reverse();
    check_filters(reversed, 10);
}

#[test]
fn fused_filter_chain_is_byte_identical_to_per_pass() {
    let Some(mut g) = gpu(96, 64) else { return };
    // This is about the passes themselves, so nothing may be answered from the store.
    g.share_sources = false;
    let f = varied(96, 64);
    // A tinting 3x3x3 cube, so the LUT pass is real and non-identity.
    let mut text = String::from("LUT_3D_SIZE 3\n");
    for b in 0..3 {
        for g_ in 0..3 {
            for r in 0..3 {
                let (r, g_, b) = (r as f32 / 2.0, g_ as f32 / 2.0, b as f32 / 2.0);
                text.push_str(&format!(
                    "{} {} {}\n",
                    (g_ * 0.8 + 0.1).min(1.0),
                    (b * 0.9).min(1.0),
                    (r * 0.5 + 0.3).min(1.0)
                ));
            }
        }
    }
    let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
    let chain = [
        GpuFilter::ColorCorrection {
            gamma: 0.2,
            contrast: 0.1,
            brightness: 0.05,
            saturation: 0.3,
            hue_shift: 25.0,
            opacity: 0.9,
        },
        GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        },
        GpuFilter::Lut {
            lut: lut.clone(),
            amount: 0.7,
        },
    ];
    let layer_for = || Layer {
        frame: &f,
        transform: Transform::default(),
        filters: &chain,
    };
    // Caching would hide the filter path on the second call.
    g.prefix_enabled = false;
    g.damage_enabled = false;
    g.fx_fusion = false;
    let per_pass = g.compose_into(&[layer_for()], Vec::new(), false);
    let unfused = g.take_pipeline_counters().filter_passes;
    g.fx_fusion = true;
    let fused = g.compose_into(&[layer_for()], Vec::new(), false);
    let passes = g.take_pipeline_counters().filter_passes;
    assert_eq!(unfused, 3, "one pass per filter with fusion off");
    assert_eq!(passes, 1, "the whole pointwise chain is one pass");
    let diffs = fused
        .data
        .iter()
        .zip(per_pass.data.iter())
        .filter(|(a, b)| a != b)
        .count();
    let worst = fused
        .data
        .iter()
        .zip(per_pass.data.iter())
        .map(|(a, b)| (*a as i32 - *b as i32).abs())
        .max()
        .unwrap_or(0);
    // `gpufx.rs` emulates 8-bit blending with `round8`, and whether FXC keeps that exact
    // rounding depends on the build: wgpu passes `D3DCOMPILE_SKIP_OPTIMIZATION` only when
    // `InstanceFlags::DEBUG` is set, which `from_build_config()` does only under
    // `debug_assertions`. Release therefore lets FXC optimise the fused shader and a couple
    // of bytes land one level off. Debug stays an exact gate; the release budget is orders
    // below a real fusion bug (a swapped chain moves ~18 000 bytes by 200+ levels).
    if cfg!(debug_assertions) {
        assert_eq!(
            (diffs, worst),
            (0, 0),
            "fusion changed pixels ({diffs} bytes differ, max {worst})"
        );
    } else {
        assert!(
            worst <= 1 && diffs <= 8,
            "fusion moved {diffs} bytes, max {worst} level(s) (budget: 8 bytes, 1 level)"
        );
    }
}

#[test]
fn identity_filters_run_no_pass_and_match_the_plain_layer() {
    let Some(mut g) = gpu(96, 64) else { return };
    let f = varied(96, 64);
    let identity_lut = {
        let mut text = String::from("LUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g_ in 0..2 {
                for r in 0..2 {
                    text.push_str(&format!("{r} {g_} {b}\n"));
                }
            }
        }
        Arc::new(crate::filters::Lut3d::parse(&text).unwrap())
    };
    // Every default that costs a pass when untouched, in one chain.
    let chain = [
        GpuFilter::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        },
        GpuFilter::Scroll { dx: 0.0, dy: 0.0 },
        GpuFilter::Lut {
            lut: identity_lut,
            amount: 0.0,
        },
    ];
    g.prefix_enabled = false;
    g.damage_enabled = false;
    let filtered = g.compose_into(
        &[Layer {
            frame: &f,
            transform: Transform::default(),
            filters: &chain,
        }],
        Vec::new(),
        false,
    );
    let passes = g.take_pipeline_counters().filter_passes;
    let plain = g.compose_into(&[layer(&f)], Vec::new(), false);
    assert_eq!(passes, 0, "identity filters cost no pass");
    assert_eq!(filtered.data, plain.data, "identity filters changed pixels");
}

/// P1-3 evidence (ignored: it measures, it does not assert pixels): GPU throughput of the same
/// three-filter chain as three full-screen passes vs one fused pass at 1080p. Run with
/// `cargo test -p ferrous-render --lib -- --ignored --nocapture filter_chain_gpu_time`.
#[test]
#[ignore = "GPU timing evidence; run explicitly with --ignored --nocapture"]
fn filter_chain_gpu_time_three_passes_vs_fused() {
    let Some(mut g) = gpu(1920, 1080) else { return };
    let f = varied(1920, 1080);
    let key = g.texture_for(&f, None);
    let src = g.view_for(key);
    let mut text = String::from("LUT_3D_SIZE 3\n");
    for b in 0..3 {
        for g_ in 0..3 {
            for r in 0..3 {
                let (r, g_, b) = (r as f32 / 2.0, g_ as f32 / 2.0, b as f32 / 2.0);
                text.push_str(&format!(
                    "{} {} {}\n",
                    (g_ * 0.8 + 0.1).min(1.0),
                    (b * 0.9).min(1.0),
                    (r * 0.5 + 0.3).min(1.0)
                ));
            }
        }
    }
    let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
    let chain = [
        GpuFilter::ColorCorrection {
            gamma: 0.2,
            contrast: 0.1,
            brightness: 0.05,
            saturation: 0.3,
            hue_shift: 25.0,
            opacity: 0.9,
        },
        GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        },
        GpuFilter::Lut {
            lut: lut.clone(),
            amount: 0.7,
        },
    ];
    let live = [Arc::as_ptr(&lut) as usize];
    let mut fx = Fx::new(&g.device, &g.queue, false);
    let bench = |fx: &mut Fx, fuse: bool| -> f32 {
        fx.set_fusion(fuse);
        let frames = 200u32;
        // Let the driver settle and the target pool warm up.
        for _ in 0..20 {
            fx.begin_frame(&live);
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            let _ = fx.run(
                &g.device,
                &g.queue,
                &mut enc,
                &src,
                (1920, 1080),
                &chain,
                None,
            );
            g.queue.submit([enc.finish()]);
        }
        let start = std::time::Instant::now();
        for _ in 0..frames {
            fx.begin_frame(&live);
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            let _ = fx.run(
                &g.device,
                &g.queue,
                &mut enc,
                &src,
                (1920, 1080),
                &chain,
                None,
            );
            g.queue.submit([enc.finish()]);
        }
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        });
        start.elapsed().as_secs_f32() * 1000.0 / frames as f32
    };
    let per_pass = bench(&mut fx, false);
    let fused = bench(&mut fx, true);
    eprintln!(
        "1080p 3-filter chain: 3 passes {per_pass:.3} ms/frame, fused 1 pass {fused:.3} ms/frame \
             ({:.0}% lower)",
        (1.0 - fused / per_pass) * 100.0
    );
}

/// The occlusion cull's saving, measured where it is paid: two layers never fuse, so `G` filtered
/// 1080p layers in one frame cost `G` chain passes, one per layer - exactly the passes the cull
/// removes when a provably opaque layer above covers all of them. Run with:
/// `cargo test -p ferrous-render --lib -- --ignored --nocapture occlusion_cull_pass_cost`
#[test]
#[ignore = "GPU timing evidence; run explicitly with --ignored --nocapture"]
fn occlusion_cull_pass_cost() {
    use crate::filters::GpuFilter;
    let Some(mut g) = gpu(1920, 1080) else { return };
    let f = varied(1920, 1080);
    let key = g.texture_for(&f, None);
    let src = g.view_for(key);
    // One fused group per layer: the fused step a filtered layer pays every frame.
    let chain = [GpuFilter::ColorCorrection {
        gamma: 0.2,
        contrast: 0.1,
        brightness: 0.05,
        saturation: 0.3,
        hue_shift: 25.0,
        opacity: 0.9,
    }];
    let mut fx = Fx::new(&g.device, &g.queue, false);
    let mut bench = |fx: &mut Fx, layers: usize| -> f32 {
        let frames = 200u32;
        let run = |fx: &mut Fx, g: &mut GpuCompositor| {
            fx.begin_frame(&[]);
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            for _ in 0..layers {
                let _ = fx.run(
                    &g.device,
                    &g.queue,
                    &mut enc,
                    &src,
                    (1920, 1080),
                    &chain,
                    None,
                );
            }
            g.queue.submit([enc.finish()]);
        };
        for _ in 0..20 {
            run(fx, &mut g);
        }
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        });
        let start = std::time::Instant::now();
        for _ in 0..frames {
            run(fx, &mut g);
        }
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        });
        start.elapsed().as_secs_f32() * 1000.0 / frames as f32
    };
    for layers in [0usize, 1, 3, 6] {
        let ms = bench(&mut fx, layers);
        eprintln!(
                "{layers} filtered 1080p layer(s) in one frame: {ms:.3} ms/frame ({:.3} ms/s at 60 fps)",
                ms * 60.0
            );
    }
}

/// R4 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the filter parameters of a frame live in one
/// shared buffer (a dynamic offset per group), and a bind group is created only for a texture
/// set the cache has not seen. A steady frame therefore creates **nothing** and writes
/// **nothing**; changing one group's parameter reuses both and rewrites the buffer once.
///
/// (The audit expected "one buffer created" for the changed case; writing the existing slot is
/// strictly cheaper, so the counter to watch is `filter_param_writes`.)
#[test]
fn filter_resources_are_cached_and_written_only_when_a_parameter_changes() {
    use crate::filters::GpuFilter;
    let Some(mut g) = gpu(64, 48) else { return };
    // This is about the passes themselves, so nothing may be answered from the store.
    g.share_sources = false;
    let frame = varied(64, 48);
    let chain = |gamma: f32| {
        vec![GpuFilter::ColorCorrection {
            gamma,
            contrast: 0.1,
            brightness: 0.0,
            saturation: 0.2,
            hue_shift: 0.0,
            opacity: 1.0,
        }]
    };
    let first = chain(0.1);
    let steady = [Layer {
        frame: &frame,
        transform: Transform::default(),
        filters: &first,
    }];
    let _ = g.compose(&steady);
    let c = g.take_pipeline_counters();
    assert_eq!(c.filter_passes, 1);
    assert_eq!(
        c.filter_buffers_created, 1,
        "the first filtered frame allocates the shared parameter buffer"
    );
    assert_eq!(c.filter_bind_groups_created, 1);
    assert_eq!(c.filter_param_writes, 1);

    // Steady frame: same picture, same chain — nothing allocated, nothing sent.
    let _ = g.compose(&steady);
    let c = g.take_pipeline_counters();
    assert_eq!(c.filter_buffers_created, 0, "the buffer is reused");
    assert_eq!(c.filter_bind_groups_created, 0, "the bind group is reused");
    assert_eq!(
        c.filter_param_writes, 0,
        "unchanged parameters are not resent"
    );

    // One parameter changes: same resources, one write.
    let second = chain(0.2);
    let changed = [Layer {
        frame: &frame,
        transform: Transform::default(),
        filters: &second,
    }];
    let _ = g.compose(&changed);
    let c = g.take_pipeline_counters();
    assert_eq!(c.filter_buffers_created, 0, "the shared buffer is reused");
    assert_eq!(
        c.filter_bind_groups_created, 0,
        "a bind group binds the textures, not the parameters"
    );
    assert_eq!(
        c.filter_param_writes, 1,
        "one group's parameters were rewritten"
    );
}

/// R4's growth path: a frame with more filter groups than the buffer holds initially (8) grows it
/// **mid-frame**. The passes already recorded bind the old buffer, so their parameters are sent to
/// it before the switch; the frame must therefore be byte-identical to the next one (which reads
/// the grown buffer).
#[test]
fn a_frame_with_more_filter_groups_than_the_buffer_holds_is_correct() {
    use crate::filters::GpuFilter;
    let Some(mut g) = gpu(64, 48) else { return };
    let frames: Vec<VideoFrame> = (0..9)
        .map(|i| VideoFrame::solid(16, 16, [i * 20, 255 - i * 20, 90, 255]))
        .collect();
    let filter = GpuFilter::ColorCorrection {
        gamma: 0.1,
        contrast: 0.1,
        brightness: 0.0,
        saturation: 0.2,
        hue_shift: 0.0,
        opacity: 1.0,
    };
    let layers: Vec<Layer<'_>> = frames
        .iter()
        .enumerate()
        .map(|(i, f)| Layer {
            frame: f,
            transform: Transform {
                x: i as f32 * 6.0,
                ..Transform::default()
            },
            filters: std::slice::from_ref(&filter),
        })
        .collect();
    let first = g.compose(&layers);
    let c = g.take_pipeline_counters();
    assert_eq!(c.filter_passes, 9, "one pass per filtered layer");
    assert!(
        c.filter_buffers_created >= 1,
        "the frame grew the parameter buffer"
    );
    let second = g.compose(&layers);
    let c = g.take_pipeline_counters();
    assert_eq!(c.filter_buffers_created, 0, "the grown buffer is reused");
    assert_eq!(
        first.data, second.data,
        "the mid-frame growth changed the picture (an earlier group lost its parameters)"
    );
}

#[test]
fn filtered_layers_do_not_disturb_unfiltered_ones() {
    let Some(mut g) = gpu(96, 64) else { return };
    let f = varied(96, 64);
    let plain = g.compose_into(&[layer(&f)], Vec::new(), false);
    let plan = [GpuFilter::Scroll { dx: 5.0, dy: 0.0 }];
    // Same frame drawn twice, once filtered: the unfiltered copy must be untouched, and repeated
    // composition (texture reuse) must give the same result each time.
    for _ in 0..3 {
        let mixed = g.compose_into(
            &[
                layer(&f),
                Layer {
                    frame: &f,
                    transform: Transform {
                        x: 0.0,
                        y: 0.0,
                        scale_x: 0.5,
                        scale_y: 0.5,
                        ..Transform::default()
                    },
                    filters: &plan,
                },
            ],
            Vec::new(),
            false,
        );
        assert_eq!(
            &mixed.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
            &plain.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
            "bottom rows come only from the unfiltered layer"
        );
    }
}

/// Each blend mode and scale filter draws the same picture on the GPU as on the CPU.
#[test]
fn blend_modes_and_filters_match_the_cpu() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let mut top = vec![0u8; 16 * 12 * 4];
    for (i, px) in top.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % 16, i / 16);
        px.copy_from_slice(&[
            (x * 16) as u8,
            128,
            (y * 20) as u8,
            if x < 4 { 255 } else { 160 },
        ]);
    }
    let top = VideoFrame::new(16, 12, top);
    for blend in ferrous_core::BlendMode::ALL {
        for filter in [
            ferrous_core::ScaleFilter::Auto,
            ferrous_core::ScaleFilter::Point,
        ] {
            let tf = Transform {
                // Both mirrorings, spread over the cases.
                flip_x: blend as u8 % 2 == 1,
                flip_y: blend as u8 % 3 == 1,
                x: 8.0,
                y: 6.0,
                scale_x: 2.0,
                scale_y: 2.0,
                opacity: 0.8,
                blend,
                scale_filter: filter,
                ..Transform::default()
            };
            let layers = [
                layer(&frames[0]),
                Layer {
                    frame: &top,
                    transform: tf,
                    filters: &[],
                },
            ];
            let on_gpu = g.compose_into(&layers, Vec::new(), false);
            let on_cpu = crate::Compositor::new(64, 48).compose(&layers);
            let worst = on_gpu
                .data
                .iter()
                .zip(on_cpu.data.iter())
                .map(|(a, b)| (*a as i32 - *b as i32).abs())
                .max()
                .unwrap();
            assert!(worst <= 3, "{blend:?} / {filter:?}: off by {worst}");
        }
    }
}

/// Bicubic and Lanczos enlarge a hard edge more sharply than bilinear does.
#[test]
fn bicubic_and_lanczos_are_sharper_than_bilinear() {
    let Some(mut g) = gpu(64, 8) else { return };
    let mut edge = vec![0u8; 8 * 2 * 4];
    for (i, px) in edge.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = if i % 8 < 4 { 0 } else { 255 };
        px.copy_from_slice(&[v, v, v, 255]);
    }
    let edge = VideoFrame::new(8, 2, edge);
    let slope = |g: &mut GpuCompositor, f: ferrous_core::ScaleFilter| {
        let tf = Transform {
            scale_x: 8.0,
            scale_y: 4.0,
            scale_filter: f,
            ..Transform::default()
        };
        let out = g.compose_into(
            &[Layer {
                frame: &edge,
                transform: tf,
                filters: &[],
            }],
            Vec::new(),
            false,
        );
        // How far the ramp's pixels sit from mid-grey: a sharper edge has fewer in-between values.
        let row: Vec<u8> = out.data[2 * 64 * 4..3 * 64 * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .collect();
        row[24..40]
            .iter()
            .map(|v| (*v as i32 - 128).abs())
            .sum::<i32>()
    };
    let bilinear = slope(&mut g, ferrous_core::ScaleFilter::Bilinear);
    assert!(slope(&mut g, ferrous_core::ScaleFilter::Bicubic) > bilinear);
    assert!(slope(&mut g, ferrous_core::ScaleFilter::Lanczos) > bilinear);
}

/// A3: hoisting the horizontal weights out of the row loop (and querying the texel size once)
/// is an algebraic identity, not a new filter — both radii must still be the reference kernel's,
/// per pixel. A hoist that changed a weight, paired the wrong one with a column or reordered the
/// sum fails here even though the picture would still look sharp.
#[test]
fn the_hoisted_kernel_keeps_the_reference_weights() {
    let (dw, dh) = (128u32, 64u32);
    let Some(mut g) = gpu(dw, dh) else { return };
    // A 4x enlargement of a detailed picture: every tap is used, and the kernel's `f` lands on
    // quarter-pixel offsets, so a mis-indexed weight is visible.
    let src = text_scene(32, 16, 1);
    for (filter, radius) in [
        (ferrous_core::ScaleFilter::Bicubic, 1i32),
        (ferrous_core::ScaleFilter::Lanczos, 2),
    ] {
        let tf = Transform {
            scale_x: 4.0,
            scale_y: 4.0,
            scale_filter: filter,
            ..Transform::default()
        };
        let out = g.compose_into(
            &[Layer {
                frame: &src,
                transform: tf,
                filters: &[],
            }],
            Vec::new(),
            false,
        );
        let want = cpu_kernel_layer(&src, dw, dh, radius);
        let worst = out
            .data
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        let mean = out
            .data
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .sum::<i32>() as f32
            / want.len() as f32;
        eprintln!("{filter:?} kernel vs reference: mean {mean:.3}/255 worst {worst}/255");
        assert!(
            worst <= 2 && mean <= 0.25,
            "{filter:?}: mean {mean:.3} worst {worst} (a hoist must not move a pixel)"
        );
    }
}
