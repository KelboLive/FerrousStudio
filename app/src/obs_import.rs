//! The guided "Import from OBS Studio" wizard: finds OBS's saved data, lets the person choose which
//! scene collections and which profile to bring over, then shows what came across and a short
//! checklist of what still needs a human (devices, stream key, plugins).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use eframe::egui::{self, RichText};
use ferrous_core::import_obs::{ImportReport, ObsInstall};
use ferrous_core::{SceneCollection, Settings};
use parking_lot::Mutex;

use crate::theme;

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
    Collection { name: String, report: ImportReport },
    Failed { file: String, why: String },
}

/// A scene collection parsed on the worker; the app saves it on the UI thread.
pub struct ParsedCollection {
    pub stem: String,
    pub collection: SceneCollection,
    pub report: ImportReport,
}

/// Profile settings read on the worker; the app saves/selects it on the UI thread.
pub struct ParsedProfile {
    pub name: String,
    pub settings: Settings,
    pub notes: Vec<String>,
}

/// Everything the import worker produced, handed back once when it finishes.
pub struct Finished {
    pub collections: Vec<ParsedCollection>,
    pub failures: Vec<Done>,
    pub profile: Option<ParsedProfile>,
    pub cancelled: bool,
}

#[derive(Default)]
struct Job {
    total: usize,
    step: usize,
    current: String,
    collections: Vec<ParsedCollection>,
    failures: Vec<Done>,
    profile: Option<ParsedProfile>,
    done: bool,
    cancelled: bool,
}

#[derive(Default)]
pub struct Wizard {
    step: usize,
    install: Option<ObsInstall>,
    picked: Vec<bool>,
    profile: Option<usize>,
    /// Files the person browsed to instead of (or as well as) the detected ones.
    extra: Vec<PathBuf>,
    pub results: Vec<Done>,
    pub profile_done: Option<(String, Vec<String>)>,
    /// OBS's folder is found off the UI thread (it walks AppData).
    discover: Option<mpsc::Receiver<Option<ObsInstall>>>,
    /// The import itself (parsing JSON, reading the profile), with a progress log and cancel path.
    job: Option<Arc<Mutex<Job>>>,
    cancel: Arc<AtomicBool>,
}

const STEPS: [&str; 4] = [
    "Before you start",
    "Choose what to bring",
    "Importing",
    "Finish setting up",
];

impl Wizard {
    pub fn open(ctx: &egui::Context) -> Self {
        let mut w = Wizard::default();
        w.start_discovery(ctx);
        w
    }

    fn start_discovery(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("obs-discovery".into())
            .spawn(move || {
                let found = ferrous_core::import_obs::detect();
                let _ = tx.send(found);
                ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.discover = Some(rx);
        }
    }

    fn poll_discovery(&mut self) {
        let Some(rx) = &self.discover else {
            return;
        };
        match rx.try_recv() {
            Ok(found) => {
                self.install = found;
                self.discover = None;
                self.load_install();
            }
            Err(mpsc::TryRecvError::Disconnected) => self.discover = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Starts the import on a worker thread. Progress is shown in step 2 and the results are
    /// collected with [`Wizard::take_finished`] so the app can save/select them on the UI thread.
    pub fn start(
        &mut self,
        collections: Vec<PathBuf>,
        profile: Option<(String, PathBuf)>,
        base: Settings,
        ctx: &egui::Context,
    ) {
        if self.job.as_ref().is_some_and(|j| !j.lock().done) {
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        let total = collections.len() + usize::from(profile.is_some());
        let job = Arc::new(Mutex::new(Job {
            total,
            ..Default::default()
        }));
        self.job = Some(job.clone());
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("obs-import".into())
            .spawn(move || {
                let cancelled = || cancel.load(Ordering::Relaxed);
                for path in collections {
                    if cancelled() {
                        break;
                    }
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Imported".into());
                    job.lock().current = format!("Reading {stem}…");
                    ctx.request_repaint();
                    let result = ferrous_core::import_obs::import_file(&path);
                    let mut j = job.lock();
                    match result {
                        Ok((collection, report)) => j.collections.push(ParsedCollection {
                            stem,
                            collection,
                            report,
                        }),
                        Err(e) => j.failures.push(Done::Failed {
                            file: stem,
                            why: e.to_string(),
                        }),
                    }
                    j.step += 1;
                    drop(j);
                    ctx.request_repaint();
                }
                if let Some((name, dir)) = profile {
                    if !cancelled() {
                        job.lock().current = format!("Reading profile {name}…");
                        ctx.request_repaint();
                        let mut settings = base;
                        let applied = ferrous_core::import_obs::apply_profile(&dir, &mut settings);
                        let mut j = job.lock();
                        match applied {
                            Ok(notes) => {
                                j.profile = Some(ParsedProfile {
                                    name,
                                    settings,
                                    notes,
                                })
                            }
                            Err(e) => j.failures.push(Done::Failed {
                                file: format!("profile {name}"),
                                why: e.to_string(),
                            }),
                        }
                        j.step += 1;
                    }
                }
                let mut j = job.lock();
                j.cancelled = cancelled();
                j.current.clear();
                j.done = true;
                ctx.request_repaint();
            });
        if spawned.is_err() {
            // Don't leave the wizard stuck on "Importing…".
            if let Some(job) = &self.job {
                let mut j = job.lock();
                j.cancelled = true;
                j.done = true;
            }
        }
    }

    /// Takes the worker's output once it has finished. A cancelled run is discarded and the
    /// wizard goes back to the choose step.
    pub fn take_finished(&mut self) -> Option<Finished> {
        let job = self.job.as_ref()?;
        let mut j = job.lock();
        if !j.done {
            return None;
        }
        let cancelled = j.cancelled;
        let finished = Finished {
            collections: std::mem::take(&mut j.collections),
            failures: std::mem::take(&mut j.failures),
            profile: j.profile.take(),
            cancelled,
        };
        drop(j);
        self.job = None;
        if cancelled {
            self.step = 1;
            return Some(finished);
        }
        Some(finished)
    }

    fn load_install(&mut self) {
        let n = self.install.as_ref().map_or(0, |i| i.collections.len());
        self.picked = vec![true; n];
        self.profile = self
            .install
            .as_ref()
            .and_then(|i| (!i.profiles.is_empty()).then_some(0));
    }

    /// Called by the app after it ran the import.
    pub fn finish(&mut self, results: Vec<Done>, profile_done: Option<(String, Vec<String>)>) {
        self.results = results;
        self.profile_done = profile_done;
        self.step = 3;
    }

    pub fn ui(&mut self, ctx: &egui::Context) -> Outcome {
        self.poll_discovery();
        let mut out = Outcome::None;
        let mut open = true;
        egui::Window::new("Import from OBS Studio")
            .open(&mut open)
            .collapsible(false)
            .default_width(540.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for (i, name) in STEPS.iter().enumerate() {
                        let t = RichText::new(format!("{}  {name}", i + 1)).small();
                        ui.label(if i == self.step {
                            t.strong().color(theme::accent())
                        } else {
                            t.color(theme::muted())
                        });
                        if i + 1 < STEPS.len() {
                            ui.label(RichText::new("›").small().color(theme::muted()));
                        }
                    }
                });
                ui.separator();
                match self.step {
                    0 => self.intro(ui),
                    1 => out = self.choose(ui),
                    2 => {
                        let Some(job) = self.job.clone() else {
                            ui.label("Importing…");
                            return;
                        };
                        let j = job.lock();
                        let text = if j.current.is_empty() {
                            "Reading OBS's files…".to_string()
                        } else {
                            j.current.clone()
                        };
                        ui.add(
                            egui::ProgressBar::new(j.step as f32 / j.total.max(1) as f32)
                                .text(text),
                        );
                        if j.done {
                            if j.cancelled {
                                ui.label("Cancelled.");
                            } else {
                                ui.label("Saving…");
                            }
                        } else {
                            drop(j);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Importing…");
                                if ui.button("Cancel").clicked() {
                                    self.cancel.store(true, Ordering::Relaxed);
                                }
                            });
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(150));
                        }
                    }
                    _ => {
                        if self.done(ui) {
                            out = Outcome::Close;
                        }
                    }
                }
            });
        if self.discover.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        match (&out, open) {
            (Outcome::None, false) => {
                self.cancel.store(true, Ordering::Relaxed);
                Outcome::Close
            }
            _ => out,
        }
    }

    fn intro(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Bring your OBS setup over in a couple of minutes").heading());
        ui.add_space(4.0);
        ui.label("This copies your OBS scenes and settings into new Ferrous Studio ones. Nothing in OBS is changed or deleted, and nothing here is overwritten: everything arrives as a new scene collection and profile with “(from OBS)” in its name, so you can try it and switch back any time.");
        ui.add_space(8.0);
        ui.label(RichText::new("What comes across").strong());
        for t in [
            "Scenes, nested scenes and groups, in the same order",
            "Every source's position, size, crop, rotation, visibility and lock",
            "Source settings: displays, windows, games, cameras, images, media, browsers, text, colours",
            "Video and audio filters we have, the audio mixer settings and the default transition",
            "From your OBS profile: canvas and output size, frame rate, bitrates, recordings folder, streaming service",
        ] {
            ui.label(RichText::new(format!("•  {t}")).small());
        }
        ui.add_space(6.0);
        ui.label(RichText::new("What you finish by hand (the last step lists it)").strong());
        for t in [
            "Your stream key: for your safety it is never copied",
            "Cameras, microphones and capture cards are pointed at again if their device names differ",
            "OBS plugins and filters Ferrous Studio doesn't have are listed so nothing is lost silently",
        ] {
            ui.label(RichText::new(format!("•  {t}")).small());
        }
        ui.add_space(6.0);
        ui.colored_label(theme::muted(), "Tip: close OBS first so its files are fully saved. If you use OBS's portable mode, you can browse to its folder on the next step.");
        ui.add_space(8.0);
        if ui.button("Continue  →").clicked() {
            self.step = 1;
        }
    }

    fn choose(&mut self, ui: &mut egui::Ui) -> Outcome {
        let mut out = Outcome::None;
        match &self.install {
            Some(i) => {
                ui.colored_label(
                    theme::ok(),
                    format!("Found OBS Studio's data: {}", i.root.display()),
                );
            }
            None => {
                if self.discover.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for OBS Studio's saved data…");
                    });
                } else {
                    ui.colored_label(
                        theme::warn(),
                        "Couldn't find OBS Studio's saved data on this computer.",
                    );
                    ui.label(RichText::new("It lives in your AppData folder as “obs-studio”. If OBS is on another computer, copy that whole folder here and choose it below. You can also just pick a scene collection file.").small());
                }
            }
        }
        ui.horizontal(|ui| {
            if ui
                .button("Choose OBS folder…")
                .on_hover_text("The folder named obs-studio (it contains “basic”)")
                .clicked()
            {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    match ferrous_core::import_obs::scan(&dir).or_else(|| {
                        ferrous_core::import_obs::scan(&dir.join("config").join("obs-studio"))
                    }) {
                        Some(found) => {
                            self.discover = None;
                            self.install = Some(found);
                            self.load_install();
                        }
                        None => {
                            self.discover = None;
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(egui::Id::new("obs_wiz_err"), true));
                        }
                    }
                }
            }
            if ui
                .button("Add a scene collection file…")
                .on_hover_text("A .json file from OBS's “Scene Collection → Export”")
                .clicked()
            {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("OBS scene collection", &["json"])
                    .pick_files()
                {
                    self.extra.extend(files);
                }
            }
            if ui.button("Look again").clicked() {
                self.start_discovery(ui.ctx());
            }
        });
        if ui
            .ctx()
            .data(|d| d.get_temp::<bool>(egui::Id::new("obs_wiz_err")))
            .unwrap_or(false)
        {
            ui.colored_label(
                theme::warn(),
                "That folder doesn't look like OBS's data (no “basic” folder inside).",
            );
        }
        ui.add_space(6.0);

        ui.label(RichText::new("Scene collections to import").strong());
        egui::ScrollArea::vertical()
            .id_salt("obs_wiz_cols")
            .max_height(160.0)
            .show(ui, |ui| {
                if let Some(i) = &self.install {
                    for (n, (name, _)) in i.collections.iter().enumerate() {
                        ui.checkbox(&mut self.picked[n], name);
                    }
                    if i.collections.is_empty() {
                        ui.label(
                            RichText::new("No scene collections found in that folder.")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
                let mut remove = None;
                for (n, f) in self.extra.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                f.file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                            )
                            .small(),
                        );
                        if ui.small_button("✕").clicked() {
                            remove = Some(n);
                        }
                    });
                }
                if let Some(n) = remove {
                    self.extra.remove(n);
                }
            });
        ui.add_space(6.0);

        ui.label(RichText::new("OBS profile (settings) to import").strong());
        let none = self.install.as_ref().is_none_or(|i| i.profiles.is_empty());
        if none {
            ui.label(
                RichText::new("No profiles found; only scenes will be imported.")
                    .small()
                    .color(theme::muted()),
            );
        } else if let Some(i) = &self.install {
            let current = self
                .profile
                .and_then(|p| i.profiles.get(p))
                .map(|p| p.0.clone())
                .unwrap_or_else(|| "Don't import a profile".into());
            egui::ComboBox::from_id_salt("obs_wiz_profile")
                .selected_text(current)
                .width(260.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.profile, None, "Don't import a profile");
                    for (n, (name, _)) in i.profiles.iter().enumerate() {
                        ui.selectable_value(&mut self.profile, Some(n), name);
                    }
                });
            ui.label(RichText::new("Brings the sizes, frame rate, bitrates and recording folder. It becomes a new Ferrous Studio profile.").small().color(theme::muted()));
        }
        ui.add_space(8.0);

        let chosen: Vec<PathBuf> = self
            .install
            .iter()
            .flat_map(|i| {
                i.collections
                    .iter()
                    .zip(&self.picked)
                    .filter(|(_, p)| **p)
                    .map(|(c, _)| c.1.clone())
            })
            .chain(self.extra.iter().cloned())
            .collect();
        let profile = self
            .install
            .as_ref()
            .and_then(|i| self.profile.and_then(|p| i.profiles.get(p)).cloned());
        ui.horizontal(|ui| {
            if ui.button("←  Back").clicked() {
                self.step = 0;
            }
            let ready = !chosen.is_empty() || profile.is_some();
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!(
                        "Import {} collection{}{}  →",
                        chosen.len(),
                        if chosen.len() == 1 { "" } else { "s" },
                        if profile.is_some() {
                            " and profile"
                        } else {
                            ""
                        }
                    )),
                )
                .clicked()
            {
                self.step = 2;
                out = Outcome::Run {
                    collections: chosen,
                    profile,
                };
            }
        });
        out
    }

    fn done(&mut self, ui: &mut egui::Ui) -> bool {
        let (mut scenes, mut items, mut filters) = (0, 0, 0);
        for d in &self.results {
            if let Done::Collection { report, .. } = d {
                scenes += report.scenes;
                items += report.items;
                filters += report.filters;
            }
        }
        ui.label(RichText::new("Done").heading());
        ui.label(format!(
            "Imported {scenes} scenes, {items} sources and {filters} filters."
        ));
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("obs_wiz_results")
            .max_height(250.0)
            .show(ui, |ui| {
                for d in &self.results {
                    match d {
                        Done::Collection { name, report } => {
                            ui.label(
                                RichText::new(format!("✔ {name}"))
                                    .strong()
                                    .color(theme::ok()),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} scenes · {} sources · {} filters",
                                    report.scenes, report.items, report.filters
                                ))
                                .small()
                                .color(theme::muted()),
                            );
                            for s in &report.skipped {
                                ui.label(RichText::new(format!("    ⚠ {s}")).small());
                            }
                        }
                        Done::Failed { file, why } => {
                            ui.label(
                                RichText::new(format!("✖ {file}: {why}"))
                                    .small()
                                    .color(theme::warn()),
                            );
                        }
                    }
                }
                if let Some((name, notes)) = &self.profile_done {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("✔ Profile “{name}”"))
                            .strong()
                            .color(theme::ok()),
                    );
                    for n in notes {
                        ui.label(
                            RichText::new(format!("    • {n}"))
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
            });
        ui.separator();
        ui.label(RichText::new("Finish setting up: a 5 minute checklist").strong());
        for (i, t) in [
            "Look through your scenes. Anything marked ⚠ above is a source or filter we couldn't copy exactly.",
            "Open Settings → Stream and enter your stream key (it is never imported). TikTok users: go live from Ferrous Studio and it gets the key for you.",
            "Check each camera, microphone and capture card source still shows picture or sound; if one is blank, open its properties and choose the device again.",
            "For game and window captures, start the game once so Ferrous Studio can find it, then check it follows the window.",
            "Open the Audio Mixer and confirm your microphone and desktop audio levels; do a short test recording.",
            "Do a short private test stream before going live for real.",
        ]
        .iter()
        .enumerate()
        {
            ui.label(RichText::new(format!("{}.  {t}", i + 1)).small());
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "The imported scene collection and profile are already selected. OBS is untouched.",
            )
            .small()
            .color(theme::muted()),
        );
        ui.button("Close").clicked()
    }
}

impl Drop for Wizard {
    fn drop(&mut self) {
        // Closing the wizard must stop an import in progress; the worker checks this between
        // files and is never joined on the UI thread.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_wizard_cancels_the_import() {
        let w = Wizard::default();
        let cancel = w.cancel.clone();
        drop(w);
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn a_cancelled_job_is_discarded_and_returns_to_choosing() {
        let mut w = Wizard::default();
        w.step = 2;
        w.job = Some(Arc::new(Mutex::new(Job {
            total: 1,
            step: 1,
            done: true,
            cancelled: true,
            ..Default::default()
        })));
        let finished = w.take_finished().expect("finished job");
        assert!(finished.cancelled);
        assert!(w.job.is_none());
        assert_eq!(w.step, 1, "back to the choose step");
    }

    #[test]
    fn an_unfinished_job_is_not_taken() {
        let mut w = Wizard::default();
        w.job = Some(Arc::new(Mutex::new(Job {
            total: 2,
            step: 1,
            ..Default::default()
        })));
        assert!(w.take_finished().is_none());
        assert!(w.job.is_some());
    }
}
