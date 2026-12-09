use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ComboBox, DragValue, RichText, Vec2};
use ferrous_core::capability::{Capability, EncoderClass};
use ferrous_core::{
    AudioCodec, Canvas, EncoderSettings, HardwareFacts, OutputMode, RateControl, RecordingFormat,
    RendererMode, Settings, STREAM_SERVICES,
};
use ferrous_encode::{catalog, ProbeResult};
use parking_lot::Mutex;

use crate::presets;
use crate::settings_diff;
use crate::theme;

mod controls;
mod encoder;
mod output;
mod rail;
mod search;
mod tabs;
mod widgets;

#[cfg(test)]
mod a11y;

mod capability;
mod home;
mod pages;
mod pending;

pub(crate) use controls::*;
pub(crate) use encoder::*;
pub(crate) use output::*;
use rail::*;
use search::*;
pub(crate) use tabs::*;
use widgets::*;

use capability::*;
#[cfg(test)]
use home::*;
use pages::*;
use pending::*;

#[derive(Clone)]
pub enum ProbeState {
    Running,
    Done(Arc<ProbeResult>),
    Failed(String),
}

pub type SharedProbe = Arc<Mutex<ProbeState>>;

/// How long a row click keeps its destination ringed.
const HIGHLIGHT_FOR: Duration = Duration::from_millis(1500);

// ---------------------------------------------------------------- Settings' own metrics
//
// The language, its tokens and the state shapes live in `docs/UI-POLISH.md` and `theme.rs`; this
// lane uses `theme::SPACE_*`, `theme::radius_control()/radius_panel()`, `theme::TYPE_*`,
// `theme::control_height()`, `theme::icon_column()` and the state functions directly. The form
// label column and the reserved micro line are tokens too (`theme::LABEL_W`,
// `theme::line_height_micro()`); what is left here is dialog geometry the token set does not carry -
// named once, used everywhere below, and reported so it can be hoisted if another surface needs it.

/// A reserved micro line (a hint, a reason or a warning) under a control: one 11 pt line box.
/// The value is `theme::line_height_micro()` — named there once so it cannot drift.
const LINE_H: f32 = theme::line_height_micro();
/// The label column every field grid shares, so rows line up across pages. Wider than any label in
/// the dialog, so nothing truncates at the normal width. The value is `theme::LABEL_W`; the control
/// column starts exactly one section gap after it (`CONTROL_X`), on every page.
const LABEL_W: f32 = theme::LABEL_W;
/// The one x every field control starts at: the label column plus its grid gap. Pages do not get
/// their own value; this is the alignment contract.
const CONTROL_X: f32 = LABEL_W + theme::SPACE_L;
/// The left rail's width, in points. Fixed so a page swap cannot move the content edge.
const RAIL_W: f32 = 240.0;
/// The rail row's inset from its own edge: icons start here, and the selected rail is drawn on the
/// row edge (never in the text).
const RAIL_INSET: f32 = theme::SPACE_M;
/// The rail's icon column. The same 20 pt column the docks use, so a rail icon and a dock action
/// share one gutter.
const RAIL_ICON_W: f32 = 20.0;
/// The gap between a rail icon and its label, and between a button's icon and its label.
const ICON_LABEL_GAP: f32 = theme::SPACE_S;
/// The label column's x in a rail row: the row inset + icon column + one gap. No literal x is
/// used at a call site.
const RAIL_LABEL_X: f32 = RAIL_INSET + RAIL_ICON_W + ICON_LABEL_GAP;
/// The hotkey rows' keycap column and Rebind slot: keycaps line up down the page, and a warning
/// indents to the same column.
const HOTKEY_KEY_W: f32 = 196.0;
const HOTKEY_REBIND_W: f32 = 80.0;
/// Search's trailing shortcut hint, reserved so typing never resizes the field.
const SHORTCUT_W: f32 = 44.0;
/// The search field's reserved width in the header row. The title and search share one baseline.
const SEARCH_W: f32 = 360.0;

/// The dialog's designed minimum size, in points: a *preferred* floor, which [`settings_floor`]
/// clamps to the work area.
const MIN_W: f32 = 760.0;
const MIN_H: f32 = 420.0;

/// The dialog's floor in points: the 760 × 420 design minimum, never larger than the work area it
/// opens on. At `ui_scale` 2.0 on a 1280 × 800 display the work area is 640 × 400 pt, and a fixed
/// 760 pt floor could not fit at all; at 150 % the work area is ≈ 853 × 501 pt, so the design floor
/// stands.
fn settings_floor(work_area: Option<Vec2>) -> Vec2 {
    let design = Vec2::new(MIN_W, MIN_H);
    match work_area {
        Some(area) => Vec2::new(design.x.min(area.x), design.y.min(area.y)),
        None => design,
    }
}

/// The GPU-priority hover, named once so the test asserts the shipped sentence. The engine raises
/// the process's GPU scheduling priority when the setting is applied while turning on
/// (`video_actions().gpu_priority`, `raise_gpu_priority()`); Windows has no call that lowers it
/// again, so turning it off only takes effect on restart.
const GPU_PRIORITY_TIP: &str = "Helps when a game uses the whole GPU and Ferrous Studio reports rendering lag (frames missed in the Stats dock). Works best when Ferrous Studio runs as administrator, and with Windows Game Mode on. Turn it off if you would rather the game get the GPU and Ferrous tolerate a dropped frame. Applies immediately: turning it on raises the process's GPU scheduling priority when you press OK. Windows has no call that lowers it again, so turning it off takes effect on restart.";

/// The GPU-frames hover, named once so the test asserts the shipped sentence (and the old promise
/// is asserted absent). Since C8/L9 the picture-on-GPU decision is per picture and the adapter
/// follows the compositor, re-evaluated in `apply_settings` (`video_actions().link_frames`), so no
/// reconnect or restart is involved.
const GPU_LINK_FRAMES_TIP: &str = "A Link picture decoded by the graphics card is converted to colour and drawn without being copied to system memory and back, which saves memory traffic and a little GPU work. Only for hardware (H.264/HEVC) Links with the GPU renderer, on the same graphics card. Anything that goes wrong uses the normal path by itself. Applies to the next picture: the compositor re-evaluates it when the setting changes, so no reconnect is needed.";

/// The panel shows six rows before "Show all"; past that it scrolls instead of growing.
const DIFF_VISIBLE_ROWS: usize = 6;

// ---------------------------------------------------------------- the shared pieces
//
// Settings draws its own rows and buttons rather than egui's defaults: the language above fixes
// the icons' column, the tab rail, the disabled alpha and the ghost/primary hierarchy, and egui's
// stock widgets offer no per-widget hook for those. Behaviour is unchanged - a hand-painted
// control still reports the same accessible name and role, still takes focus, and still activates
// on Enter/Space.

/// Runs the encoder probe on a background thread.
pub fn start_probe(ffmpeg_setting: &str, ctx: egui::Context) -> SharedProbe {
    let state = Arc::new(Mutex::new(ProbeState::Running));
    let ffmpeg_setting = ffmpeg_setting.to_string();
    let out = state.clone();
    std::thread::spawn(move || {
        // The PATH scan / file probe is file I/O; keep it on this thread, not before the first
        // frame. `Running` covers the window between the call and this lookup.
        let path = ferrous_encode::ffmpeg::locate(&ffmpeg_setting);
        let result = match ferrous_encode::probe(&path) {
            Ok(r) => ProbeState::Done(Arc::new(r)),
            Err(e) => ProbeState::Failed(format!(
                "FFmpeg not found or not runnable ({}): {e}",
                path.display()
            )),
        };
        *out.lock() = result;
        ctx.request_repaint();
    });
    state
}

// ---------------------------------------------------------------- the recommendation (capability)

pub struct SettingsWindow {
    pub open: bool,
    draft: Settings,
    tab: Tab,
    /// The active sub-nav section on a page that declares sections (0 otherwise).
    sub: usize,
    /// What's typed in the search box.
    search: String,
    /// Focus the search box the next time the window is shown (opening Settings).
    focus_search: bool,
    show_key: bool,
    outputs: Vec<String>,
    inputs: Vec<String>,
    scenes: Vec<(String, Vec<String>)>,
    /// Running Ferrous Link outputs as (name, listening port), set by the app.
    pub link_ports: Vec<(String, u16)>,
    /// The GoXLR/GoXLR Mini currently detected on this PC (by its Windows device names), if any;
    /// set each frame by the app. `None` hides the GoXLR setup control entirely.
    pub goxlr: Option<ferrous_audio::goxlr::GoxlrDevice>,
    presets: crate::presets_ui::PresetsUi,
    /// Settings as they were when the dialog opened. The pending-changes bar diffs the draft
    /// against this; a tab switch does not touch it, and closing/opening captures a fresh one.
    baseline: Option<settings_diff::Baseline>,
    /// The cached pending diff: recomputed only when the draft or the baseline moved.
    diff_cache: settings_diff::CachedDiff,
    /// The expanded pending list (the compact summary is always shown while there is one).
    show_diff: bool,
    /// "Show all N" past the first six rows.
    show_all_rows: bool,
    /// The destination a row click landed on, ringed for [`HIGHLIGHT_FOR`]: the tab key.
    jump_highlight: Option<(String, Instant)>,
    /// The field a search result landed on, ringed and scrolled into view for [`HIGHLIGHT_FOR`].
    pending_field: Option<(String, Instant)>,
    /// The highlighted row in the search results (0 = the first hit).
    search_selected: usize,
    /// The preset chosen in the Stream tab's Presets row (previewed into the draft).
    preset_id: Option<&'static str>,
    /// The hotkey row waiting for a chord, if any.
    hotkey_capture: Option<usize>,
    /// Why the last captured chord was refused (shown under the capturing row).
    hotkey_capture_error: Option<String>,
    /// Which hotkey actions the app registered with Windows, set by app.rs. Empty = not reported
    /// (the tab says "unknown" rather than implying the chord works). See
    /// docs/SETTINGS-HOTKEYS.md §5 for the one-line hook.
    pub hotkey_status: Vec<(ferrous_core::HotkeyAction, bool)>,
    /// What the engine detected about this PC (adapter and whether NVIDIA's encoder is there), for
    /// the "reset to recommended" action and the canvas capability warning. `HardwareFacts::unknown`
    /// until the app sets it (`docs/SETTINGS-DEFAULTS.md` §4): with nothing known the dialog says
    /// nothing about hardware and the reset stays disabled, rather than guessing.
    pub facts: HardwareFacts,
    /// The primary monitor's work area in points, set by the app while the window is open (like
    /// `link_ports`/`goxlr`). The dialog's floor and default size are clamped to it, so a 150 %
    /// display or a raised UI zoom cannot produce a dialog larger than the screen. `None` falls back
    /// to the window's own content rect, which is never larger than the screen either.
    pub work_area: Option<Vec2>,
}

pub enum SettingsAction {
    None,
    /// Boxed: returned every frame, and Settings is large.
    Apply(Box<Settings>),
    Reprobe,
}

impl SettingsWindow {
    pub fn new() -> Self {
        Self {
            open: false,
            draft: Settings::default(),
            tab: Tab::Home,
            sub: 0,
            search: String::new(),
            focus_search: false,
            show_key: false,
            outputs: Vec::new(),
            inputs: Vec::new(),
            scenes: Vec::new(),
            link_ports: Vec::new(),
            goxlr: None,
            presets: Default::default(),
            baseline: None,
            diff_cache: Default::default(),
            show_diff: false,
            show_all_rows: false,
            jump_highlight: None,
            pending_field: None,
            search_selected: 0,
            preset_id: None,
            hotkey_capture: None,
            hotkey_capture_error: None,
            hotkey_status: Vec::new(),
            facts: HardwareFacts::unknown(),
            work_area: None,
        }
    }

    pub fn open_with(&mut self, current: &Settings, scenes: &ferrous_core::SceneCollection) {
        self.scenes = scenes
            .scenes
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.items.iter().map(|i| i.name.clone()).collect(),
                )
            })
            .collect();
        self.draft = current.clone();
        // Home is the landing page; a rail click or a caller's tab moves on from here.
        self.tab = Tab::Home;
        self.sub = 0;
        // The pending-changes bar is "since you opened this"; a fresh open is a fresh baseline.
        self.baseline = Some(settings_diff::Baseline::capture(current));
        self.show_diff = false;
        self.show_all_rows = false;
        self.jump_highlight = None;
        self.pending_field = None;
        self.search_selected = 0;
        self.preset_id = None;
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.outputs = ferrous_audio::list_output_devices();
        self.inputs = ferrous_audio::list_input_devices();
        self.open = true;
        self.focus_search = true;
    }

    /// Re-captures the baseline from the current draft. `app.rs` calls this after the engine has
    /// accepted an Apply (the one hook this lane needs); opening the dialog does the same thing.
    #[allow(dead_code)] // the app.rs lane's Apply handler calls this (docs/SETTINGS-DIFF.md §6)
    pub fn rebase_baseline(&mut self) {
        self.baseline = Some(settings_diff::Baseline::capture(&self.draft));
        self.show_diff = false;
        self.show_all_rows = false;
        self.jump_highlight = None;
        self.pending_field = None;
        self.search_selected = 0;
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
    }

    /// The path a search result landed on, while its 1.5 s ring is alive.
    fn pending_field_path(&self) -> Option<String> {
        self.pending_field
            .as_ref()
            .filter(|(_, at)| at.elapsed() < HIGHLIGHT_FOR)
            .map(|(path, _)| path.clone())
    }

    fn highlight_active(&self) -> bool {
        self.jump_highlight
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() < HIGHLIGHT_FOR)
    }

    fn is_tab_highlighted(&self, tab_key: &str) -> bool {
        self.highlight_active()
            && self
                .jump_highlight
                .as_ref()
                .is_some_and(|(tab, _)| tab == tab_key)
    }

    /// [`open_with`](Self::open_with) on a given tab ("stream", "audio"…).
    pub fn open_at(
        &mut self,
        current: &Settings,
        scenes: &ferrous_core::SceneCollection,
        tab: &str,
    ) {
        self.open_with(current, scenes);
        self.tab = Tab::from_key(tab);
        self.sub = 0;
        self.search.clear();
    }

    /// [`open_at`](Self::open_at) with the search box primed with a setting's name, so Eric's
    /// "Fix it" lands on the exact control (the index's first hit) instead of only its tab.
    #[allow(dead_code)] // the app.rs lane's Eric hook calls this (docs/APP-ERIC.md §6.5)
    pub fn open_at_setting(
        &mut self,
        current: &Settings,
        scenes: &ferrous_core::SceneCollection,
        tab: &str,
        field: Option<&str>,
    ) {
        self.open_at(current, scenes, tab);
        if let Some(field) = field {
            self.search = field.to_string();
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, probe: &ProbeState) -> SettingsAction {
        let mut action = SettingsAction::None;
        if !self.open {
            return action;
        }
        // The draft against the snapshot taken when the dialog opened. The cached diff is recomputed
        // only when a widget changed the draft (a typed `Settings` compare), not on every frame.
        let changes = match self.baseline.as_ref() {
            Some(baseline) => self.diff_cache.take(baseline, &self.draft),
            None => Vec::new(),
        };
        let mut open = self.open;
        let mut chosen: Option<settings_diff::Field> = None;
        // The dialog frame: 14 px panel corners and a uniform 16 px outer padding, which is the
        // grid the title row, the search box, the tab strip and the footer all share.
        // Opaque panel fill: Settings is a page of controls, and the Glass theme's translucent
        // window fill let the docks behind it read through the rail and field grid.
        let frame = egui::Frame::window(&ctx.global_style())
            .fill(theme::panel())
            .corner_radius(egui::CornerRadius::same(theme::radius_panel() as u8))
            .inner_margin(egui::Margin::same(theme::SPACE_L as i8));
        // Fit the screen the dialog is opening on. The design sizes are *preferred*, not fixed: at
        // 125 % a 1280 × 800 display is 1024 × 640 points, and the work area (or, before the app has
        // reported it, the window itself) is the ceiling, so a raised UI zoom cannot open the dialog
        // larger than the screen. The floor is `settings_floor`: 760 × 420, clamped to the work area.
        let screen = ctx.content_rect().size();
        let work = self.work_area.unwrap_or(screen);
        let want = egui::vec2(
            (screen.x - theme::SPACE_XL * 2.0).clamp(MIN_W, 1400.0),
            (screen.y - theme::SPACE_XL * 2.0).clamp(480.0, 860.0),
        );
        let size = egui::vec2(want.x.min(work.x), want.y.min(work.y));
        // The floor is clamped to the same area the default is: the work area when the app has
        // reported it, otherwise the window itself, so it is never larger than what is visible.
        let floor = settings_floor(Some(work));
        let min_h = (size.y - 120.0).max(floor.y).min(work.y);
        let default_pos = egui::pos2(
            ((screen.x - size.x) / 2.0).max(0.0),
            ((screen.y - size.y) / 2.0).max(0.0),
        );
        egui::Window::new("Settings")
            .open(&mut open)
            .title_bar(false)
            .drag_area(egui::WindowDrag::Anywhere)
            .frame(frame)
            .default_pos(default_pos)
            .default_size([size.x, size.y])
            .min_size([floor.x, min_h])
            .collapsible(false)
            .show(ctx, |ui| {
                // A hotkey row in capture mode takes the next key anywhere in the dialog, so Esc
                // cancels rather than closing and Backspace clears rather than editing a field.
                self.process_hotkey_capture(ui);
                // Ctrl+F focuses the search box, wherever focus is.
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    self.focus_search = true;
                }
                let search_focused = self.header_row(ui);
                ui.add_space(theme::SPACE_M);
                rule(ui);
                ui.add_space(theme::SPACE_S);
                let searching = !self.search.trim().is_empty();
                let results = if searching {
                    let draft_json =
                        serde_json::to_value(&self.draft).unwrap_or(serde_json::Value::Null);
                    settings_diff::search(settings_diff::index(), &self.search, &draft_json)
                } else {
                    settings_diff::SearchResults {
                        hits: Vec::new(),
                        suggestion: None,
                    }
                };
                if searching && !results.hits.is_empty() {
                    if self.search_selected >= results.hits.len() {
                        self.search_selected = results.hits.len() - 1;
                    }
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
                    {
                        self.search_selected = (self.search_selected + 1) % results.hits.len();
                    }
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        self.search_selected =
                            (self.search_selected + results.hits.len() - 1) % results.hits.len();
                    }
                    if search_focused && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        chosen = results
                            .hits
                            .get(self.search_selected)
                            .map(|hit| hit.field.clone());
                    }
                }
                // Size the body from the window we asked for, not from `ui.available_height()`:
                // in an auto-sized Window that is a circular dependency and the first frame's
                // small value would lock the dialog short.
                let body_h = (size.y - 120.0).max(260.0);
                if searching {
                    egui::ScrollArea::vertical()
                        .id_salt("settings_search")
                        .max_height(body_h)
                        .show(ui, |ui| {
                            search_results_ui(
                                ui,
                                &results,
                                &self.search,
                                self.search_selected,
                                &mut chosen,
                            );
                        });
                } else {
                    // The rail and the page share one fixed-height band; only the page body
                    // scrolls, so the title, sub-nav and footer never move.
                    let size = egui::vec2(ui.available_width(), body_h);
                    ui.allocate_ui_with_layout(
                        size,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(size.x);
                            ui.horizontal_top(|ui| {
                                self.rail(ui, &changes);
                                ui.add_space(theme::SPACE_XL);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    let band_top = ui.cursor().top();
                                    self.page_header(ui);
                                    ui.add_space(theme::SPACE_S);
                                    if !changes.is_empty() {
                                        self.pending_bar(ui, &changes);
                                    }
                                    if self.tab != Tab::Home {
                                        self.recommended_bar(ui);
                                    }
                                    // The page band ends at `band_top + body_h`; size the scroll
                                    // viewport from that, not from a nested `available_height`
                                    // (which can shrink to the content and leave dead space).
                                    let used = (ui.cursor().top() - band_top).max(0.0);
                                    let scroll_h = (body_h - used).max(140.0);
                                    let body_w = ui.available_width();
                                    egui::ScrollArea::vertical()
                                        .id_salt(("settings_body", self.tab.key()))
                                        .max_width(body_w)
                                        .max_height(scroll_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.set_width(body_w);
                                            match self.tab {
                                            Tab::Home => self.home_page(ui),
                                            Tab::General => self.appearance(ui),
                                            Tab::Stream => self.stream_tab(ui, probe),
                                            Tab::Recording => self.record_tab(ui, probe),
                                            Tab::Video => self.video_tab(ui),
                                            Tab::Audio => self.audio_tab(ui),
                                            Tab::Hotkeys => self.hotkeys_tab(ui),
                                            Tab::Link => self.link_tab(ui, probe),
                                            Tab::Advanced => {
                                                if self.advanced_tab(ui, probe) {
                                                    action = SettingsAction::Reprobe;
                                                }
                                            }
                                            }
                                        });
                                });
                            });
                        },
                    );
                }
                ui.add_space(theme::SPACE_S);
                rule(ui);
                ui.add_space(theme::SPACE_S);
                // Esc clears an active search first; a second Esc closes without applying, as
                // Cancel does. If a drop-down or menu is open, its own Esc handling runs first.
                if !egui::Popup::is_any_open(ctx) && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    if self.search.is_empty() {
                        self.open = false;
                    } else {
                        self.search.clear();
                        self.search_selected = 0;
                    }
                }
                let hotkeys_ok = hotkey_issues(&self.draft.hotkeys)
                    .iter()
                    .all(|issues| issues.is_empty());
                // The footer: the pending summary sits left on the buttons' baseline; the actions
                // are right-aligned with 8 pt gaps and one rule. OK is the only filled accent,
                // Apply is its ghost twin that does not close, Cancel is the outlined secondary.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    // The pending bar above already carries the only change count. The footer's
                    // left side says something that is not a duplicate: what OK will do, or the
                    // one warning that blocks it.
                    if !hotkeys_ok {
                        footer_text(
                            ui,
                            "Resolve the hotkey warnings first",
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::warn(),
                        );
                    } else {
                        footer_text(
                            ui,
                            if changes.is_empty() {
                                "Esc closes without applying"
                            } else {
                                "Nothing is live until you press OK"
                            },
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::muted(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        // right-to-left: OK (rightmost), then Apply, then Cancel, then Revert all.
                        if button(
                            ui,
                            "OK",
                            Btn::Primary,
                            hotkeys_ok,
                            theme::control_height(),
                            (!hotkeys_ok).then_some("Resolve the Hotkeys page warnings first."),
                        ) {
                            action = SettingsAction::Apply(Box::new(self.draft.clone()));
                            self.open = false;
                        }
                        if button(
                            ui,
                            "Apply",
                            Btn::Ghost,
                            hotkeys_ok,
                            theme::control_height(),
                            Some(if hotkeys_ok {
                                "Apply now and keep this window open."
                            } else {
                                "Resolve the warnings on the Hotkeys page first: a duplicate, \
                                 reserved or invalid chord cannot be applied."
                            }),
                        ) {
                            action = SettingsAction::Apply(Box::new(self.draft.clone()));
                        }
                        if button(
                            ui,
                            "Cancel",
                            Btn::Secondary,
                            true,
                            theme::control_height(),
                            None,
                        ) {
                            self.open = false;
                        }
                        if !changes.is_empty() {
                            ui.add_space(theme::SPACE_M);
                            if button(
                                ui,
                                "Revert all",
                                Btn::Ghost,
                                true,
                                theme::control_height(),
                                Some("Restore every pending value to what it was when Settings opened."),
                            ) {
                                if let Some(baseline) = self.baseline.as_ref() {
                                    settings_diff::revert_all(&mut self.draft, baseline);
                                }
                                self.show_all_rows = false;
                            }
                        }
                    });
                });
            });
        if !open {
            self.open = false;
        }
        // A search result or a pending-row click moves the dialog to its field.
        if let Some(field) = chosen.take() {
            self.jump_to_field(&field);
            ctx.request_repaint();
        }
        if self.open {
            self.presets.show(ctx, &mut self.draft, probe);
        } else {
            self.presets.open = false;
        }
        if !self.open {
            // Closed (X, Esc, Cancel, OK): the next open captures a fresh baseline, so reopening
            // after a real change shows nothing.
            self.baseline = None;
            self.show_diff = false;
            self.show_all_rows = false;
            self.jump_highlight = None;
            self.pending_field = None;
            self.search_selected = 0;
            self.hotkey_capture = None;
            self.hotkey_capture_error = None;
        } else if self.highlight_active() || self.pending_field_path().is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.diff_cache.restore(changes);
        action
    }

    /// The title and search share one header row: 15 pt "Settings" on the left, the search field
    /// on the right, the clear affordance and `Ctrl+F` in fixed slots, and the close button in the
    /// same 20 pt icon column a dock header uses.
    fn header_row(&mut self, ui: &mut egui::Ui) -> bool {
        let mut focused = false;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            ui.label(
                RichText::new("Settings")
                    .font(theme::font_display(theme::TYPE_DIALOG))
                    .color(theme::text()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                close = icon_button(ui, "✖", "Close Settings", true);
                ui.add_sized(
                    [SHORTCUT_W, theme::control_height()],
                    egui::Label::new(
                        RichText::new("Ctrl+F")
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::faint()),
                    ),
                );
                if icon_button(ui, "✖", "Clear the search", !self.search.is_empty()) {
                    self.search.clear();
                    self.search_selected = 0;
                }
                let field = (ui.available_width() - theme::SPACE_S).clamp(160.0, SEARCH_W);
                let search = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search every setting — label, page, key path or value")
                            .desired_width(field),
                    )
                    .accessible_name("Search");
                focused = search.has_focus();
                if self.focus_search {
                    search.request_focus();
                    self.focus_search = false;
                }
                if search.changed() {
                    self.search_selected = 0;
                }
            });
        });
        if close {
            self.open = false;
        }
        focused
    }

    /// The left rail: Home, then the three groups. One page at a time, a badge for a page with
    /// pending changes, and a search highlight ring when a row click landed here.
    ///
    /// The rail is a fixed 240 pt column, so only its height can run out. A vertical `ScrollArea`
    /// (the style's floating bar allocates no width, so the rows keep their 240 pt) keeps the last
    /// group reachable where the dialog body is shorter than the eight rows — at 150 % on a
    /// 1280 × 800 display, and at `ui_scale` 2.0 by a lot. The viewport output is returned so a
    /// headless test can assert whether the rail had to scroll.
    fn rail(
        &mut self,
        ui: &mut egui::Ui,
        changes: &[settings_diff::Change],
    ) -> egui::scroll_area::ScrollAreaOutput<()> {
        ui.allocate_ui_with_layout(
            egui::vec2(RAIL_W, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(RAIL_W);
                egui::ScrollArea::vertical()
                    .id_salt("settings_rail")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(RAIL_W);
                        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                        for (index, group) in RAIL.iter().enumerate() {
                            if index > 0 {
                                ui.add_space(theme::SPACE_M);
                            }
                            if !group.title.is_empty() {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(RAIL_W, LINE_H),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(RAIL_INSET);
                                        ui.label(
                                            RichText::new(group.title)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::faint()),
                                        );
                                    },
                                );
                                ui.add_space(theme::SPACE_XS);
                            }
                            for tab in group.items {
                                let badge = changes
                                    .iter()
                                    .filter(|change| change.section.tab_key() == tab.key())
                                    .count();
                                let (_, clicked) = rail_item(
                                    ui,
                                    tab.label(),
                                    tab.icon(),
                                    self.tab == *tab,
                                    badge,
                                    self.is_tab_highlighted(tab.key()),
                                );
                                if clicked {
                                    self.tab = *tab;
                                    self.sub = 0;
                                }
                            }
                        }
                    })
            },
        )
        .inner
    }

    /// Switches to a search result's page and section and marks its field for the 1.5 s ring and
    /// scroll. A jump must land on a control that the active sub-nav actually draws.
    fn jump_to_field(&mut self, field: &settings_diff::Field) {
        self.tab = Tab::from_key(field.section.tab_key());
        self.sub = self.tab.section_for_path(&field.key_path).unwrap_or(0);
        self.search.clear();
        self.search_selected = 0;
        self.pending_field = Some((field.key_path.clone(), Instant::now()));
        self.jump_highlight = Some((field.section.tab_key().to_string(), Instant::now()));
    }

    /// The theme being picked while the window is open (previewed live).
    pub fn theme_preview(&self) -> Option<(&str, u8, u8)> {
        self.open.then_some((
            self.draft.ui.theme.as_str(),
            self.draft.ui.glass,
            self.draft.ui.motion,
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Hotkey rebinding and validation

// ---------------------------------------------------------------------------------------------
// Search results

// ---------------------------------------------------------------------------------------------
// Field jump markers

// ---------------------------------------------------------------------------------------------
// Pending-changes card drawing

/// Headless egui tests for the surfaces that landed without coverage: the rail and page swap, the
/// Home cards/banner/presets, the pending panel and the footer. A real `egui::Context` runs the
/// app's own `SettingsWindow::show` and page methods; no window, no GPU, no engine. Assertions read
/// the recorded text shapes (their wording and positions) and the draft/model the UI produced.
#[cfg(test)]
mod egui_surface_tests {
    use super::*;

    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))
    }

    fn raw_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen()),
            events,
            ..Default::default()
        }
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        let modifiers = egui::Modifiers::default();
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ]
    }

    fn collect_texts(out: &egui::FullOutput, into: &mut Vec<(String, egui::Rect)>) {
        fn walk(shape: &egui::Shape, into: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    into.push((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, into);
                    }
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(&clipped.shape, into);
        }
    }

    fn texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        let mut all = Vec::new();
        collect_texts(out, &mut all);
        all
    }

    fn find_text(out: &egui::FullOutput, needle: &str, x_max: f32) -> Option<egui::Rect> {
        texts(out)
            .into_iter()
            .find(|(text, rect)| text == needle && rect.center().x < x_max)
            .map(|(_, rect)| rect)
    }

    /// A fixture whose values differ from every preset, so each preset click really writes rows.
    fn fixture() -> Settings {
        let mut s = Settings::default();
        s.stream.service = "Custom".into();
        s.stream.server = "rtmp://example.invalid/app".into();
        s.stream.encoder.encoder = "hevc_nvenc".into();
        s.stream.encoder.bitrate_kbps = 1234;
        s.stream.encoder.rate_control = RateControl::Vbr;
        s.stream.encoder.keyframe_interval_secs = 7;
        s.video.base_width = 1280;
        s.video.base_height = 720;
        s.video.output_width = 1280;
        s.video.output_height = 720;
        s.video.fps = 30;
        s.video.vertical = Some((1080, 1920));
        s.record.same_as_stream = false;
        s.record.format = RecordingFormat::Mp4;
        s.record.encoder.rate_control = RateControl::Cbr;
        s.record.encoder.bitrate_kbps = 1111;
        s.record.encoder.quality = 30;
        s.audio.desktop_device = Some("Speakers (Realtek)".into());
        s.audio.mic_enabled = false;
        s.ui.check_updates = false;
        s.record.folder = std::path::PathBuf::from(r"D:\Clips");
        s
    }

    fn known_facts() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: ferrous_core::GpuVendor::Nvidia,
        }
    }

    fn window_with(draft: Settings, tab: Tab) -> SettingsWindow {
        let mut w = SettingsWindow::new();
        w.open = true;
        w.draft = draft.clone();
        w.baseline = Some(settings_diff::Baseline::capture(&draft));
        w.tab = tab;
        w
    }

    fn run_settings(
        ctx: &egui::Context,
        w: &mut SettingsWindow,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let probe = ProbeState::Failed("headless: no FFmpeg probe".into());
        let mut out = ctx.run_pass(raw_input(events), |ctx| {
            let _ = w.show(ctx, &probe);
        });
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    fn run_ui(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut add: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw_input(events), |ui| add(ui));
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    /// Every old horizontal tab is still one rail row, the rail has no `More`, and every row
    /// opens the page whose header carries the same label. The click goes through `rail_item`'s
    /// real response; the title assertion reads the painted header text, not a constant.
    #[test]
    fn every_rail_item_opens_its_page_and_none_is_more() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Home);
        // Two frames: the window settles its position and finishes fading in before it paints
        // its labels (a first-run area is still animating on the very first pass).
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let out = run_settings(&ctx, &mut w, Vec::new());
        let header_left = texts(&out)
            .into_iter()
            .find(|(text, _)| text == "Settings")
            .map(|(_, rect)| rect.left())
            .expect("the Settings header is painted");
        let rail_right = header_left + RAIL_W + theme::SPACE_XL;

        // The rail's order is the page order, and each old tab appears exactly once.
        let rail_tabs: Vec<Tab> = RAIL
            .iter()
            .flat_map(|group| group.items.iter().copied())
            .collect();
        assert_eq!(rail_tabs, TAB_ORDER);
        for old in OLD_TABS {
            assert_eq!(
                rail_tabs.iter().filter(|tab| *tab == old).count(),
                1,
                "{old:?} is not reachable from the rail"
            );
        }

        let mut last = out;
        for tab in TAB_ORDER {
            // The rail row clicks through the same response the app uses.
            let pos = find_text(&last, tab.label(), rail_right)
                .map(|rect| rect.center())
                .unwrap_or_else(|| panic!("rail row {:?} is not painted", tab.label()));
            let _ = run_settings(&ctx, &mut w, click_events(pos));
            assert_eq!(
                w.tab,
                *tab,
                "clicking {:?} must select its page",
                tab.label()
            );

            // And that page paints its own title (same label) in the page column.
            let page = run_settings(&ctx, &mut w, Vec::new());
            let title = texts(&page)
                .into_iter()
                .find(|(text, rect)| text == tab.label() && rect.center().x > rail_right);
            assert!(
                title.is_some(),
                "{:?} page did not paint its title",
                tab.label()
            );
            assert!(
                !texts(&page).iter().any(|(text, _)| text == "More"),
                "the old More tab must not be painted"
            );
            last = page;
        }
    }

    /// The canvas-header and Settings footer live outside the page body: switching pages keeps the
    /// pending panel and the footer's widgets and counts identical.
    #[test]
    fn switching_pages_keeps_the_pending_panel_and_footer_stable() {
        let mut w = window_with(fixture(), Tab::Stream);
        w.draft.stream.service = "YouTube (RTMPS)".into();
        w.draft.stream.encoder.bitrate_kbps = 4321;
        w.show_diff = true;
        let baseline = w.baseline.clone().unwrap();
        let changes = settings_diff::diff(&baseline, &w.draft);
        assert_eq!(changes.len(), 2, "two independent fields, two rows");
        let summary = settings_diff::summary(&changes).to_string();

        let ctx = egui::Context::default();
        // Warm the window: its first pass is still fading in and paints no labels.
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let footer = "Nothing is live until you press OK";
        let counts = |out: &egui::FullOutput| {
            let all = texts(out);
            let count = |label: &str| all.iter().filter(|(text, _)| text == label).count();
            (
                all.iter().filter(|(text, _)| *text == summary).count(),
                count(footer),
                count("OK"),
                count("Apply"),
                count("Cancel"),
                count("Revert all"),
            )
        };

        let mut seen = None;
        for tab in [Tab::Stream, Tab::Video, Tab::Audio] {
            w.tab = tab;
            let out = run_settings(&ctx, &mut w, Vec::new());
            let here = counts(&out);
            assert_eq!(
                here,
                (1, 1, 1, 1, 1, 2),
                "{tab:?}: the summary once, the footer line once, the four actions and the \
                 panel/footer pair of Revert all"
            );
            if let Some(before) = seen {
                assert_eq!(here, before, "a page swap must not move the footer");
            }
            seen = Some(here);
        }
    }

    /// The Home cards are painted from the fixture: the live values are the strings the person
    /// reads, and all four cards are present.
    #[test]
    fn home_cards_paint_the_fixture_values() {
        let mut w = window_with(fixture(), Tab::Home);
        w.facts = known_facts();
        let ctx = egui::Context::default();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        let all = texts(&out);
        let has = |needle: &str| {
            all.iter().any(|(text, _)| text == needle)
                || all.iter().any(|(text, _)| text.contains(needle))
        };
        for title in ["Hardware", "Output", "Audio", "Files & updates"] {
            assert!(has(title), "missing {title} card");
        }
        assert!(has("NVIDIA GeForce RTX 4070 Ti SUPER"));
        assert!(has("1280 × 720 · 30 fps"));
        assert!(has("Custom"));
        assert!(has("1234 kbps"));
        assert!(
            all.iter()
                .any(|(text, _)| text.starts_with("MP4") && text.contains("1111 kbps")),
            "the Recording row must read the fixture's container and encoder"
        );
        assert!(has("Speakers (Realtek)"));
        assert!(has("Off"));
        assert!(has("D:\\Clips"));
        assert!(has("Manual only"));
        assert!(has("NVENC available"));
    }

    /// The recommendation banner is absent exactly while the draft is on the recommendation, and
    /// appears (with the field and both values) once one recommended field differs.
    #[test]
    fn the_recommendation_banner_only_appears_for_a_difference() {
        let facts = known_facts();
        let ctx = egui::Context::default();
        let mut w = window_with(Settings::recommended(&facts), Tab::Home);
        w.facts = facts.clone();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        assert!(
            !texts(&out)
                .iter()
                .any(|(text, _)| text.contains("differs from the recommendation")),
            "an on-recommendation draft must not show the banner"
        );

        w.draft.stream.encoder.encoder = "libx264".into();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        let all = texts(&out);
        assert!(
            all.iter()
                .any(|(text, _)| text == "1 setting differs from the recommendation"),
            "the banner is missing: {:?}",
            all.iter().map(|(text, _)| text).collect::<Vec<_>>()
        );
        assert!(all
            .iter()
            .any(|(text, _)| text.contains("stream.encoder.encoder")));
        assert!(all.iter().any(|(text, _)| text == "Review"));
    }

    /// The presets row paints five cards, and clicking each card's own button writes exactly the
    /// rows `settings_diff` predicts for that preset.
    #[test]
    fn every_home_preset_paints_and_clicking_it_fills_the_pending_rows() {
        assert_eq!(presets::all().len(), 5, "five preset cards");
        let ctx = egui::Context::default();
        for preset in presets::all() {
            let base = fixture();
            let mut w = window_with(base.clone(), Tab::Home);
            let baseline = w.baseline.clone().unwrap();
            let expected = settings_diff::diff(&baseline, &preset.applied(&base));
            assert!(
                !expected.is_empty(),
                "{} must write at least one row",
                preset.name
            );

            // Paint the row, find this card's button by its name and the button under it.
            let out = run_ui(&ctx, Vec::new(), |ui| {
                ui.set_width(1300.0);
                w.home_presets(ui);
            });
            let all = texts(&out);
            assert!(
                all.iter().any(|(text, _)| text == preset.name),
                "{} card is missing",
                preset.name
            );
            let name_rect = all
                .iter()
                .find(|(text, _)| text == preset.name)
                .map(|(_, rect)| *rect)
                .unwrap();
            let button = all
                .iter()
                .filter(|(text, rect)| {
                    text == "Preview changes"
                        && rect.top() > name_rect.bottom()
                        && (rect.center().x - name_rect.center().x).abs() < 180.0
                })
                .min_by(|a, b| a.1.top().total_cmp(&b.1.top()))
                .map(|(_, rect)| *rect)
                .unwrap_or_else(|| panic!("{} has no Preview changes button", preset.name));

            let _ = run_ui(&ctx, click_events(button.center()), |ui| {
                ui.set_width(1300.0);
                w.home_presets(ui);
            });
            assert_eq!(w.preset_id, Some(preset.id));
            assert_eq!(
                settings_diff::diff(&baseline, &w.draft),
                expected,
                "{} clicked the wrong pending rows",
                preset.name
            );
        }
    }

    /// The pending panel is one row per changed field, Revert all restores the baseline, and the
    /// footer's left text is not a second copy of the count.
    #[test]
    fn the_pending_panel_has_one_row_per_change_and_reverts_all() {
        let mut draft = fixture();
        let baseline = settings_diff::Baseline::capture(&draft);
        draft.stream.service = "YouTube (RTMPS)".into();
        draft.stream.encoder.bitrate_kbps = 4321;
        let changes = settings_diff::diff(&baseline, &draft);
        assert_eq!(changes.len(), 2, "one row per changed field");

        let mut w = window_with(fixture(), Tab::Stream);
        w.draft = draft.clone();
        w.baseline = Some(baseline.clone());
        w.show_diff = true;

        let ctx = egui::Context::default();
        let out = run_ui(&ctx, Vec::new(), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &changes);
        });
        let all = texts(&out);
        for change in &changes {
            assert!(
                all.iter().any(|(text, _)| text == &change.label),
                "row {} is missing",
                change.label
            );
        }
        assert_eq!(
            all.iter().filter(|(text, _)| text == "→").count(),
            changes.len(),
            "the panel paints exactly one row per change"
        );

        let pos = all
            .iter()
            .find(|(text, _)| text == "Revert all")
            .map(|(_, rect)| rect.center())
            .expect("the pending panel's Revert all is painted");
        let after_changes = settings_diff::diff(&baseline, &w.draft);
        let _ = run_ui(&ctx, click_events(pos), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &after_changes);
        });
        assert_eq!(
            w.draft,
            baseline.settings().clone(),
            "Revert all restores the baseline"
        );
        assert!(settings_diff::diff(&baseline, &w.draft).is_empty());
        let empty = settings_diff::diff(&baseline, &w.draft);
        let after = run_ui(&ctx, Vec::new(), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &empty);
        });
        assert!(
            !texts(&after).iter().any(|(text, _)| text == "Revert all"),
            "the panel disappears with nothing left to revert"
        );
    }

    /// The footer's left text is its own sentence, never the change count the pending panel shows.
    #[test]
    fn the_footer_left_text_is_not_a_second_change_count() {
        let mut w = window_with(fixture(), Tab::Stream);
        w.draft.stream.encoder.bitrate_kbps = 4321;
        let baseline = w.baseline.clone().unwrap();
        let summary = settings_diff::summary(&settings_diff::diff(&baseline, &w.draft)).to_string();

        let ctx = egui::Context::default();
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let out = run_settings(&ctx, &mut w, Vec::new());
        let all = texts(&out);
        let footer_text = all
            .iter()
            .find(|(text, _)| text == "Nothing is live until you press OK")
            .map(|(text, _)| text.clone())
            .expect("the footer should say what OK does");
        assert_ne!(footer_text, summary, "the footer is not the count again");
        assert!(
            !footer_text.contains("change"),
            "the footer's left text is not a second change count"
        );
        assert_eq!(
            all.iter().filter(|(text, _)| text == &summary).count(),
            1,
            "the count appears once, in the pending bar"
        );
    }

    // ------------------------------------------------------ DPI: rail scroll, floor, hover

    fn raw_input_on(screen: egui::Rect, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        }
    }

    fn run_settings_on(
        ctx: &egui::Context,
        w: &mut SettingsWindow,
        screen: egui::Rect,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let probe = ProbeState::Failed("headless: no FFmpeg probe".into());
        let mut out = ctx.run_pass(raw_input_on(screen, events), |ctx| {
            let _ = w.show(ctx, &probe);
        });
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    /// A wheel notch over `pos`; negative moves the content up (scrolls down).
    fn wheel(pos: egui::Pos2, dy: f32) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Text that is actually inside its clip rect: a row of a scroll area is only on screen when
    /// its own rect lies within the viewport it was clipped to.
    fn visible_texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, clip: egui::Rect, into: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    let rect = text.visual_bounding_rect();
                    if clip.contains_rect(rect) {
                        into.push((text.galley.text().to_owned(), rect));
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, clip, into);
                    }
                }
                _ => {}
            }
        }
        let mut all = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, clipped.clip_rect, &mut all);
        }
        all
    }

    fn is_visible(out: &egui::FullOutput, needle: &str) -> bool {
        visible_texts(out).iter().any(|(text, _)| text == needle)
    }

    /// The rail is a fixed 240 pt column with a vertical scroll: it scrolls when its eight rows do
    /// not fit the dialog body and does not when they do. Asserted through egui's own
    /// `ScrollAreaOutput`, not a screenshot.
    #[test]
    fn the_rail_scrolls_only_when_its_rows_do_not_fit() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Home);
        let rail_at = |ctx: &egui::Context, w: &mut SettingsWindow, height: f32| {
            let mut got = None;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(RAIL_W, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        got = Some(w.rail(ui, &[]));
                    },
                );
            });
            out.textures_delta.clear();
            got.expect("the rail lays out once")
        };

        // A tall body: every row fits and the rail has nothing to scroll.
        let tall = rail_at(&ctx, &mut w, 600.0);
        assert!(
            tall.content_size.y <= tall.inner_rect.height() + 0.5,
            "content {} pt in a {} pt viewport must not scroll",
            tall.content_size.y,
            tall.inner_rect.height()
        );

        // 150 % on 1280×800 leaves a 365 pt body; the eight rows do not fit and the rail scrolls.
        let short = rail_at(&ctx, &mut w, 300.0);
        assert!(
            short.content_size.y > short.inner_rect.height() + 0.5,
            "content {} pt in a {} pt viewport should scroll",
            short.content_size.y,
            short.inner_rect.height()
        );
        assert_eq!(short.state.offset().y, 0.0, "the rail opens at the top");
        // The last row is part of the content, so reaching it is a scroll rather than a lost row.
        assert!(short.content_size.y >= 8.0 * theme::control_height());
    }

    /// The dialog's floor is the 760 × 420 design minimum clamped to the work area: on a 150 %
    /// 1280 × 800 display it is the design floor, at `ui_scale 2.0` it is the work area.
    #[test]
    fn the_settings_floor_never_exceeds_the_work_area() {
        assert_eq!(
            settings_floor(Some(Vec2::new(853.0, 501.0))),
            egui::vec2(760.0, 420.0),
            "the design floor fits a 150 % work area"
        );
        assert_eq!(
            settings_floor(Some(Vec2::new(640.0, 400.0))),
            egui::vec2(640.0, 400.0),
            "ui_scale 2.0: the floor is the work area"
        );
        // Per axis, like the main window's floor.
        assert_eq!(
            settings_floor(Some(Vec2::new(640.0, 900.0))),
            egui::vec2(640.0, 420.0)
        );
        assert_eq!(settings_floor(None), egui::vec2(760.0, 420.0));
        for area in [
            Vec2::new(320.0, 240.0),
            Vec2::new(853.0, 501.0),
            Vec2::new(1024.0, 640.0),
            Vec2::new(1920.0, 1040.0),
        ] {
            let floor = settings_floor(Some(area));
            assert!(floor.x <= area.x + 0.01 && floor.y <= area.y + 0.01);
            assert_eq!(
                floor,
                egui::vec2(760.0f32.min(area.x), 420.0f32.min(area.y))
            );
        }
    }

    /// The GPU-frames hover states the per-picture behaviour, and the old reconnect/restart promise
    /// is gone from the shipped sentence and from the tooltip the checkbox actually shows.
    #[test]
    fn the_link_gpu_hover_says_the_setting_applies_to_the_next_picture() {
        assert!(GPU_LINK_FRAMES_TIP.contains(
            "Applies to the next picture: the compositor re-evaluates it when the setting changes, so no reconnect is needed."
        ));
        assert!(
            !GPU_LINK_FRAMES_TIP.contains("Takes effect when the Link reconnects or on restart.")
        );
        assert!(!GPU_LINK_FRAMES_TIP.contains("on restart"));

        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Video);
        // The GPU rows live under Video → Performance (the page's fourth section).
        w.sub = 3;
        // Tall enough that the whole section is on screen, so the checkbox can be hovered.
        let tall = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1600.0));
        // Warm the window's fade-in: the first pass paints `Shape::Noop` while its opacity is 0.
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let first = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let label = "Keep Ferrous Link pictures on the GPU (experimental)";
        let at = find_text(&first, label, f32::INFINITY).unwrap_or_else(|| {
            panic!(
                "the GPU-frames checkbox is painted; saw {:?}",
                texts(&first)
            )
        });
        let center = at.center();
        // Hover it and keep the pointer still past `tooltip_delay` (0.5 s at the headless dt).
        let mut out = run_settings_on(&ctx, &mut w, tall, vec![egui::Event::PointerMoved(center)]);
        for _ in 0..50 {
            out = run_settings_on(&ctx, &mut w, tall, Vec::new());
        }
        assert!(
            visible_texts(&out)
                .iter()
                .any(|(text, _)| text.contains("no reconnect is needed")),
            "the checkbox's tooltip shows the new sentence"
        );
    }

    /// The GPU-priority hover says the raise happens on apply, matching the engine
    /// (`video_actions().gpu_priority` → `raise_gpu_priority()`), and that turning it off waits for
    /// a restart because Windows cannot lower it again. Asserted on the shipped string and on the
    /// tooltip the checkbox actually shows.
    #[test]
    fn the_gpu_priority_hover_says_it_applies_immediately() {
        assert!(GPU_PRIORITY_TIP.contains(
            "Applies immediately: turning it on raises the process's GPU scheduling priority when you press OK."
        ));
        assert!(GPU_PRIORITY_TIP.contains("turning it off takes effect on restart"));
        assert!(!GPU_PRIORITY_TIP.contains("Takes effect on restart."));
        assert!(!GPU_PRIORITY_TIP.contains("Takes effect on restart"));
        assert!(
            !GPU_PRIORITY_TIP.contains("by default"),
            "the hover must not claim a default either way; the checkbox shows it"
        );
        assert!(
            !Settings::default().video.gpu_priority,
            "the checkbox starts off, and the tip describes turning it on"
        );

        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Video);
        w.sub = 3;
        let tall = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1600.0));
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let first = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let label = "Schedule Ferrous Studio's GPU work ahead of other programs";
        let at = find_text(&first, label, f32::INFINITY).unwrap_or_else(|| {
            panic!(
                "the GPU-priority checkbox is painted; saw {:?}",
                texts(&first)
            )
        });
        let mut out = run_settings_on(
            &ctx,
            &mut w,
            tall,
            vec![egui::Event::PointerMoved(at.center())],
        );
        for _ in 0..50 {
            out = run_settings_on(&ctx, &mut w, tall, Vec::new());
        }
        assert!(
            visible_texts(&out)
                .iter()
                .any(|(text, _)| text.contains("Applies immediately")),
            "the checkbox's tooltip says the raise happens on apply"
        );
    }

    /// With a long page in a 150 % window body, scrolling reaches its last row while the rail stays
    /// at the top: the new rail scroll did not steal the page's height or scroll. The Hotkeys page
    /// is the longest single-scroll form and ends with "+ Add hotkey" and its hint.
    #[test]
    fn a_long_page_reaches_its_last_row_with_the_rail_at_the_top() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Hotkeys);
        w.work_area = Some(egui::vec2(853.0, 501.0));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(853.0, 533.0));
        let _ = run_settings_on(&ctx, &mut w, screen, Vec::new());
        // The body sits right of the 240 pt rail.
        let body = egui::pos2(520.0, 300.0);
        let reached = |out: &egui::FullOutput| {
            is_visible(out, "+ Add hotkey")
                && visible_texts(out)
                    .iter()
                    .any(|(text, _)| text.contains("Registered means Windows accepted the chord"))
        };
        let mut out = run_settings_on(&ctx, &mut w, screen, wheel(body, -600.0));
        for _ in 0..60 {
            if reached(&out) {
                break;
            }
            out = run_settings_on(&ctx, &mut w, screen, wheel(body, -600.0));
        }
        assert!(
            reached(&out),
            "the form scrolls to its last row (+ Add hotkey and its hint)"
        );
        assert!(
            is_visible(&out, "Home"),
            "the rail is still at the top while the page scrolls"
        );
    }
}
