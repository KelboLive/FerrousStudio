//! Typography for Ferrous Studio.
//!
//! egui's bundled face is thin and low-contrast, which is most of why the old UI
//! read as "bland". We register the Windows UI face (Segoe UI Variable on
//! Windows 11, the static Segoe UI otherwise) for text, its semibold cut for
//! headings, and Consolas for the tabular numerals the docks rely on.
//!
//! If a file cannot be read - a cut-down Windows image, or CI - the family falls
//! back to egui's own fonts, so the app always starts. Everything is one atlas
//! built once at start-up: no extra GPU passes and no per-frame cost.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

/// Family names registered here and used by `theme::font_*`.
pub const UI: &str = "ferrous-ui";
pub const DISPLAY: &str = "ferrous-display";
pub const MONO: &str = "ferrous-mono";

const REGULAR: &[&str] = &[
    // Windows 11's variable face first: it has the display optical sizes and the
    // weight axis. The static Windows 10 face is the fallback.
    r"C:\Windows\Fonts\SegUIVar.ttf",
    r"C:\Windows\Fonts\segoeui.ttf",
];
const SEMIBOLD: &[&str] = &[
    r"C:\Windows\Fonts\seguisb.ttf",
    r"C:\Windows\Fonts\segoeuib.ttf",
];
const MONOSPACE: &[&str] = &[
    r"C:\Windows\Fonts\consola.ttf",
    r"C:\Windows\Fonts\CascadiaMono.ttf",
    r"C:\Windows\Fonts\lucon.ttf",
];

/// Reads the first font file that exists, so a Windows 11-only file can fall
/// back to the Windows 10 one (and both to egui's bundled fonts).
fn read_first(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|path| std::fs::read(path).ok())
}

/// The app's font families, with every face available on this machine.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let monospace = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // Text: the system UI face first, egui's fonts (and its emoji faces) after,
    // so 🎁 and friends keep working.
    let ui = match read_first(REGULAR) {
        Some(bytes) => {
            fonts.font_data.insert(
                "ferrous-segoe".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            let mut list = vec!["ferrous-segoe".to_owned()];
            list.extend(proportional.iter().cloned());
            fonts
                .families
                .insert(FontFamily::Proportional, list.clone());
            list
        }
        None => proportional.clone(),
    };
    fonts
        .families
        .insert(FontFamily::Name(UI.into()), ui.clone());

    // Headings: the semibold cut, falling back to the regular text face.
    let display = match read_first(SEMIBOLD) {
        Some(bytes) => {
            fonts.font_data.insert(
                "ferrous-segoe-semibold".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            let mut list = vec!["ferrous-segoe-semibold".to_owned()];
            list.extend(ui.iter().cloned());
            list
        }
        None => ui,
    };
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), display);

    // Numbers: a monospace face makes fps, ms and dB columns line up.
    let mono = match read_first(MONOSPACE) {
        Some(bytes) => {
            fonts.font_data.insert(
                "ferrous-mono".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            let mut list = vec!["ferrous-mono".to_owned()];
            list.extend(monospace.iter().cloned());
            fonts.families.insert(FontFamily::Monospace, list.clone());
            list
        }
        None => monospace,
    };
    fonts.families.insert(FontFamily::Name(MONO.into()), mono);
    fonts
}

static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Installs the fonts once per process. Later calls are free.
pub fn install(ctx: &egui::Context) {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    ctx.set_fonts(definitions());
}

/// A family registered by [`definitions`].
pub fn family(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

/// A [`egui::FontId`] in one of the registered families.
pub fn font(size: f32, name: &str) -> egui::FontId {
    egui::FontId::new(size, family(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_points_at_a_known_font() {
        let fonts = definitions();
        for (family, names) in &fonts.families {
            assert!(!names.is_empty(), "{family:?} has no fonts");
            for name in names {
                assert!(
                    fonts.font_data.contains_key(name),
                    "{family:?} refers to missing font {name:?}"
                );
            }
        }
        for name in [UI, DISPLAY, MONO] {
            assert!(
                fonts.families.contains_key(&family(name)),
                "{name} was not registered"
            );
        }
        // Proportional must still lead with a real font, whatever the platform.
        assert!(fonts
            .families
            .get(&FontFamily::Proportional)
            .is_some_and(|f| !f.is_empty()));
    }
}
