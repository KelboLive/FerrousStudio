//! Help → Report a problem: a small dialog that says plainly that nothing is uploaded, writes the
//! existing [`crate::diagnostics`] bundle, reveals it in Explorer, and opens the issue tracker.
//!
//! There is no network code here. "Open GitHub issues" hands the URL to egui's opener, the same
//! thing the update check's toast uses, so the user's browser does the only network access.
//!
//! The dialog cannot build the bundle itself: [`diagnostics::Inputs`] borrows the app's live
//! settings, scenes and engine status, which only `app.rs` has. So it returns
//! [`ReportAction::SaveBundle`] and the app calls [`save_bundle`] once. Keeping the write in one
//! place is why the dialog never duplicates the diagnostics path.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, RichText};

use crate::diagnostics;
use crate::theme;

/// Where bug reports go. The dialog shows it as text as well, so it can be copied by hand when
/// the browser does not open.
pub const ISSUES_URL: &str = "https://github.com/KelboLive/FerrousStudio/issues";

/// What the dialog keeps between frames.
#[derive(Default)]
pub struct State {
    pub open: bool,
    /// The bundle written last time, so "Show in folder" has something to reveal.
    saved: Option<PathBuf>,
    /// Why the last save (or reveal) failed, if it did.
    error: Option<String>,
}

impl State {
    /// Opens the diagnostic report dialog.
    pub fn open(&mut self) {
        self.open = true;
        self.error = None;
    }

    /// Path of the last saved report bundle.
    pub fn saved_path(&self) -> Option<&Path> {
        self.saved.as_deref()
    }

    /// The app reports a successful [`save_bundle`] back here.
    pub fn set_saved(&mut self, path: PathBuf) {
        self.saved = Some(path);
        self.error = None;
    }

    /// And a failed one, so the dialog can say what went wrong.
    pub fn set_error(&mut self, message: impl Into<String>) {
        self.saved = None;
        self.error = Some(message.into());
    }
}

/// What the dialog wants the app to do after this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReportAction {
    None,
    /// Write the bundle: build [`diagnostics::Inputs`] from the live state, call [`save_bundle`],
    /// then pass the path to [`State::set_saved`] (or the error to [`State::set_error`]).
    SaveBundle,
}

/// Draws the dialog (if it is open) and returns what it asked for.
///
/// The `Ui` is only used for its context: the dialog is an ordinary floating window, as Settings
/// and Add Source are, so it can be called from a panel or a dock without another host area.
pub fn report_problem(ui: &mut egui::Ui, st: &mut State) -> ReportAction {
    show(ui.ctx(), st)
}

/// [`report_problem`] for call sites that only have a `Context`, the way most windows in `app.rs`
/// are drawn. The host area is empty apart from the window itself.
pub fn report_problem_window(ctx: &egui::Context, st: &mut State) -> ReportAction {
    if !st.open {
        return ReportAction::None;
    }
    egui::Area::new(egui::Id::new("ferrous-report-host"))
        .order(egui::Order::Middle)
        .show(ctx, |ui| report_problem(ui, st))
        .inner
}

fn show(ctx: &egui::Context, st: &mut State) -> ReportAction {
    if !st.open {
        return ReportAction::None;
    }
    let mut action = ReportAction::None;
    let mut open = st.open;
    // The window's own borrow of `open` lasts for the call, so Close/Esc set this instead.
    let mut close = false;
    // Cloned before the closure: it captures `st` mutably for the reveal error.
    let saved = st.saved_path().map(Path::to_path_buf);
    let error = st.error.clone();

    egui::Window::new("Report a problem")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(480.0)
        .show(ctx, |ui| {
            ui.set_max_width(480.0);

            ui.label(RichText::new("Nothing is uploaded.").strong().size(15.0));
            ui.label(
                "Ferrous Studio does not send anything anywhere. A diagnostics bundle is a zip \
                 written to this PC, and you decide whether to attach it to an issue.",
            );
            ui.add_space(theme::row_gap());
            ui.label(
                RichText::new(
                    "The zip holds the current and previous log, your settings with stream keys \
                     and passwords replaced by [redacted], your monitors, the encoder list, your \
                     scenes and up to five crash reports.",
                )
                .small()
                .color(theme::muted()),
            );
            ui.label(
                RichText::new(
                    "Open the zip before you share it: file paths and log lines can contain your \
                     Windows user name.",
                )
                .small()
                .color(theme::muted()),
            );

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Save diagnostics bundle…")
                    .on_hover_text(
                        "Writes the zip to the Ferrous Studio folder and selects it there.",
                    )
                    .clicked()
                {
                    action = ReportAction::SaveBundle;
                }
                let can_show = saved.is_some();
                if ui
                    .add_enabled(can_show, egui::Button::new("Show in folder"))
                    .on_hover_text("Opens the folder that holds the zip, with the zip selected.")
                    .on_disabled_hover_text("Save the bundle first.")
                    .clicked()
                {
                    if let Some(path) = &saved {
                        if let Err(e) = reveal_in_folder(path) {
                            st.error = Some(format!("Couldn't open the folder: {e}"));
                        }
                    }
                }
                if ui
                    .button("Open GitHub issues")
                    .on_hover_text(
                        "Opens github.com/KelboLive/FerrousStudio/issues in your browser.",
                    )
                    .clicked()
                {
                    // The same opener the update check's toast uses.
                    ui.ctx().open_url(egui::OpenUrl::new_tab(ISSUES_URL));
                }
            });

            ui.add_space(theme::row_gap());
            if let Some(e) = &error {
                ui.colored_label(theme::warn(), e);
            } else if let Some(path) = &saved {
                ui.label(
                    RichText::new(format!("Saved to {}", path.display()))
                        .small()
                        .color(theme::muted()),
                );
            } else {
                ui.label(
                    RichText::new("Save the bundle, then attach it to a new issue as a zip file.")
                        .small()
                        .color(theme::muted()),
                );
            }
            ui.label(
                RichText::new(ISSUES_URL)
                    .small()
                    .monospace()
                    .color(theme::faint()),
            );

            // Esc closes, unless a drop-down or menu is using it. The title bar's ✕ does too.
            if !egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                close = true;
            }
            ui.add_space(theme::SPACE_XS);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });

    if close {
        open = false;
    }
    st.open = open;
    action
}

/// The folder bundles are written to: `diagnostics/` inside the app's config folder.
pub fn bundle_dir() -> PathBuf {
    ferrous_core::paths::config_dir().join("diagnostics")
}

/// `ferrous-diagnostics-<stamp>.zip`, the same name the Help menu has always used.
pub fn bundle_name(stamp: u64) -> String {
    format!("ferrous-diagnostics-{stamp}.zip")
}

/// `dir/ferrous-diagnostics-<stamp>.zip`, with `-2`, `-3`… when that name is taken (a second save
/// in the same second must not overwrite the first).
pub fn bundle_path(dir: &Path, stamp: u64) -> PathBuf {
    let first = dir.join(bundle_name(stamp));
    if !first.exists() {
        return first;
    }
    (2u32..)
        .map(|n| dir.join(format!("ferrous-diagnostics-{stamp}-{n}.zip")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Writes the bundle into [`bundle_dir`] and returns the file. The one place the report path
/// touches [`diagnostics::save`].
pub fn save_bundle(inputs: &diagnostics::Inputs<'_>) -> anyhow::Result<PathBuf> {
    save_bundle_in(inputs, &bundle_dir())
}

/// [`save_bundle`] into `dir`; the seam tests use so they never write to the real config folder.
pub fn save_bundle_in(inputs: &diagnostics::Inputs<'_>, dir: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = bundle_path(dir, now_stamp());
    diagnostics::save(inputs, &path)?;
    Ok(path)
}

/// Seconds since the Unix epoch; bundled names have never been more precise than that.
fn now_stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Opens the folder that holds `path` with `path` selected, using the same shell command the app
/// already uses for "Open recordings folder".
pub fn reveal_in_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // `raw_arg` keeps Explorer's comma syntax intact for paths with spaces or commas.
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let dir = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrous-report-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn bundle_names_are_stamped_and_safe_on_windows() {
        let name = bundle_name(1_700_000_000);
        assert_eq!(name, "ferrous-diagnostics-1700000000.zip");
        for bad in [':', '/', '\\', '*', '?', '"', '<', '>', '|'] {
            assert!(!name.contains(bad), "{name} contains {bad}");
        }
        assert!(bundle_name(0).ends_with(".zip"));
    }

    #[test]
    fn a_taken_name_gets_a_suffix_instead_of_being_overwritten() {
        let dir = temp_dir("suffix");
        let first = bundle_path(&dir, 42);
        assert_eq!(first.file_name().unwrap(), "ferrous-diagnostics-42.zip");
        std::fs::write(&first, b"first").expect("write first");
        let second = bundle_path(&dir, 42);
        assert_eq!(second.file_name().unwrap(), "ferrous-diagnostics-42-2.zip");
        std::fs::write(&second, b"second").expect("write second");
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_bundle_comes_from_the_shared_diagnostics_writer() {
        // If report.rs ever grew its own zip code, these entries would drift from diagnostics.rs.
        let settings = ferrous_core::Settings::default();
        let inputs = diagnostics::Inputs {
            settings: &settings,
            probe: &crate::settings_ui::ProbeState::Running,
            monitors: &[],
            scenes: &[],
            renderer: "TEST-RENDERER",
            fps: 60.0,
            lagged_frames: 0,
            recording: false,
            recording_path: None,
            streaming: false,
            ffmpeg: Path::new("ffmpeg.exe"),
        };
        let dir = temp_dir("bundle");
        let path = save_bundle_in(&inputs, &dir).expect("write bundle");
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert!(path.exists());

        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&path).expect("open bundle")).expect("read");
        for entry in [
            "README.txt",
            "summary.txt",
            "settings.json",
            "encoders.txt",
            "scenes.txt",
        ] {
            assert!(archive.by_name(entry).is_ok(), "missing {entry}");
        }
        let mut summary = String::new();
        archive
            .by_name("summary.txt")
            .expect("summary")
            .read_to_string(&mut summary)
            .expect("read summary");
        assert!(summary.contains("TEST-RENDERER"));
        drop(archive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_save_replaces_the_previous_path() {
        let mut st = State::default();
        st.set_saved(PathBuf::from("a.zip"));
        assert_eq!(st.saved_path(), Some(Path::new("a.zip")));
        st.set_error("disk full");
        assert!(st.saved_path().is_none());
        assert_eq!(st.error.as_deref(), Some("disk full"));
    }
}
