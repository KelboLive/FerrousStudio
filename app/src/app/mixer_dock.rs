use super::*;

impl FerrousApp {
    pub(super) fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        use crate::mixer;
        let mixer_handle = self.engine.mixer();
        let channels: Vec<_> = mixer_handle.channels().into_iter().filter(|ch| ch.id == "desktop" || ch.id == "mic" || ch.active()).collect();
        // Advance every strip's ballistics once per frame.
        let mut animating = false;
        for ch in &channels {
            let st = self.strips.entry(ch.id.clone()).or_default();
            st.tick(ch.levels.take(), ch.volume());
            animating |= st.animating(ch.volume());
        }
        self.strips.retain(|id, _| channels.iter().any(|c| &c.id == id));
        if animating {
            // ~60 fps while meters or faders move; an unthrottled repaint
            // spins as fast as the GPU allows when vsync is off.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        } else {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let vertical = self.settings.ui.mixer_vertical;
        let mut set_volume: Vec<(String, f32)> = Vec::new();
        let mut open_props = None;
        // Each channel's monitoring, for its quick toggle (🎧).
        let mut toggle_monitor: Option<String> = None;
        let monitors: std::collections::HashMap<String, u8> = self.channel_monitors();
        let mut toggle_layout = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Audio Mixer");
            let strip_menu = |ui: &mut egui::Ui,
                              ch: &ferrous_audio::AudioChannel,
                              set_volume: &mut Vec<(String, f32)>,
                              open_props: &mut Option<String>,
                              toggle_layout: &mut bool| {
                if ui.button(if ch.muted() { "Unmute" } else { "Mute" }).clicked() {
                    ch.set_muted(!ch.muted());
                    ui.close();
                }
                if ui.button("Reset volume to 0 dB").clicked() {
                    set_volume.push((ch.id.clone(), 1.0));
                    ui.close();
                }
                if ui.button("Filters, tracks, monitoring…").clicked() {
                    *open_props = Some(ch.id.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button(if vertical { "Horizontal layout" } else { "Vertical layout" }).clicked() {
                    *toggle_layout = true;
                    ui.close();
                }
            };
            if vertical {
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        let h = ui.available_height().max(240.0);
                        for ch in &channels {
                            let st = self.strips.get_mut(&ch.id).unwrap();
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(86.0, h), egui::Sense::click());
                            resp.context_menu(|ui| strip_menu(ui, ch, &mut set_volume, &mut open_props, &mut toggle_layout));
                            let mute_t = ui.ctx().animate_bool_with_time(egui::Id::new(("mute", &ch.id)), ch.muted(), 0.2);
                            let p = ui.painter_at(rect);
                            p.rect_filled(rect.shrink(1.0), 6, theme::surface().linear_multiply(0.35));
                            let name = ch.name.lock().clone();
                            p.text(rect.center_top() + Vec2::new(0.0, 10.0), Align2::CENTER_CENTER, &name, egui::FontId::proportional(11.5), theme::text());
                            p.text(
                                rect.center_top() + Vec2::new(0.0, 25.0),
                                Align2::CENTER_CENTER,
                                mixer::fmt_db(ch.volume()),
                                egui::FontId::proportional(9.5),
                                if ch.active() { theme::muted() } else { theme::muted().linear_multiply(0.5) },
                            );
                            let body = Rect::from_min_max(rect.min + Vec2::new(8.0, 36.0), rect.max - Vec2::new(8.0, 34.0));
                            let meter_rect = Rect::from_min_size(body.min, Vec2::new(34.0, body.height()));
                            let fader_rect = Rect::from_min_max(Pos2::new(meter_rect.right() + 6.0, body.top() + 9.0), Pos2::new(body.right(), body.bottom()));
                            mixer::meter(ui, meter_rect, st, true, mute_t, ch.active());
                            let f = mixer::fader(ui, fader_rect, egui::Id::new(("fader", &ch.id)), st, ch.volume(), true, mute_t);
                            if let Some(g) = f.new_gain {
                                set_volume.push((ch.id.clone(), g));
                            }
                            f.response.context_menu(|ui| strip_menu(ui, ch, &mut set_volume, &mut open_props, &mut toggle_layout));
                            let btn_row =
                                Rect::from_min_max(Pos2::new(rect.left() + 6.0, rect.bottom() - 30.0), Pos2::new(rect.right() - 6.0, rect.bottom() - 6.0));
                            ui.scope_builder(egui::UiBuilder::new().max_rect(btn_row), |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    if mute_button(ui, ch.muted(), mute_t).clicked() {
                                        ch.set_muted(!ch.muted());
                                    }
                                    if monitor_button(ui, monitors.get(&ch.id).copied().unwrap_or(0)).clicked() {
                                        toggle_monitor = Some(ch.id.clone());
                                    }
                                    if icon_button(ui, "⚙", false).on_hover_text("Filters, tracks, monitoring").clicked() {
                                        open_props = Some(ch.id.clone());
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                });
            } else {
                for ch in &channels {
                    let st = self.strips.get_mut(&ch.id).unwrap();
                    ui.push_id(&ch.id, |ui| {
                        let mute_t = ui.ctx().animate_bool_with_time(egui::Id::new(("mute", &ch.id)), ch.muted(), 0.2);
                        let head = ui.horizontal(|ui| {
                            if mute_button(ui, ch.muted(), mute_t).clicked() {
                                ch.set_muted(!ch.muted());
                            }
                            // Right-hand items first, then the name gets what's
                            // left (truncated), so nothing overprints when narrow.
                            let name = ch.name.lock().clone();
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(ui, "⚙", false).on_hover_text("Filters, tracks, monitoring").clicked() {
                                    open_props = Some(ch.id.clone());
                                }
                                if monitor_button(ui, monitors.get(&ch.id).copied().unwrap_or(0)).clicked() {
                                    toggle_monitor = Some(ch.id.clone());
                                }
                                ui.label(RichText::new(mixer::fmt_db(ch.volume())).small().color(theme::muted()));
                                let name_w = ui.fonts_mut(|f| f.layout_no_wrap(name.clone(), egui::FontId::proportional(14.0), theme::text()).size().x);
                                if !ch.active() && ui.available_width() > name_w + 70.0 {
                                    ui.label(RichText::new("no device").small().color(theme::muted().linear_multiply(0.7)));
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let r = ui.add(egui::Label::new(RichText::new(&name).strong()).truncate());
                                    if !ch.active() {
                                        r.on_hover_text(format!("{name}: no device"));
                                    }
                                });
                            });
                        });
                        let head_resp = ui.interact(head.response.rect, egui::Id::new(("strip_head", &ch.id)), egui::Sense::click());
                        head_resp.context_menu(|ui| strip_menu(ui, ch, &mut set_volume, &mut open_props, &mut toggle_layout));
                        let w = ui.available_width();
                        let (meter_rect, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), egui::Sense::hover());
                        mixer::meter(ui, meter_rect, st, false, mute_t, ch.active());
                        let (fader_rect, _) = ui.allocate_exact_size(Vec2::new(w - 10.0, 20.0), egui::Sense::hover());
                        let f = mixer::fader(ui, fader_rect, egui::Id::new(("fader", &ch.id)), st, ch.volume(), false, mute_t);
                        if let Some(g) = f.new_gain {
                            set_volume.push((ch.id.clone(), g));
                        }
                        f.response.context_menu(|ui| strip_menu(ui, ch, &mut set_volume, &mut open_props, &mut toggle_layout));
                        ui.add_space(8.0);
                    });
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
                _ => {}
            }
        }
        if let Some(id) = toggle_monitor {
            let next = if monitors.get(&id).copied().unwrap_or(0) == 0 { 2 } else { 0 };
            self.set_channel_monitor(&id, next);
        }
        if let Some(id) = open_props {
            self.audio_props = Some(id);
        }
        if toggle_layout {
            self.settings.ui.mixer_vertical = !vertical;
        }
    }
}
