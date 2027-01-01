//! Auxiliary windows and overlays: projectors, pre-flight, add-source, reports and toasts.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;

impl FerrousApp {
    /// Help → Report a problem. The bundle is written only when the dialog asks for it, so the
    /// probe and the engine status are not collected on every frame.
    pub(super) fn report_window(&mut self, ctx: &egui::Context) {
        if crate::report::report_problem_window(ctx, &mut self.report)
            != crate::report::ReportAction::SaveBundle
        {
            return;
        }
        // The inputs borrow `self`; collect the result before touching `self` again.
        let result = self.with_diagnostics(crate::report::save_bundle);
        match result {
            Ok(path) => {
                self.toast(format!("Diagnostics saved to {}", path.display()), false);
                self.report.set_saved(path);
            }
            Err(e) => {
                let msg = format!("Couldn't save diagnostics: {e}");
                self.toast(msg.clone(), true);
                self.report.set_error(msg);
            }
        }
    }

    /// Draws the Add Source window and carries out what it asks for. The picked source runs hidden
    /// in the scene the engine gets (never in the saved one), so it is seen before it is added.
    pub(super) fn add_source_window(&mut self, ctx: &egui::Context) {
        use crate::add_source::{Catalog, Existing, Kind, Outcome};
        if !self.add_source.open {
            self.trying = None;
            return;
        }
        let own = self.edit_scene().name.clone();
        let existing: Vec<Existing> = self
            .scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(move |i| (s, i)))
            .filter_map(|(s, i)| {
                Some(Existing {
                    id: i.id,
                    name: i.name.clone(),
                    scene: s.name.clone(),
                    kind: Kind::of(&i.source)?,
                })
            })
            .collect();
        let plugins: Vec<(String, String)> = ferrous_plugins::list()
            .into_iter()
            .filter(|(_, _, k)| *k == ferrous_plugins::Kind::VideoSource)
            .map(|(id, name, _)| (id, name))
            .collect();
        let obs = crate::obs_ui::types();
        let recent = self.settings.ui.recent_sources.clone();
        let cat = Catalog {
            recent: &recent,
            existing: &existing,
            plugins: &plugins,
            obs: obs.as_deref(),
            other_scenes: self.scenes.scenes.iter().any(|s| s.name != own),
            scene: &own,
            ready: self.trying.as_ref().is_some_and(|t| can_add(&t.source)),
        };
        let mut st = std::mem::take(&mut self.add_source);
        let picture = st.kind.as_ref().is_some_and(Kind::has_picture);
        let mut name = std::mem::take(&mut st.name);
        let looking = st.looking_at();
        let trying = self.trying.as_ref().map(|t| t.id);
        let outcome = crate::add_source::show(ctx, &mut st, &cat, &mut |ui| {
            if let Some(id) = looking {
                self.trying_picture(ui, id);
                return;
            }
            let Some(trying) = trying else { return };
            if picture {
                self.trying_picture(ui, trying);
            }
            crate::kit::label(ui, "Name", "");
            let hint = self
                .trying
                .as_ref()
                .map_or("", |t| t.name.as_str())
                .to_owned();
            crate::kit::field(ui, egui::TextEdit::singleline(&mut name).hint_text(hint));
            self.properties_contents(ui, trying, super::properties::PropsPart::New);
        });
        st.name = name;
        let visible = st.visible;
        let mut added = None;
        match outcome {
            Outcome::None => {}
            Outcome::Close => st.open = false,
            Outcome::Try(kind) => {
                self.tried += 1;
                // Far above any a scene hands out.
                let own = u64::MAX - self.tried;
                self.trying = self.new_source(&kind, false).map(|(name, cfg)| {
                    let mut c = ferrous_core::SceneCollection::default();
                    let id = c.add_item_to(0, name, cfg);
                    let mut item = c.scenes[0].items.pop().expect("just added");
                    debug_assert_eq!(item.id, id);
                    item.id = own;
                    item.visible = false;
                    item
                });
                st.kind = self.trying.is_some().then_some(kind);
            }
            Outcome::Add => {
                if let (Some(item), Some(kind)) = (self.trying.take(), &st.kind) {
                    let r = &mut self.settings.ui.recent_sources;
                    r.retain(|k| *k != kind.key());
                    r.insert(0, kind.key());
                    r.truncate(8);
                    let typed = st.name.trim();
                    let name = if typed.is_empty() {
                        source_name(&item)
                    } else {
                        typed.to_owned()
                    };
                    added = Some((name, item.source));
                }
            }
            Outcome::Existing(id) => {
                // A source already in a scene is shown again as a clone of it.
                let original = existing.iter().find(|i| i.id == id);
                added = original.map(|e| {
                    (
                        format!("{} (clone)", e.name),
                        SourceConfig::Clone { source: id },
                    )
                });
            }
        }
        if added.is_some() {
            st.open = false;
        }
        self.add_source = st;
        if let Some((name, cfg)) = added {
            let target = self.edit_index();
            let id = self.scenes.add_item_to(target, name, cfg);
            if let Some(item) = self.edit_scene_mut().items.iter_mut().find(|i| i.id == id) {
                item.visible = visible;
            }
            self.pending_fit.insert(id);
            self.selected = Some(id);
        }
    }

    /// The picked source, live, at the top of the window's right side.
    fn trying_picture(&mut self, ui: &mut egui::Ui, id: u64) {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, (w * 9.0 / 16.0).round()), Sense::hover());
        let radius = theme::radius_card();
        let p = ui.painter_at(r);
        p.rect_filled(r, radius, Color32::BLACK);
        let info = self.engine.source_info(id);
        let broken = matches!(info, Some((_, Some(_))));
        match &self.source_tex {
            Some((_, tex)) if !broken => {
                let [tw, th] = tex.size();
                let at = super::preview::picture_rect(
                    r,
                    tw as f32,
                    th as f32,
                    ui.ctx().pixels_per_point(),
                );
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                p.image(tex.id(), at, uv, Color32::WHITE);
            }
            _ => {
                let own = self.trying.as_ref().filter(|t| t.id == id);
                let ready = own.is_none_or(|t| can_add(&t.source));
                let text = if ready {
                    "Waiting for a picture…"
                } else {
                    "Choose it below to see it here"
                };
                p.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    text,
                    theme::font_ui(theme::TYPE_BODY),
                    theme::muted(),
                );
            }
        }
    }

    /// A separate window with the live program: put it on another monitor and
    /// double-click for full screen (Esc leaves full screen).
    pub(super) fn projector_window(&mut self, ctx: &egui::Context) {
        if !self.projector_open {
            return;
        }
        // 960 × 540 pt is 1440 × 810 px at 150 %, wider than a 1280-wide screen: scale it down to
        // the work area, keeping the 16:9 shape.
        let size = crate::fit_to_area(egui::vec2(960.0, 540.0), self.work_area);
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-projector"),
            egui::ViewportBuilder::default()
                .with_title("Ferrous Studio Projector")
                .with_inner_size([size.x, size.y])
                .with_min_inner_size([320.0, 180.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(Color32::BLACK))
                    .show_inside(root, |ui| {
                        let (cw, ch) = self.canvas_size();
                        let avail = ui.max_rect();
                        // Fitted, centred and on whole physical pixels (see `picture_rect`).
                        let rect = super::preview::picture_rect(
                            avail,
                            cw,
                            ch,
                            ui.ctx().pixels_per_point(),
                        );
                        // Ask the engine for a picture as big as this window shows it.
                        self.note_preview_drawn(ui, rect, false);
                        if let Some(id) = self.program_texture() {
                            ui.painter().image(
                                id,
                                rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let r = ui.interact(avail, egui::Id::new("projector_area"), Sense::click());
                        if r.double_clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                        }
                        if full {
                            ctx.set_cursor_icon(egui::CursorIcon::None);
                        }
                    });
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.projector_open = false;
        }
    }

    /// "Resize output (source size)": changes the canvas, which restarts the picture pipeline, so ask first.
    pub(super) fn resize_confirm_window(&mut self, ctx: &egui::Context) {
        let Some((w, h)) = self.confirm_resize else {
            return;
        };
        let mut done = false;
        let dismissed = crate::sheet::confirm(
            ctx,
            "resize_confirm",
            "Resize output",
            440.0,
            true,
            |ui| {
                ui.label(format!("Set the canvas (base resolution) to {w} × {h}?"));
                ui.label(RichText::new("Sources keep their positions and sizes. Stop streaming and recording first if you can: outputs restart.").small().color(theme::muted()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::sheet::act(ui, "Resize", true, true) {
                        let mut new = self.settings.clone();
                        new.video.base_width = w;
                        new.video.base_height = h;
                        match self.engine.apply_settings(new.clone()) {
                            Ok(()) => self.settings = new,
                            Err(e) => self.toast(format!("Can't resize now: {e}"), true),
                        }
                        done = true;
                    }
                    if crate::sheet::act(ui, "Cancel", false, true) {
                        done = true;
                    }
                });
            },
        );
        if done || dismissed {
            self.confirm_resize = None;
        }
    }

    /// A window showing one source on its own. Double-click for full screen.
    pub(super) fn source_projector_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.source_projector else {
            return;
        };
        let Some(name) = self.item_mut(id).map(|i| i.name.clone()) else {
            self.source_projector = None;
            return;
        };
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-source-projector"),
            egui::ViewportBuilder::default()
                .with_title(format!("Ferrous Studio: {name}"))
                .with_inner_size([800.0, 450.0])
                .with_min_inner_size([240.0, 135.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(Color32::BLACK))
                    .show_inside(root, |ui| {
                        let avail = ui.max_rect();
                        if let Some((_, tex)) = &self.source_tex {
                            let [w, h] = tex.size();
                            // Fitted, centred and on whole physical pixels (see `picture_rect`).
                            let rect = super::preview::picture_rect(
                                avail,
                                w as f32,
                                h as f32,
                                ui.ctx().pixels_per_point(),
                            );
                            ui.painter().image(
                                tex.id(),
                                rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("Waiting for the source…").color(Color32::GRAY),
                                )
                            });
                        }
                        let r = ui.interact(
                            avail,
                            egui::Id::new("source_projector_area"),
                            Sense::click(),
                        );
                        if r.double_clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                        }
                        if full {
                            ctx.set_cursor_icon(egui::CursorIcon::None);
                        }
                    });
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.source_projector = None;
        }
    }

    /// Asks for per-session server URLs and keys (e.g. TikTok LIVE) before going live.
    pub(super) fn session_prompt_window(&mut self, ctx: &egui::Context) {
        let tiktok_pending = self.tiktok.as_ref().is_some_and(|t| t.pending);
        let tiktok_on = self.tiktok.as_ref().is_some_and(|t| t.enabled());
        let Some(entries) = &mut self.session_prompt else {
            return;
        };
        let mut go = false;
        let mut cancel = false;
        let dismissed = crate::sheet::confirm(ctx, "go_live", "Go live", 460.0, true, |ui| {
            ui.label("These destinations issue a new server URL and stream key for every LIVE session. Paste this session's details (they aren't saved).");
            match tiktok_pending {
                true => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Creating your TikTok LIVE room: the server URL and stream key fill in by themselves.");
                    });
                }
                false if tiktok_on => {
                    ui.label(
                        RichText::new(
                            "TikTok's server URL and stream key come from the TikTok LIVE dock.",
                        )
                        .small()
                        .color(theme::muted()),
                    );
                }
                false => {
                    ui.label(RichText::new("TikTok: open LIVE Studio or LIVE Center on tiktok.com, set up your LIVE, then copy the Server URL and Stream Key. Or sign in once in the TikTok LIVE dock and they fill in by themselves.").small().color(theme::muted()));
                }
            }
            for (name, server, key) in entries.iter_mut() {
                ui.add_space(theme::row_gap());
                ui.label(RichText::new(name.as_str()).strong());
                ui.add(
                    egui::TextEdit::singleline(server)
                        .hint_text("Server URL (rtmp://…)")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    egui::TextEdit::singleline(key)
                        .hint_text("Stream key")
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
            }
            ui.add_space(theme::row_gap());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ready = entries
                    .iter()
                    .all(|(_, s, k)| !s.trim().is_empty() && !k.trim().is_empty());
                if crate::sheet::act(ui, "Go Live", true, ready) {
                    go = true;
                }
                if crate::sheet::act(ui, "Cancel", false, true) {
                    cancel = true;
                }
            });
        });
        if go {
            let keys: std::collections::HashMap<String, (String, String)> = entries
                .iter()
                .map(|(n, s, k)| (n.clone(), (s.trim().to_string(), k.trim().to_string())))
                .collect();
            self.session_prompt = None;
            if let Some(t) = &mut self.tiktok {
                t.fill = None;
            }
            let (keys, main) = crate::tiktok::split_keys(keys);
            self.end_rehearsal();
            self.start_in_background(StartKind::Stream, move |c| {
                match c.start_streaming_as(&keys, main) {
                    Ok(()) => ("Going live…".into(), false),
                    Err(e) => (format!("Couldn't start stream: {e}"), true),
                }
            });
        } else if cancel || dismissed {
            self.session_prompt = None;
            // A TikTok LIVE room made for this stream isn't used: end it.
            if let Some(t) = &mut self.tiktok {
                t.fill = None;
                t.cancel_start();
                t.watch_stream(false);
            }
        }
    }

    pub(super) fn obs_wizard_window(&mut self, ctx: &egui::Context) {
        use crate::obs_import::{Done, Outcome};
        let prefs = crate::eric::Prefs::from_settings(&self.settings);
        let Some(w) = &mut self.obs_wizard else {
            return;
        };
        match w.ui(ctx, prefs) {
            Outcome::None => {}
            Outcome::Close => self.obs_wizard = None,
            Outcome::Run {
                collections,
                profile,
            } => {
                use ferrous_core::library::Kind;
                let mut results = Vec::new();
                let mut first = None;
                for path in collections {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Imported".into());
                    match ferrous_core::import_obs::import_file(&path) {
                        Ok((coll, report)) => {
                            let name = self
                                .library
                                .unique_name(Kind::Collection, &format!("{stem} (from OBS)"));
                            match self.library.save_collection(&name, &coll) {
                                Ok(()) => {
                                    first.get_or_insert(name.clone());
                                    results.push(Done::Collection { report });
                                }
                                Err(e) => results.push(Done::Failed {
                                    file: stem,
                                    why: e.to_string(),
                                }),
                            }
                        }
                        Err(e) => results.push(Done::Failed {
                            file: stem,
                            why: e.to_string(),
                        }),
                    }
                }
                let mut profile_done = None;
                let mut new_profile = None;
                if let Some((obs_name, dir)) = profile {
                    let mut s = self.settings.clone();
                    match ferrous_core::import_obs::apply_profile(&dir, &mut s) {
                        Ok(notes) => {
                            let name = self
                                .library
                                .unique_name(Kind::Profile, &format!("{obs_name} (from OBS)"));
                            match self.library.save_profile(&name, &s) {
                                Ok(()) => {
                                    new_profile = Some(name.clone());
                                    profile_done = Some((name, notes));
                                }
                                Err(e) => results.push(Done::Failed {
                                    file: format!("profile {obs_name}"),
                                    why: e.to_string(),
                                }),
                            }
                        }
                        Err(e) => results.push(Done::Failed {
                            file: format!("profile {obs_name}"),
                            why: e.to_string(),
                        }),
                    }
                }
                if let Some(name) = first {
                    self.switch_library(Kind::Collection, name);
                }
                if let Some(name) = new_profile {
                    self.switch_library(Kind::Profile, name);
                }
                if let Some(w) = &mut self.obs_wizard {
                    w.finish(results, profile_done);
                }
            }
        }
    }

    pub(super) fn import_report_window(&mut self, ctx: &egui::Context) {
        let Some((name, r)) = &self.import_report else {
            return;
        };
        let mut open = true;
        crate::sheet::window(
            ctx,
            "import_report",
            "Your scenes are here",
            Vec2::new(480.0, 380.0),
            &mut open,
            |ui| {
                crate::kit::card(ui, |ui| {
                    crate::sheet::line(ui, "New scene collection", name);
                    crate::sheet::line(ui, "Scenes", &r.scenes.to_string());
                    crate::sheet::line(ui, "Sources", &r.items.to_string());
                    crate::sheet::line(ui, "Filters", &r.filters.to_string());
                });
                if r.skipped.is_empty() {
                    crate::kit::note(ui, "Everything came across.");
                } else {
                    crate::sheet::group(ui, "These need a look");
                    crate::kit::card(ui, |ui| {
                        for s in &r.skipped {
                            crate::kit::note(ui, s);
                        }
                    });
                }
            },
        );
        if !open {
            self.import_report = None;
        }
    }

    /// The little window for renaming a mixer channel. A source's channel carries the source's own name, so
    /// renaming it renames the source; Desktop Audio and Mic/Aux keep their names in the settings.
    pub(super) fn mixer_rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, buf)) = &mut self.mixer_rename else {
            return;
        };
        let mut done: Option<bool> = None;
        let dismissed = crate::sheet::confirm(
            ctx,
            "rename_audio_source",
            "Rename audio source",
            340.0,
            true,
            |ui| {
                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(260.0));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::sheet::act(ui, "Rename", true, true) || enter {
                        done = Some(true);
                    }
                    if crate::sheet::act(ui, "Cancel", false, true) || escape {
                        done = Some(false);
                    }
                });
            },
        );
        if dismissed {
            done = Some(false);
        }
        let Some(apply) = done else { return };
        let (id, name) = (id.clone(), buf.trim().to_string());
        self.mixer_rename = None;
        if !apply {
            return;
        }
        match id.as_str() {
            "desktop" => self.settings.audio.desktop_name = name,
            "mic" => self.settings.audio.mic_name = name,
            "soundboard" => self.settings.soundboard.channel.name = name,
            _ => {
                if !name.is_empty() {
                    if let Some(e) = self
                        .settings
                        .audio
                        .extra_inputs
                        .iter_mut()
                        .find(|e| e.id == id)
                    {
                        e.name = name.clone();
                    } else if let Some(item_id) = id
                        .strip_prefix("source-")
                        .and_then(|n| n.parse::<u64>().ok())
                    {
                        if let Some(item) = self.item_mut(item_id) {
                            item.name = name;
                        }
                    }
                }
            }
        }
    }

    /// "Stop streaming?", so a stray click or hotkey can't end the show.
    pub(super) fn stop_question(&mut self, ctx: &egui::Context) {
        self.in_front = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        if !self.ask_stop {
            return;
        }
        if !self.engine.is_streaming() {
            self.ask_stop = false;
            return;
        }
        let (mut stop, mut keep) = (false, false);
        let modal = egui::Modal::new(egui::Id::new("stop_question")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                RichText::new("Stop streaming?").font(theme::font_display(theme::TYPE_DIALOG)),
            );
            crate::kit::note(ui, "Your viewers will see the stream end.");
            ui.add_space(theme::SPACE_XS);
            crate::kit::pair(
                ui,
                |ui| keep = crate::kit::secondary(ui, None, "Keep streaming").clicked(),
                |ui| stop = crate::kit::danger(ui, None, "Stop").clicked(),
            );
            crate::kit::note(ui, "You can turn this question off in Settings, General.");
        });
        if stop {
            self.ask_stop = false;
            self.engine.stop_streaming();
        } else if keep || modal.should_close() {
            self.ask_stop = false;
        }
    }

    /// View → Docks → Custom Browser Docks…: add, rename, re-point or
    /// remove docks that show a web page.
    pub(super) fn custom_docks_window(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.dock_editor.as_mut() else {
            return;
        };
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        let used = draft
            .iter()
            .chain(&self.settings.ui.custom_docks)
            .map(|d| d.id)
            .max();
        let next_id = used.unwrap_or(0) + 1;
        crate::sheet::window(
            ctx,
            "custom_docks",
            "Custom browser docks",
            Vec2::new(620.0, 420.0),
            &mut open,
            |ui| {
                use crate::icons::Icon;
                use crate::kit;
                kit::note(ui, "Any web page as a dock you can put anywhere: chat, alerts, a song list. It stays signed in.");
                let mut remove = None;
                for (i, d) in draft.iter_mut().enumerate() {
                    kit::card(ui, |ui| {
                        ui.horizontal(|ui| {
                            let w = ui.available_width() - kit::FIELD_H - 16.0;
                            let part = |ui: &mut egui::Ui, w: f32, edit: egui::TextEdit<'_>| {
                                ui.allocate_ui(Vec2::new(w, kit::FIELD_H), |ui| {
                                    kit::field(ui, edit)
                                });
                            };
                            part(
                                ui,
                                w * 0.32,
                                egui::TextEdit::singleline(&mut d.name).hint_text("Name"),
                            );
                            part(
                                ui,
                                w * 0.68,
                                egui::TextEdit::singleline(&mut d.url).hint_text("https://…"),
                            );
                            if kit::icon_button(ui, Icon::Trash, "Remove this dock").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove {
                    draft.remove(i);
                }
                ui.horizontal(|ui| {
                if kit::button(ui, Some(Icon::Plus), "Add a dock").clicked() {
                    let name = format!("Dock {}", draft.len() + 1);
                    draft.push(ferrous_core::CustomDock { id: next_id, name, url: String::new() });
                }
                ui.menu_button("Add a chat", |ui| {
                    for (name, url, tip) in [
                        ("Twitch chat", "https://www.twitch.tv/popout/CHANNEL/chat?darkpopout", "Put your channel's name where it says CHANNEL"),
                        ("Twitch activity feed", "https://dashboard.twitch.tv/popout/u/CHANNEL/stream-manager/activity-feed", "Put your channel's name where it says CHANNEL"),
                        ("YouTube live chat", "https://www.youtube.com/live_chat?is_popout=1&v=VIDEO_ID", "Put your stream's video id where it says VIDEO_ID"),
                    ] {
                        if ui.button(name).on_hover_text(tip).clicked() {
                            draft.push(ferrous_core::CustomDock { id: next_id, name: name.into(), url: url.into() });
                            ui.close();
                        }
                    }
                });
            });
                if draft
                    .iter()
                    .any(|d| d.url.contains("CHANNEL") || d.url.contains("VIDEO_ID"))
                {
                    kit::trouble(ui, "Put your own channel's name where it says CHANNEL, or your video's id where it says VIDEO_ID.");
                }
                ui.add_space(theme::SPACE_XS);
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    apply = crate::sheet::act(ui, "Save", true, true);
                    cancel = crate::sheet::act(ui, "Cancel", false, true);
                });
            },
        );
        if apply {
            let mut new = self.dock_editor.take().unwrap_or_default();
            for d in &mut new {
                d.name = d.name.trim().to_string();
                if d.name.is_empty() {
                    d.name = format!("Dock {}", d.id);
                }
                d.url = crate::webdock::normalize_url(&d.url);
            }
            let old: Vec<u32> = self.settings.ui.custom_docks.iter().map(|d| d.id).collect();
            for id in old.iter().filter(|id| !new.iter().any(|d| d.id == **id)) {
                self.layout.close(crate::layout::Dock::Custom(*id));
            }
            for d in new.iter().filter(|d| !old.contains(&d.id)) {
                self.layout.open(crate::layout::Dock::Custom(d.id));
            }
            self.settings.ui.custom_docks = new;
            let _ = self
                .library
                .save_profile(&self.active.profile, &self.settings);
        } else if cancel || !open {
            self.dock_editor = None;
        }
    }

    /// Per-channel window: filters (and, for devices, persisted settings).
    #[allow(deprecated)]
    pub(super) fn audio_props_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.audio_props.clone() else {
            return;
        };
        let Some(ch) = self.engine.mixer().channel(&id) else {
            self.audio_props = None;
            return;
        };
        let mut open = true;
        let mut settings_changed = false;
        let title = format!("Sound of {}", ch.name.lock());
        let key = ("audio_props", id.clone());
        crate::sheet::window(ctx, key, &title, Vec2::new(760.0, 600.0), &mut open, |ui| {
            // Tracks and monitoring live on the channel; persist them where the channel's settings live.
            let item_id: Option<u64> = id.strip_prefix("source-").and_then(|n| n.parse().ok());
            let extra = self
                .settings
                .audio
                .extra_inputs
                .iter()
                .find(|e| e.id == id)
                .cloned();
            let (mut tracks, mut monitor) = match (id.as_str(), &extra) {
                ("desktop", _) => (
                    self.settings.audio.desktop_tracks,
                    self.settings.audio.desktop_monitor,
                ),
                ("mic", _) => (
                    self.settings.audio.mic_tracks,
                    self.settings.audio.mic_monitor,
                ),
                ("soundboard", _) => {
                    let c = &self.settings.soundboard.channel;
                    (c.tracks, c.monitor)
                }
                (_, Some(e)) => (e.tracks, e.monitor),
                _ => item_id
                    .and_then(|i| self.item_mut(i))
                    .map(|it| (it.audio_tracks, it.audio_monitor))
                    .unwrap_or((1, 0)),
            };
            let mut delay = match (id.as_str(), &extra) {
                ("desktop", _) => self.settings.audio.desktop_delay_ms,
                ("mic", _) => self.settings.audio.mic_delay_ms,
                ("soundboard", _) => self.settings.soundboard.channel.delay_ms,
                (_, Some(e)) => e.delay_ms,
                _ => item_id
                    .and_then(|i| self.item_mut(i))
                    .map(|it| it.audio_sync_ms)
                    .unwrap_or(0),
            };
            let d0 = delay;
            let (t0, m0) = (tracks, monitor);
            crate::kit::card(ui, |ui| {
                let row = |ui: &mut egui::Ui,
                           name: &str,
                           text: &str,
                           add: &mut dyn FnMut(&mut egui::Ui)| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(44.0);
                        ui.vertical(|ui| {
                            ui.set_max_width((ui.available_width() - 230.0).max(100.0));
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                RichText::new(name).font(theme::font_display(theme::TYPE_BODY)),
                            );
                            crate::kit::note(ui, text);
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
                    });
                };
                row(
                    ui,
                    "Audio tracks",
                    "Which tracks of your recording it is on",
                    &mut |ui| {
                        crate::settings_ui::tracks(ui, &mut tracks);
                    },
                );
                row(
                    ui,
                    "Delay",
                    "Holds the sound back until it fits the picture",
                    &mut |ui| {
                        ui.allocate_ui(Vec2::new(130.0, crate::kit::FIELD_H), |ui| {
                            crate::kit::number(
                                ui,
                                &mut delay,
                                0..=ferrous_audio::MAX_DELAY_MS,
                                "ms",
                            );
                        });
                    },
                );
                row(
                    ui,
                    "Hear it yourself",
                    "Through your headphones",
                    &mut |ui| {
                        ui.allocate_ui(Vec2::new(220.0, crate::kit::FIELD_H), |ui| {
                            let names =
                                ["Off", "Only you, not your viewers", "You and your viewers"];
                            crate::kit::dropdown(ui, "mon", names[monitor.min(2) as usize], |ui| {
                                for (i, name) in names.into_iter().enumerate() {
                                    ui.selectable_value(&mut monitor, i as _, name);
                                }
                            });
                        });
                    },
                );
            });
            if monitor != 0 && id == "desktop" {
                crate::kit::trouble(ui, "You already hear this PC's sound, so this will echo.");
            }
            if (tracks, monitor) != (t0, m0) {
                match id.as_str() {
                    "desktop" => {
                        self.settings.audio.desktop_tracks = tracks;
                        self.settings.audio.desktop_monitor = monitor;
                        settings_changed = true;
                    }
                    "mic" => {
                        self.settings.audio.mic_tracks = tracks;
                        self.settings.audio.mic_monitor = monitor;
                        settings_changed = true;
                    }
                    "soundboard" => {
                        self.settings.soundboard.channel.tracks = tracks;
                        self.settings.soundboard.channel.monitor = monitor;
                        settings_changed = true;
                    }
                    _ if extra.is_some() => {
                        if let Some(e) = self
                            .settings
                            .audio
                            .extra_inputs
                            .iter_mut()
                            .find(|e| e.id == id)
                        {
                            e.tracks = tracks;
                            e.monitor = monitor;
                        }
                        settings_changed = true;
                    }
                    _ => {
                        if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                            it.audio_tracks = tracks;
                            it.audio_monitor = monitor;
                        }
                    }
                }
            }
            if delay != d0 {
                match id.as_str() {
                    "desktop" => {
                        self.settings.audio.desktop_delay_ms = delay;
                        settings_changed = true;
                    }
                    "mic" => {
                        self.settings.audio.mic_delay_ms = delay;
                        settings_changed = true;
                    }
                    "soundboard" => {
                        self.settings.soundboard.channel.delay_ms = delay;
                        settings_changed = true;
                    }
                    _ if extra.is_some() => {
                        if let Some(e) = self
                            .settings
                            .audio
                            .extra_inputs
                            .iter_mut()
                            .find(|e| e.id == id)
                        {
                            e.delay_ms = delay;
                        }
                        settings_changed = true;
                    }
                    _ => {
                        if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                            it.audio_sync_ms = delay;
                        }
                    }
                }
            }
            match id.as_str() {
                "desktop" | "mic" | "soundboard" => {
                    let list = match id.as_str() {
                        "desktop" => &mut self.settings.audio.desktop_filters,
                        "mic" => &mut self.settings.audio.mic_filters,
                        _ => &mut self.settings.soundboard.channel.filters,
                    };
                    let before = list.clone();
                    crate::filters_ui::audio_filters(ui, &id, list, Some(&ch.filters));
                    settings_changed |= *list != before;
                }
                other if extra.is_some() => {
                    if let Some(e) = self
                        .settings
                        .audio
                        .extra_inputs
                        .iter_mut()
                        .find(|e| e.id == other)
                    {
                        let before = e.filters.clone();
                        crate::filters_ui::audio_filters(
                            ui,
                            other,
                            &mut e.filters,
                            Some(&ch.filters),
                        );
                        settings_changed |= e.filters != before;
                    }
                }
                other => {
                    let item_id: Option<u64> =
                        other.strip_prefix("source-").and_then(|n| n.parse().ok());
                    if let Some(item) = item_id.and_then(|i| self.item_mut(i)) {
                        crate::filters_ui::audio_filters(
                            ui,
                            other,
                            &mut item.audio_filters,
                            Some(&ch.filters),
                        );
                    }
                }
            }
        });
        if settings_changed {
            if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                self.toast(e.to_string(), true);
            }
            let _ = self
                .library
                .save_profile(&self.active.profile, &self.settings);
        }
        if !open {
            self.audio_props = None;
        }
    }

    #[allow(deprecated)]
    pub(super) fn toasts_overlay(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let mut clicked: Option<ToastAction> = None;
        let mut dismiss: Option<usize> = None;
        // Above the status bar, one section gap in from the edge.
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(
                Align2::RIGHT_BOTTOM,
                [
                    -theme::SPACE_L,
                    -(theme::status_bar_height() + theme::SPACE_S),
                ],
            )
            .show(ctx, |ui| {
                for (n, t) in self.toasts.iter().enumerate() {
                    // The success/error colour is the selected-row rail, not a border:
                    // the surface's separator is the one shadow (UI-POLISH §5).
                    let rail = if t.error { theme::live() } else { theme::ok() };
                    let shown = egui::Frame::new()
                        .fill(theme::surface())
                        .shadow(theme::shadow())
                        .corner_radius(CornerRadius::same(theme::radius_panel() as u8))
                        .inner_margin(egui::Margin::same(theme::SPACE_M as i8))
                        .show(ui, |ui| {
                            ui.set_max_width(theme::toast_width());
                            ui.label(&t.text);
                            if let Some(d) = &t.detail {
                                ui.label(
                                    RichText::new(d)
                                        .font(theme::font_ui(theme::TYPE_MICRO))
                                        .color(theme::muted()),
                                );
                            }
                            if let Some(a) = &t.action {
                                let label = match a {
                                    ToastAction::Undo => "↶ Undo".to_string(),
                                    ToastAction::Fix(f) => f.label().to_string(),
                                    ToastAction::Open { label, .. } => label.clone(),
                                    ToastAction::TallLayout => "Use it".to_string(),
                                    ToastAction::Reopen(_) => "↶ Undo".to_string(),
                                    ToastAction::UpdateNow(_) => "Update now".to_string(),
                                };
                                ui.horizontal(|ui| {
                                    if ui.button(label).clicked() {
                                        clicked = Some(a.clone());
                                        dismiss = Some(n);
                                    }
                                });
                            }
                        });
                    theme::selection_rail(
                        ui.painter(),
                        shown.response.rect,
                        theme::radius_panel(),
                        rail,
                    );
                    ui.add_space(theme::row_gap());
                }
            });
        if let Some(n) = dismiss {
            self.toasts.remove(n);
        }
        match clicked {
            Some(ToastAction::Undo) => self.undo_edit(),
            Some(ToastAction::Reopen(d)) => self.layout.open(d),
            Some(ToastAction::TallLayout) => {
                self.settings.ui.tall_layout = Some(true);
                self.shape_layout(false, true);
            }
            Some(ToastAction::Fix(f)) => self.apply_fix(f),
            Some(ToastAction::Open { url, .. }) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Some(ToastAction::UpdateNow(release)) => self.start_update_install(release, ctx),
            None => {}
        }
    }

    /// Progress for an in-app update download/install, in the same window style as the other
    /// confirm dialogs. The toast that started it is gone; this is the only feedback until the
    /// app restarts or a failure toast appears.
    pub(super) fn update_install_window(&mut self, ctx: &egui::Context) {
        let Some(install) = &self.update_install else {
            return;
        };
        let (version, downloaded, total, phase) = (
            install.version.clone(),
            install.downloaded,
            install.total,
            install.phase,
        );
        let fraction = if total > 0 {
            (downloaded as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        crate::sheet::confirm(
            ctx,
            "updating",
            "Updating Ferrous Studio",
            420.0,
            false,
            |ui| {
                ui.label(format!("Getting Ferrous Studio {version}…"));
                ui.label(
                    RichText::new(format!(
                        "{phase} — {} of {} MB",
                        downloaded / 1_048_576,
                        total / 1_048_576
                    ))
                    .small()
                    .color(theme::muted()),
                );
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .fill(theme::ok())
                        .show_percentage(),
                );
                ui.label(
                    RichText::new("Ferrous Studio then closes, installs it and opens again. Windows may ask for permission.")
                        .small()
                        .color(theme::muted()),
                );
            },
        );
    }

    /// Draws Eric's card and applies its reply.
    pub(super) fn eric_overlay(&mut self, ctx: &egui::Context) {
        let Some(advice) = self.eric_advice.clone() else {
            return;
        };
        if !self.eric_on_demand && (self.engine.is_streaming() || self.engine.is_recording()) {
            return;
        }
        let prefs = crate::eric::Prefs::from_settings(&self.settings);
        let dismissed = self.settings.ui.eric_dismissed;
        let held = advice
            .iter()
            .any(|a| a.severity != crate::helper::Severity::Tip);
        let continue_label =
            self.eric_gate
                .then_some(if held { "Go live anyway" } else { "Go live" });
        let sleepy = self.eric_sleepy.then_some(crate::eric::Mood::Sleepy);
        let mut reply = None;
        // Draggable: the first frame puts the card where the anchor used to (bottom-right, above the
        // status bar), and after that the person's own position wins and is remembered by the Area.
        let screen = ctx.content_rect();
        let home = egui::pos2(screen.right() - 16.0, screen.bottom() - 190.0);
        egui::Area::new(egui::Id::new("eric"))
            .movable(true)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .default_pos(home)
            .constrain(true)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                reply = crate::helper::eric_panel_with(
                    ui,
                    &advice,
                    prefs,
                    dismissed,
                    continue_label,
                    sleepy,
                );
            });
        match reply {
            Some(crate::helper::Reply::Fix(fix)) => {
                self.eric_gate = false;
                self.eric_sleepy = false;
                self.apply_eric_fix(fix);
            }
            Some(crate::helper::Reply::Dismiss) => {
                self.settings.ui.eric_dismissed = true;
                self.eric_probe = None;
                self.eric_advice = None;
                self.eric_gate = false;
                self.eric_sleepy = false;
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
            Some(crate::helper::Reply::Close) => {
                // A check still running would bring the card back.
                self.eric_probe = None;
                self.eric_advice = None;
                self.eric_gate = false;
                self.eric_sleepy = false;
            }
            Some(crate::helper::Reply::CheckNow) => self.start_eric_probes(),
            Some(crate::helper::Reply::Continue) => {
                self.eric_gate = false;
                self.eric_sleepy = false;
                self.eric_advice = None;
                self.perform(HotkeyAction::ToggleStreaming);
            }
            None => {}
        }
    }
}

impl FerrousApp {
    pub(super) fn preflight_window(&mut self, ctx: &egui::Context) {
        use crate::preflight::{Kind, Severity};
        let Some((kind, checks)) = &self.preflight else {
            return;
        };
        let kind = *kind;
        let checks = checks.clone();
        let (mut go, mut cancel, mut fix) = (false, false, None);
        let blocked = checks.iter().any(|c| c.severity == Severity::Error);
        let title = if kind == Kind::Stream {
            "Before you go live"
        } else {
            "Before you record"
        };
        let dismissed = crate::sheet::confirm(ctx, "preflight", title, 480.0, true, |ui| {
            crate::kit::note(
                ui,
                if blocked {
                    "Something needs fixing first."
                } else {
                    "Worth a look before you start."
                },
            );
            for c in &checks {
                let mark = crate::helper::severity_mark(match c.severity {
                    Severity::Error => crate::helper::Severity::Blocker,
                    Severity::Warn => crate::helper::Severity::Warning,
                });
                let action = c.fix.as_ref().map(|f| (f.label(), f.label()));
                if crate::helper::finding(ui, mark, &c.title, &c.detail, action).1 {
                    fix = c.fix.clone();
                }
            }
            ui.add_space(theme::SPACE_XS);
            let row = Vec2::new(ui.available_width(), 40.0);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let label = if kind == Kind::Stream {
                    "Go live anyway"
                } else {
                    "Record anyway"
                };
                go = crate::sheet::act(ui, label, true, !blocked);
                cancel |= crate::sheet::act(ui, "Cancel", false, true);
            });
        });
        if cancel || dismissed {
            self.preflight = None;
        } else if go {
            self.preflight = None;
            self.perform(if kind == Kind::Stream {
                HotkeyAction::ToggleStreaming
            } else {
                HotkeyAction::ToggleRecording
            });
        } else if let Some(f) = fix {
            self.apply_fix(f);
            // Look again, so a fixed problem disappears from the list.
            let again = self.run_preflight(kind);
            self.preflight = if again.is_empty() {
                None
            } else {
                Some((kind, again))
            };
        }
    }
}

/// Whether a source has what it needs to be worth adding.
fn can_add(source: &SourceConfig) -> bool {
    match source {
        SourceConfig::Image { path } => !path.as_os_str().is_empty(),
        SourceConfig::Media { input, .. } => !input.trim().is_empty(),
        SourceConfig::Browser { url, .. } => !url.trim().is_empty(),
        _ => true,
    }
}

/// A picked file names its source; anything else keeps the kind's name.
fn source_name(item: &ferrous_core::SceneItem) -> String {
    let stem = |p: &std::path::Path| p.file_stem().map(|s| s.to_string_lossy().into_owned());
    match &item.source {
        SourceConfig::Image { path } => stem(path),
        SourceConfig::Media { input, .. } if !input.contains("://") => {
            stem(std::path::Path::new(input))
        }
        SourceConfig::Scene { name } => Some(name.clone()),
        _ => None,
    }
    .unwrap_or_else(|| item.name.clone())
}
