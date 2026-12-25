// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

impl FerrousApp {
    /// Test-only: `FERROUS_DOCK_SCRUB` replaces the dock tree with the named dock(s) at startup.
    /// Values: `none`, `all`, `all-no-vertical`, `all-except:stats,performance`, a comma list of
    /// dock names, `multiview` (the separate window), or `link` (logged as not a dock). The applied
    /// list is logged; no user-facing path calls this.
    pub(super) fn apply_dock_scrub(&mut self, spec: &str) {
        use crate::layout::Dock;
        pub(super) fn dock(name: &str) -> Option<Dock> {
            Some(match name.trim().to_ascii_lowercase().as_str() {
                "preview" => Dock::Preview,
                "vertical" | "vertical-canvas" => Dock::Vertical,
                "scenes" => Dock::Scenes,
                "sources" => Dock::Sources,
                "controls" => Dock::Controls,
                "mixer" => Dock::Mixer,
                "transitions" => Dock::Transitions,
                "properties" => Dock::Properties,
                "stats" => Dock::Stats,
                "performance" => Dock::Performance,
                "tiktok" | "tiktok-live" => Dock::TikTok,
                "tiktok-chat" | "tiktok-live-chat" => Dock::TikTokChat,
                "soundboard" => Dock::Soundboard,
                // The WebView2 dock. The probe profile creates one custom dock with id 1.
                "browser" | "webview2" | "custom" => Dock::Custom(1),
                _ => return None,
            })
        }
        let all = [
            Dock::Scenes,
            Dock::Sources,
            Dock::Controls,
            Dock::Mixer,
            Dock::Transitions,
            Dock::Properties,
            Dock::Stats,
            Dock::Performance,
            Dock::TikTok,
            Dock::TikTokChat,
            Dock::Soundboard,
            Dock::Vertical,
        ];
        let lower = spec.trim().to_ascii_lowercase();
        if lower == "link" {
            log::warn!(
                "dock scrub: link has no standalone dock in this shell (Link rows live in \
                 Stats/Performance); no layout applied"
            );
            self.layout.replace_with(&[]);
            return;
        }
        if lower == "multiview" {
            self.layout.replace_with(&[]);
            self.settings.ui.preview_enabled = false;
            self.multiview_open = true;
            log::info!("dock scrub: applied [multiview] preview_enabled=false multiview=true");
            return;
        }
        let mut docks: Vec<Dock> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        if lower == "none" {
            // the empty floor
        } else if lower == "all" {
            docks.extend(all);
        } else if lower == "all-no-vertical" {
            docks.extend(all.into_iter().filter(|d| *d != Dock::Vertical));
        } else if let Some(rest) = lower.strip_prefix("all-except:") {
            docks.extend(all);
            for name in rest.split(',').filter(|n| !n.trim().is_empty()) {
                if let Some(d) = dock(name) {
                    docks.retain(|x| *x != d);
                } else {
                    unknown.push(name.trim().to_string());
                }
            }
        } else {
            for name in spec.split(',').filter(|n| !n.trim().is_empty()) {
                if let Some(d) = dock(name) {
                    if !docks.contains(&d) {
                        docks.push(d);
                    }
                } else {
                    unknown.push(name.trim().to_string());
                }
            }
        }
        for name in &unknown {
            log::warn!("dock scrub: unknown dock '{name}'");
        }
        let preview = docks.contains(&Dock::Vertical);
        self.settings.ui.preview_enabled = preview;
        self.layout.replace_with(&docks);
        let ids: Vec<&str> = docks.iter().map(|d| d.id()).collect();
        log::info!(
            "dock scrub: applied [{}] preview_enabled={} multiview={}",
            ids.join(","),
            preview,
            self.multiview_open
        );
    }

    pub(super) fn dock_contents(&mut self, ui: &mut egui::Ui, d: crate::docks::Dock) {
        use crate::docks::Dock;
        match d {
            Dock::Scenes => self.scenes_dock(ui),
            Dock::Sources => self.sources_dock(ui),
            Dock::Controls => self.controls_dock(ui),
            Dock::Mixer => self.mixer_dock(ui),
            Dock::Transitions => self.transitions_dock(ui),
            Dock::Soundboard => self.soundboard_dock(ui),
            Dock::Preview | Dock::Vertical => self.canvas_dock(ui, d),
            Dock::Custom(id) => self.custom_dock(ui, id),
            Dock::TikTok => {
                // Built on first use: see `FerrousApp::ensure_tiktok`.
                if !self.tiktok_built {
                    self.ensure_tiktok(ui.ctx());
                }
                match &mut self.tiktok {
                    Some(t) => {
                        let streaming = self.engine.is_streaming();
                        let host = ferrous_tiktok::PanelHost {
                            streaming: streaming
                                || self.starting.iter().any(|(k, _)| *k == StartKind::Stream)
                                || self.session_prompt.is_some(),
                            stream_connected: streaming,
                            chat_connected: t.chat.is_live(),
                            live_since: t.live_since(streaming),
                        };
                        let mut action = ferrous_tiktok::PanelAction::None;
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            widgets::dock_title(ui, "TikTok LIVE");
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    action = t.dock.ui(ui, &host);
                                });
                        });
                        match action {
                            ferrous_tiktok::PanelAction::GoLive => {
                                self.request_start(crate::preflight::Kind::Stream)
                            }
                            ferrous_tiktok::PanelAction::EndLive => {
                                if streaming {
                                    self.perform(HotkeyAction::ToggleStreaming)
                                } else {
                                    // A room can exist while the output is not streaming (creating, or
                                    // waiting for the key). End it explicitly; otherwise End LIVE is a
                                    // dead button in that state.
                                    t.pending = false;
                                    t.dock.stream_stopped();
                                }
                            }
                            ferrous_tiktok::PanelAction::Cancel => t.cancel_start(),
                            ferrous_tiktok::PanelAction::None => {}
                        }
                    }
                    None => {
                        ui.label(RichText::new("TikTok LIVE isn't available: its network helper couldn't start (see the log).").small().color(theme::muted()));
                    }
                }
            }
            Dock::TikTokChat => {
                if !self.tiktok_built {
                    self.ensure_tiktok(ui.ctx());
                }
                match &mut self.tiktok {
                    Some(t) => {
                        let account = t.dock.username();
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_min_height(ui.available_height());
                            t.chat.ui(ui, account.as_deref());
                        });
                    }
                    None => {
                        ui.label(RichText::new("TikTok LIVE Chat isn't available: its network helper couldn't start (see the log).").small().color(theme::muted()));
                    }
                }
            }
            Dock::Properties => {
                if self.selected.is_none() {
                    let text = "Click a source in the Sources list or in the picture, and its settings show here.";
                    let (icon, hue) = (crate::icons::Icon::Sliders, theme::hue::blue());
                    crate::kit::empty(ui, icon, hue, "Nothing selected", text, None);
                    return;
                }
                dock_page(ui, |ui| self.properties_dock(ui));
            }
            Dock::Stats => {
                // The engine's counters move at 1 Hz; rebuild the owned input (channel names, Link
                // vectors, destination rows) on that clock, not on every redraw.
                let now = Instant::now();
                if self.stats_gate.due(now, crate::docks::INPUT_PERIOD) {
                    let mixer = self.engine.mixer();
                    self.stats_data = crate::docks::StatsData {
                        channels: mixer
                            .channels()
                            .iter()
                            .map(|c| (c.name.lock().clone(), c.buffered_ms(), c.active()))
                            .collect(),
                        links: self.engine.link_stats(),
                        receivers: self.engine.link_receivers(),
                        destinations: self.engine.destination_status(),
                    };
                }
                let status = self.engine.status();
                let sys = self.engine.system();
                let data = &self.stats_data;
                let input = crate::docks::StatsInput {
                    status: &status,
                    sys: &sys,
                    destinations: &data.destinations,
                    record_kbps_setting: match self.settings.effective_record_encoder().rate_control
                    {
                        ferrous_core::RateControl::Cbr | ferrous_core::RateControl::Vbr => {
                            self.settings.effective_record_encoder().bitrate_kbps
                        }
                        _ => 40_000,
                    },
                    replay_active: self.engine.is_replay_active(),
                    channels: &data.channels,
                    links: &data.links,
                    receivers: &data.receivers,
                    remote_clients: self.remote.as_ref().map(|r| r.server.client_count()),
                    fps_target: self.settings.video.fps,
                    gpu_priority: self.settings.video.gpu_priority,
                };
                crate::docks::stats_dock(ui, &input, &mut self.settings.ui, &mut self.smooth);
                self.want_tick(crate::docks::INPUT_PERIOD);
            }
            Dock::Performance => {
                // Same 1 Hz owned-input clock: the perf map and the per-source name strings were
                // cloned every tick before.
                let now = Instant::now();
                if self.perf_gate.due(now, crate::docks::INPUT_PERIOD) {
                    let perf = self.engine.perf();
                    let only_current = self.settings.ui.perf_current_scene_only;
                    let program = self.scenes.current;
                    let mut rows = Vec::new();
                    for (si, sc) in self.scenes.scenes.iter().enumerate() {
                        if only_current && si != program && si != self.edit_index() {
                            continue;
                        }
                        for it in &sc.items {
                            if let Some(p) = perf.get(&it.id) {
                                rows.push(crate::docks::PerfRow {
                                    id: it.id,
                                    scene: sc.name.clone(),
                                    name: it.name.clone(),
                                    kind: it.source.kind_label(),
                                    look: sources::source_look(&it.source),
                                    perf: p.clone(),
                                });
                            }
                        }
                    }
                    self.perf_rows = rows;
                }
                let sys = self.engine.system();
                let outputs = self.engine.output_pids();
                let status = self.engine.status();
                let rows = &self.perf_rows;
                crate::docks::perf_dock(
                    ui,
                    &mut self.perf_state,
                    rows,
                    &outputs,
                    &sys,
                    &status,
                    &mut self.settings.ui,
                    &mut self.smooth,
                );
                self.want_tick(crate::docks::INPUT_PERIOD);
            }
        }
    }

    fn layout_has_transitions(&self, tree: &egui_stack::DockState<crate::layout::Dock>) -> bool {
        tree.iter_all_tabs()
            .any(|(_, d)| *d == crate::layout::Dock::Transitions)
    }

    /// Every card is a dock: drag a tab to snap it beside, above, below or
    /// into another dock, or out of the window to float it.
    pub(super) fn dock_area(&mut self, ui: &mut egui::Ui) {
        let mut style = crate::layout::style(ui.style().as_ref());
        // The dock tile's left edge shares the chrome's 12 pt gutter, so the
        // status bar's first token lines up with the dock above it
        // (docs/archive/UI-POLISH.md §6.4). `layout::style` defaults the area to a tighter
        // 4; the docks lane owns that default, the call site is here.
        style.dock_area_padding = Some(egui::Margin::ZERO);
        let locked = self.settings.ui.lock_layout || self.settings.ui.simple_mode;
        let mates = self.layout.mates();
        // The canvas header's centred mode switch reserves its width in the tab title, so a long
        // title ellipsises before it rather than running under the control. One instance for this
        // frame's dock tree (and its floating windows).
        let switch_font = theme::font_ui(theme::TYPE_BODY);
        let switch_w = crate::settings_ui::segmented_width(
            ui,
            &["Landscape", "Vertical", "Both"],
            &switch_font,
            theme::SPACE_L,
        );
        let painter = crate::layout::TabPainter {
            // Studio mode's Preview is the Program view, not an editable canvas: no switch, no
            // reserved gap.
            center_reserve_w: if self.studio_mode { 0.0 } else { switch_w },
        };
        let mut tree = std::mem::replace(
            &mut self.layout.tree,
            egui_stack::DockState::new(Vec::new()),
        );
        // Every dock keeps its tab header, even alone in its tile: it names the dock, carries the
        // close/float actions and is the drag handle. The exception is the Preview on its own: a
        // picture needs no title, and the height is better spent on the picture.
        for (_, leaf) in tree.iter_leaves_mut() {
            leaf.tab_bar_hidden = leaf.tabs() == [crate::layout::Dock::Preview];
        }
        self.transitions_open = self.layout_has_transitions(&tree);
        let mut viewer = DockViewer {
            app: self,
            mates,
            closed: Vec::new(),
            locked,
        };
        egui_stack::DockArea::new(&mut tree)
            .id(egui::Id::new("ember_docks"))
            .style(style)
            // The tab strip is chrome, not the crate's default: 12 pt title inset, the close
            // action in a 20 pt column, a 2 pt accent underline under the active tab
            // (docs/archive/UI-POLISH.md §6.6; the painter lives in `layout.rs`).
            .painter(&painter)
            .hidable_tab_bars(true)
            .tab_context_menus(false)
            .draggable_tabs(!locked)
            .show_close_buttons(!locked)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_window_collapse_buttons(false)
            .show_inside(ui, &mut viewer);
        let closed = std::mem::take(&mut viewer.closed);
        self.layout.tree = tree;
        for (d, mate) in closed {
            if let Some(m) = mate {
                self.layout.set_anchor(d, m);
            }
        }
        // A mode change that happened while the tree was shown (the switch lives in a canvas
        // header, inside it) edits the live tree now; one frame later the new canvas is on screen.
        if let Some(want) = self.pending_canvas_layout.take() {
            set_canvas_layout(&mut self.layout, &want, self.viewport.x);
        }
        if self.dock_scrub.is_none() {
            self.layout.ensure_preview();
        }
        // `DockArea` changes the tree in place (tab drags and drops, splits, tab switches,
        // floating-window moves), outside the `Layout` helpers. Rather than diff the whole tree,
        // any input event this frame may have done so: mark it, so the layout is re-serialised
        // only on frames the user actually interacted with.
        if ui.input(|i| !i.events.is_empty()) {
            self.layout.mark_dirty();
        }
        if self.dock_scrub.is_none() {
            self.layout.store(&mut self.settings.ui);
        }
    }
}

/// A dock that scrolls when its content is taller than it is.
fn dock_page(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("dock_page")
        .auto_shrink([false, false])
        .show(ui, add);
}

/// The header of the dock whose body `ui` is, for a dock that keeps tools beside its title. Drawn
/// from the body (which comes after the header), so the tools are on top of it and get its clicks.
/// Only when the dock is alone in its tile (`FerrousApp::header_free`).
pub(super) fn header_bar(ui: &egui::Ui) -> Rect {
    let body = ui.max_rect();
    let pad = theme::pad();
    let top = body.top() - crate::layout::BODY_TOP;
    Rect::from_min_max(
        egui::pos2(body.left() - pad, top - theme::tab_height()),
        egui::pos2(body.right() + pad, top),
    )
}

/// The room at a header's right end for the dock library's close button and grip.
pub(super) const GRIP_W: f32 = 44.0;

pub(super) struct DockViewer<'a> {
    app: &'a mut FerrousApp,
    /// Each dock's panel-mate at the start of the frame.
    mates: std::collections::HashMap<crate::layout::Dock, crate::layout::Dock>,
    closed: Vec<(crate::layout::Dock, Option<crate::layout::Dock>)>,
    locked: bool,
}

impl DockViewer<'_> {
    /// Whether this canvas dock's header carries the output switch. The Preview alone in its tile
    /// has no header; its switch is in the bar under the picture.
    fn preview_has_header(&self, tab: &crate::layout::Dock) -> bool {
        match tab {
            crate::layout::Dock::Preview => self.mates.contains_key(tab),
            crate::layout::Dock::Vertical => true,
            _ => false,
        }
    }
}

/// Height of the strip along the top of a tile without a header that still drags it. As tall as the
/// air above the preview picture, so it never covers the picture.
pub const DRAG_STRIP_H: f32 = 8.0;

impl egui_stack::TabViewer for DockViewer<'_> {
    type Tab = crate::layout::Dock;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(("dock", tab.id()))
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        use crate::layout::Dock;
        let name: egui::WidgetText = match tab {
            Dock::Preview if self.app.studio_mode => "Studio Mode".into(),
            Dock::Preview if self.app.editing_vertical() => "Preview: Vertical".into(),
            Dock::Properties => match self.app.selected.and_then(|id| {
                self.app
                    .item_mut(id)
                    .map(|i| i.source.kind_label().to_string())
            }) {
                Some(kind) => format!("Properties · {kind}").into(),
                None => "Properties".into(),
            },
            Dock::Vertical => match self.app.vertical_size() {
                Some((w, h)) => format!("Vertical Canvas · {}×{}", w as u32, h as u32).into(),
                None => "Vertical Canvas".into(),
            },
            Dock::Custom(id) => match self
                .app
                .settings
                .ui
                .custom_docks
                .iter()
                .find(|c| c.id == *id)
            {
                Some(c) => c.name.clone().into(),
                None => "Custom Dock".into(),
            },
            d => d.title().into(),
        };
        RichText::new(name.text())
            .font(theme::font_display(theme::TYPE_TITLE))
            .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        self.app.header_free = !self.mates.contains_key(tab);
        // The canvas docks carry the output-mode switch in their header, centred between the tab
        // title and the close/grip actions. Drawn as a foreground area over the tab bar; the tab
        // painter reserves its width so the title ellipsises first.
        if self.preview_has_header(tab) && !self.app.studio_mode {
            let bar = header_bar(ui);
            // One live control for the one `Settings.output`: the Preview owns it whenever that
            // dock is open (in `Both` both headers are on screen), otherwise the canvas that is
            // (a vertical-only layout closes the Preview). The other header echoes the same value
            // read-only, so the two can never disagree - both read the one settings value.
            let owner =
                canvas_switch_owner(*tab, self.app.layout.is_open(crate::layout::Dock::Preview));
            if owner == *tab {
                self.app.canvas_header_switch(ui, bar, *tab);
            } else {
                canvas_output_echo_ui(
                    ui,
                    &self.app.settings,
                    bar,
                    egui::Id::new(("canvas_header_output_echo", tab.id())),
                );
            }
        }
        // The tab body paints the flat glass film; this adds the concept's top-to-bottom falloff
        // and lit top/left edge before the content, so it sits behind rows and controls.
        theme::glass_body(ui.painter(), ui.max_rect(), theme::radius());
        if let crate::layout::Dock::Custom(id) = *tab {
            self.app.custom_dock(ui, id);
        } else if tab.is_canvas() {
            self.app.canvas_dock(ui, *tab);
        } else {
            theme::in_dock(|| self.app.dock_contents(ui, *tab));
        }
    }

    fn tab_style_override(
        &self,
        tab: &Self::Tab,
        global: &egui_stack::TabStyle,
    ) -> Option<egui_stack::TabStyle> {
        // The preview and the LIVE chat's coloured top run to their tile's edges.
        use crate::layout::Dock;
        matches!(tab, Dock::Preview | Dock::TikTokChat).then(|| {
            let mut style = global.clone();
            style.tab_body.inner_margin = egui::Margin::ZERO;
            if *tab == Dock::Preview {
                style.tab_body.bg_fill = theme::bg();
            }
            style
        })
    }

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        self.app.layout.can_close(*tab) && !self.locked
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> egui_stack::tab_viewer::OnCloseResponse {
        if !self.app.layout.can_close(*tab) {
            return egui_stack::tab_viewer::OnCloseResponse::Ignore;
        }
        self.closed.push((*tab, self.mates.get(tab).copied()));
        egui_stack::tab_viewer::OnCloseResponse::Close
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        // Scenes and Sources scroll their own lists, so their toolbars stay pinned at the bottom.
        if tab.is_canvas()
            || matches!(
                tab,
                crate::layout::Dock::Scenes | crate::layout::Dock::Sources
            )
        {
            [false, false]
        } else {
            [false, true]
        }
    }
}
