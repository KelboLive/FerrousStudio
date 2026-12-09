//! Auxiliary windows and overlays: projectors, pre-flight, add-source, reports and toasts.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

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
        let result = {
            let probe = self.probe.lock().clone();
            let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
            let status = self.engine.status();
            let inputs = crate::diagnostics::Inputs {
                settings: &self.settings,
                probe: &probe,
                monitors: &self.monitors,
                scenes: &self.scenes.scenes,
                renderer: &status.renderer,
                fps: status.fps,
                lagged_frames: status.lagged_frames,
                recording: status.recording.active,
                recording_path: status.recording_path.as_deref(),
                streaming: status.streaming.active,
                ffmpeg: &ffmpeg,
            };
            crate::report::save_bundle(&inputs)
        };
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

    /// Draws the Add Source window and carries out what it asks for.
    pub(super) fn add_source_window(&mut self, ctx: &egui::Context) {
        use crate::add_source::{Catalog, Existing, Kind, Outcome};
        if !self.add_source.open {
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
        let other_scenes = self.scenes.scenes.iter().any(|s| s.name != own);
        let recent = self.settings.ui.recent_sources.clone();
        let cat = Catalog {
            recent: &recent,
            existing: &existing,
            plugins: &plugins,
            obs: obs.as_deref(),
            other_scenes,
        };
        let outcome = crate::add_source::show(ctx, &mut self.add_source, &cat);
        let visible = self.add_source.visible;
        let added = match outcome {
            Outcome::None => None,
            Outcome::New(kind, name) => {
                let made = self.make_source(&kind);
                if made.is_some() {
                    let r = &mut self.settings.ui.recent_sources;
                    r.retain(|k| *k != kind.key());
                    r.insert(0, kind.key());
                    r.truncate(8);
                }
                made.map(|(default, cfg)| (name.unwrap_or(default), cfg))
            }
            Outcome::Existing(id) => {
                // A source already in a scene is shown again as a clone of it.
                let original = self
                    .scenes
                    .scenes
                    .iter()
                    .flat_map(|s| &s.items)
                    .find(|i| i.id == id)
                    .map(|i| i.name.clone());
                original.map(|n| (format!("{n} (clone)"), SourceConfig::Clone { source: id }))
            }
        };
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
        egui::Window::new("Resize output").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.label(format!("Set the canvas (base resolution) to {w} × {h}?"));
            ui.label(RichText::new("Sources keep their positions and sizes. Stop streaming and recording first if you can: outputs restart.").small().color(theme::muted()));
            ui.horizontal(|ui| {
                if ui.button("Resize").clicked() {
                    let mut new = self.settings.clone();
                    new.video.base_width = w;
                    new.video.base_height = h;
                    match self.engine.apply_settings(new.clone()) {
                        Ok(()) => self.settings = new,
                        Err(e) => self.toast(format!("Can't resize now: {e}"), true),
                    }
                    done = true;
                }
                if ui.button("Cancel").clicked() {
                    done = true;
                }
            });
        });
        if done {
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
        egui::Window::new("Go live").collapsible(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).default_width(460.0).show(ctx, |ui| {
            ui.label("These destinations issue a new server URL and stream key for every LIVE session. Paste this session's details (they aren't saved).");
            match tiktok_pending {
                true => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Creating your TikTok LIVE room: the server URL and stream key fill in by themselves.");
                    });
                }
                false if tiktok_on => {
                    ui.label(RichText::new("TikTok's server URL and stream key come from the TikTok LIVE dock.").small().color(theme::muted()));
                }
                false => {
                    ui.label(RichText::new("TikTok: open LIVE Studio or LIVE Center on tiktok.com, set up your LIVE, then copy the Server URL and Stream Key. Or sign in once in the TikTok LIVE dock and they fill in by themselves.").small().color(theme::muted()));
                }
            }
            for (name, server, key) in entries.iter_mut() {
                ui.add_space(6.0);
                ui.label(RichText::new(name.as_str()).strong());
                ui.add(egui::TextEdit::singleline(server).hint_text("Server URL (rtmp://…)").desired_width(f32::INFINITY));
                ui.add(egui::TextEdit::singleline(key).hint_text("Stream key").password(true).desired_width(f32::INFINITY));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = entries.iter().all(|(_, s, k)| !s.trim().is_empty() && !k.trim().is_empty());
                if ui.add_enabled(ready, egui::Button::new(RichText::new("Go Live").strong()).fill(theme::live())).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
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
            self.start_in_background(StartKind::Stream, move |c| {
                match c.start_streaming_as(&keys, main) {
                    Ok(()) => ("Going live…".into(), false),
                    Err(e) => (format!("Couldn't start stream: {e}"), true),
                }
            });
        } else if cancel {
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
        let Some(w) = &mut self.obs_wizard else {
            return;
        };
        match w.ui(ctx) {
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
                                    results.push(Done::Collection { name, report });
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
        egui::Window::new("Imported from OBS")
            .open(&mut open)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Created scene collection \"{name}\": {} scenes, {} sources, {} filters.",
                    r.scenes, r.items, r.filters
                ));
                if r.skipped.is_empty() {
                    ui.colored_label(theme::ok(), "Everything was imported.");
                } else {
                    ui.label(RichText::new("Needs attention:").strong());
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for s in &r.skipped {
                                ui.label(RichText::new(format!("• {s}")).small());
                            }
                        });
                }
            });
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
        egui::Window::new("Rename audio source")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(260.0));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        let Some(apply) = done else { return };
        let (id, name) = (id.clone(), buf.trim().to_string());
        self.mixer_rename = None;
        if !apply {
            return;
        }
        match id.as_str() {
            "desktop" => self.settings.audio.desktop_name = name,
            "mic" => self.settings.audio.mic_name = name,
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

    /// View → Docks → Custom Browser Docks…: add, rename, re-point or
    /// remove docks that show a web page.
    pub(super) fn custom_docks_window(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.dock_editor.as_mut() else {
            return;
        };
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        egui::Window::new("Custom Browser Docks").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.set_min_width(600.0);
            ui.label(
                RichText::new("Each one becomes a dock you can snap anywhere, like the built-in ones. Sign-ins (e.g. to chat) are remembered.")
                    .small()
                    .color(theme::muted()),
            );
            ui.add_space(6.0);
            let mut remove = None;
            egui::Grid::new("custom_docks").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                if !draft.is_empty() {
                    ui.label(RichText::new("Dock name").small().strong());
                    ui.label(RichText::new("URL").small().strong());
                    ui.end_row();
                }
                for (i, d) in draft.iter_mut().enumerate() {
                    ui.add_sized([150.0, 24.0], egui::TextEdit::singleline(&mut d.name));
                    ui.add_sized([390.0, 24.0], egui::TextEdit::singleline(&mut d.url).hint_text("https://…"));
                    if ui.small_button("🗑").on_hover_text("Remove this dock").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                draft.remove(i);
            }
            if draft.is_empty() {
                ui.label(RichText::new("No custom docks yet.").small().color(theme::muted()));
            }
            ui.add_space(4.0);
            let next_id = draft.iter().map(|d| d.id).chain(self.settings.ui.custom_docks.iter().map(|d| d.id)).max().unwrap_or(0) + 1;
            ui.horizontal(|ui| {
                if ui.button("+ Add dock").clicked() {
                    draft.push(ferrous_core::CustomDock { id: next_id, name: format!("Dock {}", draft.len() + 1), url: String::new() });
                }
                ui.menu_button("+ Common…", |ui| {
                    for (name, url, tip) in [
                        ("Twitch Chat", "https://www.twitch.tv/popout/CHANNEL/chat?darkpopout", "Replace CHANNEL with your channel name"),
                        ("Twitch Activity Feed", "https://dashboard.twitch.tv/popout/u/CHANNEL/stream-manager/activity-feed", "Replace CHANNEL with your channel name"),
                        ("YouTube Live Chat", "https://www.youtube.com/live_chat?is_popout=1&v=VIDEO_ID", "Replace VIDEO_ID with your stream's video id"),
                    ] {
                        if ui.button(name).on_hover_text(tip).clicked() {
                            draft.push(ferrous_core::CustomDock { id: next_id, name: name.into(), url: url.into() });
                            ui.close();
                        }
                    }
                });
            });
            ui.label(RichText::new("StreamElements, Streamlabs and other services give you a dock or popout URL in their dashboards.").small().color(theme::muted()));
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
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
        let title = format!("Audio: {}", ch.name.lock());
        egui::Window::new(title)
            .id(egui::Id::new(("audio_props", &id)))
            .open(&mut open)
            .default_width(380.0)
            .show(ctx, |ui| {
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
                    (_, Some(e)) => (e.tracks, e.monitor),
                    _ => item_id
                        .and_then(|i| self.item_mut(i))
                        .map(|it| (it.audio_tracks, it.audio_monitor))
                        .unwrap_or((1, 0)),
                };
                let mut delay = match (id.as_str(), &extra) {
                    ("desktop", _) => self.settings.audio.desktop_delay_ms,
                    ("mic", _) => self.settings.audio.mic_delay_ms,
                    (_, Some(e)) => e.delay_ms,
                    _ => item_id
                        .and_then(|i| self.item_mut(i))
                        .map(|it| it.audio_sync_ms)
                        .unwrap_or(0),
                };
                let d0 = delay;
                let (t0, m0) = (tracks, monitor);
                widgets::section_title(ui, "Tracks");
                ui.horizontal(|ui| {
                    for t in 0..6 {
                        let mut on = tracks & (1 << t) != 0;
                        if ui.checkbox(&mut on, format!("{}", t + 1)).changed() {
                            tracks ^= 1 << t;
                        }
                    }
                });
                widgets::section_title(ui, "Sync offset");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut delay)
                            .range(0..=ferrous_audio::MAX_DELAY_MS)
                            .speed(5)
                            .suffix(" ms"),
                    );
                    ui.label(
                        RichText::new("Holds this audio back to line it up with the picture.")
                            .small()
                            .color(theme::muted()),
                    );
                });
                widgets::section_title(ui, "Monitoring");
                egui::ComboBox::from_id_salt("mon")
                    .selected_text(
                        ["Off", "Monitor only (mute output)", "Monitor and output"]
                            [monitor.min(2) as usize],
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut monitor, 0, "Off");
                        ui.selectable_value(&mut monitor, 1, "Monitor only (mute output)");
                        ui.selectable_value(&mut monitor, 2, "Monitor and output");
                    });
                if monitor != 0 && id == "desktop" {
                    ui.colored_label(
                        theme::warn(),
                        "Monitoring desktop audio on the same device will echo.",
                    );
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
                ui.separator();
                widgets::section_title(ui, "Filters");
                match id.as_str() {
                    "desktop" | "mic" => {
                        let list = if id == "desktop" {
                            &mut self.settings.audio.desktop_filters
                        } else {
                            &mut self.settings.audio.mic_filters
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
            Some(ToastAction::Fix(f)) => self.apply_fix(f),
            Some(ToastAction::Open { url, .. }) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            None => {}
        }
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
        let continue_label = self.eric_gate.then_some("Go live anyway");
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
                self.eric_advice = None;
                self.eric_gate = false;
                self.eric_sleepy = false;
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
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

/// The preflight row's cue: the visible glyph and the word its accessible name carries. The glyph is
/// the visible, non-colour cue; the word is what a screen reader hears, so the red/amber ink is
/// never the only signal.
fn preflight_cue(severity: crate::preflight::Severity) -> (&'static str, &'static str) {
    match severity {
        crate::preflight::Severity::Error => ("⛔", "error"),
        crate::preflight::Severity::Warn => ("⚠", "warning"),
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
        egui::Window::new(if kind == Kind::Stream {
            "Before you go live"
        } else {
            "Before you record"
        })
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([460.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(if blocked {
                    "Something needs fixing first:"
                } else {
                    "Worth a look before you start:"
                })
                .strong(),
            );
            ui.add_space(4.0);
            for c in &checks {
                let (glyph, word) = preflight_cue(c.severity);
                let color = if c.severity == Severity::Error {
                    theme::live()
                } else {
                    theme::warn()
                };
                ui.horizontal_top(|ui| {
                    let icon = ui.label(RichText::new(glyph).color(color).size(18.0));
                    // The glyph is the visible cue; the word is what is announced.
                    icon.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, word));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.title).strong());
                        ui.label(RichText::new(&c.detail).small().color(theme::muted()));
                        if let Some(f) = &c.fix {
                            if ui.button(f.label()).clicked() {
                                fix = Some(f.clone());
                            }
                        }
                    });
                });
                ui.add_space(6.0);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if kind == Kind::Stream {
                        "Go live anyway"
                    } else {
                        "Record anyway"
                    };
                    if ui
                        .add_enabled(!blocked, egui::Button::new(label))
                        .on_disabled_hover_text("Fix the ⛔ items first.")
                        .clicked()
                    {
                        go = true;
                    }
                });
            });
        });
        if cancel {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preflight::Severity;

    /// The preflight row's glyph and the word it announces: the red/amber ink is never the only cue,
    /// and a screen reader hears a word instead of a punctuation glyph.
    #[test]
    fn preflight_cues_carry_a_word() {
        assert_eq!(preflight_cue(Severity::Error), ("⛔", "error"));
        assert_eq!(preflight_cue(Severity::Warn), ("⚠", "warning"));
    }
}
