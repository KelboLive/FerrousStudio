//! Theme: colors, fonts, and visual styling for the egui UI.
//!
//! This file defines the app's theme: colors, fonts, visual styles, and
//! how they're applied to egui widgets. Agents working on UI appearance
//! or styling should read this first.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// An interface style. Only the colours differ: every style has the same shapes, so a change to the
/// design reaches all of them.
pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// Tertiary ink: captions, metadata and empty states. Never body text.
    pub faint: Color32,
    pub accent: Color32,
    pub accent2: Color32,
    /// Ink that reads on top of the accent / accent2 gradient.
    pub on_accent: Color32,
}

/// All colour palettes, in menu order.
pub static PALETTES: &[Palette] = &[
    Palette {
        id: "graphite",
        name: "Ferrous",
        tagline: "clean, solid panels and one clear accent",
        bg: rgb(0x0e0f13),
        panel: rgb(0x1a1c22),
        surface: rgb(0x272a32),
        border: rgb(0x434857),
        text: rgb(0xf4f5f8),
        // Secondary ink is most of what a dock shows: 7:1 on surface #272a32.
        muted: rgb(0xb3b8c4),
        // 5.6:1 on surface #272a32.
        faint: rgb(0x9ca2b0),
        accent: rgb(0x8fa3ff),
        accent2: rgb(0xb592ff),
        on_accent: rgb(0x0c1130),
    },
    // The ids are the ones saved in profiles, from when these were Studio Glass and Broadcast.
    Palette {
        id: "glass",
        name: "Nebula",
        tagline: "deep plum panels and a violet accent",
        bg: rgb(0x0f0c17),
        panel: rgb(0x1c1828),
        surface: rgb(0x2a253a),
        border: rgb(0x4a4263),
        text: rgb(0xf5f2fb),
        muted: rgb(0xbdb4d1),
        faint: rgb(0xa599bd),
        accent: rgb(0xb794ff),
        accent2: rgb(0x5eead4),
        on_accent: rgb(0x1a0b33),
    },
    Palette {
        id: "broadcast",
        name: "Midnight",
        tagline: "near black, for dark rooms and OLED screens",
        bg: rgb(0x000000),
        panel: rgb(0x0b0d11),
        surface: rgb(0x191c23),
        border: rgb(0x343a47),
        text: rgb(0xf4f6fa),
        muted: rgb(0xadb4c2),
        faint: rgb(0x949cab),
        accent: rgb(0x4cc3ff),
        accent2: rgb(0x8fa3ff),
        on_accent: rgb(0x00202f),
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Accessibility switches, set every frame from the settings.
static CONTRAST: AtomicBool = AtomicBool::new(false);
static PATTERNS: AtomicBool = AtomicBool::new(false);
static CALM: AtomicBool = AtomicBool::new(false);

/// High-contrast colours are on.
pub fn high_contrast() -> bool {
    CONTRAST.load(Ordering::Relaxed)
}

/// Meters draw hatching and use the colour-blind-safe palette.
pub fn patterns() -> bool {
    PATTERNS.load(Ordering::Relaxed)
}

/// Nothing animates: no backgrounds, no fades.
pub fn calm() -> bool {
    CALM.load(Ordering::Relaxed)
}

/// How long a fade or a slide takes, in seconds; none when nothing should animate.
pub fn fade_time() -> f32 {
    if calm() {
        0.0
    } else {
        0.12
    }
}

/// Windows' own "Animation effects" switch is off. Read once: it is not something people flip while
/// streaming.
pub fn system_calm() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };
        static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *OFF.get_or_init(|| {
            let mut on = windows::core::BOOL(1);
            // SAFETY: the call writes one BOOL, which `on` is.
            let read = unsafe {
                SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION,
                    0,
                    Some((&raw mut on).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            };
            read.is_ok() && !on.as_bool()
        })
    }
    #[cfg(not(windows))]
    false
}

/// Applies the accessibility settings; cheap to call every frame.
pub fn sync_access(ctx: &egui::Context, contrast: bool, patterns: bool, calm: bool) {
    PATTERNS.store(patterns, Ordering::Relaxed);
    // Both must be stored every time; `||` would skip the CALM update when contrast changed.
    let contrast_changed = CONTRAST.swap(contrast, Ordering::Relaxed) != contrast;
    let calm_changed = CALM.swap(calm, Ordering::Relaxed) != calm;
    if contrast_changed || calm_changed {
        apply(ctx);
        ctx.request_repaint();
    }
}

fn p() -> &'static Palette {
    &PALETTES[CURRENT.load(Ordering::Relaxed).min(PALETTES.len() - 1)]
}

/// Picks the style by id. Call `apply` afterwards.
pub fn set(id: &str) {
    CURRENT.store(index_of(id), Ordering::Relaxed);
}

/// The index for a saved id. Old ids are mapped by the same function that normalises a profile on
/// load; unknown ids fall back to Nebula, like the runtime palette lookup.
fn index_of(id: &str) -> usize {
    let (id, _) = ferrous_core::migrate_theme_id(id);
    PALETTES.iter().position(|t| t.id == id).unwrap_or(1)
}

/// Background colour for the active palette.
pub fn bg() -> Color32 {
    if high_contrast() {
        return Color32::BLACK;
    }
    p().bg
}
/// Panel colour for the active palette.
pub fn panel() -> Color32 {
    if high_contrast() {
        return rgb(0x0a0a0a);
    }
    p().panel
}
/// Raised surface colour for the active palette.
pub fn surface() -> Color32 {
    if high_contrast() {
        return rgb(0x1c1c1c);
    }
    p().surface
}

/// The fill behind the pending panel's new-value pill. Flat surface on purpose: a 14 % accent tint
/// dropped accent text to 3.1–3.8:1, below AA's 4.5:1 for the 10.5 pt mono value. Accent remains the
/// text and the border, so the new value still reads as the accented one.
pub fn pill_new_fill() -> Color32 {
    surface()
}
/// Border colour for the active palette.
pub fn border() -> Color32 {
    if high_contrast() {
        return rgb(0xbdbdbd);
    }
    p().border
}
/// Primary text colour for the active palette.
pub fn text() -> Color32 {
    if high_contrast() {
        return Color32::WHITE;
    }
    p().text
}
/// Muted text colour for the active palette.
pub fn muted() -> Color32 {
    if high_contrast() {
        return rgb(0xd4d4d4);
    }
    p().muted
}
/// Accent colour for the active palette.
pub fn accent() -> Color32 {
    if high_contrast() {
        return p().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    }
    p().accent
}
/// Second accent colour for the active palette.
pub fn accent2() -> Color32 {
    p().accent2
}

/// Tertiary ink: version numbers, row metadata, empty states. Deliberately not
/// used for body text so the contrast hierarchy holds.
pub fn faint() -> Color32 {
    if high_contrast() {
        return muted();
    }
    p().faint
}

/// Ink that reads on top of the accent gradient (primary actions, the logo).
pub fn on_accent() -> Color32 {
    if high_contrast() {
        return on(accent());
    }
    p().on_accent
}

/// A hairline one step softer than [`border`]: card outlines, tab-body strokes
/// and toolbar rules.
pub fn line_soft() -> Color32 {
    if high_contrast() {
        return border();
    }
    shade(border(), 0.6)
}

/// Multiply a colour's RGB while keeping its alpha (unlike `gamma_multiply`,
/// which also fades the line on the flat shells).
fn shade(c: Color32, f: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (f32::from(c.r()) * f).round() as u8,
        (f32::from(c.g()) * f).round() as u8,
        (f32::from(c.b()) * f).round() as u8,
        c.a(),
    )
}

// ------------------------------------------------------------------ tokens
//
// The visual language of `docs/archive/UI-POLISH.md`, in one place. Widgets and docks
// ask for these instead of hardcoding radii, gaps, sizes and state colours,
// which is what keeps the three shells consistent. A literal hex colour or a
// bare geometry number in a call site is a bug: come back here instead.

/// Spacing scale, in points: 4 / 8 / 12 / 16 / 24 and nothing else.
pub const SPACE_XS: f32 = 4.0;
/// Inline gap: between peer controls on one row, and label ↔ value.
pub const SPACE_S: f32 = 8.0;
/// Dock/card/popup body padding; menu-item padding.
pub const SPACE_M: f32 = 12.0;
/// Section gap: between groups of a different kind.
pub const SPACE_L: f32 = 16.0;
/// Separation of major blocks (page header ↔ body).
pub const SPACE_XL: f32 = 24.0;

/// Every clickable row/button at normal density.
pub const CONTROL_HEIGHT: f32 = 32.0;

/// The same row when a dock is short (Controls' `controls_compact`).
pub const CONTROL_HEIGHT_COMPACT: f32 = 28.0;

/// The full-width call-to-action button (primary/secondary/danger, dialog footers).
pub const CTA_HEIGHT: f32 = 40.0;

/// The gap between stacked rows inside one group: the one rhythm step below the
/// scale (two 28 pt rows plus 6 read as one block where 8 would not).
pub const ROW_GAP: f32 = 6.0;

/// Every clickable row/button at normal density.
pub fn control_height() -> f32 {
    CONTROL_HEIGHT
}

/// The same row when a dock is short (Controls' `controls_compact`).
pub fn control_height_compact() -> f32 {
    CONTROL_HEIGHT_COMPACT
}

/// Gap between stacked rows inside one group. The one rhythm step below the
/// scale: two 28 pt rows plus 6 read as one block where 8 would not.
pub fn row_gap() -> f32 {
    ROW_GAP
}

/// The left gutter an action's icon lives in; its label starts 8 pt after it.
pub fn icon_column() -> f32 {
    20.0
}

/// The one form-label column every Settings field grid shares: 168 pt, left-aligned.
///
/// Hoisted from `settings_ui.rs` (its `LABEL_W`) at the settings lane's request:
/// `docs/archive/UI-POLISH-SETTINGS.md` §1 calls it "the one form-label column on every page", and the
/// control column starts exactly one [`SPACE_L`] after it.
pub const LABEL_W: f32 = 168.0;

/// One reserved micro line (a hint, a reason or a warning) under a control: the 18 pt box a
/// [`TYPE_MICRO`] line occupies.
///
/// Hoisted from `settings_ui.rs` (its `LINE_H`) at the settings lane's request; see
/// `docs/archive/UI-POLISH-SETTINGS.md` §1. A `const fn` so a caller's own `const` can alias it.
pub const fn line_height_micro() -> f32 {
    18.0
}

/// Height of a mute/monitor/menu key on a mixer strip.
pub const fn strip_key() -> f32 {
    24.0
}

/// The top chrome bar's height, in points.
pub fn top_bar_height() -> f32 {
    46.0
}

/// The status bar's height, in points.
pub fn status_bar_height() -> f32 {
    30.0
}

/// Dock bodies, cards, tab bodies: the 10 pt step.
pub fn radius_card() -> f32 {
    14.0
}

/// Outer corner radius for docks, cards and panels: the card step.
pub fn radius() -> f32 {
    radius_card()
}

/// Inner radius for rows, buttons and chips: the control step.
pub fn radius_sm() -> f32 {
    10.0
}

/// Controls, rows, chips, inputs: the 6 pt step.
pub fn radius_control() -> f32 {
    radius_sm()
}

/// Menus, popups, palette, toasts, dialogs: the 14 pt step.
pub fn radius_panel() -> f32 {
    14.0
}

// The type ramp, in points. Integers only: a fractional size silently renders
// nothing on some backends, so the shared language does not use one.
/// Units, ids, timestamps, captions, section labels.
pub const TYPE_MICRO: f32 = 12.0;
/// Second lines under a name or title: the description, the hint, the caption.
/// Between micro and body, so a row reads as name over explanation.
pub const TYPE_SECONDARY: f32 = 13.0;
/// Body text, buttons, menu items.
pub const TYPE_BODY: f32 = 14.0;
/// Section titles, the app title, card titles.
pub const TYPE_TITLE: f32 = 15.0;
/// Dialog and page titles.
pub const TYPE_DIALOG: f32 = 18.0;
/// The large figures of the Performance panel.
pub const TYPE_FIGURE: f32 = 22.0;

/// Dock tab header height.
pub fn tab_height() -> f32 {
    40.0
}

/// Dock body padding.
pub fn pad() -> f32 {
    SPACE_M
}

/// Gap between cards, rows and controls.
pub fn gap() -> f32 {
    SPACE_S
}

// ------------------------------------------------------------------- states
//
// One set of four shapes for every interactive element, so a lane cannot
// invent a fifth: hover = surface lifted 6 %, pressed = 2 % below hover,
// focus = 2 pt accent at 60 %, disabled = 40 % alpha with no response,
// selected = accent-tinted fill plus a 2 pt left rail.

/// How much alpha a disabled control keeps.
pub const DISABLED_ALPHA: f32 = 0.4;

/// Width of the selected row's left rail, in points.
pub const SELECTED_RAIL: f32 = 2.0;

/// The fill of a control at rest: the raised surface.
pub fn control_fill() -> Color32 {
    surface()
}

/// `pct` of white above the control fill.
fn lift_fill(fill: Color32, pct: f32) -> Color32 {
    fill.lerp_to_gamma(Color32::WHITE, pct)
}

/// Hover: the control fill lifted ~6 %.
pub fn hover_fill() -> Color32 {
    lift_fill(control_fill(), if high_contrast() { 0.18 } else { 0.06 })
}

/// Pressed: 2 % darker than hover (4 % of lift instead of 6 %).
pub fn pressed_fill() -> Color32 {
    lift_fill(control_fill(), if high_contrast() { 0.14 } else { 0.04 })
}

/// Selected: the surface tinted 14 % toward the accent. The accent stays
/// readable as text on it in all three shells.
pub fn selected_fill() -> Color32 {
    if high_contrast() {
        return accent().lerp_to_gamma(surface(), 0.55);
    }
    surface().lerp_to_gamma(accent(), 0.14)
}

/// The light along a raised control's top edge. One hairline instead of a shadow: it costs a single
/// line and reads at any size.
pub fn raise(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if high_contrast() {
        return;
    }
    painter.hline(
        (rect.left() + radius)..=(rect.right() - radius),
        rect.top() + 0.5,
        Stroke::new(1.0, Color32::from_white_alpha(18)),
    );
}

/// The colours that tell sources, channels and docks apart. Never a status: those are
/// [`ok`], [`warn`] and [`live`].
pub mod hue {
    use super::{rgb, Color32};
    /// Blue identity hue.
    pub fn blue() -> Color32 {
        rgb(0x7fa8ff)
    }
    /// Cyan identity hue.
    pub fn cyan() -> Color32 {
        rgb(0x33cbe8)
    }
    /// Teal identity hue.
    pub fn teal() -> Color32 {
        rgb(0x4fd6c4)
    }
    /// Violet identity hue.
    pub fn violet() -> Color32 {
        rgb(0xb592ff)
    }
    /// Pink identity hue.
    pub fn pink() -> Color32 {
        rgb(0xff7a96)
    }
    /// Amber identity hue.
    pub fn amber() -> Color32 {
        rgb(0xf7b955)
    }
    /// Green identity hue.
    pub fn green() -> Color32 {
        rgb(0x46d992)
    }
    /// Grey identity hue.
    pub fn grey() -> Color32 {
        rgb(0xa9aebb)
    }
}

/// The keyboard focus ring: 2 pt accent at 60 %, 3 pt in high contrast (where
/// a thin translucent ring is not enough to follow).
pub fn focus_ring() -> Stroke {
    if high_contrast() {
        return Stroke::new(3.0, accent());
    }
    Stroke::new(2.0, accent().gamma_multiply(0.6))
}

/// Disabled ink: the colour at 40 % alpha, and no hover/pressed response.
pub fn disabled(c: Color32) -> Color32 {
    c.gamma_multiply(DISABLED_ALPHA)
}

/// The 2 pt accent rail on the left edge of a selected row or button. Painted
/// inside `rect`, with the row's own left corner radius, so it never changes the
/// layout.
pub fn selection_rail(painter: &egui::Painter, rect: egui::Rect, radius: f32, color: Color32) {
    // A selection is marked by its fill alone; high contrast needs the rail as well.
    if !high_contrast() {
        return;
    }
    let rail = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.left() + SELECTED_RAIL, rect.bottom()),
    );
    painter.rect_filled(
        rail,
        CornerRadius {
            nw: radius as u8,
            sw: radius as u8,
            ne: 0,
            se: 0,
        },
        color,
    );
}

/// The maximum width of one toast, in points.
pub fn toast_width() -> f32 {
    420.0
}

/// The one elevation style: every floating surface (menu, popup, palette, toast,
/// dialog) gets this shadow and no border. Docks get none.
pub fn shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 10],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if high_contrast() { 200 } else { 110 }),
    }
}

/// The baseline one line of `font` sits on when it is centred in `row`.
///
/// egui lays widgets out by box, so a row of differently sized labels lines up
/// their *middles* — at 11 pt beside 13 pt that reads as text floating off the
/// line. Painting text at this y with `egui::Align2::LEFT_BOTTOM` puts it on the
/// baseline instead, which is what the eye reads as "one line". Mixing sizes is
/// still discouraged; this is the safety net for the places where a title meets
/// a unit.
pub fn baseline_in(ui: &egui::Ui, row: egui::Rect, font: &egui::FontId) -> f32 {
    let line = ui.ctx().fonts_mut(|f| f.row_height(font));
    row.center().y + line / 2.0
}

/// The y that centres the **ink** of `font` in `row` (cap top to descender
/// bottom), for painting with `egui::Align2::LEFT_BOTTOM`.
///
/// Centring the line box — what a widget does, and what [`baseline_in`] gives —
/// leaves the glyphs low in a tall row, because a font's ascent carries headroom
/// above the capitals. The status bar has ~9.5 pt above and below 11 pt type, so
/// that bias is visible; this centres what the eye reads as the text. (A row of
/// widgets should use [`baseline_in`] instead, or the painted text will sit high
/// against them.)
pub fn ink_baseline_in(ui: &egui::Ui, row: egui::Rect, font: &egui::FontId) -> f32 {
    // "Hg" carries a capital and a descender, so its ink band is the line's.
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap("Hg".into(), font.clone(), Color32::WHITE));
    let mut top = f32::INFINITY;
    let mut bottom = f32::NEG_INFINITY;
    for placed in &galley.rows {
        for glyph in &placed.row.glyphs {
            if glyph.uv_rect.is_nothing() {
                continue;
            }
            let y = placed.pos.y + glyph.pos.y + glyph.uv_rect.offset.y;
            top = top.min(y);
            bottom = bottom.max(y + glyph.uv_rect.size.y);
        }
    }
    if !top.is_finite() || !bottom.is_finite() || bottom <= top {
        return baseline_in(ui, row, font);
    }
    let centre = (top + bottom) / 2.0;
    // LEFT_BOTTOM puts the galley's bottom at y, so its top is at y - height.
    row.center().y + (galley.size().y - centre)
}

/// Numerals that update (fps, ms, dB, counts) use this so columns stop jittering.
pub fn font_mono(size: f32) -> egui::FontId {
    crate::fonts::font(size, crate::fonts::MONO)
}

/// Headings and primary labels.
pub fn font_display(size: f32) -> egui::FontId {
    crate::fonts::font(size, crate::fonts::DISPLAY)
}

/// Body text in the system UI face.
pub fn font_ui(size: f32) -> egui::FontId {
    crate::fonts::font(size, crate::fonts::UI)
}

/// Small section label (micro, faint) used above groups of settings and rows.
pub fn label(ui: &mut egui::Ui, name: &str) {
    ui.label(
        egui::RichText::new(name)
            .font(font_ui(TYPE_MICRO))
            .color(faint()),
    );
}

/// Live (on-air) colour.
pub fn live() -> Color32 {
    rgb(0xff5347)
}
/// Recording colour.
pub fn rec() -> Color32 {
    rgb(0xff5347)
}
/// Success colour.
pub fn ok() -> Color32 {
    rgb(0x46d992)
}
/// Warning colour.
pub fn warn() -> Color32 {
    rgb(0xf7c95a)
}

/// Ink that reads on a warn fill: a dark red-brown, not black, so the
/// reconnecting capsule keeps its hue instead of going grey.
pub fn on_warn() -> Color32 {
    rgb(0x1c0806)
}

// The mixer meter's traffic-light ramp. These are *fills*, never text: the Qt shell's
// `mockGood`/`mockWarn`/`mockLive` (`ui-qt/Theme.qml:510-512`), the mockup-exact vibrance colours.
// They deliberately sit outside the status set above (`ok`/`warn`/`live` stay put, they are ink on
// chrome); a meter reads as one palette with the Qt app, and its zones are also distinguishable by
// position and by the hold tick, so colour is never the only cue.
/// Good zone of the mixer meter ramp.
pub fn meter_good() -> Color32 {
    rgb(0x37e0a0)
}
/// Warning zone of the mixer meter ramp.
pub fn meter_warn() -> Color32 {
    rgb(0xffc04d)
}
/// Bad zone of the mixer meter ramp.
pub fn meter_bad() -> Color32 {
    rgb(0xff4d6d)
}

/// The peak-hold tick on a meter. A dark line, not white: white over the bright green/amber fill
/// measured 1.4–1.5:1 and over red 2.4:1, below the 3:1 UI floor. 92 % black measures 4.2:1 on red
/// and > 5:1 on green/amber, so one token works on all three zones.
pub fn peak_hold_tick() -> Color32 {
    Color32::from_black_alpha(235)
}

/// Fill for the window chrome (top bar, status bar, dock area). One continuous surface: the bars, the
/// docks and the gaps between them are the same panel, divided by hairlines. Only the picture area
/// is darker.
pub fn chrome() -> Color32 {
    panel()
}

/// The body fill of a dock or card.
pub fn panel_fill() -> Color32 {
    panel()
}

/// A quiet wash of `c` at strength `a`, for a badge's background, mixed into the panel colour so ink in
/// `c`'s own hue still reads on top of it.
pub fn tint(c: Color32, a: f32) -> Color32 {
    panel().lerp_to_gamma(c, a)
}

/// Text colour that reads on top of `c`.
pub fn on(c: Color32) -> Color32 {
    let l = 0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b());
    if l > 150.0 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// Applies fonts, theme and text styles to `ctx`.
pub fn apply(ctx: &egui::Context) {
    crate::fonts::install(ctx);
    ctx.set_theme(egui::Theme::Dark);

    let mut v = Visuals::dark();
    let r = radius_control() as u8;
    v.panel_fill = panel();
    // Menus and dialogs sit above the panels, so they are a step lighter.
    v.window_fill = panel().lerp_to_gamma(surface(), 0.7);
    v.extreme_bg_color = bg();
    v.faint_bg_color = surface();
    v.override_text_color = Some(text());
    // One separator per surface (docs/archive/UI-POLISH.md §5): a floating surface has a
    // fill and the one shadow, never a border as well.
    v.window_stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(radius_panel() as u8);
    v.menu_corner_radius = CornerRadius::same(radius_panel() as u8);
    v.window_shadow = shadow();
    v.popup_shadow = shadow();
    // Disabled controls keep 40 % of their ink and never respond.
    v.disabled_alpha = DISABLED_ALPHA;

    v.selection.bg_fill = selected_fill();
    // The selection accent: opaque, because it is also the text colour of a
    // selected item. The translucent 60 % ring belongs to `focus_ring()`.
    v.selection.stroke = Stroke::new(2.0, accent());
    v.hyperlink_color = accent();
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(r);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, line_soft());
    // Text used to inherit egui's grey; making it explicit is most of the
    // "no more bland grey text" change.
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text());
    // A control at rest is its fill, with no outline around it.
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, text());
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, text());
    v.widgets.active.fg_stroke = Stroke::new(1.0, text());
    v.widgets.open.fg_stroke = Stroke::new(1.0, text());
    // The four states, in one place: rest = control fill, hover = lifted 6 %,
    // pressed = 2 % below hover. The hairline never changes, so hover is a fill
    // change only and accent stays reserved for focus and selection.
    v.widgets.inactive.weak_bg_fill = control_fill();
    // Checkboxes, radio buttons and slider tracks: plain enough to see on a panel, a card and a
    // window alike, ticked or not.
    v.widgets.inactive.bg_fill = surface().lerp_to_gamma(muted(), 0.34);
    v.widgets.hovered.weak_bg_fill = hover_fill();
    v.widgets.hovered.bg_fill = surface().lerp_to_gamma(muted(), 0.5);
    v.widgets.open.weak_bg_fill = hover_fill();
    v.widgets.open.bg_fill = hover_fill();
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, line_soft());
    v.widgets.open.bg_stroke = Stroke::new(1.0, line_soft());
    v.widgets.active.weak_bg_fill = pressed_fill();
    v.widgets.active.bg_fill = pressed_fill();
    // egui paints a focused widget with the "active" visuals, so this stroke is
    // the keyboard focus ring (and the "held down" outline). Without it, Tab
    // moves between controls with almost nothing to see.
    v.widgets.active.bg_stroke = focus_ring();
    ctx.set_visuals_of(egui::Theme::Dark, v);

    ctx.all_styles_mut(|s| {
        // Spacing: the 8 pt inline gap and the 6 pt row gap, a 28 pt control, and
        // the scale's steps for padding.
        s.spacing.item_spacing = egui::vec2(gap(), row_gap());
        s.spacing.button_padding = egui::vec2(SPACE_M, SPACE_XS);
        s.spacing.interact_size = egui::vec2(control_height(), control_height());
        s.spacing.icon_spacing = SPACE_S;
        s.spacing.indent = SPACE_L;
        s.spacing.slider_width = 130.0;
        // The rows inside add their own 8 points.
        s.spacing.menu_margin = egui::Margin::same(SPACE_S as i8);
        s.spacing.window_margin = egui::Margin::same(SPACE_M as i8);
        // A scroll region keeps its thumb visible while the content overflows. egui's floating
        // default hides it until the pointer enters (dormant opacity 0), which reads as "nothing
        // below" when a dock's last row is cut at its edge. VisibleWhenNeeded still means no bar
        // when everything fits.
        s.spacing.scroll.dormant_background_opacity = 0.10;
        // Visible, but not the brightest thing in the dock: full strength was a white bar.
        s.spacing.scroll.dormant_handle_opacity = 0.30;
        // The thumb gets room of its own: floating over the content it covered right-aligned units.
        s.spacing.scroll.floating_allocated_width = 10.0;
        s.animation_time = fade_time();

        // One type ramp for the whole app: 12 / 13 / 14 / 15 / 18 / 22, integers only.
        s.text_styles.clear();
        for (style, font) in [
            (egui::TextStyle::Small, font_ui(TYPE_MICRO)),
            (egui::TextStyle::Body, font_ui(TYPE_BODY)),
            (egui::TextStyle::Button, font_ui(TYPE_BODY)),
            (egui::TextStyle::Heading, font_display(TYPE_DIALOG)),
            (egui::TextStyle::Monospace, font_mono(TYPE_BODY)),
            (egui::TextStyle::Name("display".into()), font_display(26.0)),
            (egui::TextStyle::Name("caption".into()), font_ui(TYPE_MICRO)),
            (egui::TextStyle::Name("dock".into()), font_ui(TYPE_MICRO)),
        ] {
            s.text_styles.insert(style, font);
        }
    });
}

thread_local! {
    static IN_DOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with dock chrome active: cards drop their own border and title
/// because the dock's tab already provides both.
pub fn in_dock<R>(f: impl FnOnce() -> R) -> R {
    let old = IN_DOCK.with(|c| c.replace(true));
    let r = f();
    IN_DOCK.with(|c| c.set(old));
    r
}

/// Whether the current drawing is inside a dock.
pub fn is_in_dock() -> bool {
    IN_DOCK.with(|c| c.get())
}

/// Card-like frame used for the dock sections.
pub fn card() -> egui::Frame {
    if is_in_dock() {
        return egui::Frame::new();
    }
    egui::Frame::new()
        .fill(panel())
        .stroke(Stroke::new(1.0, line_soft()))
        .corner_radius(CornerRadius::same(radius() as u8))
        .inner_margin(egui::Margin::same(pad() as i8))
}

/// A convex rounded rect filled by a colour function: one fan from the centre to the perimeter, and
/// a rim one pixel wide that fades out, so the corners are smooth. egui only smooths the shapes it
/// makes itself; a mesh is drawn as it is.
fn rounded_gradient(
    paint: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    color: impl Fn(egui::Pos2) -> Color32,
) {
    let r = radius.min(rect.height() / 2.0).min(rect.width() / 2.0);
    // The perimeter, clockwise from the right-top corner.
    let corners = [
        (
            rect.right_top() + egui::vec2(-r, r),
            -std::f32::consts::FRAC_PI_2,
        ),
        (rect.right_bottom() + egui::vec2(-r, -r), 0.0),
        (
            rect.left_bottom() + egui::vec2(r, -r),
            std::f32::consts::FRAC_PI_2,
        ),
        (rect.left_top() + egui::vec2(r, r), std::f32::consts::PI),
    ];
    let mut m = egui::Mesh::default();
    m.colored_vertex(rect.center(), color(rect.center()));
    let half = 0.5 / paint.pixels_per_point();
    let mut n = 0u32;
    for (c, start) in corners {
        for i in 0..=8 {
            let a = start + i as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
            let out = egui::vec2(a.cos(), a.sin());
            // Half a pixel in on both axes, so straight sides stay as crisp as before.
            let p = c + out * r;
            m.colored_vertex(p - out * half, color(p));
            m.colored_vertex(p + out * half, Color32::TRANSPARENT);
            n += 1;
        }
    }
    for i in 0..n {
        let (a, b) = (1 + i * 2, 1 + (i + 1) % n * 2);
        m.add_triangle(0, a, b);
        m.add_triangle(a, a + 1, b + 1);
        m.add_triangle(a, b + 1, b);
    }
    paint.add(egui::Shape::mesh(m));
}

/// A rounded rectangle filled with a left-to-right gradient.
pub fn gradient_rect(
    paint: &egui::Painter,
    rect: egui::Rect,
    c1: Color32,
    c2: Color32,
    radius: f32,
) {
    let width = rect.width().max(1.0);
    rounded_gradient(paint, rect, radius, |p| {
        c1.lerp_to_gamma(c2, ((p.x - rect.left()) / width).clamp(0.0, 1.0))
    });
}

/// A rounded rectangle filled with a top-to-bottom gradient.
pub fn gradient_down(
    paint: &egui::Painter,
    rect: egui::Rect,
    top: Color32,
    bottom: Color32,
    radius: f32,
) {
    let height = rect.height().max(1.0);
    rounded_gradient(paint, rect, radius, |p| {
        top.lerp_to_gamma(bottom, ((p.y - rect.top()) / height).clamp(0.0, 1.0))
    });
}

/// A card standing on a dock body (a mixer strip, a stat tile).
pub fn card_fill() -> Color32 {
    if high_contrast() {
        return bg();
    }
    panel().lerp_to_gamma(surface(), 0.62)
}

/// The dark well a meter, track or switch is cut into.
pub fn well() -> Color32 {
    if high_contrast() {
        return bg();
    }
    bg().lerp_to_gamma(panel(), 0.18)
}

/// Applies the chosen style when it changes. Cheap enough to call every frame.
pub fn sync(ctx: &egui::Context, id: &str) {
    static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.as_deref() == Some(id) {
        return;
    }
    set(id);
    apply(ctx);
    ctx.request_repaint();
    *last = Some(id.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Controls rounder than nothing and tighter than cards, one dock padding, and headers tall
    /// enough for their tools.
    #[test]
    fn the_geometry_scale_holds() {
        assert!(radius_sm() < radius());
        assert!((34.0..=40.0).contains(&tab_height()));
        assert_eq!(pad(), 12.0);
    }

    /// The spacing tokens are the documented scale, in order, and the two fixed
    /// control metrics sit where `docs/archive/UI-POLISH.md` says.
    #[test]
    fn the_spacing_scale_is_the_documented_one() {
        assert_eq!(
            [SPACE_XS, SPACE_S, SPACE_M, SPACE_L, SPACE_XL],
            [4.0, 8.0, 12.0, 16.0, 24.0]
        );
        assert!(row_gap() > 0.0 && row_gap() < SPACE_S, "the 6 pt row gap");
        assert_eq!(control_height(), 32.0);
        assert_eq!(control_height_compact(), 28.0);
        assert!(control_height_compact() < control_height());
        assert_eq!(icon_column(), 20.0);
        assert_eq!(gap(), SPACE_S);
        assert_eq!(pad(), SPACE_M);
    }

    /// The metrics the settings and mixer lanes kept re-deriving are defined here once. The numbers
    /// are asserted here and nowhere else, so changing one is a deliberate edit that fails this
    /// test; the call sites alias the token instead of copying it.
    #[test]
    fn the_hoisted_lane_metrics_are_defined_once() {
        assert_eq!(LABEL_W, 168.0);
        assert_eq!(line_height_micro(), 18.0);
        assert_eq!(strip_key(), 24.0);
    }

    /// The type ramp is integers only (a fractional size renders nothing on some
    /// backends) and strictly ordered.
    #[test]
    fn the_type_ramp_is_integers_only() {
        let ramp = [TYPE_MICRO, TYPE_BODY, TYPE_TITLE, TYPE_DIALOG];
        assert_eq!(ramp, [12.0, 14.0, 15.0, 18.0]);
        for size in ramp {
            assert_eq!(size.fract(), 0.0, "{size} is not an integer size");
        }
        assert!(ramp.windows(2).all(|w| w[0] < w[1]));
    }

    /// Disabled ink keeps 40 % of its alpha, the one disabled treatment.
    #[test]
    fn disabled_ink_keeps_forty_percent() {
        let ink = disabled(Color32::WHITE);
        let kept = f32::from(ink.a()) / 255.0;
        assert!((kept - DISABLED_ALPHA).abs() < 0.02, "{kept}");
        assert_eq!(DISABLED_ALPHA, 0.4);
        assert_eq!(SELECTED_RAIL, 2.0);
    }
}
