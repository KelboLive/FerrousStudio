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

/// The three interface styles. Every dock shares one shell; only the palette,
/// corner radii and header weight change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shell {
    /// Neutral greys, crisp hairlines, blue accent (default).
    Graphite,
    /// Translucent panels over a static violet/teal glow.
    Glass,
    /// Near-black console with a red tally light and tighter corners.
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
    /// Dock and control geometry, in points.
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
        name: "Graphite",
        tagline: "neutral, crisp and quiet",
        shell: Shell::Graphite,
        bg: rgb(0x08090c),
        panel: rgb(0x101318),
        surface: rgb(0x191e26),
        border: rgb(0x242b36),
        text: rgb(0xe9edf4),
        muted: rgb(0x8b95a7),
        // AA (4.5:1) against surface #191e26 after the a11y audit: #5d6879 was 2.97:1.
        faint: rgb(0x7c89a0),
        accent: rgb(0x6aa7ff),
        accent2: rgb(0xa78bfa),
        on_accent: rgb(0x07101f),
        blobs: &[],
        radius: 12.0,
        radius_sm: 8.0,
        tab: 34.0,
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
        radius: 16.0,
        radius_sm: 11.0,
        tab: 36.0,
        pad: 9.0,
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
        radius: 6.0,
        radius_sm: 4.0,
        tab: 34.0,
        pad: 10.0,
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
// One set of geometry and type tokens shared by every dock. Widgets and docks
// ask for these instead of hardcoding radii and sizes, which is what keeps the
// three shells consistent (and lets Broadcast be tighter than Glass).

/// Outer corner radius for docks, cards and panels.
pub fn radius() -> f32 {
    p().radius
}

/// Inner radius for rows, buttons and chips.
pub fn radius_sm() -> f32 {
    p().radius_sm
}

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
    if p().shell == Shell::Glass {
        9.0
    } else {
        8.0
    }
}

/// Header labels are SHOUTED only in the Broadcast style.
pub fn uppercase_headers() -> bool {
    p().shell == Shell::Broadcast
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

/// Small section label (10 pt, uppercase, faint) used above groups of settings
/// and rows. Uppercase in every style: it is what separates sections.
pub fn label(ui: &mut egui::Ui, name: &str) {
    // Broadcast labels read white on near-black; the other styles use the
    // faint tertiary ink from the concept's `.label` rule.
    let color = if uppercase_headers() { text() } else { faint() };
    ui.label(
        egui::RichText::new(name.to_uppercase())
            .font(font_ui(10.0))
            .color(color),
    );
}

pub fn live() -> Color32 {
    rgb(0xe5484d)
}
pub fn rec() -> Color32 {
    rgb(0xe5484d)
}
pub fn ok() -> Color32 {
    rgb(0x46c97a)
}
pub fn warn() -> Color32 {
    rgb(0xf2c04a)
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

/// `c` made see-through on glass themes (opaque on flat ones).
pub fn tint(c: Color32, a: f32) -> Color32 {
    glass_alpha(c, a)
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
    let r = radius_sm() as u8;
    v.panel_fill = glass_alpha(panel(), 0.5);
    v.window_fill = glass_alpha(panel(), 0.92);
    v.extreme_bg_color = glass_alpha(bg(), 0.7);
    v.faint_bg_color = glass_alpha(surface(), 0.6);
    v.override_text_color = Some(text());
    v.window_stroke = Stroke::new(
        1.0,
        if glassy() {
            border().lerp_to_gamma(Color32::WHITE, 0.25)
        } else {
            border()
        },
    );
    v.window_corner_radius = CornerRadius::same(r + 4);
    v.menu_corner_radius = CornerRadius::same(r);

    // A soft shadow under floating windows and menus: on flat dark surfaces it is
    // what tells a layer apart from the panel behind it without adding borders.
    let shadow = |blur: u8| egui::epaint::Shadow {
        offset: [0, 10],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(if high_contrast() { 200 } else { 110 }),
    };
    v.window_shadow = shadow(40);
    v.popup_shadow = shadow(24);

    v.selection.bg_fill = accent().linear_multiply(if high_contrast() { 0.8 } else { 0.35 });
    // The keyboard focus ring: thick enough to follow with the eye.
    v.selection.stroke = Stroke::new(if high_contrast() { 3.0 } else { 2.0 }, accent());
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
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, line_soft());
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, text());
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, text().lerp_to_gamma(Color32::WHITE, 0.12));
    v.widgets.active.fg_stroke = Stroke::new(1.0, text());
    v.widgets.open.fg_stroke = Stroke::new(1.0, text());
    v.widgets.inactive.weak_bg_fill = glass_alpha(surface(), 0.8);
    v.widgets.inactive.bg_fill = glass_alpha(surface(), 0.8);
    v.widgets.hovered.weak_bg_fill = surface().lerp_to_gamma(Color32::WHITE, 0.08);
    // Hover brightens the hairline instead of drawing the accent: accent is
    // reserved for focus, selection and the primary action.
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, line_soft().lerp_to_gamma(Color32::WHITE, 0.14));
    v.widgets.active.weak_bg_fill = surface().lerp_to_gamma(Color32::WHITE, 0.14);
    // egui paints a focused widget with the "active" visuals, so this stroke is the keyboard focus
    // ring (and a slightly stronger outline while the mouse is held down). Without it, Tab moves
    // between controls with almost nothing to see.
    v.widgets.active.bg_stroke = Stroke::new(if high_contrast() { 3.0 } else { 2.0 }, accent());
    ctx.set_visuals_of(egui::Theme::Dark, v);

    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(gap(), 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 6.0);
        s.spacing.interact_size = egui::vec2(28.0, 28.0);
        s.spacing.indent = 16.0;
        s.spacing.slider_width = 130.0;
        s.animation_time = if calm() { 0.0 } else { 0.12 };

        // One type scale for the whole app. Text below 10 pt is gone, and the
        // system face replaces egui's thin default.
        s.text_styles.clear();
        for (style, font) in [
            (egui::TextStyle::Small, font_ui(10.5)),
            (egui::TextStyle::Body, font_ui(12.5)),
            (egui::TextStyle::Button, font_ui(12.5)),
            (egui::TextStyle::Heading, font_display(16.0)),
            (egui::TextStyle::Monospace, font_mono(12.0)),
            (egui::TextStyle::Name("display".into()), font_display(26.0)),
            (egui::TextStyle::Name("caption".into()), font_ui(10.5)),
            (egui::TextStyle::Name("dock".into()), font_ui(10.0)),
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
            .fill(panel_fill())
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
            // Inside a dock the tab body already supplies the film; adding a
            // second one would wash the content. The sheen still draws, which
            // is what ties the cards to the glass shell.
            if !is_in_dock() {
                glass_body(ui.painter(), r.response.rect, radius());
            }
            sheen(ui.painter(), r.response.rect, radius());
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

/// A convex rounded rect filled by a colour function. One fan from the centre
/// to the perimeter: the same mesh cost as a single `rect_filled`.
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
    let mut n = 0u32;
    for (c, start) in corners {
        for i in 0..=8 {
            let a = start + i as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
            let p = c + egui::vec2(a.cos(), a.sin()) * r;
            m.colored_vertex(p, color(p));
            n += 1;
        }
    }
    for i in 1..=n {
        m.add_triangle(0, i, if i == n { 1 } else { i + 1 });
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

/// A rounded rectangle filled with a linear gradient at `angle`, in the CSS
/// convention (0 points up, 90 right, 135 down-right). Primary buttons use 135
/// to match the concept's `linear-gradient(135deg, accent, accent2)`.
pub fn gradient_rect_angled(
    paint: &egui::Painter,
    rect: egui::Rect,
    c1: Color32,
    c2: Color32,
    radius: f32,
    angle: f32,
) {
    let rad = angle.to_radians();
    let dir = egui::vec2(rad.sin(), -rad.cos());
    let span = (dir.x * rect.width() + dir.y * rect.height()).max(1.0);
    rounded_gradient(paint, rect, radius, |p| {
        let t = (0.5 + (p - rect.center()).dot(dir) / span).clamp(0.0, 1.0);
        c1.lerp_to_gamma(c2, t)
    });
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
