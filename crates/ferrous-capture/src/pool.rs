//! The CPU read-back pool and its idle edge (AUDIT-SUMMARY #25b).
//!
//! A source that reads pictures back to the CPU (DXGI, WGC, and the WGC HDR tone-map path) holds a
//! [`FramePool`] of up to [`ferrous_core::FramePool`]'s six BGRA pictures. That is 49.7 MB at 1080p,
//! 88.5 MB at 1440p and 199 MB at 4K **per source**, and it used to stay allocated for as long as the
//! source existed, whether or not anything was being captured.
//!
//! The fix is a trim on the same 1 s idle edge the rest of the app uses (the Link receiver's
//! `IDLE_AFTER_US`; the capture crate's own `cpu_wanted` grace): once no picture has come out of the
//! pool for [`IDLE_AFTER`], everything beyond the working set is handed back. It is a **trim, not a
//! clear**: the newest picture stays, so the first frame after the pause reuses it instead of
//! allocating 8 MB, and nothing about the capture session changes (no restart, no new device, no
//! dropped frame — the next frame is read back into the kept buffer exactly as every frame before it).

use std::time::{Duration, Instant};

use ferrous_core::{FramePool, VideoFrame};

/// How long a read-back may go unused before it gives its spare pictures back. The same 1 s edge the
/// Link receiver's pools use (`IDLE_AFTER_US` in `ferrous-link`), so the app has one definition of
/// "nobody is using this picture".
pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(1);

/// Pictures kept so the first frame after the idle edge allocates nothing. One is the whole working
/// set: a frame is taken from the pool, filled, and tracked back.
pub(crate) const WORKING_SET: usize = 1;

/// A [`FramePool`] that knows when it was last used, so a capture thread can give the spare pictures
/// back after [`IDLE_AFTER`] without a second timer or a second definition of idle.
#[derive(Default)]
pub(crate) struct CpuPool {
    pool: FramePool,
    /// When a picture last came out of the pool; `None` until the first read-back.
    last_use: Option<Instant>,
}

impl CpuPool {
    /// A buffer of `len` bytes and whether it is fresh (zeroed); see [`FramePool::take`]. Records the
    /// use that keeps the pool off the idle edge.
    pub(crate) fn take(&mut self, len: usize) -> (Vec<u8>, bool) {
        self.last_use = Some(Instant::now());
        self.pool.take(len)
    }

    /// Remembers a picture this pool's buffer went into (see [`FramePool::track`]).
    pub(crate) fn track(&mut self, frame: &VideoFrame) {
        self.pool.track(frame);
    }

    /// Gives every spare picture back once the source has produced nothing for [`IDLE_AFTER`].
    /// Returns `(pictures, bytes)` this released, or `None` while the source is producing (or when
    /// there is nothing beyond the working set to give back).
    ///
    /// A frame arriving concurrently cannot lose its buffer: [`FramePool::trim`] only frees pictures
    /// this pool alone holds, and the caller is the thread that takes pictures from the pool.
    pub(crate) fn trim_if_idle(&mut self, now: Instant) -> Option<(usize, usize)> {
        let last = self.last_use?;
        if now.saturating_duration_since(last) < IDLE_AFTER {
            return None;
        }
        let (pictures, bytes) = self.pool.trim(WORKING_SET);
        (pictures > 0).then_some((pictures, bytes))
    }

    /// Pictures the pool is holding right now (the idle gauge).
    pub(crate) fn retained_pictures(&self) -> usize {
        self.pool.retained_buffers()
    }

    /// Bytes of the pictures the pool is holding right now (the idle gauge).
    pub(crate) fn retained_bytes(&self) -> usize {
        self.pool.retained_bytes()
    }
}

/// MB for the stats line and the log: decimal, the unit every size in the audit uses.
pub(crate) fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1_000_000.0
}

/// Test-only helpers for the hardware measurement of the idle trim (AUDIT-SUMMARY #25b): a probe
/// window WGC can capture at an exact client size, its animation (a window that never changes
/// delivers no frames at all), and the process's private bytes.
#[cfg(all(test, windows))]
pub(crate) mod probe {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC,
    };
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRect, CreateWindowExW, DestroyWindow, GetClientRect, ShowWindow, SW_SHOW,
        WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    /// A visible top-level window whose client area is exactly `w`x`h` pixels at 96 DPI, filled with
    /// `color` and animated or left static on demand. WGC captures what the window shows; it delivers
    /// a frame only when the content changes, which is how a test makes a source produce nothing.
    pub(crate) struct ProbeWindow {
        hwnd: HWND,
        stop: Arc<AtomicBool>,
        animation: Option<std::thread::JoinHandle<()>>,
    }

    // SAFETY: the handle is a plain Win32 value; only the test thread touches the window, and the
    // animation thread only paints through its own `GetDC`.
    unsafe impl Send for ProbeWindow {}

    impl ProbeWindow {
        pub(crate) fn new(w: i32, h: i32, color: u32) -> Self {
            let title: Vec<u16> = format!("ferrous pool probe {w}x{h}")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let style = WS_POPUP | WS_VISIBLE;
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            // SAFETY: a client-sized rect and the same style the window is created with.
            unsafe {
                AdjustWindowRect(&mut frame, style, false).expect("adjust window rect");
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    windows::core::w!("STATIC"),
                    PCWSTR(title.as_ptr()),
                    style,
                    // At the origin: a probe at the desktop's own size then covers the desktop
                    // exactly, and no part of it is off-screen (Windows does not compose what is
                    // outside the desktop, so those pixels would be stale).
                    0,
                    0,
                    w,
                    h,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("probe window");
                let _ = ShowWindow(hwnd, SW_SHOW);
                let window = Self {
                    hwnd,
                    stop: Arc::new(AtomicBool::new(false)),
                    animation: None,
                };
                window.fill(color);
                window
            }
        }

        pub(crate) fn hwnd(&self) -> HWND {
            self.hwnd
        }

        fn client(&self) -> RECT {
            let mut r = RECT::default();
            // SAFETY: a plain query on our own window.
            unsafe { GetClientRect(self.hwnd, &mut r).expect("client rect") };
            r
        }

        /// Whether Windows still considers the window visible (a hidden/minimized item delivers no
        /// frames at all), and the part of it that is on screen.
        pub(crate) fn visibility(&self) -> (bool, RECT) {
            // SAFETY: plain queries on our own window.
            unsafe {
                let visible =
                    windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool();
                let mut r = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut r);
                (visible, r)
            }
        }

        /// Puts the probe back on top and foreground. Windows stops composing a window another
        /// window fully covers, and a capture of it then delivers nothing until it is uncovered.
        pub(crate) fn raise(&self) {
            // SAFETY: our own window; both calls are best effort (they may be refused).
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(self.hwnd);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    self.hwnd,
                    Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
        }

        /// Drains this thread's message queue for the probe. The window belongs to the caller, and a
        /// thread that never pumps leaves its window unpainted and, after a while, uncomposed — which
        /// a capture then delivers no frames for.
        pub(crate) fn pump(&self) {
            use windows::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
            };
            let mut message = MSG::default();
            // SAFETY: standard message pump for this thread's own queue.
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }

        /// Fills the whole client area once. While a source is hidden this is one content change
        /// (one delivered frame, which the hidden path does no CPU work for), then silence.
        pub(crate) fn fill(&self, color: u32) {
            let r = self.client();
            // SAFETY: our own window's DC, one GDI brush, released before returning.
            unsafe {
                let dc = GetDC(Some(self.hwnd));
                let brush = CreateSolidBrush(COLORREF(color));
                FillRect(dc, &r, brush);
                let _ = DeleteObject(brush.into());
                ReleaseDC(Some(self.hwnd), dc);
            }
        }

        /// Paints a two-pixel strip of changing width every 8 ms: a window WGC must deliver frames
        /// for, so a source has something to capture and its CPU read-back runs.
        pub(crate) fn animate(&mut self) {
            if self.animation.is_some() {
                return;
            }
            self.stop.store(false, Ordering::Relaxed);
            let (stop, hwnd) = (self.stop.clone(), self.hwnd.0 as usize);
            self.animation = Some(std::thread::spawn(move || {
                let hwnd = HWND(hwnd as *mut core::ffi::c_void);
                let mut i = 0i32;
                while !stop.load(Ordering::Relaxed) {
                    let strip = RECT {
                        left: 0,
                        top: 0,
                        right: 2 + (i % 40),
                        bottom: 2,
                    };
                    // SAFETY: our own window's DC; the brush is released each tick.
                    unsafe {
                        let dc = GetDC(Some(hwnd));
                        let brush = CreateSolidBrush(COLORREF(if i % 2 == 0 {
                            0x00FF_00FF
                        } else {
                            0x0000_FFFF
                        }));
                        FillRect(dc, &strip, brush);
                        let _ = DeleteObject(brush.into());
                        ReleaseDC(Some(hwnd), dc);
                    }
                    i += 1;
                    std::thread::sleep(Duration::from_millis(8));
                }
            }));
        }

        /// Stops painting: from here the window content never changes, so Windows delivers no frame
        /// at all (the case where only the capture thread's idle timer can reach the pool).
        pub(crate) fn settle(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.animation.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for ProbeWindow {
        fn drop(&mut self) {
            self.settle();
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    /// The process's private bytes: the number a memory audit means by "process private bytes"
    /// (committed pages no other process shares). Exact where a working set is not.
    pub(crate) fn private_bytes() -> u64 {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        // SAFETY: the current process handle needs no closing, and `counters` is `size` bytes.
        let ok = unsafe {
            GetProcessMemoryInfo(GetCurrentProcess(), &mut counters as *mut _ as *mut _, size)
                .is_ok()
        };
        if !ok {
            return 0;
        }
        counters.PrivateUsage as u64
    }

    /// A phase length in milliseconds, overridable so a smoke run does not sleep 60 s.
    pub(crate) fn phase_ms(var: &str, default_ms: u64) -> u64 {
        std::env::var(var)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default_ms)
    }

    /// Prints the crate's `log::info!` diagnostics (the `FERROUS_CAPTURE_STATS=1` line) to stdout, so
    /// a hardware measurement can show the counters it is asserting on.
    pub(crate) fn capture_logs() {
        struct Stdout;
        impl log::Log for Stdout {
            fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
                metadata.level() <= log::Level::Info
            }
            fn log(&self, record: &log::Record<'_>) {
                println!("[{}] {}", record.level(), record.args());
            }
            fn flush(&self) {}
        }
        static LOGGER: Stdout = Stdout;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if log::set_logger(&LOGGER).is_ok() {
                log::set_max_level(log::LevelFilter::Info);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// The policy in one place: the edge is exactly [`IDLE_AFTER`], it releases everything but one
    /// picture with exact byte accounting, and the first frame after it reuses that picture (no
    /// allocation, no restart) — the pool only ever hands back cache, never the working set.
    #[test]
    fn an_idle_pool_hands_back_its_spares_and_resumes_on_the_kept_picture() {
        let t0 = Instant::now();
        let mut pool = CpuPool::default();
        // A producing source's steady state: six pictures, tracked back as the engine replaces them.
        for i in 0..6u8 {
            pool.track(&VideoFrame::new(4, 4, vec![i; 64]));
        }
        // ... and the last frame went through `take` just before the source went quiet.
        pool.last_use = Some(t0);
        assert_eq!(pool.retained_pictures(), 6);
        assert_eq!(pool.retained_bytes(), 6 * 64);

        // No edge before the deadline: an active source pays nothing.
        assert_eq!(
            pool.trim_if_idle(t0 + IDLE_AFTER - Duration::from_millis(1)),
            None
        );
        assert_eq!(pool.retained_pictures(), 6);

        // On the edge: five pictures, exact bytes, one kept.
        assert_eq!(pool.trim_if_idle(t0 + IDLE_AFTER), Some((5, 5 * 64)));
        assert_eq!(pool.retained_pictures(), 1, "the working set stays");
        assert_eq!(pool.retained_bytes(), 64);

        // Still idle: nothing left to hand back, and no repeated work or log line.
        assert_eq!(pool.trim_if_idle(t0 + IDLE_AFTER * 2), None);

        // The resume takes the kept (newest) picture and does not allocate. The read-back then
        // overwrites every byte of it (`row * h`), so the previous picture cannot show through.
        let (buf, fresh) = pool.take(64);
        assert!(
            !fresh,
            "the first frame after the trim must not re-allocate"
        );
        assert_eq!(buf, vec![5u8; 64], "the kept picture is the newest one");

        // A picture a consumer still holds is forgotten by the pool, never freed under it.
        let held = Arc::new(vec![3u8; 64]);
        pool.pool.track_buffer(&held);
        assert_eq!(pool.pool.trim(0), (0, 0));
        assert_eq!(held[0], 3, "the consumer's pixels are untouched");
        assert_eq!(pool.retained_pictures(), 0);
    }
}
