//! How the Stats and Performance Monitor docks are drawn. What they say is worked out in the parent.

use super::*;
use crate::icons::{self, Icon};
use crate::kit;
use crate::theme::hue;
use egui::{pos2, vec2, Align2, Rect};

type Hue = Color32;

fn group_look(name: &str) -> (Icon, Hue) {
    match name {
        "Rendering" => (Icon::Fit, theme::accent()),
        "Ferrous Studio" => (Icon::Cube, hue::violet()),
        "This PC" => (Icon::Desktop, hue::cyan()),
        _ => (Icon::Disk, hue::amber()),
    }
}

/// One line at the top that answers "is it alright?".
fn health(ui: &mut egui::Ui, level: Level) {
    let (text, icon, ink) = match level {
        Level::Normal => ("Everything is running smoothly", Icon::Check, theme::ok()),
        Level::High => ("Under some strain", Icon::Warn, theme::warn()),
        Level::Over => ("Falling behind", Icon::Warn, theme::live()),
    };
    let p = ui.painter().clone();
    let g = p.layout_no_wrap(
        text.into(),
        theme::font_display(theme::TYPE_BODY),
        ink.lerp_to_gamma(Color32::WHITE, 0.45),
    );
    let w = (g.size().x + 46.0).min(ui.available_width());
    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
    p.rect_filled(r, theme::radius_control(), theme::tint(ink, 0.24));
    let at = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), Vec2::splat(17.0));
    icons::paint(&p, at, icon, ink);
    p.with_clip_rect(r).galley(
        pos2(r.left() + 35.0, r.center().y - g.size().y / 2.0),
        g,
        ink,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, text));
}

/// Lays `cards` out in `cols` columns, each under the shortest one so far.
fn columns<T>(
    ui: &mut egui::Ui,
    cols: usize,
    cards: Vec<(f32, T)>,
    mut draw: impl FnMut(&mut egui::Ui, T),
) {
    let mut sorted: Vec<(f32, Vec<T>)> = (0..cols).map(|_| (0.0, Vec::new())).collect();
    for (h, card) in cards {
        let c = (0..cols).fold(0, |a, b| if sorted[b].0 < sorted[a].0 { b } else { a });
        sorted[c].0 += h;
        sorted[c].1.push(card);
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.columns(cols, |uis| {
            for (ui, (_, cards)) in uis.iter_mut().zip(sorted) {
                ui.spacing_mut().item_spacing = vec2(8.0, 12.0);
                for card in cards {
                    draw(ui, card);
                }
            }
        });
    });
}

pub(super) fn choose_stats(ui: &mut egui::Ui, cfg: &mut UiSettings) {
    // It stays open while several are ticked.
    kit::form_menu(ui, icons::entry(Icon::List, "Choose stats"), |ui| {
        menu_rhythm(ui);
        egui::ScrollArea::vertical()
            .max_height(520.0)
            .show(ui, |ui| {
                for (group, items) in STAT_GROUPS {
                    ui.add_space(theme::SPACE_XS);
                    ui.label(
                        RichText::new(*group)
                            .font(theme::font_display(theme::TYPE_SECONDARY))
                            .color(theme::muted()),
                    );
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
}

pub(super) fn stats_header(ui: &mut egui::Ui, level: Level, cfg: &mut UiSettings) {
    ui.horizontal(|ui| {
        let room = ui.available_width();
        ui.scope(|ui| {
            ui.set_max_width((room - 150.0).max(120.0));
            health(ui, level);
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            choose_stats(ui, cfg);
        });
    });
}

pub(super) fn stat_cards(ui: &mut egui::Ui, groups: Vec<(&str, Vec<Stat>)>) {
    let cols = ((ui.available_width() + 12.0) / 300.0)
        .floor()
        .clamp(1.0, 4.0) as usize;
    let cols = cols.min(groups.len().max(1));
    let cards = groups
        .into_iter()
        .map(|g| (50.0 + 40.0 * g.1.len() as f32, g))
        .collect();
    columns(ui, cols, cards, |ui, (name, stats)| {
        kit::card(ui, |ui| {
            let (icon, hue) = group_look(name);
            ui.spacing_mut().item_spacing.y = 0.0;
            kit::heading(ui, icon, hue, name, |_| {});
            ui.add_space(theme::SPACE_XS);
            for s in &stats {
                s.show(ui);
            }
        });
    });
}

/// A running (or idle) output, as one row of the Outputs card.
pub(super) struct OutputRow {
    pub name: String,
    pub look: (Icon, Hue),
    pub state: (&'static str, Hue),
    pub time: String,
    pub bitrate: String,
    /// Frames the encoder skipped and their share, when there were any.
    pub skipped: Option<(String, Level)>,
    pub by: Option<(&'static str, bool)>,
    pub slow: Option<String>,
}

pub(super) fn outputs(ui: &mut egui::Ui, rows: &[OutputRow]) {
    kit::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        kit::heading(ui, Icon::Broadcast, theme::live(), "Outputs", |_| {});
        ui.add_space(theme::SPACE_XS);
        let w = ui.available_width();
        let wide = w >= 480.0;
        let col = |f: f32| w * f;
        let small = theme::font_ui(theme::TYPE_SECONDARY);
        if wide {
            let (r, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
            for (x, t) in [
                (0.0, "Output"),
                (0.36, "Time"),
                (0.54, "Bitrate"),
                (0.72, "Encoded by"),
            ] {
                let at = pos2(r.left() + col(x), r.center().y);
                ui.painter()
                    .text(at, Align2::LEFT_CENTER, t, small.clone(), theme::muted());
            }
        }
        for row in rows {
            let (r, resp) =
                ui.allocate_exact_size(vec2(w, if wide { 44.0 } else { 52.0 }), Sense::hover());
            let p = ui.painter();
            p.hline(
                r.x_range(),
                r.top() + 0.5,
                Stroke::new(1.0, theme::line_soft()),
            );
            let y = r.center().y;
            let idle = row.time.is_empty() && row.bitrate.is_empty();
            let tone = if idle { theme::muted() } else { row.look.1 };
            icons::tile(
                p,
                Rect::from_center_size(pos2(r.left() + 13.0, y), Vec2::splat(26.0)),
                row.look.0,
                tone,
            );
            let body = theme::font_ui(theme::TYPE_BODY);
            let x = r.left() + 36.0;
            let mut notes = Vec::new();
            if let Some((s, l)) = &row.skipped {
                notes.push((s.clone(), l.ink(theme::muted())));
            }
            if let Some(s) = &row.slow {
                notes.push((s.clone(), theme::warn()));
            }
            if wide {
                let name = theme::font_display(theme::TYPE_BODY);
                kit::one_line(
                    p,
                    pos2(x, y),
                    &row.name,
                    name,
                    theme::text(),
                    col(0.36) - 44.0,
                );
                let last = r.left() + col(0.72);
                if idle {
                    p.text(
                        pos2(r.left() + col(0.36), y),
                        Align2::LEFT_CENTER,
                        row.state.0,
                        body,
                        row.state.1,
                    );
                } else {
                    let time = if row.time.is_empty() {
                        row.state.0
                    } else {
                        &row.time
                    };
                    p.text(
                        pos2(r.left() + col(0.36), y),
                        Align2::LEFT_CENTER,
                        time,
                        body.clone(),
                        theme::text(),
                    );
                    p.text(
                        pos2(r.left() + col(0.54), y),
                        Align2::LEFT_CENTER,
                        &row.bitrate,
                        body.clone(),
                        theme::text(),
                    );
                    let (by, ink) = match row.by {
                        Some((by, true)) => (by, theme::ok()),
                        Some((by, _)) => (by, theme::text()),
                        None => ("", theme::text()),
                    };
                    let dy = if notes.is_empty() { 0.0 } else { 8.0 };
                    kit::one_line(p, pos2(last, y - dy), by, body, ink, r.right() - last);
                    if let Some((n, ink)) = notes.first() {
                        kit::one_line(
                            p,
                            pos2(last, y + 9.0),
                            n,
                            theme::font_ui(theme::TYPE_MICRO),
                            *ink,
                            r.right() - last,
                        );
                    }
                }
            } else {
                let s = p.text(
                    pos2(r.right(), y - 9.0),
                    Align2::RIGHT_CENTER,
                    row.state.0,
                    small.clone(),
                    row.state.1,
                );
                let name = theme::font_display(theme::TYPE_BODY);
                let up = if idle { 0.0 } else { 9.0 };
                kit::one_line(
                    p,
                    pos2(x, y - up),
                    &row.name,
                    name,
                    theme::text(),
                    s.left() - x - 8.0,
                );
                let mut bits = vec![row.time.clone(), row.bitrate.clone()];
                bits.extend(row.by.map(|b| b.0.to_owned()));
                bits.retain(|b| !b.is_empty());
                let ink = notes.first().map_or(theme::muted(), |n| n.1);
                bits.extend(notes.iter().map(|n| n.0.clone()));
                kit::one_line(
                    p,
                    pos2(x, y + 10.0),
                    &bits.join(", "),
                    small.clone(),
                    ink,
                    r.right() - x,
                );
            }
            let said = format!(
                "{}: {}, {} {}",
                row.name, row.state.0, row.time, row.bitrate
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, &said));
            let more: Vec<String> = notes.into_iter().map(|n| n.0).collect();
            resp.on_hover_text(if more.is_empty() {
                format!("{said}\n\n{ENCODER_PATH_HINT}")
            } else {
                format!("{said}\n{}\n\n{ENCODER_PATH_HINT}", more.join("\n"))
            });
        }
    });
}

/// The four numbers the panel is opened for, each saying whose load it is.
pub(super) fn figures(
    ui: &mut egui::Ui,
    busy: Option<f32>,
    card: Option<f32>,
    encoder: Option<f32>,
    cpu: f32,
) {
    let dash = || "\u{2013}".to_string();
    let whole = |v: Option<f32>| v.map_or_else(dash, |v| format!("{v:.0}%"));
    let work = busy.map_or("no timing yet".into(), |b| {
        format!("{:.1} ms each second", b * 10.0)
    });
    let cells = [
        (
            Icon::Cube,
            theme::ok(),
            "Ferrous GPU work",
            busy.map_or_else(dash, fine_percent),
            work,
            GPU_WORK_HINT,
        ),
        (
            Icon::Gpu,
            hue::cyan(),
            "Graphics card",
            whole(card),
            "all apps, with your game".into(),
            GPU_CARD_HINT,
        ),
        (
            Icon::Media,
            theme::accent(),
            "Video encoder",
            whole(encoder),
            "all apps".into(),
            GPU_ENCODER_HINT,
        ),
        (
            Icon::Cpu,
            hue::violet(),
            "Ferrous CPU",
            fine_percent(cpu),
            "of all cores".into(),
            "Ferrous Studio's share of all processor cores.",
        ),
    ];
    // Four across when they fit, else two by two: a number is never cut.
    let across = if ui.available_width() >= 620.0 { 4 } else { 2 };
    let gap = 10.0;
    let w = (ui.available_width() - gap * (across as f32 - 1.0)) / across as f32;
    for row in cells.chunks(across) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (icon, ink, name, value, what, hint) in row {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 92.0), Sense::hover());
                let p = ui.painter().with_clip_rect(r);
                p.rect_filled(r, theme::radius_card(), theme::card_fill());
                theme::raise(&p, r, theme::radius_card());
                let x = r.left() + 14.0;
                icons::paint(
                    &p,
                    Rect::from_center_size(pos2(x + 8.0, r.top() + 21.0), Vec2::splat(17.0)),
                    *icon,
                    *ink,
                );
                kit::one_line(
                    &p,
                    pos2(x + 24.0, r.top() + 21.0),
                    name,
                    theme::font_ui(theme::TYPE_SECONDARY),
                    theme::text(),
                    w - 48.0,
                );
                let big = crate::fonts::font(26.0, crate::fonts::NUMBERS);
                p.text(
                    pos2(x, r.top() + 49.0),
                    Align2::LEFT_CENTER,
                    value,
                    big,
                    theme::text(),
                );
                kit::one_line(
                    &p,
                    pos2(x, r.top() + 74.0),
                    what,
                    theme::font_ui(theme::TYPE_SECONDARY),
                    theme::muted(),
                    w - 24.0,
                );
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Status,
                        true,
                        format!("{name}: {value}, {what}"),
                    )
                });
                resp.on_hover_text(*hint);
            }
        });
    }
}

/// One line of the graph: its name, its colour, its samples in percent.
pub(super) struct Line<'a> {
    pub name: &'a str,
    pub ink: Hue,
    pub values: Vec<f32>,
}

/// The last minute, every line on one percent scale.
pub(super) fn last_minute(ui: &mut egui::Ui, lines: &[Line], height: f32) -> egui::Response {
    kit::card(ui, |ui| {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
        let p = ui.painter();
        let title = theme::font_display(theme::TYPE_BODY);
        let t = p.text(
            pos2(r.left(), r.center().y),
            Align2::LEFT_CENTER,
            "Last minute",
            title,
            theme::text(),
        );
        // Names from the right, as many as fit; the values are on hover too.
        let mut x = r.right();
        for l in lines.iter().rev() {
            let g = p.layout_no_wrap(
                l.name.to_owned(),
                theme::font_ui(theme::TYPE_SECONDARY),
                theme::text(),
            );
            if x - g.size().x - 18.0 < t.right() + 12.0 {
                break;
            }
            x -= g.size().x;
            p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, theme::text());
            x -= 14.0;
            p.rect_filled(
                Rect::from_center_size(pos2(x + 4.0, r.center().y), Vec2::splat(9.0)),
                2.5,
                l.ink,
            );
            x -= 14.0;
        }
        let (r, resp) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
        let p = ui.painter_at(r.expand(2.0));
        let peak = lines
            .iter()
            .flat_map(|l| &l.values)
            .copied()
            .fold(0.0, f32::max)
            * 1.15;
        let top = [10.0_f32, 25.0, 50.0, 100.0]
            .into_iter()
            .find(|t| *t >= peak)
            .unwrap_or(100.0);
        let plot = r.with_min_y(r.top() + 6.0);
        for i in 0..=3 {
            let y = plot.bottom() - i as f32 / 3.0 * plot.height();
            p.hline(plot.x_range(), y, Stroke::new(1.0, theme::line_soft()));
        }
        let n = HISTORY_LEN as f32 - 1.0;
        for l in lines {
            if l.values.len() < 2 {
                continue;
            }
            let start = HISTORY_LEN.saturating_sub(l.values.len());
            let points: Vec<Pos2> = l
                .values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    pos2(
                        plot.left() + (start + i) as f32 / n * plot.width(),
                        plot.bottom() - (v / top).clamp(0.0, 1.0) * plot.height(),
                    )
                })
                .collect();
            let mut m = egui::Mesh::default();
            for (i, q) in points.iter().enumerate() {
                m.colored_vertex(*q, l.ink.linear_multiply(0.17));
                m.colored_vertex(pos2(q.x, plot.bottom()), l.ink.linear_multiply(0.05));
                if i > 0 {
                    let a = i as u32 * 2;
                    m.add_triangle(a - 2, a, a - 1);
                    m.add_triangle(a, a + 1, a - 1);
                }
            }
            p.add(m);
            p.add(Shape::line(points, Stroke::new(2.0, l.ink)));
        }
        let small = theme::font_ui(theme::TYPE_MICRO);
        p.text(
            pos2(plot.left() + 2.0, plot.top() + 2.0),
            Align2::LEFT_TOP,
            format!("{top:.0}%"),
            small,
            theme::muted(),
        );
        let said: Vec<String> = lines
            .iter()
            .map(|l| {
                format!(
                    "{} {}",
                    l.name,
                    l.values
                        .last()
                        .map_or("no reading".into(), |v| fine_percent(*v))
                )
            })
            .collect();
        resp.on_hover_text(said.join("\n"))
    })
}

/// What one source costs, ready to draw.
pub(super) struct Cost<'a> {
    pub row: &'a PerfRow,
    pub capture: f32,
    pub drawing: f32,
    pub gpu: Option<f32>,
    /// Its helper programs: share of one core, and memory.
    pub helper: Option<(f32, u64)>,
}

/// The table of sources, dearest first if asked. Clicking one opens its own graph.
pub(super) fn costs(
    ui: &mut egui::Ui,
    st: &mut PerfState,
    costs: &[Cost],
    only_scene: &mut bool,
    fps: f32,
) {
    kit::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let narrow = ui.available_width() < 440.0;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let mut end = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        kit::toggle(&mut end, only_scene, "Only this scene")
            .on_hover_text("Leaves out sources in scenes that aren't on screen.");
        end.label(
            RichText::new(if narrow {
                "This scene"
            } else {
                "Only this scene"
            })
            .font(theme::font_ui(theme::TYPE_SECONDARY))
            .color(theme::muted()),
        );
        let left = end.min_rect().left() - 8.0;
        kit::one_line(
            ui.painter(),
            pos2(r.left(), r.center().y),
            "What each source costs",
            theme::font_display(theme::TYPE_TITLE),
            theme::text(),
            left - r.left(),
        );
        if costs.is_empty() {
            ui.add_space(theme::SPACE_XS);
            kit::note(ui, "Nothing is being captured right now.");
            return;
        }
        let w = ui.available_width();
        let at = if narrow {
            [0.0, 0.46, 0.46, 0.68]
        } else {
            [0.0, 0.36, 0.52, 0.70]
        };
        let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
        let heads = [
            "Source",
            "Capture",
            if narrow { "" } else { "Drawing" },
            if narrow { "Share" } else { "Share of the work" },
        ];
        for (i, t) in heads.iter().enumerate() {
            let t = if i == 3 && st.sort_by_cost {
                format!("{t}  {}", Icon::CaretDown.glyph())
            } else {
                (*t).to_owned()
            };
            ui.painter().text(
                pos2(r.left() + w * at[i], r.center().y),
                Align2::LEFT_CENTER,
                t,
                theme::font_ui(theme::TYPE_SECONDARY),
                theme::muted(),
            );
        }
        let tip = "Click to sort by cost, or back to the order they are in. Capture is getting the picture and its filters, drawing is putting it in the scene. Both are milliseconds of work for each frame.";
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
            .clicked()
        {
            st.sort_by_cost = !st.sort_by_cost;
        }
        let all: f32 = costs
            .iter()
            .map(|c| c.capture + c.drawing)
            .sum::<f32>()
            .max(0.0001);
        let budget = 1000.0 / fps.max(1.0);
        for c in costs {
            let total = c.capture + c.drawing;
            let level = Level::of(total, budget * 0.35, budget * 0.8);
            let (r, resp) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click());
            let p = ui.painter();
            p.hline(
                r.x_range(),
                r.top() + 0.5,
                Stroke::new(1.0, theme::line_soft()),
            );
            if resp.hovered() {
                p.rect_filled(
                    r.expand2(vec2(8.0, -2.0)),
                    theme::radius_control(),
                    theme::hover_fill().gamma_multiply(0.7),
                );
            }
            let y = r.center().y;
            let (icon, ink) = c.row.look;
            icons::tile(
                p,
                Rect::from_center_size(pos2(r.left() + 13.0, y), Vec2::splat(26.0)),
                icon,
                ink,
            );
            let x = r.left() + 36.0;
            let room = w * at[1] - 44.0;
            let name = theme::font_display(theme::TYPE_BODY);
            if *only_scene {
                kit::one_line(p, pos2(x, y), &c.row.name, name, theme::text(), room);
            } else {
                kit::one_line(p, pos2(x, y - 8.0), &c.row.name, name, theme::text(), room);
                kit::one_line(
                    p,
                    pos2(x, y + 9.0),
                    &c.row.scene,
                    theme::font_ui(theme::TYPE_MICRO),
                    theme::muted(),
                    room,
                );
            }
            let body = theme::font_ui(theme::TYPE_BODY);
            let ms = |v: f32| format!("{v:.2} ms");
            if narrow {
                p.text(
                    pos2(r.left() + w * at[1], y),
                    Align2::LEFT_CENTER,
                    ms(total),
                    body.clone(),
                    level.ink(theme::text()),
                );
            } else {
                p.text(
                    pos2(r.left() + w * at[1], y),
                    Align2::LEFT_CENTER,
                    ms(c.capture),
                    body.clone(),
                    Level::of(c.capture, 4.0, 10.0).ink(theme::text()),
                );
                p.text(
                    pos2(r.left() + w * at[2], y),
                    Align2::LEFT_CENTER,
                    ms(c.drawing),
                    body.clone(),
                    Level::of(c.drawing, 4.0, 10.0).ink(theme::text()),
                );
            }
            let share = total / all;
            let last = p.text(
                pos2(r.right(), y),
                Align2::RIGHT_CENTER,
                format!("{:.0}%", share * 100.0),
                body,
                theme::text(),
            );
            let left = r.left() + w * at[3];
            let bar = Rect::from_min_max(
                pos2(left, y - 2.5),
                pos2((last.right() - 46.0).max(left + 8.0), y + 2.5),
            );
            kit::meter(p, bar, share, ink);
            let mut said = format!(
                "{}, {} in the scene {}",
                c.row.name, c.row.kind, c.row.scene
            );
            said.push_str(&format!(
                "\n{} each frame: {} to capture, {} to draw",
                perf_total_text(total, level),
                ms(c.capture),
                ms(c.drawing)
            ));
            if let Some(g) = c.gpu {
                said.push_str(&format!("\nGraphics card: {g:.3} ms (estimate)"));
            }
            if let Some((cpu, mem)) = c.helper {
                said.push_str(&format!(
                    "\nIts helper program: {cpu:.0}% of one core, {}",
                    fmt_bytes(mem)
                ));
            }
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    st.open == Some(c.row.id),
                    &said,
                )
            });
            let resp = resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{said}\nClick for its last minute."));
            if resp.clicked() {
                st.open = if st.open == Some(c.row.id) {
                    None
                } else {
                    Some(c.row.id)
                };
            }
            if st.open == Some(c.row.id) {
                ui.add_space(2.0);
                for (what, h, ink) in [
                    (
                        "Processor, share of one core",
                        st.cpu.get(&c.row.id),
                        theme::accent(),
                    ),
                    (
                        "Graphics card, share of its time",
                        st.gpu.get(&c.row.id),
                        theme::ok(),
                    ),
                ] {
                    if let Some(h) = h {
                        kit::note(ui, what);
                        sparkline(ui, h, 10.0, ink, vec2(w, 34.0));
                        ui.add_space(theme::row_gap());
                    }
                }
            }
        }
    });
}

/// The programs that write recordings and streams when Ferrous Studio doesn't do it itself.
pub(super) fn helpers(ui: &mut egui::Ui, st: &PerfState, rows: &[(String, f32, u64)]) {
    if rows.is_empty() {
        return;
    }
    kit::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        kit::heading(ui, Icon::Media, hue::amber(), "Encoding helpers", |_| {});
        ui.add_space(theme::SPACE_XS);
        for (name, cpu, mem) in rows {
            stat_row(
                ui,
                name,
                RichText::new(format!("{cpu:.0}%")),
                Some(&format!("{}, share of one core", fmt_bytes(*mem))),
            );
            if let Some(h) = st.proc_cpu.get(name) {
                sparkline(
                    ui,
                    h,
                    100.0,
                    theme::accent(),
                    vec2(ui.available_width(), 26.0),
                );
            }
        }
    });
}

/// Why these numbers and Task Manager's differ.
pub(super) fn tip(ui: &mut egui::Ui, text: &str, more: Option<&str>) {
    kit::card(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            icons::paint(ui.painter(), r, Icon::Bulb, hue::amber());
            let r = ui.add(
                egui::Label::new(RichText::new(text).font(theme::font_ui(theme::TYPE_SECONDARY)))
                    .wrap(),
            );
            if let Some(more) = more {
                r.on_hover_text(more);
            }
        });
    });
}
