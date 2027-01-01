//! The Windows notification-area icon for the classic shell.
//!
//! One icon, one command surface. Every menu entry runs an existing
//! [`ferrous_core::HotkeyAction`] through [`crate::app::FerrousApp::perform`], so the tray can never
//! drift from the buttons, the hotkeys or the remote API.
//!
//! ## Where the Win32 messages go
//!
//! `Shell_NotifyIcon` needs an `HWND` for its callback. The app's main window is created by
//! eframe/winit, whose window procedure does not expose unknown messages to the app, so this module
//! subclasses that `HWND` once (`SetWindowLongPtrW(GWLP_WNDPROC)`) and forwards every message it does
//! not own to the previous procedure. `WM_APP + 1` is the tray callback: the subclass pushes one
//! [`TrayEvent`] and calls `egui::Context::request_repaint`. Nothing else is intercepted (the
//! `TaskbarCreated` message re-adds the icon after Explorer restarts; `WM_SETTINGCHANGE` /
//! `WM_DISPLAYCHANGE` refresh the icon size when the taskbar's DPI changes). There is **no message
//! loop or poll here**: eframe/winit already pumps the thread's Win32 queue.
//!
//! The queue is drained in [`eframe::App::logic`] (via [`ShellApp`]), not `ui`:
//!
//! - `logic` runs before every `ui` pass **and** while the window is hidden, minimized or occluded
//!   (`eframe` calls it through `update_logic_only`), which is exactly when the tray is the only
//!   way to reach the app;
//! - menu actions need `&mut FerrousApp` (`perform`), which only a real eframe hook can supply;
//! - with nothing to do, the cost is one queue drain (an uncontended `Mutex<Vec<_>>`) per non-idle
//!   frame; the subsystem requests no repaint on its own. The only timer is one `logic` pass a
//!   second while the window is **hidden and recording/streaming/replay is running**, so the
//!   tooltip's timecode stays current. Hidden and idle costs nothing.
//!
//! ## Close to tray
//!
//! `eframe` runs `App::logic` in the same pass that carries a close request, and cancels the close
//! when the app answers with [`egui::ViewportCommand::CancelClose`] (see
//! `eframe/src/native/epi_integration.rs`, the `run_logic` close check). With the setting on, the
//! close request is cancelled and the window is hidden with
//! [`egui::ViewportCommand::Visible(false)`](egui::ViewportCommand::Visible) instead. The tray icon
//! restores it with `Visible(true)` + `Focus`, followed by a `SetForegroundWindow` on the next pass
//! (the window must be visible before the OS will raise it). Quit sends `Close` with a flag that
//! bypasses this interception, so eframe still saves settings and exits normally.
//!
//! Outputs are engine threads: recording, streaming and the replay buffer keep running while the
//! window is hidden, and the menu/tooltip keep showing their state. **Global hotkeys are not
//! observed while hidden**: the app drains `crates/.../hotkeys.rs` in `FerrousApp::ui`/`tick`, and
//! eframe does not run `ui` for a hidden/minimized/occluded window (it runs `logic` only). The same
//! is already true of a minimized window; moving that drain into `App::logic` is an app.rs change
//! for its owner, not something this shared-file lane can make. It is called out in
//! `docs/archive/APP-TRAY.md`.
//!
//! ## Setting
//!
//! *Close to tray* is persisted in eframe's own storage (the same file that keeps panel sizes) under
//! [`CLOSE_TO_TRAY_KEY`], default off. It belongs next to the other UI switches in
//! `ferrous_core::settings::UiSettings` (`close_to_tray`, `#[serde(default)]`); `crates/**` is held
//! by other lanes for this task, so the key lives in eframe persistence for now and the doc states
//! the one-line move.
//!
//! ## Not implemented
//!
//! No balloon notifications: the icon's tooltip and the menu already say what is happening, and a
//! notification on close-to-tray would fire every time the user does exactly what they configured.
//! Explorer restart is handled by re-adding the icon; the icon is not animated for recording (a
//! second icon set would need per-DPI artwork and is a visual design decision).

#![cfg(windows)]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, RGBQUAD,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CreateIconIndirect, CreatePopupMenu, DefWindowProcW, DestroyIcon,
    DestroyMenu, FindWindowW, GetCursorPos, IsIconic, LoadIconW, PostMessageW,
    RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TrackPopupMenu,
    GWLP_WNDPROC, HICON, HMENU, ICONINFO, IDI_APPLICATION, MENU_ITEM_FLAGS, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, SM_CXSMICON, SW_RESTORE, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_SETTINGCHANGE, WNDPROC,
};

use crate::app::FerrousApp;
use ferrous_core::HotkeyAction;

/// The tray callback message (`WM_APP + 1`).
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
/// The single icon's id within the main window.
const TRAY_UID: u32 = 1;
/// eframe persistence key for the close-to-tray switch (see the module docs).
const CLOSE_TO_TRAY_KEY: &str = "tray.close_to_tray";
/// The embedded icon is 128x128 RGBA (`brand::window_icon`).
const SOURCE_ICON: u32 = 128;

// ---------------------------------------------------------------- pure state and commands

/// The menu actions, each mapped to the existing command surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayCommand {
    Show,
    Hide,
    ToggleRecording,
    ToggleStreaming,
    ToggleReplay,
    ToggleCloseToTray,
    Quit,
}

impl TrayCommand {
    fn id(self) -> u16 {
        match self {
            Self::Show | Self::Hide => 1,
            Self::ToggleRecording => 2,
            Self::ToggleStreaming => 3,
            Self::ToggleReplay => 4,
            Self::ToggleCloseToTray => 5,
            Self::Quit => 6,
        }
    }

    fn from_id(id: u16) -> Option<Self> {
        Some(match id {
            1 => {
                // Show/Hide share an id: the menu builds one or the other, never both.
                Self::Show
            }
            2 => Self::ToggleRecording,
            3 => Self::ToggleStreaming,
            4 => Self::ToggleReplay,
            5 => Self::ToggleCloseToTray,
            6 => Self::Quit,
            _ => return None,
        })
    }

    /// The existing command this entry runs, if it is one of the output toggles. Show/Hide and the
    /// setting are shell actions, not media commands.
    fn hotkey(self) -> Option<HotkeyAction> {
        match self {
            Self::ToggleRecording => Some(HotkeyAction::ToggleRecording),
            Self::ToggleStreaming => Some(HotkeyAction::ToggleStreaming),
            Self::ToggleReplay => Some(HotkeyAction::ToggleReplayBuffer),
            Self::Show | Self::Hide | Self::ToggleCloseToTray | Self::Quit => None,
        }
    }

    fn is_checked(self, state: &TrayState) -> bool {
        matches!(self, Self::ToggleCloseToTray) && state.close_to_tray
    }

    /// The menu text. Start/Stop and Show/Hide follow the live state; a checked item still shows
    /// the setting it represents.
    fn label(self, state: &TrayState) -> String {
        match self {
            Self::Show if state.hidden => "Show Ferrous Studio".into(),
            Self::Show => "Hide Ferrous Studio".into(),
            Self::Hide => "Hide Ferrous Studio".into(),
            Self::ToggleRecording if state.recording.is_some() => "Stop recording".into(),
            Self::ToggleRecording => "Start recording".into(),
            Self::ToggleStreaming if state.streaming.is_some() => "Stop streaming".into(),
            Self::ToggleStreaming => "Start streaming".into(),
            Self::ToggleReplay if state.replay => "Stop replay buffer".into(),
            Self::ToggleReplay => "Start replay buffer".into(),
            Self::ToggleCloseToTray => "Close to tray".into(),
            Self::Quit => "Quit Ferrous Studio".into(),
        }
    }

    /// Menu IDs and labels for the popup, in display order (with a separator before the setting
    /// and before Quit). Pure so the labels are unit-tested.
    fn menu(state: &TrayState) -> Vec<(TrayCommand, String, bool)> {
        vec![
            (Self::Show, Self::Show.label(state), false),
            (
                Self::ToggleRecording,
                Self::ToggleRecording.label(state),
                false,
            ),
            (
                Self::ToggleStreaming,
                Self::ToggleStreaming.label(state),
                false,
            ),
            (Self::ToggleReplay, Self::ToggleReplay.label(state), false),
            (
                Self::ToggleCloseToTray,
                Self::ToggleCloseToTray.label(state),
                Self::ToggleCloseToTray.is_checked(state),
            ),
            (Self::Quit, Self::Quit.label(state), false),
        ]
    }
}

/// What the icon and menu describe at one instant. Cheap: two booleans and two durations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrayState {
    recording: Option<Duration>,
    streaming: Option<Duration>,
    replay: bool,
    hidden: bool,
    close_to_tray: bool,
}

/// The tooltip: exactly what is happening, no app-name prefix (the notification area already shows
/// the icon next to it). Examples: `Recording 00:03:12`, `Live 00:10:00 · Recording 00:03:12`,
/// `Replay buffer on`, `Idle`.
fn tooltip(state: &TrayState) -> String {
    let mut parts = Vec::new();
    if let Some(elapsed) = state.recording {
        parts.push(format!(
            "Recording {}",
            crate::widgets::fmt_duration(elapsed)
        ));
    }
    if let Some(elapsed) = state.streaming {
        parts.push(format!("Live {}", crate::widgets::fmt_duration(elapsed)));
    }
    if state.replay {
        parts.push("Replay buffer on".to_string());
    }
    if parts.is_empty() {
        "Idle".to_string()
    } else {
        parts.join(" · ")
    }
}

/// The close-button decision. `is_shell` is false for a non-root window (a projector, a future
/// child viewport): those always close, never hide behind the root's icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseAction {
    Close,
    Hide,
}

fn close_action(close_to_tray: bool, is_shell: bool) -> CloseAction {
    if is_shell && close_to_tray {
        CloseAction::Hide
    } else {
        CloseAction::Close
    }
}

/// Read the persisted setting. Absent, empty or anything but an affirmative value means off.
fn parse_close_to_tray(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim),
        Some("true" | "1" | "yes" | "on" | "TRUE" | "True")
    )
}

// ---------------------------------------------------------------- Win32 plumbing

/// One message from the tray subclass. The Win32 pump stays eframe's; this is the queue it fills.
#[derive(Clone, Copy, Debug)]
enum TrayEvent {
    /// `lParam` of the callback: `WM_LBUTTONUP`, `WM_RBUTTONUP`, ...
    Mouse(u32),
    /// The taskbar's DPI may have changed (`WM_SETTINGCHANGE`, `WM_DISPLAYCHANGE`).
    DisplayChanged,
    /// Explorer restarted; the icon must be added again.
    ExplorerRestarted,
}

struct TrayShared {
    events: Mutex<Vec<TrayEvent>>,
    ctx: egui::Context,
    taskbar_created: u32,
}

static SHARED: OnceLock<TrayShared> = OnceLock::new();
static OLD_PROC: OnceLock<WNDPROC> = OnceLock::new();

fn push_event(event: TrayEvent) {
    let Some(shared) = SHARED.get() else { return };
    if let Ok(mut events) = shared.events.lock() {
        events.push(event);
    }
    shared.ctx.request_repaint();
}

/// The main window's procedure, extended for the tray callback and the two broadcast messages that
/// can change the notification area's DPI. Everything else goes to winit's procedure.
unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(shared) = SHARED.get() {
        if msg == WM_TRAY_CALLBACK {
            push_event(TrayEvent::Mouse(lparam.0 as u32));
            return LRESULT(0);
        }
        if msg == WM_SETTINGCHANGE || msg == WM_DISPLAYCHANGE {
            push_event(TrayEvent::DisplayChanged);
            // Forward too: winit needs the setting change for its own DPI/theme state.
        }
        if shared.taskbar_created != 0 && msg == shared.taskbar_created {
            push_event(TrayEvent::ExplorerRestarted);
            return LRESULT(0);
        }
    }
    if let Some(old) = OLD_PROC.get().copied().flatten() {
        // SAFETY: `old` is the procedure returned by SetWindowLongPtrW for this window; the
        // arguments are the ones this procedure received.
        return unsafe { CallWindowProcW(Some(old), hwnd, msg, wparam, lparam) };
    }
    // SAFETY: the standard fallback for a window procedure with no previous one.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn take_events() -> Vec<TrayEvent> {
    let Some(shared) = SHARED.get() else {
        return Vec::new();
    };
    match shared.events.lock() {
        Ok(mut events) => std::mem::take(&mut *events),
        Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
    }
}

/// The DPI of the notification area. The tray lives on the main taskbar, which is not necessarily on
/// the monitor the app window is on, so this asks `Shell_TrayWnd` (falling back to the system DPI)
/// rather than the window's DPI.
fn tray_dpi() -> u32 {
    // SAFETY: plain queries; a missing taskbar falls back to the system DPI.
    unsafe {
        let dpi = match FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null()) {
            Ok(tray) if !tray.is_invalid() => GetDpiForWindow(tray),
            _ => GetDpiForSystem(),
        };
        if dpi == 0 {
            96
        } else {
            dpi
        }
    }
}

/// The taskbar icon size for a DPI (`SM_CXSMICON` is 16 at 100 %, 20 at 125 %, 24 at 150 %, ...).
fn tray_icon_size() -> u32 {
    let dpi = tray_dpi();
    // SAFETY: a plain metric query.
    let metric = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
    if metric > 0 {
        (metric as u32).clamp(16, 64)
    } else {
        // A server session or a shell without a taskbar: the 16 px-at-96-DPI rule.
        icon_size_for_dpi(dpi)
    }
}

/// Fallback size rule when the system metric is unavailable: 16 px at 96 DPI, scaled.
fn icon_size_for_dpi(dpi: u32) -> u32 {
    let dpi = u64::from(dpi.clamp(48, 480));
    (((16 * dpi + 48) / 96).clamp(16, 64)) as u32
}

/// Box-filter the embedded 128x128 RGBA icon to `target` square pixels. Neural filtering is wasted
/// at 16-32 px; averaging keeps the rounded corners and the mark's colour.
fn scale_icon(rgba: &[u8], source: u32, target: u32) -> Vec<u8> {
    if source == 0 || target == 0 || rgba.len() < (source * source * 4) as usize {
        return Vec::new();
    }
    let target = target.min(source);
    let mut out = vec![0u8; (target * target * 4) as usize];
    let step = source as f32 / target as f32;
    for y in 0..target {
        let y0 = (y as f32 * step).floor() as u32;
        let y1 = (((y + 1) as f32 * step).ceil() as u32)
            .min(source)
            .max(y0 + 1);
        for x in 0..target {
            let x0 = (x as f32 * step).floor() as u32;
            let x1 = (((x + 1) as f32 * step).ceil() as u32)
                .min(source)
                .max(x0 + 1);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * source + sx) * 4) as usize;
                    let alpha = u32::from(rgba[i + 3]);
                    for (sum, channel) in acc.iter_mut().take(3).zip(&rgba[i..i + 3]) {
                        *sum += u32::from(*channel) * alpha;
                    }
                    acc[3] += alpha;
                    n += 1;
                }
            }
            let n = n.max(1);
            let d = ((y * target + x) * 4) as usize;
            let alpha = (acc[3] + n / 2) / n;
            out[d + 3] = alpha as u8;
            // Alpha-weighted colour: averaging straight RGBA over transparent pixels would darken
            // the rounded corners. Transparent groups yield 0 (checked division).
            for (slot, sum) in out[d..d + 3].iter_mut().zip(&acc[..3]) {
                let channel = (sum + acc[3] / 2).checked_div(acc[3]).unwrap_or(0);
                *slot = channel as u8;
            }
        }
    }
    out
}

/// A tiny constant buffer for the 32-bpp top-down DIB that holds the icon pixels.
#[repr(C)]
struct IconDibInfo {
    header: BITMAPINFOHEADER,
    colors: [RGBQUAD; 256],
}

/// Create a tray `HICON` from straight-alpha RGBA at `side` pixels. A 1-bpp mask is required by
/// `ICONINFO`; with an alpha channel Windows ignores its contents (all zero = opaque).
fn make_icon(rgba: &[u8], side: u32) -> Option<HICON> {
    let side = side.clamp(16, 64);
    let pixels = scale_icon(rgba, SOURCE_ICON, side);
    if pixels.is_empty() {
        return None;
    }
    // SAFETY: a screen DC is only needed to create the section; the returned handles are checked.
    let dc = unsafe { GetDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let mut info = IconDibInfo {
        header: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side as i32,
            // Negative height: top-down, matching the RGBA rows.
            biHeight: -(side as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        colors: [RGBQUAD::default(); 256],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` describes a valid 32-bpp DIB; the section and its pointer are valid until the
    // bitmap is deleted below.
    let dib = unsafe {
        CreateDIBSection(
            Some(dc),
            std::ptr::from_mut(&mut info).cast::<BITMAPINFO>(),
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
    }
    .ok();
    let Some(dib) = dib else {
        // SAFETY: `dc` was returned by GetDC above.
        unsafe {
            let _ = ReleaseDC(None, dc);
        }
        return None;
    };
    if bits.is_null() {
        // SAFETY: both handles are ours.
        unsafe {
            let _ = DeleteObject(dib.into());
            let _ = ReleaseDC(None, dc);
        }
        return None;
    }
    // Copy RGBA -> BGRA straight-alpha into the DIB.
    // SAFETY: the section holds exactly `side * side * 4` bytes.
    let dst =
        unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), (side * side * 4) as usize) };
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(pixels.as_chunks::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    // SAFETY: an all-zero 1-bpp mask of the same size; CreateIconIndirect copies or uses the
    // bitmaps before they are deleted below.
    let mask = unsafe { CreateBitmap(side as i32, side as i32, 1, 1, None) };
    let icon = if mask.is_invalid() {
        None
    } else {
        let ii = ICONINFO {
            fIcon: TRUE,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: dib,
        };
        // SAFETY: `ii` references the two live bitmaps above; the returned icon is owned here.
        unsafe { CreateIconIndirect(&ii).ok() }
    };
    // SAFETY: the icon owns whatever it needs; the source bitmaps and DC are done with.
    unsafe {
        if !mask.is_invalid() {
            let _ = DeleteObject(mask.into());
        }
        let _ = DeleteObject(dib.into());
        let _ = ReleaseDC(None, dc);
    }
    icon
}

fn tip_field(text: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    for (slot, unit) in out.iter_mut().take(127).zip(text.encode_utf16()) {
        *slot = unit;
    }
    out
}

/// The live icon. Owns its `HICON` unless it fell back to the shared `IDI_APPLICATION`.
struct Tray {
    hwnd: HWND,
    icon: HICON,
    owns_icon: bool,
    icon_size: u32,
    tip: String,
    added: bool,
    installed: bool,
    rgba: Vec<u8>,
}

impl Tray {
    fn new(hwnd: HWND, ctx: egui::Context, rgba: Vec<u8>, tip: String) -> Result<Self, String> {
        if SHARED.get().is_some() {
            return Err("a tray icon is already installed".into());
        }
        // SAFETY: a registered message name; the returned id is process-wide.
        let taskbar_created =
            unsafe { RegisterWindowMessageW(windows::core::w!("TaskbarCreated")) };
        if SHARED
            .set(TrayShared {
                events: Mutex::new(Vec::new()),
                ctx,
                taskbar_created,
            })
            .is_err()
        {
            return Err("a tray icon is already installed".into());
        }
        // SAFETY: subclassing the main window once. The previous procedure is kept and called for
        // every message this procedure does not own.
        let old = unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, tray_window_proc as *const () as isize)
        };
        if old == 0 {
            return Err("SetWindowLongPtrW(GWLP_WNDPROC) failed".into());
        }
        // SAFETY: `old` is the WNDPROC just replaced, and it stays valid for the window's life.
        unsafe {
            let previous: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
                std::mem::transmute(old);
            let _ = OLD_PROC.set(Some(previous));
        }

        let icon_size = tray_icon_size();
        let (icon, owns_icon) = match make_icon(&rgba, icon_size) {
            Some(icon) => (icon, true),
            None => {
                // SAFETY: a shared system icon; it must not be destroyed.
                match unsafe { LoadIconW(None, IDI_APPLICATION) } {
                    Ok(icon) => (icon, false),
                    Err(_) => {
                        restore_proc(hwnd);
                        return Err("could not create a tray icon".into());
                    }
                }
            }
        };
        let mut tray = Self {
            hwnd,
            icon,
            owns_icon,
            icon_size,
            tip,
            added: false,
            installed: true,
            rgba,
        };
        if !tray.add() {
            tray.shutdown();
            return Err("Shell_NotifyIconW(NIM_ADD) failed".into());
        }
        tray.added = true;
        Ok(tray)
    }

    fn data(&self, flags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: flags,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: self.icon,
            szTip: tip_field(&self.tip),
            ..Default::default()
        }
    }

    fn add(&mut self) -> bool {
        let data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP);
        // SAFETY: a correctly sized NOTIFYICONDATAW owned by this call.
        unsafe { Shell_NotifyIconW(NIM_ADD, &data).as_bool() }
    }

    fn re_add(&mut self) {
        if self.add() {
            self.added = true;
        }
    }

    fn set_tip(&mut self, tip: &str) {
        if self.tip == tip {
            return;
        }
        self.tip.clear();
        self.tip.push_str(tip);
        let data = self.data(NIF_TIP);
        // SAFETY: a correctly sized NOTIFYICONDATAW owned by this call.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    /// Re-render the icon when the notification area's DPI changed. Only a real size change does
    /// any work.
    fn refresh_icon(&mut self) {
        let size = tray_icon_size();
        if size == self.icon_size {
            return;
        }
        let Some(icon) = make_icon(&self.rgba, size) else {
            return;
        };
        let mut data = self.data(NIF_ICON);
        data.hIcon = icon;
        // SAFETY: the new icon is live for the call; it is kept on success.
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() };
        if ok {
            if self.owns_icon && !self.icon.is_invalid() {
                // SAFETY: this icon was created by us and is no longer used.
                unsafe {
                    let _ = DestroyIcon(self.icon);
                }
            }
            self.icon = icon;
            self.owns_icon = true;
            self.icon_size = size;
        } else {
            // SAFETY: the icon never reached the shell.
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
    }

    /// Show the context menu at the cursor. `TrackPopupMenu` runs its own modal message loop, so
    /// this blocks the UI thread until the menu closes, exactly like a native app's tray menu. The
    /// `SetForegroundWindow` + `PostMessage(WM_NULL)` pair is the documented workaround that makes a
    /// tray popup dismiss when the user clicks elsewhere.
    fn open_menu(&self, state: &TrayState) -> Option<TrayCommand> {
        // SAFETY: menu handles are checked before use and destroyed below.
        let menu: HMENU = unsafe { CreatePopupMenu() }.ok()?;
        let items = TrayCommand::menu(state);
        for (i, (command, label, checked)) in items.iter().enumerate() {
            if matches!(i, 1 | 4 | 5) {
                // SAFETY: a separator has no text or id.
                unsafe {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
            let flags: MENU_ITEM_FLAGS = if *checked {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let text: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `text` is NUL-terminated and outlives the call.
            unsafe {
                let _ = AppendMenuW(menu, flags, command.id() as usize, PCWSTR(text.as_ptr()));
            }
        }
        let mut point = POINT::default();
        // SAFETY: a plain query into a correctly sized POINT.
        let have_point = unsafe { GetCursorPos(&mut point) }.is_ok();
        if !have_point {
            // SAFETY: the menu was created above and has not been shown.
            unsafe {
                let _ = DestroyMenu(menu);
            }
            return None;
        }
        // SAFETY: the window is ours; foreground is the documented tray-menu requirement.
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        // SAFETY: the menu and owner window are live for the call. TPM_RETURNCMD makes the return
        // value the chosen item's id (0 when dismissed).
        let chosen = unsafe {
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                point.x,
                point.y,
                Some(0),
                self.hwnd,
                None,
            )
        };
        // SAFETY: the documented dismissal workaround and cleanup of our own menu handle.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
        let id = chosen.0 as u16;
        if id == 0 {
            None
        } else if id == TrayCommand::Show.id() {
            // Show/Hide share id 1; the popup built exactly one of them from the state.
            Some(if state.hidden {
                TrayCommand::Show
            } else {
                TrayCommand::Hide
            })
        } else {
            TrayCommand::from_id(id)
        }
    }

    fn shutdown(&mut self) {
        if self.added {
            let data = self.data(windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS(0));
            // SAFETY: a correctly sized NOTIFYICONDATAW for the icon this process added.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            self.added = false;
        }
        if self.owns_icon && !self.icon.is_invalid() {
            // SAFETY: this icon was created by make_icon and is no longer used.
            unsafe {
                let _ = DestroyIcon(self.icon);
            }
            self.owns_icon = false;
        }
        if self.installed {
            restore_proc(self.hwnd);
            self.installed = false;
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn restore_proc(hwnd: HWND) {
    if let Some(old) = OLD_PROC.get().copied().flatten() {
        // SAFETY: `old` is the procedure this module replaced on `hwnd`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, old as usize as isize);
        }
    }
}

// ---------------------------------------------------------------- the eframe wrapper

/// Wraps [`FerrousApp`] to own the tray and run its pump in `App::logic` (which eframe also runs
/// while the window is hidden). `main.rs` builds this instead of the bare app.
pub struct ShellApp {
    inner: FerrousApp,
    tray: Option<Tray>,
    close_to_tray: bool,
    hidden: bool,
    /// Quit was chosen: the next close request must not be turned into a hide.
    quitting: bool,
    /// Set when the window was just made visible; the next pass raises it.
    focus_next: bool,
}

impl ShellApp {
    /// Wraps `FerrousApp` with tray and window handling.
    pub fn new(cc: &eframe::CreationContext<'_>, inner: FerrousApp) -> Self {
        let close_to_tray = cc
            .storage
            .as_ref()
            .and_then(|storage| storage.get_string(CLOSE_TO_TRAY_KEY))
            .is_some_and(|raw| parse_close_to_tray(Some(&raw)));
        let tray = match hwnd_of(cc) {
            Some(hwnd) => {
                crate::covered::watch(hwnd, cc.egui_ctx.clone());
                let icon = crate::brand::window_icon();
                match Tray::new(
                    hwnd,
                    cc.egui_ctx.clone(),
                    icon.rgba,
                    "Ferrous Studio".to_string(),
                ) {
                    Ok(tray) => Some(tray),
                    Err(error) => {
                        log::warn!("tray icon unavailable: {error}");
                        None
                    }
                }
            }
            None => {
                log::warn!("tray icon unavailable: the window has no Win32 handle");
                None
            }
        };
        Self {
            inner,
            tray,
            close_to_tray,
            hidden: false,
            quitting: false,
            focus_next: false,
        }
    }

    fn state(&self) -> TrayState {
        let status = self.inner.engine.status();
        TrayState {
            recording: status.recording.active.then_some(status.recording.elapsed),
            streaming: status.streaming.active.then_some(status.streaming.elapsed),
            replay: self.inner.engine.is_replay_active(),
            hidden: self.hidden,
            close_to_tray: self.close_to_tray,
        }
    }

    fn apply(&mut self, command: TrayCommand, ctx: &egui::Context) {
        match command {
            TrayCommand::Show => self.restore(ctx),
            TrayCommand::Hide => self.hide(ctx),
            TrayCommand::ToggleCloseToTray => {
                self.close_to_tray = !self.close_to_tray;
            }
            TrayCommand::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            other => {
                if let Some(action) = other.hotkey() {
                    self.inner.perform(action);
                }
            }
        }
    }

    fn restore(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.hidden = false;
        self.focus_next = true;
        if let Some(tray) = self.tray.as_mut() {
            // A left click must also bring back a window the user minimized (eframe's `Visible`
            // command does not un-minimize).
            // SAFETY: plain queries/commands for our own window.
            unsafe {
                if IsIconic(tray.hwnd).as_bool() {
                    let _ = ShowWindow(tray.hwnd, SW_RESTORE);
                }
            }
            tray.refresh_icon();
        }
        // Guarantee the pass that raises the window also runs the follow-up focus pass.
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.hidden = true;
    }

    /// The close button: hide when the setting is on and the icon exists, otherwise let eframe close.
    /// Runs in `logic`, whose `CancelClose` eframe checks in the same pass (visible or hidden).
    fn handle_close(&mut self, ctx: &egui::Context) {
        if self.quitting
            || self.inner.closing_for_update
            || !ctx.input(|i| i.viewport().close_requested())
        {
            return;
        }
        let armed = self.close_to_tray && self.tray.is_some();
        if close_action(armed, true) == CloseAction::Hide {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
        }
    }

    fn pump_tray(&mut self, ctx: &egui::Context) {
        let events = take_events();
        if events.is_empty() && self.tray.is_none() {
            return;
        }
        let state = self.state();
        let mut commands = Vec::new();
        if let Some(tray) = self.tray.as_mut() {
            for event in events {
                match event {
                    TrayEvent::Mouse(message) => match message {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => commands.push(TrayCommand::Show),
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            if let Some(command) = tray.open_menu(&state) {
                                commands.push(command);
                            }
                        }
                        _ => {}
                    },
                    TrayEvent::DisplayChanged => tray.refresh_icon(),
                    TrayEvent::ExplorerRestarted => tray.re_add(),
                }
            }
        }
        for command in commands {
            self.apply(command, ctx);
        }
        let state = self.state();
        if let Some(tray) = self.tray.as_mut() {
            tray.set_tip(&tooltip(&state));
        }
        // While hidden, only the tooltip's timecode needs a clock: one logic pass a second, no UI
        // pass and no paint. Idle-hidden requests nothing.
        if self.hidden && (state.recording.is_some() || state.streaming.is_some() || state.replay) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

impl eframe::App for ShellApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inner.logic(ctx, frame);
        // eframe does not run `ui` for a hidden window, so the hotkey queue is drained here too:
        // a chord registered with Windows must still perform its action from the tray.
        self.inner.poll_hotkeys(ctx);
        // So is the TikTok chat: its gifts are counted from these events, and the queue has an end.
        self.inner.poll_tiktok_chat();
        // A restore in the previous pass asked for the window to be raised; `Visible(true)` is
        // applied at the end of that pass, so the OS can only raise it now.
        if self.focus_next {
            self.focus_next = false;
            if let Some(tray) = &self.tray {
                // SAFETY: a plain foreground request for our own window now that it is visible.
                unsafe {
                    let _ = SetForegroundWindow(tray.hwnd);
                }
            }
        }
        self.handle_close(ctx);
        self.pump_tray(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.inner.ui(ui, frame);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.inner.save(storage);
        storage.set_string(
            CLOSE_TO_TRAY_KEY,
            if self.close_to_tray { "true" } else { "false" }.to_string(),
        );
    }

    fn auto_save_interval(&self) -> Duration {
        self.inner.auto_save_interval()
    }

    fn on_exit(&mut self) {
        if let Some(tray) = self.tray.as_mut() {
            tray.shutdown();
        }
        self.inner.on_exit();
    }
}

fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<HWND> {
    let handle = cc.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(HWND(win32.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> TrayState {
        TrayState {
            recording: None,
            streaming: None,
            replay: false,
            hidden: false,
            close_to_tray: false,
        }
    }

    #[test]
    fn menu_actions_use_the_existing_hotkey_command_surface() {
        assert_eq!(
            TrayCommand::ToggleRecording.hotkey(),
            Some(HotkeyAction::ToggleRecording)
        );
        assert_eq!(
            TrayCommand::ToggleStreaming.hotkey(),
            Some(HotkeyAction::ToggleStreaming)
        );
        assert_eq!(
            TrayCommand::ToggleReplay.hotkey(),
            Some(HotkeyAction::ToggleReplayBuffer)
        );
        // Shell-only entries must not invent a media command.
        assert_eq!(TrayCommand::Show.hotkey(), None);
        assert_eq!(TrayCommand::Hide.hotkey(), None);
        assert_eq!(TrayCommand::ToggleCloseToTray.hotkey(), None);
        assert_eq!(TrayCommand::Quit.hotkey(), None);
    }

    #[test]
    fn menu_labels_follow_the_live_state() {
        let mut s = state();
        assert_eq!(TrayCommand::Show.label(&s), "Hide Ferrous Studio");
        assert_eq!(TrayCommand::ToggleRecording.label(&s), "Start recording");
        assert_eq!(TrayCommand::ToggleStreaming.label(&s), "Start streaming");
        assert_eq!(TrayCommand::ToggleReplay.label(&s), "Start replay buffer");

        s.hidden = true;
        s.recording = Some(Duration::from_secs(192));
        s.streaming = Some(Duration::from_secs(600));
        s.replay = true;
        assert_eq!(TrayCommand::Show.label(&s), "Show Ferrous Studio");
        assert_eq!(TrayCommand::ToggleRecording.label(&s), "Stop recording");
        assert_eq!(TrayCommand::ToggleStreaming.label(&s), "Stop streaming");
        assert_eq!(TrayCommand::ToggleReplay.label(&s), "Stop replay buffer");
    }

    #[test]
    fn close_to_tray_is_checkable_and_round_trips() {
        let mut s = state();
        assert!(!TrayCommand::ToggleCloseToTray.is_checked(&s));
        s.close_to_tray = true;
        assert!(TrayCommand::ToggleCloseToTray.is_checked(&s));
        // Nothing else is ever checked.
        assert!(!TrayCommand::ToggleRecording.is_checked(&s));
        let items = TrayCommand::menu(&s);
        let (_, label, checked) = items
            .iter()
            .find(|(command, ..)| *command == TrayCommand::ToggleCloseToTray)
            .expect("the setting is in the menu");
        assert!(label.contains("Close to tray"));
        assert!(*checked);
    }

    #[test]
    fn close_action_is_a_pure_function_of_the_setting_and_the_window_kind() {
        assert_eq!(close_action(true, true), CloseAction::Hide);
        assert_eq!(close_action(false, true), CloseAction::Close);
        // A child viewport's close never hides behind the root's icon.
        assert_eq!(close_action(true, false), CloseAction::Close);
        assert_eq!(close_action(false, false), CloseAction::Close);
    }

    #[test]
    fn the_persisted_key_is_off_by_default_and_only_affirmative_values_turn_it_on() {
        assert_eq!(CLOSE_TO_TRAY_KEY, "tray.close_to_tray");
        assert!(!parse_close_to_tray(None));
        assert!(!parse_close_to_tray(Some("")));
        assert!(!parse_close_to_tray(Some("false")));
        assert!(!parse_close_to_tray(Some("0")));
        assert!(!parse_close_to_tray(Some("no")));
        assert!(parse_close_to_tray(Some("true")));
        assert!(parse_close_to_tray(Some("1")));
        assert!(parse_close_to_tray(Some(" True ")));
    }

    #[test]
    fn menu_ids_round_trip_and_show_hide_share_one_id() {
        for command in [
            TrayCommand::ToggleRecording,
            TrayCommand::ToggleStreaming,
            TrayCommand::ToggleReplay,
            TrayCommand::ToggleCloseToTray,
            TrayCommand::Quit,
        ] {
            assert_eq!(TrayCommand::from_id(command.id()), Some(command));
        }
        // Id 1 is resolved against the state when the menu closes.
        assert_eq!(TrayCommand::from_id(1), Some(TrayCommand::Show));
        assert_eq!(TrayCommand::from_id(99), None);
    }

    #[test]
    fn the_tooltip_names_what_is_happening() {
        let mut s = state();
        assert_eq!(tooltip(&s), "Idle");
        s.recording = Some(Duration::from_secs(192));
        assert_eq!(tooltip(&s), "Recording 00:03:12");
        s.streaming = Some(Duration::from_secs(600));
        assert_eq!(tooltip(&s), "Recording 00:03:12 · Live 00:10:00");
        s.recording = None;
        s.replay = true;
        assert_eq!(tooltip(&s), "Live 00:10:00 · Replay buffer on");
    }

    #[test]
    fn the_icon_downscale_averages_source_pixels() {
        // 4x4: left half red, right half blue, opaque. 2x2 must be the two half averages.
        let mut source = vec![0u8; 4 * 4 * 4];
        for (i, px) in source.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i % 4;
            px.copy_from_slice(if x < 2 {
                &[255, 0, 0, 255]
            } else {
                &[0, 0, 255, 255]
            });
        }
        let scaled = scale_icon(&source, 4, 2);
        assert_eq!(scaled.len(), 2 * 2 * 4);
        assert_eq!(&scaled[0..4], &[255, 0, 0, 255]);
        assert_eq!(&scaled[4..8], &[0, 0, 255, 255]);
        // Averaging is alpha-weighted: half a row opaque, half transparent stays red at alpha 128,
        // not dark red (averaging straight RGB over transparent black would darken it).
        let mut edge = vec![0u8; 2 * 2 * 4];
        for px in edge.as_chunks_mut::<4>().0.iter_mut().take(2) {
            px.copy_from_slice(&[255, 0, 0, 255]);
        }
        let one = scale_icon(&edge, 2, 1);
        assert_eq!(&one[0..4], &[255, 0, 0, 128]);
        // A degenerate target is rejected rather than reading past the buffer.
        assert!(scale_icon(&source, 4, 0).is_empty());
        assert!(scale_icon(&source[..8], 4, 2).is_empty());
    }

    #[test]
    fn the_icon_size_fallback_follows_the_dpi() {
        assert_eq!(icon_size_for_dpi(96), 16);
        assert_eq!(icon_size_for_dpi(120), 20);
        assert_eq!(icon_size_for_dpi(144), 24);
        assert_eq!(icon_size_for_dpi(192), 32);
    }
}
