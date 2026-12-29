//! GPU pipeline tests.
//!
//! Tests the render pipeline, frame scheduling, and pipeline counters.
use super::*;

#[test]
fn pipelined_frames_arrive_one_call_late_and_in_order() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    // First call primes the pipeline and returns its own picture.
    let (f0, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
    assert!(current);
    assert_eq!(&f0.data[..4], &frames[0].data[..4]);
    // Then each call returns the previous call's picture.
    let (f1, current) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
    assert!(!current);
    assert_eq!(&f1.data[..4], &frames[0].data[..4], "still the first scene");
    let (f2, _) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
    assert_eq!(
        &f2.data[..4],
        &[10, 200, 90, 255],
        "the second scene arrives a call later"
    );
    // Leaving the pipeline gives a synchronous, current result again.
    let f3 = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(&f3.data[..4], &frames[0].data[..4]);
}

/// Nobody reads the picture back, so a card that is behind must not hold up the next one; but
/// what it still has to do stays limited.
#[test]
fn a_picture_nobody_reads_is_not_waited_for() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    g.set_want_bgra(false);
    for i in 0..20 {
        let (frame, _) = g.compose_pipelined(&[layer(&frames[i % 2])], Vec::new(), false);
        assert!(frame.data.is_empty());
        assert!(g.late.len() <= MAX_LATE, "{} late", g.late.len());
        assert!(g.spare_ts.len() <= MAX_LATE + 1);
    }
    // Set aside, not waited for: even the newest one, which can't be finished yet for sure.
    g.settle_late();
    let before = g.late.len();
    let slot = g.pending.take().expect("one is under way");
    g.set_aside(slot);
    assert_eq!(g.late.len(), before + 1);
    assert!(g.slots[slot].sub.is_none(), "nothing left to wait for");
    // The picture is still the right one once somebody does read it.
    g.set_want_bgra(true);
    let seen = g.compose_into(&[layer(&frames[1])], Vec::new(), false);
    assert_eq!(&seen.data[..4], &[10, 200, 90, 255]);
    assert_eq!(g.stalls(), (0, 0));
}

#[test]
fn pipelined_and_synchronous_output_agree() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let sync = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    g.discard_pending();
    let (piped, _) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(sync.data, piped.data);
}

/// R13 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: **the behaviour before 2026-12-07**, kept as
/// the evidence of what the fix removed. One canvas, `compose_into` hard-coded read-back slot 0
/// and discarded the in-flight frame, so the next pipelined call **re-primed**: two records for
/// one picture instead of the steady state's one.
///
/// Ignored because the compositor no longer does this: the live expectation is
/// [`a_second_composition_keeps_the_pipeline_steady`]. Revert the fix (or check out a pre-fix
/// build) and run `cargo test -p ferrous-render --lib -- --ignored` to see it pass again.
#[test]
#[ignore = "pre-R13 behaviour, kept as evidence: it fails on the fixed compositor by design"]
fn a_second_composition_reprimed_the_pipeline_before_r13() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let a = [layer(&frames[0])];
    let b = [layer(&frames[1])];
    // Prime, then settle into the steady state: one record per call.
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    g.take_pipeline_counters();
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    assert_eq!(
        g.take_pipeline_counters().compose_passes,
        1,
        "steady state: the one canvas is recorded once per frame"
    );
    // Before the fix: a second composition discarded the in-flight frame and re-primed.
    let _ = g.compose_into(&b, Vec::new(), false);
    g.take_pipeline_counters();
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    assert_eq!(
        g.take_pipeline_counters().compose_passes,
        2,
        "before R13: after an auxiliary compose the next program frame re-primed"
    );
}

/// R13 after the fix: a second composition on the same compositor draws into the read-back slot
/// the pipeline is *not* holding and keeps the in-flight frame, so the next program frame is a
/// steady one-record call instead of a re-prime.
#[test]
fn a_second_composition_keeps_the_pipeline_steady() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let a = [layer(&frames[0])];
    let b = [layer(&frames[1])];
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    g.take_pipeline_counters();
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    assert_eq!(
        g.take_pipeline_counters().compose_passes,
        1,
        "steady state: the one canvas is recorded once per frame"
    );
    let _ = g.compose_into(&b, Vec::new(), false);
    g.take_pipeline_counters();
    let (frame, current) = g.compose_pipelined(&a, Vec::new(), false);
    assert_eq!(
        g.take_pipeline_counters().compose_passes,
        1,
        "after an auxiliary compose the program frame is steady, not a re-prime"
    );
    assert!(!current, "and it is still the frame recorded last time");
    assert_eq!(
        &frame.data[..4],
        &frames[0].data[..4],
        "the picture handed back is the program frame, not the auxiliary one"
    );
}

/// The guard on the R13 rule: the in-flight frame survives exactly **one** composition. Two
/// synchronous compositions in a row (the pipeline left for a while: a transition's two
/// pictures, a pane that stopped pipelining) drain it, so a picture from before that sequence
/// can never be handed back afterwards — the old behaviour for that case, unchanged.
#[test]
fn two_synchronous_compositions_in_a_row_drop_the_pending_frame() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let a = [layer(&frames[0])];
    let b = [layer(&frames[1])];
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    let _ = g.compose_into(&b, Vec::new(), false);
    let _ = g.compose_into(&b, Vec::new(), false);
    g.take_pipeline_counters();
    let _ = g.compose_pipelined(&a, Vec::new(), false);
    assert_eq!(
        g.take_pipeline_counters().compose_passes,
        2,
        "the second synchronous compose drains the frame, so the pipeline primes again"
    );
}

#[test]
fn pipeline_counters_count_passes_and_readbacks() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let filter = crate::filters::GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
    let filtered = [Layer {
        frame: &frames[0],
        transform: Transform::default(),
        filters: std::slice::from_ref(&filter),
    }];
    let _ = g.compose(&filtered);
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 1, "one canvas render pass");
    assert_eq!(c.filter_passes, 1, "one filter pass");
    assert!(c.readbacks >= 1, "the BGRA picture is read back");
    assert_eq!(c.encoder_sessions, 0, "no encoder attached");
    assert_eq!(
        c.vram_encoder_bytes + c.vram_nv12_bytes + c.vram_spare_bytes,
        0,
        "no encoder slots, NV12 pool or spares yet"
    );
    assert_eq!(
        c.vram_canvas_bytes,
        64 * 48 * 4,
        "R9: the compositor's own canvas is counted"
    );
    assert!(
        c.vram_cache_bytes > 0,
        "R9: the filter pass's pool targets are counted"
    );
    assert_eq!(
        c.vram_bytes,
        c.vram_encoder_bytes
            + c.vram_nv12_bytes
            + c.vram_spare_bytes
            + c.vram_canvas_bytes
            + c.vram_cache_bytes
            + c.vram_sources_bytes,
        "the total is the six terms (AUDIT-VRAM V1 adds the sources)"
    );
    assert_eq!(c.canvas_copies, 0, "no encoder slot to copy into");

    // Counters reset per take, so a plain frame reports no filter work.
    let plain = [layer(&frames[1])];
    let _ = g.compose(&plain);
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 1);
    assert_eq!(c.filter_passes, 0);
}

/// R9: the VRAM gauge counts every canvas-shaped target the compositor owns and the caches that
/// tiling/filtering allocate, not just the three encoder pools. This is the number
/// `pipeline-budget` gates on, and it used to under-report a run with B4 on by a whole canvas.
#[test]
fn the_vram_gauge_counts_the_canvas_the_prefix_the_pool_and_the_transition() {
    let Some(mut g) = gpu(64, 48) else { return };
    let base = 64u64 * 48 * 4;
    let c = g.take_pipeline_counters();
    assert_eq!(c.vram_canvas_bytes, base, "the persistent canvas alone");
    assert_eq!(c.vram_cache_bytes, 0, "no prefix built, no filter run yet");
    assert_eq!(
        c.vram_bytes, base,
        "the total is the six terms, even with no encoder"
    );

    // A stable bottom layer with a moving one above it builds a B4 prefix: one more canvas in
    // `cache` (a prefix is only built when something *above* the stable bottom changed).
    let bg = VideoFrame::solid(64, 48, [16, 24, 32, 255]);
    let logo = VideoFrame::solid(12, 10, [200, 60, 40, 255]);
    let at = |x: f32| Transform {
        x,
        ..Transform::default()
    };
    let first = [
        layer(&bg),
        Layer {
            frame: &logo,
            transform: at(8.0),
            filters: &[],
        },
    ];
    let second = [
        layer(&bg),
        Layer {
            frame: &logo,
            transform: at(16.0),
            filters: &[],
        },
    ];
    let _ = g.compose(&first);
    let _ = g.compose(&second);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.vram_cache_bytes, base,
        "the static-prefix texture is one canvas"
    );

    // A real filter pass allocates the Fx pool's intermediate targets: they are counted too.
    let filter = crate::filters::GpuFilter::ColorCorrection {
        gamma: 1.0,
        contrast: 1.0,
        brightness: 1.1,
        saturation: 1.0,
        hue_shift: 0.0,
        opacity: 1.0,
    };
    let filtered = [Layer {
        frame: &bg,
        transform: Transform::default(),
        filters: std::slice::from_ref(&filter),
    }];
    let _ = g.compose(&filtered);
    let c = g.take_pipeline_counters();
    assert!(
        c.vram_cache_bytes > base,
        "the filter pool's targets add to the cache term ({})",
        c.vram_cache_bytes
    );

    // The CPU preview target is a canvas-shaped render target as well.
    g.set_preview_width(Some(32));
    let (pw, ph) = g.preview_size().expect("a preview target");
    let _ = g.compose(&second);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.vram_canvas_bytes,
        base + u64::from(pw) * u64::from(ph) * 4,
        "the preview target is counted"
    );

    // A transition keeps two scratch pictures (and its 1x1 mask when the kind has none).
    let mixed = g
        .compose_transition(
            &second,
            &[layer(&logo)],
            &TransitionKind::Fade,
            0.5,
            None,
            &[],
            Vec::new(),
            false,
        )
        .expect("the fade composes");
    assert!(!mixed.data.is_empty());
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.vram_canvas_bytes,
        base + u64::from(pw) * u64::from(ph) * 4 + 2 * base + 1,
        "the transition's two scratch pictures and its 1x1 mask are counted"
    );
    assert_eq!(
        c.vram_bytes,
        c.vram_encoder_bytes
            + c.vram_nv12_bytes
            + c.vram_spare_bytes
            + c.vram_canvas_bytes
            + c.vram_cache_bytes
            + c.vram_sources_bytes
    );
}

/// R9: with nothing attached the compositor polls no encoder and walks no pool. The terms it
/// still reports are exact (the canvas and the caches), because those are `Option` reads.
#[test]
fn an_idle_compositor_polls_no_encoder_and_walks_no_vram() {
    let Some(mut g) = gpu(64, 48) else { return };
    // The shape an idle app has: a frame, no output, no encoder, no NV12 consumer.
    let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = g.compose(&[layer(&frame)]);
    g.encoders_tick(300); // the periodic log tick: nothing to sweep
    let c = g.take_pipeline_counters();
    assert_eq!(c.encoder_polls, 0, "no group is attached: nothing to poll");
    assert_eq!(c.vram_walks, 0, "no pool holds anything: no walk");
    assert_eq!(
        c.vram_bytes,
        c.vram_canvas_bytes + c.vram_cache_bytes + c.vram_sources_bytes,
        "the gauge is still exact: canvas + caches + sources, no pools"
    );
    assert!(c.vram_canvas_bytes > 0, "the canvas is counted");
    let c = g.take_pipeline_counters();
    assert_eq!((c.encoder_polls, c.vram_walks), (0, 0), "and per take");
}

/// AUDIT-VRAM V1: the gauge counts the live source textures - the class it used to report as 0
/// while it was the biggest thing on screen (8 x 4K = 253 MB). Asserted against a total computed
/// from the frames drawn, not against a constant the gauge itself defines.
#[test]
fn the_vram_gauge_counts_every_live_source_texture() {
    let Some(mut g) = gpu(64, 48) else { return };
    let base = 64u64 * 48 * 4;
    let a = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let b = VideoFrame::solid(64, 48, [40, 50, 60, 255]);
    let c = VideoFrame::solid(64, 48, [70, 80, 90, 255]);
    // Three distinct frames in one composition: three textures, no eviction.
    let _ = g.compose(&[layer(&a), layer(&b), layer(&c)]);
    let s = g.take_pipeline_counters();
    assert_eq!(
        s.vram_sources_bytes,
        3 * base,
        "three 64x48 sources are three textures"
    );
    assert_eq!(
        s.vram_bytes,
        s.vram_encoder_bytes
            + s.vram_nv12_bytes
            + s.vram_spare_bytes
            + s.vram_canvas_bytes
            + s.vram_cache_bytes
            + s.vram_sources_bytes,
        "the total is exactly the terms the gauge reports"
    );
    // A bigger picture costs its own pixels: 128x96 is four times the texture.
    let big = VideoFrame::solid(128, 96, [10, 20, 30, 255]);
    let _ = g.compose(&[layer(&big)]);
    let s = g.take_pipeline_counters();
    assert_eq!(
        s.vram_sources_bytes,
        128 * 96 * 4,
        "the gauge follows the picture size, not a per-layer constant"
    );
}

/// R9, the other side: when a pool is attached the walk runs once per take, so the gauge stays
/// honest. An NV12 target is the one attachment a test can make without NVENC.
#[test]
fn a_vram_walk_runs_once_per_take_when_a_pool_is_attached() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = g.compose_into(&[layer(&frame)], Vec::new(), true);
    let c = g.take_pipeline_counters();
    assert_eq!(c.vram_walks, 1, "one walk for the take");
    assert!(c.vram_nv12_bytes > 0, "the NV12 targets are counted");
    let c = g.take_pipeline_counters();
    assert_eq!(c.vram_walks, 1, "one per take, not one per frame");
}

/// What the walk costs when it does run (R9's "say what it costs"): ten thousand estimates on a
/// compositor with a pool attached. The number goes to `--nocapture`; the assertion only stops it
/// from turning into a millisecond-scale scan.
#[test]
fn the_vram_walk_costs_microseconds() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = g.compose_into(&[layer(&frame)], Vec::new(), true);
    let n = 10_000u32;
    let t = std::time::Instant::now();
    for _ in 0..n {
        let _ = g.vram_estimate();
    }
    let per_call = t.elapsed().as_secs_f64() * 1e6 / f64::from(n);
    eprintln!("vram walk: {per_call:.3} µs per call with a pool attached");
    assert!(
        per_call < 50.0,
        "the walk costs {per_call:.3} µs: it must stay a walk, not a scan"
    );
}

/// R11: `compose passes` counts submissions (one per `record`), not compositions. A still tile
/// frame still submits the copy but begins no pass; only `compose draws` distinguishes them.
#[test]
fn a_still_tile_frame_is_a_submission_but_not_a_composition() {
    let Some(mut g) = gpu(64, 48) else { return };
    let bg = VideoFrame::solid(64, 48, [16, 24, 32, 255]);
    let box_ = VideoFrame::solid(8, 8, [200, 60, 40, 255]);
    let frame = |x: f32| {
        [
            layer(&bg),
            Layer {
                frame: &box_,
                transform: Transform {
                    x,
                    y: 8.0,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    };
    // The first frame has no history: a full compose draws.
    let _ = g.compose(&frame(8.0));
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 1, "one record, one submission");
    assert_eq!(c.compose_draws, 1, "the full compose drew");

    // The same picture again: tile mode, no damaged tiles, no pass at all.
    let _ = g.compose(&frame(8.0));
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 1, "record still submits the frame");
    assert_eq!(
        c.compose_draws, 0,
        "and begins no pass: this is the number that used to read 1"
    );

    // The box moves: one damaged tile is redrawn.
    let _ = g.compose(&frame(16.0));
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 1);
    assert_eq!(c.compose_draws, 1, "a damage pass is a composition");
}

/// R11: a transition is three passes and three draws — its two scene pictures and the mix.
#[test]
fn a_transition_counts_its_two_scene_pictures_and_the_mix_as_draws() {
    let Some(mut g) = gpu(64, 48) else { return };
    let a = VideoFrame::solid(64, 48, [200, 40, 40, 255]);
    let b = VideoFrame::solid(64, 48, [40, 40, 200, 255]);
    let mixed = g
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
        .expect("the fade composes");
    assert!(!mixed.data.is_empty());
    let c = g.take_pipeline_counters();
    assert_eq!(c.compose_passes, 3, "two scene scratch passes and the mix");
    assert_eq!(c.compose_draws, 3, "all three began a pass");
}

/// `tools/pipeline-budget.ps1` parses the `pipe/frame` line with strict regexes anchored on
/// `compose passes <n>` and `sessions <n>, vram <n> MB (encoder <n> / nv12 <n> / spare <n>)`.
/// R9 and R11 added terms around them; this pins the anchors so a later counter cannot move them
/// and silently break the gate (the script is not allowed to change for a renderer edit).
#[test]
fn the_summary_keeps_the_pipeline_budget_anchors() {
    let line = PipelineCounters::default().summary(1);
    assert!(
        line.contains("compose passes 0.00 (0.00 draws),"),
        "compose passes keeps its number first: {line}"
    );
    assert!(
        line.contains("sessions 0, vram 0 MB (encoder 0 / nv12 0 / spare 0)"),
        "sessions and the three-pool VRAM split stay adjacent and parenthesised: {line}"
    );
    assert!(
        line.contains("+ canvas 0 MB, cache 0 MB"),
        "the new VRAM terms come after the split, outside its parentheses: {line}"
    );
    assert!(line.contains("encoder polls 0.00"), "{line}");
    assert!(
        line.ends_with("layer bind groups created 0"),
        "the D5 counter is appended, after every existing field: {line}"
    );
}

/// R11: the line a reviewer reads must say what each number counts. `compose passes` is
/// submissions (kept for the `pipeline-budget` baselines), `draws` are frames that really drew,
/// `program ring published` are publications, `gated` are the rate gate's suppressed frames and
/// `composes skipped` are the frames served from the previous picture — and `publication ...
/// reused` is no longer printed as `skipped`, which read as "no publication".
#[test]
fn the_summary_says_composed_from_published_from_skipped() {
    let mut c = PipelineCounters {
        compose_passes: 60,
        compose_draws: 30,
        compose_skips: 30,
        ring_publishes: 30,
        ring_gated: 30,
        publication_copies: 25,
        publication_skips: 5,
        ..PipelineCounters::default()
    };
    let line = c.summary(60);
    assert!(
        line.contains("compose passes 1.00 (0.50 draws),"),
        "`compose passes` keeps its number first and its draws per frame: {line}"
    );
    assert!(
        line.contains("publication copies 25, reused 5,"),
        "a publication without a copy is `reused`, never `skipped`: {line}"
    );
    assert!(
        line.contains("program ring 30 published, 30 gated, 30 composes skipped,"),
        "{line}"
    );
    // The delta keeps them apart too: they answer different questions.
    c = PipelineCounters {
        compose_passes: 120,
        compose_draws: 90,
        compose_skips: 30,
        ring_publishes: 90,
        ring_gated: 90,
        ..PipelineCounters::default()
    };
    let before = PipelineCounters {
        compose_passes: 60,
        compose_draws: 60,
        compose_skips: 0,
        ring_publishes: 60,
        ring_gated: 60,
        ..PipelineCounters::default()
    };
    let d = c.since(&before);
    assert_eq!(
        (
            d.compose_draws,
            d.compose_skips,
            d.ring_publishes,
            d.ring_gated
        ),
        (30, 30, 30, 30),
        "a 30 fps ring over 60 frames: 30 composed, 30 skipped, 30 published"
    );
}

/// R11's "an idle scene composes nothing": the memo serves an identical layer set without
/// beginning a pass, so a steady canvas reads 0 draws (and the loop adds 0 skips: these are not
/// the same number — a memo hit is not the ring's rate gate).
#[test]
fn an_unchanged_scene_costs_no_compose_draw() {
    let mut r = Renderer::new(64, 48, true).0;
    if !r.is_gpu() {
        eprintln!("no GPU adapter; skipping");
        return;
    }
    let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = r.compose(&[layer(&frame)]);
    let first = r.take_pipeline_counters();
    assert!(
        first.compose_draws + first.compose_passes > 0,
        "the first frame draws"
    );
    let _ = r.compose(&[layer(&frame)]);
    let second = r.take_pipeline_counters();
    assert_eq!(second.compose_draws, 0, "an unchanged scene draws nothing");
    assert_eq!(second.compose_passes, 0, "and submits nothing");
    assert_eq!(second.compose_skips, 0, "a memo hit is not a gated frame");
    assert_eq!(second.ring_publishes + second.ring_gated, 0);
}

#[test]
fn timestamp_collection_is_off_by_default_and_counts_nothing() {
    let Some(mut g) = gpu(64, 48) else { return };
    // Off means off even if the developer's shell exported FERROUS_GPU_STATS.
    g.set_timestamp_collection(false);
    assert!(!g.timestamp_collection());
    // Force a full compose every time: a still scene would reuse tiles and record no pass to
    // time on the second composition.
    g.damage_enabled = false;
    g.prefix_enabled = false;
    let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
    let _ = g.compose(&[layer(&frame)]);
    let c = g.take_pipeline_counters();
    assert_eq!(
        c.timestamp_resolves, 0,
        "no query resolve when nobody watches"
    );
    assert_eq!(c.timestamp_reads, 0, "no timing buffer map/read either");
    assert_eq!(g.last_gpu_ms(), None, "no number is fabricated");
    assert_eq!(g.take_perf_ms(), (None, None));
    assert_eq!(
        g.take_perf_total_ms(),
        None,
        "no submission timing when nobody watches"
    );

    if g.timing.is_none() {
        eprintln!("adapter has no timestamp queries; the off case is all that can run");
        return;
    }
    g.set_timestamp_collection(true);
    assert!(g.timestamp_collection());
    let _ = g.compose(&[layer(&frame)]);
    let c = g.take_pipeline_counters();
    assert_eq!(
            c.timestamp_resolves,
            if g.encoder_timestamps { 3 } else { 1 },
            "the timed passes, plus the whole submission and its segments when the encoder can carry a timestamp"
        );
    assert_eq!(c.timestamp_reads, 1, "the timing buffer is read back once");
    let ms = g.last_gpu_ms().expect("a pass time while collecting");
    assert!((0.0..1000.0).contains(&ms), "sane pass time: {ms}");
    let total = g.take_perf_total_ms();
    if g.encoder_timestamps {
        let total = total.expect("the whole submission, once");
        assert!(
            total >= ms,
            "the submission cannot be shorter than one of its passes: {total} < {ms}"
        );
    } else {
        assert_eq!(
            total, None,
            "no submission timing without the encoder feature"
        );
    }
    assert_eq!(
        g.take_perf_ms().0,
        Some(ms),
        "the perf log gets the same value"
    );
    // The segments are the submission split into named spans; together they cannot exceed it.
    if g.encoder_timestamps {
        let segs = g
            .take_perf_segments_ms()
            .expect("the segments of the submission, once");
        assert_eq!(segs.len(), SEGMENTS);
        let sum: f32 = segs.iter().sum();
        assert!(
            sum <= total.unwrap() + 0.001,
            "the spans cannot add up to more than the submission: {sum} > {:?}",
            total
        );
        assert!(
            segs.iter().all(|s| (0.0..1000.0).contains(s)),
            "sane spans: {segs:?}"
        );
        assert_eq!(
            g.take_perf_segments_ms(),
            None,
            "handed out once, like the pass times"
        );
    }

    // Turning the consumer off drops the reading and the timestamp work with it.
    g.set_timestamp_collection(false);
    assert_eq!(g.last_gpu_ms(), None);
    let _ = g.compose(&[layer(&frame)]);
    let c = g.take_pipeline_counters();
    assert_eq!(c.timestamp_resolves, 0);
    assert_eq!(c.timestamp_reads, 0);
}

/// P1-4: a pending frame older than `PENDING_STALE_AFTER` is dropped, so the first frame after
/// an idle pause is the new picture, not the one that was in flight before the pause. Normal
/// pacing (one frame of latency) is untouched.
#[test]
fn a_long_idle_drops_the_pending_frame() {
    let Some(mut g) = gpu(64, 48) else { return };
    let red = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
    let green = VideoFrame::solid(64, 48, [0, 255, 0, 255]);
    let (first, current) = g.compose_pipelined(&[layer(&red)], Vec::new(), false);
    assert!(current, "the prime returns its own frame");
    assert_eq!(&first.data[..4], &[0, 0, 255, 255]);
    let (second, current) = g.compose_pipelined(&[layer(&green)], Vec::new(), false);
    assert!(!current);
    assert_eq!(&second.data[..4], &[0, 0, 255, 255], "one frame behind");

    // Pretend the render loop sat idle past the threshold (no composition for ~1.25 s).
    g.pending_since =
        Some(std::time::Instant::now() - PENDING_STALE_AFTER - std::time::Duration::from_secs(1));
    let (fresh, current) = g.compose_pipelined(&[layer(&green)], Vec::new(), false);
    assert!(current, "the first frame after the idle is the fresh one");
    assert_eq!(
        &fresh.data[..4],
        &[0, 255, 0, 255],
        "not the pre-pause picture"
    );
    assert_eq!(
        g.pending_since.map(|at| at.elapsed() < PENDING_STALE_AFTER),
        Some(true),
        "the new pipeline is freshly stamped"
    );

    // Normal pacing resumes: the next call is one frame behind again.
    let (next, current) = g.compose_pipelined(&[layer(&red)], Vec::new(), false);
    assert!(!current);
    assert_eq!(&next.data[..4], &[0, 255, 0, 255]);
}

#[test]
fn pipeline_counter_since_ignores_history_and_keeps_gauges() {
    let before = PipelineCounters {
        compose_passes: 3,
        canvas_copies: 2,
        ..Default::default()
    };
    let after = PipelineCounters {
        compose_passes: 5,
        canvas_copies: 2,
        encoder_sessions: 1,
        vram_bytes: 4096,
        ..before
    };
    let d = after.since(&before);
    assert_eq!(d.compose_passes, 2);
    assert_eq!(d.canvas_copies, 0);
    assert_eq!(d.encoder_sessions, 1);
    assert_eq!(d.vram_bytes, 4096);

    // Summing work leaves the gauges from the compositor that owns them.
    let mut total = after;
    total.add_work(&PipelineCounters::default());
    assert_eq!(total.vram_bytes, 4096);
    assert_eq!(total.encoder_sessions, 1);
    assert_eq!(total.compose_passes, 5);
}
