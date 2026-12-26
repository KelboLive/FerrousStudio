//! The View → Docks menu, the Stats dock and the Performance Monitor dock.
//! The layout itself (drag, snap, float, persist) lives in `layout.rs`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, RichText, Sense, Shape, Stroke, Vec2};
use ferrous_core::UiSettings;
use ferrous_engine::{
    EngineStatus, LinkReceiverQuality, LinkReceiverState, LinkSenderStats, SourcePerf,
};
use ferrous_link::protocol::CodecKind;
use ferrous_link::sender::SenderCodec;
use ferrous_sysmon::Snapshot;

use crate::kit;
pub use crate::layout::Dock;
use crate::layout::{self, Layout, Preset, PRESETS};
use crate::theme;

// ------------------------------------------------------------------ dock metrics
//
// Every geometry and type value here is a token from `docs/archive/UI-POLISH.md` (exported by
// `theme.rs`). The only number that stays local is the readout row: a readout is a compact
// control, so it asks the theme for that height.

mod view;

/// Menus line their items up on a 24 pt rhythm instead of egui's default.
fn menu_rhythm(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.y = theme::control_height_compact();
    ui.spacing_mut().item_spacing.y = 2.0;
}

/// The View → Docks menu: show/hide and float every dock, lock the layout,
/// choose snap guides, apply a preset, save and recall named layouts.
/// "Enable preview" and its frame-rate cap (View menu and the preview's
/// right-click menu).
pub fn preview_menu(ui: &mut egui::Ui, settings: &mut UiSettings) {
    menu_rhythm(ui);
    kit::menu_group(ui, |ui| preview_choices(ui, settings));
}

fn preview_choices(ui: &mut egui::Ui, settings: &mut UiSettings) {
    ui.checkbox(
        &mut settings.preview_enabled,
        RichText::new("Enable preview").color(theme::text()),
    )
    .on_hover_text("Turn off to save the CPU/GPU used to draw the preview. Streaming and recording are unaffected.");
    ui.add_enabled_ui(settings.preview_enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Preview rate").color(theme::muted()));
            for (fps, label) in [(0, "Match canvas"), (30, "30"), (15, "15")] {
                let tone = if settings.preview_max_fps == fps {
                    theme::text()
                } else {
                    theme::muted()
                };
                ui.selectable_value(&mut settings.preview_max_fps, fps, RichText::new(label).color(tone));
            }
        });
        ui.checkbox(
            &mut settings.preview_slow_when_inactive,
            RichText::new("Slow the preview to 30 fps while another window is in front")
                .color(theme::text()),
        )
        .on_hover_text("Saves GPU and CPU for your game while Ferrous is behind it. Streaming and recordings are unaffected.");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Vertical preview detail").color(theme::muted()));
            for (level, label) in [(0u8, "Full"), (1, "Half"), (2, "Quarter")] {
                let tone = if settings.vertical_preview_detail == level {
                    theme::text()
                } else {
                    theme::muted()
                };
                ui.selectable_value(&mut settings.vertical_preview_detail, level, RichText::new(label).color(tone));
            }
        })
        .response
        .on_hover_text("How sharp the vertical preview is drawn. Half or Quarter costs less and looks softer. Your stream and recordings stay full quality.");
    });
}

/// Returns true when "Custom Browser Docks…" was chosen.
pub fn view_menu(
    ui: &mut egui::Ui,
    l: &mut Layout,
    settings: &mut UiSettings,
    new_name: &mut String,
) -> bool {
    ui.set_width(436.0);
    menu_rhythm(ui);
    let custom: Vec<(layout::Dock, String)> = settings
        .custom_docks
        .iter()
        .map(|c| (layout::Dock::Custom(c.id), c.name.clone()))
        .collect();
    let all: Vec<(layout::Dock, String)> = layout::ALL
        .iter()
        .map(|d| (*d, d.title().to_string()))
        .chain(custom)
        .collect();
    let gap = 6.0;
    let size = Vec2::new((ui.available_width() - gap) / 2.0, 38.0);
    for pair in all.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (d, title) in pair {
                dock_card(ui, l, *d, title, size);
            }
        });
        ui.add_space(gap - 2.0);
    }
    ui.separator();
    let entry = |icon: crate::icons::Icon, text: &str| format!("{}  {text}", icon.glyph());
    let edit_custom = ui
        .button(entry(crate::icons::Icon::Browser, "Custom browser docks…"))
        .on_hover_text("Add docks that show a web page: chat, alerts, activity feeds")
        .clicked();
    if edit_custom {
        ui.close();
    }
    ui.menu_button(entry(crate::icons::Icon::Grid, "Layout presets"), |ui| {
        for p in PRESETS {
            if ui.button(p.label()).clicked() {
                *l = Layout::from_preset(p);
                settings.tall_layout = Some(p == Preset::Tall);
                ui.close();
            }
        }
    });
    kit::form_menu(ui, entry(crate::icons::Icon::Save, "Saved layouts"), |ui| {
        ui.set_width(300.0);
        if settings.saved_layouts.is_empty() {
            ui.label(RichText::new("No saved layouts yet").color(theme::muted()));
        }
        let mut remove = None;
        for (name, data) in &settings.saved_layouts {
            ui.horizontal(|ui| {
                let w = ui.available_width() - kit::FIELD_H - ui.spacing().item_spacing.x;
                let open = egui::Button::new(name)
                    .min_size(Vec2::new(w, kit::FIELD_H))
                    .truncate();
                if ui
                    .scope(|ui| {
                        ui.set_max_width(w);
                        ui.add(open)
                    })
                    .inner
                    .on_hover_text("Use this layout")
                    .clicked()
                {
                    if let Some(tree) = layout::parse(data) {
                        l.tree = tree;
                        l.ensure_preview();
                    }
                    ui.close();
                }
                if kit::icon_button(ui, crate::icons::Icon::Trash, "Delete this layout").clicked() {
                    remove = Some(name.clone());
                }
            });
        }
        if let Some(n) = remove {
            settings.saved_layouts.remove(&n);
        }
        ui.separator();
        if kit::name_row(ui, new_name, "Layout name", "Save current") {
            settings
                .saved_layouts
                .insert(new_name.trim().to_string(), layout::serialize(&l.tree));
            new_name.clear();
        }
    });
    let reset = entry(crate::icons::Icon::Undo, "Reset to default layout");
    if ui.button(reset).clicked() {
        *l = Layout::from_preset(Preset::Ferrous);
        settings.lock_layout = false;
        ui.close();
    }
    ui.separator();
    kit::menu_group(ui, |ui| {
        kit::switch(ui, &mut settings.lock_layout, "Lock docks in place");
    });
    edit_custom
}

/// The icon and colour a dock has in the menu.
fn dock_look(d: Dock) -> (crate::icons::Icon, Color32) {
    use crate::icons::Icon;
    use theme::hue;
    match d {
        Dock::Preview => (Icon::Display, hue::cyan()),
        Dock::Vertical => (Icon::Phone, hue::pink()),
        Dock::Scenes => (Icon::Scene, hue::green()),
        Dock::Sources => (Icon::Layers, hue::blue()),
        Dock::Controls => (Icon::Record, theme::rec()),
        Dock::Mixer => (Icon::Faders, hue::cyan()),
        Dock::Transitions => (Icon::Fade, hue::violet()),
        Dock::Properties => (Icon::Sliders, hue::amber()),
        Dock::Stats => (Icon::Chart, hue::green()),
        Dock::Performance => (Icon::Gauge, hue::teal()),
        Dock::TikTok => (Icon::Broadcast, hue::pink()),
        Dock::TikTokChat => (Icon::Chat, hue::pink()),
        Dock::Soundboard => (Icon::Music, hue::amber()),
        Dock::Custom(_) => (Icon::Browser, hue::teal()),
    }
}

/// A dock in the menu: lit in its colour while it is shown, a click shows or hides it. While it is
/// shown, the button at its right takes it out into a window of its own and back.
fn dock_card(ui: &mut egui::Ui, l: &mut Layout, d: Dock, title: &str, size: Vec2) {
    use crate::icons::{self, Icon};
    let open = l.is_open(d);
    // Showing one is always possible; hiding only if `can_close` (a canvas needs the other open).
    let free = !open || l.can_close(d);
    let floating = open && l.is_floating(d);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let out =
        egui::Rect::from_center_size(Pos2::new(r.right() - 20.0, r.center().y), Vec2::splat(26.0));
    let pop = open.then(|| ui.interact(out, resp.id.with("pop"), Sense::click()));
    let on_pop = pop.as_ref().is_some_and(|p| p.hovered());
    let (icon, hue) = dock_look(d);
    let p = ui.painter();
    let base = if open {
        theme::surface().lerp_to_gamma(hue, 0.07)
    } else {
        theme::control_fill().gamma_multiply(0.55)
    };
    let lit = resp.hovered() && free && !on_pop;
    let fill = if lit {
        base.lerp_to_gamma(Color32::WHITE, 0.06)
    } else {
        base
    };
    let radius = theme::radius_control();
    p.rect_filled(r, radius, fill);
    let edge = if resp.has_focus() {
        theme::focus_ring()
    } else if open {
        Stroke::new(1.0, hue.gamma_multiply(0.24))
    } else {
        Stroke::NONE
    };
    p.rect_stroke(r, radius, edge, egui::StrokeKind::Inside);
    let tile =
        egui::Rect::from_center_size(Pos2::new(r.left() + 20.0, r.center().y), Vec2::splat(26.0));
    icons::wash_tile(p, tile, icon, if open { hue } else { theme::faint() });
    let from = Pos2::new(tile.right() + 8.0, r.center().y);
    let right = if open { out.left() } else { r.right() };
    kit::one_line(
        p,
        from,
        title,
        theme::font_ui(13.5),
        if open { theme::text() } else { theme::muted() },
        right - from.x - 4.0,
    );
    if let Some(pop) = pop {
        if on_pop {
            p.rect_filled(out, 7.0, theme::hover_fill());
        }
        let ink = match (floating, on_pop) {
            (true, _) => hue,
            (_, true) => theme::text(),
            _ => theme::muted(),
        };
        let side = Icon::External;
        icons::paint(p, out.shrink(5.0), side, ink);
        let tip = if floating {
            "Put it back in the main window"
        } else {
            "Show it in its own window"
        };
        pop.widget_info(|| {
            let name = format!("{title}: {tip}");
            egui::WidgetInfo::labeled(egui::Role::Button, true, name)
        });
        if pop.on_hover_text(tip).clicked() {
            if floating {
                l.dock_back(d);
            } else {
                let at = ui.ctx().content_rect().center() - egui::vec2(170.0, 190.0);
                l.float(d, at);
            }
            return;
        }
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, free, open, title));
    let resp = if free {
        resp
    } else {
        resp.on_hover_text("One canvas always stays open")
    };
    if resp.clicked() && free {
        if open {
            l.close(d);
        } else {
            l.open(d);
        }
    }
}

// ---------------------------------------------------------------- graphs

/// A rolling history drawn as a filled sparkline.
#[derive(Default, Clone)]
pub struct History(VecDeque<f32>);

pub const HISTORY_LEN: usize = 240; // 60 s at 4 Hz

impl History {
    pub fn push(&mut self, v: f32) {
        self.0.push_back(v);
        while self.0.len() > HISTORY_LEN {
            self.0.pop_front();
        }
    }
    pub fn last(&self) -> f32 {
        self.0.back().copied().unwrap_or(0.0)
    }
}

pub fn sparkline(ui: &mut egui::Ui, h: &History, max: f32, col: Color32, size: Vec2) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, theme::radius_control(), theme::well());
    if h.0.len() < 2 {
        return;
    }
    // A quarter of headroom above the recent peak, so a busy line doesn't sit pinned at the top.
    let max = (h.0.iter().cloned().fold(0.0, f32::max) * 1.25)
        .max(max)
        .max(1e-3);
    let n = HISTORY_LEN as f32;
    let start = HISTORY_LEN - h.0.len();
    let pts: Vec<Pos2> =
        h.0.iter()
            .enumerate()
            .map(|(i, v)| {
                Pos2::new(
                    rect.left() + (start + i) as f32 / (n - 1.0) * rect.width(),
                    rect.bottom() - (v / max).clamp(0.0, 1.0) * (rect.height() - 2.0),
                )
            })
            .collect();
    // The soft area under the line, in one mesh: a vertex above and below each sample.
    let floor = rect.bottom() - 0.5;
    let fill = theme::accent().linear_multiply(0.16);
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(pts.len() * 2);
    for pt in &pts {
        mesh.colored_vertex(*pt, fill);
        mesh.colored_vertex(Pos2::new(pt.x, floor), fill);
    }
    for i in 0..pts.len() as u32 - 1 {
        let a = i * 2;
        mesh.add_triangle(a, a + 1, a + 3);
        mesh.add_triangle(a, a + 3, a + 2);
    }
    p.add(Shape::mesh(mesh));
    p.hline(rect.x_range(), floor, Stroke::new(1.0, theme::border()));
    p.add(Shape::line(pts, Stroke::new(1.5, col)));
    resp.on_hover_text(format!(
        "now {:.1} · peak {:.1} (last 60 s)",
        h.last(),
        h.0.iter().cloned().fold(0.0, f32::max)
    ));
}

/// Eases displayed numbers toward their targets so readouts don't jitter.
#[derive(Default)]
pub struct Smooth(HashMap<String, f32>);

impl Smooth {
    pub fn get(&mut self, key: &str, target: f32) -> f32 {
        // A bad reading (NaN/infinite, e.g. a division before the first system sample) must not
        // poison the average for good: show 0 for it and start over from the next good one.
        if !target.is_finite() {
            self.0.remove(key);
            return 0.0;
        }
        // Looked up by &str first: the key is only turned into an owned String the first time it is seen,
        // not on every frame.
        if !self.0.contains_key(key) {
            self.0.insert(key.to_string(), target);
        }
        let v = self.0.get_mut(key).expect("inserted above");
        if !v.is_finite() {
            *v = target;
        }
        *v += (target - *v) * 0.15;
        *v
    }

    /// Forgets values for keys that are no longer shown (sources that were removed), so the map
    /// does not grow with every source ever seen.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.0.retain(|k, _| keep(k));
    }
}

pub(crate) fn fmt_bytes(b: u64) -> String {
    let gb = b as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", b as f64 / 1_048_576.0)
    }
}

// ---------------------------------------------------------------- stats

/// The rate the docks' owned inputs are rebuilt at. Every value they show moves at 1 Hz or slower
/// (the engine's counters and the system sampler), so sampling faster only rebuilds strings and
/// vectors that cannot have changed. The window used to rebuild and repaint at 4 Hz.
pub const INPUT_PERIOD: Duration = Duration::from_secs(1);

/// A sampling clock for a dock's owned input: `due` is true once per period, so a frame that lands
/// in between reuses the cached data instead of calling `engine.link_stats()`/`perf()` again.
#[derive(Default)]
pub struct RefreshGate {
    last: Option<Instant>,
    builds: u64,
}

impl RefreshGate {
    /// Whether this frame should rebuild. The first call is always due.
    pub fn due(&mut self, now: Instant, period: Duration) -> bool {
        if self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= period)
        {
            self.last = Some(now);
            self.builds += 1;
            true
        } else {
            false
        }
    }

    /// How many times the input was rebuilt (the test's counter).
    #[cfg(test)]
    pub fn builds(&self) -> u64 {
        self.builds
    }
}

/// The owned part of the Stats input: the clones the dock used to make on every tick. Rebuilt at
/// [`INPUT_PERIOD`] by the caller and borrowed by [`StatsInput`] in between.
#[derive(Default)]
pub struct StatsData {
    pub channels: Vec<(String, f32, bool)>,
    pub links: Vec<LinkSenderStats>,
    pub receivers: Vec<LinkReceiverQuality>,
    pub destinations: Vec<(String, bool, bool, f32, u64)>,
}

pub struct StatsInput<'a> {
    pub status: &'a EngineStatus,
    pub sys: &'a Snapshot,
    pub destinations: &'a [(String, bool, bool, f32, u64)],
    pub record_kbps_setting: u32,
    pub replay_active: bool,
    pub channels: &'a [(String, f32, bool)],
    pub links: &'a [LinkSenderStats],
    /// Running Link receivers (the sources on this PC): hand-off window, drops, timers.
    pub receivers: &'a [LinkReceiverQuality],
    pub remote_clients: Option<usize>,
    pub fps_target: u32,
    /// `video.gpu_priority`: only then does the scheduling-priority row mean anything.
    pub gpu_priority: bool,
}

const STAT_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Rendering",
        &[
            ("fps", "Frame rate"),
            ("frame_time", "Average frame time"),
            ("max_frame", "Worst frame (1 s)"),
            ("lagged", "Frames missed by rendering"),
            ("renderer", "Compositor"),
            ("gpu_pass", "GPU compositing time"),
        ],
    ),
    (
        "System",
        &[
            ("ember_cpu", "Ferrous Studio CPU"),
            ("ember_mem", "Ferrous Studio memory"),
            ("sys_cpu", "System CPU"),
            ("sys_mem", "System memory"),
            ("gpu", "GPU usage"),
            ("gpu_engines", "Windows GPU counter (diagnostic)"),
            ("vram", "GPU memory (VRAM)"),
        ],
    ),
    (
        "Storage",
        &[
            ("disk_free", "Free space (recordings drive)"),
            ("rec_left", "Recording time left"),
        ],
    ),
    ("Outputs", &[("outputs", "Stream, destinations, recording")]),
    ("Audio", &[("audio_buffers", "Audio buffer per channel")]),
    (
        "Network",
        &[
            ("links", "Ferrous Link outputs"),
            ("remote", "Remote-control clients"),
        ],
    ),
];

/// The units a readout may end in. Only these are set one size smaller: a trailing word that is
/// not a unit (`n/a on this system`) stays body ink instead of turning into a stray caption.
const UNITS: [&str; 10] = [
    " ms", " fps", " Mbps", " kbps", " MB", " GB", " KB", " min", " s", "%",
];

/// A value split at its unit, keeping the space in front of it: `"12.4 ms"` is `("12.4", " ms")`.
fn split_unit(text: &str) -> (&str, Option<&str>) {
    for unit in UNITS {
        if let Some(head) = text.strip_suffix(unit) {
            return (head, Some(unit));
        }
    }
    (text, None)
}

/// Whether a readout starts with a number (or its sign), which is what gets tabular figures.
fn starts_numeric(text: &str) -> bool {
    text.trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '~' | '-' | '+'))
}

/// A readout's value as one label: the number in body ink (tabular figures when it starts with a
/// digit, so the column of values stops jittering), any trailing unit at the micro size in `faint`.
/// One label rather than two so it stays a single right-aligned run and one accessibility node;
/// the string itself is never rewritten, only split.
fn value_widget(text: &str, tone: Color32) -> egui::WidgetText {
    let (number, unit) = split_unit(text);
    let font = if starts_numeric(number) {
        theme::font_display(theme::TYPE_BODY)
    } else {
        theme::font_ui(theme::TYPE_BODY)
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        number,
        0.0,
        egui::TextFormat {
            font_id: font,
            color: tone,
            ..Default::default()
        },
    );
    if let Some(unit) = unit {
        job.append(
            unit,
            0.0,
            egui::TextFormat {
                font_id: theme::font_display(theme::TYPE_BODY),
                color: tone,
                ..Default::default()
            },
        );
    }
    job.into()
}

/// A group heading in the Stats dock: micro, uppercase, muted. One per surface, no rule under it.
fn stat_header(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_display(theme::TYPE_BODY))
                .color(theme::text()),
        )
        .truncate(),
    );
}

/// Height of a readout.
const ROW_H: f32 = 36.0;

/// One readout row: label left, right-hand content right, one hairline under it. The label
/// shrinks (with an ellipsis) before it can push the value out of the dock, and the right-hand
/// block is laid out right-to-left, so every value in a group ends on the same edge.
fn stat_row_with(
    ui: &mut egui::Ui,
    label: &str,
    right: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let top = ui.available_rect_before_wrap();
    let rect = top.with_max_y(top.min.y + ROW_H);
    egui::Sides::new()
        .height(ROW_H)
        .spacing(theme::SPACE_S)
        .shrink_left()
        .truncate()
        .show(
            ui,
            |ui| {
                ui.add(egui::Label::new(
                    RichText::new(label)
                        .font(theme::font_ui(theme::TYPE_BODY))
                        .color(theme::text().lerp_to_gamma(theme::muted(), 0.35)),
                ));
            },
            right,
        );
    // The same hairline every other dock surface uses for a row rule; `border` was a step
    // brighter than the section rules beside it.
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::line_soft()),
    );
    let resp = ui.interact(
        rect,
        ui.id().with((label, ui.next_auto_id())),
        Sense::hover(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, label));
    resp
}

/// The sentence a stat row announces: its label, its value and its note. The value/note carry the
/// state word, so the accessible name is the whole reading rather than just the label.
fn stat_sentence(label: &str, value: &str, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("{label}: {value}, {note}"),
        None => format!("{label}: {value}"),
    }
}

fn stat_row(ui: &mut egui::Ui, label: &str, value: RichText, note: Option<&str>) -> egui::Response {
    let tone = value.color_override().unwrap_or_else(theme::text);
    let text = value.text().to_owned();
    // The row's accessible name is the whole reading, so a screen reader hears the state word the
    // value or note carries (the label alone would drop it).
    let spoken = stat_sentence(label, &text, note);
    let resp = stat_row_with(ui, label, move |ui| {
        ui.add(egui::Label::new(value_widget(&text, tone)).truncate());
        if let Some(n) = note {
            ui.add(
                egui::Label::new(
                    RichText::new(n)
                        .font(theme::font_ui(13.0))
                        .color(theme::muted()),
                )
                .truncate(),
            );
        }
    });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, spoken.clone()));
    resp
}

/// How far a reading is past its thresholds. The colour and this word come from one function, so a
/// tinted value cannot exist without its non-colour cue (colour is never the only cue).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Normal,
    High,
    Over,
}

impl Level {
    /// The level of `v` against `warn` and `bad`, in the same units as both.
    fn of(v: f32, warn: f32, bad: f32) -> Self {
        if v >= bad {
            Self::Over
        } else if v >= warn {
            Self::High
        } else {
            Self::Normal
        }
    }

    /// The word the row shows past a threshold; `None` at normal.
    fn word(self) -> Option<&'static str> {
        match self {
            Self::Normal => None,
            Self::High => Some("high"),
            Self::Over => Some("very high"),
        }
    }

    /// The ink the level is drawn in; `normal` is the reading's own colour.
    fn ink(self, normal: Color32) -> Color32 {
        match self {
            Self::Normal => normal,
            Self::High => theme::warn(),
            Self::Over => theme::live(),
        }
    }
}

/// A caption with its threshold word, e.g. `"40% of one core · high"`. At normal the caption is
/// returned unchanged, so a healthy row reads exactly as it did before.
fn level_caption(caption: &str, level: Level) -> String {
    match level.word() {
        Some(word) if caption.is_empty() => word.to_string(),
        Some(word) => format!("{caption} · {word}"),
        None => caption.to_string(),
    }
}

/// A performance card's headline, e.g. `"12.34 ms total · high"`; normal is unchanged.
fn perf_total_text(total: f32, level: Level) -> String {
    level_caption(&format!("{total:.2} ms total"), level)
}

/// A readout with a level: label left, value and caption right, and the
/// progress meter along the row's bottom hairline. The caption gains the level's word (the colour is
/// never the only cue) and the accessible name carries it too.
fn stat_bar_row(
    ui: &mut egui::Ui,
    label: &str,
    value: String,
    caption: &str,
    frac: f32,
    normal: Color32,
    level: Level,
) -> egui::Response {
    let tone = level.ink(theme::text());
    let text = value;
    let caption = level_caption(caption, level);
    let spoken = stat_sentence(label, &text, Some(&caption));
    let resp = stat_row_with(ui, label, move |ui| {
        ui.add(egui::Label::new(value_widget(&text, tone)).truncate());
        ui.add(
            egui::Label::new(
                RichText::new(&caption)
                    .font(theme::font_ui(13.0))
                    .color(theme::muted()),
            )
            .truncate(),
        );
    });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, spoken.clone()));
    // The bar has a strip of its own under the words, over the row's hairline.
    let (strip, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
    let over = resp.rect.bottom() - 0.5;
    ui.painter()
        .hline(strip.x_range(), over, Stroke::new(1.0, theme::card_fill()));
    let track = egui::Rect::from_min_size(
        Pos2::new(strip.left(), strip.top() - 2.0),
        Vec2::new(strip.width(), 5.0),
    );
    crate::kit::meter(ui.painter(), track, frac, level.ink(normal));
    ui.painter().hline(
        strip.x_range(),
        strip.bottom() - 0.5,
        Stroke::new(1.0, theme::line_soft()),
    );
    resp
}

/// One readout in the Stats dock.
enum Stat {
    /// Label, value, optional note on the right (muted).
    Pair(String, RichText, Option<String>),
    /// Label, value, caption, fill 0..1, the bar's normal colour, and the threshold level (whose
    /// word goes in the caption, so the colour is never the only cue).
    Bar(String, String, String, f32, Color32, Level),
    /// Frames missed by rendering: red when any were.
    Missed(u64),
    Hinted(Box<Stat>, &'static str),
}

impl Stat {
    fn hint(self, text: &'static str) -> Self {
        Stat::Hinted(Box::new(self), text)
    }

    fn show(&self, ui: &mut egui::Ui) {
        match self {
            Stat::Pair(label, value, note) => {
                stat_row(ui, label, value.clone(), note.as_deref());
            }
            Stat::Bar(label, value, caption, frac, color, level) => {
                stat_bar_row(ui, label, value.clone(), caption, *frac, *color, *level);
            }
            Stat::Missed(n) => {
                let tone = if *n > 0 { theme::live() } else { theme::ok() };
                stat_row_with(ui, "Missed frames", |ui| {
                    if *n > 0 {
                        pill(ui, &n.to_string(), tone);
                    } else {
                        ui.add(egui::Label::new(
                            RichText::new("0").font(theme::font_display(theme::TYPE_BODY)).color(tone),
                        ));
                    }
                })
                .on_hover_text("Frames the compositor couldn't finish in time since the start (they repeat the previous frame). Any at all means rendering is falling behind.");
            }
            Stat::Hinted(inner, text) => {
                ui.scope(|ui| inner.show(ui)).response.on_hover_text(*text);
            }
        }
    }
}

/// The GPU/clock/encoders rows: each value states its own problem in words, so the red ink is
/// emphasis rather than the only cue.
fn other_encoders_text(names: &[String]) -> String {
    format!("{} · sharing the encoder", names.join(", "))
}

fn gpu_clock_text(now: u32, max: u32, low: bool) -> String {
    if low {
        format!("{now} of {max} MHz · low clock")
    } else {
        format!("{now} of {max} MHz")
    }
}

fn recording_left_text(secs: f32) -> String {
    let base = format!(
        "~{} h {:02} min",
        (secs / 3600.0) as u32,
        (secs / 60.0) as u32 % 60
    );
    if secs < 1800.0 {
        format!("{base} · low")
    } else {
        base
    }
}

/// The audio-buffer row's level: past the 60 ms the mixer can hold (the old `> 50 ms` threshold,
/// kept exactly so the colour does not change).
fn audio_buffer_level(ms: f32) -> Level {
    if ms > 50.0 {
        Level::High
    } else {
        Level::Normal
    }
}

/// The audio-buffer row's value: the queue depth plus "high" past the 60 ms the mixer can hold.
fn audio_buffer_text(ms: f32) -> String {
    let base = format!("{ms:.0} ms queued");
    match audio_buffer_level(ms).word() {
        Some(word) => format!("{base} · {word}"),
        None => base,
    }
}

/// A status chip: tinted fill, text in the same hue, micro size, the control radius and the 4 pt
/// vertical inset that puts it on the 24 pt row. One chip for every dock: the Stats health line,
/// the Link rows and the Multiview status all draw this.
fn pill(ui: &mut egui::Ui, text: &str, tone: Color32) -> egui::Response {
    let font = if text.chars().all(|c| c.is_ascii_digit()) {
        theme::font_mono(theme::TYPE_MICRO)
    } else {
        theme::font_ui(theme::TYPE_MICRO)
    };
    egui::Frame::new()
        .fill(theme::tint(tone, 0.22))
        .corner_radius(theme::radius_control())
        .inner_margin(egui::Margin::symmetric(
            theme::SPACE_S as i8,
            theme::SPACE_XS as i8,
        ))
        .show(ui, |ui| {
            ui.add(egui::Label::new(
                RichText::new(text)
                    .font(font)
                    .strong()
                    .color(tone.lerp_to_gamma(Color32::WHITE, 0.35)),
            ))
        })
        .inner
}

fn level(v: f32, warn: f32, bad: f32) -> Color32 {
    if v >= bad {
        theme::live()
    } else if v >= warn {
        theme::warn()
    } else {
        theme::text()
    }
}

/// Engine order in the GPU breakdown: the engines people watch first, then anything unknown.
fn gpu_engine_rank(name: &str) -> usize {
    [
        "3D",
        "Copy",
        "VideoEncode",
        "VideoDecode",
        "Compute",
        "VideoProcessing",
    ]
    .iter()
    .position(|e| *e == name)
    .unwrap_or(usize::MAX)
}

/// "VideoEncode" reads better with a space; the other engine names are already plain.
fn gpu_engine_label(name: &str) -> String {
    match name {
        "VideoEncode" => "Video Encode".into(),
        "VideoDecode" => "Video Decode".into(),
        "VideoProcessing" => "Video Processing".into(),
        _ => name.to_string(),
    }
}

/// Ferrous's engine breakdown as one line ("3D 12% · Copy 35% · ..."), in a stable order.
fn gpu_engines_line(engines: &HashMap<String, f32>) -> Option<String> {
    if engines.is_empty() {
        return None;
    }
    let mut list: Vec<(&String, f32)> = engines.iter().map(|(k, v)| (k, *v)).collect();
    list.sort_by(|a, b| {
        gpu_engine_rank(a.0)
            .cmp(&gpu_engine_rank(b.0))
            .then_with(|| a.0.cmp(b.0))
    });
    Some(
        list.iter()
            .map(|(k, v)| format!("{} {v:.0}%", gpu_engine_label(k)))
            .collect::<Vec<_>>()
            .join(" · "),
    )
}

const GPU_ENGINES_HINT: &str = "What Task Manager shows for Ferrous Studio. Windows' own GPU counter is not a reliable measure of this app: it has read 66 % while the whole graphics card was 4 % busy, and has gone above 100 %. Kept for diagnostics only. Use Ferrous GPU work and Graphics card above.";

const GPU_WORK_HINT: &str = "Time the graphics card spent on Ferrous Studio's own work: drawing your scenes, the vertical canvas and this window. It leaves out the video encoder, which is separate hardware with its own row, and the extra pictures of studio mode and multiview.";

const GPU_CARD_HINT: &str = "How busy the whole graphics card is, counting every program on it, as reported by NVIDIA's driver (the same figure nvidia-smi shows). While you play, most of this is your game.";

const GPU_ENCODER_HINT: &str = "How busy the graphics card's video encoder is, counting every program that uses it. It is separate hardware from the part that draws your game.";

/// The share of time a "ms of GPU work per second" figure stands for, in percent.
pub(crate) fn gpu_busy_percent(ms_per_s: f32) -> f32 {
    ms_per_s / 10.0
}

/// A small percentage with enough digits to be a reading rather than "0%".
pub(crate) fn fine_percent(v: f32) -> String {
    if v < 10.0 {
        format!("{v:.1}%")
    } else {
        format!("{v:.0}%")
    }
}

/// The GPU group's rows, in draw order: Ferrous Studio's own work, then the whole card, then the
/// video encoder. Each says whose load it is. A figure that could not be measured says so; Windows'
/// "GPU Engine" counter is never drawn in its place.
fn gpu_rows(busy_ms_per_s: Option<f32>, card: Option<f32>, encoder: Option<f32>) -> Vec<Stat> {
    let missing = |label: &str, why: &str| {
        Stat::Pair(
            label.into(),
            RichText::new("\u{2013}").color(theme::muted()),
            Some(why.into()),
        )
    };
    let mut rows = Vec::with_capacity(3);
    rows.push(
        match busy_ms_per_s {
            Some(ms) => {
                let pct = gpu_busy_percent(ms);
                Stat::Bar(
                    "Ferrous GPU work".into(),
                    fine_percent(pct),
                    format!("{ms:.0} ms a second"),
                    pct / 100.0,
                    theme::ok(),
                    Level::of(pct, 25.0, 50.0),
                )
            }
            None => missing("Ferrous GPU work", "no GPU timing yet"),
        }
        .hint(GPU_WORK_HINT),
    );
    rows.push(
        match card {
            // Never coloured as a warning: a game is supposed to fill the card.
            Some(v) => Stat::Bar(
                "Graphics card".into(),
                format!("{v:.0}%"),
                "all apps".into(),
                v / 100.0,
                theme::accent2(),
                Level::Normal,
            ),
            None => missing("Graphics card", "NVIDIA only"),
        }
        .hint(GPU_CARD_HINT),
    );
    if let Some(v) = encoder {
        rows.push(
            Stat::Pair(
                "Video encoder".into(),
                RichText::new(format!("{v:.0}%")),
                Some("all apps".into()),
            )
            .hint(GPU_ENCODER_HINT),
        );
    }
    rows
}

/// Who compresses a running output's video, in words, and whether it is the fast path. `None` while
/// it is not running.
fn encoder_path(o: &ferrous_engine::OutputStatus) -> Option<(&'static str, bool)> {
    o.active.then_some(if o.zero_copy {
        ("Ferrous, on the GPU", true)
    } else {
        ("FFmpeg", false)
    })
}

const ENCODER_PATH_HINT: &str = "Who compresses the video. \"Ferrous, on the GPU\" is the fast path: frames never leave the graphics card. \"FFmpeg\" copies every frame out first, which costs CPU and memory. With an NVIDIA encoder, the log says why the fast path was not used.";

// ---------------------------------------------------------------- Ferrous Link

/// The advisory hand-off target and the hard bound from `docs/archive/wip/perf/RESULTS-PERF-BATCH.md`:
/// p95 under 150 ms is the target, and 250 ms is the point the soak treats as a parked picture.
const LINK_HANDOFF_TARGET_MS: f32 = 150.0;
const LINK_HANDOFF_HARD_MS: f32 = 250.0;

/// The receiver's ring bound (`TIMELINE_MAX` + the current picture in `ferrous-link`): a number that
/// grows past this is a bug, not a slow link, so the dock states it instead of leaving the reader to
/// guess.
const LINK_RING_MAX_PICTURES: u32 = 33;

/// How much attention a Link readout asks for. `Ok` (green) is reserved for a session that is
/// actually showing pictures: AUDIT-LINK-FULL C10 exists because a green dot must never appear while
/// the transport is dead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkTone {
    Ok,
    Text,
    Muted,
    Warn,
    Alert,
}

impl LinkTone {
    /// Only `Warn`/`Alert` force the health row open.
    fn severity(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Text | Self::Muted => 1,
            Self::Warn => 2,
            Self::Alert => 3,
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Ok => theme::ok(),
            Self::Text => theme::text(),
            Self::Muted => theme::muted(),
            Self::Warn => theme::warn(),
            Self::Alert => theme::live(),
        }
    }
}

/// One session state as the dock shows it: the word, the extra detail (the retry countdown), the
/// tone and the hover. Split from drawing so the mapping is testable — including the rule that
/// nothing outside `live`/`recovering` may be green.
#[derive(Clone, Debug, PartialEq)]
struct LinkStateChip {
    label: &'static str,
    detail: Option<String>,
    tone: LinkTone,
    hint: &'static str,
}

/// `attempt N, retry in 250 ms` while reconnecting, without inventing a number when the engine has
/// none (a retry that is already in flight reports 0 ms).
fn link_retry_detail(attempts: u32, retry_in_ms: u32) -> String {
    match (attempts, retry_in_ms) {
        (0, 0) => "next attempt now".into(),
        (0, ms) => format!("retry in {ms} ms"),
        (n, 0) => format!("attempt {n}"),
        (n, ms) => format!("attempt {n}, retry in {ms} ms"),
    }
}

/// Maps the engine's `LinkReceiverState::state` to the chip. The states and their meanings are the
/// receiver's own (`LinkSession` in `ferrous-link`); the dock only chooses words and a tone.
fn link_state_chip(state: &str, attempts: u32, retry_in_ms: u32) -> LinkStateChip {
    match state {
        "live" => LinkStateChip {
            label: "Live",
            detail: None,
            tone: LinkTone::Ok,
            hint: "A session is up and the receiving PC is handing pictures to the compositor.",
        },
        "recovering" => LinkStateChip {
            label: "Recovering",
            detail: None,
            tone: LinkTone::Warn,
            hint: "The session is up but no picture has reached the compositor yet: the first frame \
                   after a connect, or the keyframe a lossless/hardware Link has to wait for. TCP is \
                   connected; do not show this as live.",
        },
        "stalled" => LinkStateChip {
            label: "Stalled",
            detail: None,
            tone: LinkTone::Warn,
            hint: "No data for 1.5 s: the socket is still open but nothing is arriving (a Wi-Fi drop, \
                   a sleeping or wedged peer). The receiver keeps the session for its 3 s budget and \
                   then reconnects.",
        },
        "reconnecting" => LinkStateChip {
            label: "Reconnecting",
            detail: Some(link_retry_detail(attempts, retry_in_ms)),
            tone: LinkTone::Warn,
            hint: "The session ended. The receiver retries after 250 ms for the first 10 s of an \
                   outage, then backs off to 2 s, with jitter. The countdown is the engine's own \
                   retry timer.",
        },
        "connecting" => LinkStateChip {
            label: "Connecting",
            detail: None,
            tone: LinkTone::Muted,
            hint: "No session yet: looking for the sender, connecting, or pairing. This is not an \
                   error; the error text says what failed.",
        },
        "stopped" => LinkStateChip {
            label: "Stopped",
            detail: None,
            tone: LinkTone::Muted,
            hint: "The receiver was stopped (its source was hidden long enough, or the engine was \
                   asked to stop it).",
        },
        _ => LinkStateChip {
            label: "Unknown",
            detail: None,
            tone: LinkTone::Muted,
            hint: "This build's engine did not report a session state for the receiver.",
        },
    }
}

/// The real worst-case backlog of one Link: the app-level queue budget plus the kernel buffers on
/// both ends. `None` when any term is missing (no receiver connected yet, or the platform cannot
/// report a buffer size) so the dock shows `-` rather than a sum of invented zeros.
fn link_backlog_bound(budget: u64, send: u64, recv: u64) -> Option<u64> {
    (budget > 0 && send > 0 && recv > 0).then(|| budget + send + recv)
}

/// The receiver on this PC that watches `name` (the Link output's own name), if one is configured.
/// Matching is what lets the sender card show the *receiving* PC's socket buffer, which is the third
/// term of the worst-case backlog and otherwise lives on the other machine.
fn link_peer_receiver<'a>(
    name: &str,
    receivers: &'a [LinkReceiverQuality],
) -> Option<&'a LinkReceiverQuality> {
    let name = name.trim();
    (!name.is_empty())
        .then(|| {
            receivers
                .iter()
                .find(|r| r.sender.trim().eq_ignore_ascii_case(name))
        })
        .flatten()
}

/// The one-line health summary and its tone. `compact` is false as soon as anything asks for
/// attention (a non-live session, a decode failure or backlog, a ring past its bound, an orderer
/// stall, an unexpected disconnect, a queue cut or an over-budget queue, or a sender backing off its
/// picture quality), which is what opens the detail block without a click.
#[derive(Clone, Debug, PartialEq)]
struct LinkHealth {
    compact: bool,
    chip: LinkStateChip,
    text: String,
    tone: LinkTone,
}

fn link_health(senders: &[LinkSenderStats], receivers: &[LinkReceiverQuality]) -> LinkHealth {
    // A sender that has stepped its quality below the setting is never "all fine": opening the
    // detail is how the user reads *why* the picture got softer (the Quality row).
    let sender_backing_off = senders.iter().any(|(_, _, st)| link_sender_backing_off(st));
    if receivers.is_empty() {
        // This PC only sends: its own session state is unknown by design, so it must not be green.
        let clients: u32 = senders
            .iter()
            .map(|(_, _, st)| st.clients.load(Relaxed))
            .sum();
        let sending = sender_backing_off
            || senders.iter().any(|(_, _, st)| {
                st.queue_budget_bytes.load(Relaxed) > 0
                    && st.queue_bytes_max.load(Relaxed) > st.queue_budget_bytes.load(Relaxed)
            })
            || senders
                .iter()
                .any(|(_, _, st)| st.queue_cuts.load(Relaxed) > 0);
        let chip = LinkStateChip {
            label: "Sending",
            detail: None,
            tone: LinkTone::Muted,
            hint: "This PC is the sending end. Its own state says nothing about the receiver: the \
                   receiving PC's card shows whether pictures are arriving.",
        };
        let mbps: f32 = senders
            .iter()
            .map(|(_, _, st)| st.kbps.load(Relaxed) as f32 / 1000.0)
            .sum();
        let mut text = match clients {
            0 => "no receiver connected".to_string(),
            1 => "1 receiver".to_string(),
            n => format!("{n} receivers"),
        };
        if mbps > 0.0 {
            text.push_str(&format!(" · {mbps:.1} Mbps"));
        }
        return LinkHealth {
            compact: !sending,
            tone: if sending {
                LinkTone::Warn
            } else {
                LinkTone::Muted
            },
            chip,
            text,
        };
    }

    // Worst receiver first: the summary is about the Link that needs attention.
    let mut worst: Option<(u8, &LinkReceiverQuality)> = None;
    let mut drops = 0u64;
    let mut p95 = 0.0f32;
    let mut max_severity = 0u8;
    for r in receivers {
        let st = &r.state;
        drops += st.frames_dropped;
        if st.handoff_ms_p95 > 0.0 {
            p95 = p95.max(st.handoff_ms_p95);
        }
        let chip = link_state_chip(st.state, st.attempts, st.retry_in_ms);
        let severity = link_receiver_severity(r, chip.tone);
        max_severity = max_severity.max(severity);
        if worst.is_none_or(|(s, _)| severity > s) {
            worst = Some((severity, r));
        }
    }
    let worst = worst.map(|(_, r)| r).expect("receivers is not empty");
    let st = &worst.state;
    let chip = link_state_chip(st.state, st.attempts, st.retry_in_ms);
    // The chip already says the state, so the line carries only the numbers it summarises.
    let mut text = String::new();
    if p95 > 0.0 {
        text.push_str(&format!("{p95:.0} ms p95 · "));
    }
    text.push_str(&format!("{drops} drops"));
    let tone = match max_severity {
        0 => LinkTone::Ok,
        1 => LinkTone::Text,
        2 => LinkTone::Warn,
        _ => LinkTone::Alert,
    };
    LinkHealth {
        compact: max_severity < 2 && !sender_backing_off,
        chip,
        text,
        tone,
    }
}

/// How much attention one receiver asks for, from its session state and its counters. Shared by the
/// summary row and the per-receiver rows so the two can never disagree about whether something is
/// wrong.
fn link_receiver_severity(r: &LinkReceiverQuality, chip: LinkTone) -> u8 {
    let st = &r.state;
    let mut severity = chip.severity();
    let raise = |s: u8, v: u8| s.max(v);
    if st.handoff_ms_p95 >= LINK_HANDOFF_HARD_MS {
        severity = raise(severity, 3);
    } else if st.handoff_ms_p95 >= LINK_HANDOFF_TARGET_MS {
        severity = raise(severity, 2);
    }
    if st.decode_errors > 0 {
        severity = raise(severity, 3);
    }
    if st.decode_backlog_drops > 0
        || st.timeline_frames > LINK_RING_MAX_PICTURES
        || st.orderer_stalls > 0
        || st.unexpected_disconnects > 0
        || st.error.is_some()
    {
        severity = raise(severity, 2);
    }
    severity
}

/// The row's single accessible sentence: the state word and its retry detail are one node, not
/// three fragments (`Link state: reconnecting, attempt 3, retry in 250 ms`).
fn link_state_sentence(health: &LinkHealth) -> String {
    let state = health.chip.label.to_ascii_lowercase();
    match &health.chip.detail {
        Some(detail) if !detail.is_empty() => format!("Link state: {state}, {detail}"),
        _ => format!("Link state: {state}"),
    }
}

/// A run of micro text whose `" · "` separators are drawn as 3 px dots in `faint`: every word and
/// its order are exactly the string's, only the separator glyph changes. Added right-to-left
/// because the caller (a `Sides` right side) counts from the right edge, so the segments are
/// walked in reverse to keep the written order on screen.
fn dot_separated(ui: &mut egui::Ui, text: &str, tone: Color32) {
    let parts: Vec<&str> = text.split(" \u{b7} ").collect();
    if parts.len() <= 1 {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(tone),
            )
            .truncate(),
        );
        return;
    }
    for (i, part) in parts.iter().rev().enumerate() {
        if i > 0 {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(3.0), Sense::hover());
            ui.painter()
                .circle_filled(dot.center(), 1.5, theme::faint());
        }
        ui.add(
            egui::Label::new(
                RichText::new(*part)
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(tone),
            )
            .truncate(),
        );
    }
}

/// The Link section's health line: the summary the dock always shows, and the response that decides
/// whether the per-Link detail block below is open (hover, or anything asking for attention).
fn link_health_row(ui: &mut egui::Ui, health: &LinkHealth) -> egui::Response {
    let resp = stat_row_with(ui, "Link", |ui| {
        // One 4 pt rhythm inside the right-hand block: chip, retry countdown, numbers.
        ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
        let tag = ui
            .scope(|ui| pill(ui, health.chip.label, health.chip.tone.color()))
            .response;
        let hint = match &health.chip.detail {
            Some(detail) => format!("{detail}\n{}", health.chip.hint),
            None => health.chip.hint.to_string(),
        };
        let _ = tag.on_hover_text(hint);
        // The retry countdown is part of the chip, not a hover: it is the one number that tells a
        // viewer whether the picture is about to come back.
        if let Some(detail) = &health.chip.detail {
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(theme::font_mono(theme::TYPE_MICRO))
                        .color(theme::muted()),
                )
                .truncate(),
            );
        }
        dot_separated(ui, &health.text, health.tone.color());
    });
    let sentence = link_state_sentence(health);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, sentence.clone()));
    resp.on_hover_text(
        "The worst Link session on this PC. The detail below opens on hover, and always when \
         something asks for attention (a session that is not live, a decode failure or backlog, a \
         ring past its bound, an orderer stall, an unexpected disconnect, a queue cut, or a sender \
         backing off its picture quality).",
    )
}

/// The codec line from the facts the sender publishes at start (`SenderStats::codec`), e.g.
/// `"JPEG 85 · 4:2:0 · 1280x720 · 60 fps"`. Chroma is JPEG-only; a size or rate of 0 was not
/// published and is left out rather than guessed.
fn link_codec_line(codec: Option<SenderCodec>, quality: u32) -> String {
    let Some(codec) = codec else {
        return "codec not reported".into();
    };
    let mut parts: Vec<String> = Vec::with_capacity(4);
    match codec.kind {
        CodecKind::Jpeg => {
            parts.push(if quality > 0 {
                format!("JPEG {quality}")
            } else {
                "JPEG".into()
            });
            parts.push(if codec.full_chroma { "4:4:4" } else { "4:2:0" }.into());
        }
        CodecKind::Lossless => parts.push("Lossless".into()),
        CodecKind::Stream => parts.push("Hardware stream".into()),
    }
    if codec.width > 0 && codec.height > 0 {
        parts.push(format!("{}x{}", codec.width, codec.height));
    }
    if codec.fps > 0 {
        parts.push(format!("{} fps", codec.fps));
    }
    parts.join(" · ")
}

/// The summary table's short codec name (`JPEG 85`, `Lossless`, `Hardware`).
fn link_codec_short(codec: Option<SenderCodec>, quality: u32) -> String {
    match codec {
        None => "codec not reported".into(),
        Some(codec) => match codec.kind {
            CodecKind::Jpeg if quality > 0 => format!("JPEG {quality}"),
            CodecKind::Jpeg => "JPEG".into(),
            CodecKind::Lossless => "Lossless".into(),
            CodecKind::Stream => "Hardware".into(),
        },
    }
}

const LINK_CODEC_HINT: &str = "The codec, chroma mode, wire size and advertised frame rate the sender published when this Link started: the size and rate it actually sends, not the canvas.";

/// The picture-slot part of the backlog note: `"1 picture"` / `"3 pictures"`. The slots' own cap
/// (`VIDEO_QUEUE` in `ferrous-link`) is still private, so the count has no denominator yet.
fn link_pictures(frames: u32) -> String {
    if frames == 1 {
        "1 picture".to_string()
    } else {
        format!("{frames} pictures")
    }
}

/// The app-side backlog row's value: the ordered queue plus the bytes the record layer has accepted
/// but not yet written (it stages audio until the next picture), e.g. `"38 KB queued + 2 KB staged"`.
fn link_backlog_line(queued: u64, staged: u64) -> String {
    format!(
        "{} KB queued + {} KB staged",
        queued.div_ceil(1024),
        staged.div_ceil(1024)
    )
}

/// The backlog note: the per-receiver budget and video slots the row used to show, plus the deepest
/// single receiver's queue and the budget cuts.
fn link_backlog_note(budget: u64, frames: u32, peak: u64, cuts: u64) -> String {
    format!(
        "of {} KB · {} · peak {} KB · {cuts} cuts",
        budget.div_ceil(1024),
        link_pictures(frames),
        peak.div_ceil(1024)
    )
}

/// The throughput row's value: the sender's smoothed estimate of what the socket accepted and the
/// longest single write in the last second, e.g. `"148 Mbps · 7 ms stall"`. A whole megabit rounds to
/// Mbps; below one it stays kbps so a nearly idle link does not read "0 Mbps".
fn link_throughput_line(kbps: u32, stall_ms: u32) -> String {
    let rate = if kbps >= 1_000 {
        format!("{:.0} Mbps", kbps as f32 / 1000.0)
    } else {
        format!("{kbps} kbps")
    };
    format!("{rate} · {stall_ms} ms stall")
}

/// Whether the adaptive controller has stepped this sender below the user's setting. One decision,
/// shared by the health line (which opens the detail) and the Quality row (which explains it), so the
/// two can never disagree.
fn link_sender_backing_off(st: &ferrous_link::SenderStats) -> bool {
    let target = st.quality_target.load(Relaxed);
    target > 0 && st.quality.load(Relaxed) < target
}

const LINK_DROPS_HINT: &str = "Left: pictures the sender replaced in a receiver's newest-wins slot (that receiver was behind). Right: pictures the sender skipped because the encoder was still busy (newest wins). Both keep the newest picture and drop the stale one; neither is a decode error.";

/// One sender-card readout, built as data and drawn in the same [`stat_row`] grid as a receiver row.
/// The hint is owned because the adaptive row names the band and the step counts, which change.
#[derive(Clone, Debug, PartialEq)]
struct LinkSenderRow {
    label: &'static str,
    value: String,
    note: Option<String>,
    tone: Color32,
    hint: String,
}

/// The adaptive-quality row. `None` for a Link with no quality knob (lossless, hardware), whose
/// published target stays 0.
///
/// Shown even at target: a row that appeared only when it moved would reflow the card under the
/// pointer exactly when the user is reading it, and `"92 of 92"` answers "is the wire on my setting?"
/// at a glance. A backing-off state carries the word, not only amber (colour is never the only cue).
fn link_quality_row(st: &ferrous_link::SenderStats) -> Option<LinkSenderRow> {
    let target = st.quality_target.load(Relaxed);
    if target == 0 {
        return None;
    }
    let quality = st.quality.load(Relaxed);
    let floor = st.quality_floor.load(Relaxed);
    let down = st.quality_down_steps.load(Relaxed);
    let up = st.quality_up_steps.load(Relaxed);
    let backing_off = link_sender_backing_off(st);
    let value = if backing_off {
        format!("{quality} of {target} · backing off")
    } else {
        format!("{quality} of {target}")
    };
    Some(LinkSenderRow {
        label: "Quality",
        value,
        note: Some(format!("floor {floor}")),
        tone: if backing_off {
            theme::warn()
        } else {
            theme::text()
        },
        hint: format!(
            "The JPEG quality actually on the wire against the setting. Quality is read per picture \
             and a JPEG carries its own quantisation tables, so a receiver decodes a change with no \
             reconnect. When the socket struggles the adaptive band backs off no lower than floor \
             {floor} under your {target} setting: steps down {down}, up {up} so far, and it climbs \
             back three points a second after ten clean seconds. `backing off` means the band is \
             below your setting right now."
        ),
    })
}

/// The sender's own throughput: what the socket accepted (not what was offered) and the longest
/// single record write in the last second.
fn link_throughput_row(st: &ferrous_link::SenderStats) -> LinkSenderRow {
    let kbps = st.estimate_kbps.load(Relaxed);
    let stall = st.write_stall_ms.load(Relaxed);
    let tone = if stall >= 100 {
        // The same line the quality controller treats as hard congestion: a write that had to wait
        // for the kernel for a tenth of a second is asking for attention.
        theme::warn()
    } else if kbps == 0 {
        theme::muted()
    } else {
        theme::text()
    };
    LinkSenderRow {
        label: "Link",
        value: link_throughput_line(kbps, stall),
        note: Some("accepted · per receiver".into()),
        tone,
        hint: "What this socket actually accepted over the last second: a smoothed per-receiver rate \
               of the bytes the writers put on the wire, not what the encoder offered. A socket that \
               cannot keep up shows here before the picture does. The stall is the longest single \
               record write in that second — time spent waiting for the kernel to take the bytes. \
               0 kbps means nothing has been written yet (no receiver, or a still picture)."
            .to_string(),
    }
}

/// The app-side backlog: the ordered queue plus the record layer's staged bytes. This is the one
/// row that carries `staged_bytes`; the adaptation deliberately leaves it out of its congestion
/// signal, so the user can still see it.
fn link_backlog_row(st: &ferrous_link::SenderStats) -> LinkSenderRow {
    let budget = st.queue_budget_bytes.load(Relaxed);
    let queued = st.queue_bytes.load(Relaxed);
    let staged = st.staged_bytes.load(Relaxed);
    let peak = st.queue_bytes_max.load(Relaxed);
    let cuts = st.queue_cuts.load(Relaxed);
    let frames = st.queue_frames.load(Relaxed);
    // Red when the deepest receiver's queue passed its budget (it will be cut), amber once a cut has
    // happened: like the Stats dock's cumulative "missed frames", a cut stays worth seeing.
    let tone = if budget > 0 && peak > budget {
        theme::live()
    } else if cuts > 0 {
        theme::warn()
    } else {
        theme::text()
    };
    LinkSenderRow {
        label: "Backlog",
        value: link_backlog_line(queued, staged),
        note: Some(link_backlog_note(budget, frames, peak, cuts)),
        tone,
        hint: "Bytes waiting in the ordered queue (audio, replies and, on a hardware Link, the video \
               stream) plus the bytes the record layer has accepted but not yet written: an audio \
               record is staged until the next picture (up to 20 ms), so the queue alone under-reports \
               by up to one frame. Both figures are summed over receivers while the budget is per \
               receiver, so with several receivers the sum can read past the budget without any one of \
               them being over it; the note's peak is the deepest single receiver, and that (not the \
               sum) is what a cut compares. The queue is sampled once a second and the staged bytes \
               are live. A receiver whose own queue passes the budget is cut and rejoins on a fresh \
               keyframe; the note counts those cuts."
            .to_string(),
    }
}

/// One Link output's detail rows, in drawing order. Empty when the sender has not published its
/// start facts: a defaulted [`ferrous_link::SenderStats`] is what a stopped (or never-started) Link
/// looks like, and nothing here may invent a card for it. The dock only calls this for an entry of
/// `StatsInput::links`, which the engine fills with running senders.
fn link_sender_rows(
    st: &ferrous_link::SenderStats,
    peer: Option<&LinkReceiverQuality>,
) -> Vec<LinkSenderRow> {
    if st.codec().is_none() {
        return Vec::new();
    }
    let mut rows = Vec::with_capacity(9);
    if let Some(row) = link_quality_row(st) {
        rows.push(row);
    }
    rows.push(link_throughput_row(st));
    rows.push(link_backlog_row(st));
    // The real worst-case backlog (AUDIT-LINK-FULL L1): what the app may hold + the kernel send
    // buffer + the receiving PC's kernel receive buffer. The third term only exists when this PC
    // also runs the receiver for this Link, so show `-` rather than a sum of invented zeros.
    let budget = st.queue_budget_bytes.load(Relaxed);
    let send = st.kernel_sndbuf_bytes.load(Relaxed);
    let recv = peer.map(|r| r.state.socket_recv_bytes).unwrap_or(0);
    let budget_kb = budget.div_ceil(1024);
    let send_kb = send.div_ceil(1024);
    let recv_kb = recv.div_ceil(1024);
    let bound = link_backlog_bound(budget, send, recv);
    let (bound_value, bound_tone) = match bound {
        Some(total) => (
            format!(
                "{budget_kb} + {send_kb} + {recv_kb} = {} KB",
                total.div_ceil(1024)
            ),
            theme::text(),
        ),
        None if send_kb > 0 => (format!("{budget_kb} + {send_kb} + - KB"), theme::muted()),
        None => ("-".to_string(), theme::muted()),
    };
    rows.push(LinkSenderRow {
        label: "Queue bound",
        value: bound_value,
        note: Some("worst case: app + kernel send + kernel receive".into()),
        tone: bound_tone,
        hint: "The real worst-case backlog of this Link: the app-level queue budget (what the sender \
               may hold for this receiver) + this connection's kernel send buffer + the receiving PC's \
               kernel receive buffer. The kernel numbers are capacity, not occupancy: no TCP stack \
               reports how many bytes are actually queued, and with autotuning the window can grow past \
               the value shown. The receive term is only visible here when this PC also runs the \
               receiver for this Link (it is published on the receiving PC), so it shows `-` rather \
               than a sum of zeros."
            .to_string(),
    });
    rows.push(LinkSenderRow {
        label: "Skipped · newest wins",
        value: st.frames_skipped_in_flight.load(Relaxed).to_string(),
        note: Some("before encoding".into()),
        tone: theme::text(),
        hint: "Pictures the sender gave up because the previous one was still being encoded. The \
               encoder always takes the newest picture and the stale one is dropped, so an overloaded \
               sender sheds to live instead of parking pictures for half a second. This is the count \
               that rises under load, not an error."
            .to_string(),
    });
    rows.push(LinkSenderRow {
        label: "Skipped · queue full",
        value: st.frames_encode_shed.load(Relaxed).to_string(),
        note: Some("queued picture replaced".into()),
        tone: theme::text(),
        hint: "Pictures that had already been queued for an encode worker and were replaced by a \
               newer picture because the two-picture encode queue was full. The dropped picture's \
               place in the wire order is answered with an empty entry, so the pictures after it \
               still go out in order. Newest wins, and this is not a decode error."
            .to_string(),
    });
    rows.push(LinkSenderRow {
        label: "Dropped · receiver behind",
        value: st.frames_dropped.load(Relaxed).to_string(),
        note: Some("per receiver, summed".into()),
        tone: theme::text(),
        hint: "Pictures the sender replaced in a receiver's newest-wins slot because that receiver \
               had not taken the previous one yet. Counted per receiver and summed, so two slow \
               receivers add two per picture. The receiver sees the newest picture, never a backlog."
            .to_string(),
    });
    let stalls = st.orderer_stalls.load(Relaxed);
    rows.push(LinkSenderRow {
        label: "Orderer stalls",
        value: stalls.to_string(),
        note: Some("skipped sequence(s)".into()),
        tone: if stalls > 0 {
            theme::warn()
        } else {
            theme::text()
        },
        hint: "Times the encode orderer waited a second for a picture that never came back from a \
               worker and skipped it, so every receiver kept moving. Non-zero means an encode worker \
               died (a panic or an allocation failure), not that the encoder is slow."
            .to_string(),
    });
    rows.push(LinkSenderRow {
        label: "Unchanged · not re-encoded",
        value: st.frames_static_skipped.load(Relaxed).to_string(),
        note: Some("hardware links".into()),
        tone: theme::text(),
        hint:
            "Hardware (FFmpeg) Links only: a picture that did not change is not fed to the encoder \
               again and the receiver repeats the last one. JPEG and lossless Links send a small \
               repeat message instead, counted as sent."
                .to_string(),
    });
    rows
}

/// One Link output's telemetry under the summary table: the adaptive quality, the sender's own
/// throughput, the app backlog (queue + staged records), the worst-case backlog bound, the two
/// newest-wins drop paths, the encode orderer, plus the codec the sender published. Everything here
/// is a `SenderStats` field (and, for the bound, the matched receiver's own socket figure when this
/// PC also receives it).
fn link_detail(
    ui: &mut egui::Ui,
    name: &str,
    port: u16,
    st: &ferrous_link::SenderStats,
    peer: Option<&LinkReceiverQuality>,
) {
    let clients = st.clients.load(Relaxed);
    let quality = st.quality.load(Relaxed);
    let codec = st.codec();
    ui.add_space(theme::SPACE_M);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        ui.add(
            egui::Label::new(
                RichText::new(format!("{name} :{port}"))
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .strong()
                    .color(theme::muted()),
            )
            .truncate(),
        );
        if clients > 0 {
            let tag = ui
                .scope(|ui| pill(ui, &format!("{clients} connected"), theme::ok()))
                .response;
            let _ = tag.on_hover_text(
                "Receivers with an open socket to this Link. Whether pictures are actually arriving \
                 is the receiving PC's card (its session state); this count says nothing about it.",
            );
        } else {
            pill(ui, "waiting for a receiver", theme::muted());
        }
        ui.add(
            egui::Label::new(
                RichText::new(link_codec_line(codec, quality))
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(theme::faint()),
            )
            .truncate(),
        )
        .on_hover_text(LINK_CODEC_HINT);
    });
    for row in link_sender_rows(st, peer) {
        stat_row(
            ui,
            row.label,
            RichText::new(row.value).color(row.tone),
            row.note.as_deref(),
        )
        .on_hover_text(&row.hint);
    }
}

/// One receiver readout, detached from egui so its text, note and colour are testable.
#[derive(Clone, Debug, PartialEq)]
struct LinkRow {
    label: &'static str,
    value: String,
    note: Option<String>,
    tone: Color32,
    hint: &'static str,
}

/// The Link audio the mixer refused, as `"N chunks · N ms"`. The cut sample count is interleaved
/// 48 kHz stereo, i.e. 96 samples a millisecond; a non-zero cut therefore never rounds to `0 ms`.
fn link_audio_drop_line(chunks: u64, samples_cut: u64) -> String {
    format!("{chunks} chunks · {} ms", samples_cut.div_ceil(96))
}

/// The receiving half of one Link, in rows. The hand-off numbers are the pacer's scheduled latency
/// plus the consumer's lateness, sampled per picture over the newest 512; when the session is down
/// they are the last session's, shown muted rather than as if they were live.
fn link_receiver_rows(state: &LinkReceiverState) -> Vec<LinkRow> {
    let measured =
        state.handoff_ms_p50 > 0.0 || state.handoff_ms_p95 > 0.0 || state.handoff_ms_max > 0.0;
    let handoff = if measured {
        format!(
            "{:.0} · {:.0} · {:.0} ms",
            state.handoff_ms_p50, state.handoff_ms_p95, state.handoff_ms_max
        )
    } else {
        "no picture yet".to_string()
    };
    let (tone, note) = if !measured {
        (theme::muted(), "target: p95 < 150 ms".to_string())
    } else if !state.connected {
        (
            theme::muted(),
            "last session · target: p95 < 150 ms".to_string(),
        )
    } else if state.handoff_ms_p95 >= LINK_HANDOFF_HARD_MS {
        (theme::live(), "target: p95 < 150 ms".to_string())
    } else if state.handoff_ms_p95 >= LINK_HANDOFF_TARGET_MS {
        (theme::warn(), "over target (p95 < 150 ms)".to_string())
    } else {
        (theme::text(), "target: p95 < 150 ms".to_string())
    };
    let reconnect = if state.reconnects > 0 {
        format!("{:.2} s", state.reconnect_ms as f32 / 1000.0)
    } else {
        "—".to_string()
    };
    // A decode failure and a decoder that was merely busy are different events with different
    // meanings (AUDIT-LINK-FULL L7): red vs amber, never one number.
    let errors = state.decode_errors;
    let backlog = state.decode_backlog_drops;
    let ring = format!(
        "{} pictures · {:.1} MB",
        state.timeline_frames,
        state.timeline_bytes as f64 / 1_048_576.0
    );
    let ring_tone = if state.timeline_frames > LINK_RING_MAX_PICTURES {
        theme::warn()
    } else if state.timeline_frames == 0 {
        theme::muted()
    } else {
        theme::text()
    };
    let socket = if state.socket_recv_bytes > 0 {
        format!("{} KB", state.socket_recv_bytes.div_ceil(1024))
    } else {
        "-".to_string()
    };
    vec![
        LinkRow {
            label: "Hand-off latency",
            value: handoff,
            note: Some(note),
            tone,
            hint: "End-to-end picture latency at the moment the receiving PC took each picture: p50 · p95 · max over its newest 512 pictures. Amber from 150 ms, red from 250 ms. Muted after a disconnect, when the numbers are the last session's.",
        },
        LinkRow {
            label: "Decode failures",
            value: errors.to_string(),
            note: Some(if errors > 0 {
                "the decoder returned no picture".into()
            } else {
                "none".into()
            }),
            tone: if errors > 0 {
                theme::live()
            } else {
                theme::text()
            },
            hint: "Pictures the decoder could not produce at all (a corrupt or oversized payload). A separate number from the backlog on purpose: this one means something is wrong with the picture, not with this PC's speed.",
        },
        LinkRow {
            label: "Decode backlog",
            value: backlog.to_string(),
            note: Some("decoder busy · not an error".into()),
            tone: if backlog > 0 {
                theme::warn()
            } else {
                theme::text()
            },
            hint: "Pictures skipped because every decode worker was busy and the job queue was full: this PC cannot decode this fast. The decoder did nothing wrong, which is why this is amber and not red.",
        },
        LinkRow {
            label: "Audio drops",
            value: link_audio_drop_line(
                state.audio_chunks_dropped,
                state.audio_samples_cut,
            ),
            note: Some("mixer holds 60 ms".into()),
            tone: if state.audio_chunks_dropped > 0 || state.audio_samples_cut > 0 {
                theme::live()
            } else {
                theme::text()
            },
            hint: "Link audio the playout line had to cut before handing it to the mixer: the mixer keeps at most 60 ms per channel, so a post-stall batch is trimmed here rather than discarded there in silence. The missing time is real — it plays as a gap, not as slower audio — and the numbers are the chunks dropped and the milliseconds lost.",
        },
        LinkRow {
            label: "Ring memory",
            value: ring,
            note: Some(format!("bound: <= {LINK_RING_MAX_PICTURES} pictures")),
            tone: ring_tone,
            hint: "Pictures the receiver's timeline is holding and the system memory they keep alive (BGRA or NV12; a picture kept on the GPU counts 0 here). Bounded by the timeline's own cap plus the picture being shown — a number past the bound is a bug, not a slow link.",
        },
        LinkRow {
            label: "Orderer stalls",
            value: state.orderer_stalls.to_string(),
            note: Some("skipped sequence(s)".into()),
            tone: if state.orderer_stalls > 0 {
                theme::warn()
            } else {
                theme::text()
            },
            hint: "Times the decode orderer gave up on a picture that never arrived (waiting 1 s) and skipped to the next one, so the picture moved instead of freezing. Non-zero means a decode worker died (a panic or an allocation failure), not that the link is slow.",
        },
        LinkRow {
            label: "Socket receive",
            value: socket,
            note: Some("capacity, not occupancy".into()),
            tone: theme::muted(),
            hint: "This connection's kernel receive buffer at connect, as the OS reported it. Capacity, not occupancy: no TCP stack says how many bytes are actually queued, and autotuning can grow the window past this value. It is the receiving half of the worst-case backlog whose sending half is on the sender's card.",
        },
        LinkRow {
            label: "Dropped · not shown",
            value: state.frames_dropped.to_string(),
            note: Some("receiver side".into()),
            tone: theme::text(),
            hint: "Pictures the receiving PC discarded before display: a decode failure, its decoder backlog, or a newer picture superseding this one in the same tick.",
        },
        LinkRow {
            label: "Idle skipped · not drawn",
            value: state.frames_idle_skipped.to_string(),
            note: Some("no decode".into()),
            tone: theme::text(),
            hint: "Of the dropped pictures, the ones it did not decode at all because nothing on that PC was drawing the source (an off-air scene or a hidden source). Work saved, not loss.",
        },
        LinkRow {
            label: "Stale polls · same picture",
            value: state.stale_frame_polls.to_string(),
            note: Some("no new picture due".into()),
            tone: theme::text(),
            hint: "Polls handed the same picture as the previous poll. Normal when the preview polls faster than the Link; a burst right after a disconnect means a picture outlived the link.",
        },
        LinkRow {
            label: "Connected",
            value: if state.connected {
                crate::widgets::fmt_duration(Duration::from_secs(state.connected_secs))
            } else {
                "not connected".into()
            },
            note: None,
            tone: if state.connected {
                theme::text()
            } else {
                theme::muted()
            },
            hint: "How long this session has been up; 0 while the receiver is retrying.",
        },
        LinkRow {
            label: "Connect · reconnect",
            value: format!(
                "{:.2} s · {reconnect}",
                state.connect_ms as f32 / 1000.0
            ),
            note: Some(if state.reconnects == 1 {
                "1 reconnect".to_string()
            } else {
                format!("{} reconnects", state.reconnects)
            }),
            tone: theme::text(),
            hint: "Connect: the latest attempt's start (name resolve, TCP, handshake) to its first message. Reconnect: the previous session's end to the latest session's first message, including the retry interval (250 ms for the first 10 s of an outage, then up to 2 s).",
        },
        LinkRow {
            label: "Unexpected disconnects",
            value: state.unexpected_disconnects.to_string(),
            note: None,
            tone: if state.unexpected_disconnects > 0 {
                theme::warn()
            } else {
                theme::text()
            },
            hint: "Sessions that had come up (first message arrived) and then ended while the receiver was not being stopped: a sender restart, a cable pull or a watchdog timeout. Failed connection attempts are not counted.",
        },
    ]
}

/// One running Link receiver: its source name and sender, its session state, then the rows above.
fn link_receiver_detail(ui: &mut egui::Ui, r: &LinkReceiverQuality) {
    let st = &r.state;
    ui.add_space(theme::SPACE_S);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        ui.add(
            egui::Label::new(
                RichText::new(&r.name)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .strong()
                    .color(theme::muted()),
            )
            .truncate(),
        );
        ui.add(
            egui::Label::new(
                RichText::new(format!("from {}", r.sender))
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(theme::faint()),
            )
            .truncate(),
        );
        // The session state, not a "connected" flag: `recovering`/`stalled`/`reconnecting` are
        // different things and none of them may read as live (C10).
        let chip = link_state_chip(st.state, st.attempts, st.retry_in_ms);
        let tag = ui
            .scope(|ui| pill(ui, chip.label, chip.tone.color()))
            .response;
        let hint = match &chip.detail {
            Some(detail) => format!("{detail}\n{}", chip.hint),
            None => chip.hint.to_string(),
        };
        let hint = match &st.error {
            Some(error) => format!("{hint}\n\n{error}"),
            None => hint,
        };
        let _ = tag.on_hover_text(hint);
        if let Some(detail) = &chip.detail {
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(theme::font_mono(theme::TYPE_MICRO))
                        .color(theme::muted()),
                )
                .truncate(),
            );
        }
    });
    for row in link_receiver_rows(st) {
        stat_row(
            ui,
            row.label,
            RichText::new(row.value).color(row.tone),
            row.note.as_deref(),
        )
        .on_hover_text(row.hint);
    }
}

/// The one-line hint a dock body shows instead of a void: centred in the body, `faint`, body
/// micro text, no rule and no buttons. It is a real label, so it reaches the accessibility tree.
fn empty_state(ui: &mut egui::Ui, text: &str) {
    let rect = ui.available_rect_before_wrap();
    let least = theme::control_height();
    if rect.height() < least || rect.width() < 80.0 {
        // A dock squeezed below one row has no void to fill; the hint would only clip.
        return;
    }
    let wrap = (rect.width() - 2.0 * theme::pad()).max(80.0);
    ui.allocate_ui_with_layout(
        rect.size(),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.set_max_width(wrap);
            ui.add_space(((rect.height() - least) / 2.0).max(0.0));
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::faint()),
                )
                .wrap(),
            );
        },
    );
}

/// The same quiet hint for one section of a dock that has other sections above or below it:
/// centred across the body, one line high, so nothing below it moves to the middle.
fn section_hint(ui: &mut egui::Ui, text: &str) {
    ui.add_space(theme::SPACE_S);
    ui.vertical_centered(|ui| {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::faint()),
            )
            .wrap(),
        );
    });
    ui.add_space(theme::SPACE_S);
}

/// The rows of the Outputs card: the stream and its destinations, the recording, the replay buffer.
fn output_rows(s: &StatsInput<'_>) -> Vec<view::OutputRow> {
    use crate::icons::Icon;
    let mbps = |kbps: f32| format!("{:.1} Mbps", kbps / 1000.0);
    let one = |name: &str, look, o: &ferrous_engine::OutputStatus| {
        let total = (o.frames_written + o.frames_skipped).max(1);
        let pct = o.frames_skipped as f32 * 100.0 / total as f32;
        view::OutputRow {
            name: name.into(),
            look,
            state: if o.reconnecting && !o.active {
                ("Reconnecting", theme::warn())
            } else if o.active {
                ("Running", theme::ok())
            } else {
                ("Off", theme::muted())
            },
            time: if o.active {
                crate::widgets::fmt_duration(o.elapsed)
            } else {
                String::new()
            },
            bitrate: if o.active {
                mbps(o.bitrate_kbps)
            } else {
                String::new()
            },
            skipped: (o.active && o.frames_skipped > 0).then(|| {
                let level = Level::of(pct, 0.5, 2.0);
                (
                    level_caption(
                        &format!("{} frames skipped ({pct:.1}%)", o.frames_skipped),
                        level,
                    ),
                    level,
                )
            }),
            by: encoder_path(o),
            slow: (o.active && o.speed > 0.0 && o.speed < 0.97)
                .then(|| format!("Encoding at {:.0}% of real time", o.speed * 100.0)),
        }
    };
    let mut rows = vec![one(
        "Stream",
        (Icon::Broadcast, theme::hue::violet()),
        &s.status.streaming,
    )];
    for (name, live, retry, kbps, skipped) in s.destinations {
        rows.push(view::OutputRow {
            name: name.clone(),
            look: (Icon::Broadcast, theme::hue::pink()),
            state: if *live {
                ("Running", theme::ok())
            } else if *retry {
                ("Reconnecting", theme::warn())
            } else {
                ("Down", theme::warn())
            },
            time: String::new(),
            bitrate: if *live { mbps(*kbps) } else { String::new() },
            skipped: (*skipped > 0).then(|| (format!("{skipped} frames skipped"), Level::High)),
            by: None,
            slow: None,
        });
    }
    rows.push(one(
        "Recording",
        (Icon::Record, theme::rec()),
        &s.status.recording,
    ));
    rows.push(view::OutputRow {
        name: "Replay buffer".into(),
        look: (Icon::Save, theme::hue::amber()),
        state: if s.replay_active {
            ("Running", theme::ok())
        } else {
            ("Off", theme::muted())
        },
        time: String::new(),
        bitrate: if s.replay_active {
            "Keeping the last moments".into()
        } else {
            String::new()
        },
        skipped: None,
        by: None,
        slow: None,
    });
    rows
}

pub fn stats_dock(
    ui: &mut egui::Ui,
    s: &StatsInput<'_>,
    cfg: &mut UiSettings,
    smooth: &mut Smooth,
) {
    if !theme::is_in_dock() {
        stat_header(ui, "Stats");
    }
    let fps = smooth.get("fps", s.status.fps);
    let ft = smooth.get("ft", s.status.render_ms);
    let budget = 1000.0 / s.fps_target.max(1) as f32;
    let target = s.fps_target as f32;
    let health = if fps < target - 5.0 || ft > budget {
        Level::Over
    } else if fps < target - 1.0 || ft > budget * 0.7 || s.sys.sys_cpu > 90.0 {
        Level::High
    } else {
        Level::Normal
    };
    view::stats_header(ui, health, cfg);
    ui.add_space(theme::SPACE_XS);
    let on = |id: &str| !cfg.hidden_stats.iter().any(|h| h == id);
    let st = s.status;
    let sys = s.sys;
    egui::ScrollArea::vertical().id_salt("stats_scroll").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        let mut groups: Vec<(&str, Vec<Stat>)> = Vec::new();

        let mut g = Vec::new();
        if on("fps") {
            g.push(Stat::Pair("Frame rate".into(), RichText::new(format!("{fps:.1}")).color(level(s.fps_target as f32 - fps, 1.0, 5.0)), Some(format!("of {} fps", s.fps_target))));
        }
        if on("max_frame") {
            g.push(Stat::Pair("Worst frame".into(), RichText::new(format!("{:.1} ms", st.max_frame_ms)), Some("last second".into())));
        }
        if on("frame_time") {
            let frac = ft / budget;
            g.push(Stat::Bar("Frame time".into(), format!("{ft:.1} ms"), format!("of {budget:.1} ms"), frac, theme::accent2(), Level::of(frac * 100.0, 70.0, 100.0)));
        }
        if on("renderer") {
            g.push(Stat::Pair("Compositor".into(), RichText::new(st.renderer.clone()), None));
        }
        if on("gpu_pass") {
            g.push(Stat::Pair("GPU compositing".into(), RichText::new(st.gpu_ms.map(|g| format!("{:.3} ms", smooth.get("gpu_ms", g))).unwrap_or_else(|| "n/a".into())), None).hint("Time the GPU spends composing each frame. n/a with the CPU compositor or without GPU timestamps."));
        }
        if on("lagged") {
            g.push(Stat::Missed(st.lagged_frames));
        }
        groups.push(("Rendering", g));

        let mut g = Vec::new();
        if on("ember_cpu") {
            let v = smooth.get("own_cpu", sys.own.cpu / sys.cores.max(1) as f32);
            g.push(Stat::Bar("Processor".into(), format!("{v:.1}%"), String::new(), v / 100.0, theme::accent(), Level::of(v, 50.0, 80.0)));
        }
        if on("ember_mem") {
            let frac = sys.own.mem_bytes as f32 / sys.sys_mem_total.max(1) as f32;
            g.push(Stat::Bar("Memory".into(), fmt_bytes(sys.own.mem_bytes), format!("of {}", fmt_bytes(sys.sys_mem_total)), frac, theme::accent().lerp_to_gamma(theme::accent2(), 0.5), Level::Normal));
        }
        groups.push(("Ferrous Studio", g));

        let mut g = Vec::new();
        if on("gpu") {
            g.extend(gpu_rows(
                st.gpu_busy_ms_per_s.map(|v| smooth.get("gpu_busy", v)),
                sys.gpu.map(|v| smooth.get("gpu", v)),
                sys.gpu_encoder.map(|v| smooth.get("gpu_encoder", v)),
            ));
            if s.gpu_priority && sys.elevated == Some(false) {
                g.push(Stat::Pair("GPU priority".into(), RichText::new("limited (not administrator)").color(theme::live()), None).hint("Windows only gives a program the top GPU scheduling priority when it runs as administrator. When a game uses the whole GPU, Ferrous Studio can then fall behind. Close it and start it again with right-click, Run as administrator."));
            }
            if !sys.other_encoders.is_empty() {
                g.push(Stat::Pair("Other encoders".into(), RichText::new(other_encoders_text(&sys.other_encoders)).color(theme::live()), None).hint("These programs are using the graphics card's video encoder at the same time as Ferrous Studio (screen sharing, GeForce Experience recording, another recorder). They share one encoder chip, so each slows the others down. Close them if frames are dropping."));
            }
            // A card that is busy but held at a low clock (NVIDIA's "Optimal power" mode does this
            // to programs that encode) reads as heavy load and drops frames.
            if let (Some((now, max)), Some(load)) = (sys.gpu_clock, sys.gpu) {
                let low = load >= 10.0 && (now as f32) < max as f32 * 0.6;
                let mut row = Stat::Pair("GPU clock".into(), RichText::new(gpu_clock_text(now, max, low)).color(if low { theme::live() } else { theme::text() }), None);
                if low {
                    row = row.hint("The graphics card is running at a low clock while busy, which makes it slower and look more loaded than it is. In the NVIDIA Control Panel, Manage 3D settings, Program Settings, add Ferrous Studio and set Power management mode to Prefer maximum performance.");
                }
                g.push(row);
            }
        }
        if on("gpu_engines") {
            if let Some(line) = gpu_engines_line(&sys.own_gpu_engines) {
                g.push(Stat::Pair("Windows GPU counter".into(), RichText::new(line).color(theme::muted()), None).hint(GPU_ENGINES_HINT));
            }
        }
        if on("sys_cpu") {
            let v = smooth.get("sys_cpu", sys.sys_cpu);
            g.push(Stat::Bar("Processor".into(), format!("{v:.1}%"), String::new(), v / 100.0, theme::accent(), Level::of(v, 70.0, 90.0)));
        }
        if on("sys_mem") {
            let pct = sys.sys_mem_used as f32 / sys.sys_mem_total.max(1) as f32 * 100.0;
            g.push(Stat::Bar("Memory".into(), fmt_bytes(sys.sys_mem_used), format!("of {}", fmt_bytes(sys.sys_mem_total)), pct / 100.0, theme::accent2(), Level::of(pct, 80.0, 92.0)));
        }
        if on("vram") {
            g.push(Stat::Pair("GPU memory".into(), RichText::new(sys.vram_used.map(fmt_bytes).unwrap_or_else(|| "n/a".into())), None));
        }
        groups.push(("This PC", g));

        let mut g = Vec::new();
        if on("disk_free") {
            g.push(Stat::Pair("Free space".into(), RichText::new(sys.disk_free.map(fmt_bytes).unwrap_or_else(|| "unknown".into())), None).hint("On the drive recordings are saved to."));
        }
        if on("rec_left") {
            let kbps = if st.recording.active && st.recording.bitrate_kbps > 0.0 { st.recording.bitrate_kbps } else { s.record_kbps_setting as f32 };
            let left = sys.disk_free.map(|b| b as f32 * 8.0 / 1000.0 / kbps.max(1.0));
            g.push(Stat::Pair("Room to record".into(), match left {
                Some(secs) => RichText::new(recording_left_text(secs)).color(if secs < 1800.0 { theme::live() } else { theme::text() }),
                None => RichText::new("unknown"),
            }, Some(format!("at {:.0} Mbps", kbps / 1000.0))));
        }
        groups.push(("Storage", g));
        groups.retain(|(_, g)| !g.is_empty());

        // Nothing left to show: every readout was switched off under "Choose stats". A quiet hint
        // instead of a blank body between the health pill and the bottom of the dock. The sections
        // below the columns count as readouts too, so the hint only appears when all of them are off.
        let sections_on = on("outputs")
            || (on("audio_buffers") && !s.channels.is_empty())
            || on("links")
            || on("remote");
        if groups.is_empty() && !sections_on {
            empty_state(ui, "Nothing selected. Pick what to show in Choose stats.");
            return;
        }

        if !groups.is_empty() {
            view::stat_cards(ui, groups);
        }
        if on("outputs") {
            view::outputs(ui, &output_rows(s));
        }
        if on("audio_buffers") && !s.channels.is_empty() {
            crate::kit::card(ui, |ui| {
                let sound = theme::hue::teal();
                crate::kit::heading(ui, crate::icons::Icon::Waves, sound, "Sound waiting to be mixed", |_| {});
                ui.spacing_mut().item_spacing.y = 0.0;
                for (name, ms, active) in s.channels {
                    let value = if *active {
                        RichText::new(audio_buffer_text(*ms))
                            .color(audio_buffer_level(*ms).ink(theme::text()))
                    } else {
                        RichText::new("no input").color(theme::muted())
                    };
                    stat_row(ui, name, value, None);
                }
            });
        }
        if on("links") && (!s.links.is_empty() || !s.receivers.is_empty()) {
            // AUDIT-LINK-FULL L12: one honest summary line, and the per-Link detail opens on hover
            // or as soon as anything asks for attention. Nothing here is green unless a session is
            // actually live (C10).
            let health = link_health(s.links, s.receivers);
            crate::kit::card(ui, |ui| {
            let link = theme::hue::teal();
            crate::kit::heading(ui, crate::icons::Icon::Link, link, "Ferrous Link", |_| {});
            let resp = link_health_row(ui, &health);
            let expanded = !health.compact || resp.hovered();
            if expanded {
                if !s.links.is_empty() {
                    ui.add_space(theme::SPACE_XS);
                    stat_header(ui, "Ferrous Link outputs");
                    ui.add_space(theme::SPACE_XS);
                    if ui.available_width() < 520.0 {
                        for (name, port, st) in s.links {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                                ui.add(egui::Label::new(RichText::new(format!("{name} :{port}")).font(theme::font_ui(theme::TYPE_BODY)).strong().color(theme::text())).truncate());
                                ui.label(RichText::new(format!("{} receivers", st.clients.load(Relaxed))).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::faint()));
                                ui.label(RichText::new(format!("{:.1} Mbps", st.kbps.load(Relaxed) as f32 / 1000.0)).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::faint()));
                                let q = st.quality.load(Relaxed);
                                let codec = st.codec();
                                ui.label(RichText::new(link_codec_short(codec, q)).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::faint()))
                                    .on_hover_text(link_codec_line(codec, q));
                                ui.label(RichText::new(format!("{} dropped / {} skipped", st.frames_dropped.load(Relaxed), st.frames_skipped.load(Relaxed))).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::faint()))
                                    .on_hover_text(LINK_DROPS_HINT);
                            });
                        }
                    } else {
                        egui::Grid::new("links_grid").num_columns(5).spacing([theme::SPACE_M, 6.0]).show(ui, |ui| {
                            for h in ["Link", "Receivers", "Bandwidth", "Codec", "Dropped / skipped"] {
                                let head = ui.label(RichText::new(h.to_uppercase()).font(theme::font_ui(theme::TYPE_MICRO)).strong().color(theme::muted()));
                                if h == "Dropped / skipped" {
                                    head.on_hover_text(LINK_DROPS_HINT);
                                } else if h == "Codec" {
                                    head.on_hover_text(LINK_CODEC_HINT);
                                }
                            }
                            ui.end_row();
                            for (name, port, st) in s.links {
                                ui.label(RichText::new(format!("{name} :{port}")).font(theme::font_ui(theme::TYPE_BODY)).color(theme::text()));
                                ui.label(RichText::new(st.clients.load(Relaxed).to_string()).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::text()));
                                ui.label(RichText::new(format!("{:.1} Mbps", st.kbps.load(Relaxed) as f32 / 1000.0)).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::text()));
                                let q = st.quality.load(Relaxed);
                                let codec = st.codec();
                                ui.label(RichText::new(link_codec_short(codec, q)).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::text()))
                                    .on_hover_text(link_codec_line(codec, q));
                                ui.label(RichText::new(format!("{} / {}", st.frames_dropped.load(Relaxed), st.frames_skipped.load(Relaxed))).font(theme::font_mono(theme::TYPE_MICRO)).color(theme::text()));
                                ui.end_row();
                            }
                        });
                    }
                    for (name, port, st) in s.links {
                        link_detail(ui, name, *port, st, link_peer_receiver(name, s.receivers));
                    }
                }
                if s.receivers.is_empty() {
                    section_hint(
                        ui,
                        "No Link receiver connected. Its session state, hand-off latency, drops and reconnect counts appear here when one is.",
                    );
                } else {
                    ui.add_space(theme::SPACE_M);
                    stat_header(ui, "Ferrous Link receivers");
                    ui.add_space(theme::SPACE_XS);
                    for r in s.receivers {
                        link_receiver_detail(ui, r);
                    }
                }
            }
            });
        } else if on("links") {
            // The section is on and there is nothing to report yet: say so in one quiet line
            // rather than leaving the dock with a gap where the Link rows would be.
            section_hint(ui, "No Ferrous Link outputs or receivers on this PC.");
        }
        if on("remote") {
            crate::kit::note(ui, &match s.remote_clients {
                Some(1) => "1 device is connected for remote control".to_owned(),
                Some(n) => format!("{n} devices are connected for remote control"),
                None => "Remote control is off".to_owned(),
            });
        }
    });
}

// ---------------------------------------------------------------- performance

#[derive(Default)]
pub struct PerfState {
    cpu: HashMap<u64, History>,
    gpu: HashMap<u64, History>,
    proc_cpu: HashMap<String, History>,
    total_cpu: History,
    total_gpu: History,
    /// Ferrous Studio's own share of the card, measured.
    own_gpu: History,
    last_sample: Option<Instant>,
    sort_by_cost: bool,
    /// The source whose own graphs are open.
    open: Option<u64>,
}

pub struct PerfRow {
    pub id: u64,
    pub scene: String,
    pub name: String,
    pub kind: &'static str,
    /// Its icon and colour, as in the Sources list.
    pub look: (crate::icons::Icon, Color32),
    pub perf: SourcePerf,
}

/// CPU % of one core implied by `ms` of work per frame at `fps`.
fn ms_to_core_pct(ms: f32, fps: f32) -> f32 {
    ms * fps / 10.0
}

#[allow(clippy::too_many_arguments)]
pub fn perf_dock(
    ui: &mut egui::Ui,
    st: &mut PerfState,
    rows: &[PerfRow],
    outputs: &[(String, u32)],
    sys: &Snapshot,
    status: &EngineStatus,
    cfg: &mut UiSettings,
    smooth: &mut Smooth,
) {
    let fps = status.fps.max(1.0);
    // Sample histories at the input period (1 Hz, the rate the counters move).
    if st.last_sample.is_none_or(|t| t.elapsed() >= INPUT_PERIOD) {
        st.last_sample = Some(Instant::now());
        for r in rows {
            let helper: f32 = r
                .perf
                .pids
                .iter()
                .filter_map(|p| sys.per_pid.get(p))
                .map(|p| p.cpu)
                .sum();
            st.cpu
                .entry(r.id)
                .or_default()
                .push(ms_to_core_pct(r.perf.source_ms + r.perf.composite_ms, fps) + helper);
            st.gpu
                .entry(r.id)
                .or_default()
                // Measured compositing time only. A helper process's Windows counter used to be added
                // here: a different unit, and often a far larger number.
                .push(r.perf.gpu_ms.map(|g| g * fps / 10.0).unwrap_or(0.0));
        }
        for (label, pid) in outputs {
            st.proc_cpu
                .entry(label.clone())
                .or_default()
                .push(sys.per_pid.get(pid).map(|p| p.cpu).unwrap_or(0.0));
        }
        // Drop the history of sources and outputs that no longer exist.
        st.cpu.retain(|id, _| rows.iter().any(|r| r.id == *id));
        st.gpu.retain(|id, _| rows.iter().any(|r| r.id == *id));
        st.proc_cpu
            .retain(|label, _| outputs.iter().any(|(l, _)| l == label));
        smooth.retain(|k| {
            if outputs.iter().any(|(l, _)| l == k) {
                return true;
            }
            // Per-source keys are a letter plus the source id ("s12", "c12", "g12", "h12").
            match k
                .strip_prefix(['s', 'c', 'g', 'h'])
                .and_then(|n| n.parse::<u64>().ok())
            {
                Some(id) => rows.iter().any(|r| r.id == id),
                None => true,
            }
        });
        // Lightly smoothed: raw 4 Hz samples of a whole process jitter more than they inform.
        let ease = |h: &History, v: f32| {
            if h.0.is_empty() {
                v
            } else {
                h.last() * 0.6 + v * 0.4
            }
        };
        let (cpu, gpu) = (
            ease(&st.total_cpu, sys.own.cpu),
            ease(&st.total_gpu, sys.gpu.unwrap_or(0.0)),
        );
        st.total_cpu.push(cpu);
        st.total_gpu.push(gpu);
        let own = ease(
            &st.own_gpu,
            status.gpu_busy_ms_per_s.map_or(0.0, gpu_busy_percent),
        );
        st.own_gpu.push(own);
    }
    let cores = sys.cores.max(1) as f32;
    let own_pct = smooth.get("perf_own", sys.own.cpu) / cores;
    let gpu_now = sys.gpu.map(|g| smooth.get("perf_gpu", g));
    let busy = status
        .gpu_busy_ms_per_s
        .map(|ms| gpu_busy_percent(smooth.get("perf_gpu_busy", ms)));
    let encoder = sys.gpu_encoder.map(|e| smooth.get("perf_encoder", e));
    if !theme::is_in_dock() {
        stat_header(ui, "Performance Monitor");
    }
    let mut list: Vec<view::Cost> = rows
        .iter()
        .map(|r| {
            let helpers: Vec<_> = r
                .perf
                .pids
                .iter()
                .filter_map(|p| sys.per_pid.get(p))
                .collect();
            view::Cost {
                row: r,
                capture: smooth.get(&format!("s{}", r.id), r.perf.source_ms),
                drawing: smooth.get(&format!("c{}", r.id), r.perf.composite_ms),
                gpu: r.perf.gpu_ms,
                helper: (!helpers.is_empty()).then(|| {
                    let cpu = helpers.iter().map(|p| p.cpu).sum();
                    (cpu, helpers.iter().map(|p| p.mem_bytes).sum())
                }),
            }
        })
        .collect();
    if st.sort_by_cost {
        list.sort_by(|a, b| (b.capture + b.drawing).total_cmp(&(a.capture + a.drawing)));
    }
    let helpers: Vec<(String, f32, u64)> = outputs
        .iter()
        .map(|(name, pid)| {
            let p = sys.per_pid.get(pid).copied().unwrap_or_default();
            (name.clone(), smooth.get(name, p.cpu), p.mem_bytes)
        })
        .collect();
    egui::ScrollArea::vertical().id_salt("perf_scroll").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        view::figures(ui, busy, gpu_now, encoder, own_pct);
        let of = |h: &History, by: f32| h.0.iter().map(|v| v / by).collect();
        let mut lines = vec![view::Line {
            name: "Ferrous GPU",
            ink: theme::ok(),
            values: of(&st.own_gpu, 1.0),
        }];
        if gpu_now.is_some() {
            lines.push(view::Line {
                name: "Whole card",
                ink: theme::hue::cyan(),
                values: of(&st.total_gpu, 1.0),
            });
        }
        lines.push(view::Line {
            name: "Ferrous CPU",
            ink: theme::accent(),
            values: of(&st.total_cpu, cores),
        });
        view::last_minute(ui, &lines, 130.0);
        view::costs(ui, st, &list, &mut cfg.perf_current_scene_only, fps);
        view::helpers(ui, st, &helpers);
        let windows = gpu_engines_line(&sys.own_gpu_engines)
            .map(|l| format!("Windows' own counter for this app right now: {l}\n\n{GPU_ENGINES_HINT}"));
        view::tip(
            ui,
            "These are Ferrous Studio's own measurements. Task Manager can show far higher numbers for this app than the graphics card is really doing.",
            windows.as_deref(),
        );
    });
}

// ------------------------------------------------------------ multiview live grid

/// The live Multiview dock (P1-6, tier (b)): the engine composes one picture per tile into one
/// sheet ring, and this dock draws that one texture as N cells.
///
/// The dock owns its tile config (one tile per scene by default, tile size `canvas / 4`, fit
/// `contain`, 30 fps) and builds the engine's [`MultiviewGrid`] from it as a pure function. It has
/// no timer: the app repaints on the engine's frame notification, which is also the sheet's
/// cadence.
///
/// **Two halves, split on purpose.** [`MultiviewDock::sync`] is the only writer (apply the
/// request, or withdraw it, from the caller's `visible`/`present_sheet` answers);
/// [`multiview_dock`] is the painter and writes nothing at all, so the dock cannot open a grid for
/// a picture nobody draws. `Engine::set_multiview_sheet_displayed` is the shell's own statement
/// about its window and is made by `app.rs` next to these calls, never here.
///
/// **Wiring (owed: `app.rs` is outside this change).** The classic shell has no Multiview *dock*:
/// its only multiview UI is the separate viewport window in `app.rs` (`multiview_window`). The body
/// is ready for `App::dock_contents` once a `Dock::Multiview` variant exists; the exact diff is in
/// `docs/archive/wip/perf/MULTIVIEW-DESIGN.md` 10.7 ("The app-side diff"). Until it is wired:
/// `present_sheet` is false, no grid is requested (a sheet nobody presents would compose once and
/// start the off-air tile sources for no picture), and every tile honestly draws the programme the
/// shell already has. With it wired, a live sheet is drawn with **one** texture and a per-cell uv,
/// and the cells come from the request the engine applied, never from this file's config.
#[allow(dead_code)] // Unwired until app.rs gains the call site above; every path here is tested.
pub mod multiview {
    use eframe::egui::{self, Align2, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2};
    use ferrous_core::SceneCollection;
    use ferrous_engine::{
        Engine, MultiviewFit, MultiviewGrid, MultiviewStatus, MultiviewTileRequest,
        MultiviewTileSource,
    };

    use crate::theme;

    use super::empty_state;

    /// The engine's bound (`ferrous-multiview`'s 6 x 6): a larger grid is a refused config.
    pub const MAX_TILES: u32 = 36;
    /// The widest grid the config document allows.
    pub const MAX_COLUMNS: u32 = 6;
    /// `MultiviewGrid::tile_width`'s lower bound (the sheet contract's `MIN_TILE_W`).
    pub const MIN_TILE_W: u32 = 16;
    /// `MultiviewGrid::tile_width`'s upper bound (the sheet contract's `MAX_TILE_W`).
    pub const MAX_TILE_W: u32 = 4096;
    /// The dock's default cadence: the grid's fps gate, not the render loop's rate.
    pub const DEFAULT_FPS: u32 = 30;
    /// The design's tile-size rule: the preview kernel averages 4 x 4 taps, so a tile picture is
    /// `canvas_width / 4` wide at most.
    pub const TILE_DIVISOR: u32 = 4;
    /// Consumers the sheet generation serves. The egui shell samples a window texture and never
    /// leases the D3D12 ring, so one (the first-frame exception) is all the request needs.
    const CONSUMERS: u32 = 1;

    /// One tile of the dock: what the tile shows.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum MultiviewTile {
        /// The scene's first drawable item (tier (b)'s shape; not a scene composition).
        Scene(String),
        /// One scene item, by id.
        Item(u64),
    }

    impl MultiviewTile {
        fn source(&self) -> MultiviewTileSource {
            match self {
                Self::Scene(name) => MultiviewTileSource::Scene(name.clone()),
                Self::Item(id) => MultiviewTileSource::Item(*id),
            }
        }

        /// The tile's label: the scene name, or the item id. Never a scene composite's name.
        pub fn label(&self) -> String {
            match self {
                Self::Scene(name) => name.clone(),
                Self::Item(id) => format!("item {id}"),
            }
        }
    }

    /// What the dock asks the engine for on one frame.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Plan {
        /// The dock is closed, hidden, minimised, or cannot present the sheet: send nothing, and
        /// withdraw a request that was applied earlier.
        Withdraw,
        /// The dock is on screen: compose this grid.
        Grid(MultiviewGrid),
    }

    /// The dock's own tile configuration, and the request the engine is holding from it.
    #[derive(Clone, Debug)]
    pub struct MultiviewDock {
        pub tiles: Vec<MultiviewTile>,
        /// Cells per row (`clamp(1..=MAX_COLUMNS)` when the request is built).
        pub columns: u32,
        /// Tile picture width. `0` = `canvas_width / TILE_DIVISOR` (480 px on a 1920 canvas).
        pub tile_width: u32,
        pub fit: MultiviewFit,
        pub max_fps: u32,
        /// The caller's per-tile serial, shared by every tile of the request. Bump it with
        /// [`MultiviewDock::touch`] when a config change must redraw tiles whose layers compare
        /// equal; the engine bumps its own generation when a tile starts naming another source.
        pub serial: u64,
        /// The request the engine holds from this dock (`None` = withdrawn). Not config.
        applied: Option<MultiviewGrid>,
    }

    impl MultiviewDock {
        /// One tile per scene, in scene order, in the grid shape the classic Multiview window
        /// draws (2/3/4 columns by count).
        pub fn from_scenes(scenes: &SceneCollection) -> Self {
            Self::new(
                scenes
                    .scenes
                    .iter()
                    .map(|s| MultiviewTile::Scene(s.name.clone()))
                    .collect(),
            )
        }

        /// A dock over `tiles` with the design's defaults: `contain`, 30 fps, a tile picture
        /// `canvas / 4` wide (derived at request time).
        pub fn new(tiles: Vec<MultiviewTile>) -> Self {
            Self {
                columns: default_columns(tiles.len()),
                tile_width: 0,
                fit: MultiviewFit::Contain,
                max_fps: DEFAULT_FPS,
                serial: 0,
                tiles,
                applied: None,
            }
        }

        /// The cells as text, for the accessibility tree: the tile picture itself is an image, so
        /// its cell state is exposed as `Multiview cell 1: Scene 1` rather than as a picture role.
        pub fn accessible_cells(&self) -> Vec<String> {
            self.tiles
                .iter()
                .enumerate()
                .map(|(index, tile)| format!("Multiview cell {}: {}", index + 1, tile.label()))
                .collect()
        }

        /// Bumps the request serial: the next frame redraws every tile even if its inputs compare
        /// equal. Call it after changing `tiles`, `fit` or `columns` in place.
        pub fn touch(&mut self) {
            self.serial = self.serial.wrapping_add(1);
        }

        /// Replaces the tile list and bumps the serial when it actually changed.
        ///
        /// The default grid is a function of the tile count (`2/3/4` columns), so the shape is
        /// recomputed when the count changes: a dock created before the first scene was known
        /// (one column) would otherwise stay a 1 x N strip. A rename (same count) keeps the
        /// shape, and `fit_columns` may refine it from the window's aspect on the next draw.
        pub fn set_tiles(&mut self, tiles: Vec<MultiviewTile>) {
            if self.tiles != tiles {
                if self.tiles.len() != tiles.len() {
                    self.columns = default_columns(tiles.len());
                }
                self.tiles = tiles;
                self.touch();
            }
        }

        /// The engine request this config describes, or `None` when there is nothing to compose.
        ///
        /// Pure and deterministic: the tests pin the tile size, columns/rows, fit, serials and
        /// source mapping without a GPU or an engine.
        pub fn request(&self, canvas: (u32, u32)) -> Option<MultiviewGrid> {
            let (columns, rows, count) = self.shape();
            if canvas.0 == 0 || canvas.1 == 0 || count == 0 {
                return None;
            }
            let tiles = self
                .tiles
                .iter()
                .take(count as usize)
                .enumerate()
                .map(|(i, tile)| MultiviewTileRequest {
                    index: i as u32,
                    source: tile.source(),
                    fit: self.fit,
                    serial: self.serial,
                })
                .collect();
            let grid = MultiviewGrid {
                tile_width: tile_width_for(self.tile_width, canvas),
                // Derived by the engine from the canvas aspect, rounded to even: the tile is a
                // scaled copy of the canvas, not a cropped one.
                tile_height: 0,
                columns,
                rows,
                max_fps: self.max_fps.clamp(1, 240),
                consumers: CONSUMERS,
                tiles,
            };
            grid.sheet_size(canvas)?;
            Some(grid)
        }

        /// The dock's grid shape for drawing: `(columns, rows, tile count)`. The one arithmetic
        /// [`Self::request`] and the painter share, and it does not depend on whether the engine
        /// request is applied (the programme stopgap and the schematic draw these cells too).
        pub fn shape(&self) -> (u32, u32, u32) {
            let columns = self.columns.clamp(1, MAX_COLUMNS);
            let count = u32::try_from(self.tiles.len())
                .unwrap_or(u32::MAX)
                .min(MAX_TILES);
            (columns, count.div_ceil(columns).max(1), count)
        }

        /// The engine action for one frame.
        ///
        /// The grid is requested only while the dock is on screen **and** the shell can present
        /// the sheet: a request whose picture nobody draws still starts the tiles' off-air
        /// sources (the honest cost of tier (b)) for nothing, which the GPU budget rejects
        /// (`MULTIVIEW-DESIGN.md` 6.1/6.2, `GPU-BUDGET.md` 2). `present_sheet` is the shell's
        /// answer, not this frame's publication.
        pub fn plan(&self, visible: bool, present_sheet: bool, canvas: (u32, u32)) -> Plan {
            if !visible || !present_sheet {
                return Plan::Withdraw;
            }
            self.request(canvas).map_or(Plan::Withdraw, Plan::Grid)
        }

        /// Applies `plan` to the engine, sending only changes. A withdraw that was never applied
        /// sends nothing at all; an applied one sends exactly one `None` (the idle rule).
        pub fn apply<S: MultiviewSink + ?Sized>(
            &mut self,
            engine: &S,
            plan: &Plan,
        ) -> MultiviewStatus {
            match plan {
                Plan::Withdraw => {
                    if self.applied.take().is_some() {
                        engine.set_grid(None);
                    }
                    MultiviewStatus::default()
                }
                Plan::Grid(grid) => {
                    if self.applied.as_ref() != Some(grid) {
                        engine.set_grid(Some(grid.clone()));
                        self.applied = Some(grid.clone());
                    }
                    engine.status()
                }
            }
        }

        /// Withdraws the grid. Call it on the dock's close/hide path, including when the dock is
        /// not being drawn; it is the one engine call a closed dock can make, and only if it had
        /// a request applied.
        pub fn withdraw<S: MultiviewSink + ?Sized>(&mut self, engine: &S) {
            let _ = self.apply(engine, &Plan::Withdraw);
        }

        /// The dock's one write per frame: applies this frame's request (or withdraws it) from the
        /// caller's answers and hands back the status the engine reports.
        ///
        /// `visible` is the shell's own (tab current, not minimised/hidden/on screen);
        /// `present_sheet` is its answer to "can this shell draw the tile sheet" (see
        /// [`MultiviewView::present_sheet`]). The painter ([`multiview_dock`]) calls this never: it
        /// writes nothing, so the shell keeps both calls in one place and the dock cannot open a
        /// grid for a picture nobody draws.
        ///
        /// It is deliberately **not** `Engine::set_multiview_sheet_displayed`: whether the sheet is
        /// on screen is the shell's statement about its own window, made once per frame next to
        /// this call (see `MULTIVIEW-DESIGN.md` 10.7).
        pub fn sync<S: MultiviewSink + ?Sized>(
            &mut self,
            engine: &S,
            visible: bool,
            present_sheet: bool,
            canvas: (u32, u32),
        ) -> MultiviewStatus {
            let plan = self.plan(visible, present_sheet, canvas);
            self.apply(engine, &plan)
        }
    }

    /// The exact engine surface the dock uses. There is deliberately no acquire/release here:
    /// the egui shell samples a window texture, so the dock cannot lease the sheet ring. The
    /// unit test implements this trait to prove the closed-dock call sequence.
    pub trait MultiviewSink {
        fn set_grid(&self, grid: Option<MultiviewGrid>);
        fn status(&self) -> MultiviewStatus;
    }

    impl MultiviewSink for Engine {
        fn set_grid(&self, grid: Option<MultiviewGrid>) {
            self.set_multiview_grid(grid);
        }

        fn status(&self) -> MultiviewStatus {
            self.multiview_status()
        }
    }

    /// The engine's sheet as an egui texture: one texture for every cell, at the sheet's own
    /// pixel size. Registered by `app.rs` from the engine's window texture (see the module note).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct MultiviewSheetTexture {
        pub texture: egui::TextureId,
        pub size: (u32, u32),
    }

    /// What the shell can hand the dock this frame.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct MultiviewView {
        /// The dock is open and its tab is current (and, if floating, not minimised/hidden).
        pub open: bool,
        /// The shell can present the engine's tile sheet at all (the window-texture hook exists
        /// and its registration is wired), even before the first sheet frame lands.
        pub present_sheet: bool,
        /// The programme picture the shell already draws; the honest stopgap.
        pub programme: Option<egui::TextureId>,
        /// The sheet texture, once one has been registered.
        pub sheet: Option<MultiviewSheetTexture>,
    }

    /// A cell of the sheet: its pixel rectangle and the uv to sample for it. The same row-major
    /// arithmetic as the engine's `tile_cell` and the Qt item's `index % columns`,
    /// `index / columns`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SheetCell {
        pub index: u32,
        /// `[x, y, width, height]` in sheet pixels.
        pub dest: [u32; 4],
        /// `[u0, v0, u1, v1]` in the sheet texture.
        pub uv: [f32; 4],
    }

    /// The sheet's cells, row-major, from the request the **engine applied** and the size it
    /// reports as composed (`MultiviewStatus::sheet`). No second grid: a cell is exactly its
    /// tile's rectangle in that sheet, and the tile size is the composed sheet divided by the
    /// applied grid's shape — so the dock cannot sample a cell the sheet did not compose, and a
    /// tile height the engine derived from the canvas needs no second derivation here.
    ///
    /// The engine's [`MultiviewGrid`] documents the rule (`MultiviewTileRequest::index`: cells are
    /// laid out `columns` wide); this is that arithmetic applied to the engine's own numbers, the
    /// same one `tile_cell` uses to compose.
    pub fn sheet_cells(grid: &MultiviewGrid, sheet: (u32, u32)) -> Vec<SheetCell> {
        let columns = grid.columns.max(1);
        let rows = grid.rows.max(1);
        let (sheet_w, sheet_h) = sheet;
        if sheet_w == 0 || sheet_h == 0 {
            return Vec::new();
        }
        let tile = (sheet_w / columns, sheet_h / rows);
        if tile.0 == 0 || tile.1 == 0 {
            return Vec::new();
        }
        grid.tiles
            .iter()
            .filter_map(|request| {
                let index = request.index;
                if index >= columns.saturating_mul(rows) {
                    return None;
                }
                let x = (index % columns) * tile.0;
                let y = (index / columns) * tile.1;
                Some(SheetCell {
                    index,
                    dest: [x, y, tile.0, tile.1],
                    uv: [
                        x as f32 / sheet_w as f32,
                        y as f32 / sheet_h as f32,
                        (x + tile.0) as f32 / sheet_w as f32,
                        (y + tile.1) as f32 / sheet_h as f32,
                    ],
                })
            })
            .collect()
    }

    /// The picture the tile area draws this frame.
    #[derive(Clone, Debug, PartialEq)]
    pub enum TileSource {
        /// The engine's live sheet: **one** texture, one uv per cell, nothing copied to the CPU.
        Sheet {
            texture: egui::TextureId,
            size: (u32, u32),
            cells: Vec<SheetCell>,
        },
        /// The programme canvas, drawn whole in every cell: the honest stopgap.
        Programme(egui::TextureId),
        /// No picture at all: the grid is drawn as a schematic.
        Schematic,
    }

    /// [`TileSource`] plus whether the sheet is owed: the shell can present it but no presentable
    /// publication has arrived yet (the dock says so instead of showing an older sheet).
    #[derive(Clone, Debug, PartialEq)]
    pub struct TilePicture {
        pub source: TileSource,
        pub waiting: bool,
    }

    impl TilePicture {
        /// The sheet texture and its cells, when this frame draws a live sheet.
        pub fn live_sheet(&self) -> Option<(egui::TextureId, (u32, u32), &[SheetCell])> {
            match &self.source {
                TileSource::Sheet {
                    texture,
                    size,
                    cells,
                } => Some((*texture, *size, cells)),
                _ => None,
            }
        }
    }

    /// What the tile area draws, from the shell's view and what the **engine** reports.
    ///
    /// A sheet is drawn only when the engine corroborates it: the grid request is applied, the
    /// engine reports a composed sheet of exactly the texture's size, and that size divides into
    /// the grid's `columns x rows` (so a cell's uv is exact). Anything else — no texture yet, a
    /// texture registered for a previous layout, a withdrawn grid, a device rebuild — is never
    /// shown as if it were live: the dock falls back to the programme picture and sets `waiting`.
    ///
    /// Pure by construction: no rendering, no engine writes, no lifecycle.
    pub fn tile_picture(
        view: &MultiviewView,
        applied: Option<&MultiviewGrid>,
        status: &MultiviewStatus,
    ) -> TilePicture {
        if let (Some(sheet), Some(grid)) = (view.sheet, applied) {
            let (sheet_w, sheet_h) = sheet.size;
            let columns = grid.columns.max(1);
            let rows = grid.rows.max(1);
            let corroborated = view.present_sheet
                && status.active
                && status.serial.is_some()
                && status.sheet == Some(sheet.size)
                && sheet_w > 0
                && sheet_h > 0
                && sheet_w % columns == 0
                && sheet_h % rows == 0;
            if corroborated {
                return TilePicture {
                    source: TileSource::Sheet {
                        texture: sheet.texture,
                        size: sheet.size,
                        cells: sheet_cells(grid, sheet.size),
                    },
                    waiting: false,
                };
            }
        }
        let source = match view.programme {
            Some(programme) => TileSource::Programme(programme),
            None => TileSource::Schematic,
        };
        TilePicture {
            source,
            // The shell can present the sheet but there is nothing presentable: say so rather
            // than let the stopgap look live.
            waiting: view.present_sheet,
        }
    }

    /// The dock's own visibility rule: open, its tab current (`open`), the window not minimised,
    /// and the body actually on screen. "Covered by another window" is not knowable from egui and
    /// is not claimed (`MULTIVIEW-DESIGN.md` 9.6 item 5).
    pub fn dock_visible(open: bool, minimised: bool, on_screen: bool) -> bool {
        open && !minimised && on_screen
    }

    /// Where each tile's picture is on the engine's one sheet texture, when it has one to show.
    pub fn live_pictures(
        engine: &Engine,
        view: &MultiviewView,
    ) -> Option<(egui::TextureId, Vec<(usize, Rect)>)> {
        let applied = engine.multiview_grid();
        let status = engine.multiview_status();
        let picture = tile_picture(view, applied.as_ref(), &status);
        let (texture, _, cells) = picture.live_sheet()?;
        let at = |c: &SheetCell| {
            let [u0, v0, u1, v1] = c.uv;
            Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v1))
        };
        Some((
            texture,
            cells.iter().map(|c| (c.index as usize, at(c))).collect(),
        ))
    }

    /// Draws the dock from what it is given: the shell's [`MultiviewView`] and what the engine
    /// **reports** (`Engine::multiview_grid`, `Engine::multiview_status`). It writes nothing — the
    /// request is [`MultiviewDock::sync`]'s job and "the dock is on screen" is
    /// `Engine::set_multiview_sheet_displayed`'s, both called by `app.rs` — it acquires no ring and
    /// starts no timer, so the painter is a pure function of state plus a few `painter.image` calls.
    pub fn multiview_dock(
        ui: &mut egui::Ui,
        dock: &MultiviewDock,
        engine: &Engine,
        canvas: (u32, u32),
        view: MultiviewView,
    ) -> MultiviewStatus {
        let minimised = ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false));
        let visible = dock_visible(view.open, minimised, ui.is_rect_visible(ui.max_rect()));
        let applied = engine.multiview_grid();
        let status = engine.multiview_status();
        if !visible {
            return status;
        }

        let picture = tile_picture(&view, applied.as_ref(), &status);
        // The fallback and the schematic use the dock's own shape (the grid it asks for); a live
        // sheet uses the cells of the request the engine applied (see `sheet_cells`).
        let (columns, rows, count) = dock.shape();
        let sheet_up = picture.live_sheet().is_some();

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            if sheet_up {
                chip(ui, "live tile sheet", theme::ok()).on_hover_text(
                    "Each tile is the source the tile names, composed alone at tile size by the \
                     engine and sampled from one sheet texture. A scene tile is that scene's first \
                     drawable source, not a composition of the whole scene.",
                );
            } else if view.present_sheet && view.programme.is_some() {
                chip(ui, "programme", theme::accent()).on_hover_text(
                    "Every tile shows the programme canvas. This is the honest fallback: the \
                     engine's per-tile sheet is requested, but no sheet frame the dock can draw \
                     has arrived yet, so the tiles are not labelled as per-scene pictures.",
                );
            } else if view.programme.is_some() {
                chip(ui, "programme", theme::accent()).on_hover_text(
                    "Every tile shows the programme canvas. This is the honest fallback: this \
                     shell cannot present the engine's per-tile sheet yet, so the tiles are not \
                     labelled as per-scene pictures.",
                );
            } else {
                chip(ui, "schematic", theme::muted()).on_hover_text(
                    "What the grid will show: one cell per tile. No picture is available yet.",
                );
            }
            if count > 0 {
                ui.label(
                    RichText::new(format!(
                        "{columns}x{rows} \u{b7} {count} tiles \u{b7} {} fps",
                        dock.max_fps.clamp(1, 240)
                    ))
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(theme::faint()),
                );
            }
            if let Some(ms) = status.per_tile_gpu_ms() {
                ui.label(
                    RichText::new(format!("{ms:.4} ms/tile"))
                        .font(theme::font_mono(theme::TYPE_MICRO))
                        .color(theme::faint()),
                )
                .on_hover_text(
                    "The sheet pass's GPU time divided by the cells it drew (the measured tier-(b) \
                     cost is 0.0021 ms/tile at 480x270).",
                );
            }
        });

        if !sheet_up {
            let note = if !picture.waiting {
                // The shell never asked for a sheet (it cannot present one): no note is owed.
                "programme in every tile: this shell cannot present the engine's tile sheet yet"
            } else if status.reason.is_some() {
                "waiting for the tile sheet"
            } else if view.sheet.is_some() {
                // A texture is in hand but the engine does not corroborate it (another layout, a
                // fresh request, a device rebuild): never draw it as if it were live.
                "waiting for the tile sheet: the picture in hand belongs to another layout"
            } else {
                "waiting for the tile sheet's first frame"
            };
            ui.add(
                egui::Label::new(
                    RichText::new(note)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::faint()),
                )
                .truncate(),
            );
            if let Some(reason) = status.reason.as_deref().filter(|_| picture.waiting) {
                ui.add(
                    egui::Label::new(
                        RichText::new(reason)
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::warn()),
                    )
                    .truncate(),
                );
            }
        }

        if count == 0 {
            // One scene becomes one tile, so no tiles means nothing to watch yet. Say it in the
            // picture area instead of drawing a single empty cell.
            empty_state(ui, "No tiles yet: each scene becomes one tile.");
            return status;
        }
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return status;
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, theme::radius_card(), theme::bg());

        if let Some((texture, size, cells)) = picture.live_sheet() {
            // Letterboxed by the sheet's **own** aspect (the size the engine composed), and each
            // cell draws its own uv of the one texture: no layout is derived here.
            let sheet_rect = letterbox(rect, size.0.max(1) as f32 / size.1.max(1) as f32);
            let scale = sheet_rect.width() / size.0.max(1) as f32;
            let to_screen = |x: u32, y: u32, w: u32, h: u32| {
                Rect::from_min_size(
                    sheet_rect.min + Vec2::new(x as f32, y as f32) * scale,
                    Vec2::new(w as f32, h as f32) * scale,
                )
            };
            for cell in cells {
                let dest = to_screen(cell.dest[0], cell.dest[1], cell.dest[2], cell.dest[3]);
                let uv = Rect::from_min_max(
                    Pos2::new(cell.uv[0], cell.uv[1]),
                    Pos2::new(cell.uv[2], cell.uv[3]),
                );
                painter.image(texture, dest, uv, Color32::WHITE);
                // The same hairline a card draws, so a grid of pictures still reads as cells.
                painter.rect_stroke(
                    dest,
                    0.0,
                    Stroke::new(1.0, theme::line_soft()),
                    egui::StrokeKind::Inside,
                );
                if let Some(tile) = dock.tiles.get(cell.index as usize) {
                    tile_tag(&painter, dest, &tile.label());
                }
            }
            return status;
        }

        // The sheet's fallback shape is `columns` canvas-quarter tiles by `rows` of them, so the
        // area's aspect is the canvas's times `columns / rows`.
        let aspect = (columns as f32 * canvas.0 as f32) / (rows as f32 * canvas.1.max(1) as f32);
        let fallback_rect = letterbox(rect, aspect);
        match picture.source {
            // Stopgap: the programme, drawn whole in every cell. The chip above says so.
            TileSource::Programme(programme) => {
                let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                for (index, dest) in cell_places(columns, rows, fallback_rect, count) {
                    painter.image(programme, dest, full, Color32::WHITE);
                    painter.rect_stroke(
                        dest,
                        0.0,
                        Stroke::new(1.0, theme::line_soft()),
                        egui::StrokeKind::Inside,
                    );
                    if let Some(tile) = dock.tiles.get(index as usize) {
                        tile_tag(&painter, dest, &tile.label());
                    }
                }
            }
            TileSource::Schematic => {
                for (index, dest) in cell_places(columns, rows, fallback_rect, count) {
                    let cell = dest.shrink(1.0);
                    painter.rect_filled(cell, theme::radius_control(), theme::surface());
                    painter.rect_stroke(
                        cell,
                        theme::radius_control(),
                        Stroke::new(1.0, theme::line_soft()),
                        egui::StrokeKind::Inside,
                    );
                    let Some(tile) = dock.tiles.get(index as usize) else {
                        continue;
                    };
                    if cell.width() > 70.0 {
                        painter.text(
                            cell.center(),
                            Align2::CENTER_CENTER,
                            tile.label(),
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::muted(),
                        );
                    }
                }
            }
            // `live_sheet` returned above: a sheet never reaches the fallback.
            TileSource::Sheet { .. } => {}
        }

        status
    }

    /// The dock's default column count for `n` tiles: the classic Multiview window's 2/3/4.
    pub fn default_columns(n: usize) -> u32 {
        match n {
            0 | 1 => 1,
            2..=4 => 2,
            5..=9 => 3,
            _ => 4,
        }
    }

    /// The column count that fits `count` cells of `cell_aspect` (the canvas's width / height)
    /// into an `area_aspect` window. This is the **one grid rule** for the live sheet:
    ///
    /// For every `cols` in 1..=6 (with `rows = ceil(count / cols)`, `rows <= 6`) it minimises
    /// `|ln(grid_aspect / area_aspect)| + 0.12 x empty_cells`, where
    /// `grid_aspect = cell_aspect x cols / rows`. The first term is the letterboxing the grid
    /// would leave; the second is the cost of an unfilled cell, so a grid that fills the window
    /// wins over one that leaves a third of it black. A tie keeps more columns (side by side
    /// beats stacked). On a 16:9 canvas in a 16:10 window, nine tiles give 3 x 3; on a 9:16
    /// canvas in the same window they give 5 x 2, because the cells themselves stay 9:16.
    pub fn fit_columns(count: usize, cell_aspect: f32, area_aspect: f32) -> u32 {
        if count <= 1 {
            return 1;
        }
        let cell_aspect = if cell_aspect.is_finite() && cell_aspect > 0.0 {
            cell_aspect
        } else {
            16.0 / 9.0
        };
        let area_aspect = if area_aspect.is_finite() && area_aspect > 0.0 {
            area_aspect
        } else {
            cell_aspect
        };
        let count = count as u32;
        let mut best = (f32::INFINITY, 1u32);
        for cols in 1..=MAX_COLUMNS.min(count) {
            let rows = count.div_ceil(cols);
            if rows > MAX_COLUMNS {
                continue;
            }
            let grid_aspect = cell_aspect * cols as f32 / rows as f32;
            let cost = (grid_aspect / area_aspect).ln().abs()
                + 0.12 * (cols.saturating_mul(rows).saturating_sub(count) as f32);
            if cost < best.0 {
                best = (cost, cols);
            }
        }
        best.1
    }

    /// The tile picture width for a request: `canvas / TILE_DIVISOR` by default, even (the
    /// sheet's derivation rounds height to even, so a width that is already even keeps the tile
    /// a scaled copy rather than a crop), and inside the sheet contract's bounds.
    fn tile_width_for(requested: u32, canvas: (u32, u32)) -> u32 {
        let width = if requested == 0 {
            canvas.0 / TILE_DIVISOR
        } else {
            requested
        };
        (width & !1).clamp(MIN_TILE_W, MAX_TILE_W)
    }

    /// `area` letterboxed to `aspect` (width / height), centred.
    fn letterbox(area: Rect, aspect: f32) -> Rect {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect
        } else {
            1.0
        };
        let size = if area.width() / area.height().max(1.0) > aspect {
            Vec2::new(area.height() * aspect, area.height())
        } else {
            Vec2::new(area.width(), area.width() / aspect)
        };
        Rect::from_center_size(area.center(), size)
    }

    /// `count` equal cells of `area`, row-major, as `(index, rect)`.
    fn cell_places(columns: u32, rows: u32, area: Rect, count: u32) -> Vec<(u32, Rect)> {
        let columns = columns.max(1);
        let rows = rows.max(1);
        let cell = Vec2::new(area.width() / columns as f32, area.height() / rows as f32);
        (0..count.min(columns.saturating_mul(rows)))
            .map(|index| {
                let column = index % columns;
                let row = index / columns;
                (
                    index,
                    Rect::from_min_size(
                        area.min + Vec2::new(column as f32 * cell.x, row as f32 * cell.y),
                        cell,
                    ),
                )
            })
            .collect()
    }

    /// A tinted status chip: the Stats dock's own [`super::pill`], so every chip in the shell has
    /// one radius, one padding and one type size.
    fn chip(ui: &mut egui::Ui, text: &str, tone: Color32) -> egui::Response {
        super::pill(ui, text, tone)
    }

    /// A tile's name tag, top-left, on a translucent plate. The plate is capped to at most 55 % of
    /// the cell's width and a quarter of its height, and a longer name elides with `…`, so a label
    /// can never cover most of the picture it names. Skipped when the cell is too small to hold a
    /// micro line plus its inset, so a long scene name can never spill into its neighbour. Micro
    /// type in the UI face and a plate dark enough to read over any picture.
    fn tile_tag(painter: &egui::Painter, rect: Rect, label: &str) {
        let inset = theme::SPACE_XS;
        let pad = Vec2::splat(theme::SPACE_XS);
        // 64 x 32 is the smallest cell that can hold a plate at all; below a quarter of the height
        // the plate would dominate the picture, so it is dropped instead.
        if rect.width() < 64.0 || rect.height() < 32.0 {
            return;
        }
        let max_w = (rect.width() * 0.55).max(32.0);
        let mut job = egui::text::LayoutJob::simple(
            label.to_owned(),
            theme::font_ui(theme::TYPE_MICRO),
            Color32::WHITE,
            max_w,
        );
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('\u{2026}');
        let galley = painter.layout_job(job);
        let size = galley.size() + pad * 2.0;
        if size.y > rect.height() * 0.25
            || size.x + 2.0 * inset > rect.width()
            || size.y + 2.0 * inset > rect.height()
        {
            return;
        }
        let tag = Rect::from_min_size(rect.min + Vec2::splat(inset), size);
        painter.rect_filled(tag, theme::radius_control(), Color32::from_black_alpha(200));
        painter.galley(tag.min + pad, galley, Color32::WHITE);
    }

    #[cfg(test)]
    mod tests {
        use std::cell::RefCell;

        use super::*;

        fn nine() -> MultiviewDock {
            MultiviewDock::new(
                (0..9)
                    .map(|i| MultiviewTile::Scene(format!("Scene {i}")))
                    .collect(),
            )
        }

        #[test]
        fn the_request_is_canvas_over_four_contain_thirty_fps_and_row_major() {
            let dock = nine();
            assert_eq!(dock.columns, 3);
            let grid = dock.request((1920, 1080)).expect("a 9-tile grid");

            // Tile size: 1920 / 4, height derived by the engine from the canvas aspect.
            assert_eq!(grid.tile_width, 480);
            assert_eq!(grid.tile_height, 0);
            assert_eq!(grid.sheet_size((1920, 1080)), Some((1440, 810)));
            assert_eq!((grid.columns, grid.rows), (3, 3));
            assert_eq!(grid.max_fps, 30);
            assert_eq!(grid.consumers, 1);

            for (i, tile) in grid.tiles.iter().enumerate() {
                assert_eq!(tile.index, i as u32);
                assert_eq!(tile.fit, MultiviewFit::Contain);
                assert_eq!(tile.serial, 0);
                assert_eq!(
                    tile.source,
                    MultiviewTileSource::Scene(format!("Scene {i}"))
                );
            }
        }

        #[test]
        fn the_serial_is_the_docks_and_every_tile_carries_it() {
            let mut dock = nine();
            assert_eq!(dock.request((1280, 720)).unwrap().tile_width, 320);
            dock.touch();
            let grid = dock.request((1280, 720)).unwrap();
            assert!(grid.tiles.iter().all(|tile| tile.serial == 1));
            assert_eq!(grid.sheet_size((1280, 720)), Some((960, 540)));

            // Changing the tile list bumps the serial too, so a swap cannot be memoised away.
            dock.set_tiles(vec![MultiviewTile::Scene("Only".into())]);
            assert_eq!(dock.request((1280, 720)).unwrap().tiles[0].serial, 2);
        }

        #[test]
        fn the_grid_follows_the_tile_list_when_it_arrives_late() {
            // The dock is constructed before the scenes are known (`new(Vec::new())`), so its
            // shape is 1 x 1 until `set_tiles` says how many there are. It must not stay a strip.
            let mut dock = MultiviewDock::new(Vec::new());
            assert_eq!(dock.columns, 1);
            dock.set_tiles(
                (0..9)
                    .map(|i| MultiviewTile::Scene(format!("Scene {i}")))
                    .collect(),
            );
            assert_eq!(dock.columns, 3);
            assert_eq!(dock.shape(), (3, 3, 9));
        }

        #[test]
        fn the_aspect_rule_fits_the_cells_to_the_window() {
            // A landscape window around 1000 x 640 (1.563): nine 16:9 cells make a 3 x 3 grid;
            // nine 9:16 cells need 5 x 2 so the cells themselves stay portrait.
            let window = 1000.0 / 640.0;
            assert_eq!(fit_columns(9, 16.0 / 9.0, window), 3);
            assert_eq!(fit_columns(9, 9.0 / 16.0, window), 5);
            assert_eq!(fit_columns(4, 16.0 / 9.0, window), 2);
            assert_eq!(fit_columns(1, 16.0 / 9.0, window), 1);
            // Degenerate aspects fall back to the canvas aspect / one column, never a panic.
            assert!(fit_columns(9, f32::NAN, window) >= 1);
            assert!(fit_columns(9, 16.0 / 9.0, 0.0) >= 1);
        }

        #[test]
        fn rows_follow_the_tile_count_and_item_tiles_keep_their_id() {
            let dock = MultiviewDock::new(vec![
                MultiviewTile::Scene("A".into()),
                MultiviewTile::Item(42),
                MultiviewTile::Scene("C".into()),
                MultiviewTile::Item(7),
                MultiviewTile::Scene("E".into()),
            ]);
            assert_eq!(dock.columns, 3);
            let grid = dock.request((1920, 1080)).unwrap();
            assert_eq!((grid.columns, grid.rows), (3, 2));
            assert_eq!(grid.sheet_size((1920, 1080)), Some((1440, 540)));
            assert_eq!(grid.tiles[1].source, MultiviewTileSource::Item(42));
            assert_eq!(grid.tiles[4].index, 4);
        }

        #[test]
        fn a_grid_is_capped_at_thirty_six_tiles_and_six_columns() {
            let mut dock = MultiviewDock::new(
                (0..40)
                    .map(|i| MultiviewTile::Scene(format!("S{i}")))
                    .collect(),
            );
            dock.columns = 9;
            let grid = dock.request((1920, 1080)).unwrap();
            assert_eq!(grid.tiles.len(), MAX_TILES as usize);
            assert_eq!(grid.columns, MAX_COLUMNS);
            assert_eq!(grid.rows, 6);
            assert!(grid.tiles.iter().all(|tile| tile.index < MAX_TILES));
        }

        #[test]
        fn a_dock_with_nothing_to_show_requests_nothing() {
            let empty = MultiviewDock::new(Vec::new());
            assert_eq!(empty.request((1920, 1080)), None);
            assert_eq!(empty.plan(true, true, (1920, 1080)), Plan::Withdraw);

            // No canvas yet is no request either: the engine derives the tile height from it.
            assert_eq!(nine().request((0, 0)), None);
            assert_eq!(nine().request((1920, 0)), None);
        }

        #[test]
        fn the_tile_picture_is_even_and_bounded() {
            let mut dock = nine();
            dock.tile_width = 321;
            assert_eq!(dock.request((1920, 1080)).unwrap().tile_width, 320);
            dock.tile_width = 1;
            assert_eq!(dock.request((1920, 1080)).unwrap().tile_width, MIN_TILE_W);
            dock.tile_width = 99_999;
            assert_eq!(dock.request((1920, 1080)).unwrap().tile_width, MAX_TILE_W);
        }

        #[test]
        fn only_an_open_visible_dock_with_a_sheet_to_present_requests_a_grid() {
            let dock = nine();
            assert_eq!(
                dock.plan(true, true, (1920, 1080)),
                Plan::Grid(dock.request((1920, 1080)).unwrap())
            );
            // Closed/hidden, or a shell that cannot present the sheet: nothing is requested.
            assert_eq!(dock.plan(false, true, (1920, 1080)), Plan::Withdraw);
            assert_eq!(dock.plan(true, false, (1920, 1080)), Plan::Withdraw);
        }

        #[test]
        fn the_shape_is_the_docks_config_with_or_without_a_request() {
            let mut dock = MultiviewDock::new(
                (0..5)
                    .map(|i| MultiviewTile::Scene(format!("S{i}")))
                    .collect(),
            );
            assert_eq!(dock.shape(), (3, 2, 5));
            dock.columns = 2;
            assert_eq!(dock.shape(), (2, 3, 5));
            assert_eq!(MultiviewDock::new(Vec::new()).shape(), (1, 1, 0));
        }

        #[test]
        fn a_closed_hidden_or_minimised_dock_is_not_visible() {
            assert!(dock_visible(true, false, true));
            for (open, minimised, on_screen) in [
                (false, false, true),
                (true, true, true),
                (true, false, false),
                (false, false, false),
            ] {
                assert!(!dock_visible(open, minimised, on_screen));
            }
        }

        /// The idle proof, executable: a sink sees exactly the calls the dock makes. A closed
        /// dock that never applied a grid makes none at all; an applied one makes exactly one
        /// withdraw and then nothing, and no status is read. `MultiviewSink` has no acquire, so
        /// acquiring the sheet ring is not merely avoided here, it is unreachable.
        #[derive(Default)]
        struct Recorder {
            grids: RefCell<Vec<Option<MultiviewGrid>>>,
            status_reads: RefCell<usize>,
        }

        impl MultiviewSink for Recorder {
            fn set_grid(&self, grid: Option<MultiviewGrid>) {
                self.grids.borrow_mut().push(grid);
            }

            fn status(&self) -> MultiviewStatus {
                *self.status_reads.borrow_mut() += 1;
                MultiviewStatus::default()
            }
        }

        #[test]
        fn a_closed_dock_requests_nothing_and_acquires_nothing() {
            let engine = Recorder::default();
            let mut dock = nine();

            for _ in 0..5 {
                let plan = dock.plan(false, true, (1920, 1080));
                assert_eq!(plan, Plan::Withdraw);
                let _ = dock.apply(&engine, &plan);
            }
            assert!(
                engine.grids.borrow().is_empty(),
                "a never-open dock sent a call"
            );
            assert_eq!(*engine.status_reads.borrow(), 0);

            // Open (with a sheet to present): one grid, one status read.
            let plan = dock.plan(true, true, (1920, 1080));
            let _ = dock.apply(&engine, &plan);
            assert_eq!(engine.grids.borrow().len(), 1);
            assert!(engine.grids.borrow()[0].is_some());
            assert_eq!(*engine.status_reads.borrow(), 1);

            // Close: exactly one withdraw, then silence.
            for _ in 0..5 {
                let plan = dock.plan(false, true, (1920, 1080));
                let _ = dock.apply(&engine, &plan);
            }
            assert_eq!(engine.grids.borrow().len(), 2);
            assert!(engine.grids.borrow()[1].is_none());
            assert_eq!(*engine.status_reads.borrow(), 1);
        }

        #[test]
        fn the_sheet_cells_are_the_row_major_cells_and_their_uv() {
            // 3x3 at 480x270: the engine's cell rule, taken from the applied grid and the size the
            // engine reports as composed.
            let dock = nine();
            let grid = dock.request((1920, 1080)).expect("a 9-tile grid");
            let sheet = grid.sheet_size((1920, 1080)).expect("a sheet");
            assert_eq!(sheet, (1440, 810));
            let cells = sheet_cells(&grid, sheet);
            assert_eq!(cells.len(), 9);
            let middle = cells[4];
            assert_eq!(middle.index, 4);
            assert_eq!(middle.dest, [480, 270, 480, 270]);
            for (got, want) in middle
                .uv
                .iter()
                .zip([1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0])
            {
                assert!((got - want).abs() < 1e-6, "uv {got} != {want}");
            }
            assert_eq!(cells[8].dest, [960, 540, 480, 270]);
            assert_eq!(cells[0].uv, [0.0, 0.0, 1.0 / 3.0, 1.0 / 3.0]);

            // A grid with no sheet yet (a zero size) has no cells to sample.
            assert!(sheet_cells(&grid, (0, 0)).is_empty());
        }

        #[test]
        fn every_grid_shape_cuts_its_own_cells() {
            let grid_of = |tiles: usize, columns: u32| {
                let mut dock = MultiviewDock::new(
                    (0..tiles)
                        .map(|i| MultiviewTile::Scene(format!("S{i}")))
                        .collect(),
                );
                dock.columns = columns;
                let grid = dock.request((1920, 1080)).expect("a grid");
                let sheet = grid.sheet_size((1920, 1080)).expect("a sheet");
                (grid, sheet)
            };

            // 2x2 of 480x270 tiles: a 960x540 sheet, each cell a quarter with uv 0.5 steps.
            let (grid, sheet) = grid_of(4, 2);
            assert_eq!((grid.columns, grid.rows, sheet), (2, 2, (960, 540)));
            let cells = sheet_cells(&grid, sheet);
            assert_eq!(cells.len(), 4);
            assert_eq!(cells[0].dest, [0, 0, 480, 270]);
            assert_eq!(cells[1].dest, [480, 0, 480, 270]);
            assert_eq!(cells[2].dest, [0, 270, 480, 270]);
            assert_eq!(cells[3].dest, [480, 270, 480, 270]);
            assert_eq!(cells[3].uv, [0.5, 0.5, 1.0, 1.0]);

            // 2x3 (five tiles, two columns): a 960x810 sheet; the empty sixth slot is not sampled.
            let (grid, sheet) = grid_of(5, 2);
            assert_eq!((grid.columns, grid.rows, sheet), (2, 3, (960, 810)));
            let cells = sheet_cells(&grid, sheet);
            assert_eq!(cells.len(), 5, "only the tiles the request names");
            assert_eq!(cells[2].dest, [0, 270, 480, 270]);
            assert_eq!(cells[3].dest, [480, 270, 480, 270]);
            assert_eq!(cells[4].dest, [0, 540, 480, 270]);
            for (got, want) in cells[3].uv.iter().zip([0.5, 1.0 / 3.0, 1.0, 2.0 / 3.0]) {
                assert!((got - want).abs() < 1e-6, "uv {got} != {want}");
            }
            for cell in &cells {
                assert!(
                    cell.uv[2] <= 1.0 && cell.uv[3] <= 1.0,
                    "uv inside the sheet"
                );
            }

            // A single cell owns the whole sheet.
            let (grid, sheet) = grid_of(1, 1);
            assert_eq!(sheet, (480, 270));
            let cells = sheet_cells(&grid, sheet);
            assert_eq!(cells.len(), 1);
            assert_eq!(cells[0].dest, [0, 0, sheet.0, sheet.1]);
            assert_eq!(cells[0].uv, [0.0, 0.0, 1.0, 1.0]);

            // A tile whose index is outside the applied grid is not sampled.
            let (mut grid, sheet) = grid_of(1, 1);
            grid.tiles[0].index = 9;
            assert!(sheet_cells(&grid, sheet).is_empty());
        }

        /// A grid request as the dock would send it, plus the status the engine reports once it
        /// applied it and composed a sheet of `sheet`.
        fn applied(tiles: usize, columns: u32) -> (MultiviewGrid, MultiviewStatus) {
            let mut dock = MultiviewDock::new(
                (0..tiles)
                    .map(|i| MultiviewTile::Scene(format!("S{i}")))
                    .collect(),
            );
            dock.columns = columns;
            let grid = dock.request((1920, 1080)).expect("a grid");
            let sheet = grid.sheet_size((1920, 1080)).expect("a sheet");
            let status = MultiviewStatus {
                active: true,
                sheet: Some(sheet),
                requested_tiles: grid.tiles.len() as u32,
                served_tiles: grid.tiles.len() as u32,
                serial: Some(1),
                ..Default::default()
            };
            (grid, status)
        }

        fn view(
            sheet: Option<MultiviewSheetTexture>,
            programme: Option<egui::TextureId>,
        ) -> MultiviewView {
            MultiviewView {
                open: true,
                present_sheet: true,
                programme,
                sheet,
            }
        }

        #[test]
        fn a_live_sheet_is_one_texture_with_a_uv_per_cell() {
            let (grid, status) = applied(4, 2);
            let texture = egui::TextureId::User(7);
            let sheet = MultiviewSheetTexture {
                texture,
                size: status.sheet.unwrap(),
            };
            let picture = tile_picture(
                &view(Some(sheet), Some(egui::TextureId::User(1))),
                Some(&grid),
                &status,
            );
            assert!(!picture.waiting);
            let (drawn, size, cells) = picture.live_sheet().expect("the live sheet");
            assert_eq!(
                drawn, texture,
                "the cells sample the sheet texture, not the programme"
            );
            assert_eq!(size, (960, 540));
            assert_eq!(cells.len(), 4);
            // Row-major, each cell a quarter: the same geometry `sheet_cells` reports.
            assert_eq!(cells[1].dest, [480, 0, 480, 270]);
            assert_eq!(cells[1].uv, [0.5, 0.0, 1.0, 0.5]);
        }

        #[test]
        fn no_sheet_falls_back_to_the_programme_and_never_looks_live() {
            let (grid, status) = applied(4, 2);
            let programme = egui::TextureId::User(3);
            // A shell that cannot present the sheet at all: the honest programme picture.
            let mut v = view(None, Some(programme));
            v.present_sheet = false;
            let picture = tile_picture(&v, None, &MultiviewStatus::default());
            assert_eq!(picture.source, TileSource::Programme(programme));
            assert!(!picture.waiting, "nothing is owed: the shell never asked");
            assert!(picture.live_sheet().is_none());

            // The same when the engine has applied the grid but no sheet has arrived.
            let picture = tile_picture(&v, Some(&grid), &status);
            assert_eq!(picture.source, TileSource::Programme(programme));
            assert!(!picture.waiting);

            // No programme either: the schematic.
            let v = MultiviewView {
                present_sheet: false,
                ..view(None, None)
            };
            assert_eq!(
                tile_picture(&v, None, &MultiviewStatus::default()).source,
                TileSource::Schematic
            );
        }

        #[test]
        fn a_presentable_shell_without_a_publication_waits() {
            let (grid, status) = applied(4, 2);
            let programme = egui::TextureId::User(3);
            // `present_sheet` and no texture yet: the fallback, plus the waiting note.
            let picture = tile_picture(&view(None, Some(programme)), Some(&grid), &status);
            assert!(
                picture.waiting,
                "the dock must say it is waiting, not look live"
            );
            assert_eq!(picture.source, TileSource::Programme(programme));
            assert!(picture.live_sheet().is_none());

            // With no programme either it is a schematic that still says it is waiting.
            let picture = tile_picture(&view(None, None), Some(&grid), &status);
            assert!(picture.waiting);
            assert_eq!(picture.source, TileSource::Schematic);

            // A status that has not confirmed a composed sheet yet (the grid was just applied) is
            // still waiting, even though a texture is in hand.
            let stale = MultiviewSheetTexture {
                texture: egui::TextureId::User(5),
                size: status.sheet.unwrap(),
            };
            let just_applied = MultiviewStatus::default();
            let picture = tile_picture(
                &view(Some(stale), Some(programme)),
                Some(&grid),
                &just_applied,
            );
            assert!(picture.waiting);
            assert!(
                picture.live_sheet().is_none(),
                "never show an unconfirmed sheet"
            );
        }

        #[test]
        fn a_sheet_of_another_layout_is_not_shown() {
            let (grid, status) = applied(4, 2);
            // The texture is the previous grid's (a 3x3 sheet) while the engine reports the new
            // one: the dock must not sample cells that were never composed into it.
            let previous = MultiviewSheetTexture {
                texture: egui::TextureId::User(9),
                size: (1440, 810),
            };
            let picture = tile_picture(&view(Some(previous), None), Some(&grid), &status);
            assert!(picture.waiting);
            assert!(picture.live_sheet().is_none());

            // A withdrawn grid is not live even with a texture still in hand.
            let texture = MultiviewSheetTexture {
                texture: egui::TextureId::User(9),
                size: status.sheet.unwrap(),
            };
            let picture = tile_picture(
                &view(Some(texture), None),
                None,
                &MultiviewStatus::default(),
            );
            assert!(picture.live_sheet().is_none());
        }

        #[test]
        fn a_new_texture_id_is_what_the_cells_sample() {
            let (grid, status) = applied(4, 2);
            let size = status.sheet.unwrap();
            let first = tile_picture(
                &view(
                    Some(MultiviewSheetTexture {
                        texture: egui::TextureId::User(1),
                        size,
                    }),
                    None,
                ),
                Some(&grid),
                &status,
            );
            let second = tile_picture(
                &view(
                    Some(MultiviewSheetTexture {
                        texture: egui::TextureId::User(2),
                        size,
                    }),
                    None,
                ),
                Some(&grid),
                &status,
            );
            assert_ne!(first, second, "a new registration is a repaint");
            assert_eq!(first.live_sheet().unwrap().0, egui::TextureId::User(1));
            assert_eq!(second.live_sheet().unwrap().0, egui::TextureId::User(2));
            // The cells are the same geometry: only the texture moved.
            assert_eq!(
                first.live_sheet().unwrap().2,
                second.live_sheet().unwrap().2
            );
        }

        #[test]
        fn the_sheet_is_letterboxed_not_stretched() {
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
            let rect = letterbox(area, 16.0 / 9.0);
            assert!((rect.width() - 400.0).abs() < 1e-3);
            assert!((rect.height() - 225.0).abs() < 1e-3);
            assert!((rect.center() - area.center()).length() < 1e-3);
        }

        #[test]
        fn the_dock_takes_one_tile_per_scene() {
            let mut scenes = SceneCollection::default();
            scenes.scenes.push(ferrous_core::Scene::new("Second"));
            let dock = MultiviewDock::from_scenes(&scenes);
            assert_eq!(dock.tiles.len(), 2);
            assert_eq!(
                dock.tiles[0],
                MultiviewTile::Scene(scenes.scenes[0].name.clone())
            );
            assert_eq!(dock.tiles[1], MultiviewTile::Scene("Second".into()));
            assert_eq!(dock.columns, 2);
        }

        #[test]
        fn default_columns_matches_the_classic_window() {
            assert_eq!(default_columns(0), 1);
            assert_eq!(default_columns(1), 1);
            assert_eq!(default_columns(2), 2);
            assert_eq!(default_columns(4), 2);
            assert_eq!(default_columns(5), 3);
            assert_eq!(default_columns(9), 3);
            assert_eq!(default_columns(10), 4);
            assert_eq!(default_columns(36), 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engines(pairs: &[(&str, f32)]) -> HashMap<String, f32> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), *v)).collect()
    }

    #[test]
    fn gpu_engine_labels_are_human_readable() {
        assert_eq!(gpu_engine_label("3D"), "3D");
        assert_eq!(gpu_engine_label("Copy"), "Copy");
        assert_eq!(gpu_engine_label("Compute"), "Compute");
        assert_eq!(gpu_engine_label("VideoEncode"), "Video Encode");
        assert_eq!(gpu_engine_label("VideoDecode"), "Video Decode");
        assert_eq!(gpu_engine_label("VideoProcessing"), "Video Processing");
        // Unknown and empty names pass straight through.
        assert_eq!(gpu_engine_label("SomeFutureEngine"), "SomeFutureEngine");
        assert_eq!(gpu_engine_label(""), "");
    }

    #[test]
    fn gpu_engine_rank_orders_known_engines_and_puts_unknown_last() {
        let ordered = [
            "3D",
            "Copy",
            "VideoEncode",
            "VideoDecode",
            "Compute",
            "VideoProcessing",
        ];
        for pair in ordered.windows(2) {
            assert!(
                gpu_engine_rank(pair[0]) < gpu_engine_rank(pair[1]),
                "{} should rank before {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(gpu_engine_rank("3D"), 0);
        let last_known = gpu_engine_rank("VideoProcessing");
        for unknown in ["", "SomeFutureEngine", "copy", "3d"] {
            assert!(
                gpu_engine_rank(unknown) > last_known,
                "{unknown:?} should rank after every known engine"
            );
        }
    }

    #[test]
    fn gpu_engines_line_uses_stable_order_regardless_of_insertion() {
        // Inserted in reverse/shuffled order on purpose.
        let e = engines(&[
            ("VideoProcessing", 60.0),
            ("Compute", 50.0),
            ("VideoDecode", 40.0),
            ("VideoEncode", 30.0),
            ("3D", 10.0),
            ("Copy", 20.0),
        ]);
        assert_eq!(
            gpu_engines_line(&e).as_deref(),
            Some("3D 10% · Copy 20% · Video Encode 30% · Video Decode 40% · Compute 50% · Video Processing 60%")
        );
    }

    #[test]
    fn gpu_engines_line_appends_unknown_engines_alphabetically() {
        let e = engines(&[
            ("Foo", 1.0),
            ("VideoProcessing", 2.0),
            ("Bar", 3.0),
            ("3D", 4.0),
        ]);
        assert_eq!(
            gpu_engines_line(&e).as_deref(),
            Some("3D 4% · Video Processing 2% · Bar 3% · Foo 1%")
        );
    }

    #[test]
    fn gpu_engines_line_formats_whole_percentages_separated_by_dots() {
        let e = engines(&[
            ("3D", 45.4),
            ("Copy", 12.6),
            ("VideoDecode", 0.4),
            ("Compute", 99.6),
        ]);
        let line = gpu_engines_line(&e).expect("non-empty map has a line");
        assert_eq!(line, "3D 45% · Copy 13% · Video Decode 0% · Compute 100%");
        assert_eq!(line.split(" · ").count(), 4);
        for part in line.split(" · ") {
            assert!(
                part.ends_with('%') && !part.contains('.'),
                "{part:?} should be a whole percentage"
            );
        }
    }

    #[test]
    fn gpu_engines_line_is_none_for_an_empty_map() {
        assert_eq!(gpu_engines_line(&HashMap::new()), None);
    }

    #[test]
    fn gpu_engines_line_still_lists_all_zero_engines() {
        // The current implementation only special-cases an empty map, so an
        // all-zero breakdown is still rendered (as "0%").
        let e = engines(&[("Copy", 0.0), ("3D", 0.0)]);
        assert_eq!(gpu_engines_line(&e).as_deref(), Some("3D 0% · Copy 0%"));
    }

    /// Ferrous's own work first, then the whole card, each saying whose load it is.
    #[test]
    fn the_gpu_rows_say_whose_load_each_number_is() {
        let rows = gpu_rows(Some(2.2), Some(97.0), Some(12.0));
        let inner = |s: &Stat| match s {
            Stat::Hinted(inner, _) => match inner.as_ref() {
                Stat::Bar(l, v, c, _, _, level) => (l.clone(), v.clone(), c.clone(), Some(*level)),
                Stat::Pair(l, v, n) => (
                    l.clone(),
                    v.text().to_owned(),
                    n.clone().unwrap_or_default(),
                    None,
                ),
                _ => panic!("a GPU row is a bar or a pair"),
            },
            _ => panic!("every GPU row explains itself on hover"),
        };
        let got: Vec<_> = rows.iter().map(inner).collect();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, "Ferrous GPU work");
        assert_eq!(got[0].1, "0.2%");
        assert_eq!(got[0].2, "2 ms a second");
        assert_eq!(got[1].0, "Graphics card");
        assert_eq!((got[1].1.as_str(), got[1].2.as_str()), ("97%", "all apps"));
        // A game filling the card is normal, not Ferrous being in trouble.
        assert_eq!(got[1].3, Some(Level::Normal));
        assert_eq!(
            (got[2].0.as_str(), got[2].1.as_str()),
            ("Video encoder", "12%")
        );
    }

    /// A figure nobody measured is a dash with the reason: never 0, and never Windows' counter instead.
    #[test]
    fn a_missing_gpu_figure_says_so() {
        let rows = gpu_rows(None, None, None);
        assert_eq!(rows.len(), 2, "no encoder row without a reading");
        for row in &rows {
            let Stat::Hinted(inner, _) = row else {
                panic!("a GPU row explains itself on hover")
            };
            let Stat::Pair(_, value, why) = inner.as_ref() else {
                panic!("a missing figure has no bar")
            };
            assert_eq!(value.text(), "\u{2013}");
            assert!(why.is_some());
        }
    }

    #[test]
    fn an_output_names_who_encodes_it() {
        let mut o = ferrous_engine::OutputStatus::default();
        assert_eq!(encoder_path(&o), None, "nothing is encoding");
        o.active = true;
        assert_eq!(encoder_path(&o), Some(("FFmpeg", false)));
        o.zero_copy = true;
        assert_eq!(encoder_path(&o), Some(("Ferrous, on the GPU", true)));
    }

    #[test]
    fn link_codec_line_names_the_published_codec_chroma_size_and_rate() {
        let jpeg = SenderCodec {
            kind: CodecKind::Jpeg,
            full_chroma: false,
            width: 1280,
            height: 720,
            fps: 60,
        };
        assert_eq!(
            link_codec_line(Some(jpeg), 85),
            "JPEG 85 · 4:2:0 · 1280x720 · 60 fps"
        );
        let full = SenderCodec {
            full_chroma: true,
            ..jpeg
        };
        assert_eq!(
            link_codec_line(Some(full), 85),
            "JPEG 85 · 4:4:4 · 1280x720 · 60 fps"
        );
        // Non-JPEG kinds have no chroma setting and publish no quality.
        let lossless = SenderCodec {
            kind: CodecKind::Lossless,
            full_chroma: false,
            width: 1920,
            height: 1080,
            fps: 30,
        };
        assert_eq!(
            link_codec_line(Some(lossless), 0),
            "Lossless · 1920x1080 · 30 fps"
        );
        let stream = SenderCodec {
            kind: CodecKind::Stream,
            ..lossless
        };
        assert_eq!(
            link_codec_line(Some(stream), 0),
            "Hardware stream · 1920x1080 · 30 fps"
        );
        assert_eq!(link_codec_line(None, 0), "codec not reported");
        // An unpublished size or rate is left out, never shown as 0x0 or 0 fps.
        let unpublished = SenderCodec {
            width: 0,
            height: 0,
            fps: 0,
            ..jpeg
        };
        assert_eq!(link_codec_line(Some(unpublished), 85), "JPEG 85 · 4:2:0");
    }

    #[test]
    fn link_codec_short_labels_each_published_kind() {
        let jpeg = SenderCodec {
            kind: CodecKind::Jpeg,
            full_chroma: false,
            width: 1280,
            height: 720,
            fps: 60,
        };
        assert_eq!(link_codec_short(Some(jpeg), 85), "JPEG 85");
        assert_eq!(
            link_codec_short(
                Some(SenderCodec {
                    kind: CodecKind::Lossless,
                    ..jpeg
                }),
                0
            ),
            "Lossless"
        );
        assert_eq!(
            link_codec_short(
                Some(SenderCodec {
                    kind: CodecKind::Stream,
                    ..jpeg
                }),
                0
            ),
            "Hardware"
        );
        assert_eq!(link_codec_short(None, 0), "codec not reported");
    }

    #[test]
    fn the_backlog_and_throughput_lines_read_the_published_numbers() {
        // Queued + staged. A part kilobyte rounds up, so a non-empty queue never reads "0 KB".
        assert_eq!(link_backlog_line(0, 0), "0 KB queued + 0 KB staged");
        assert_eq!(
            link_backlog_line(38 * 1024, 2 * 1024),
            "38 KB queued + 2 KB staged"
        );
        assert_eq!(
            link_backlog_line(100, 64 * 1024),
            "1 KB queued + 64 KB staged"
        );
        assert_eq!(link_pictures(1), "1 picture");
        assert_eq!(link_pictures(3), "3 pictures");
        assert_eq!(
            link_backlog_note(196_608, 1, 40 * 1024, 0),
            "of 192 KB · 1 picture · peak 40 KB · 0 cuts"
        );
        // Mbps once it is a whole megabit, kbps below that (a nearly idle link must not read 0 Mbps).
        assert_eq!(link_throughput_line(148_000, 7), "148 Mbps · 7 ms stall");
        assert_eq!(link_throughput_line(480, 0), "480 kbps · 0 ms stall");
    }

    /// A running sender with the start facts published (`codec()` is what `link_sender_rows` gates
    /// on). `quality` is the effective value and `target` the setting.
    fn sender_fixture(
        kind: CodecKind,
        quality: u32,
        target: u32,
    ) -> std::sync::Arc<ferrous_link::SenderStats> {
        let st = std::sync::Arc::new(ferrous_link::SenderStats::default());
        st.codec_kind.store(kind.as_u8(), Relaxed);
        st.quality.store(quality, Relaxed);
        st.quality_target.store(target, Relaxed);
        st.quality_floor.store(67, Relaxed);
        st
    }

    fn srow<'a>(rows: &'a [LinkSenderRow], label: &str) -> &'a LinkSenderRow {
        rows.iter()
            .find(|r| r.label == label)
            .unwrap_or_else(|| panic!("no {label:?} row in {rows:?}"))
    }

    /// The adaptive row is honest in both states: no state word at target, the word (and the
    /// accessible sentence) the moment the band steps down. The hover names the band and the steps.
    #[test]
    fn the_quality_row_says_when_the_band_is_backing_off() {
        let st = sender_fixture(CodecKind::Jpeg, 92, 92);
        let rows = link_sender_rows(&st, None);
        let q = srow(&rows, "Quality");
        assert_eq!(q.value, "92 of 92");
        assert_eq!(q.note.as_deref(), Some("floor 67"));
        assert_eq!(q.tone, theme::text());
        let at_target = stat_sentence(q.label, &q.value, q.note.as_deref());
        assert!(!at_target.contains("backing off"), "{at_target}");

        st.quality.store(78, Relaxed);
        st.quality_down_steps.store(2, Relaxed);
        let rows = link_sender_rows(&st, None);
        let q = srow(&rows, "Quality");
        assert_eq!(q.value, "78 of 92 · backing off");
        assert_eq!(
            q.tone,
            theme::warn(),
            "amber, but the word carries the state"
        );
        let spoken = stat_sentence(q.label, &q.value, q.note.as_deref());
        assert_eq!(spoken, "Quality: 78 of 92 · backing off, floor 67");
        assert!(q.hint.contains("floor 67"), "{}", q.hint);
        assert!(q.hint.contains("steps down 2, up 0"), "{}", q.hint);
        assert!(q.hint.contains("ten clean seconds"), "{}", q.hint);
    }

    /// Throughput: the accepted rate (not the offered one) and the worst single write, in the units
    /// the row promises.
    #[test]
    fn the_throughput_row_reads_the_estimate_and_the_stall() {
        let st = sender_fixture(CodecKind::Jpeg, 92, 92);
        st.estimate_kbps.store(148_000, Relaxed);
        st.write_stall_ms.store(7, Relaxed);
        let rows = link_sender_rows(&st, None);
        let link = srow(&rows, "Link");
        assert_eq!(link.value, "148 Mbps · 7 ms stall");
        assert_eq!(link.note.as_deref(), Some("accepted · per receiver"));
        assert_eq!(link.tone, theme::text());
        assert!(link.hint.contains("actually accepted"), "{}", link.hint);
        assert!(
            link.hint.contains("longest single record write"),
            "{}",
            link.hint
        );

        st.write_stall_ms.store(120, Relaxed);
        assert_eq!(
            srow(&link_sender_rows(&st, None), "Link").tone,
            theme::warn(),
            "a 120 ms write stall asks for attention"
        );
    }

    /// The backlog row carries the staged bytes the adaptation leaves out of its congestion signal,
    /// and its note still says the per-receiver budget, slots, peak and cuts.
    #[test]
    fn the_backlog_row_adds_the_staged_bytes_to_the_queue() {
        let st = sender_fixture(CodecKind::Jpeg, 92, 92);
        st.queue_budget_bytes.store(192 * 1024, Relaxed);
        st.queue_bytes.store(38 * 1024, Relaxed);
        st.staged_bytes.store(2 * 1024, Relaxed);
        st.queue_bytes_max.store(40 * 1024, Relaxed);
        st.queue_frames.store(1, Relaxed);
        let rows = link_sender_rows(&st, None);
        let b = srow(&rows, "Backlog");
        assert_eq!(b.value, "38 KB queued + 2 KB staged");
        assert_eq!(
            b.note.as_deref(),
            Some("of 192 KB · 1 picture · peak 40 KB · 0 cuts")
        );
        assert_eq!(b.tone, theme::text());
        assert!(
            b.hint.contains("staged until the next picture"),
            "{}",
            b.hint
        );
        assert!(b.hint.contains("summed over receivers"), "{}", b.hint);
        assert!(b.hint.contains("per receiver"), "{}", b.hint);
    }

    /// A Link that is not running has no card: a stopped sender's stats are the defaulted ones (no
    /// published codec), and the dock builds cards only from the engine's running-sender list.
    #[test]
    fn a_stopped_link_draws_none_of_the_sender_rows() {
        assert!(
            link_sender_rows(&ferrous_link::SenderStats::default(), None).is_empty(),
            "a sender that never published its facts draws nothing"
        );
        let stopped: Vec<LinkSenderStats> = Vec::new();
        let rows: Vec<LinkSenderRow> = stopped
            .iter()
            .flat_map(|(_, _, st)| link_sender_rows(st, None))
            .collect();
        assert!(rows.is_empty(), "no running sender, no rows");
        // ...and a running one does draw them, so the assertion above is not vacuous.
        let running = sender_fixture(CodecKind::Jpeg, 92, 92);
        assert!(!link_sender_rows(&running, None).is_empty());
    }

    /// The sender card's row list: one fixed order, the adaptive rows first, and Quality only where a
    /// JPEG link publishes a target. (The receiver card's own order assertion further down is
    /// unchanged.)
    #[test]
    fn the_sender_rows_are_ordered_and_counted() {
        let jpeg = sender_fixture(CodecKind::Jpeg, 85, 85);
        let labels: Vec<&str> = link_sender_rows(&jpeg, None)
            .iter()
            .map(|r| r.label)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Quality",
                "Link",
                "Backlog",
                "Queue bound",
                "Skipped · newest wins",
                "Skipped · queue full",
                "Dropped · receiver behind",
                "Orderer stalls",
                "Unchanged · not re-encoded",
            ]
        );
        let lossless = sender_fixture(CodecKind::Lossless, 0, 0);
        let labels: Vec<&str> = link_sender_rows(&lossless, None)
            .iter()
            .map(|r| r.label)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Link",
                "Backlog",
                "Queue bound",
                "Skipped · newest wins",
                "Skipped · queue full",
                "Dropped · receiver behind",
                "Orderer stalls",
                "Unchanged · not re-encoded",
            ],
            "a codec with no quality knob has no Quality row"
        );
    }

    fn row<'a>(rows: &'a [LinkRow], label: &str) -> &'a LinkRow {
        rows.iter()
            .find(|r| r.label == label)
            .unwrap_or_else(|| panic!("no {label:?} row in {rows:?}"))
    }

    #[test]
    fn receiver_rows_flag_p95_over_and_under_the_target() {
        let mut state = LinkReceiverState {
            connected: true,
            handoff_ms_p50: 29.0,
            handoff_ms_p95: 50.0,
            handoff_ms_max: 50.0,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        let handoff = row(&rows, "Hand-off latency");
        assert_eq!(handoff.value, "29 · 50 · 50 ms");
        assert_eq!(handoff.note.as_deref(), Some("target: p95 < 150 ms"));
        assert_eq!(handoff.tone, theme::text());

        // At the advisory the row turns amber; at the hard bound it turns red.
        state.handoff_ms_p95 = 150.0;
        assert_eq!(
            row(&link_receiver_rows(&state), "Hand-off latency").tone,
            theme::warn()
        );
        state.handoff_ms_p95 = 195.0;
        assert_eq!(
            row(&link_receiver_rows(&state), "Hand-off latency").tone,
            theme::warn()
        );
        state.handoff_ms_p95 = 250.0;
        assert_eq!(
            row(&link_receiver_rows(&state), "Hand-off latency").tone,
            theme::live()
        );
    }

    #[test]
    fn receiver_rows_say_no_picture_before_the_first_frame() {
        let state = LinkReceiverState {
            connected: true,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        let handoff = row(&rows, "Hand-off latency");
        assert_eq!(handoff.value, "no picture yet");
        assert_eq!(handoff.tone, theme::muted());
    }

    #[test]
    fn receiver_rows_show_stale_polls_and_unexpected_disconnects() {
        let state = LinkReceiverState {
            connected: true,
            frames_dropped: 624,
            frames_idle_skipped: 252,
            stale_frame_polls: 7,
            unexpected_disconnects: 1,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        assert_eq!(row(&rows, "Dropped · not shown").value, "624");
        assert_eq!(row(&rows, "Idle skipped · not drawn").value, "252");
        assert_eq!(row(&rows, "Stale polls · same picture").value, "7");
        let disconnects = row(&rows, "Unexpected disconnects");
        assert_eq!(disconnects.value, "1");
        assert_eq!(disconnects.tone, theme::warn());
    }

    #[test]
    fn receiver_rows_show_the_session_timers() {
        let state = LinkReceiverState {
            connected: true,
            connected_secs: 134,
            connect_ms: 1000,
            reconnect_ms: 1870,
            reconnects: 2,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        assert_eq!(row(&rows, "Connected").value, "00:02:14");
        let timers = row(&rows, "Connect · reconnect");
        assert_eq!(timers.value, "1.00 s · 1.87 s");
        assert_eq!(timers.note.as_deref(), Some("2 reconnects"));

        // A receiver that has never reconnected shows a dash, not a fabricated 0.00 s.
        let fresh = LinkReceiverState {
            connected: true,
            connected_secs: 4,
            connect_ms: 1000,
            ..Default::default()
        };
        assert_eq!(
            row(&link_receiver_rows(&fresh), "Connect · reconnect").value,
            "1.00 s · —"
        );
    }

    #[test]
    fn receiver_rows_mute_the_last_session_after_a_disconnect() {
        let state = LinkReceiverState {
            connected: false,
            handoff_ms_p50: 29.0,
            handoff_ms_p95: 260.0,
            handoff_ms_max: 260.0,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        let handoff = row(&rows, "Hand-off latency");
        assert_eq!(handoff.value, "29 · 260 · 260 ms");
        assert_eq!(handoff.tone, theme::muted());
        assert_eq!(
            handoff.note.as_deref(),
            Some("last session · target: p95 < 150 ms")
        );
        assert_eq!(row(&rows, "Connected").value, "not connected");
    }

    /// One receiver with the engine's own defaults, so each test only sets what it is about.
    fn receiver_fixture(state: &'static str) -> LinkReceiverQuality {
        LinkReceiverQuality {
            id: 1,
            name: "Gaming PC".into(),
            sender: "Broadcast".into(),
            state: LinkReceiverState {
                state,
                ..Default::default()
            },
            quality: ferrous_link::LinkQuality::default(),
        }
    }

    #[test]
    fn link_health_is_one_accessible_sentence() {
        let reconnecting = LinkHealth {
            compact: false,
            chip: link_state_chip("reconnecting", 3, 250),
            text: "attempt 3".into(),
            tone: LinkTone::Warn,
        };
        assert_eq!(
            link_state_sentence(&reconnecting),
            "Link state: reconnecting, attempt 3, retry in 250 ms"
        );
        let live = LinkHealth {
            compact: true,
            chip: link_state_chip("live", 0, 0),
            text: "0 drops".into(),
            tone: LinkTone::Ok,
        };
        assert_eq!(link_state_sentence(&live), "Link state: live");
    }

    #[test]
    fn multiview_cells_are_text_not_pictures() {
        let dock = multiview::MultiviewDock::new(vec![
            multiview::MultiviewTile::Scene("Scene 1".into()),
            multiview::MultiviewTile::Item(7),
        ]);
        assert_eq!(
            dock.accessible_cells(),
            vec![
                "Multiview cell 1: Scene 1".to_string(),
                "Multiview cell 2: item 7".to_string(),
            ]
        );
    }

    #[test]
    fn main_window_focus_areas_are_enumerated_and_named() {
        // The app.rs shell lays the docks out; this is the audited enumeration the shell should
        // follow. `row` entries are dynamic (one per scene/source); the toolbar/controls are fixed.
        const MAIN_FOCUS: &[(&str, &str, &str)] = &[
            ("scenes", "scenes.row", "Scene row"),
            ("scenes", "scenes.new", "New scene"),
            ("scenes", "scenes.remove", "Remove scene"),
            ("scenes", "scenes.up", "Move scene up"),
            ("scenes", "scenes.down", "Move scene down"),
            ("scenes", "scenes.rename", "Rename scene"),
            ("sources", "sources.row", "Source row"),
            ("sources", "sources.add", "Add source"),
            ("sources", "sources.eye", "Show or hide source"),
            ("sources", "sources.lock", "Lock source position"),
            ("sources", "sources.filters", "Source filters"),
            ("sources", "sources.properties", "Source properties"),
            ("sources", "sources.remove", "Remove source"),
            ("mixer", "mixer.mute", "Mute channel"),
            ("mixer", "mixer.solo", "Solo channel"),
            ("mixer", "mixer.fader", "Channel fader"),
            ("mixer", "mixer.monitor", "Monitor channel"),
            ("mixer", "mixer.master", "Master loudness target"),
            ("controls", "controls.stream", "Start or stop streaming"),
            ("controls", "controls.record", "Start or stop recording"),
            (
                "controls",
                "controls.replay",
                "Start or stop the replay buffer",
            ),
            ("controls", "controls.save_replay", "Save replay"),
            ("controls", "controls.vcam", "Virtual camera"),
            ("controls", "controls.studio", "Studio mode"),
            ("controls", "controls.settings", "Settings"),
            ("stats", "stats.choose", "Choose stats"),
            ("stats", "stats.show_all", "Show all"),
            ("link", "link.row", "Ferrous Link health"),
        ];
        let mut ids = std::collections::HashSet::new();
        for (area, id, name) in MAIN_FOCUS {
            assert!(ids.insert(*id), "{id} appears twice");
            assert!(
                !area.is_empty() && !name.trim().is_empty(),
                "{id} has no name"
            );
            assert!(!name.contains('_'), "{id} leaks an id: {name}");
            assert_ne!(name, id);
        }
        let area_len = |area: &str| MAIN_FOCUS.iter().filter(|(a, _, _)| *a == area).count();
        // One dynamic row + the fixed toolbar per area; mixer is 4 controls per strip (the table
        // counts one strip), controls 7, stats 2, Link health 1.
        assert_eq!(area_len("scenes"), 6);
        assert_eq!(area_len("sources"), 7);
        assert_eq!(area_len("mixer"), 5);
        assert_eq!(area_len("controls"), 7);
        assert_eq!(area_len("stats"), 2);
        assert_eq!(area_len("link"), 1);
    }

    /// C10 in the dock: green means pictures are arriving. Every state the engine can publish is
    /// mapped, and nothing outside `live` may be green — that is the exact bug the state model
    /// exists to kill.
    #[test]
    fn link_state_chips_are_only_green_when_a_session_is_live() {
        let cases = [
            ("live", LinkTone::Ok, "Live"),
            ("recovering", LinkTone::Warn, "Recovering"),
            ("stalled", LinkTone::Warn, "Stalled"),
            ("reconnecting", LinkTone::Warn, "Reconnecting"),
            ("connecting", LinkTone::Muted, "Connecting"),
            ("stopped", LinkTone::Muted, "Stopped"),
            // An engine that predates the state field must not read as live either.
            ("", LinkTone::Muted, "Unknown"),
        ];
        for (state, tone, label) in cases {
            let chip = link_state_chip(state, 0, 0);
            assert_eq!(chip.label, label, "{state:?}");
            assert_eq!(chip.tone, tone, "{state:?}");
            assert_eq!(
                chip.tone == LinkTone::Ok,
                state == "live",
                "only a live session may be green ({state:?})"
            );
            assert!(!chip.hint.is_empty(), "{state:?}");
        }
    }

    #[test]
    fn link_retry_detail_counts_down_without_inventing_a_number() {
        assert_eq!(link_retry_detail(1, 0), "attempt 1");
        assert_eq!(link_retry_detail(3, 250), "attempt 3, retry in 250 ms");
        assert_eq!(link_retry_detail(0, 1_800), "retry in 1800 ms");
        assert_eq!(link_retry_detail(0, 0), "next attempt now");
        let chip = link_state_chip("reconnecting", 4, 500);
        assert_eq!(chip.detail.as_deref(), Some("attempt 4, retry in 500 ms"));
        assert_eq!(link_state_chip("live", 0, 0).detail, None);
    }

    /// The three numbers whose sum is the real worst case (L1); a missing one means no total.
    #[test]
    fn the_backlog_bound_needs_all_three_terms() {
        assert_eq!(
            link_backlog_bound(196_608, 65_536, 65_536),
            Some(196_608 + 65_536 + 65_536)
        );
        // Zero is "not reported" (no client yet, or the platform cannot say), never a real 0 KB.
        assert_eq!(link_backlog_bound(196_608, 0, 65_536), None);
        assert_eq!(link_backlog_bound(196_608, 65_536, 0), None);
        assert_eq!(link_backlog_bound(0, 65_536, 65_536), None);
    }

    /// The compact/expanded decision is a pure function so it can be pinned: fine is one line;
    /// anything that asks for attention opens the detail without a click.
    #[test]
    fn link_health_stays_compact_only_when_everything_is_fine() {
        let senders: Vec<LinkSenderStats> = Vec::new();
        let fine = receiver_fixture("live");
        let health = link_health(&senders, std::slice::from_ref(&fine));
        assert!(health.compact);
        assert_eq!(health.tone, LinkTone::Ok);
        assert_eq!(
            health.text, "0 drops",
            "the chip says the state; no p95 is not 0 ms p95"
        );

        // A measured p95 inside the target still reads as fine, with the number.
        let mut measured = receiver_fixture("live");
        measured.state.handoff_ms_p50 = 24.0;
        measured.state.handoff_ms_p95 = 29.0;
        measured.state.handoff_ms_max = 31.0;
        let health = link_health(&senders, std::slice::from_ref(&measured));
        assert!(health.compact);
        assert_eq!(health.text, "29 ms p95 · 0 drops");
        assert_eq!(health.tone, LinkTone::Ok);

        // Each of these opens the block on its own and is never green.
        type Opener = (&'static str, fn(&mut LinkReceiverState));
        let openers: [Opener; 9] = [
            ("recovering", |s| s.state = "recovering"),
            ("stalled", |s| s.state = "stalled"),
            ("reconnecting", |s| s.state = "reconnecting"),
            ("a decode failure", |s| s.decode_errors = 1),
            ("a decode backlog", |s| s.decode_backlog_drops = 3),
            ("a ring past its bound", |s| s.timeline_frames = 34),
            ("an orderer stall", |s| s.orderer_stalls = 1),
            ("an unexpected disconnect", |s| s.unexpected_disconnects = 1),
            ("a hand-off over the target", |s| s.handoff_ms_p95 = 180.0),
        ];
        for (why, tweak) in openers {
            let mut r = receiver_fixture("live");
            tweak(&mut r.state);
            let health = link_health(&senders, std::slice::from_ref(&r));
            assert!(!health.compact, "{why} must open the detail");
            assert!(
                health.tone.severity() >= LinkTone::Warn.severity(),
                "{why} must not read as fine"
            );
        }
    }

    /// This PC only sends: it knows nothing about the peer's session, so it must not claim live.
    #[test]
    fn link_health_without_a_receiver_never_claims_live() {
        let plain = std::sync::Arc::new(ferrous_link::SenderStats::default());
        plain.clients.store(1, Relaxed);
        let senders: Vec<LinkSenderStats> = vec![("Broadcast".into(), 47_778, plain)];
        let health = link_health(&senders, &[]);
        assert_eq!(health.chip.label, "Sending");
        assert_ne!(health.chip.tone, LinkTone::Ok, "a sender is never green");
        assert!(health.compact);
        assert_eq!(health.text, "1 receiver");

        // An over-budget queue or a cut is visible even without a receiver on this PC.
        let strained = std::sync::Arc::new(ferrous_link::SenderStats::default());
        strained.clients.store(1, Relaxed);
        strained.queue_budget_bytes.store(192 * 1024, Relaxed);
        strained.queue_bytes_max.store(200 * 1024, Relaxed);
        let senders: Vec<LinkSenderStats> = vec![("Broadcast".into(), 47_778, strained)];
        assert!(!link_health(&senders, &[]).compact);
        let cut = std::sync::Arc::new(ferrous_link::SenderStats::default());
        cut.clients.store(1, Relaxed);
        cut.queue_cuts.store(1, Relaxed);
        let senders: Vec<LinkSenderStats> = vec![("Broadcast".into(), 47_778, cut)];
        assert!(!link_health(&senders, &[]).compact);

        // A sender backing off its picture quality opens the detail too: the reader has to be able to
        // see *why* the picture got softer, not only that the health line changed.
        let backing = sender_fixture(CodecKind::Jpeg, 78, 92);
        let senders: Vec<LinkSenderStats> = vec![("Broadcast".into(), 47_778, backing)];
        assert!(!link_health(&senders, &[]).compact);

        // The same rule when this PC also receives: the receiver is fine, and the detail still opens
        // so the sender's Quality row is visible.
        let fine = receiver_fixture("live");
        let health = link_health(&senders, std::slice::from_ref(&fine));
        assert!(!health.compact);
        assert_eq!(
            health.tone,
            LinkTone::Ok,
            "the receiver is fine; only the sender adapted"
        );
    }

    #[test]
    fn link_peer_receiver_matches_the_configured_sender_name() {
        let mut r = receiver_fixture("live");
        r.sender = "  Broadcast PC ".into();
        let list = [r];
        assert!(link_peer_receiver("broadcast pc", &list).is_some());
        assert!(link_peer_receiver(" Broadcast PC", &list).is_some());
        assert!(link_peer_receiver("Other", &list).is_none());
        assert!(
            link_peer_receiver("  ", &list).is_none(),
            "no name, no match"
        );
    }

    /// L7/L8/L16 in rows: a decode failure is red and a busy decoder is amber, the ring states its
    /// bound, and the orderer row says what a non-zero count means.
    #[test]
    fn receiver_rows_separate_decode_failures_from_the_backlog() {
        let state = LinkReceiverState {
            connected: true,
            decode_errors: 2,
            decode_backlog_drops: 5,
            timeline_frames: 2,
            timeline_bytes: 2 * 8_294_400,
            orderer_stalls: 1,
            ..Default::default()
        };
        let rows = link_receiver_rows(&state);
        let errors = row(&rows, "Decode failures");
        let backlog = row(&rows, "Decode backlog");
        assert_eq!((errors.value.as_str(), backlog.value.as_str()), ("2", "5"));
        assert_eq!(errors.tone, theme::live(), "a decode failure is red");
        assert_eq!(
            backlog.tone,
            theme::warn(),
            "a backlog is amber: the decoder did nothing wrong"
        );
        let ring = row(&rows, "Ring memory");
        assert_eq!(ring.value, "2 pictures · 15.8 MB");
        assert_eq!(ring.note.as_deref(), Some("bound: <= 33 pictures"));
        assert_eq!(ring.tone, theme::text());
        assert_eq!(
            row(&rows, "Orderer stalls").note.as_deref(),
            Some("skipped sequence(s)")
        );

        // A number past the bound is visibly wrong, not merely large.
        let over = LinkReceiverState {
            connected: true,
            timeline_frames: 34,
            ..Default::default()
        };
        assert_eq!(
            row(&link_receiver_rows(&over), "Ring memory").tone,
            theme::warn()
        );
        // A socket buffer the engine has not reported shows a dash, never 0 KB.
        assert_eq!(row(&rows, "Socket receive").value, "-");
    }

    /// The audio row: quiet at zero, red the moment the mixer lost audio, and the sample count
    /// reads as milliseconds (48 kHz stereo = 96 samples a millisecond).
    #[test]
    fn receiver_rows_flag_audio_drops_only_when_audio_was_lost() {
        let quiet = LinkReceiverState {
            connected: true,
            ..Default::default()
        };
        let quiet_rows = link_receiver_rows(&quiet);
        let quiet_row = row(&quiet_rows, "Audio drops");
        assert_eq!(quiet_row.value, "0 chunks · 0 ms");
        assert_eq!(quiet_row.tone, theme::text());

        let gap = LinkReceiverState {
            connected: true,
            audio_chunks_dropped: 24,
            audio_samples_cut: 23_040,
            ..Default::default()
        };
        let gap_rows = link_receiver_rows(&gap);
        let gap_row = row(&gap_rows, "Audio drops");
        assert_eq!(gap_row.value, "24 chunks · 240 ms");
        assert_eq!(gap_row.tone, theme::live(), "lost audio is red");
        assert_eq!(gap_row.note.as_deref(), Some("mixer holds 60 ms"));

        // The queue-cap path counts a chunk without cutting samples: still red, and it does not
        // invent milliseconds.
        let queued = LinkReceiverState {
            connected: true,
            audio_chunks_dropped: 1,
            ..Default::default()
        };
        assert_eq!(
            row(&link_receiver_rows(&queued), "Audio drops").value,
            "1 chunks · 0 ms"
        );
    }

    /// The receiver card's row list: one row per published number, in one fixed order, so a new row
    /// cannot silently move or replace another. The audio row sits with the decode rows.
    #[test]
    fn receiver_rows_are_ordered_and_counted() {
        let state = LinkReceiverState::default();
        let labels: Vec<&str> = link_receiver_rows(&state).iter().map(|r| r.label).collect();
        assert_eq!(
            labels,
            vec![
                "Hand-off latency",
                "Decode failures",
                "Decode backlog",
                "Audio drops",
                "Ring memory",
                "Orderer stalls",
                "Socket receive",
                "Dropped · not shown",
                "Idle skipped · not drawn",
                "Stale polls · same picture",
                "Connected",
                "Connect · reconnect",
                "Unexpected disconnects",
            ]
        );
    }

    /// A threshold's colour and its word come from one decision; a healthy caption is byte-identical
    /// to what it was before this pass.
    #[test]
    fn bar_thresholds_have_words() {
        assert_eq!(Level::of(10.0, 50.0, 80.0).word(), None);
        assert_eq!(Level::of(50.0, 50.0, 80.0).word(), Some("high"));
        assert_eq!(Level::of(80.0, 50.0, 80.0).word(), Some("very high"));
        assert_eq!(
            level_caption("40% of one core", Level::Normal),
            "40% of one core"
        );
        assert_eq!(
            level_caption("40% of one core", Level::High),
            "40% of one core · high"
        );
        assert_eq!(
            level_caption("40% of one core", Level::Over),
            "40% of one core · very high"
        );
        assert_eq!(
            Level::of(50.0, 50.0, 80.0).ink(theme::text()),
            theme::warn(),
            "the ink and the word are the same decision"
        );
        // The accessible name is the whole reading, state word included.
        assert_eq!(
            stat_sentence("Audio buffers", "62 ms queued · high", None),
            "Audio buffers: 62 ms queued · high"
        );
        assert_eq!(
            stat_sentence("CPU", "82.0%", Some("82% of one core · high")),
            "CPU: 82.0%, 82% of one core · high"
        );
    }

    /// The GPUs's problem rows say what is wrong instead of only going red.
    #[test]
    fn the_gpu_rows_say_what_is_wrong() {
        assert_eq!(
            other_encoders_text(&["OBS".into(), "NVIDIA Share".into()]),
            "OBS, NVIDIA Share · sharing the encoder"
        );
        assert_eq!(gpu_clock_text(210, 2100, false), "210 of 2100 MHz");
        assert_eq!(
            gpu_clock_text(210, 2100, true),
            "210 of 2100 MHz · low clock"
        );
        assert_eq!(recording_left_text(7200.0), "~2 h 00 min");
        assert_eq!(recording_left_text(600.0), "~0 h 10 min · low");
    }

    /// The mixer's queue depth says "high" past the 60 ms the mixer holds; the healthy string is
    /// unchanged.
    #[test]
    fn audio_buffer_says_high() {
        assert_eq!(audio_buffer_text(12.0), "12 ms queued");
        assert_eq!(audio_buffer_text(62.0), "62 ms queued · high");
        // The threshold is the old one, strictly greater than 50 ms: the colour did not move.
        assert_eq!(audio_buffer_level(50.0), Level::Normal);
        assert_eq!(audio_buffer_level(50.1), Level::High);
    }

    /// A source's cost names its threshold state in words.
    #[test]
    fn performance_cards_say_high() {
        assert_eq!(perf_total_text(5.5, Level::Normal), "5.50 ms total");
        assert_eq!(perf_total_text(8.0, Level::High), "8.00 ms total · high");
        assert_eq!(
            perf_total_text(20.0, Level::Over),
            "20.00 ms total · very high"
        );
    }

    /// The Stats/Performance owned input is rebuilt once per sampling period, not per frame: the
    /// three extra 4 Hz frames the old tick forced do no work and keep the same strings.
    #[test]
    fn the_dock_input_gate_rebuilds_once_per_period_not_per_frame() {
        let mut gate = RefreshGate::default();
        let t0 = Instant::now();
        assert!(gate.due(t0, INPUT_PERIOD), "the first frame builds");
        assert_eq!(gate.builds(), 1);
        for ms in [250, 500, 750] {
            assert!(
                !gate.due(t0 + Duration::from_millis(ms), INPUT_PERIOD),
                "a frame inside the period must not rebuild"
            );
        }
        assert_eq!(gate.builds(), 1, "no rebuild between samples");
        assert!(
            gate.due(t0 + INPUT_PERIOD, INPUT_PERIOD),
            "the next sample rebuilds once"
        );
        assert_eq!(gate.builds(), 2);
    }

    /// A tick with no rebuild keeps the cached rows (same `String` allocation), and the next sample
    /// replaces them with the changed value.
    #[test]
    fn a_skipped_tick_keeps_the_cached_rows_and_a_sample_changes_them() {
        let mut gate = RefreshGate::default();
        let mut data = StatsData::default();
        let t0 = Instant::now();
        if gate.due(t0, INPUT_PERIOD) {
            data = StatsData {
                channels: vec![("Mic/Aux".to_string(), 12.0, true)],
                ..Default::default()
            };
        }
        let cached = data.channels[0].0.as_ptr();
        if gate.due(t0 + Duration::from_millis(250), INPUT_PERIOD) {
            data = StatsData {
                channels: vec![("Mic/Aux".to_string(), 12.0, true)],
                ..Default::default()
            };
        }
        assert_eq!(
            data.channels[0].0.as_ptr(),
            cached,
            "no rebuild, no new string"
        );
        assert_eq!(data.channels[0].0, "Mic/Aux");
        if gate.due(t0 + INPUT_PERIOD, INPUT_PERIOD) {
            data = StatsData {
                channels: vec![("Mic/Aux".to_string(), 62.0, true)],
                ..Default::default()
            };
        }
        assert_eq!(data.channels[0].1, 62.0, "the changed sample is carried");
        assert_eq!(gate.builds(), 2);
    }

    /// The Stats dock's per-frame cost: four 4 Hz passes vs one 1 Hz pass over the same synthetic
    /// input (8 channels, 2 links). The point is the ratio the tick change removes; the absolute
    /// numbers are this machine's (egui layout included, no GPU).
    #[test]
    fn stats_dock_frame_cost_4hz_vs_1hz() {
        let channels: Vec<(String, f32, bool)> = (0..8)
            .map(|i| (format!("Channel {i}"), 12.0 + i as f32, true))
            .collect();
        let status = EngineStatus::default();
        let sys = Snapshot::default();
        let input = StatsInput {
            status: &status,
            sys: &sys,
            destinations: &[],
            record_kbps_setting: 6000,
            replay_active: false,
            channels: &channels,
            links: &[],
            receivers: &[],
            remote_clients: None,
            fps_target: 30,
            gpu_priority: false,
        };
        let mut cfg = UiSettings::default();
        let mut smooth = Smooth::default();
        let ctx = egui::Context::default();
        let mut pass = |n: usize| {
            let started = Instant::now();
            for _ in 0..n {
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    stats_dock(ui, &input, &mut cfg, &mut smooth);
                });
                // We are not a renderer: acknowledge the font/texture deltas so dropping the
                // output does not trip epaint's "unapplied deltas" guard.
                output.textures_delta.clear();
            }
            started.elapsed()
        };
        pass(3); // warm fonts/layout
        let four = pass(4);
        let one = pass(1);
        println!(
            "stats dock (8 channels): 4 Hz {:.3} ms/s (4 passes), 1 Hz {:.3} ms/s (1 pass); \
             per pass {:.3} ms",
            four.as_secs_f64() * 1000.0,
            one.as_secs_f64() * 1000.0,
            one.as_secs_f64() * 1000.0
        );
        assert!(one <= four, "one pass cannot cost more than four");
    }
}
