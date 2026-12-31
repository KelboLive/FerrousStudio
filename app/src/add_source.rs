//! The "Add a source" window: what can be added at the left, and the picked one at the right, live
//! and with its settings, before it goes into the scene.

use eframe::egui::{self, vec2, Color32, RichText, Sense, Ui, Vec2};
use ferrous_core::SourceConfig;

use crate::icons::Icon;
use crate::sheet::{self, Tile};
use crate::{kit, theme};

/// What can be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    AppAudio,
    Browser,
    Color,
    Display,
    DisplayDxgi,
    Game,
    Link,
    Image,
    Media,
    Scene,
    Pattern,
    Text,
    Clock,
    Camera,
    Window,
    /// A Ferrous plugin source: (id, name).
    Plugin(String, String),
    /// An OBS plugin source: (type id, name).
    Obs(String, String),
}

impl Kind {
    /// The built-in kinds, in the order the list shows them.
    pub const BUILTIN: [Kind; 15] = [
        Kind::AppAudio,
        Kind::Browser,
        Kind::Color,
        Kind::Display,
        Kind::DisplayDxgi,
        Kind::Game,
        Kind::Link,
        Kind::Image,
        Kind::Media,
        Kind::Scene,
        Kind::Pattern,
        Kind::Text,
        Kind::Clock,
        Kind::Camera,
        Kind::Window,
    ];

    /// Display title for this source kind.
    pub fn title(&self) -> String {
        match self {
            Kind::AppAudio => "Application Audio".into(),
            Kind::Browser => "Browser".into(),
            Kind::Color => "Color".into(),
            Kind::Display => "Display Capture".into(),
            Kind::DisplayDxgi => "Display Capture (DXGI)".into(),
            Kind::Game => "Game Capture".into(),
            Kind::Link => "Ferrous Link".into(),
            Kind::Image => "Image".into(),
            Kind::Media => "Media".into(),
            Kind::Scene => "Scene".into(),
            Kind::Pattern => "Test Pattern".into(),
            Kind::Text => "Text".into(),
            Kind::Clock => "Clock".into(),
            Kind::Camera => "Video Capture Device".into(),
            Kind::Window => "Window Capture".into(),
            Kind::Plugin(_, n) | Kind::Obs(_, n) => n.clone(),
        }
    }

    /// Its name in the window: a word or two.
    fn label(&self) -> String {
        match self {
            Kind::AppAudio => "App Audio".into(),
            Kind::Camera => "Camera".into(),
            other => other.title(),
        }
    }

    pub(crate) fn look(&self) -> (Icon, Color32) {
        use theme::hue;
        match self {
            Kind::AppAudio => (Icon::Speaker, hue::amber()),
            Kind::Browser => (Icon::Browser, hue::teal()),
            Kind::Color => (Icon::Color, hue::pink()),
            Kind::Display | Kind::DisplayDxgi => (Icon::Display, hue::cyan()),
            Kind::Game => (Icon::Game, hue::violet()),
            Kind::Link => (Icon::Link, hue::teal()),
            Kind::Image => (Icon::Image, hue::green()),
            Kind::Media => (Icon::Media, hue::pink()),
            Kind::Scene => (Icon::Scene, theme::accent()),
            Kind::Pattern => (Icon::Pattern, hue::grey()),
            Kind::Text => (Icon::Text, hue::amber()),
            Kind::Clock => (Icon::Clock, hue::cyan()),
            Kind::Camera => (Icon::Webcam, hue::blue()),
            Kind::Window => (Icon::Window, hue::blue()),
            Kind::Plugin(..) | Kind::Obs(..) => (Icon::Puzzle, hue::amber()),
        }
    }

    fn blurb(&self) -> &'static str {
        match self {
            Kind::AppAudio => "Sound from one app only",
            Kind::Browser => "Alerts, chat and web pages",
            Kind::Color => "A plain block of color",
            Kind::Display => "Everything on one monitor",
            Kind::DisplayDxgi => "Another way, for older PCs",
            Kind::Game => "Finds and follows your game",
            Kind::Link => "Another PC on your network",
            Kind::Image => "PNG, JPG, GIF or WebP",
            Kind::Media => "Video, music or a stream link",
            Kind::Scene => "Show a scene inside this one",
            Kind::Pattern => "Color bars to test your setup",
            Kind::Text => "Type it, or read it from a file",
            Kind::Clock => "Clock, countdown or stopwatch",
            Kind::Camera => "A webcam or capture card",
            Kind::Window => "One app's window",
            Kind::Plugin(..) => "From a Ferrous Studio plugin",
            Kind::Obs(..) => "From your OBS Studio plugins",
        }
    }

    /// Whether it has anything to look at.
    pub fn has_picture(&self) -> bool {
        *self != Kind::AppAudio
    }

    /// Stable id for the "recently created" list.
    pub fn key(&self) -> String {
        match self {
            Kind::Plugin(id, _) => format!("plugin:{id}"),
            Kind::Obs(id, _) => format!("obs:{id}"),
            other => other.title(),
        }
    }

    /// The kind of an existing source (Source Clones and nothing else are left out).
    pub fn of(cfg: &SourceConfig) -> Option<Kind> {
        Some(match cfg {
            SourceConfig::DisplayCapture { .. } => Kind::Display,
            SourceConfig::DxgiDisplayCapture { .. } => Kind::DisplayDxgi,
            SourceConfig::GameCapture { .. } => Kind::Game,
            SourceConfig::WindowCapture { .. } => Kind::Window,
            SourceConfig::Image { .. } => Kind::Image,
            SourceConfig::VideoDevice { .. } => Kind::Camera,
            SourceConfig::Media { .. } => Kind::Media,
            SourceConfig::ApplicationAudio { .. } => Kind::AppAudio,
            SourceConfig::Text { .. } => Kind::Text,
            SourceConfig::Clock { .. } => Kind::Clock,
            SourceConfig::Browser { .. } => Kind::Browser,
            SourceConfig::Scene { .. } => Kind::Scene,
            SourceConfig::LinkReceiver { .. } => Kind::Link,
            SourceConfig::Color { .. } => Kind::Color,
            SourceConfig::TestPattern { .. } => Kind::Pattern,
            SourceConfig::Plugin { plugin, .. } => Kind::Plugin(plugin.clone(), plugin.clone()),
            SourceConfig::ObsPlugin { type_id, name, .. } => {
                Kind::Obs(type_id.clone(), name.clone())
            }
            SourceConfig::Clone { .. } => return None,
            SourceConfig::Group => return None,
        })
    }
}

/// A source already in one of the scenes.
pub struct Existing {
    pub id: u64,
    pub name: String,
    pub scene: String,
    pub kind: Kind,
}

/// What the window wants done.
pub enum Outcome {
    None,
    /// This kind was picked: get one ready, so its settings and picture can be shown.
    Try(Kind),
    /// Add the one that is ready.
    Add,
    /// Add an existing source again, as a live clone.
    Existing(u64),
    Close,
}

/// State of the Add Source dialog.
pub struct State {
    pub open: bool,
    /// Show the sources that are already in a scene, instead of new ones.
    old: bool,
    search: String,
    pub kind: Option<Kind>,
    picked: Option<u64>,
    pub name: String,
    pub visible: bool,
    more: bool,
    fresh: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            old: false,
            search: String::new(),
            kind: None,
            picked: None,
            name: String::new(),
            visible: true,
            more: false,
            fresh: false,
        }
    }
}

impl State {
    /// The source already in a scene that is being looked at.
    pub fn looking_at(&self) -> Option<u64> {
        self.picked.filter(|_| self.open && self.old)
    }

    /// Opens the dialog fresh, keeping only its visibility.
    pub fn open(&mut self) {
        *self = Self {
            open: true,
            visible: self.visible,
            fresh: true,
            ..Default::default()
        };
    }
}

/// What the window can offer right now.
pub struct Catalog<'a> {
    pub recent: &'a [String],
    pub existing: &'a [Existing],
    pub plugins: &'a [(String, String)],
    /// OBS plugin types; `None` while they load (or if OBS isn't installed).
    pub obs: Option<&'a [(String, String)]>,
    pub other_scenes: bool,
    /// The scene it will be added to.
    pub scene: &'a str,
    /// The one that was picked can be added as it is.
    pub ready: bool,
}

const SIDE_W: f32 = 390.0;
const TILE_H: f32 = 64.0;

/// Draws the window. `side` fills the right half with the picked source's picture and settings.
pub fn show(
    ctx: &egui::Context,
    st: &mut State,
    cat: &Catalog,
    side: &mut dyn FnMut(&mut Ui),
) -> Outcome {
    if !st.open {
        return Outcome::None;
    }
    let mut out = Outcome::None;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        out = Outcome::Close;
    }
    sheet::modal(ctx, "add_source", vec2(1140.0, 800.0), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
        header(ui, st, &mut out);
        let line = |ui: &mut Ui| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
            ui.painter().hline(
                r.x_range(),
                r.center().y,
                egui::Stroke::new(1.0, theme::line_soft()),
            );
        };
        line(ui);
        let body = vec2(ui.available_width(), ui.available_height() - 62.0);
        let side_w = SIDE_W.min(body.x * 0.45);
        ui.allocate_ui_with_layout(body, egui::Layout::left_to_right(egui::Align::Min), |ui| {
            ui.set_min_size(body);
            let top = egui::Layout::top_down(egui::Align::Min);
            let left = vec2(body.x - side_w - 25.0, body.y);
            ui.allocate_ui_with_layout(left, top, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("add_left", st.old))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(left.x - 12.0);
                        if st.old {
                            existing(ui, st, cat, &mut out);
                        } else {
                            kinds(ui, st, cat, &mut out);
                        }
                    });
            });
            let x = ui.cursor().left() + 4.0;
            let y = ui.max_rect().y_range();
            ui.painter()
                .vline(x, y, egui::Stroke::new(1.0, theme::line_soft()));
            ui.add_space(9.0);
            ui.allocate_ui_with_layout(vec2(side_w, body.y), top, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("add_side")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(side_w - 10.0);
                        ui.spacing_mut().item_spacing.y = 7.0;
                        if st.old {
                            if st.picked.is_some() {
                                side(ui);
                            }
                            kit::note(ui, "It is added again as a live copy: both show the same picture, and it is captured only once.");
                        } else if st.kind.is_some() {
                            side(ui);
                        } else {
                            kit::empty(ui, Icon::Plus, theme::accent(), "Pick a source", "You will see it here before you add it.", None);
                        }
                    });
            });
        });
        line(ui);
        ui.horizontal(|ui| {
            ui.set_min_height(40.0);
            kit::switch(ui, &mut st.visible, "Show it right away");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = if st.old {
                    st.picked.is_some()
                } else {
                    st.kind.is_some() && cat.ready
                };
                if sheet::act(ui, &format!("Add to {}", cat.scene), true, can) {
                    out = match st.picked {
                        Some(id) if st.old => Outcome::Existing(id),
                        _ => Outcome::Add,
                    };
                }
                if sheet::act(ui, "Cancel", false, true) {
                    out = Outcome::Close;
                }
            });
        });
    });
    out
}

fn header(ui: &mut Ui, st: &mut State, out: &mut Outcome) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Add a source").font(theme::font_display(theme::TYPE_DIALOG)));
        ui.add_space(8.0);
        let labels = ["New", "Use one I already have"];
        let picked = crate::settings_ui::segmented(
            ui,
            "add_which",
            "New or existing",
            None,
            &labels,
            usize::from(st.old),
            &[true; 2],
            &[None, None],
            theme::font_ui(theme::TYPE_BODY),
            kit::FIELD_H,
        );
        if let Some(i) = picked {
            st.old = i == 1;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if kit::icon_button(ui, Icon::Close, "Close").clicked() {
                *out = Outcome::Close;
            }
            let w = (ui.available_width() - 8.0).min(220.0);
            if w > 90.0 {
                ui.allocate_ui(vec2(w, kit::FIELD_H), |ui| {
                    let box_ = kit::field(
                        ui,
                        egui::TextEdit::singleline(&mut st.search).hint_text("Search"),
                    );
                    if std::mem::take(&mut st.fresh) {
                        box_.request_focus();
                    }
                });
            }
        });
    });
}

fn found(search: &str, texts: &[&str]) -> bool {
    let want = search.trim().to_lowercase();
    texts.iter().any(|t| t.to_lowercase().contains(&want))
}

/// Tiles, two across when there is room.
fn tiles(ui: &mut Ui, n: usize, mut one: impl FnMut(&mut Ui, usize, Vec2)) {
    let cols = if ui.available_width() >= 420.0 { 2 } else { 1 };
    let gap = 10.0;
    let w = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32;
    for row in (0..n).collect::<Vec<_>>().chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &i in row {
                one(ui, i, vec2(w, TILE_H));
            }
        });
        ui.add_space(gap - ui.spacing().item_spacing.y);
    }
}

fn kinds(ui: &mut Ui, st: &mut State, cat: &Catalog, out: &mut Outcome) {
    let mut groups: Vec<(&str, Vec<Kind>)> = vec![
        (
            "Games and screens",
            vec![Kind::Game, Kind::Window, Kind::Display, Kind::Link],
        ),
        ("Camera and sound", vec![Kind::Camera, Kind::AppAudio]),
        (
            "Pictures, video and web",
            vec![Kind::Browser, Kind::Media, Kind::Image, Kind::Text],
        ),
        ("More", vec![Kind::Scene, Kind::Color]),
    ];
    let hidden = [Kind::DisplayDxgi, Kind::Pattern];
    let searching = !st.search.trim().is_empty();
    if st.more || searching {
        groups[3].1.extend(hidden);
    }
    let named = |v: &[(String, String)], make: fn(String, String) -> Kind| -> Vec<Kind> {
        v.iter()
            .map(|(id, n)| make(id.clone(), n.clone()))
            .collect()
    };
    groups.push(("Plugins", named(cat.plugins, Kind::Plugin)));
    groups.push(("OBS plugins", named(cat.obs.unwrap_or_default(), Kind::Obs)));
    if !searching {
        let every: Vec<Kind> = groups.iter().flat_map(|g| g.1.clone()).collect();
        let recent: Vec<Kind> = cat
            .recent
            .iter()
            .filter_map(|key| every.iter().find(|k| k.key() == *key).cloned())
            .take(2)
            .collect();
        groups.insert(0, ("Used last", recent));
    }
    let mut any = false;
    for (title, list) in groups {
        let list: Vec<Kind> = list
            .into_iter()
            .filter(|k| cfg!(windows) || *k != Kind::AppAudio)
            .filter(|k| !searching || found(&st.search, &[&k.title(), &k.label(), k.blurb()]))
            .collect();
        if list.is_empty() {
            continue;
        }
        any = true;
        sheet::group(ui, title);
        tiles(ui, list.len(), |ui, i, size| {
            let k = &list[i];
            let (icon, hue) = k.look();
            let label = k.label();
            let off = disabled(k, cat);
            let look = Tile {
                icon,
                hue,
                title: &label,
                text: if off {
                    "Make another scene first"
                } else {
                    k.blurb()
                },
                badge: (*k == Kind::Game).then_some("Best for games"),
            };
            ui.add_enabled_ui(!off, |ui| {
                // The same kind under "Used last" does not light up twice.
                let on = st.kind.as_ref() == Some(k) && title != "Used last";
                let r = sheet::tile(ui, size, &look, on);
                if r.clicked() && st.kind.as_ref() != Some(k) {
                    *out = Outcome::Try(k.clone());
                }
                if r.double_clicked() && cat.ready {
                    *out = Outcome::Add;
                }
            });
        });
        let more = title == "More" && !st.more && !searching;
        if more && kit::button(ui, Some(Icon::CaretDown), "Show more").clicked() {
            st.more = true;
        }
    }
    if cat.obs.is_none() {
        kit::note(ui, "Looking for OBS plugins…");
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(300));
    }
    if !any {
        kit::note(ui, "Nothing matches that search.");
    }
}

fn existing(ui: &mut Ui, st: &mut State, cat: &Catalog, out: &mut Outcome) {
    let list: Vec<&Existing> = cat
        .existing
        .iter()
        .filter(|e| found(&st.search, &[&e.name, &e.scene, &e.kind.title()]))
        .collect();
    if list.is_empty() {
        kit::note(
            ui,
            if cat.existing.is_empty() {
                "Sources you add to a scene show up here."
            } else {
                "Nothing matches that search."
            },
        );
    }
    tiles(ui, list.len(), |ui, i, size| {
        let e = list[i];
        let (icon, hue) = e.kind.look();
        let text = format!("In {}", e.scene);
        let look = Tile {
            icon,
            hue,
            title: &e.name,
            text: &text,
            badge: None,
        };
        let r = sheet::tile(ui, size, &look, st.picked == Some(e.id));
        if r.clicked() {
            st.picked = Some(e.id);
        }
        if r.double_clicked() {
            *out = Outcome::Existing(e.id);
        }
    });
}

/// Whether a kind can't be added right now.
fn disabled(k: &Kind, cat: &Catalog) -> bool {
    *k == Kind::Scene && !cat.other_scenes
}
