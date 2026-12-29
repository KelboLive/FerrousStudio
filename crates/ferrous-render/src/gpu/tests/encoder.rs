//! GPU encoder tests.
//!
//! Tests NVENC integration and encoder group management.
use super::*;

/// Reads one group slot back (the D1-B parity check). Test-only: the production path never
/// reads a slot back.
#[cfg(windows)]
fn read_group_slot(g: &GpuCompositor, group: usize, slot: usize) -> Option<Vec<u8>> {
    let (w, h) = (g.width, g.height);
    let row =
        (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = g.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("slot readback"),
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = g.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &g.encoders[group].slots[slot],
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
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .ok()?
        .ok()?;
    let data = buffer.slice(..).get_mapped_range().ok()?.to_vec();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        let start = y * row as usize;
        out.extend_from_slice(&data[start..start + (w * 4) as usize]);
    }
    Some(out)
}

fn encoder_config(w: u32, h: u32) -> ferrous_nvenc::Config {
    ferrous_nvenc::Config {
        codec: ferrous_nvenc::Codec::H264,
        input: (w, h),
        output: (w, h),
        fps: 30,
        rate: ferrous_nvenc::Rate::Cbr(1000),
        preset: 5,
        keyframe_interval_frames: 30,
        lookahead: false,
        multipass: false,
        bframes: 0,
        b_ref: false,
    }
}

#[test]
fn encoder_group_key_is_input_size_and_format_only() {
    let a = EncoderGroupKey::bgra(1920, 1080);
    assert_eq!(a, EncoderGroupKey::bgra(1920, 1080));
    assert_ne!(a, EncoderGroupKey::bgra(1280, 720));
    assert_ne!(EncoderGroupKey::bgra(1920, 1081), a);
    assert_eq!(a.format, EncoderSlotFormat::Bgra8Unorm);
    assert_eq!(a.bytes_per_frame(), 1920 * 1080 * 4);
    // A group key is a hash-map key (the compositor keeps one entry per group).
    let mut set = std::collections::HashSet::new();
    set.insert(a);
    set.insert(EncoderGroupKey::bgra(1920, 1080));
    set.insert(EncoderGroupKey::bgra(1280, 720));
    assert_eq!(set.len(), 2);
}

#[test]
fn group_policy_follows_the_d5_exclusions() {
    let config = encoder_config(1920, 1080);
    let key = EncoderGroupKey::bgra(1920, 1080);
    let opts = EncoderGroupOptions::new(false);
    assert!(group_accepts(key, &config, false, &config, opts));

    // Dynamic bitrate: never shared, even with identical static settings.
    assert!(!group_accepts(
        key,
        &config,
        false,
        &config,
        opts.with_dynamic_bitrate(true)
    ));

    // A different keyframe cadence (a replay segment) needs its own session.
    let mut replay = config.clone();
    replay.keyframe_interval_frames = 15;
    assert!(!group_accepts(key, &config, false, &replay, opts));

    // Hold-static is a property of the encoder thread, so the behaviours cannot mix.
    assert!(!group_accepts(
        key,
        &config,
        false,
        &config,
        EncoderGroupOptions::new(true)
    ));

    // A different input size is a different slot key, and a different codec is a different
    // encoding identity.
    assert!(!group_accepts(
        EncoderGroupKey::bgra(1280, 720),
        &config,
        false,
        &config,
        opts
    ));
    let mut hevc = config.clone();
    hevc.codec = ferrous_nvenc::Codec::Hevc;
    assert!(!group_accepts(key, &config, false, &hevc, opts));

    // A per-consumer GOP is excluded from the identity but still has to match the session's.
    let mut same = config.clone();
    same.keyframe_interval_frames = config.keyframe_interval_frames;
    assert!(group_accepts(key, &config, false, &same, opts));
}

/// P0-2 acceptance on hardware: two outputs with identical settings join one session, one
/// canvas copy per frame reaches both, and detaching one leaves the other running.
#[test]
#[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
fn hardware_encoder_group_copies_once_and_fans_out() {
    use ferrous_nvenc::share::OverflowPolicy;
    use std::time::{Duration, Instant};

    let Some(mut g) = gpu(320, 240) else { return };
    let config = encoder_config(320, 240);
    let opts = EncoderGroupOptions::new(false)
        .with_queue_capacity(32)
        .with_overflow(OverflowPolicy::DropOldest);
    let a = g
        .add_encoder(config.clone(), opts)
        .expect("first encoder consumer");
    assert!(!a.shared);
    assert_eq!(a.session_consumers, 1);
    let b = g
        .add_encoder(config.clone(), opts)
        .expect("second encoder consumer");
    assert!(b.shared, "identical settings must join the running session");
    assert_eq!(b.session_consumers, 2);
    assert_eq!(g.encoder_count(), 1, "one group, one session");

    let frame = VideoFrame::solid(320, 240, [40, 120, 200, 255]);
    let layers = [layer(&frame)];
    g.set_want_bgra(false);
    let mut pa = std::collections::BTreeMap::new();
    let mut pb = std::collections::BTreeMap::new();
    let mut fed = 0u64;
    let deadline = Instant::now() + Duration::from_secs(50);
    // Feed at least 60 frames and keep going until both consumers got a packet; the encoder may
    // be behind whenever another GPU test runs alongside this one.
    while fed < 600 && (fed < 60 || pa.is_empty() || pb.is_empty()) {
        assert!(Instant::now() < deadline, "timed out feeding the encoder");
        g.set_encode_pts(Some(fed));
        let _ = g.compose_into(&layers, Vec::new(), false);
        fed += 1;
        while let Some(p) = a.consumer.try_recv() {
            pa.insert(p.pts, p.data().to_vec());
        }
        while let Some(p) = b.consumer.try_recv() {
            pb.insert(p.pts, p.data().to_vec());
        }
        if fed >= 60 {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // Give the worker a moment to collect the last pictures.
    let settle = Instant::now() + Duration::from_secs(10);
    while Instant::now() < settle && (pa.is_empty() || pb.is_empty()) {
        while let Some(p) = a.consumer.try_recv() {
            pa.insert(p.pts, p.data().to_vec());
        }
        while let Some(p) = b.consumer.try_recv() {
            pb.insert(p.pts, p.data().to_vec());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let common = *pa
        .keys()
        .find(|pts| pb.contains_key(pts))
        .expect("both consumers received a packet");
    assert_eq!(
        pa[&common], pb[&common],
        "the fan-out must be byte-identical"
    );

    let c = g.take_pipeline_counters();
    println!(
            "one session, two consumers: {} compositions, {} slot copies, {} direct composes, {} groups, {} skipped",
            c.compose_passes,
            c.encoder_slot_copies,
            c.encoder_direct_composes,
            c.encoder_groups,
            c.skipped_frames
        );
    assert_eq!(c.encoder_groups, 1, "one group for both outputs");
    assert_eq!(c.encoder_sessions, 1, "one NVENC session");
    assert_eq!(c.encoder_consumers, 2);
    assert!(
        c.encoder_slot_copies <= c.compose_passes,
        "{} copies for {} compositions: never more than one per group per frame",
        c.encoder_slot_copies,
        c.compose_passes
    );
    assert!(
        c.encoder_direct_composes + c.encoder_slot_copies + c.skipped_frames >= c.compose_passes,
        "every composition got its one copy (or was drawn into the slot, or skipped a busy one)"
    );
    // The free fence, not a sleep, decides reuse: the unthrottled test loop may outrun the
    // encoder (that is the skip counter, the documented back-pressure), but every recorded copy
    // still belongs to a slot the fence said was free.
    assert!(
        a.stats.frames.load(Ordering::Relaxed) > 0,
        "the encoder encoded something"
    );

    // Detaching one output leaves the other running on the same session.
    a.consumer.detach();
    let before = b.consumer.received();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut pts = fed;
    while b.consumer.received() == before && Instant::now() < deadline {
        g.set_encode_pts(Some(pts));
        let _ = g.compose_into(&layers, Vec::new(), false);
        while b.consumer.try_recv().is_some() {}
        pts += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(g.encoder_count(), 1, "the shared group stays");
    assert!(
        b.consumer.received() > before,
        "the remaining consumer keeps receiving"
    );

    b.consumer.detach();
    // With the last consumer gone the hub asks the session to stop; the next tick reaps it.
    let deadline = Instant::now() + Duration::from_secs(10);
    while g.encoder_count() > 0 && Instant::now() < deadline {
        g.encoders_tick(pts);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(g.encoder_count(), 0, "the last detach closes the session");
    let c = g.take_pipeline_counters();
    assert_eq!(c.encoder_groups, 0);
    assert_eq!(c.encoder_sessions, 0);
}

/// D5/B1: a dynamic-bitrate output never joins a running *session* even when its static
/// settings match, but it reads the same picture: one conversion group, two sessions.
#[test]
#[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
fn hardware_dynamic_bitrate_gets_its_own_session_and_shares_the_conversion() {
    use std::time::Instant;

    let Some(mut g) = gpu(320, 240) else { return };
    let config = encoder_config(320, 240);
    let opts = EncoderGroupOptions::new(false).with_queue_capacity(8);
    let shared = g.add_encoder(config.clone(), opts).expect("shared output");
    let dynamic = g
        .add_encoder(config.clone(), opts.with_dynamic_bitrate(true))
        .expect("dynamic-bitrate output");
    assert!(!dynamic.shared, "it cannot join the running session");
    assert_eq!(
        g.encoder_count(),
        1,
        "one conversion group: the picture is the same"
    );

    let frame = VideoFrame::solid(320, 240, [40, 120, 200, 255]);
    let layers = [layer(&frame)];
    g.set_want_bgra(false);
    let mut got_shared = 0;
    let mut got_dynamic = 0;
    for pts in 0..20 {
        g.set_encode_pts(Some(pts));
        let _ = g.compose_into(&layers, Vec::new(), false);
        while shared.consumer.try_recv().is_some() {
            got_shared += 1;
        }
        while dynamic.consumer.try_recv().is_some() {
            got_dynamic += 1;
        }
        // Pace it so both sessions keep up and the copy count is about the group, not skips.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let c = g.take_pipeline_counters();
    assert_eq!(c.encoder_groups, 1, "one conversion ring");
    assert_eq!(c.encoder_sessions, 2, "two encoding identities");
    println!(
        "D5 + B1: {} compositions -> {} conversions, {} copies, {} blits, {} groups, {} sessions",
        c.compose_passes,
        c.encoder_conversions,
        c.encoder_slot_copies,
        c.video_processor_blits,
        c.encoder_groups,
        c.encoder_sessions
    );
    assert!(
        c.encoder_slot_copies <= c.compose_passes,
        "{} copies for {} compositions: one per conversion group, not one per session",
        c.encoder_slot_copies,
        c.compose_passes
    );
    assert!(
        c.encoder_conversions <= c.compose_passes,
        "{} conversions queued for {} compositions",
        c.encoder_conversions,
        c.compose_passes
    );
    assert!(
        got_shared > 0 && got_dynamic > 0,
        "both sessions encoded: {got_shared} and {got_dynamic} packets"
    );
    drop(shared);
    drop(dynamic);
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while g.encoder_count() > 0 && Instant::now() < deadline {
        g.encoders_tick(0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(g.encoder_count(), 0);
}

#[cfg(windows)]
/// B1 acceptance on hardware: a stream and a record with different encoding profiles at the
/// same size share **one** conversion and run **two** sessions. Every frame is one
/// `VideoProcessorBlt`, both consumers get packets, and the second session (a deeper
/// look-ahead/B-frame pool) grows the ring without corrupting the first.
#[test]
#[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
fn hardware_two_profiles_share_one_conversion() {
    use ferrous_nvenc::share::OverflowPolicy;
    use std::time::{Duration, Instant};

    let Some(mut g) = gpu(640, 360) else { return };
    // A live stream: no look-ahead, no B-frames, multipass off.
    let mut live = encoder_config(640, 360).live_defaults();
    live.keyframe_interval_frames = 60;
    // A recording: look-ahead, B-frames and multipass on. Same size and canvas, different
    // encoding identity, so it must be a second session and share the conversion.
    let mut record = encoder_config(640, 360).recording_defaults();
    record.keyframe_interval_frames = 60;
    let record_pool = record.input_pool_size();
    assert_ne!(
        ferrous_nvenc::share::ConfigHash::of(&live),
        ferrous_nvenc::share::ConfigHash::of(&record),
        "the test needs two distinct encoding identities"
    );
    let opts = EncoderGroupOptions::new(false)
        .with_queue_capacity(32)
        .with_overflow(OverflowPolicy::DropOldest);
    let a = g.add_encoder(live, opts).expect("stream session");
    let b = g.add_encoder(record, opts).expect("record session");
    assert!(!b.shared, "a different encoding identity is a new session");
    assert_eq!(g.encoder_count(), 1, "one conversion group");
    assert_eq!(g.encoders[0].sessions.len(), 2, "two sessions");
    // The stream's pool is 3 NV12 inputs (the formula's 2 is floored; F2), and the record's
    // look-ahead profile grows the shared ring to its own pool (8 look-ahead + 2), and both
    // sessions then read those slots.
    assert!(
        g.encoders[0].ring.depth() >= record_pool,
        "the ring grew to the deepest session pool ({} slots)",
        g.encoders[0].ring.depth()
    );

    let frame = VideoFrame::solid(640, 360, [40, 120, 200, 255]);
    let layers = [layer(&frame)];
    g.set_want_bgra(false);
    let mut pa = std::collections::BTreeSet::new();
    let mut pb = std::collections::BTreeSet::new();
    let fed = 80u64;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut pts = 0u64;
    while pts < fed || pa.is_empty() || pb.is_empty() {
        assert!(
                Instant::now() < deadline,
                "timed out feeding the encoders: {} frames fed, stream {} packets, record {} packets; ring {} conversions, {} dropped; skipped {} + {}",
                pts,
                pa.len(),
                pb.len(),
                g.encoders[0].ring.conversions(),
                g.encoders[0].ring.dropped(),
                a.stats.skipped.load(Ordering::Relaxed),
                b.stats.skipped.load(Ordering::Relaxed)
            );
        g.set_encode_pts(Some(pts));
        let _ = g.compose_into(&layers, Vec::new(), false);
        pts += 1;
        while let Some(p) = a.consumer.try_recv() {
            pa.insert(p.pts);
        }
        while let Some(p) = b.consumer.try_recv() {
            pb.insert(p.pts);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(g.encoders[0].sessions.len(), 2, "two sessions, one ring");
    // `video_processor_blits` trails the render thread (it is read from the conversion ring):
    // wait for the ring to go quiet so the work counters describe every fed frame.
    let quiet = Instant::now() + Duration::from_secs(10);
    let mut last = u64::MAX;
    while Instant::now() < quiet {
        let ring = &g.encoders[0].ring;
        let done = ring.conversions() + ring.dropped();
        if done == last && done > 0 {
            break;
        }
        last = done;
        std::thread::sleep(Duration::from_millis(100));
    }
    let c = g.take_pipeline_counters();
    println!(
            "B1: {} compositions, {} conversions, {} vp blits, {} slot copies, {} dropped, {} groups, {} sessions, packets {} + {} | vram {:.1} MB (BGRA slots {:.1}, NV12 ring {:.1})",
            c.compose_passes,
            c.encoder_conversions,
            c.video_processor_blits,
            c.encoder_slot_copies,
            c.encoder_dropped_frames,
            c.encoder_groups,
            c.encoder_sessions,
            pa.len(),
            pb.len(),
            c.vram_bytes as f64 / (1024.0 * 1024.0),
            c.vram_encoder_bytes as f64 / (1024.0 * 1024.0),
            c.vram_nv12_bytes as f64 / (1024.0 * 1024.0)
        );
    assert_eq!(c.encoder_groups, 1, "one BGRA→NV12 conversion ring");
    assert_eq!(c.encoder_sessions, 2, "two NVENC sessions");
    assert_eq!(
        c.encoder_conversions, c.encoder_slot_copies,
        "every fed frame queued exactly one conversion, whatever the session count"
    );
    assert_eq!(
        c.video_processor_blits, c.encoder_conversions,
        "every queued conversion ran; no extra per-session blit"
    );
    assert!(
        !pa.is_empty() && !pb.is_empty(),
        "both consumers received packets: {} and {}",
        pa.len(),
        pb.len()
    );
    // The two sessions see the same frames: the record's packets include the stream's timeline.
    assert!(
        pa.iter().any(|pts| pb.contains(pts)),
        "the two sessions consumed the same converted pictures"
    );

    drop(a);
    drop(b);
    let deadline = Instant::now() + Duration::from_secs(15);
    while g.encoder_count() > 0 && Instant::now() < deadline {
        g.encoders_tick(0);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(g.encoder_count(), 0);
}

/// D1-B prototype: with `FERROUS_ENCODER_SLOT_SHARED=1` and a single consumer group, the frame
/// is composed straight into the group's slot and no canvas copy is made.
#[cfg(windows)]
#[test]
#[ignore = "needs an NVIDIA GPU (NVENC) and FERROUS_ENCODER_SLOT_SHARED=1"]
fn hardware_slot_shared_composes_without_a_copy() {
    if !slot_shared_enabled() {
        eprintln!("set FERROUS_ENCODER_SLOT_SHARED=1 to run the D1-B prototype");
        return;
    }
    use std::time::{Duration, Instant};

    let Some(mut g) = gpu(1920, 1080) else { return };
    assert!(g.slot_shared, "the flag is read at construction");
    let config = encoder_config(1920, 1080);
    let a = g
        .add_encoder(
            config,
            EncoderGroupOptions::new(false).with_queue_capacity(32),
        )
        .expect("encoder consumer");
    assert!(a.slot_shared);

    // `want_bgra` on would need the private canvas; the engine turns it off for encoder-only
    // frames, which is the shape this prototype targets.
    let frame = VideoFrame::solid(1920, 1080, [40, 120, 200, 255]);
    let layers = [layer(&frame)];
    g.set_want_bgra(false);
    let sink = a.consumer;
    let mut packets = 0u64;
    let mut compose_time = Duration::ZERO;
    let deadline = Instant::now() + Duration::from_secs(50);
    for pts in 0..20u64 {
        assert!(Instant::now() < deadline, "timed out feeding the encoder");
        g.set_encode_pts(Some(pts));
        let t = Instant::now();
        let _ = g.compose_into(&layers, Vec::new(), false);
        compose_time += t.elapsed();
        while sink.try_recv().is_some() {
            packets += 1;
        }
        // Pace it: the measurement is about the copy, not about the encoder being behind (a busy
        // slot falls back to the canvas + copy path, which is correct but not what we measure).
        std::thread::sleep(Duration::from_millis(20));
    }
    let c = g.take_pipeline_counters();
    println!(
            "D1-B: {} compositions, {} direct, {} slot copies, {} canvas copies, {} packets, {:.3} ms/compose",
            c.compose_passes,
            c.encoder_direct_composes,
            c.encoder_slot_copies,
            c.canvas_copies,
            packets,
            compose_time.as_secs_f64() * 1000.0 / c.compose_passes.max(1) as f64
        );
    assert_eq!(
        c.encoder_direct_composes, c.compose_passes,
        "every composed frame went into the slot"
    );
    assert_eq!(c.encoder_slot_copies, 0, "no canvas -> slot copy at all");
    assert_eq!(c.canvas_copies, 0);
    assert!(packets > 0, "the encoder produced packets");

    // Parity: the slot holds the whole picture the composite pass drew (a slot may be written by
    // any of the last frames, and all frames here are the same solid colour).
    let expected = [40u8, 120, 200, 255];
    let mut checked = 0;
    for slot in 0..g.encoders[0].slots.len() {
        let pixels = read_group_slot(&g, 0, slot).expect("slot read-back");
        assert_eq!(pixels.len(), 1920 * 1080 * 4);
        assert!(
            pixels.as_chunks::<4>().0.iter().all(|p| p == &expected),
            "slot {slot} holds the composed picture"
        );
        checked += 1;
    }
    assert_eq!(checked, 3, "all three encoder slots were reachable");

    sink.detach();
    let deadline = Instant::now() + Duration::from_secs(10);
    while g.encoder_count() > 0 && Instant::now() < deadline {
        g.encoders_tick(20);
        std::thread::sleep(Duration::from_millis(5));
    }
}
