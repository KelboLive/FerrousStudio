use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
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
    pub accent: Color32,
    pub accent2: Color32,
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
        accent: rgb(0x6aa7ff),
        accent2: rgb(0xa78bfa),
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
        border: rgb(0x463a6b),
        text: rgb(0xf1ecff),
        muted: rgb(0xb4a7d1),
        accent: rgb(0xc084fc),
        accent2: rgb(0x5eead4),
        blobs: &[
            Blob(0.10, -0.05, 0.55, 0x8b5cf6, 155),
            Blob(0.95, 0.05, 0.45, 0x2dd4bf, 95),
            Blob(0.70, 1.10, 0.62, 0xec4899, 85),
        ],
        radius: 16.0,
        radius_sm: 11.0,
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
        accent: rgb(0xff3b30),
        accent2: rgb(0xff8a3d),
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
    let changed = CONTRAST.swap(contrast, Ordering::Relaxed) != contrast
        || CALM.swap(calm, Ordering::Relaxed) != calm;
    if changed {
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

/// The index for a saved id. The old theme names are mapped to the closest of
/// the three new styles, so upgrading does not silently reshuffle someone's look.
fn index_of(id: &str) -> usize {
    if let Some(i) = PALETTES.iter().position(|t| t.id == id) {
        return i;
    }
    match id {
        "amoled" | "bloodmoon" => 2,
        "ember" | "thunderhead" | "vapor" | "synthwave" | "" => 0,
        _ => 1,
    }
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
    8.0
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

/// Small section label (10 pt, uppercase, muted) used above groups of settings
/// and rows. Uppercase in every style: it is what separates sections.
pub fn label(ui: &mut egui::Ui, name: &str) {
    // Broadcast labels read white on near-black; the other styles keep them muted.
    let color = if uppercase_headers() { text() } else { muted() };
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

/// Fill for the window chrome (top bar, status bar, dock area): solid, or
/// clear so the backdrop shows through.
pub fn chrome() -> Color32 {
    if glassy() {
        Color32::TRANSPARENT
    } else {
        bg()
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
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
    // Text used to inherit egui's grey; making it explicit is most of the
    // "no more bland grey text" change.
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text());
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, text());
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, text().lerp_to_gamma(Color32::WHITE, 0.12));
    v.widgets.active.fg_stroke = Stroke::new(1.0, text());
    v.widgets.open.fg_stroke = Stroke::new(1.0, text());
    v.widgets.inactive.weak_bg_fill = glass_alpha(surface(), 0.8);
    v.widgets.inactive.bg_fill = glass_alpha(surface(), 0.8);
    v.widgets.hovered.weak_bg_fill = surface().lerp_to_gamma(Color32::WHITE, 0.08);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, accent().linear_multiply(0.6));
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
        let a = (f32::from(b.4) * 1.5 * strength).min(255.0);
        let col = |alpha: f32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha as u8);
        mesh.colored_vertex(centre, col(a));
        // Two rings give a soft shoulder: bright core, long gentle falloff.
        const N: usize = 40;
        for (r_frac, alpha) in [(0.45, a * 0.5), (1.0, 0.0)] {
            for i in 0..N {
                let ang = i as f32 / N as f32 * std::f32::consts::TAU;
                mesh.colored_vertex(
                    centre + egui::vec2(ang.cos(), ang.sin()) * radius * r_frac,
                    col(alpha),
                );
            }
        }
        let n = N as u32;
        for i in 0..n {
            let (a1, a2) = (1 + i, 1 + (i + 1) % n);
            mesh.add_triangle(0, a1, a2);
            mesh.add_triangle(a1, a2, a2 + n);
            mesh.add_triangle(a1, a2 + n, a1 + n);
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
            .fill(glass_alpha(surface(), 0.6))
            .stroke(Stroke::new(
                1.0,
                if glassy() {
                    border().lerp_to_gamma(Color32::WHITE, 0.22)
                } else {
                    border()
                },
            ))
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
        if full_glass() && !is_in_dock() {
            sheen(ui.painter(), r.response.rect, radius());
        }
        r
    }
}

/// Light falling across a glass panel from the top-left, with a bright edge.
pub fn sheen(paint: &egui::Painter, rect: egui::Rect, radius: f32) {
    let hi = Color32::from_rgba_unmultiplied(255, 255, 255, 20);
    let lo = Color32::from_rgba_unmultiplied(255, 255, 255, 0);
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
    let edge = accent()
        .lerp_to_gamma(Color32::WHITE, 0.6)
        .gamma_multiply(0.55);
    paint.line_segment(
        [
            rect.left_top() + egui::vec2(radius, 0.5),
            rect.right_top() + egui::vec2(-radius * 2.0, 0.5),
        ],
        Stroke::new(1.0, edge),
    );
    paint.line_segment(
        [
            rect.left_top() + egui::vec2(0.5, radius),
            rect.left_bottom() + egui::vec2(0.5, -radius * 2.0),
        ],
        Stroke::new(1.0, edge.gamma_multiply(0.6)),
    );
}

/// A rounded rectangle filled with a left-to-right gradient.
pub fn gradient_rect(
    paint: &egui::Painter,
    rect: egui::Rect,
    c1: Color32,
    c2: Color32,
    radius: f32,
) {
    let r = radius.min(rect.height() / 2.0).min(rect.width() / 2.0);
    let mut pts: Vec<egui::Pos2> = Vec::new();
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
    for (c, start) in corners {
        for i in 0..=8 {
            let a = start + i as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
            pts.push(c + egui::vec2(a.cos(), a.sin()) * r);
        }
    }
    let mut m = egui::Mesh::default();
    let centre = rect.center();
    let col = |x: f32| c1.lerp_to_gamma(c2, ((x - rect.left()) / rect.width()).clamp(0.0, 1.0));
    m.colored_vertex(centre, col(centre.x));
    for p in &pts {
        m.colored_vertex(*p, col(p.x));
    }
    let n = pts.len() as u32;
    for i in 1..=n {
        m.add_triangle(0, i, if i == n { 1 } else { i + 1 });
    }
    paint.add(egui::Shape::mesh(m));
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
