//! Knows when another window covers this one completely, such as a full-screen game or a maximised
//! browser on the same monitor.
//!
//! Windows does not tell a program that. OBS keeps drawing its preview there; it is work nobody can
//! see, taken from the game. A few cheap questions four times a second answer it. It only counts
//! when it is certain (the window in use is opaque and larger on every side); in any doubt the
//! preview stays on.
use std::sync::atomic::{AtomicBool, Ordering};

static COVERED: AtomicBool = AtomicBool::new(false);

/// Whether the main window is behind another one, with none of it showing.
pub fn covered() -> bool {
    COVERED.load(Ordering::Relaxed)
}

/// left, top, right, bottom
#[cfg(any(windows, test))]
type Box4 = [i32; 4];

#[cfg(any(windows, test))]
fn hides(front: Box4, ours: Box4) -> bool {
    front[2] > front[0]
        && front[3] > front[1]
        && front[0] <= ours[0]
        && front[1] <= ours[1]
        && front[2] >= ours[2]
        && front[3] >= ours[3]
}

/// Watches `hwnd` from now on and wakes the window whenever the answer changes.
#[cfg(windows)]
pub fn watch(hwnd: windows::Win32::Foundation::HWND, ctx: eframe::egui::Context) {
    let hwnd = hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("ferrous-covered".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let Some(now) = win::covered(windows::Win32::Foundation::HWND(hwnd as *mut _)) else {
                return; // the window is gone
            };
            if COVERED.swap(now, Ordering::Relaxed) != now {
                ctx.request_repaint();
            }
        });
}

#[cfg(windows)]
mod win {
    use super::Box4;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, GWL_EXSTYLE, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    };

    fn bounds(h: HWND) -> Option<Box4> {
        let mut r = RECT::default();
        // SAFETY: the buffer is a RECT of the size given, alive for the call.
        unsafe {
            DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut r).cast(),
                size_of::<RECT>() as u32,
            )
        }
        .ok()?;
        Some([r.left, r.top, r.right, r.bottom])
    }

    fn cloaked(h: HWND) -> bool {
        let mut v = 0u32;
        // SAFETY: as above, with a u32.
        unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut v).cast(), 4) }.is_ok() && v != 0
    }

    /// `None` once `ours` no longer exists.
    pub fn covered(ours: HWND) -> Option<bool> {
        // SAFETY: plain questions about window handles; a stale one is answered with a failure.
        unsafe {
            if !IsWindow(Some(ours)).as_bool() {
                return None;
            }
            if cloaked(ours) {
                return Some(true); // on another virtual desktop
            }
            let front = GetForegroundWindow();
            if front.is_invalid() || front == ours {
                return Some(false);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(front, Some(&mut pid));
            // Windows that may be see-through, and this program's own.
            let clear = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW;
            let clear = (clear | WS_EX_NOREDIRECTIONBITMAP).0 as isize;
            if pid == std::process::id()
                || GetWindowLongPtrW(front, GWL_EXSTYLE) & clear != 0
                || !IsWindowVisible(front).as_bool()
                || IsIconic(front).as_bool()
                || cloaked(front)
            {
                return Some(false);
            }
            Some(
                bounds(front)
                    .zip(bounds(ours))
                    .is_some_and(|(front, ours)| super::hides(front, ours)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::hides;

    #[test]
    fn only_a_window_larger_on_every_side_hides_this_one() {
        let ours = [100, 100, 1500, 900];
        assert!(hides([0, 0, 1920, 1080], ours));
        assert!(hides(ours, ours));
        assert!(!hides([101, 0, 1920, 1080], ours), "a sliver on the left");
        assert!(
            !hides([1920, 0, 3840, 1080], ours),
            "a game on the other monitor"
        );
        assert!(!hides([0, 0, 0, 0], [0, 0, 0, 0]));
    }
}
