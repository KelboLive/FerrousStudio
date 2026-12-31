//! Audio mixer state and controls.
//!
//! This module handles audio mixer state and controls.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

/// The shortest a vertical mixer strip card may be: `mixer::strip` shrinks its rack to whatever
/// height it is given, and below this the rows start to collide. A card must never be *taller* than
/// the dock body it is drawn in, or the dock clips its bottom (the readout) first.
pub(super) const MIXER_STRIP_MIN_H: f32 = 124.0;

/// How a row of vertical mixer strips divides `available`: the width of one card.
///
/// Every card gets an equal share of what the headers and gaps leave, within
/// `mixer::STRIP_MIN_W`..`STRIP_MAX_W`. The row starts at the left, under the dock's title. A dock
/// too narrow for the floor returns the floor, and the horizontal scroll bar takes over.
///
/// `headers_w` is the summed width of the group headers in the row and `slots` the number of
/// elements (headers + cards) that take a `SPACE_S` gap between them.
pub(super) fn mixer_strip_row(available: f32, strips: usize, headers_w: f32, slots: usize) -> f32 {
    if strips == 0 || !available.is_finite() {
        return 0.0;
    }
    let gaps = slots.saturating_sub(1) as f32 * theme::SPACE_S;
    let room = (available - headers_w - gaps).max(0.0);
    crate::mixer::strip_width((room / strips as f32).floor())
}

/// A channel's icon and colour, from what it carries. An extra input is known only by its name.
pub(super) fn channel_look(id: &str, name: &str) -> (Icon, Color32) {
    use theme::hue;
    match id {
        "desktop" => return (Icon::Desktop, hue::blue()),
        "mic" => return (Icon::Mic, hue::cyan()),
        "soundboard" => return (Icon::Grid, hue::pink()),
        _ => {}
    }
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["music", "spotify", "song"]) {
        (Icon::Music, hue::violet())
    } else if has(&["discord", "chat", "voice", "call"]) {
        (Icon::Headset, hue::amber())
    } else if has(&["game"]) {
        (Icon::Game, hue::violet())
    } else if has(&["mic"]) {
        (Icon::Mic, hue::cyan())
    } else if has(&["cam"]) {
        (Icon::Webcam, hue::blue())
    } else if has(&["system", "desktop"]) {
        (Icon::Desktop, hue::blue())
    } else {
        (Icon::Waves, hue::teal())
    }
}

impl FerrousApp {
    /// Each mixer channel's monitoring mode (0 off, 1 monitor only, 2 monitor and output), from
    /// where it is saved: the device settings for Desktop/Mic, the scene item for a source.
    pub(super) fn channel_monitors(&self) -> std::collections::HashMap<String, u8> {
        let mut m = std::collections::HashMap::new();
        m.insert("desktop".to_string(), self.settings.audio.desktop_monitor);
        m.insert("mic".to_string(), self.settings.audio.mic_monitor);
        for e in &self.settings.audio.extra_inputs {
            m.insert(e.id.clone(), e.monitor);
        }
        let board = self.settings.soundboard.channel.monitor;
        m.insert("soundboard".to_string(), board);
        for it in self.scenes.scenes.iter().flat_map(|s| &s.items) {
            m.entry(format!("source-{}", it.id))
                .or_insert(it.audio_monitor);
        }
        m
    }

    /// Sets a channel's monitoring as its settings window does (same storage, same effect).
    pub(super) fn set_channel_monitor(&mut self, id: &str, mode: u8) {
        match id {
            "desktop" | "mic" => {
                if id == "desktop" {
                    self.settings.audio.desktop_monitor = mode;
                    if mode != 0 {
                        self.toast(
                            "Monitoring desktop audio on the same device you hear it on will echo.",
                            false,
                        );
                    }
                } else {
                    self.settings.audio.mic_monitor = mode;
                }
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            "soundboard" => {
                self.settings.soundboard.channel.monitor = mode;
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            other
                if self
                    .settings
                    .audio
                    .extra_inputs
                    .iter()
                    .any(|e| e.id == other) =>
            {
                if let Some(e) = self
                    .settings
                    .audio
                    .extra_inputs
                    .iter_mut()
                    .find(|e| e.id == other)
                {
                    e.monitor = mode;
                }
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            other => {
                let item_id: Option<u64> =
                    other.strip_prefix("source-").and_then(|n| n.parse().ok());
                if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                    it.audio_monitor = mode;
                }
            }
        }
    }
}

/// Size of the mixer's small icon buttons (mute, monitoring, settings), so they line up.
pub(super) const ICON_BUTTON: Vec2 = Vec2::new(28.0, 24.0);

/// A collapsed group's combined level (loudest member), 0.0-1.0.
pub(super) fn group_peak(members: &[Arc<ferrous_audio::AudioChannel>]) -> f32 {
    members.iter().map(|m| m.peak()).fold(0.0f32, f32::max)
}

/// The mixer's horizontal (list) layout: one thin row for a channel group, meter and mute only
/// while collapsed (no fader, so a group can't have its members' levels dragged out of balance
/// by accident); expanded, just a header above the full strips.
pub(super) fn group_header_horizontal(
    ui: &mut egui::Ui,
    name: &str,
    members: &[Arc<ferrous_audio::AudioChannel>],
    collapsed: bool,
    toggle: &mut Option<String>,
) {
    let all_muted = members.iter().all(|m| m.muted());
    ui.horizontal(|ui| {
        if ui
            .small_button(if collapsed { "▸" } else { "▾" })
            .on_hover_text(if collapsed { "Expand" } else { "Collapse" })
            .clicked()
        {
            *toggle = Some(name.to_string());
        }
        if mute_button(ui, all_muted, if all_muted { 1.0 } else { 0.0 }).clicked() {
            for m in members {
                m.set_muted(!all_muted);
            }
        }
        ui.label(RichText::new(format!("{name} ({})", members.len())).strong());
        if !members.iter().any(|m| m.active()) {
            ui.label(
                RichText::new("not detected")
                    .small()
                    .color(theme::muted().linear_multiply(0.7)),
            );
        }
    });
    if collapsed {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, theme::surface().linear_multiply(0.4));
        let peak = group_peak(members).clamp(0.0, 1.0);
        if peak > 0.0 {
            p.rect_filled(
                Rect::from_min_max(
                    rect.min,
                    Pos2::new(rect.min.x + rect.width() * peak, rect.max.y),
                ),
                3.0,
                theme::ok(),
            );
        }
        ui.add_space(8.0);
    }
}

/// The mixer's vertical (strip) layout: a slim collapsed tile beside the full-width strips.
pub(super) fn group_header_vertical(
    ui: &mut egui::Ui,
    rect: Rect,
    name: &str,
    members: &[Arc<ferrous_audio::AudioChannel>],
    collapsed: bool,
    toggle: &mut Option<String>,
) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect.shrink(1.0), 6, theme::surface().linear_multiply(0.35));
    let resp = ui.interact(rect, egui::Id::new(("group_v", name)), egui::Sense::click());
    if collapsed {
        let all_muted = members.iter().all(|m| m.muted());
        let meter_rect = Rect::from_min_max(
            rect.min + Vec2::new(6.0, 8.0),
            rect.max - Vec2::new(6.0, 24.0),
        );
        p.rect_filled(meter_rect, 3.0, theme::surface().linear_multiply(0.5));
        let peak = group_peak(members).clamp(0.0, 1.0);
        if peak > 0.0 {
            let h = meter_rect.height() * peak;
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(meter_rect.min.x, meter_rect.max.y - h),
                    meter_rect.max,
                ),
                3.0,
                theme::ok(),
            );
        }
        p.text(
            rect.center_bottom() - Vec2::new(0.0, 14.0),
            Align2::CENTER_CENTER,
            name,
            theme::font_ui(theme::TYPE_MICRO),
            theme::text(),
        );
        if all_muted {
            p.text(
                rect.center_top() + Vec2::new(0.0, 8.0),
                Align2::CENTER_CENTER,
                "🔇",
                theme::font_ui(theme::TYPE_MICRO),
                theme::live(),
            );
        }
        if resp.clicked() {
            *toggle = Some(name.to_string());
        }
    } else {
        p.text(
            rect.center_top() + Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            format!("▾ {name}"),
            theme::font_ui(theme::TYPE_MICRO),
            theme::text(),
        );
        if resp.clicked() {
            *toggle = Some(name.to_string());
        }
    }
    let resp = if collapsed {
        resp.on_hover_text(format!(
            "{name}: click to expand, or right-click to mute/unmute all"
        ))
    } else {
        resp
    };
    resp.context_menu(|ui| {
        let all_muted = members.iter().all(|m| m.muted());
        if ui
            .button(if all_muted { "Unmute all" } else { "Mute all" })
            .clicked()
        {
            for m in members {
                m.set_muted(!all_muted);
            }
            ui.close();
        }
    });
}

/// Speaker button that crossfades to red when muted.
pub(super) fn mute_button(ui: &mut egui::Ui, muted: bool, t: f32) -> egui::Response {
    let (id, rect) = ui.allocate_space(ICON_BUTTON);
    crate::mixer::mute_button(ui, rect, id, muted, t)
}

/// Monitoring on/off (🎧), lit while you can hear the channel: like OBS's monitor toggle, it
/// switches between Off and "Monitor and output" (both other modes are in the channel's settings).
pub(super) fn monitor_button(ui: &mut egui::Ui, mode: u8) -> egui::Response {
    let (id, rect) = ui.allocate_space(ICON_BUTTON);
    crate::mixer::monitor_button(ui, rect, id, mode)
}

/// Opens a channel's settings from its row in the horizontal layout.
pub(super) fn channel_menu_button(ui: &mut egui::Ui) -> egui::Response {
    let (id, rect) = ui.allocate_space(ICON_BUTTON);
    crate::mixer::menu_button(ui, rect, id)
}
