//! The View → Docks menu, the Stats dock and the Performance Monitor dock.
//! The layout itself (drag, snap, float, persist) lives in `layout.rs`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, RichText, Sense, Shape, Stroke, Vec2};
use ferrous_core::UiSettings;
use ferrous_engine::{EngineStatus, SourcePerf};
use ferrous_sysmon::Snapshot;

pub use crate::layout::Dock;
use crate::layout::{self, Layout, Preset, PRESETS};
use crate::theme;

/// The View → Docks menu: show/hide and float every dock, lock the layout,
/// choose snap guides, apply a preset, save and recall named layouts.
/// "Enable preview" and its frame-rate cap (View menu and the preview's
/// right-click menu).
pub fn preview_menu(ui: &mut egui::Ui, settings: &mut UiSettings) {
    ui.checkbox(&mut settings.preview_enabled, "Enable preview")
        .on_hover_text("Turn off to save the CPU/GPU used to draw the preview. Streaming and recording are unaffected.");
    ui.add_enabled_ui(settings.preview_enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label("Preview rate");
            for (fps, label) in [(0, "Match canvas"), (30, "30"), (15, "15")] {
                ui.selectable_value(&mut settings.preview_max_fps, fps, label);
            }
        });
        ui.checkbox(&mut settings.preview_slow_when_inactive, "Slow the preview to 30 fps while another window is in front")
            .on_hover_text("Saves GPU and CPU for your game while Ferrous is behind it. Streaming and recordings are unaffected.");
        ui.horizontal(|ui| {
            ui.label("Vertical preview detail");
            for (level, label) in [(0u8, "Full"), (1, "Half"), (2, "Quarter")] {
                ui.selectable_value(&mut settings.vertical_preview_detail, level, label);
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
    ui.set_min_width(260.0);
    ui.set_max_width(300.0);
    let custom: Vec<(layout::Dock, String)> = settings
        .custom_docks
        .iter()
        .map(|c| (layout::Dock::Custom(c.id), c.name.clone()))
        .collect();
    let all = layout::ALL
        .iter()
        .map(|d| (*d, d.title().to_string()))
        .chain(custom);
    for (d, title) in all {
        let open = l.is_open(d);
        ui.horizontal(|ui| {
            let mut shown = open;
            // Reopening is always allowed; closing only if `can_close` (a canvas needs the other open).
            let r = ui.add_enabled(
                !open || l.can_close(d),
                egui::Checkbox::new(&mut shown, title),
            );
            if r.changed() {
                if shown {
                    l.open(d)
                } else {
                    l.close(d)
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if open {
                    let mut floating = l.is_floating(d);
                    if ui
                        .toggle_value(&mut floating, "float")
                        .on_hover_text(
                            "Show in its own window (or drag its tab out of the main window)",
                        )
                        .changed()
                    {
                        if floating {
                            let at = ui.ctx().content_rect().center() - egui::vec2(170.0, 190.0);
                            l.float(d, at);
                        } else {
                            l.dock_back(d);
                        }
                    }
                }
            });
        });
    }
    ui.separator();
    preview_menu(ui, settings);
    ui.separator();
    let edit_custom = ui
        .button("🌐 Custom Browser Docks…")
        .on_hover_text("Add docks that show a web page: chat, alerts, activity feeds")
        .clicked();
    if edit_custom {
        ui.close();
    }
    ui.separator();
    ui.checkbox(&mut settings.lock_layout, "🔒 Lock layout")
        .on_hover_text("Prevent docks from being dragged or closed by accident");
    ui.separator();
    ui.menu_button("Layout presets", |ui| {
        for p in PRESETS {
            if ui.button(p.label()).clicked() {
                *l = Layout::from_preset(p);
                ui.close();
            }
        }
    });
    ui.menu_button("Saved layouts", |ui| {
        if settings.saved_layouts.is_empty() {
            ui.label(
                RichText::new("No saved layouts yet")
                    .small()
                    .color(theme::muted()),
            );
        }
        let mut remove = None;
        for (name, data) in &settings.saved_layouts {
            ui.horizontal(|ui| {
                if ui.button(name).clicked() {
                    if let Some(tree) = layout::parse(data) {
                        l.tree = tree;
                        l.ensure_preview();
                    }
                    ui.close();
                }
                if ui
                    .small_button("🗑")
                    .on_hover_text("Delete this layout")
                    .clicked()
                {
                    remove = Some(name.clone());
                }
            });
        }
        if let Some(n) = remove {
            settings.saved_layouts.remove(&n);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(new_name)
                    .hint_text("Layout name")
                    .desired_width(140.0),
            );
            if ui
                .add_enabled(
                    !new_name.trim().is_empty(),
                    egui::Button::new("Save current"),
                )
                .clicked()
            {
                settings
                    .saved_layouts
                    .insert(new_name.trim().to_string(), layout::serialize(&l.tree));
                new_name.clear();
            }
        });
    });
    if ui.button("Reset to default layout").clicked() {
        *l = Layout::from_preset(Preset::Ferrous);
        settings.lock_layout = false;
        ui.close();
    }
    edit_custom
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

pub fn sparkline(ui: &mut egui::Ui, h: &History, max: f32, color: Color32, size: Vec2) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3, theme::bg());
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
    let mut fill = pts.clone();
    fill.push(Pos2::new(rect.right(), rect.bottom()));
    fill.push(Pos2::new(pts[0].x, rect.bottom()));
    // Convex fill isn't guaranteed; draw thin vertical bars for the area instead.
    for w in pts.windows(2) {
        p.add(Shape::convex_polygon(
            vec![
                w[0],
                w[1],
                Pos2::new(w[1].x, rect.bottom()),
                Pos2::new(w[0].x, rect.bottom()),
            ],
            color.linear_multiply(0.18),
            Stroke::NONE,
        ));
    }
    p.add(Shape::line(pts, Stroke::new(1.5, color)));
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

fn fmt_bytes(b: u64) -> String {
    let gb = b as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", b as f64 / 1_048_576.0)
    }
}

// ---------------------------------------------------------------- stats

pub struct StatsInput<'a> {
    pub status: &'a EngineStatus,
    pub sys: &'a Snapshot,
    pub destinations: &'a [(String, bool, bool, f32, u64)],
    pub record_kbps_setting: u32,
    pub replay_active: bool,
    pub channels: Vec<(String, f32, bool)>,
    pub links: Vec<(String, u16, std::sync::Arc<ferrous_link::SenderStats>)>,
    pub remote_clients: Option<usize>,
    pub fps_target: u32,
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

/// One readout in the Stats dock.
enum Stat {
    /// Label, value, optional note on the right (muted).
    Pair(String, RichText, Option<String>),
    /// Label (with its value), caption under the bar, fill 0..1, colour.
    Bar(String, String, f32, Color32),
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
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(value.clone());
                        if let Some(n) = note {
                            ui.label(RichText::new(n).small().color(theme::muted()));
                        }
                    });
                });
            }
            Stat::Bar(label, caption, frac, color) => {
                ui.label(RichText::new(label).color(theme::text()));
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 6.0),
                    egui::Sense::hover(),
                );
                let p = ui.painter();
                p.rect_filled(rect, 3.0, theme::surface());
                let mut fill = rect;
                fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
                if fill.width() > 0.5 {
                    p.rect_filled(fill, 3.0, *color);
                }
                ui.label(RichText::new(caption).small().color(theme::muted()));
                ui.add_space(2.0);
            }
            Stat::Missed(n) => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Missed frames").color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if *n > 0 {
                            pill(ui, &n.to_string(), theme::live());
                        } else {
                            ui.label(RichText::new("0").color(theme::ok()));
                        }
                    });
                })
                .response
                .on_hover_text("Frames the compositor couldn't finish in time since the start (they repeat the previous frame). Any at all means rendering is falling behind.");
            }
            Stat::Hinted(inner, text) => {
                ui.scope(|ui| inner.show(ui)).response.on_hover_text(*text);
            }
        }
    }
}

/// The normal colour, amber from `warn`, red from `bad` (all in percent).
fn bar_color(v: f32, warn: f32, bad: f32, normal: Color32) -> Color32 {
    if v >= bad {
        theme::live()
    } else if v >= warn {
        theme::warn()
    } else {
        normal
    }
}

/// A small rounded status label: tinted fill, text in the same hue.
fn pill(ui: &mut egui::Ui, text: &str, tone: Color32) {
    egui::Frame::new()
        .fill(tone.linear_multiply(0.22))
        .corner_radius(99)
        .inner_margin(egui::Margin::symmetric(9, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .small()
                    .strong()
                    .color(tone.lerp_to_gamma(Color32::WHITE, 0.35)),
            );
        });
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

pub fn stats_dock(
    ui: &mut egui::Ui,
    s: &StatsInput<'_>,
    cfg: &mut UiSettings,
    smooth: &mut Smooth,
) {
    ui.horizontal(|ui| {
        crate::widgets::dock_title(ui, "Stats");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button("⚙ Choose stats", |ui| {
                for (group, items) in STAT_GROUPS {
                    ui.label(RichText::new(*group).strong());
                    for (id, label) in *items {
                        let mut on = !cfg.hidden_stats.iter().any(|h| h == id);
                        if ui.checkbox(&mut on, *label).changed() {
                            if on {
                                cfg.hidden_stats.retain(|h| h != id);
                            } else {
                                cfg.hidden_stats.push(id.to_string());
                            }
                        }
                    }
                }
                ui.separator();
                if ui.button("Show all").clicked() {
                    cfg.hidden_stats.clear();
                }
            });
        });
    });
    let on = |id: &str| !cfg.hidden_stats.iter().any(|h| h == id);
    let st = s.status;
    let sys = s.sys;
    egui::ScrollArea::vertical().id_salt("stats_scroll").show(ui, |ui| {
        // Collected first, then laid out in as many columns as the dock's width holds (a wide dock
        // used to show one column with empty space beside it, and needed scrolling).
        let budget = 1000.0 / s.fps_target.max(1) as f32;
        let fps = smooth.get("fps", st.fps);
        let ft = smooth.get("ft", st.render_ms);
        let mut groups: Vec<(&str, Vec<Stat>)> = Vec::new();

        let mut g = Vec::new();
        if on("fps") {
            g.push(Stat::Pair("Frame rate".into(), RichText::new(format!("{fps:.1} / {} fps", s.fps_target)).color(level(s.fps_target as f32 - fps, 1.0, 5.0)), on("max_frame").then(|| format!("worst {:.1} ms", st.max_frame_ms))));
        } else if on("max_frame") {
            g.push(Stat::Pair("Worst frame (1 s)".into(), RichText::new(format!("{:.2} ms", st.max_frame_ms)), None));
        }
        if on("frame_time") {
            let frac = ft / budget;
            g.push(Stat::Bar("Frame time".into(), format!("{ft:.1} ms of {budget:.1} ms budget"), frac, bar_color(frac * 100.0, 70.0, 100.0, theme::accent2())));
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
            g.push(Stat::Bar(format!("CPU {v:.1}%"), format!("{:.0}% of one core", sys.own.cpu), v / 100.0, bar_color(v, 50.0, 80.0, theme::accent())));
        }
        if on("ember_mem") {
            let frac = sys.own.mem_bytes as f32 / sys.sys_mem_total.max(1) as f32;
            g.push(Stat::Bar(format!("Memory {}", fmt_bytes(sys.own.mem_bytes)), format!("{:.1}% of system memory", frac * 100.0), frac, theme::accent().lerp_to_gamma(theme::accent2(), 0.5)));
        }
        groups.push(("Ferrous Studio", g));

        let mut g = Vec::new();
        if on("gpu") {
            match sys.gpu {
                Some(v) => {
                    let v = smooth.get("gpu", v);
                    g.push(Stat::Bar(format!("GPU {v:.0}%"), "busiest engine".into(), v / 100.0, bar_color(v, 80.0, 95.0, theme::ok())));
                }
                None => g.push(Stat::Pair("GPU".into(), RichText::new("n/a on this system"), None)),
            }
            if sys.elevated == Some(false) {
                g.push(Stat::Pair("GPU priority".into(), RichText::new("limited (not administrator)").color(theme::live()), None).hint("Windows only gives a program the top GPU scheduling priority when it runs as administrator. When a game uses the whole GPU, Ferrous Studio can then fall behind. Close it and start it again with right-click, Run as administrator."));
            }
            if !sys.other_encoders.is_empty() {
                g.push(Stat::Pair("Other encoders".into(), RichText::new(sys.other_encoders.join(", ")).color(theme::live()), None).hint("These programs are using the graphics card's video encoder at the same time as Ferrous Studio (screen sharing, GeForce Experience recording, another recorder). They share one encoder chip, so each slows the others down. Close them if frames are dropping."));
            }
            // A card that is busy but held at a low clock (NVIDIA's "Optimal power" mode does this
            // to programs that encode) reads as heavy load and drops frames.
            if let (Some((now, max)), Some(load)) = (sys.gpu_clock, sys.gpu) {
                let low = load >= 10.0 && (now as f32) < max as f32 * 0.6;
                let mut row = Stat::Pair("GPU clock".into(), RichText::new(format!("{now} of {max} MHz")).color(if low { theme::live() } else { theme::text() }), None);
                if low {
                    row = row.hint("The graphics card is running at a low clock while busy, which makes it slower and look more loaded than it is. In the NVIDIA Control Panel, Manage 3D settings, Program Settings, add Ferrous Studio and set Power management mode to Prefer maximum performance.");
                }
                g.push(row);
            }
        }
        if on("sys_cpu") {
            let v = smooth.get("sys_cpu", sys.sys_cpu);
            g.push(Stat::Bar(format!("CPU {v:.1}%"), format!("{} threads", sys.cores), v / 100.0, bar_color(v, 70.0, 90.0, theme::accent())));
        }
        if on("sys_mem") {
            let pct = sys.sys_mem_used as f32 / sys.sys_mem_total.max(1) as f32 * 100.0;
            g.push(Stat::Bar(format!("Memory {pct:.0}%"), format!("{} of {}", fmt_bytes(sys.sys_mem_used), fmt_bytes(sys.sys_mem_total)), pct / 100.0, bar_color(pct, 80.0, 92.0, theme::accent2())));
        }
        if on("vram") {
            g.push(Stat::Pair("GPU memory".into(), RichText::new(sys.vram_used.map(fmt_bytes).unwrap_or_else(|| "n/a".into())), None));
        }
        groups.push(("System", g));

        let mut g = Vec::new();
        if on("disk_free") {
            g.push(Stat::Pair("Free space".into(), RichText::new(sys.disk_free.map(fmt_bytes).unwrap_or_else(|| "unknown".into())), None).hint("On the drive recordings are saved to."));
        }
        if on("rec_left") {
            let kbps = if st.recording.active && st.recording.bitrate_kbps > 0.0 { st.recording.bitrate_kbps } else { s.record_kbps_setting as f32 };
            let left = sys.disk_free.map(|b| b as f32 * 8.0 / 1000.0 / kbps.max(1.0));
            g.push(Stat::Pair("Recording time left".into(), match left {
                Some(secs) => RichText::new(format!("~{} h {:02} min", (secs / 3600.0) as u32, (secs / 60.0) as u32 % 60)).color(if secs < 1800.0 { theme::live() } else { theme::text() }),
                None => RichText::new("unknown"),
            }, Some(format!("at {:.1} Mbps", kbps / 1000.0))));
        }
        groups.push(("Storage", g));
        groups.retain(|(_, g)| !g.is_empty());

        // Overall health, in the header pill.
        let (health, tone) = if fps < s.fps_target as f32 - 5.0 || ft > budget {
            ("Struggling", theme::live())
        } else if fps < s.fps_target as f32 - 1.0 || ft > budget * 0.7 || sys.sys_cpu > 90.0 {
            ("Under strain", theme::warn())
        } else {
            ("All smooth", theme::ok())
        };
        ui.horizontal(|ui| {
            pill(ui, health, tone);
        });
        ui.add_space(4.0);

        // As many columns of groups as the dock's width holds.
        let width = ui.available_width();
        let cols = ((width + 18.0) / 300.0).floor().clamp(1.0, 4.0) as usize;
        let col_w = (width - 18.0 * (cols as f32 - 1.0)) / cols as f32;
        let mut columns: Vec<Vec<&(&str, Vec<Stat>)>> = vec![Vec::new(); cols];
        let mut heights = vec![0usize; cols];
        for gr in &groups {
            let c = (0..cols).min_by_key(|&c| heights[c]).unwrap_or(0);
            heights[c] += gr.1.len() + 1;
            columns[c].push(gr);
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            for col in &columns {
                ui.allocate_ui_with_layout(Vec2::new(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(col_w);
                    for (name, stats) in col {
                        crate::widgets::section_title(ui, name);
                        for st in stats {
                            st.show(ui);
                        }
                        ui.add_space(8.0);
                    }
                });
            }
        });
        if on("outputs") && ui.available_width() < 520.0 {
            // Narrow dock: one wrapped line per output instead of a six-column table.
            ui.add_space(6.0);
            crate::widgets::section_title(ui, "Outputs");
            let out = |ui: &mut egui::Ui, name: &str, o: &ferrous_engine::OutputStatus| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(name).strong());
                    let (txt, col) = if o.reconnecting && !o.active { ("Reconnecting", theme::warn()) } else if o.active { ("Live", theme::ok()) } else { ("Off", theme::muted()) };
                    ui.colored_label(col, txt);
                    if o.active {
                        let total = (o.frames_written + o.frames_skipped).max(1);
                        let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                        ui.label(crate::widgets::fmt_duration(o.elapsed));
                        ui.label(format!("{:.0} kbps", o.bitrate_kbps));
                        ui.colored_label(level(pct, 0.5, 2.0), format!("{} skipped ({pct:.1}%)", o.frames_skipped));
                        if o.speed > 0.0 {
                            ui.colored_label(if o.speed < 0.97 { theme::warn() } else { theme::text() }, format!("{:.2}x", o.speed));
                        }
                    }
                });
            };
            out(ui, "Stream", &st.streaming);
            out(ui, "Recording", &st.recording);
            for (name, live, retry, kbps, skipped) in s.destinations {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(name).strong());
                    ui.colored_label(if *live { theme::ok() } else { theme::warn() }, if *live { "Live" } else if *retry { "Reconnecting" } else { "Down" });
                    ui.label(format!("{kbps:.0} kbps · {skipped} skipped"));
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Replay buffer").strong());
                ui.colored_label(if s.replay_active { theme::ok() } else { theme::muted() }, if s.replay_active { "Buffering" } else { "Off" });
            });
        } else if on("outputs") {
            ui.add_space(6.0);
            crate::widgets::section_title(ui, "Outputs");
            egui::Grid::new("outputs_grid").num_columns(6).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                for h in ["Output", "Status", "Time", "Bitrate", "Skipped (encoder)", "Speed"] {
                    ui.label(RichText::new(h).small().strong());
                }
                ui.end_row();
                let mut out = |name: &str, o: &ferrous_engine::OutputStatus| {
                    ui.label(name);
                    let (txt, col) = if o.reconnecting && !o.active { ("Reconnecting", theme::warn()) } else if o.active { ("Live", theme::ok()) } else { ("Off", theme::muted()) };
                    ui.colored_label(col, txt);
                    ui.label(if o.active { crate::widgets::fmt_duration(o.elapsed) } else { "-".into() });
                    ui.label(if o.active { format!("{:.0} kbps", o.bitrate_kbps) } else { "-".into() });
                    let total = (o.frames_written + o.frames_skipped).max(1);
                    let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                    ui.colored_label(level(pct, 0.5, 2.0), if o.active { format!("{} ({pct:.1}%)", o.frames_skipped) } else { "-".into() });
                    ui.colored_label(if o.active && o.speed > 0.0 && o.speed < 0.97 { theme::warn() } else { theme::text() }, if o.active && o.speed > 0.0 { format!("{:.2}x", o.speed) } else { "-".into() });
                    ui.end_row();
                };
                out("Stream", &st.streaming);
                out("Recording", &st.recording);
                for (name, live, retry, kbps, skipped) in s.destinations {
                    ui.label(name);
                    ui.colored_label(if *live { theme::ok() } else { theme::warn() }, if *live { "Live" } else if *retry { "Reconnecting" } else { "Down" });
                    ui.label("-");
                    ui.label(format!("{kbps:.0} kbps"));
                    ui.label(skipped.to_string());
                    ui.label("-");
                    ui.end_row();
                }
                ui.label("Replay buffer");
                ui.colored_label(if s.replay_active { theme::ok() } else { theme::muted() }, if s.replay_active { "Buffering" } else { "Off" });
                for _ in 0..4 {
                    ui.label("");
                }
                ui.end_row();
            });
        }
        if on("audio_buffers") && !s.channels.is_empty() {
            ui.add_space(6.0);
            crate::widgets::section_title(ui, "Audio buffers");
            egui::Grid::new("audio_grid").num_columns(2).striped(true).show(ui, |ui| {
                for (name, ms, active) in &s.channels {
                    ui.label(name);
                    if *active {
                        ui.colored_label(if *ms > 50.0 { theme::warn() } else { theme::text() }, format!("{ms:.0} ms queued"));
                    } else {
                        ui.colored_label(theme::muted(), "no input");
                    }
                    ui.end_row();
                }
            });
        }
        if on("links") && !s.links.is_empty() {
            ui.add_space(6.0);
            crate::widgets::section_title(ui, "Ferrous Link outputs");
            egui::Grid::new("links_grid").num_columns(5).striped(true).show(ui, |ui| {
                for h in ["Link", "Receivers", "Bandwidth", "JPEG quality", "Dropped / skipped"] {
                    ui.label(RichText::new(h).small().strong());
                }
                ui.end_row();
                for (name, port, st) in &s.links {
                    ui.label(format!("{name} :{port}"));
                    ui.label(st.clients.load(Relaxed).to_string());
                    ui.label(format!("{:.1} Mbps", st.kbps.load(Relaxed) as f32 / 1000.0));
                    let q = st.quality.load(Relaxed);
                    ui.label(if q > 0 { q.to_string() } else { "-".into() });
                    ui.label(format!("{} / {}", st.frames_dropped.load(Relaxed), st.frames_skipped.load(Relaxed)));
                    ui.end_row();
                }
            });
        }
        if on("remote") {
            ui.add_space(6.0);
            ui.label(RichText::new(match s.remote_clients {
                Some(n) => format!("Remote control: {n} client(s) connected"),
                None => "Remote control: off".into(),
            }).color(theme::muted()));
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
    last_sample: Option<Instant>,
    sort_by_cost: bool,
}

pub struct PerfRow {
    pub id: u64,
    pub scene: String,
    pub name: String,
    pub kind: &'static str,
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
    fps: f32,
    cfg: &mut UiSettings,
    smooth: &mut Smooth,
) {
    // Sample histories at 4 Hz.
    if st
        .last_sample
        .is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
    {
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
            let helper_gpu: f32 = r
                .perf
                .pids
                .iter()
                .filter_map(|p| sys.per_pid.get(p))
                .filter_map(|p| p.gpu)
                .sum();
            st.gpu
                .entry(r.id)
                .or_default()
                .push(r.perf.gpu_ms.map(|g| g * fps / 10.0).unwrap_or(0.0) + helper_gpu);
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
    }
    // Header: title, sort and scene filter on one wrapping row.
    ui.horizontal_wrapped(|ui| {
        crate::widgets::dock_title(ui, "Performance Monitor");
        ui.toggle_value(&mut st.sort_by_cost, "Sort by cost");
        crate::widgets::tip(
            ui.checkbox(&mut cfg.perf_current_scene_only, "Current scene only"),
            "Current scene only",
        );
    });
    let own = smooth.get("perf_own", sys.own.cpu);
    let own_pct = own / sys.cores.max(1) as f32;
    let gpu_now = sys.gpu.map(|g| smooth.get("perf_gpu", g));
    // One graph with both lines, a legend with the live numbers, labelled gridlines and time ends.
    let r = labelled_graph(
        ui,
        &st.total_cpu,
        gpu_now.map(|_| &st.total_gpu),
        sys.cores.max(1) as f32,
        own_pct,
        gpu_now,
    );
    r.on_hover_text("Task Manager and RTSS show the CPU figure as a share of all cores. A program using several cores can pass 100% of one core: 200% means two cores' worth of work.");
    ui.label(
        RichText::new(format!("CPU {own_pct:.1}% of all cores = {own:.0}% of one core. GPU is the busiest engine on this system."))
            .small()
            .color(theme::muted()),
    );
    ui.add_space(6.0);
    let mut order: Vec<&PerfRow> = rows.iter().collect();
    if st.sort_by_cost {
        let cost = |r: &PerfRow| r.perf.source_ms + r.perf.composite_ms;
        order.sort_by(|a, b| cost(b).total_cmp(&cost(a)));
    }
    perf_cards(ui, st, &order, outputs, sys, smooth, ui.available_width());
    ui.ctx().request_repaint_after(Duration::from_millis(250));
}

/// CPU and GPU history in one chart: gridlines labelled in percent, "60 s ago" and "now" under the
/// ends, and the latest values written at the right edge of each line.
fn labelled_graph(
    ui: &mut egui::Ui,
    cpu: &History,
    gpu: Option<&History>,
    cores: f32,
    cpu_now: f32,
    gpu_now: Option<f32>,
) -> egui::Response {
    let cpu_col = theme::accent();
    let gpu_col = theme::ok();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let key = |ui: &mut egui::Ui, col: Color32, text: String| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 10.0), Sense::hover());
            ui.painter()
                .line_segment([r.left_center(), r.right_center()], Stroke::new(3.0, col));
            ui.label(RichText::new(text).small().color(theme::text()));
        };
        key(ui, cpu_col, format!("Ferrous Studio CPU {cpu_now:.1}%"));
        match gpu_now {
            Some(g) => key(ui, gpu_col, format!("System GPU {g:.0}%")),
            None => {
                ui.label(
                    RichText::new("System GPU: n/a")
                        .small()
                        .color(theme::muted()),
                );
            }
        }
    });
    let height = 92.0;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(80.0), height),
        Sense::hover(),
    );
    let p = ui.painter_at(rect);
    let left = 34.0;
    let right = 62.0;
    let plot = egui::Rect::from_min_max(
        egui::pos2(rect.left() + left, rect.top() + 6.0),
        egui::pos2(rect.right() - right, rect.bottom() - 18.0),
    );
    p.rect_filled(plot, 3, theme::bg());
    // Both lines on one percent scale: CPU as a share of all cores, GPU as reported.
    let cpu_pts: Vec<f32> = cpu.0.iter().map(|v| v / cores).collect();
    let gpu_pts: Vec<f32> = gpu
        .map(|g| g.0.iter().copied().collect())
        .unwrap_or_default();
    let peak = cpu_pts
        .iter()
        .chain(gpu_pts.iter())
        .copied()
        .fold(0.0, f32::max)
        * 1.2;
    let top = [25.0_f32, 50.0, 100.0]
        .into_iter()
        .find(|t| *t >= peak)
        .unwrap_or(100.0);
    for frac in [0.0, 0.5, 1.0] {
        let y = plot.bottom() - frac * plot.height();
        p.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.0, theme::border()),
        );
        p.text(
            egui::pos2(plot.left() - 5.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{:.0}%", top * frac),
            egui::FontId::proportional(10.5),
            theme::muted(),
        );
    }
    let n = HISTORY_LEN as f32;
    let line = |vals: &[f32], col: Color32| -> Option<Pos2> {
        if vals.len() < 2 {
            return None;
        }
        let start = HISTORY_LEN - vals.len();
        let pts: Vec<Pos2> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| {
                egui::pos2(
                    plot.left() + (start + i) as f32 / (n - 1.0) * plot.width(),
                    plot.bottom() - (v / top).clamp(0.0, 1.0) * plot.height(),
                )
            })
            .collect();
        let end = *pts.last()?;
        p.add(Shape::line(pts, Stroke::new(1.6, col)));
        p.circle_filled(end, 2.5, col);
        Some(end)
    };
    let cpu_end = line(&cpu_pts, cpu_col);
    let gpu_end = line(&gpu_pts, gpu_col);
    // Value labels at the line ends; nudged apart if the two would overlap.
    let (mut cy, mut gy) = (cpu_end.map(|e| e.y), gpu_end.map(|e| e.y));
    if let (Some(a), Some(b)) = (cy, gy) {
        if (a - b).abs() < 12.0 {
            let mid = (a + b) / 2.0;
            let (up, down) = (mid - 6.0, mid + 6.0);
            if a < b {
                cy = Some(up);
                gy = Some(down)
            } else {
                cy = Some(down);
                gy = Some(up)
            }
        }
    }
    if let Some(y) = cy {
        p.text(
            egui::pos2(plot.right() + 6.0, y),
            egui::Align2::LEFT_CENTER,
            format!("CPU {cpu_now:.0}%"),
            egui::FontId::proportional(10.5),
            cpu_col,
        );
    }
    if let (Some(y), Some(g)) = (gy, gpu_now) {
        p.text(
            egui::pos2(plot.right() + 6.0, y),
            egui::Align2::LEFT_CENTER,
            format!("GPU {g:.0}%"),
            egui::FontId::proportional(10.5),
            gpu_col,
        );
    }
    p.text(
        egui::pos2(plot.left(), rect.bottom() - 1.0),
        egui::Align2::LEFT_BOTTOM,
        "60 s ago",
        egui::FontId::proportional(10.5),
        theme::muted(),
    );
    p.text(
        egui::pos2(plot.right(), rect.bottom() - 1.0),
        egui::Align2::RIGHT_BOTTOM,
        "now",
        egui::FontId::proportional(10.5),
        theme::muted(),
    );
    resp
}

type Card<'a> = Box<dyn FnOnce(&mut egui::Ui, &mut Smooth) + 'a>;

/// One card per source or output: name and total cost on top, then labelled figures in three
/// columns, then its history graphs with their own captions. Cards flow into columns in a wide dock.
fn perf_cards(
    ui: &mut egui::Ui,
    st: &PerfState,
    order: &[&PerfRow],
    outputs: &[(String, u32)],
    sys: &Snapshot,
    smooth: &mut Smooth,
    width: f32,
) {
    let cols = ((width + 8.0) / 330.0).floor().clamp(1.0, 4.0) as usize;
    let card_w = (width - 8.0 * (cols as f32 - 1.0) - 14.0) / cols as f32;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Per source, ms per frame")
                .small()
                .color(theme::muted()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(if st.sort_by_cost {
                    "sorted by cost"
                } else {
                    "scene order"
                })
                .small()
                .color(theme::muted()),
            );
        });
    });
    let figure = |ui: &mut egui::Ui, label: &str, value: String, col: Color32| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(label).small().color(theme::muted()));
            ui.label(RichText::new(value).color(col));
        });
    };
    let hist =
        |ui: &mut egui::Ui, caption: &str, h: Option<&History>, max: f32, col: Color32, w: f32| {
            if let Some(h) = h {
                ui.label(RichText::new(caption).small().color(theme::muted()));
                sparkline(ui, h, max, col, Vec2::new(w, 18.0));
            }
        };
    egui::ScrollArea::vertical()
        .id_salt("perf_scroll")
        .show(ui, |ui| {
            let mut cards: Vec<Card<'_>> = Vec::new();
            for r in order {
                let r: &PerfRow = r;
                cards.push(Box::new(move |ui, smooth| {
                    let src = smooth.get(&format!("s{}", r.id), r.perf.source_ms);
                    let comp = smooth.get(&format!("c{}", r.id), r.perf.composite_ms);
                    let total = src + comp;
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(&r.name).strong()).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{total:.2} ms total"))
                                    .color(level(total, 6.0, 14.0)),
                            );
                        });
                    });
                    ui.label(
                        RichText::new(format!("{} · {}", r.kind, r.scene))
                            .small()
                            .color(theme::muted()),
                    );
                    ui.columns(3, |c| {
                        figure(
                            &mut c[0],
                            "Capture",
                            format!("{src:.2}"),
                            level(src, 4.0, 10.0),
                        );
                        figure(
                            &mut c[1],
                            "Compositing",
                            format!("{comp:.2}"),
                            level(comp, 4.0, 10.0),
                        );
                        match r.perf.gpu_ms {
                            Some(ms) => figure(
                                &mut c[2],
                                "GPU est.",
                                format!("{:.3}", smooth.get(&format!("g{}", r.id), ms)),
                                theme::text(),
                            ),
                            None => figure(&mut c[2], "GPU", "CPU path".into(), theme::muted()),
                        }
                    });
                    let helpers: Vec<_> = r
                        .perf
                        .pids
                        .iter()
                        .filter_map(|p| sys.per_pid.get(p))
                        .collect();
                    if !helpers.is_empty() {
                        let c: f32 = helpers.iter().map(|p| p.cpu).sum();
                        let m: u64 = helpers.iter().map(|p| p.mem_bytes).sum();
                        ui.label(
                            RichText::new(format!(
                                "Helper process: {:.0}% of a core · {}",
                                smooth.get(&format!("h{}", r.id), c),
                                fmt_bytes(m)
                            ))
                            .small()
                            .color(theme::muted()),
                        );
                    }
                    let w = ui.available_width();
                    hist(
                        ui,
                        "CPU, last 60 s (% of a core)",
                        st.cpu.get(&r.id),
                        10.0,
                        theme::accent(),
                        w,
                    );
                    hist(
                        ui,
                        "GPU, last 60 s",
                        st.gpu.get(&r.id),
                        10.0,
                        theme::ok(),
                        w,
                    );
                }));
            }
            for (label, pid) in outputs {
                let p = sys.per_pid.get(pid).copied().unwrap_or_default();
                cards.push(Box::new(move |ui, smooth| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(label).strong()).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!(
                                "{:.0}% of a core",
                                smooth.get(label, p.cpu)
                            )));
                        });
                    });
                    ui.label(
                        RichText::new("output · FFmpeg")
                            .small()
                            .color(theme::muted()),
                    );
                    ui.columns(3, |c| {
                        figure(&mut c[0], "CPU", format!("{:.0}%", p.cpu), theme::text());
                        figure(
                            &mut c[1],
                            "GPU",
                            p.gpu
                                .map(|g| format!("{g:.0}%"))
                                .unwrap_or_else(|| "-".into()),
                            theme::text(),
                        );
                        figure(&mut c[2], "Memory", fmt_bytes(p.mem_bytes), theme::text());
                    });
                    let w = ui.available_width();
                    hist(
                        ui,
                        "CPU, last 60 s (% of a core)",
                        st.proc_cpu.get(label),
                        100.0,
                        theme::accent(),
                        w,
                    );
                }));
            }
            let mut it = cards.into_iter();
            loop {
                let row: Vec<_> = it.by_ref().take(cols).collect();
                if row.is_empty() {
                    break;
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for card in row {
                        ui.allocate_ui_with_layout(
                            Vec2::new(card_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                egui::Frame::new()
                                    .fill(theme::surface())
                                    .corner_radius(10)
                                    .inner_margin(egui::Margin::symmetric(10, 8))
                                    .show(ui, |ui| {
                                        ui.set_width(card_w - 20.0);
                                        card(ui, smooth);
                                    });
                            },
                        );
                    }
                });
                ui.add_space(6.0);
            }
        });
}
