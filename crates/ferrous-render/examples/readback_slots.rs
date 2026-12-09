//! AUDIT-SUMMARY #25 measurement: what the compositor's two BGRA read-back slots cost a **main
//! canvas with no BGRA consumer**, in the process's private bytes, before and after they became
//! lazy.
//!
//! ```text
//! cargo run -p ferrous-render --example readback_slots -- 1080p 60
//! cargo run -p ferrous-render --example readback_slots -- 1440p 60
//! ```
//!
//! One offscreen compositor at the canvas size, `set_bgra(false)` from the first frame: the main
//! canvas is live (the constructor allocates it), nothing on the CPU reads the picture back. The
//! harness reports:
//!
//! * the process **private bytes** right after construction (the eager slots were charged there),
//!   after the warm-up, and sampled through a 60 s run at 60 fps;
//! * the **slots' own bytes**, computed from the canvas size with the exact allocation formula
//!   (`2 x padded_row x height` for two slots), so the same number prints on either side of the
//!   change;
//! * the `pipe/frame` summary, whose `host readback <n> MB (<k> slots)` term is the new gauge: 0
//!   here after the change, `2 x padded_row x height` before it (the line predates the term there).
//!
//! This is a measurement, not a gate: `cargo test -p ferrous-render --lib` has the assertions
//! (`the_first_frame_after_a_bgra_consumer_appears_has_its_picture`).

use std::time::{Duration, Instant};

use ferrous_core::{Transform, VideoFrame};
use ferrous_render::{GpuCompositor, Layer};

#[cfg(windows)]
mod host {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct MemoryCounters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut MemoryCounters,
            cb: u32,
        ) -> i32;
    }

    /// (private bytes now, working set now). `pagefile` is the shared private commit.
    pub fn memory() -> Option<(usize, usize)> {
        let cb = std::mem::size_of::<MemoryCounters>() as u32;
        let mut counters = MemoryCounters {
            cb,
            ..Default::default()
        };
        // SAFETY: the current-process pseudo-handle, a struct sized by its own `cb`, and the API's
        // own return code.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) } != 0;
        ok.then_some((counters.pagefile, counters.working_set))
    }
}

#[cfg(not(windows))]
mod host {
    pub fn memory() -> Option<(usize, usize)> {
        None
    }
}

fn frame(w: u32, h: u32, i: u32) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    // The left third moves, so every composition draws a different picture (a static scene could be
    // served from a memo and never touch the canvas).
    let bar = (i % 3) as usize;
    for (y, row) in px.chunks_mut((w * 4) as usize).enumerate() {
        for (x, color) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let on = (x * 3) / (w as usize) == bar;
            *color = [30, 40, 60, 255];
            if on {
                let v = ((x + y * 7) & 0xFF) as u8;
                *color = [v, v / 2, 200, 255];
            }
        }
    }
    VideoFrame::new(w, h, px)
}

fn main() {
    let res = std::env::args().nth(1).unwrap_or_else(|| "1080p".into());
    let secs: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let (w, h) = match res.as_str() {
        "1080p" => (1920u32, 1080u32),
        "1440p" => (2560u32, 1440u32),
        "4k" => (3840u32, 2160u32),
        other => {
            let (w, h) = other
                .split_once('x')
                .expect("resolution: 1080p, 1440p, 4k or WxH");
            (w.parse().unwrap(), h.parse().unwrap())
        }
    };
    // The exact two-slot allocation: `padded_row = ceil(w * 4 / 256) * 256`, one buffer per slot.
    let padded_row = (w * 4).div_ceil(256) * 256;
    let eager_slots = 2 * u64::from(padded_row) * u64::from(h);
    let mb = |b: u64| b as f64 / 1e6;

    let mut r = match GpuCompositor::new(w, h) {
        Ok(g) if !g.is_software() => g,
        Ok(_) => {
            eprintln!("software adapter; this harness needs a GPU compositor");
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("no GPU compositor ({e:#}); this harness needs one");
            std::process::exit(2);
        }
    };
    let (priv_new, ws_new) = host::memory().unwrap_or((0, 0));
    r.set_want_bgra(false);

    // Warm-up: the canvas is live and the source is uploaded; three frames make that steady state.
    let mut i = 0u32;
    for _ in 0..3 {
        let f = frame(w, h, i);
        let _ = r.compose_into(
            &[Layer {
                frame: &f,
                transform: Transform::default(),
                filters: &[],
            }],
            Vec::new(),
            false,
        );
        i += 1;
    }
    let (priv_warm, ws_warm) = host::memory().unwrap_or((0, 0));
    println!(
        "readback_slots {w}x{h}: two eager slots would be {:.2} MB (2 x {padded_row} x {h}); {}",
        mb(eager_slots),
        r.adapter_name()
    );
    println!(
        "  private: {:.2} MB after construction ({:.2} MB working set), {:.2} MB after warm-up \
         ({:.2} MB working set)",
        priv_new as f64 / 1e6,
        ws_new as f64 / 1e6,
        priv_warm as f64 / 1e6,
        ws_warm as f64 / 1e6,
    );

    // The run: main canvas live, `want_bgra` false, one composition per tick.
    let start = Instant::now();
    let mut last = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        let f = frame(w, h, i);
        let _ = r.compose_into(
            &[Layer {
                frame: &f,
                transform: Transform::default(),
                filters: &[],
            }],
            Vec::new(),
            false,
        );
        i += 1;
        if last.elapsed() >= Duration::from_secs(10) {
            last = Instant::now();
            let (pv, ws) = host::memory().unwrap_or((0, 0));
            println!(
                "  t={:>3} s  private {:>8.2} MB  working set {:>8.2} MB",
                start.elapsed().as_secs(),
                pv as f64 / 1e6,
                ws as f64 / 1e6,
            );
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    let (priv_end, ws_end) = host::memory().unwrap_or((0, 0));
    let c = r.take_pipeline_counters();
    println!(
        "  after {} s, {} frames: private {:.2} MB (working set {:.2}); vram gauge {:.2} MB",
        secs,
        i,
        priv_end as f64 / 1e6,
        ws_end as f64 / 1e6,
        mb(c.vram_bytes),
    );
    println!(
        "  note: the eager slots' {:.2} MB is charged to private bytes at construction before the \
         change; after it the same run holds it only if a BGRA consumer appears",
        mb(eager_slots)
    );

    // The consumer probe: turn BGRA on for one pipelined pair (which primes both slots), then off.
    // The delta from the no-consumer state is what the allocation costs this process. Before the
    // change the slots already existed, so the same probe shows ~0; after it, this is where they
    // appear.
    r.set_want_bgra(true);
    let f = frame(w, h, i);
    let _ = r.compose_pipelined(
        &[Layer {
            frame: &f,
            transform: Transform::default(),
            filters: &[],
        }],
        Vec::new(),
        false,
    );
    r.discard_pending();
    let (priv_consumer, ws_consumer) = host::memory().unwrap_or((0, 0));
    let after_probe = r.take_pipeline_counters();
    let slots_text = match host_readback(&after_probe) {
        Some((mb, n)) => format!("slots now hold {mb:.2} MB in {n} buffers"),
        // The pre-change build has no such term in the line.
        None => format!(
            "slots hold {:.2} MB (formula; no gauge in this build)",
            mb(eager_slots)
        ),
    };
    println!(
        "  consumer probe: private {:+.2} MB, working set {:+.2} MB ({slots_text}); read-backs {}",
        (priv_consumer as f64 - priv_end as f64) / 1e6,
        (ws_consumer as f64 - ws_end as f64) / 1e6,
        after_probe.bgra_readbacks,
    );

    // Control: if a plain, touched 64 MB heap allocation does not move private bytes either, the
    // metric is blind to this process's large allocations and the slots' cost cannot be read from
    // it (report the gauge and the formula instead).
    let (priv_pre_ballast, _) = host::memory().unwrap_or((0, 0));
    let mut ballast = vec![7u8; 64 << 20];
    for chunk in ballast.chunks_mut(4096) {
        chunk[0] = 1;
    }
    let (priv_ballast, _) = host::memory().unwrap_or((0, 0));
    drop(ballast);
    let (priv_post_ballast, _) = host::memory().unwrap_or((0, 0));
    println!(
        "  control: touch 64 MB heap -> private {:+.2} MB; drop -> {:+.2} MB (the metric {} large \
         allocations)",
        (priv_ballast as f64 - priv_pre_ballast as f64) / 1e6,
        (priv_post_ballast as f64 - priv_ballast as f64) / 1e6,
        if priv_ballast.saturating_sub(priv_pre_ballast) > (32 << 20) {
            "sees"
        } else {
            "does not see"
        }
    );
    // The `host readback <n> MB (<k> slots)` term is the new gauge (absent before the change).
    println!("  pipe/frame: {}", after_probe.summary(1));
}

/// The `host readback <n> MB (<k> slots)` term of the summary, when the build has it.
fn host_readback(c: &ferrous_render::PipelineCounters) -> Option<(f64, u64)> {
    let line = c.summary(1);
    let rest = line.split("host readback ").nth(1)?;
    let mut it = rest.split_whitespace();
    let mb: f64 = it.next()?.parse().ok()?;
    let _ = it.next()?; // "MB"
    let slots: u64 = it.next()?.trim_start_matches('(').parse().ok()?;
    Some((mb, slots))
}
