use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// A translucent colour for the static palettes. `Color32` stores premultiplied
/// alpha, so the const constructor has to do the premultiplication.
const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(r, g, b, a)
}

/// The three interface styles. Every dock shares one shell; only the palette and
/// the header weight change (the geometry is one language, see `docs/archive/UI-POLISH.md`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shell {
    /// Neutral greys, crisp hairlines, blue accent (default).
    Graphite,
    /// Translucent panels over a static violet/teal glow.
    Glass,
    /// Near-black console with a red tally light.
    Broadcast,
}

/// A soft coloured glow behind the panels: centre and radius as fractions of the
/// window, colour, strength (0-255). Only the Glass shell uses these.
pub struct Blob(pub f32, pub f32, pub f32, pub u32, pub u8);

pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub shell: Shell,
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
    /// Glows drawn behind translucent panels (Glass only).
    pub blobs: &'static [Blob],
    /// Dock and control geometry, in points. One value in every shell: the radius
    /// scale in `docs/archive/UI-POLISH.md` §2 (card / control). Kept per-shell so the
    /// Settings style preview can draw a palette without a global lookup.
    pub radius: f32,
    pub radius_sm: f32,
    /// Dock header height, in points.
    pub tab: f32,
    /// Dock body padding, in points.
    pub pad: f32,
}

pub static PALETTES: &[Palette] = &[
    Palette {
        id: "graphite",
        name: "Ferrous",
        tagline: "clean, solid panels and one clear accent",
        shell: Shell::Graphite,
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
        blobs: &[],
        radius: 14.0,
        radius_sm: 10.0,
        tab: 40.0,
        pad: 12.0,
    },
    Palette {
        id: "glass",
        name: "Studio Glass",
        tagline: "violet and teal light through frosted panels",
        shell: Shell::Glass,
        bg: rgb(0x05030c),
        panel: rgb(0x17112a),
        surface: rgb(0x241d42),
        // 17% lavender, as in the concept: a hairline of light, not an outline.
        border: rgba(185, 167, 255, 43),
        text: rgb(0xf1ecff),
        muted: rgb(0xb4a7d1),
        // AA against surface #241d42: #8b7aa9 was 4.10:1.
        faint: rgb(0x9886b6),
        accent: rgb(0xc084fc),
        accent2: rgb(0x5eead4),
        on_accent: rgb(0x170a2b),
        blobs: &[
            Blob(0.10, -0.05, 0.50, 0x8b5cf6, 77),
            Blob(0.95, 0.05, 0.42, 0x2dd4bf, 41),
            Blob(0.70, 1.10, 0.56, 0xec4899, 36),
        ],
        radius: 10.0,
        radius_sm: 6.0,
        tab: 34.0,
        pad: 12.0,
    },
    Palette {
        id: "broadcast",
        name: "Broadcast",
        tagline: "a near-black console with a red tally light",
        shell: Shell::Broadcast,
        bg: rgb(0x0a0a0b),
        panel: rgb(0x141416),
        surface: rgb(0x1e1e22),
        border: rgb(0x2d2d34),
        text: rgb(0xffffff),
        muted: rgb(0x9c9ca6),
        // AA against surface #1e1e22: #6a6a74 was 3.11:1.
        faint: rgb(0x888892),
        accent: rgb(0xff3b30),
        accent2: rgb(0xff8a3d),
        on_accent: rgb(0xffffff),
        blobs: &[],
        radius: 10.0,
        radius_sm: 6.0,
        tab: 34.0,
        pad: 12.0,
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);
/// Glass effects: 0 solid, 1 light, 2 full (Studio Glass only).
static GLASS: AtomicU8 = AtomicU8::new(2);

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

/// Picks the style by id and glass level (0 solid, 1 light, 2 full).
/// Call `apply` afterwards.
///
/// `_motion` is accepted for callers and saved settings written before the
/// backdrop became static; it no longer changes anything.
pub fn set(id: &str, glass: u8, _motion: u8) {
    CURRENT.store(index_of(id), Ordering::Relaxed);
    GLASS.store(glass.min(2), Ordering::Relaxed);
}

/// The index for a saved id. Old ids are mapped by the same function that normalises a profile on
/// load; unknown ids fall back to Studio Glass, like the runtime palette lookup.
fn index_of(id: &str) -> usize {
    let (id, _) = ferrous_core::migrate_theme_id(id);
    PALETTES.iter().position(|t| t.id == id).unwrap_or(1)
}

/// The panels are glass: the Glass style is selected, glass effects are on, and
/// high contrast has not flattened the backdrop.
pub fn glassy() -> bool {
    !high_contrast() && p().shell == Shell::Glass && GLASS.load(Ordering::Relaxed) > 0
}

fn full_glass() -> bool {
    !high_contrast() && p().shell == Shell::Glass && GLASS.load(Ordering::Relaxed) >= 2
}

pub fn bg() -> Color32 {
    if high_contrast() {
        return Color32::BLACK;
    }
    p().bg
}
pub fn panel() -> Color32 {
    if high_contrast() {
        return rgb(0x0a0a0a);
    }
    p().panel
}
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
pub fn border() -> Color32 {
    if high_contrast() {
        return rgb(0xbdbdbd);
    }
    p().border
}
pub fn text() -> Color32 {
    if high_contrast() {
        return Color32::WHITE;
    }
    p().text
}
pub fn muted() -> Color32 {
    if high_contrast() {
        return rgb(0xd4d4d4);
    }
    p().muted
}
pub fn accent() -> Color32 {
    if high_contrast() {
        return p().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    }
    p().accent
}
pub fn accent2() -> Color32 {
    p().accent2
}

/// Tertiary ink: version numbers, row metadata, empty states. Deliberately not
/// used for body text so the contrast hierarchy survives the glass film.
pub fn faint() -> Color32 {
    if high_contrast() {
        return muted();
    }
    p().faint
}

/// Ink that reads on top of the accent gradient (primary actions, the logo).
/// The per-style value beats guessing from luminance: the Glass accent is light
/// enough that black is barely legible, while Graphite needs almost-black.
pub fn on_accent() -> Color32 {
    if high_contrast() {
        return on(accent());
    }
    p().on_accent
}

/// A hairline one step softer than [`border`]: card outlines, tab-body strokes
/// and toolbar rules. Glass uses the concept's 17% lavender hairline.
pub fn line_soft() -> Color32 {
    if high_contrast() {
        return border();
    }
    if p().shell == Shell::Glass {
        rgba(185, 167, 255, 43)
    } else {
        shade(border(), 0.6)
    }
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

/// One reserved micro line (a hint, a reason or a warning) under a control: the 18 pt box an
/// 11 pt [`TYPE_MICRO`] line occupies.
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
    p().radius
}

/// Outer corner radius for docks, cards and panels: the card step.
pub fn radius() -> f32 {
    radius_card()
}

/// Inner radius for rows, buttons and chips: the control step.
pub fn radius_sm() -> f32 {
    p().radius_sm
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
    p().tab
}

/// Dock body padding.
pub fn pad() -> f32 {
    p().pad
}

/// Gap between cards, rows and controls.
pub fn gap() -> f32 {
    SPACE_S
}

/// Header labels are SHOUTED only in the Broadcast style.
pub fn uppercase_headers() -> bool {
    p().shell == Shell::Broadcast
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

/// Alpha of the Glass control film. The Glass shells stack translucent white
/// over the panel rather than an opaque surface, so "lift" is more film.
const GLASS_FILM: f32 = 13.0;

/// The fill of a control at rest: the opaque raised surface on the flat shells,
/// the concept's white film on Glass.
pub fn control_fill() -> Color32 {
    if glassy() {
        Color32::from_rgba_unmultiplied(255, 255, 255, GLASS_FILM as u8)
    } else {
        surface()
    }
}

/// `pct` of lift above the control fill: more white on the flat shells, more
/// film on Glass (where the fill is translucent white and "darker" means less
/// of it).
fn lift_fill(fill: Color32, pct: f32) -> Color32 {
    if glassy() {
        let a = GLASS_FILM + 120.0 * pct;
        Color32::from_rgba_unmultiplied(255, 255, 255, a.round() as u8)
    } else {
        fill.lerp_to_gamma(Color32::WHITE, pct)
    }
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
    if glassy() || high_contrast() {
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
    pub fn blue() -> Color32 {
        rgb(0x7fa8ff)
    }
    pub fn cyan() -> Color32 {
        rgb(0x33cbe8)
    }
    pub fn teal() -> Color32 {
        rgb(0x4fd6c4)
    }
    pub fn violet() -> Color32 {
        rgb(0xb592ff)
    }
    pub fn pink() -> Color32 {
        rgb(0xff7a96)
    }
    pub fn amber() -> Color32 {
        rgb(0xf7b955)
    }
    pub fn green() -> Color32 {
        rgb(0x46d992)
    }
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
    // The Ferrous style marks a selection by its fill alone; high contrast needs the rail as well.
    if p().shell == Shell::Graphite && !high_contrast() {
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

/// A section heading as this style writes it: as given, or in capitals in Broadcast.
pub fn header_case(name: &str) -> String {
    if uppercase_headers() {
        name.to_uppercase()
    } else {
        name.to_string()
    }
}

/// Small section label (micro, faint) used above groups of settings and rows.
pub fn label(ui: &mut egui::Ui, name: &str) {
    // Broadcast labels read white on near-black; the other styles use the
    // faint tertiary ink from the concept's `.label` rule.
    let color = if uppercase_headers() { text() } else { faint() };
    ui.label(
        egui::RichText::new(header_case(name))
            .font(font_ui(TYPE_MICRO))
            .color(color),
    );
}

pub fn live() -> Color32 {
    rgb(0xff5347)
}
pub fn rec() -> Color32 {
    rgb(0xff5347)
}
pub fn ok() -> Color32 {
    rgb(0x46d992)
}
pub fn warn() -> Color32 {
    rgb(0xf7c95a)
}

// The mixer meter's traffic-light ramp. These are *fills*, never text: the Qt shell's
// `mockGood`/`mockWarn`/`mockLive` (`ui-qt/Theme.qml:510-512`), the mockup-exact vibrance colours.
// They deliberately sit outside the status set above (`ok`/`warn`/`live` stay put, they are ink on
// chrome); a meter reads as one palette with the Qt app, and its zones are also distinguishable by
// position and by the hold tick, so colour is never the only cue.
pub fn meter_good() -> Color32 {
    rgb(0x37e0a0)
}
pub fn meter_warn() -> Color32 {
    rgb(0xffc04d)
}
pub fn meter_bad() -> Color32 {
    rgb(0xff4d6d)
}

/// The peak-hold tick on a meter. A dark line, not white: white over the bright green/amber fill
/// measured 1.4–1.5:1 and over red 2.4:1, below the 3:1 UI floor. 92 % black measures 4.2:1 on red
/// and > 5:1 on green/amber, so one token works on all three zones.
pub fn peak_hold_tick() -> Color32 {
    Color32::from_black_alpha(235)
}

/// Fill for the window chrome (top bar, status bar, dock area): a 2-3% white
/// film on Glass, solid on the flat shells.
pub fn chrome() -> Color32 {
    if glassy() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 7)
    } else if p().shell == Shell::Graphite {
        // One continuous surface: the bars, the docks and the gaps between them are the same
        // panel, divided by hairlines. Only the picture area is darker.
        panel()
    } else {
        bg()
    }
}

/// The body fill of a dock or card. On Glass it is the concept's white film
/// (`rgba(255,255,255,.055 -> .018)`) rather than an opaque violet panel; on
/// Solid and the flat shells it is the ordinary panel colour.
pub fn panel_fill() -> Color32 {
    if glassy() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 10)
    } else {
        panel()
    }
}

/// A card that is not inside a dock floats over arbitrary content, so it cannot use the docked
/// card's translucent glass fill: at alpha 10 whatever is behind it shows through and the two
/// texts interleave. This is the near-opaque fill egui gives its own windows (0.92), so a floating
/// card reads like a dialog. Docked cards keep [`panel_fill`] and the blob backdrop.
fn floating_fill() -> Color32 {
    if glassy() {
        glass_alpha(panel(), 0.92)
    } else {
        panel()
    }
}

/// A quiet wash of `c` at strength `a`, for a badge's background. Glass themes make it see-through;
/// flat ones mix it into the panel colour, so ink in `c`'s own hue still reads on top of it.
pub fn tint(c: Color32, a: f32) -> Color32 {
    if glassy() {
        c.gamma_multiply(a)
    } else {
        panel().lerp_to_gamma(c, a)
    }
}

fn glass_alpha(c: Color32, a: f32) -> Color32 {
    if glassy() {
        c.gamma_multiply(a)
    } else {
        c
    }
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

pub fn apply(ctx: &egui::Context) {
    crate::fonts::install(ctx);
    ctx.set_theme(egui::Theme::Dark);

    let mut v = Visuals::dark();
    let r = radius_control() as u8;
    v.panel_fill = glass_alpha(panel(), 0.5);
    // Menus and dialogs sit above the panels, so they are a step lighter.
    v.window_fill = if glassy() {
        glass_alpha(panel(), 0.92)
    } else {
        panel().lerp_to_gamma(surface(), 0.7)
    };
    v.extreme_bg_color = glass_alpha(bg(), 0.7);
    v.faint_bg_color = glass_alpha(surface(), 0.6);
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

        // One type ramp for the whole app: 12 / 14 / 15 / 18, integers only.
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

/// Paints the selected style's backdrop behind everything: nothing for Graphite
/// and Broadcast (their panels are opaque), soft static glows for Studio Glass.
///
/// Call first each frame. Nothing moves, so the window stops asking to repaint
/// itself - the old animated backdrops were a constant GPU cost while the app
/// was sitting idle behind a game.
pub fn paint_backdrop(ctx: &egui::Context) {
    let t = p();
    if !glassy() {
        return;
    }
    let area = ctx.content_rect();
    let paint = ctx.layer_painter(egui::LayerId::background());
    paint.rect_filled(area, 0.0, t.bg);
    let scale = area.width().max(area.height());
    let strength = if full_glass() { 1.0 } else { 0.6 };
    for b in t.blobs {
        let c = rgb(b.3);
        let centre = egui::pos2(
            area.left() + b.0 * area.width(),
            area.top() + b.1 * area.height(),
        );
        let radius = b.2 * scale;
        let mut mesh = egui::Mesh::default();
        let a = (f32::from(b.4) * strength).min(255.0);
        let col = |alpha: f32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha as u8);
        mesh.colored_vertex(centre, col(a));
        // Three stops (core -> shoulder -> edge) keep the glow diffuse instead of
        // a bright hotspot with a hard falloff. No `N` vertex at the edge is
        // visible: it is fully transparent.
        const N: usize = 40;
        for (r_frac, alpha) in [(0.35, a * 0.55), (0.68, a * 0.20), (1.0, 0.0)] {
            for i in 0..N {
                let ang = i as f32 / N as f32 * std::f32::consts::TAU;
                mesh.colored_vertex(
                    centre + egui::vec2(ang.cos(), ang.sin()) * radius * r_frac,
                    col(alpha),
                );
            }
        }
        let n = N as u32;
        // Fan from the core to the first ring.
        for i in 0..n {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
        }
        // Quad strips between the successive falloff rings.
        for ring in 0..2u32 {
            let inner = 1 + ring * n;
            let outer = inner + n;
            for i in 0..n {
                let next = (i + 1) % n;
                let (a1, a2) = (inner + i, inner + next);
                let (b1, b2) = (outer + i, outer + next);
                mesh.add_triangle(a1, a2, b2);
                mesh.add_triangle(a1, b2, b1);
            }
        }
        paint.add(egui::Shape::mesh(mesh));
    }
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

pub fn is_in_dock() -> bool {
    IN_DOCK.with(|c| c.get())
}

/// Card-like frame used for the dock sections.
pub fn card() -> Card {
    if is_in_dock() {
        return Card(egui::Frame::new());
    }
    Card(
        egui::Frame::new()
            .fill(floating_fill())
            .stroke(Stroke::new(1.0, line_soft()))
            .corner_radius(CornerRadius::same(radius() as u8))
            .inner_margin(egui::Margin::same(pad() as i8)),
    )
}

/// A [`egui::Frame`] that, on glass themes, adds the light sheen and bright
/// top-left edge afterwards.
pub struct Card(egui::Frame);

impl Card {
    pub fn show<R>(
        self,
        ui: &mut egui::Ui,
        f: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R> {
        let r = self.0.show(ui, f);
        if full_glass() {
            // Inside a dock the tab body already supplies the film: a second glass wash on the
            // card would paint a full-surface gradient over a dock whose content is one row,
            // which reads as a panel with content. The dock background is the one surface
            // there; the card's sheen belongs to the non-dock (floating) form.
            if !is_in_dock() {
                glass_body(ui.painter(), r.response.rect, radius());
                sheen(ui.painter(), r.response.rect, radius());
            }
        }
        r
    }
}

/// The top-to-bottom white film of a glass body. It is deliberately subtle: it
/// sits on top of the flat [`panel_fill`] applied to the same rect, so calling
/// it once in the dock body painter is enough. No-op on the flat shells.
pub fn glass_body(painter: &egui::Painter, rect: egui::Rect, radius: f32) {
    if !glassy() {
        return;
    }
    let top = Color32::from_rgba_unmultiplied(255, 255, 255, 6);
    let bottom = Color32::TRANSPARENT;
    let height = rect.height().max(1.0);
    rounded_gradient(painter, rect, radius, |p| {
        top.lerp_to_gamma(bottom, ((p.y - rect.top()) / height).clamp(0.0, 1.0))
    });
    // A hairline of light along the top, and a fainter one down the left: the
    // same read as `sheen`, without the diagonal wash.
    let r = radius.min(rect.height() / 2.0).min(rect.width() / 2.0);
    let edge = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
    painter.line_segment(
        [
            rect.left_top() + egui::vec2(r, 0.5),
            rect.right_top() + egui::vec2(-r, 0.5),
        ],
        Stroke::new(1.0, edge),
    );
    painter.line_segment(
        [
            rect.left_top() + egui::vec2(0.5, r),
            rect.left_bottom() + egui::vec2(0.5, -r),
        ],
        Stroke::new(1.0, edge.gamma_multiply(0.5)),
    );
}

/// Light falling across a glass panel from the top-left, with a subtle edge.
pub fn sheen(paint: &egui::Painter, rect: egui::Rect, radius: f32) {
    let hi = Color32::from_rgba_unmultiplied(255, 255, 255, 8);
    let lo = Color32::TRANSPARENT;
    let mut m = egui::Mesh::default();
    let inner = rect.shrink(radius * 0.5);
    for (pt, c) in [
        (inner.left_top(), hi),
        (inner.right_top(), lo),
        (inner.right_bottom(), lo),
        (inner.left_bottom(), lo),
    ] {
        m.colored_vertex(pt, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    paint.add(egui::Shape::mesh(m));

    // White, not accent-tinted: the concept's top-left edge is a reflection,
    // not another piece of state.
    let edge = Color32::from_rgba_unmultiplied(255, 255, 255, 16);
    paint.line_segment(
        [
            rect.left_top() + egui::vec2(radius, 0.5),
            rect.right_top() + egui::vec2(-radius, 0.5),
        ],
        Stroke::new(1.0, edge),
    );
    paint.line_segment(
        [
            rect.left_top() + egui::vec2(0.5, radius),
            rect.left_bottom() + egui::vec2(0.5, -radius),
        ],
        Stroke::new(1.0, edge.gamma_multiply(0.5)),
    );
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
    if glassy() || high_contrast() {
        return bg();
    }
    panel().lerp_to_gamma(surface(), 0.62)
}

/// The dark well a meter, track or switch is cut into.
pub fn well() -> Color32 {
    if glassy() || high_contrast() {
        return bg();
    }
    bg().lerp_to_gamma(panel(), 0.18)
}

/// Applies the chosen style when it changes. Cheap enough to call every frame.
pub fn sync(ctx: &egui::Context, id: &str, glass: u8, motion: u8) {
    static LAST: std::sync::Mutex<Option<(String, u8, u8)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last
        .as_ref()
        .is_some_and(|(i, g, m)| i == id && *g == glass && *m == motion)
    {
        return;
    }
    set(id, glass, motion);
    apply(ctx);
    ctx.request_repaint();
    *last = Some((id.to_string(), glass, motion));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every style keeps the same proportions: controls rounder than nothing and tighter than
    /// cards, one dock padding, and headers tall enough for their tools.
    #[test]
    fn the_geometry_scale_holds_in_every_style() {
        for p in PALETTES {
            assert!(p.radius_sm < p.radius, "{} control radius", p.id);
            assert!((34.0..=40.0).contains(&p.tab), "{} tab height", p.id);
            assert_eq!(p.pad, 12.0, "{} dock padding", p.id);
        }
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
