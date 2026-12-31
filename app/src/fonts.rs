//! Typography for Ferrous Studio.
//!
//! The text face is Geist (regular and semibold, with one-width digits) and the icons are Phosphor,
//! both bundled so the app looks the same on every PC. Windows' Segoe UI stands behind them for the
//! scripts they do not cover, and egui's own faces behind that, so the app always starts. Everything
//! is one atlas built once at start-up: no extra GPU passes and no per-frame cost.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

/// Family names registered here and used by `theme::font_*`.
pub const UI: &str = "ferrous-ui";
/// Display font family name.
pub const DISPLAY: &str = "ferrous-display";
/// Large numbers only: it holds the digits and what a number is written with.
pub const NUMBERS: &str = "ferrous-numbers";
/// Monospace font family name.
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

/// The interface's own faces, so the app looks the same on every PC. Built by
/// `tools/build_ui_fonts.py`; the licences are beside the files.
const UI_REGULAR: &[u8] = include_bytes!("../assets/fonts/FerrousUI-Regular.ttf");
const UI_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/FerrousUI-SemiBold.ttf");
const UI_BOLD: &[u8] = include_bytes!("../assets/fonts/FerrousUI-Bold.ttf");
const ICONS: &[u8] = include_bytes!("../assets/fonts/FerrousIcons.ttf");

/// The app's font families, with every face available on this machine.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let family_of = |fonts: &FontDefinitions, family: &FontFamily| {
        fonts.families.get(family).cloned().unwrap_or_default()
    };
    let proportional = family_of(&fonts, &FontFamily::Proportional);
    let monospace = family_of(&fonts, &FontFamily::Monospace);
    for (name, bytes) in [
        ("ferrous-regular", UI_REGULAR),
        ("ferrous-semibold", UI_SEMIBOLD),
        ("ferrous-bold", UI_BOLD),
        ("ferrous-icons", ICONS),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // Windows' own face behind ours: it has the scripts ours does not (a viewer's name, a file
    // name, a window title can be in any language). egui's faces come last.
    let mut fallback = |name: &str, paths: &[&str]| -> Vec<String> {
        read_first(paths)
            .map(|bytes| {
                fonts
                    .font_data
                    .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
                name.to_owned()
            })
            .into_iter()
            .collect()
    };
    let system = fallback("ferrous-segoe", REGULAR);
    let system_semibold = fallback("ferrous-segoe-semibold", SEMIBOLD);
    let system_mono = fallback("ferrous-mono", MONOSPACE);

    // The icon face is first everywhere: it only answers for its own symbols, so letters fall
    // through to the text face, while a symbol inside a label is drawn in the app's icon set.
    let stack = |lists: &[&[String]]| -> Vec<String> {
        let mut out = vec!["ferrous-icons".to_owned()];
        for list in lists {
            for name in *list {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
        out
    };
    let regular = ["ferrous-regular".to_owned()];
    let semibold = ["ferrous-semibold".to_owned()];
    let bold = ["ferrous-bold".to_owned()];
    let ui = stack(&[&regular, &system, &proportional]);
    let display = stack(&[&semibold, &system_semibold, &system, &proportional]);
    let code = stack(&[&system_mono, &monospace]);
    // Readouts use the text face too: its digits are all one width, so columns still line up.
    let numbers = ui.clone();
    let heavy = stack(&[&bold, &semibold, &system_semibold]);
    fonts
        .families
        .insert(FontFamily::Name(NUMBERS.into()), heavy);
    fonts.families.insert(FontFamily::Proportional, ui.clone());
    fonts.families.insert(FontFamily::Monospace, code);
    fonts.families.insert(FontFamily::Name(UI.into()), ui);
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), display);
    fonts
        .families
        .insert(FontFamily::Name(MONO.into()), numbers);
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
