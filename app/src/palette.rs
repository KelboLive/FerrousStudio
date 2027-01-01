//! The command palette (Ctrl+K): type what you want to do, press Enter.
//! Every action, scene, source type and setting is reachable by name, so
//! nobody has to know where anything lives.

use eframe::egui::{self, pos2, Align2, Color32, Key, Rect, RichText, Sense, Vec2};

use crate::add_source::Kind;
use crate::icons::{self, Icon};
use crate::kit;
use crate::theme;

/// A command the command palette can run.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    ToggleRecording,
    ToggleStreaming,
    ToggleReplay,
    SaveReplay,
    OpenSettings,
    /// A settings tab by key ("stream", "audio"…).
    SettingsTab(&'static str),
    AddSource(Kind),
    SwitchScene(usize),
    NewScene,
    ToggleMode,
    Undo,
    Redo,
    OpenRecordings,
    Tour,
    Troubleshooting,
    ReportProblem,
    PasteImage,
    DuplicateSource,
    ToggleSourceVisible,
    RemoveSource,
    StudioMode,
    Presets,
    EricCheck,
    Rehearse,
}

/// One searchable palette entry.
#[derive(Clone, Debug)]
pub struct Item {
    pub cmd: Cmd,
    pub label: String,
    /// Group shown on the right, and extra words that should find it.
    pub group: &'static str,
    pub words: String,
}

impl Item {
    /// Creates an entry.
    pub fn new(cmd: Cmd, label: impl Into<String>, group: &'static str, words: &str) -> Self {
        Self {
            cmd,
            label: label.into(),
            group,
            words: words.to_string(),
        }
    }
}

/// The command palette overlay.
#[derive(Default)]
pub struct Palette {
    pub open: bool,
    query: String,
    selected: usize,
    just_opened: bool,
}

impl Palette {
    /// Opens or closes the palette, resetting the query.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.query.clear();
        self.selected = 0;
        self.just_opened = self.open;
    }

    /// Draws the palette over `items`; the chosen command, if any.
    pub fn show(&mut self, ctx: &egui::Context, items: &[Item]) -> Option<Cmd> {
        if !self.open {
            return None;
        }
        let hits = search(items, &self.query, 9);
        self.selected = self.selected.min(hits.len().saturating_sub(1));
        let (down, up, enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        });
        if down && self.selected + 1 < hits.len() {
            self.selected += 1;
        }
        if up && self.selected > 0 {
            self.selected -= 1;
        }
        let mut chosen = None;
        if enter {
            chosen = hits.get(self.selected).map(|i| i.cmd.clone());
        }
        // Over a light shade that takes the clicks: one anywhere else puts the palette away and does
        // nothing more, so the search box in the top bar doesn't open it again.
        let id = egui::Id::new("command_palette");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, [0.0, 80.0]);
        let shown = egui::Modal::new(id)
            .area(area)
            .backdrop_color(Color32::from_black_alpha(90))
            .frame(egui::Frame::window(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                let r = kit::field(
                    ui,
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("Type a command, scene, source or setting…"),
                );
                if self.just_opened {
                    r.request_focus();
                    self.just_opened = false;
                }
                if r.changed() {
                    self.selected = 0;
                }
                ui.add_space(theme::SPACE_XS);
                ui.spacing_mut().item_spacing.y = 2.0;
                if hits.is_empty() {
                    kit::note(
                        ui,
                        "Nothing matches. Try “record”, “mic”, “scene” or “bitrate”.",
                    );
                }
                for (n, it) in hits.iter().enumerate() {
                    let row = item_row(ui, it, n == self.selected);
                    if row.clicked() {
                        chosen = Some(it.cmd.clone());
                    }
                    if row.hovered() && ui.input(|i| i.pointer.delta().length() > 0.0) {
                        self.selected = n;
                    }
                }
                ui.add_space(theme::SPACE_XS);
                ui.label(
                    RichText::new("Up and Down choose, Enter runs, Esc closes")
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
            });
        let away = shown.should_close();
        if esc || away || chosen.is_some() {
            self.open = false;
        }
        chosen
    }
}

/// What a command looks like: the icon and colour the same thing has elsewhere in the app.
fn look(cmd: &Cmd) -> (Icon, Color32) {
    use theme::hue;
    match cmd {
        Cmd::ToggleRecording => (Icon::Record, theme::rec()),
        Cmd::ToggleStreaming => (Icon::Broadcast, hue::violet()),
        Cmd::ToggleReplay => (Icon::Clock, hue::cyan()),
        Cmd::SaveReplay => (Icon::Save, hue::green()),
        Cmd::OpenSettings => (Icon::Gear, hue::violet()),
        Cmd::SettingsTab(tab) => crate::settings_ui::tab_look(tab),
        Cmd::AddSource(kind) => kind.look(),
        Cmd::SwitchScene(_) => (Icon::Scene, hue::green()),
        Cmd::NewScene => (Icon::Plus, hue::green()),
        Cmd::ToggleMode => (Icon::Switch, hue::teal()),
        Cmd::Undo => (Icon::Undo, hue::blue()),
        Cmd::Redo => (Icon::Redo, hue::blue()),
        Cmd::OpenRecordings => (Icon::Folder, hue::amber()),
        Cmd::Tour => (Icon::Star, hue::amber()),
        Cmd::Troubleshooting => (Icon::Wrench, hue::amber()),
        Cmd::ReportProblem => (Icon::Megaphone, hue::pink()),
        Cmd::PasteImage => (Icon::Image, hue::green()),
        Cmd::DuplicateSource => (Icon::Copy, hue::blue()),
        Cmd::ToggleSourceVisible => (Icon::Eye, hue::cyan()),
        Cmd::RemoveSource => (Icon::Trash, hue::pink()),
        Cmd::StudioMode => (Icon::Studio, hue::blue()),
        Cmd::Presets => (Icon::Lightning, hue::amber()),
        Cmd::EricCheck => (Icon::Headset, hue::pink()),
        Cmd::Rehearse => (Icon::Play, hue::cyan()),
    }
}

/// One command: its icon, its name, and the group's name at the right.
fn item_row(ui: &mut egui::Ui, it: &Item, on: bool) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 36.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    if on {
        p.rect_filled(r, theme::radius_control(), theme::selected_fill());
        theme::selection_rail(p, r, theme::radius_control(), theme::accent());
    }
    let (icon, hue) = look(&it.cmd);
    let tile = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), Vec2::splat(26.0));
    icons::wash_tile(p, tile, icon, hue);
    let font = theme::font_ui(theme::TYPE_BODY);
    let end = pos2(r.right() - 10.0, r.center().y);
    let tag = p.text(
        end,
        Align2::RIGHT_CENTER,
        it.group,
        font.clone(),
        theme::muted(),
    );
    let from = pos2(tile.right() + 10.0, r.center().y);
    let room = tag.left() - from.x - 10.0;
    kit::one_line(p, from, &it.label, font, theme::text(), room);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &it.label));
    resp
}

/// How well `query` matches `text` (higher is better); `None` if it doesn't.
/// Every word of the query must appear, as a substring or at least in order.
pub fn score(query: &str, text: &str, fuzzy: bool) -> Option<i32> {
    let text = text.to_lowercase();
    let mut total = 0;
    for tok in query.to_lowercase().split_whitespace() {
        if let Some(at) = text.find(tok) {
            let boundary = at == 0
                || !text[..at]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_alphanumeric());
            total += 10 + if boundary { 6 } else { 0 } - (at as i32).min(8);
        } else {
            // Typos and skipped letters ("strmng"), but only for longer words:
            // three letters in order match almost anything.
            let mut it = text.chars();
            if fuzzy && tok.chars().count() >= 4 && tok.chars().all(|c| it.any(|t| t == c)) {
                total += 2;
            } else {
                return None;
            }
        }
    }
    Some(total)
}

/// The best `limit` items for `query` (the first ones when it's empty).
pub fn search<'a>(items: &'a [Item], query: &str, limit: usize) -> Vec<&'a Item> {
    if query.trim().is_empty() {
        return items.iter().take(limit).collect();
    }
    let mut scored: Vec<(i32, usize, &Item)> = items
        .iter()
        .enumerate()
        .filter_map(|(n, it)| {
            let label = score(query, &it.label, true)?;
            // Matches in the title count double; keywords only break ties.
            Some((
                label * 2 + score(query, &it.words, false).unwrap_or(0) / 2,
                n,
                it,
            ))
        })
        .collect();
    // Items that match only through their keywords still show up.
    for (n, it) in items.iter().enumerate() {
        if !scored.iter().any(|s| s.1 == n) {
            if let Some(w) = score(query, &format!("{} {}", it.label, it.words), false) {
                scored.push((w / 2, n, it));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|s| s.2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::new(
                Cmd::ToggleRecording,
                "Start / stop recording",
                "Action",
                "record capture save video",
            ),
            Item::new(
                Cmd::ToggleStreaming,
                "Go live / stop streaming",
                "Action",
                "stream twitch youtube broadcast",
            ),
            Item::new(
                Cmd::SettingsTab("audio"),
                "Settings: Microphone and audio",
                "Settings",
                "mic sound volume",
            ),
            Item::new(
                Cmd::SwitchScene(1),
                "Switch to scene: Gameplay",
                "Scene",
                "",
            ),
        ]
    }

    /// A click beside it puts it away and runs nothing; one on a row runs that row.
    #[test]
    fn a_click_outside_closes_it() {
        let run = |at: egui::Pos2| {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx);
            let mut p = Palette::default();
            p.toggle();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let mut ran = None;
            for events in [
                vec![],
                vec![],
                vec![egui::Event::PointerMoved(at)],
                vec![button(true)],
                vec![button(false)],
                vec![],
            ] {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        pos2(0.0, 0.0),
                        Vec2::new(1000.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    if let Some(cmd) = p.show(ui.ctx(), &items()) {
                        ran = Some(cmd);
                    }
                });
                out.textures_delta.clear();
            }
            (p.open, ran)
        };
        assert_eq!(run(pos2(60.0, 600.0)), (false, None));
        assert_eq!(run(pos2(500.0, 160.0)), (false, Some(Cmd::ToggleRecording)));
    }

    #[test]
    fn finds_by_title_and_keywords() {
        let it = items();
        assert_eq!(search(&it, "rec", 5)[0].cmd, Cmd::ToggleRecording);
        assert_eq!(search(&it, "twitch", 5)[0].cmd, Cmd::ToggleStreaming);
        assert_eq!(search(&it, "mic", 5)[0].cmd, Cmd::SettingsTab("audio"));
        assert_eq!(search(&it, "game", 5)[0].cmd, Cmd::SwitchScene(1));
    }

    #[test]
    fn all_words_must_match_and_nonsense_finds_nothing() {
        let it = items();
        assert!(search(&it, "scene xyzzy", 5).is_empty());
        assert!(search(&it, "qqq", 5).is_empty());
        assert_eq!(search(&it, "", 2).len(), 2);
    }

    #[test]
    fn short_words_do_not_match_by_scattered_letters() {
        assert!(score("mic", "Go live (start streaming)", true).is_none());
        assert!(score("strmng", "Go live (start streaming)", true).is_some());
    }

    #[test]
    fn word_starts_beat_middles() {
        assert!(
            score("rec", "recording", true).unwrap() > score("rec", "directory", true).unwrap()
        );
    }
}
