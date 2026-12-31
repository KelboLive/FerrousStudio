//! The one top bar: the app's own row stands in for the title bar Windows would draw.
//!
//! winit keeps the real window styles on a window without its bar, so Windows still snaps,
//! animates and shades it. What is lost is knowing which part of the window is which: every pixel
//! counts as content. Here the row says where its parts are ([`Zones`], in window pixels) and
//! `WM_NCHITTEST` answers from that. Dragging, double-click to maximize, the right-click window
//! menu, resizing at the edges and the Windows 11 snap layouts over the maximize button are then
//! done by Windows itself, not imitated.

use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

use crate::theme;

/// The three window buttons, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Minimize,
    Maximize,
    Close,
}

const BUTTONS: [Button; 3] = [Button::Minimize, Button::Maximize, Button::Close];
const BUTTON: f32 = 32.0;
const BUTTON_GAP: f32 = 6.0;

/// How wide the three buttons are together.
pub const BUTTONS_W: f32 = BUTTON * 3.0 + BUTTON_GAP * 2.0;

/// Where the row's parts are, in physical pixels of the window's content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Zones {
    /// The whole row.
    pub bar: Option<Rect>,
    /// Parts of the row that take clicks themselves: the menus, the search, the live capsule.
    pub taken: Vec<Rect>,
    pub buttons: Option<[Rect; 3]>,
    /// A menu is open: a click on the row must reach the app, which closes it.
    pub menu_open: bool,
}

/// What a point of the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Content,
    /// Drags the window.
    Caption,
    Button(Button),
    /// A border: -1, 0 or 1 for left/right and for top/bottom.
    Edge(i8, i8),
}

/// What `p` is, in a window of `size` whose borders are `edge` thick (0 while maximized).
pub fn part(z: &Zones, p: Pos2, size: Vec2, edge: f32) -> Part {
    if z.bar.is_none() {
        return Part::Content;
    }
    if edge > 0.0 {
        let side = |v: f32, len: f32, e: f32| {
            if v < e {
                -1
            } else if v >= len - e {
                1
            } else {
                0
            }
        };
        let (x, y) = (side(p.x, size.x, edge), side(p.y, size.y, edge));
        if x != 0 || y != 0 {
            // A corner is easier to catch than the border is thick.
            let far = edge * 3.0;
            let x = if x == 0 { side(p.x, size.x, far) } else { x };
            let y = if y == 0 { side(p.y, size.y, far) } else { y };
            return Part::Edge(x, y);
        }
    }
    if let Some(all) = &z.buttons {
        // The gaps and the strip over and under the buttons belong to them, so throwing the
        // pointer into the corner of a maximized window still closes it.
        let row = z.bar.unwrap_or(Rect::NOTHING);
        let gap = (all[1].left() - all[0].right()) / 2.0;
        for (b, r) in BUTTONS.iter().zip(all) {
            let right = if *b == Button::Close {
                size.x
            } else {
                r.right() + gap
            };
            let whole =
                Rect::from_min_max(pos2(r.left() - gap, row.top()), pos2(right, row.bottom()));
            if p.x >= whole.left() && p.x < whole.right() && p.y < whole.bottom() {
                return Part::Button(*b);
            }
        }
    }
    let on_row = z.bar.is_some_and(|b| p.y < b.bottom());
    if on_row && !z.menu_open && !z.taken.iter().any(|r| r.contains(p)) {
        Part::Caption
    } else {
        Part::Content
    }
}

/// Whether the active profile wants the one bar. Read before the window exists, straight from the
/// file, so the window never shows with the wrong one.
pub fn wanted() -> bool {
    let library = ferrous_core::library::Library::default_root();
    let path = library.profile_path(&library.active().profile);
    let json: Option<serde_json::Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    json.and_then(|v| v["ui"]["one_bar"].as_bool())
        .unwrap_or(true)
}

/// Draws the three buttons, right-aligned in `row`, and carries out a click. Returns where they are.
pub fn buttons(ui: &mut Ui, row: Rect) -> [Rect; 3] {
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let left = row.right() - BUTTONS_W;
    let at = |i: usize| {
        Rect::from_min_size(
            pos2(
                left + i as f32 * (BUTTON + BUTTON_GAP),
                row.center().y - BUTTON / 2.0,
            ),
            Vec2::splat(BUTTON),
        )
    };
    let rects = [at(0), at(1), at(2)];
    #[cfg(windows)]
    let (native_hover, native_down) = win::pointer();
    #[cfg(not(windows))]
    let (native_hover, native_down) = (None, None);
    for (b, r) in BUTTONS.into_iter().zip(rects) {
        let name = match b {
            Button::Minimize => "Minimize",
            Button::Maximize if maximized => "Restore",
            Button::Maximize => "Maximize",
            Button::Close => "Close",
        };
        // On Windows the mouse never gets here (it is over a Windows button as far as the system
        // knows); the keyboard and screen readers do.
        let resp = ui.interact(r, ui.id().with(("window", name)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let hover = resp.hovered() || native_hover == Some(b);
        let down = resp.is_pointer_button_down_on() || native_down == Some(b);
        let id = resp.id.with("lit");
        let lit = ui
            .ctx()
            .animate_bool_with_time(id, hover || down, theme::fade_time());
        paint(ui.painter(), r, b, maximized, lit, down);
        if resp.has_focus() {
            ui.painter().rect_stroke(
                r,
                theme::radius_control(),
                theme::focus_ring(),
                StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            ui.ctx().send_viewport_cmd(match b {
                Button::Minimize => egui::ViewportCommand::Minimized(true),
                Button::Maximize => egui::ViewportCommand::Maximized(!maximized),
                Button::Close => egui::ViewportCommand::Close,
            });
        }
    }
    rects
}

fn paint(p: &egui::Painter, r: Rect, b: Button, maximized: bool, lit: f32, down: bool) {
    let (over, ink) = if b == Button::Close {
        (
            theme::live(),
            theme::text().lerp_to_gamma(Color32::WHITE, lit),
        )
    } else {
        (theme::hover_fill(), theme::text())
    };
    let fill = theme::control_fill().lerp_to_gamma(over, lit);
    let fill = if down { fill.gamma_multiply(0.8) } else { fill };
    p.rect_filled(r, theme::radius_control(), fill);
    let (c, line, s) = (r.center(), Stroke::new(1.5, ink), 4.5);
    match b {
        Button::Minimize => {
            p.line_segment([c - vec2(s, 0.0), c + vec2(s, 0.0)], line);
        }
        Button::Maximize if maximized => {
            let front = Rect::from_center_size(c + vec2(-1.5, 1.5), Vec2::splat(8.0));
            p.rect_stroke(front, 2.0, line, StrokeKind::Middle);
            let (l, t, rr) = (front.left() + 3.0, front.top() - 3.0, front.right() + 3.0);
            p.line(
                vec![
                    pos2(l, t),
                    pos2(rr - 1.5, t),
                    pos2(rr, t + 1.5),
                    pos2(rr, front.bottom() - 3.0),
                ],
                line,
            );
        }
        Button::Maximize => {
            let square = Rect::from_center_size(c, Vec2::splat(s * 2.0));
            p.rect_stroke(square, 1.5, line, StrokeKind::Middle);
        }
        Button::Close => {
            p.line_segment([c - Vec2::splat(s), c + Vec2::splat(s)], line);
            p.line_segment([c + vec2(-s, s), c + vec2(s, -s)], line);
        }
    }
}

/// Tells the window where the row's parts are now. Rects in points.
pub fn publish(ui: &Ui, bar: Rect, taken: &[Rect], buttons: [Rect; 3]) {
    #[cfg(windows)]
    {
        let k = ui.ctx().pixels_per_point();
        win::set_zones(Zones {
            bar: Some(bar * k),
            taken: taken.iter().map(|r| *r * k).collect(),
            buttons: Some(buttons.map(|r| r * k)),
            menu_open: egui::Popup::is_any_open(ui.ctx()),
        });
    }
    // Elsewhere the window manager is asked to do the dragging.
    #[cfg(not(windows))]
    {
        let zones = Zones {
            bar: Some(bar),
            taken: taken.to_vec(),
            buttons: Some(buttons),
            menu_open: egui::Popup::is_any_open(ui.ctx()),
        };
        let size = ui.ctx().content_rect().size();
        let (press, twice, at) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary),
                i.pointer.interact_pos(),
            )
        });
        if at.is_some_and(|p| part(&zones, p, size, 0.0) == Part::Caption) {
            if twice {
                let now = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!now));
            } else if press {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        }
    }
}

/// The Windows bar is back: nothing in the window is a border or a caption any more.
pub fn clear() {
    #[cfg(windows)]
    win::set_zones(Zones::default());
}

#[cfg(windows)]
pub mod win {
    //! The message side. A subclass of its own, so it works whether or not the tray icon does.

    use std::sync::{Mutex, MutexGuard, OnceLock};

    use eframe::egui::{self, pos2, vec2};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, IsZoomed, PostMessageW, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION,
        HTCLOSE, HTLEFT, HTMAXBUTTON, HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SC_CLOSE,
        SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
        WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_SYSCOMMAND,
    };

    use super::{part, Button, Part, Zones};

    const WM_NCMOUSELEAVE: u32 = 0x02A2;
    const WM_MOUSEMOVE: u32 = 0x0200;
    /// Any number that is ours alone for this procedure.
    const SUBCLASS: usize = 0xFE01;

    #[derive(Default)]
    struct State {
        zones: Zones,
        hover: Option<Button>,
        down: Option<Button>,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);
    static CTX: OnceLock<egui::Context> = OnceLock::new();

    fn state() -> MutexGuard<'static, Option<State>> {
        STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records the caption-button zones for this frame.
    pub fn set_zones(zones: Zones) {
        state().get_or_insert_default().zones = zones;
    }

    /// Which button the pointer is over, and which is held down.
    pub fn pointer() -> (Option<Button>, Option<Button>) {
        state().as_ref().map_or((None, None), |s| (s.hover, s.down))
    }

    /// Changes what the buttons show, and has them redrawn when that is something new.
    fn point_at(hover: Option<Button>, down: Option<Button>) {
        let changed = {
            let mut s = state();
            let s = s.get_or_insert_default();
            let new = (hover, down);
            let changed = (s.hover, s.down) != new;
            (s.hover, s.down) = new;
            changed
        };
        if changed {
            if let Some(ctx) = CTX.get() {
                ctx.request_repaint();
            }
        }
    }

    /// Starts answering for the main window.
    pub fn install(cc: &eframe::CreationContext<'_>) {
        let Ok(handle) = cc.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let _ = CTX.set(cc.egui_ctx.clone());
        let hwnd = HWND(h.hwnd.get() as *mut _);
        // SAFETY: our own window, on the thread that made it; the procedure is a plain function
        // that lives as long as the program.
        if !unsafe { SetWindowSubclass(hwnd, Some(proc), SUBCLASS, 0) }.as_bool() {
            log::warn!("the top bar could not take over the window's title bar");
        }
    }

    fn part_at(hwnd: HWND, lparam: LPARAM) -> Part {
        // Screen coordinates, signed: a monitor left of the main one is negative.
        let mut p = POINT {
            x: i32::from(lparam.0 as u16 as i16),
            y: i32::from((lparam.0 >> 16) as u16 as i16),
        };
        let mut r = RECT::default();
        // SAFETY: plain queries about our own window.
        let (zoomed, dpi) = unsafe {
            let _ = ScreenToClient(hwnd, &mut p);
            let _ = GetClientRect(hwnd, &mut r);
            (IsZoomed(hwnd).as_bool(), GetDpiForWindow(hwnd))
        };
        let edge = if zoomed {
            0.0
        } else {
            (5.0 * dpi.max(96) as f32 / 96.0).round()
        };
        let s = state();
        s.as_ref().map_or(Part::Content, |s| {
            part(
                &s.zones,
                pos2(p.x as f32, p.y as f32),
                vec2(r.right as f32, r.bottom as f32),
                edge,
            )
        })
    }

    fn code(p: Part) -> Option<u32> {
        Some(match p {
            Part::Content => return None,
            Part::Caption => HTCAPTION,
            Part::Button(Button::Minimize) => HTMINBUTTON,
            Part::Button(Button::Maximize) => HTMAXBUTTON,
            Part::Button(Button::Close) => HTCLOSE,
            Part::Edge(-1, -1) => HTTOPLEFT,
            Part::Edge(1, -1) => HTTOPRIGHT,
            Part::Edge(-1, 1) => HTBOTTOMLEFT,
            Part::Edge(1, 1) => HTBOTTOMRIGHT,
            Part::Edge(-1, _) => HTLEFT,
            Part::Edge(1, _) => HTRIGHT,
            Part::Edge(_, -1) => HTTOP,
            Part::Edge(..) => HTBOTTOM,
        })
    }

    fn button(hit: WPARAM) -> Option<Button> {
        match hit.0 as u32 {
            HTMINBUTTON => Some(Button::Minimize),
            HTMAXBUTTON => Some(Button::Maximize),
            HTCLOSE => Some(Button::Close),
            _ => None,
        }
    }

    unsafe extern "system" fn proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        let ours = state().as_ref().is_some_and(|s| s.zones.bar.is_some());
        if ours {
            match msg {
                WM_NCHITTEST => {
                    if let Some(code) = code(part_at(hwnd, lparam)) {
                        return LRESULT(code as isize);
                    }
                }
                WM_NCMOUSEMOVE => {
                    let over = button(wparam);
                    let (_, down) = pointer();
                    point_at(over, down.filter(|d| over == Some(*d)));
                    if over.is_some() {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE | TME_NONCLIENT,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        // SAFETY: a filled-in struct for our own window.
                        let _ = unsafe { TrackMouseEvent(&mut t) };
                    }
                }
                // Back over the content, or out of the window.
                WM_NCMOUSELEAVE | WM_MOUSEMOVE => point_at(None, None),
                // The buttons are drawn here, so Windows must not draw or press its own.
                WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if button(wparam).is_some() => {
                    let b = button(wparam);
                    point_at(b, b);
                    return LRESULT(0);
                }
                WM_NCLBUTTONUP if button(wparam).is_some() => {
                    let b = button(wparam);
                    let (_, down) = pointer();
                    point_at(None, None);
                    if let Some(b) = b.filter(|b| down == Some(*b)) {
                        // SAFETY: a query about our own window.
                        let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
                        let what = match b {
                            Button::Minimize => SC_MINIMIZE,
                            Button::Maximize if zoomed => SC_RESTORE,
                            Button::Maximize => SC_MAXIMIZE,
                            Button::Close => SC_CLOSE,
                        };
                        // SAFETY: posted to our own window, as its system menu would.
                        let _ = unsafe {
                            PostMessageW(
                                Some(hwnd),
                                WM_SYSCOMMAND,
                                WPARAM(what as usize),
                                LPARAM(0),
                            )
                        };
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        // SAFETY: the arguments this procedure was given.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = vec2(1000.0, 600.0);

    fn zones() -> Zones {
        let b = |x: f32| Rect::from_min_size(pos2(x, 7.0), Vec2::splat(32.0));
        Zones {
            bar: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 46.0))),
            taken: vec![Rect::from_min_size(Pos2::ZERO, vec2(400.0, 46.0))],
            buttons: Some([b(880.0), b(918.0), b(956.0)]),
            menu_open: false,
        }
    }

    fn at(x: f32, y: f32) -> Part {
        part(&zones(), pos2(x, y), SIZE, 5.0)
    }

    #[test]
    fn the_free_part_of_the_row_drags_the_window_and_the_rest_does_not() {
        assert_eq!(at(600.0, 20.0), Part::Caption);
        assert_eq!(at(200.0, 20.0), Part::Content, "a menu");
        assert_eq!(at(600.0, 300.0), Part::Content, "below the row");
    }

    #[test]
    fn a_click_beside_an_open_menu_reaches_the_app() {
        let mut z = zones();
        z.menu_open = true;
        assert_eq!(part(&z, pos2(600.0, 20.0), SIZE, 5.0), Part::Content);
        // The window can still be closed.
        assert_eq!(
            part(&z, pos2(970.0, 20.0), SIZE, 5.0),
            Part::Button(Button::Close)
        );
    }

    #[test]
    fn the_buttons_are_found_and_a_maximized_corner_closes() {
        assert_eq!(at(890.0, 20.0), Part::Button(Button::Minimize));
        assert_eq!(at(930.0, 20.0), Part::Button(Button::Maximize));
        assert_eq!(at(970.0, 20.0), Part::Button(Button::Close));
        let corner = part(&zones(), pos2(999.0, 0.0), SIZE, 0.0);
        assert_eq!(corner, Part::Button(Button::Close));
    }

    #[test]
    fn the_borders_resize_unless_the_window_is_maximized() {
        assert_eq!(at(1.0, 300.0), Part::Edge(-1, 0));
        assert_eq!(at(998.0, 300.0), Part::Edge(1, 0));
        assert_eq!(at(500.0, 1.0), Part::Edge(0, -1));
        assert_eq!(at(500.0, 598.0), Part::Edge(0, 1));
        assert_eq!(at(998.0, 598.0), Part::Edge(1, 1));
        assert_eq!(at(990.0, 598.0), Part::Edge(1, 1), "near a corner");
        assert_eq!(part(&zones(), pos2(1.0, 300.0), SIZE, 0.0), Part::Content);
    }

    #[test]
    fn with_the_windows_bar_nothing_is_special() {
        let p = part(&Zones::default(), pos2(1.0, 1.0), SIZE, 5.0);
        assert_eq!(p, Part::Content);
    }
}
