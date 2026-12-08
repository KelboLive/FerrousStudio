// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

impl FerrousApp {
    pub(super) fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        use crate::mixer;
        let mixer_handle = self.engine.mixer();
        let channels: Vec<_> = mixer_handle
            .channels()
            .into_iter()
            .filter(|ch| {
                ch.id == "desktop"
                    || ch.id == "mic"
                    || ch.id == "soundboard"
                    || self
                        .settings
                        .audio
                        .extra_inputs
                        .iter()
                        .any(|e| e.id == ch.id)
                    || ch.active()
            })
            .collect();
        // Which group (if any) a channel belongs to, and whether that group is collapsed into one
        // row. A channel not in any group is always shown on its own.
        let group_of: std::collections::HashMap<String, String> = self
            .settings
            .audio
            .extra_inputs
            .iter()
            .filter_map(|e| e.group.clone().map(|g| (e.id.clone(), g)))
            .collect();
        let collapsed_groups = self.settings.ui.mixer_collapsed_groups.clone();
        // Channels in display order, grouped: `None` is a standalone channel, `Some(name)` is the
        // first appearance of that group (carrying every member, in their original order).
        let mut seen_groups: std::collections::HashSet<String> = std::collections::HashSet::new();
        let rows: Vec<(Option<String>, Vec<Arc<ferrous_audio::AudioChannel>>)> = channels
            .iter()
            .filter_map(|ch| match group_of.get(&ch.id) {
                Some(g) if seen_groups.insert(g.clone()) => {
                    let members: Vec<_> = channels
                        .iter()
                        .filter(|c| group_of.get(&c.id) == Some(g))
                        .cloned()
                        .collect();
                    Some((Some(g.clone()), members))
                }
                Some(_) => None,
                None => Some((None, vec![ch.clone()])),
            })
            .collect();
        // The names given to the permanent channels (desktop/mic keep a separate built-in default;
        // extra channels, e.g. GoXLR's, just carry their own name).
        for ch in &channels {
            let wanted = match ch.id.as_str() {
                "desktop" => Some(if self.settings.audio.desktop_name.trim().is_empty() {
                    "Desktop Audio".to_string()
                } else {
                    self.settings.audio.desktop_name.trim().to_string()
                }),
                "mic" => Some(if self.settings.audio.mic_name.trim().is_empty() {
                    "Mic/Aux".to_string()
                } else {
                    self.settings.audio.mic_name.trim().to_string()
                }),
                id => self
                    .settings
                    .audio
                    .extra_inputs
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| e.name.clone()),
            };
            if let Some(want) = wanted {
                if *ch.name.lock() != want {
                    *ch.name.lock() = want;
                }
            }
        }
        // Advance every strip's ballistics once per frame.
        for ch in &channels {
            let st = self.strips.entry(ch.id.clone()).or_default();
            st.tick(ch.levels.take(), ch.volume());
        }
        // Demand-driven: a frame is only worth asking for while a bar the user can see would be
        // painted differently (a strip that moved >= 0.5 dB or a pixel, a hold line falling, a clip
        // pulse, a fader easing). A settled meter - digital silence, or a mic whose noise is still -
        // used to arm a 33 ms wake for the life of the process because anything above -60 dBFS
        // counted as "animating"; it now asks for nothing, and `MeterWake` wakes one frame when the
        // audio comes back (see `mixer::MeterWake`).
        self.strips
            .retain(|id, _| channels.iter().any(|c| &c.id == id));
        let moving = channels.iter().any(|c| {
            self.strips
                .get(&c.id)
                .is_some_and(|st| st.needs_frame(c.volume()))
        });
        // Behind a game (or minimised) the meters are only glanced at, and every repaint redraws the
        // whole window out of the game's GPU time: slow them right down. Minimised or occluded asks
        // for nothing at all - nobody can see the bar.
        let hidden = Self::window_hidden(ui.ctx());
        let inactive = ui.ctx().input(|i| i.viewport().focused == Some(false));
        self.meter_drawn = Some(self.frames_seen);
        self.meter_moving = moving && !hidden;
        if moving && !hidden {
            self.pace.wake_in(
                ui.ctx(),
                std::time::Duration::from_millis(if inactive { 100 } else { 33 }),
            );
        }
        let vertical = self.settings.ui.mixer_vertical;
        let mut set_volume: Vec<(String, f32)> = Vec::new();
        let mut open_props = None;
        // Each channel's monitoring, for its quick toggle (🎧).
        let mut toggle_monitor: Option<String> = None;
        let monitors: std::collections::HashMap<String, u8> = self.channel_monitors();
        let mut toggle_layout = false;
        let mut toggle_group: Option<String> = None;
        let mut start_rename: Option<String> = None;
        // The engine's per-slot device errors, for the built-in strips: a mic the engine gave up on
        // is otherwise just silent, and "no device" does not say why. Taken before the card's
        // closure because a strip's `&mut` borrow covers `self.strips`; all `None` on a healthy
        // frame, so the clone allocates nothing.
        let device_errors = self.audio_device_errors.clone();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Audio Mixer");
            // Loudness verdict: one plain line, a +/-1 LU target band on the meter and the target
            // chip; the raw INT/TP/LRA numbers live behind Details. Reads the mixer the dock already
            // polls - no timer, no extra state.
            let loudness = mixer_handle.master_loudness();
            mixer::loudness::master_loudness(ui, Some(&loudness), mixer_handle.loudness_clock_ms());
            ui.separator();
            let strip_menu = |ui: &mut egui::Ui,
                              ch: &ferrous_audio::AudioChannel,
                              set_volume: &mut Vec<(String, f32)>,
                              open_props: &mut Option<String>,
                              toggle_layout: &mut bool,
                              start_rename: &mut Option<String>| {
                if ui
                    .button(if ch.muted() { "Unmute" } else { "Mute" })
                    .clicked()
                {
                    ch.set_muted(!ch.muted());
                    ui.close();
                }
                if ui.button("Reset volume to 0 dB").clicked() {
                    set_volume.push((ch.id.clone(), 1.0));
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    *start_rename = Some(ch.id.clone());
                    ui.close();
                }
                if ui.button("Filters, tracks, monitoring…").clicked() {
                    *open_props = Some(ch.id.clone());
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(if vertical {
                        "Horizontal layout"
                    } else {
                        "Vertical layout"
                    })
                    .clicked()
                {
                    *toggle_layout = true;
                    ui.close();
                }
            };
            if vertical {
                // Equal shares of the dock, capped at MIXER_STRIP_MAX_W, with the
                // leftover split into margins so the group is centred: three
                // strips in a wide dock read as a row, not as a packed corner.
                let mut strips = 0usize;
                let mut headers = 0usize;
                let mut headers_w = 0.0f32;
                for (group, members) in &rows {
                    if let Some(name) = group {
                        headers += 1;
                        let collapsed = collapsed_groups.iter().any(|g| g == name);
                        headers_w += if collapsed { 40.0 } else { 10.0 };
                        if collapsed {
                            continue;
                        }
                    }
                    strips += members.len();
                }
                let (card_w, lead) =
                    mixer_strip_row(ui.available_width(), strips, headers_w, headers + strips);
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        // The strip card takes the dock body's height and lets the
                        // strip shrink its rack into it. The old 240 floor made the
                        // card taller than a short dock, so the dock clipped its
                        // bottom - the `0.0 dB` readout went first. 108 is the
                        // shortest height `mixer::strip` lays out cleanly.
                        let h = ui.available_height().max(MIXER_STRIP_MIN_H);
                        ui.add_space(lead);
                        let mut first = true;
                        for (group, members) in &rows {
                            if let Some(name) = group {
                                let collapsed = collapsed_groups.iter().any(|g| g == name);
                                if !first {
                                    ui.add_space(theme::SPACE_XS);
                                }
                                first = false;
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(if collapsed { 40.0 } else { 10.0 }, h),
                                    egui::Sense::hover(),
                                );
                                group_header_vertical(
                                    ui,
                                    rect,
                                    name,
                                    members,
                                    collapsed,
                                    &mut toggle_group,
                                );
                                if collapsed {
                                    continue;
                                }
                            }
                            for ch in members {
                                let st = self.strips.get_mut(&ch.id).unwrap();
                                if !first {
                                    ui.add_space(theme::SPACE_XS);
                                }
                                first = false;
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(card_w, h),
                                    egui::Sense::hover(),
                                );
                                let mute_t = ui.ctx().animate_bool_with_time(
                                    egui::Id::new(("mute", &ch.id)),
                                    ch.muted(),
                                    0.2,
                                );
                                let name = ch.name.lock().clone();
                                let r = mixer::strip(
                                    ui,
                                    rect,
                                    &mut mixer::StripState {
                                        id: egui::Id::new(("strip", &ch.id)),
                                        name: &name,
                                        gain: ch.volume(),
                                        muted: ch.muted(),
                                        solo: false,
                                        monitor: monitors.get(&ch.id).copied().unwrap_or(0),
                                        colour: None,
                                        mute_t,
                                        active: ch.active(),
                                        meter: st,
                                    },
                                );
                                if let Some(g) = r.new_gain {
                                    set_volume.push((ch.id.clone(), g));
                                }
                                if r.mute_clicked {
                                    ch.set_muted(!ch.muted());
                                }
                                if r.monitor_clicked {
                                    toggle_monitor = Some(ch.id.clone());
                                }
                                r.response.context_menu(|ui| {
                                    strip_menu(
                                        ui,
                                        ch,
                                        &mut set_volume,
                                        &mut open_props,
                                        &mut toggle_layout,
                                        &mut start_rename,
                                    )
                                });
                                r.fader.context_menu(|ui| {
                                    strip_menu(
                                        ui,
                                        ch,
                                        &mut set_volume,
                                        &mut open_props,
                                        &mut toggle_layout,
                                        &mut start_rename,
                                    )
                                });
                            }
                        }
                    });
                });
            } else {
                // The horizontal layout stacks full-width rows (name, meter, fader,
                // readout) inside the dock's own width, so the same rule holds
                // without a divisor: no fixed 86 pt card and no dead column.
                for (group, members) in &rows {
                    if let Some(name) = group {
                        let collapsed = collapsed_groups.iter().any(|g| g == name);
                        ui.push_id(("group", name), |ui| {
                            group_header_horizontal(
                                ui,
                                name,
                                members,
                                collapsed,
                                &mut toggle_group,
                            );
                        });
                        if collapsed {
                            continue;
                        }
                    }
                    for ch in members {
                        let st = self.strips.get_mut(&ch.id).unwrap();
                        ui.push_id(&ch.id, |ui| {
                            let mute_t = ui.ctx().animate_bool_with_time(
                                egui::Id::new(("mute", &ch.id)),
                                ch.muted(),
                                0.2,
                            );
                            let head = ui.horizontal(|ui| {
                                if mute_button(ui, ch.muted(), mute_t).clicked() {
                                    ch.set_muted(!ch.muted());
                                }
                                // Right-hand items first, then the name gets what's
                                // left (truncated), so nothing overprints when narrow.
                                let name = ch.name.lock().clone();
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icon_button(ui, "⚙", false)
                                        .on_hover_text("Filters, tracks, monitoring")
                                        .clicked()
                                    {
                                        open_props = Some(ch.id.clone());
                                    }
                                    if monitor_button(
                                        ui,
                                        monitors.get(&ch.id).copied().unwrap_or(0),
                                    )
                                    .clicked()
                                    {
                                        toggle_monitor = Some(ch.id.clone());
                                    }
                                    ui.label(
                                        RichText::new(mixer::fmt_db(ch.volume()))
                                            .small()
                                            .color(theme::muted()),
                                    );
                                    let name_w = ui.fonts_mut(|f| {
                                        f.layout_no_wrap(
                                            name.clone(),
                                            egui::FontId::proportional(14.0),
                                            theme::text(),
                                        )
                                        .size()
                                        .x
                                    });
                                    // A slot the engine gave up on explains itself here: without
                                    // this the strip is just silent (the report was "silence with
                                    // no explanation"). The hover carries the slot's own error
                                    // sentence; "no device" is what is left when there is none.
                                    let slot_error = strip_audio_slot(&ch.id)
                                        .and_then(|slot| device_errors[slot].as_deref());
                                    if let Some(error) = slot_error {
                                        if ui.available_width() > name_w + 70.0 {
                                            ui.label(
                                                RichText::new("device error")
                                                    .small()
                                                    .color(theme::warn()),
                                            )
                                            .on_hover_text(error);
                                        }
                                    } else if !ch.active() && ui.available_width() > name_w + 70.0 {
                                        ui.label(
                                            RichText::new("no device")
                                                .small()
                                                .color(theme::muted().linear_multiply(0.7)),
                                        );
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let r = ui.add(
                                            egui::Label::new(RichText::new(&name).strong())
                                                .truncate(),
                                        );
                                        if !ch.active() {
                                            r.on_hover_text(format!("{name}: no device"));
                                        }
                                    });
                                });
                            });
                            let head_resp = ui.interact(
                                head.response.rect,
                                egui::Id::new(("strip_head", &ch.id)),
                                egui::Sense::click(),
                            );
                            if head_resp.double_clicked() {
                                start_rename = Some(ch.id.clone());
                            }
                            head_resp.context_menu(|ui| {
                                strip_menu(
                                    ui,
                                    ch,
                                    &mut set_volume,
                                    &mut open_props,
                                    &mut toggle_layout,
                                    &mut start_rename,
                                )
                            });
                            let w = ui.available_width();
                            let (meter_rect, _) =
                                ui.allocate_exact_size(Vec2::new(w, 26.0), egui::Sense::hover());
                            mixer::meter(ui, meter_rect, st, false, mute_t, ch.active());
                            let (fader_rect, _) = ui.allocate_exact_size(
                                Vec2::new(w - 10.0, 20.0),
                                egui::Sense::hover(),
                            );
                            let f = mixer::fader(
                                ui,
                                fader_rect,
                                egui::Id::new(("fader", &ch.id)),
                                st,
                                ch.volume(),
                                false,
                                mute_t,
                            );
                            if let Some(g) = f.new_gain {
                                set_volume.push((ch.id.clone(), g));
                            }
                            f.response.context_menu(|ui| {
                                strip_menu(
                                    ui,
                                    ch,
                                    &mut set_volume,
                                    &mut open_props,
                                    &mut toggle_layout,
                                    &mut start_rename,
                                )
                            });
                            ui.add_space(8.0);
                        });
                    }
                }
            }
        });
        for (id, g) in set_volume {
            if let Some(ch) = channels.iter().find(|c| c.id == id) {
                ch.set_volume(g);
            }
            match id.as_str() {
                "desktop" => self.settings.audio.desktop_volume = g,
                "mic" => self.settings.audio.mic_volume = g,
                _ => {
                    if let Some(e) = self
                        .settings
                        .audio
                        .extra_inputs
                        .iter_mut()
                        .find(|e| e.id == id)
                    {
                        e.volume = g;
                    }
                }
            }
        }
        if let Some(id) = toggle_monitor {
            let next = if monitors.get(&id).copied().unwrap_or(0) == 0 {
                2
            } else {
                0
            };
            self.set_channel_monitor(&id, next);
        }
        if let Some(id) = open_props {
            self.audio_props = Some(id);
        }
        if toggle_layout {
            self.settings.ui.mixer_vertical = !vertical;
        }
        if let Some(name) = toggle_group {
            let groups = &mut self.settings.ui.mixer_collapsed_groups;
            if let Some(pos) = groups.iter().position(|g| g == &name) {
                groups.remove(pos);
            } else {
                groups.push(name);
            }
        }
        if let Some(id) = start_rename {
            let current = channels
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.lock().clone())
                .unwrap_or_default();
            self.mixer_rename = Some((id, current));
        }
        self.mixer_rename_window(ui.ctx());
    }
}
