//! Settings UI hotkeys page: keyboard shortcut configuration.
//!
//! This file implements the hotkeys settings page: listing shortcuts,
//! editing them, and conflict detection. Agents working on hotkeys UI
//! should read this first.

use super::*;
use crate::icons::Icon;
use crate::kit;

impl SettingsWindow {
    /// Consumes the next key press while a hotkey row is in capture mode. The event is removed from
    /// egui's input so it cannot type into the dialog or trigger the Esc-to-close path.
    pub(in crate::settings_ui) fn process_hotkey_capture(&mut self, ui: &mut egui::Ui) {
        let Some(row) = self.hotkey_capture else {
            return;
        };
        let mut pressed = None;
        ui.input_mut(|input| {
            let mut index = 0;
            while index < input.events.len() {
                let is_key = matches!(
                    &input.events[index],
                    egui::Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                );
                if is_key {
                    if let egui::Event::Key { key, modifiers, .. } = input.events.remove(index) {
                        pressed = Some((key, modifiers));
                    }
                    break;
                }
                index += 1;
            }
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        match capture_into(&mut self.draft.hotkeys, row, key, modifiers) {
            CaptureResult::Set(_) | CaptureResult::Cleared | CaptureResult::Cancelled => {
                self.hotkey_capture = None;
                self.hotkey_capture_error = None;
            }
            CaptureResult::PendingModifier => {
                self.hotkey_capture_error =
                    Some("Ctrl, Shift and Alt are modifiers; press a key as well.".into());
            }
            CaptureResult::Refused(reason) => {
                self.hotkey_capture_error = Some(reason);
            }
        }
    }

    pub(in crate::settings_ui) fn hotkeys_tab(&mut self, ui: &mut egui::Ui) {
        let issues = hotkey_issues(&self.draft.hotkeys);
        let capture = self.hotkey_capture;
        let mut rebind: Option<usize> = None;
        let mut remove: Option<usize> = None;
        kit::note(ui, "They work even while your game is in front.");
        ui.add_space(8.0);
        if !self.draft.hotkeys.is_empty() {
            card(ui, |ui| {
                for (i, hk) in self.draft.hotkeys.iter_mut().enumerate() {
                    let capturing = capture == Some(i);
                    let registered = hotkey_registered(&self.hotkey_status, &hk.action);
                    // The one thing worth saying about this shortcut, if anything is.
                    let (what, ink) = if capturing {
                        match &self.hotkey_capture_error {
                            Some(e) => (e.clone(), theme::warn()),
                            None => (
                                "Press the keys you want. Esc cancels, Backspace clears".to_owned(),
                                theme::accent(),
                            ),
                        }
                    } else if let Some(issue) = issues[i].first() {
                        (issue.clone(), theme::warn())
                    } else if registered == Some(false) && !hk.keys.trim().is_empty() {
                        (
                            "Windows didn't accept this one. Another app may use it".to_owned(),
                            theme::warn(),
                        )
                    } else {
                        (String::new(), theme::muted())
                    };
                    let name = action_name(&hk.action);
                    let look = action_look(&hk.action);
                    ui.push_id(i, |ui| {
                        row_with(ui, Some(look), "", &name, &what, ink, None, |ui| {
                            if kit::icon_button(
                                ui,
                                Icon::Trash,
                                &format!("Remove hotkey {}", i + 1),
                            )
                            .clicked()
                            {
                                remove = Some(i);
                            }
                            egui::Popup::menu(&kit::icon_button(
                                ui,
                                Icon::Pencil,
                                &format!("Hotkey {} action", i + 1),
                            ))
                            .show(|ui| action_menu(ui, &mut hk.action, &self.scenes));
                            let words = if capturing { "Listening" } else { "Change" };
                            let r = ui.add(
                                egui::Button::new(words)
                                    .selected(capturing)
                                    .min_size(egui::vec2(84.0, kit::FIELD_H)),
                            );
                            if r.accessible_name(format!("Rebind {}", hk.action.label()))
                                .clicked()
                            {
                                rebind = Some(i);
                            }
                            if !capturing {
                                key_caps(ui, &hk.keys, !issues[i].is_empty());
                            }
                        });
                    });
                }
            });
        }
        if let Some(i) = rebind {
            // A second click stops listening.
            self.hotkey_capture = if capture == Some(i) { None } else { Some(i) };
            self.hotkey_capture_error = None;
        }
        if let Some(i) = remove {
            self.draft.hotkeys.remove(i);
            self.hotkey_capture = None;
        }
        ui.add_space(theme::row_gap());
        ui.scope(|ui| {
            ui.set_max_width(200.0);
            if kit::primary(ui, Some(Icon::Plus), "Add a hotkey").clicked() {
                self.draft.hotkeys.push(ferrous_core::Hotkey {
                    keys: String::new(),
                    action: ferrous_core::HotkeyAction::ToggleRecording,
                });
                self.hotkey_capture = Some(self.draft.hotkeys.len() - 1);
            }
        });
        ui.add_space(8.0);
        kit::note(
            ui,
            "While Ferrous Studio is hidden in the tray, a hotkey may not work.",
        );
    }
}

/// What a shortcut does, in full.
fn action_name(a: &ferrous_core::HotkeyAction) -> String {
    use ferrous_core::HotkeyAction as H;
    let or = |s: &str| {
        if s.trim().is_empty() {
            "(choose one)".to_owned()
        } else {
            s.to_owned()
        }
    };
    match a {
        H::ToggleRecording => "Start or stop recording".into(),
        H::ToggleStreaming => "Start or stop streaming".into(),
        H::ToggleReplayBuffer => "Start or stop the replay buffer".into(),
        H::SaveReplay => "Save replay".into(),
        H::SwitchScene { scene } => format!("Switch to {}", or(scene)),
        H::Transition => "Studio Mode: go live with the preview".into(),
        H::ToggleSourceVisibility { scene, source } => {
            format!("Show or hide {} in {}", or(source), or(scene))
        }
        H::ToggleMute { channel } => format!("Mute {}", or(channel)),
        H::PlaySound { .. } => "Play a sound".into(),
        H::StopAllSounds => "Stop all sounds".into(),
        H::AddMarker => "Add a recording marker".into(),
    }
}

fn action_look(a: &ferrous_core::HotkeyAction) -> (Icon, egui::Color32) {
    use ferrous_core::HotkeyAction as H;
    use theme::hue;
    match a {
        H::ToggleRecording => (Icon::Record, theme::rec()),
        H::ToggleStreaming => (Icon::Broadcast, theme::live()),
        H::ToggleReplayBuffer | H::SaveReplay => (Icon::Save, hue::amber()),
        H::SwitchScene { .. } => (Icon::Scene, hue::violet()),
        H::Transition => (Icon::Fade, hue::blue()),
        H::ToggleSourceVisibility { .. } => (Icon::Eye, hue::teal()),
        H::ToggleMute { .. } => (Icon::Mic, hue::cyan()),
        H::PlaySound { .. } | H::StopAllSounds => (Icon::Megaphone, hue::pink()),
        H::AddMarker => (Icon::Star, hue::amber()),
    }
}

/// Picks what a shortcut does, and which scene, source or channel it does it to.
fn action_menu(
    ui: &mut egui::Ui,
    action: &mut ferrous_core::HotkeyAction,
    scenes: &[(String, Vec<String>)],
) {
    use ferrous_core::HotkeyAction as H;
    ui.set_min_width(220.0);
    for a in H::all() {
        match a {
            H::SwitchScene { .. } => {
                ui.menu_button("Switch to a scene", |ui| {
                    for (scene, _) in scenes {
                        if ui.button(scene).clicked() {
                            *action = H::SwitchScene {
                                scene: scene.clone(),
                            };
                        }
                    }
                });
            }
            H::ToggleSourceVisibility { .. } => {
                ui.menu_button("Show or hide a source", |ui| {
                    for (scene, items) in scenes {
                        ui.menu_button(scene, |ui| {
                            for source in items {
                                if ui.button(source).clicked() {
                                    *action = H::ToggleSourceVisibility {
                                        scene: scene.clone(),
                                        source: source.clone(),
                                    };
                                }
                            }
                        });
                    }
                });
            }
            H::ToggleMute { channel } => {
                let now = match action {
                    H::ToggleMute { channel } => channel.clone(),
                    _ => channel,
                };
                let mut typed = now.clone();
                ui.horizontal(|ui| {
                    ui.label("Mute");
                    ui.add(
                        egui::TextEdit::singleline(&mut typed)
                            .hint_text("Mic/Aux")
                            .desired_width(140.0),
                    )
                    .accessible_name("Hotkey mixer channel");
                    let on = matches!(action, H::ToggleMute { .. });
                    if (ui.button("Set").clicked() && !on) || (on && typed != now) {
                        *action = H::ToggleMute {
                            channel: typed.clone(),
                        };
                    }
                });
            }
            a => {
                let same = std::mem::discriminant(&a) == std::mem::discriminant(action);
                if ui.selectable_label(same, action_name(&a)).clicked() {
                    *action = a;
                    ui.close();
                }
            }
        }
    }
}

/// The keys of a shortcut, each on its own cap.
fn key_caps(ui: &mut egui::Ui, keys: &str, bad: bool) {
    let caps: Vec<&str> = keys
        .split('+')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .collect();
    if caps.is_empty() {
        ui.label(
            RichText::new("Not set")
                .font(theme::font_ui(theme::TYPE_SECONDARY))
                .color(theme::muted()),
        );
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for cap in caps.iter().rev() {
            let g = ui.painter().layout_no_wrap(
                (*cap).to_owned(),
                theme::font_display(theme::TYPE_SECONDARY),
                theme::text(),
            );
            let size = egui::vec2((g.size().x + 20.0).max(32.0), 28.0);
            let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let p = ui.painter();
            let edge = if bad {
                theme::warn()
            } else {
                theme::line_soft()
            };
            p.rect_filled(r.translate(egui::vec2(0.0, 1.5)), 7.0, edge);
            p.rect_filled(r, 7.0, theme::well());
            p.rect_stroke(
                r,
                7.0,
                egui::Stroke::new(1.0, edge),
                egui::StrokeKind::Inside,
            );
            p.galley(r.center() - g.size() / 2.0, g, theme::text());
        }
    });
}

/// What a key press in the Hotkeys tab's capture mode produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::settings_ui) enum CaptureResult {
    Set(String),
    Cleared,
    Cancelled,
    /// A modifier alone; keep capturing (Ctrl/Shift/Alt).
    PendingModifier,
    Refused(String),
}

/// Chords Windows (or this app's own window) takes before Ferrous ever sees them. Deliberately
/// small: inventing a long list would refuse working combinations. Alt+F4 is also this app's quit
/// (the window close), which is why it is here even without a separate Quit action.
pub(in crate::settings_ui) const RESERVED_HOTKEYS: &[(&str, &str)] = &[
    (
        "Alt+F4",
        "it closes the window, which is how Windows quits Ferrous Studio",
    ),
    ("Alt+Tab", "Windows uses it to switch windows"),
    (
        "Ctrl+Alt+Del",
        "Windows reserves it for the secure screen and never passes it to apps",
    ),
    ("Win+L", "Windows uses it to lock the PC"),
];

pub(in crate::settings_ui) fn is_modifier_token(token: &str) -> bool {
    matches!(
        token.trim().to_ascii_lowercase().as_str(),
        "ctrl"
            | "control"
            | "shift"
            | "alt"
            | "option"
            | "win"
            | "super"
            | "meta"
            | "cmd"
            | "command"
    )
}

pub(in crate::settings_ui) fn normalize_chord(keys: &str) -> String {
    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key = String::new();
    for token in keys.split('+').map(str::trim).filter(|t| !t.is_empty()) {
        let lower = token.to_ascii_lowercase();
        let modifier = match lower.as_str() {
            "ctrl" | "control" => Some("ctrl"),
            "shift" => Some("shift"),
            "alt" | "option" => Some("alt"),
            "win" | "super" | "meta" | "cmd" | "command" => Some("win"),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        } else {
            key = canonical_key(&lower);
        }
    }
    let rank = |modifier: &str| match modifier {
        "ctrl" => 0,
        "alt" => 1,
        "shift" => 2,
        _ => 3,
    };
    modifiers.sort_by_key(|modifier| rank(modifier));
    match (modifiers.is_empty(), key.is_empty()) {
        (true, _) => key,
        (false, true) => modifiers.join("+"),
        (false, false) => format!("{}+{key}", modifiers.join("+")),
    }
}

pub(in crate::settings_ui) fn canonical_key(lower: &str) -> String {
    match lower {
        "del" | "delete" => "delete".into(),
        "esc" | "escape" => "escape".into(),
        "return" => "enter".into(),
        "arrowup" => "up".into(),
        "arrowdown" => "down".into(),
        "arrowleft" => "left".into(),
        "arrowright" => "right".into(),
        "pgup" => "pageup".into(),
        "pgdn" => "pagedown".into(),
        other => other.to_string(),
    }
}

/// A chord that can be stored and registered, or the reason it cannot. Empty is "unbound" and
/// valid. Only modifiers, the reserved list, and anything `hotkeys::parse` rejects are refused.
pub(in crate::settings_ui) fn validate_chord(keys: &str) -> Result<(), String> {
    let trimmed = keys.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let tokens: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if tokens.iter().any(|token| token.is_empty()) {
        return Err("That combination is incomplete; use e.g. Ctrl+Shift+R or F9.".into());
    }
    if tokens.iter().all(|token| is_modifier_token(token)) {
        return Err(
            "A hotkey needs a key: Ctrl, Shift, Alt and Win are modifiers on their own.".into(),
        );
    }
    let normalized = normalize_chord(trimmed);
    for (reserved, reason) in RESERVED_HOTKEYS {
        if normalize_chord(reserved) == normalized {
            return Err(format!("{reserved} is reserved: {reason}."));
        }
    }
    crate::hotkeys::parse(trimmed)
        .map(|_| ())
        .map_err(|error| format!("That combination isn't recognised: {error}"))
}

/// The chord captured from an egui key press. Modifiers are taken from the event, so the operator
/// holds Ctrl/Shift/Alt and presses the key exactly as with any Windows shortcut.
pub(in crate::settings_ui) fn capture_into(
    bindings: &mut [ferrous_core::Hotkey],
    row: usize,
    key: egui::Key,
    modifiers: egui::Modifiers,
) -> CaptureResult {
    let Some(binding) = bindings.get_mut(row) else {
        return CaptureResult::Cancelled;
    };
    if key == egui::Key::Escape {
        return CaptureResult::Cancelled;
    }
    if matches!(key, egui::Key::Backspace | egui::Key::Delete) {
        binding.keys.clear();
        return CaptureResult::Cleared;
    }
    if matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
    ) {
        return CaptureResult::PendingModifier;
    }
    if matches!(key, egui::Key::SuperLeft | egui::Key::SuperRight) {
        return CaptureResult::Refused(
            "The Windows key isn't captured as a hotkey modifier here; Windows reserves most Win \
             chords."
                .into(),
        );
    }
    let Some(token) = key_token(key) else {
        return CaptureResult::Refused(
            "That key can't be used as a hotkey; press a letter, number, function or navigation \
             key."
                .into(),
        );
    };
    let mut parts = Vec::new();
    if modifiers.ctrl {
        parts.push("Ctrl");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.mac_cmd {
        parts.push("Super");
    }
    parts.push(token);
    let chord = parts.join("+");
    match validate_chord(&chord) {
        Ok(()) => {
            binding.keys = chord.clone();
            CaptureResult::Set(chord)
        }
        Err(reason) => CaptureResult::Refused(reason),
    }
}

/// egui key names to the tokens `crate::hotkeys::parse` and the formatter understand. Letters,
/// digits and F-keys already match; the punctuation that has a different name is mapped here.
pub(in crate::settings_ui) fn key_token(key: egui::Key) -> Option<&'static str> {
    let name = key.name();
    Some(match name {
        "Equals" | "Plus" => "Equal",
        "OpenBracket" | "OpenCurlyBracket" => "BracketLeft",
        "CloseBracket" | "CloseCurlyBracket" => "BracketRight",
        "Backtick" => "Backquote",
        "Colon" => "Semicolon",
        "Questionmark" => "Slash",
        "Exclamationmark" => "1",
        "Pipe" => "Backslash",
        "Escape" | "Copy" | "Cut" | "Paste" => return None,
        other => other,
    })
}

/// Per-row problems, parallel to `bindings`: reserved/invalid bindings and duplicate chords. An
/// empty `String` (unbound) is fine; a duplicate names the other row's action on both rows.
pub(in crate::settings_ui) fn hotkey_issues(bindings: &[ferrous_core::Hotkey]) -> Vec<Vec<String>> {
    let mut issues = vec![Vec::new(); bindings.len()];
    for (index, binding) in bindings.iter().enumerate() {
        if let Err(reason) = validate_chord(&binding.keys) {
            issues[index].push(reason);
        }
    }
    for index in 0..bindings.len() {
        if bindings[index].keys.trim().is_empty() {
            continue;
        }
        let normalized = normalize_chord(&bindings[index].keys);
        let mut others: Vec<&'static str> = Vec::new();
        for (other_index, other) in bindings.iter().enumerate() {
            if other_index == index || other.keys.trim().is_empty() {
                continue;
            }
            if normalize_chord(&other.keys) == normalized {
                let label = other.action.label();
                if !others.contains(&label) {
                    others.push(label);
                }
            }
        }
        for label in others {
            issues[index].push(format!("Also used by {label}"));
        }
    }
    issues
}

/// `Some(true|false)` once the app reports registration, `None` while it has not (the tab says so).
pub(in crate::settings_ui) fn hotkey_registered(
    status: &[(ferrous_core::HotkeyAction, bool)],
    action: &ferrous_core::HotkeyAction,
) -> Option<bool> {
    status
        .iter()
        .find(|(candidate, _)| candidate == action)
        .map(|(_, registered)| *registered)
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};
    use ferrous_core::{Hotkey, HotkeyAction, Settings};

    fn bound(keys: &str, action: HotkeyAction) -> Hotkey {
        Hotkey {
            keys: keys.into(),
            action,
        }
    }

    #[test]
    fn capture_sets_the_chord_keeps_the_action_and_formats_keycaps() {
        let mut bindings = vec![bound("F10", HotkeyAction::ToggleRecording)];
        let result = capture_into(
            &mut bindings,
            0,
            egui::Key::F9,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(result, CaptureResult::Set("Ctrl+F9".into()));
        assert_eq!(bindings[0].keys, "Ctrl+F9");
        assert_eq!(bindings[0].action, HotkeyAction::ToggleRecording);
        assert!(crate::hotkeys::parse(&bindings[0].keys).is_ok());

        let value = crate::settings_diff::hotkey_value(&bindings[0].keys);
        assert_eq!(value.text, "Ctrl + F9");
        assert_eq!(value.keys, Some(vec!["Ctrl".to_string(), "F9".to_string()]));
    }

    #[test]
    fn duplicate_chords_name_the_other_action_on_both_rows() {
        let bindings = vec![
            bound("Ctrl+Shift+F9", HotkeyAction::ToggleRecording),
            // Case- and modifier-order-insensitive.
            bound("shift+ctrl+f9", HotkeyAction::ToggleStreaming),
        ];
        let issues = hotkey_issues(&bindings);
        assert_eq!(issues.len(), 2);
        assert!(issues[0]
            .iter()
            .any(|issue| issue == "Also used by Start/Stop Streaming"));
        assert!(issues[1]
            .iter()
            .any(|issue| issue == "Also used by Start/Stop Recording"));

        let unique = vec![
            bound("F9", HotkeyAction::ToggleRecording),
            bound("F10", HotkeyAction::ToggleStreaming),
        ];
        assert!(hotkey_issues(&unique)
            .iter()
            .all(|issues| issues.is_empty()));
    }

    #[test]
    fn the_reserved_list_is_refused_with_its_reason() {
        let cases = [
            ("Alt+F4", "quit"),
            ("Alt+Tab", "switch windows"),
            ("Ctrl+Alt+Del", "secure screen"),
            ("Win+L", "lock the PC"),
            ("Super+L", "lock the PC"),
        ];
        for (chord, reason) in cases {
            let error = validate_chord(chord).unwrap_err();
            assert!(error.contains(reason), "{chord}: {error}");
        }
        // F4 alone is not reserved by this list.
        assert!(validate_chord("F4").is_ok());
    }

    #[test]
    fn a_modifier_only_binding_is_refused() {
        for chord in ["Ctrl", "Ctrl+Shift", "Alt", "Win", "Super"] {
            let error = validate_chord(chord).unwrap_err();
            assert!(error.contains("modifier"), "{chord}: {error}");
        }
        let mut bindings = vec![bound("F9", HotkeyAction::ToggleRecording)];
        let result = capture_into(
            &mut bindings,
            0,
            egui::Key::ControlLeft,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(result, CaptureResult::PendingModifier);
        assert_eq!(bindings[0].keys, "F9");
    }

    #[test]
    fn backspace_clears_and_escape_cancels() {
        let mut bindings = vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)];
        assert_eq!(
            capture_into(
                &mut bindings,
                0,
                egui::Key::Backspace,
                egui::Modifiers::default()
            ),
            CaptureResult::Cleared
        );
        assert!(bindings[0].keys.is_empty());

        let mut bindings = vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)];
        let before = bindings[0].clone();
        assert_eq!(
            capture_into(
                &mut bindings,
                0,
                egui::Key::Escape,
                egui::Modifiers::default()
            ),
            CaptureResult::Cancelled
        );
        assert_eq!(bindings[0], before);
    }

    #[test]
    fn a_valid_rebind_is_one_pending_row_labelled_by_action() {
        let base = Settings {
            hotkeys: vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)],
            ..Settings::default()
        };
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();

        assert_eq!(
            capture_into(
                &mut draft.hotkeys,
                0,
                egui::Key::F9,
                egui::Modifiers::default()
            ),
            CaptureResult::Set("F9".into())
        );

        let changes = diff(&snapshot, &draft);
        assert_eq!(changes.len(), 1, "only the binding may change");
        let change = &changes[0];
        assert_eq!(change.key_path, "hotkeys.0.keys");
        assert_eq!(change.section, crate::settings_diff::Section::Hotkeys);
        assert_eq!(change.label, "Start/Stop Recording");
        assert_eq!(change.before.text, "Ctrl + F9");
        assert_eq!(change.after.text, "F9");
        assert_eq!(
            format!(
                "{} · {} · {} → {}",
                change.section.label(),
                change.label,
                change.before,
                change.after
            ),
            "Hotkeys · Start/Stop Recording · Ctrl + F9 → F9"
        );
        assert_eq!(draft.hotkeys[0].action, HotkeyAction::ToggleRecording);
        assert_eq!(crate::settings_diff::summary(&changes).total, 1);
    }

    #[test]
    fn registration_state_is_only_claimed_when_reported() {
        let status = vec![(HotkeyAction::ToggleRecording, true)];
        assert_eq!(
            hotkey_registered(&status, &HotkeyAction::ToggleRecording),
            Some(true)
        );
        assert_eq!(
            hotkey_registered(&status, &HotkeyAction::ToggleStreaming),
            None
        );
        assert_eq!(hotkey_registered(&[], &HotkeyAction::ToggleRecording), None);
    }
}
