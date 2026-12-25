//! HUNT-RSS §13 measurement: what a **static** JPEG Link keeps allocated, from the sender's own
//! gauge and from the process's private bytes, before and after the idle release.
//!
//! ```text
//! cargo run --release -p ferrous-link --example link_scratch_idle -- 1080p 60
//! cargo run --release -p ferrous-link --example link_scratch_idle -- 1440p 60
//! ```
//!
//! One real sender feeds one real receiver over loopback. The receiver has to be connected for
//! `has_clients()`, and it is polled - and the picture discarded - during the static phase so its
//! **own** idle release (HUNT-RSS §12) never fires; what this harness reports must be the sender's
//! scratch alone. The sender's signal - "no JPEG job dispatched" - is what is under test. The warm
//! phase alternates two pictures so every encode worker runs and holds its scratch; the static phase
//! repeats one picture, which is what the engine does for a scene that has not changed.
//!
//! This is a measurement, not a gate: `cargo test -p ferrous-link` has the assertions.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{LinkCodec, VideoFrame};
use ferrous_link::sender::SenderConfig;
use ferrous_link::{LinkReceiver, LinkSender};

/// A JFIF-range YCbCr picture (`nv12_jfif`): the way the compositor hands a JPEG Link its planes,
/// so the encode takes the shipping `planar` + `jpeg` path (three bytes a pixel a worker).
fn jfif(w: u32, h: u32, y: u8, cb: u8, cr: u8) -> VideoFrame {
    let n = (w * h) as usize;
    let mut planes = vec![y; n + n / 2];
    for pair in planes[n..].as_chunks_mut::<2>().0 {
        pair.copy_from_slice(&[cb, cr]);
    }
    VideoFrame {
        width: w,
        height: h,
        data: Arc::new(Vec::new()),
        nv12: Some(Arc::new(planes)),
        nv12_jfif: true,
        gpu: None,
        src_nv12: None,
        changes: None,
    }
}

#[cfg(windows)]
mod host {
    use windows::Win32::System::Threading::GetCurrentProcess;

    /// `PROCESS_MEMORY_COUNTERS`, as psapi defines it (two `DWORD`s then `SIZE_T`s). `pagefile` is
    /// the private commit - the number that moves when an allocation is made or given back.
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
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut MemoryCounters,
            cb: u32,
        ) -> i32;
    }

    /// (private bytes now, working set now).
    pub fn memory() -> Option<(usize, usize)> {
        let cb = std::mem::size_of::<MemoryCounters>() as u32;
        let mut counters = MemoryCounters {
            cb,
            ..Default::default()
        };
        // SAFETY: the current-process pseudo-handle, a struct sized by its own `cb`, and the API's
        // own return code.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess().0, &mut counters, cb) } != 0;
        ok.then_some((counters.pagefile, counters.working_set))
    }
}

#[cfg(not(windows))]
mod host {
    pub fn memory() -> Option<(usize, usize)> {
        None
    }
}

fn main() {
    let res = std::env::args().nth(1).unwrap_or_else(|| "1080p".into());
    let idle_secs: u64 = std::env::args()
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
    // Two high-chroma pictures to alternate, and a third to go static on, so the first static push
    // is itself a real encode (and the edge starts from it).
    let a = jfif(w, h, 29, 255, 107); // blue
    let b = jfif(w, h, 150, 43, 21); // green
    let still = jfif(w, h, 76, 84, 255); // red

    let s = LinkSender::start(SenderConfig {
        name: format!("Scratch {res}"),
        codec: LinkCodec::Jpeg {
            quality: 90,
            full_chroma: false,
        },
        width: w,
        height: h,
        fps: 30,
        port: 0,
        pin: String::new(),
        audio: false,
        ffmpeg: PathBuf::from("ffmpeg"),
        external_stream: false,
    })
    .expect("sender");
    let r = LinkReceiver::start(
        &format!("127.0.0.1:{}", s.port),
        "",
        PathBuf::from("ffmpeg"),
        None,
    );
    // Let the handshake finish, then take the baseline after the receiver's own allocations settle.
    std::thread::sleep(Duration::from_millis(800));
    let (priv0, ws0) = host::memory().unwrap_or((0, 0));

    // Warm: alternate pictures for 6 s, drawing them so the receiver's session is live.
    let warm = Instant::now();
    let mut alt = true;
    while warm.elapsed() < Duration::from_secs(6) {
        s.push_frame(if alt { &a } else { &b });
        alt = !alt;
        std::thread::sleep(Duration::from_millis(33));
        let _ = r.latest_frame();
    }
    // Let the last jobs land, then read the state a static Link would sit in.
    std::thread::sleep(Duration::from_millis(250));
    let (priv_warm, ws_warm) = host::memory().unwrap_or((0, 0));
    let scratch_warm = s.stats.encoder_scratch_bytes.load(Ordering::Relaxed);
    let workers = ferrous_core::cpu::software_worker_count(16);

    // Static: repeat one picture at the source cadence. The sender's dispatcher sees only repeats;
    // after its idle threshold it releases one token per worker. Sample the gauge and the process
    // private bytes for the whole idle window.
    //
    // The receiver is polled and the picture discarded: it has its own idle release (HUNT-RSS §12),
    // and letting it fire would put a second ~200 MB drop into the same process's private bytes. The
    // number this harness reports must be the **sender's** scratch alone.
    let static_start = Instant::now();
    let mut edge: Option<Duration> = None;
    let mut last_sample = Instant::now();
    while static_start.elapsed() < Duration::from_secs(idle_secs) {
        s.push_frame(&still);
        let _ = r.latest_frame();
        std::thread::sleep(Duration::from_millis(33));
        if edge.is_none() && s.stats.encoder_scratch_bytes.load(Ordering::Relaxed) == 0 {
            edge = Some(static_start.elapsed());
        }
        if last_sample.elapsed() >= Duration::from_secs(5) {
            last_sample = Instant::now();
            let (pv, _) = host::memory().unwrap_or((0, 0));
            println!(
                "  t={:>3} s  scratch {:>7.1} MB  private {:>7.1} MB",
                static_start.elapsed().as_secs(),
                s.stats.encoder_scratch_bytes.load(Ordering::Relaxed) as f64 / 1e6,
                pv as f64 / 1e6,
            );
        }
    }
    let scratch_idle = s.stats.encoder_scratch_bytes.load(Ordering::Relaxed);
    let (priv_idle, ws_idle) = host::memory().unwrap_or((0, 0));

    // Resume: a new picture (a fresh buffer with new content), timed to the receiver's hand-off.
    let resume_frame = jfif(w, h, 76, 84, 20);
    let resume = Instant::now();
    let mut resumed = None;
    while resume.elapsed() < Duration::from_secs(3) {
        s.push_frame(&resume_frame);
        std::thread::sleep(Duration::from_millis(3));
        if let Some(f) = r.latest_frame() {
            if f.data[1] > 60 && f.data[2] < 80 {
                resumed = Some(resume.elapsed());
                break;
            }
        }
    }

    let mb = |b: u64| b as f64 / 1e6;
    println!();
    println!(
        "HUNT-RSS §13 - static JPEG Link, {w}x{h}, {workers} encode workers, {idle_secs} s idle"
    );
    println!(
        "  sender scratch gauge: {:.1} MB warm -> {:.1} MB idle (per worker {:.2} MB)",
        mb(scratch_warm),
        mb(scratch_idle),
        mb(scratch_warm) / workers as f64,
    );
    println!(
        "  process private: {:.1} MB connected -> {:.1} MB warm -> {:.1} MB idle (delta {:.1} MB); \
         working set {:.1} -> {:.1} -> {:.1} MB",
        priv0 as f64 / 1e6,
        priv_warm as f64 / 1e6,
        priv_idle as f64 / 1e6,
        (priv_warm as f64 - priv_idle as f64) / 1e6,
        ws0 as f64 / 1e6,
        ws_warm as f64 / 1e6,
        ws_idle as f64 / 1e6,
    );
    println!(
        "  idle edge: {:?} after the last changed picture ({} workers released, {:.1} MB, \
         {} episode(s), {} re-acquired)",
        edge.unwrap_or_default(),
        s.stats.encoder_scratch_released.load(Ordering::Relaxed),
        mb(s.stats
            .encoder_scratch_bytes_released
            .load(Ordering::Relaxed)),
        s.stats.encoder_idle_releases.load(Ordering::Relaxed),
        s.stats.encoder_scratch_reacquired.load(Ordering::Relaxed),
    );
    println!(
        "  resume: first new picture handed over after {:?}, scratch back to {:.1} MB",
        resumed.unwrap_or_default(),
        mb(s.stats.encoder_scratch_bytes.load(Ordering::Relaxed)),
    );
    println!("  stats line: {}", s.stats.stats_line());
    drop(r);
    drop(s);
}
