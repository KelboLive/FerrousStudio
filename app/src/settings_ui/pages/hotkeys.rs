//! Settings UI hotkeys page: every action the app has, each with its keys.
//!
//! The list is made from what there is: the scenes, sources, channels and sound pads of this PC show
//! up by themselves ([`catalogue`]). Agents working on hotkeys UI should read this first.

use super::*;
use crate::icons::Icon;
use crate::kit;
use ferrous_core::HotkeyAction as H;

/// Where the keys of a row are kept.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::settings_ui) enum Slot {
    /// A hotkey that is there, by its place in the list.
    Bound(usize),
    /// An action without keys yet.
    Free(H),
    /// A Soundboard pad keeps its own.
    Pad(usize),
}

/// A part of the page.
struct Group {
    name: &'static str,
    look: (Icon, egui::Color32),
    rows: Vec<Slot>,
}

/// What the page was told about the app besides the settings.
pub(in crate::settings_ui) struct Places<'a> {
    pub scenes: &'a [(String, Vec<String>)],
    pub media: &'a [(String, String)],
    pub channels: &'a [String],
}

/// Every action there is, in groups. An action with two hotkeys has two rows; a hotkey for something
/// that is gone is in a group of its own, so it can be taken out.
fn catalogue(draft: &ferrous_core::Settings, places: &Places<'_>) -> Vec<Group> {
    use theme::hue;
    let channel = |f: fn(String) -> H| places.channels.iter().map(move |c| f(c.clone()));
    let mut scenes: Vec<H> = Vec::new();
    for (scene, _) in places.scenes {
        scenes.push(H::SwitchScene {
            scene: scene.clone(),
        });
    }
    scenes.extend([H::NextScene, H::PreviousScene]);
    let sources = places.scenes.iter().flat_map(|(scene, items)| {
        items.iter().map(|source| H::ToggleSourceVisibility {
            scene: scene.clone(),
            source: source.clone(),
        })
    });
    let media = places.media.iter().flat_map(|(scene, source)| {
        let (scene, source) = (scene.clone(), source.clone());
        [
            H::MediaPlayPause {
                scene: scene.clone(),
                source: source.clone(),
            },
            H::MediaRestart { scene, source },
        ]
    });
    let audio: Vec<H> = channel(|channel| H::ToggleMute { channel })
        .chain(channel(|channel| H::PushToTalk { channel }))
        .chain(channel(|channel| H::PushToMute { channel }))
        .chain(channel(|channel| H::VolumeUp { channel }))
        .chain(channel(|channel| H::VolumeDown { channel }))
        .collect();
    let all: [(&'static str, (Icon, egui::Color32), Vec<H>); 8] = [
        (
            "Recording and streaming",
            (Icon::Record, theme::rec()),
            vec![
                H::ToggleRecording,
                H::ToggleStreaming,
                H::AddMarker,
                H::ToggleReplayBuffer,
                H::SaveReplay,
                H::ToggleVirtualCamera,
            ],
        ),
        ("Scenes", (Icon::Scene, hue::green()), scenes),
        ("Audio", (Icon::Faders, hue::cyan()), audio),
        (
            "Show and hide sources",
            (Icon::Layers, hue::blue()),
            sources.collect(),
        ),
        ("Media", (Icon::Play, hue::pink()), media.collect()),
        (
            "Studio Mode and transitions",
            (Icon::Fade, hue::violet()),
            vec![H::ToggleStudioMode, H::Transition, H::UseCut, H::UseFade],
        ),
        (
            "Soundboard",
            (Icon::Music, hue::amber()),
            vec![H::StopAllSounds],
        ),
        (
            "Window",
            (Icon::Display, hue::teal()),
            vec![H::TogglePreview, H::OpenRecordings],
        ),
    ];
    let mut placed = vec![false; draft.hotkeys.len()];
    let mut groups: Vec<Group> = Vec::new();
    for (name, look, actions) in all {
        let mut rows: Vec<Slot> = Vec::new();
        let mut seen: Vec<H> = Vec::new();
        if name == "Soundboard" {
            rows.extend((0..draft.soundboard.pads.len()).map(Slot::Pad));
        }
        for action in actions {
            // Two sources of one name answer to one hotkey.
            if seen.contains(&action) {
                continue;
            }
            let before = rows.len();
            for (i, hk) in draft.hotkeys.iter().enumerate() {
                if hk.action == action && !hk.keys.trim().is_empty() {
                    placed[i] = true;
                    rows.push(Slot::Bound(i));
                }
            }
            if rows.len() == before {
                rows.push(Slot::Free(action.clone()));
            }
            seen.push(action);
        }
        if !rows.is_empty() {
            groups.push(Group { name, look, rows });
        }
    }
    let gone: Vec<Slot> = draft
        .hotkeys
        .iter()
        .enumerate()
        .filter(|(i, hk)| !placed[*i] && !hk.keys.trim().is_empty())
        .map(|(i, _)| Slot::Bound(i))
        .collect();
    if !gone.is_empty() {
        groups.push(Group {
            name: GONE,
            look: (Icon::Question, theme::warn()),
            rows: gone,
        });
    }
    groups
}

const GONE: &str = "For something that isn't there";

/// A row whose hotkey went away in this very frame.
fn nothing() -> (String, String, (Icon, egui::Color32)) {
    (String::new(), String::new(), (Icon::Dot, theme::muted()))
}

/// The keys of a row, what it does, and how that looks.
fn row_of(draft: &ferrous_core::Settings, slot: &Slot) -> (String, String, (Icon, egui::Color32)) {
    match slot {
        Slot::Bound(i) => match draft.hotkeys.get(*i) {
            Some(hk) => (
                hk.keys.clone(),
                action_name(&hk.action),
                action_look(&hk.action),
            ),
            None => nothing(),
        },
        Slot::Free(a) => (String::new(), action_name(a), action_look(a)),
        Slot::Pad(i) => match draft.soundboard.pads.get(*i) {
            Some(p) => (
                p.hotkey.clone(),
                format!("Play {}", p.name),
                (Icon::Speaker, theme::hue::amber()),
            ),
            None => nothing(),
        },
    }
}

/// Every chord in use and what it does, pads too: for "Also used by".
fn in_use(draft: &ferrous_core::Settings) -> Vec<(String, String)> {
    let hotkeys = draft
        .hotkeys
        .iter()
        .map(|h| (h.keys.as_str(), action_name(&h.action)));
    let pads = draft.soundboard.pads.iter();
    let pads = pads.map(|p| (p.hotkey.as_str(), format!("Play {}", p.name)));
    hotkeys
        .chain(pads)
        .filter(|(keys, _)| !keys.trim().is_empty())
        .map(|(keys, name)| (normalize_chord(keys), name))
        .collect()
}

/// Whether a row is found by what was typed: its name, its group, or its keys.
fn found(query: &str, group: &str, name: &str, keys: &str) -> bool {
    let q = query.trim().to_lowercase();
    let tight = |s: &str| s.to_lowercase().replace(' ', "");
    q.is_empty()
        || name.to_lowercase().contains(&q)
        || group.to_lowercase().contains(&q)
        || (!keys.is_empty() && tight(keys).contains(&tight(&q)))
}

/// A group's name, its icon and how many of it are set; a click opens or closes it.
fn group_head(ui: &mut egui::Ui, g: &Group, set: usize, open: bool) -> egui::Response {
    let (r, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::click());
    let p = ui.painter();
    let lit = theme::hover_fill().gamma_multiply(kit::lit(ui, &resp));
    p.rect_filled(
        r.expand2(egui::vec2(6.0, 0.0)),
        theme::radius_control(),
        lit,
    );
    if resp.has_focus() {
        p.rect_stroke(
            r.expand2(egui::vec2(6.0, 0.0)),
            theme::radius_control(),
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    let tile = egui::Rect::from_center_size(
        egui::pos2(r.left() + 14.0, r.center().y),
        egui::vec2(28.0, 28.0),
    );
    crate::icons::tile(p, tile, g.look.0, g.look.1);
    let c = egui::pos2(r.right() - 10.0, r.center().y);
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("open"), open, theme::fade_time());
    // Pointing right while closed, down while open.
    let turn = egui::emath::Rot2::from_angle(t * std::f32::consts::FRAC_PI_2);
    let arm = |x: f32, y: f32| c + turn * egui::vec2(x, y);
    p.add(egui::Shape::line(
        vec![arm(-2.0, -4.0), arm(2.0, 0.0), arm(-2.0, 4.0)],
        egui::Stroke::new(1.7, theme::muted()),
    ));
    let mut edge = r.right() - 30.0;
    if set > 0 {
        let text = format!("{set} set");
        let font = theme::font_ui(theme::TYPE_SECONDARY);
        let g = p.layout_no_wrap(text, font, theme::muted());
        edge -= g.size().x;
        p.galley(
            egui::pos2(edge, r.center().y - g.size().y / 2.0),
            g,
            theme::muted(),
        );
    }
    kit::one_line(
        p,
        egui::pos2(r.left() + 40.0, r.center().y),
        g.name,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        edge - r.left() - 52.0,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, g.name)
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl SettingsWindow {
    /// Whether the next key press is for a new hotkey.
    pub fn hears_keys(&self) -> bool {
        self.open && self.hotkey_capture.is_some()
    }

    /// Consumes the next key press while a hotkey row is in capture mode. The event is removed from
    /// egui's input so it cannot type into the dialog or trigger the Esc-to-close path.
    pub(in crate::settings_ui) fn process_hotkey_capture(&mut self, ui: &mut egui::Ui) {
        let Some(slot) = self.hotkey_capture.clone() else {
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
            if pressed.is_some() {
                // The letter of the same press must not land in the search box.
                let text = |e: &egui::Event| matches!(e, egui::Event::Text(_));
                input.events.retain(|e| !text(e));
            }
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        match set_keys(&mut self.draft, &slot, key, modifiers) {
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
        // The switch takes what it needs, the search what is left.
        let whole = egui::vec2(ui.available_width(), kit::FIELD_H);
        let from_right = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(whole, from_right, |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_M;
            kit::switch(ui, &mut self.hotkey_only_set, "Only the ones set");
            let size = egui::vec2(ui.available_width(), kit::FIELD_H);
            let down = egui::Layout::top_down(egui::Align::Min);
            ui.allocate_ui_with_layout(size, down, |ui| {
                let find = egui::TextEdit::singleline(&mut self.hotkey_find)
                    .prefix(Icon::Search.glyph().to_string())
                    .hint_text("Find an action or a key");
                kit::field(ui, find).accessible_name("Find a hotkey");
            });
        });
        ui.add_space(theme::row_gap());

        let places = Places {
            scenes: &self.scenes,
            media: &self.media,
            channels: &self.channels,
        };
        let groups = catalogue(&self.draft, &places);
        let used = in_use(&self.draft);
        let searching = !self.hotkey_find.trim().is_empty() || self.hotkey_only_set;
        let capture = self.hotkey_capture.clone();
        let mut listen: Option<Slot> = None;
        let mut clear: Option<Slot> = None;
        let mut any = false;
        for (n, g) in groups.iter().enumerate() {
            let rows: Vec<_> = g
                .rows
                .iter()
                .map(|slot| (slot, row_of(&self.draft, slot)))
                .collect();
            let set = rows.iter().filter(|(_, r)| !r.0.trim().is_empty()).count();
            let shown: Vec<_> = rows
                .into_iter()
                .filter(|(_, (keys, name, _))| {
                    (!self.hotkey_only_set || !keys.trim().is_empty())
                        && found(&self.hotkey_find, g.name, name, keys)
                })
                .collect();
            if shown.is_empty() {
                continue;
            }
            any = true;
            let id = ui.make_persistent_id(("hotkeys", g.name));
            // The first ones show what a row looks like; what needs attention is never closed.
            let first = n < 2 || g.name == GONE;
            let kept = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(first);
            let open = searching || kept;
            kit::card(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(-5.0);
                if group_head(ui, g, set, open).clicked() && !searching {
                    ui.data_mut(|d| d.insert_temp(id, !kept));
                }
                if open {
                    for (slot, (keys, name, look)) in &shown {
                        let listening = capture.as_ref() == Some(*slot);
                        let (what, ink) = self.about(slot, keys, name, &used, listening);
                        ui.push_id((g.name, name, slot_place(slot)), |ui| {
                            row_with(ui, Some(*look), "", name, &what, ink, None, |ui| {
                                // The cross keeps its place, so the keys line up down the page.
                                let side = egui::vec2(kit::FIELD_H, kit::FIELD_H);
                                let down = egui::Layout::top_down(egui::Align::Min);
                                ui.allocate_ui_with_layout(side, down, |ui| {
                                    ui.set_min_size(side);
                                    let tip = format!("Clear the keys of {name}");
                                    if !keys.trim().is_empty()
                                        && kit::icon_button(ui, Icon::Close, &tip).clicked()
                                    {
                                        clear = Some((*slot).clone());
                                    }
                                });
                                let words = match (listening, keys.trim().is_empty()) {
                                    (true, _) => "Press keys",
                                    (false, true) => "Set",
                                    (false, false) => "Change",
                                };
                                let button = egui::Button::new(words)
                                    .selected(listening)
                                    .min_size(egui::vec2(92.0, kit::FIELD_H));
                                let r = ui.add(button);
                                if r.accessible_name(format!("{words}: {name}")).clicked() {
                                    listen = Some((*slot).clone());
                                }
                                if !listening && !keys.trim().is_empty() {
                                    key_caps(ui, keys, ink == theme::warn());
                                }
                            });
                        });
                    }
                }
                ui.add_space(-5.0);
            });
            ui.add_space(theme::row_gap());
        }
        if !any {
            let text = if self.hotkey_find.trim().is_empty() {
                "Turn the switch off to see every action."
            } else {
                "Try another word, or a key like F9."
            };
            kit::empty(
                ui,
                Icon::Keyboard,
                theme::hue::amber(),
                "Nothing here",
                text,
                None,
            );
        }
        kit::note(
            ui,
            "They work while your game is in front, and the game gets the keys too. A game that runs as administrator needs Ferrous Studio to run as administrator as well.",
        );
        ui.add_space(theme::row_gap());
        if let Some(slot) = listen {
            // A second click stops listening.
            self.hotkey_capture = (capture.as_ref() != Some(&slot)).then_some(slot);
            self.hotkey_capture_error = None;
        }
        if let Some(slot) = clear {
            clear_keys(&mut self.draft, &slot);
            self.hotkey_capture = None;
        }
    }

    /// The one thing worth saying about a row, if anything is.
    fn about(
        &self,
        slot: &Slot,
        keys: &str,
        name: &str,
        used: &[(String, String)],
        listening: bool,
    ) -> (String, egui::Color32) {
        if listening {
            return match &self.hotkey_capture_error {
                Some(e) => (e.clone(), theme::warn()),
                None => (
                    "Press the keys you want. Esc cancels, Backspace clears".to_owned(),
                    theme::accent(),
                ),
            };
        }
        let action = match slot {
            Slot::Bound(i) => self.draft.hotkeys.get(*i).map(|h| &h.action),
            Slot::Free(a) => Some(a),
            Slot::Pad(_) => None,
        };
        if !keys.trim().is_empty() {
            if let Err(reason) = validate_chord(keys) {
                return (reason, theme::warn());
            }
            let chord = normalize_chord(keys);
            if let Some((_, other)) = used.iter().find(|(k, n)| *k == chord && n != name) {
                return (format!("Also does: {other}"), theme::warn());
            }
            if action.and_then(|a| hotkey_registered(&self.hotkey_status, a)) == Some(false) {
                return (
                    "Windows didn't accept this one. Another app may use it".to_owned(),
                    theme::warn(),
                );
            }
        }
        let what = match action {
            Some(H::PushToTalk { .. }) => "Silent until you hold the key",
            Some(H::PushToMute { .. }) => "Silent while you hold the key",
            _ => "",
        };
        (what.to_owned(), theme::muted())
    }
}

/// Tells apart the rows of one action.
fn slot_place(slot: &Slot) -> usize {
    match slot {
        Slot::Bound(i) | Slot::Pad(i) => i + 1,
        Slot::Free(_) => 0,
    }
}

/// Puts the pressed keys into the row at `slot`, which gets a hotkey if it had none.
pub(in crate::settings_ui) fn set_keys(
    draft: &mut ferrous_core::Settings,
    slot: &Slot,
    key: egui::Key,
    modifiers: egui::Modifiers,
) -> CaptureResult {
    let fresh = |keys: String, action: H| ferrous_core::Hotkey { keys, action };
    let result = match slot {
        Slot::Bound(i) => capture_into(&mut draft.hotkeys, *i, key, modifiers),
        Slot::Free(action) => {
            let mut one = [fresh(String::new(), action.clone())];
            let result = capture_into(&mut one, 0, key, modifiers);
            if let CaptureResult::Set(keys) = &result {
                // Older versions kept rows without keys.
                let same = |h: &&mut ferrous_core::Hotkey| h.action == *action;
                match draft.hotkeys.iter_mut().find(same) {
                    Some(h) => h.keys = keys.clone(),
                    None => draft.hotkeys.push(fresh(keys.clone(), action.clone())),
                }
            }
            result
        }
        Slot::Pad(i) => {
            let Some(pad) = draft.soundboard.pads.get_mut(*i) else {
                return CaptureResult::Cancelled;
            };
            let mut one = [fresh(pad.hotkey.clone(), H::StopAllSounds)];
            let result = capture_into(&mut one, 0, key, modifiers);
            if let CaptureResult::Set(keys) = &result {
                pad.hotkey = keys.clone();
            }
            result
        }
    };
    if result == CaptureResult::Cleared {
        clear_keys(draft, slot);
    }
    result
}

/// Takes the keys off the row at `slot`.
fn clear_keys(draft: &mut ferrous_core::Settings, slot: &Slot) {
    match slot {
        Slot::Bound(i) if *i < draft.hotkeys.len() => {
            draft.hotkeys.remove(*i);
        }
        Slot::Pad(i) => {
            if let Some(pad) = draft.soundboard.pads.get_mut(*i) {
                pad.hotkey.clear();
            }
        }
        _ => {}
    }
}

/// What a shortcut does, in full.
fn action_name(a: &H) -> String {
    match a {
        H::ToggleRecording => "Start or stop recording".into(),
        H::ToggleStreaming => "Start or stop streaming".into(),
        H::ToggleReplayBuffer => "Start or stop the replay buffer".into(),
        H::SaveReplay => "Save replay".into(),
        H::SwitchScene { scene } => format!("Switch to {scene}"),
        H::Transition => "Go live with the Studio Mode preview".into(),
        H::ToggleSourceVisibility { scene, source } => format!("{source} in {scene}"),
        H::ToggleMute { channel } => format!("Mute or unmute {channel}"),
        H::PlaySound { .. } => "Play a sound".into(),
        H::StopAllSounds => "Stop all sounds".into(),
        H::AddMarker => "Add a marker to the recording".into(),
        H::ToggleVirtualCamera => "Start or stop the virtual camera".into(),
        H::ToggleStudioMode => "Studio Mode on or off".into(),
        H::NextScene => "Next scene".into(),
        H::PreviousScene => "Previous scene".into(),
        H::PushToTalk { channel } => format!("Push to talk: {channel}"),
        H::PushToMute { channel } => format!("Push to mute: {channel}"),
        H::VolumeUp { channel } => format!("Turn {channel} up"),
        H::VolumeDown { channel } => format!("Turn {channel} down"),
        H::MediaPlayPause { scene, source } => format!("Play or pause {source} in {scene}"),
        H::MediaRestart { scene, source } => format!("Restart {source} in {scene}"),
        H::UseCut => "Change scenes with a cut".into(),
        H::UseFade => "Change scenes with a fade".into(),
        H::TogglePreview => "Preview on or off".into(),
        H::OpenRecordings => "Open the recordings folder".into(),
    }
}

fn action_look(a: &H) -> (Icon, egui::Color32) {
    use theme::hue;
    match a {
        H::ToggleRecording => (Icon::Record, theme::rec()),
        H::ToggleStreaming => (Icon::Broadcast, theme::live()),
        H::ToggleReplayBuffer => (Icon::Clock, hue::cyan()),
        H::SaveReplay => (Icon::Save, hue::green()),
        H::AddMarker => (Icon::Star, hue::amber()),
        H::ToggleVirtualCamera => (Icon::Webcam, hue::blue()),
        H::SwitchScene { .. } => (Icon::Scene, hue::green()),
        H::NextScene => (Icon::ArrowDown, hue::green()),
        H::PreviousScene => (Icon::ArrowUp, hue::green()),
        H::Transition | H::ToggleStudioMode => (Icon::Studio, hue::blue()),
        H::UseCut => (Icon::Cut, hue::pink()),
        H::UseFade => (Icon::Fade, hue::violet()),
        H::ToggleSourceVisibility { .. } => (Icon::Eye, hue::teal()),
        H::ToggleMute { .. } | H::PushToMute { .. } => (Icon::Speaker, hue::cyan()),
        H::PushToTalk { .. } => (Icon::Mic, hue::teal()),
        H::VolumeUp { .. } => (Icon::Plus, hue::cyan()),
        H::VolumeDown { .. } => (Icon::Minus, hue::cyan()),
        H::MediaPlayPause { .. } => (Icon::Play, hue::pink()),
        H::MediaRestart { .. } => (Icon::Media, hue::pink()),
        H::PlaySound { .. } | H::StopAllSounds => (Icon::Megaphone, hue::pink()),
        H::TogglePreview => (Icon::Display, hue::cyan()),
        H::OpenRecordings => (Icon::Folder, hue::amber()),
    }
}

/// The keys of a shortcut, each on its own cap.
fn key_caps(ui: &mut egui::Ui, keys: &str, bad: bool) {
    let caps: Vec<&str> = keys
        .split('+')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .collect();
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

/// Whether every hotkey is one that can work. One chord for two things is fine: it does both.
pub(in crate::settings_ui) fn hotkeys_valid(draft: &ferrous_core::Settings) -> bool {
    let pads = draft.soundboard.pads.iter().map(|p| &p.hotkey);
    let keys = draft.hotkeys.iter().map(|h| &h.keys);
    keys.chain(pads).all(|k| validate_chord(k).is_ok())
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

    fn places<'a>(
        scenes: &'a [(String, Vec<String>)],
        media: &'a [(String, String)],
        channels: &'a [String],
    ) -> Places<'a> {
        Places {
            scenes,
            media,
            channels,
        }
    }

    fn names(draft: &Settings, groups: &[Group]) -> Vec<String> {
        let rows = groups.iter().flat_map(|g| &g.rows);
        rows.map(|s| row_of(draft, s).1).collect()
    }

    /// The page lists what this PC has, without anything being added first.
    #[test]
    fn everything_there_is_has_a_row() {
        let scenes = [
            ("Game".to_owned(), vec!["Webcam".to_owned()]),
            (
                "Break".to_owned(),
                vec!["Clip".to_owned(), "Clip".to_owned()],
            ),
        ];
        let media = [("Break".to_owned(), "Clip".to_owned())];
        let channels = ["Mic/Aux".to_owned()];
        let mut draft = Settings::default();
        draft.soundboard.pads = vec![ferrous_core::SoundPad {
            name: "Airhorn".into(),
            ..Default::default()
        }];
        let groups = catalogue(&draft, &places(&scenes, &media, &channels));
        let names = names(&draft, &groups);
        for want in [
            "Start or stop recording",
            "Add a marker to the recording",
            "Switch to Game",
            "Switch to Break",
            "Webcam in Game",
            "Push to talk: Mic/Aux",
            "Play or pause Clip in Break",
            "Play Airhorn",
        ] {
            assert_eq!(names.iter().filter(|n| *n == want).count(), 1, "{want}");
        }
        assert_eq!(names.iter().filter(|n| *n == "Clip in Break").count(), 1);
        // Nothing the app can do is missing from the page, apart from sounds: pads have their own.
        for action in HotkeyAction::all() {
            let kind = std::mem::discriminant(&action);
            let listed = groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|s| matches!(s, Slot::Free(a) if std::mem::discriminant(a) == kind));
            assert!(listed, "{action:?}");
        }
    }

    #[test]
    fn hotkeys_from_before_keep_their_place_and_lost_ones_are_shown() {
        let scenes = [("Game".to_owned(), Vec::new())];
        let gone = HotkeyAction::SwitchScene {
            scene: "Old".into(),
        };
        let draft = Settings {
            hotkeys: vec![
                bound("F1", HotkeyAction::SaveReplay),
                bound("F2", HotkeyAction::SaveReplay),
                bound("", HotkeyAction::ToggleStreaming),
                bound("F3", gone),
            ],
            ..Settings::default()
        };
        let groups = catalogue(&draft, &places(&scenes, &[], &[]));
        let has = |g: &Group, s: Slot| g.rows.contains(&s);
        assert!(has(&groups[0], Slot::Bound(0)) && has(&groups[0], Slot::Bound(1)));
        assert!(has(&groups[0], Slot::Free(HotkeyAction::ToggleStreaming)));
        let last = groups.last().unwrap();
        assert_eq!(
            (last.name, last.rows.as_slice()),
            (GONE, &[Slot::Bound(3)][..])
        );
    }

    #[test]
    fn keys_go_to_the_row_they_were_pressed_for() {
        let mut draft = Settings::default();
        draft.hotkeys.clear();
        draft.soundboard.pads = vec![Default::default()];
        let none = egui::Modifiers::default();
        let marker = Slot::Free(HotkeyAction::AddMarker);
        set_keys(&mut draft, &marker, egui::Key::F10, none);
        assert_eq!(draft.hotkeys, [bound("F10", HotkeyAction::AddMarker)]);
        set_keys(&mut draft, &Slot::Pad(0), egui::Key::F10, none);
        assert_eq!(draft.soundboard.pads[0].hotkey, "F10");
        assert!(hotkeys_valid(&draft), "one key may do two things");
        assert_eq!(in_use(&draft).len(), 2);
        set_keys(&mut draft, &Slot::Bound(0), egui::Key::Backspace, none);
        set_keys(&mut draft, &Slot::Pad(0), egui::Key::Backspace, none);
        assert!(draft.hotkeys.is_empty() && draft.soundboard.pads[0].hotkey.is_empty());
        // Giving up leaves no empty hotkey behind.
        set_keys(&mut draft, &marker, egui::Key::Escape, none);
        assert!(draft.hotkeys.is_empty());
    }

    #[test]
    fn rows_are_found_by_word_and_by_key() {
        assert!(found(
            "record",
            "Recording and streaming",
            "Save replay",
            ""
        ));
        assert!(found(
            "webcam",
            "Show and hide sources",
            "Webcam in Game",
            ""
        ));
        assert!(found("ctrl + f9", "Audio", "Mute", "Ctrl+F9"));
        assert!(found("f9", "Audio", "Mute", "Ctrl+F9"));
        assert!(!found("f9", "Audio", "Mute", "F10"));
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
