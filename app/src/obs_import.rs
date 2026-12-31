//! The guided "Import from OBS Studio" wizard: finds OBS's saved data, lets the person choose which
//! scene collections and which profile to bring over, then shows what came across and a short
//! checklist of what still needs a human (devices, stream key, plugins).

use std::path::PathBuf;

use eframe::egui::{self, vec2};
use ferrous_core::import_obs::{ImportReport, ObsInstall};

use crate::eric::{Eric, Mood, Prefs};
use crate::icons::Icon;
use crate::sheet::{self, Head, Tile};
use crate::{kit, theme};

/// What the wizard wants the app to do.
pub enum Outcome {
    None,
    Close,
    /// Import these collections and (optionally) this profile folder, then call `finish`.
    Run {
        collections: Vec<PathBuf>,
        profile: Option<(String, PathBuf)>,
    },
}

/// One imported collection (or the reason it failed) for the results step.
pub enum Done {
    Collection { report: ImportReport },
    Failed { file: String, why: String },
}

/// A collection that was found: its name, its file, and the scenes and sources in it.
struct Found {
    name: String,
    path: PathBuf,
    size: Option<(usize, usize)>,
    on: bool,
}

impl Found {
    fn read(name: String, path: PathBuf) -> Self {
        // Reading it changes nothing: the same code brings it over later.
        let size = ferrous_core::import_obs::import_file(&path)
            .ok()
            .map(|(_, r)| (r.scenes, r.items));
        Self {
            name,
            on: size.is_some(),
            path,
            size,
        }
    }
}

/// The OBS import wizard.
pub struct Wizard {
    install: Option<ObsInstall>,
    found: Vec<Found>,
    profile: Option<usize>,
    /// The folder that was picked has no OBS data in it.
    wrong_folder: bool,
    done: bool,
    pub results: Vec<Done>,
    pub profile_done: Option<(String, Vec<String>)>,
    eric: Eric,
}

impl Wizard {
    /// Opens the wizard, detecting an OBS install.
    pub fn open() -> Self {
        Self::with(ferrous_core::import_obs::detect())
    }

    fn with(install: Option<ObsInstall>) -> Self {
        let mut w = Self {
            install: None,
            found: Vec::new(),
            profile: None,
            wrong_folder: false,
            done: false,
            results: Vec::new(),
            profile_done: None,
            eric: Eric::seeded_now(),
        };
        w.load(install);
        w
    }

    fn load(&mut self, install: Option<ObsInstall>) {
        self.found = install
            .iter()
            .flat_map(|i| i.collections.iter().cloned())
            .map(|(name, path)| Found::read(name, path))
            .collect();
        self.profile = install
            .as_ref()
            .and_then(|i| (!i.profiles.is_empty()).then_some(0));
        self.install = install;
        self.wrong_folder = false;
    }

    /// Called by the app after it ran the import.
    pub fn finish(&mut self, results: Vec<Done>, profile_done: Option<(String, Vec<String>)>) {
        self.results = results;
        self.profile_done = profile_done;
        self.done = true;
    }

    /// Draws the wizard; returns what it decided.
    pub fn ui(&mut self, ctx: &egui::Context, prefs: Prefs) -> Outcome {
        let mut eric = std::mem::replace(&mut self.eric, Eric::new(1));
        let out = if self.done {
            self.finished(ctx, &mut eric, prefs)
        } else {
            self.choose(ctx, &mut eric, prefs)
        };
        self.eric = eric;
        out
    }

    fn choose(&mut self, ctx: &egui::Context, eric: &mut Eric, prefs: Prefs) -> Outcome {
        let head = Head {
            step: 0,
            of: 2,
            title: "Bring your OBS setup over",
            sub: if self.install.is_some() {
                "I found OBS on this PC. Nothing in OBS gets changed."
            } else {
                "I couldn't find OBS on this PC. Show me its folder or a file."
            },
            mood: Mood::Idle,
            prefs,
        };
        let me = std::cell::RefCell::new(&mut *self);
        let body = |ui: &mut egui::Ui| {
            let mut guard = me.borrow_mut();
            let me = &mut **guard;
            if me.wrong_folder {
                kit::trouble(
                    ui,
                    "There is no OBS data in that folder. It is the one called obs-studio, with a folder called basic inside.",
                );
            }
            if !me.found.is_empty() {
                sheet::group(ui, "Scene collections");
            }
            for f in &mut me.found {
                collection(ui, f);
            }
            if me.install.is_none() && me.found.is_empty() {
                kit::card(ui, |ui| {
                    kit::note(ui, "OBS keeps its scenes in a folder called obs-studio, in your AppData folder. If OBS is on another PC, copy that folder here first. You can also use a file made with Scene Collection, Export in OBS.");
                });
            }
            if let Some(i) = me.install.as_ref().filter(|i| !i.profiles.is_empty()) {
                sheet::group(ui, "Settings");
                let none = "Leave the settings out";
                let now = me
                    .profile
                    .and_then(|p| i.profiles.get(p))
                    .map_or(none, |p| p.0.as_str());
                kit::dropdown(ui, "obs_profile", now, |ui| {
                    for (n, (name, _)) in i.profiles.iter().enumerate() {
                        ui.selectable_value(&mut me.profile, Some(n), name);
                    }
                    ui.selectable_value(&mut me.profile, None, none);
                });
                kit::note(
                    ui,
                    "Picture size, frame rate, bitrates and the recordings folder.",
                );
            }
            ui.add_space(theme::SPACE_XS);
            tip(
                ui,
                Icon::Lock,
                "Your stream key is never copied. You add it again here, which keeps it safe.",
            );
            tip(
                ui,
                Icon::Copy,
                "Everything arrives as something new, so nothing you have here is replaced.",
            );
            ui.add_space(theme::SPACE_XS);
            ui.horizontal(|ui| {
                if kit::button(ui, Some(Icon::Folder), "Use another folder").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        use ferrous_core::import_obs::scan;
                        let found =
                            scan(&dir).or_else(|| scan(&dir.join("config").join("obs-studio")));
                        match found {
                            Some(i) => me.load(Some(i)),
                            None => me.wrong_folder = true,
                        }
                    }
                }
                if kit::button(ui, Some(Icon::Plus), "Add a file").clicked() {
                    let files = rfd::FileDialog::new()
                        .add_filter("OBS scene collection", &["json"])
                        .pick_files();
                    for path in files.into_iter().flatten() {
                        let name = path
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        me.found.push(Found::read(name, path));
                    }
                }
            });
        };
        let n = me.borrow().found.iter().filter(|f| f.on).count();
        let with_profile = me.borrow().profile.is_some();
        let go = match (n, with_profile) {
            (0, true) => "Import the settings".to_owned(),
            (1, _) => "Import 1 collection".to_owned(),
            (n, _) => format!("Import {n} collections"),
        };
        let (go, close) = sheet::guide(ctx, "obs_import", eric, head, body, |ui| {
            let go = sheet::act(ui, &go, true, n > 0 || with_profile);
            (go, sheet::act(ui, "Cancel", false, true))
        });
        if go {
            return Outcome::Run {
                collections: self
                    .found
                    .iter()
                    .filter(|f| f.on)
                    .map(|f| f.path.clone())
                    .collect(),
                profile: self
                    .install
                    .as_ref()
                    .and_then(|i| self.profile.and_then(|p| i.profiles.get(p)).cloned()),
            };
        }
        if close {
            Outcome::Close
        } else {
            Outcome::None
        }
    }

    fn finished(&mut self, ctx: &egui::Context, eric: &mut Eric, prefs: Prefs) -> Outcome {
        let mut sum = [0; 3];
        let (mut look, mut failed) = (Vec::new(), Vec::new());
        for d in &self.results {
            match d {
                Done::Collection { report } => {
                    sum[0] += report.scenes;
                    sum[1] += report.items;
                    sum[2] += report.filters;
                    look.extend(&report.skipped);
                }
                Done::Failed { file, why } => failed.push(format!("{file}: {why}")),
            }
        }
        let came = sum[0] > 0 || self.profile_done.is_some();
        let head = Head {
            step: 1,
            of: 2,
            title: if sum[0] > 0 {
                "Your scenes are here"
            } else if came {
                "Your settings are here"
            } else {
                "That didn't work"
            },
            sub: if came {
                "A few small things left, about 5 minutes."
            } else {
                "Nothing here or in OBS was changed."
            },
            mood: if came { Mood::Celebrate } else { Mood::Warning },
            prefs,
        };
        let profile = self.profile_done.as_ref();
        let body = |ui: &mut egui::Ui| {
            if sum[0] > 0 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let w = (ui.available_width() - 20.0) / 3.0;
                    for (n, name) in sum.iter().zip(["scenes", "sources", "filters"]) {
                        count(ui, w, *n, name);
                    }
                });
                ui.add_space(2.0);
            }
            for f in &failed {
                kit::trouble(ui, f);
            }
            if !came {
                return;
            }
            use theme::hue;
            kit::card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                sheet::fact(
                    ui,
                    Icon::Key,
                    hue::violet(),
                    "Add your stream key",
                    "Settings, Stream. TikTok gets its own when you go live",
                    None,
                );
                sheet::fact(
                    ui,
                    Icon::Webcam,
                    hue::blue(),
                    "Look at your camera and microphone",
                    "If one is blank, pick it again in its properties",
                    None,
                );
                sheet::fact(
                    ui,
                    Icon::Game,
                    hue::pink(),
                    "Start your game once",
                    "So its capture finds it",
                    None,
                );
                sheet::fact(
                    ui,
                    Icon::Record,
                    theme::live(),
                    "Make a short test recording",
                    "Before you go live for real",
                    None,
                );
            });
            if !look.is_empty() {
                let n = look.len();
                let title = if n == 1 {
                    "1 thing needs a look".to_owned()
                } else {
                    format!("{n} things need a look")
                };
                sheet::group(ui, &title);
                kit::card(ui, |ui| {
                    for s in &look {
                        kit::note(ui, s);
                    }
                });
            }
            if let Some((name, notes)) = profile {
                sheet::group(ui, "Settings");
                kit::card(ui, |ui| {
                    sheet::line(ui, "New profile", name);
                    for n in notes {
                        kit::note(ui, n);
                    }
                });
            }
        };
        let word = if sum[0] > 0 {
            "Open my scenes"
        } else {
            "Close"
        };
        if sheet::guide(ctx, "obs_import", eric, head, body, |ui| {
            sheet::act(ui, word, true, true)
        }) {
            Outcome::Close
        } else {
            Outcome::None
        }
    }
}

fn collection(ui: &mut egui::Ui, f: &mut Found) {
    let size = vec2(ui.available_width(), 62.0);
    let text = match f.size {
        Some((1, n)) => format!("1 scene, {n} sources"),
        Some((s, n)) => format!("{s} scenes, {n} sources"),
        None => "This file can't be read".to_owned(),
    };
    let look = Tile {
        icon: if f.on { Icon::Tick } else { Icon::Scene },
        hue: if f.on {
            theme::accent()
        } else {
            theme::hue::grey()
        },
        title: &f.name,
        text: &text,
        badge: None,
    };
    ui.add_enabled_ui(f.size.is_some(), |ui| {
        if sheet::tile(ui, size, &look, f.on).clicked() {
            f.on = !f.on;
        }
    });
}

/// A big number with what it counts.
fn count(ui: &mut egui::Ui, w: f32, n: usize, name: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 74.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, theme::radius_card(), theme::card_fill());
    theme::raise(p, r, theme::radius_card());
    let x = r.left() + 14.0;
    let big = theme::font_display(theme::TYPE_FIGURE);
    kit::one_line(
        p,
        egui::pos2(x, r.top() + 27.0),
        &n.to_string(),
        big,
        theme::text(),
        w,
    );
    let small = theme::font_ui(theme::TYPE_SECONDARY);
    kit::one_line(
        p,
        egui::pos2(x, r.top() + 53.0),
        name,
        small,
        theme::muted(),
        w,
    );
}

fn tip(ui: &mut egui::Ui, icon: Icon, text: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
        crate::icons::paint(ui.painter(), r.shrink(3.0), icon, theme::hue::amber());
        kit::note(ui, text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_draws_with_and_without_obs_and_reports_what_failed() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        let mut w = Wizard::with(None);
        for (width, height) in [(1280.0, 800.0), (420.0, 500.0)] {
            for done in [false, true] {
                w.done = false;
                if done {
                    let failed = Done::Failed {
                        file: "Main".into(),
                        why: "not JSON".into(),
                    };
                    let report = ImportReport {
                        scenes: 3,
                        items: 9,
                        skipped: vec!["A filter".into()],
                        ..Default::default()
                    };
                    let ok = Done::Collection { report };
                    w.finish(vec![failed, ok], Some(("P".into(), vec!["Note".into()])));
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, height),
                    )),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    let r = w.ui(ui.ctx(), Prefs::default());
                    assert!(matches!(r, Outcome::None));
                });
                out.textures_delta.clear();
                assert!(!out.shapes.is_empty());
            }
        }
    }
}
