//! Ready-made egui dock for TikTok LIVE.
//!
//! This is a thin view over [`crate::service::TikTokService`]: the headless service owns sign-in,
//! room state, category search and the chat feed, while this module only renders it and forwards
//! clicks as commands. A non-egui host (the Qt bridge) uses the service directly.
//!
//! Drop `dock.ui(ui, &host)` into any Ferrous dock/tile body. The host additionally calls:
//!
//! ```ignore
//! // Start Streaming pressed:
//! if dock.tiktok_enabled() { dock.request_start(); /* hold the output back */ }
//! // every frame while waiting:
//! if let Some(res) = dock.poll_start() {
//!     match res {
//!         Ok(c)  => { set_custom_rtmp(&c.server, &c.key); start_output(); }
//!         Err(e) => show_error(e),
//!     }
//! }
//! // output stopped, or failed to connect:
//! dock.stream_stopped();
//! // app exit (from a non-async thread):
//! dock.end_blocking();
//! ```
//!
//! All network work runs on the Tokio runtime handle you pass in; the UI thread never blocks.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use egui::{pos2, vec2, Align2, Color32, Rect, Sense, Vec2};

use crate::{
    api::Category,
    error::Result,
    look::{button, button_width, line, mix, Button, Icon, Look, SOFT, SUB, WHITE},
    service::{AccountState, LiveStatus, ServiceEvent, TikTokService},
};

pub use crate::service::{DockConfig, DockSettings, REAUTH, SHUTDOWN_END_WAIT};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const ACCESS_URL: &str = "https://tiktok.com/falcon/live_g/live_access_pc_apply/result/index.html?id=GL6399433079641606942&lang=en-US";

pub struct TikTokDock {
    ctx: egui::Context,
    service: Arc<TikTokService>,
    suggestions: Vec<Category>,
    show_suggestions: bool,
    search_edited: Option<Instant>,
    last_searched: String,
    /// The app's fonts, icons and colours.
    pub look: Look,
}

impl TikTokDock {
    pub fn new(
        ctx: egui::Context,
        rt: tokio::runtime::Handle,
        store: Arc<dyn crate::store::TokenStore>,
        settings: DockSettings,
        cfg: DockConfig,
    ) -> Self {
        let repaint = ctx.clone();
        let service = Arc::new(TikTokService::new_with_notify(
            rt,
            store,
            settings,
            cfg,
            Arc::new(move || repaint.request_repaint()),
        ));
        Self {
            ctx,
            service,
            suggestions: Vec::new(),
            show_suggestions: false,
            search_edited: None,
            last_searched: String::new(),
            look: Look::default(),
        }
    }

    // ───────────────────────── host-facing API ─────────────────────────

    pub fn tiktok_enabled(&self) -> bool {
        self.service.settings().enabled
    }

    /// Signed in and the account is allowed to go live.
    pub fn is_ready(&self) -> bool {
        self.service.snapshot().account.is_ready()
    }

    /// The signed-in account's TikTok @handle (without the @), once known.
    pub fn username(&self) -> Option<String> {
        self.service.snapshot().account.username()
    }

    pub fn is_live(&self) -> bool {
        self.service.snapshot().status == crate::service::LiveStatus::Live
    }

    /// A room creation is in flight (Start Streaming should keep holding the output back).
    pub fn is_starting(&self) -> bool {
        self.service.snapshot().status == crate::service::LiveStatus::Starting
    }

    /// Whether the stored sign-in was rejected and the person has to sign in again.
    pub fn needs_sign_in(&self) -> bool {
        self.service.snapshot().account.needs_sign_in()
    }

    /// Begin creating the LIVE room. Hold the output back until `poll_start` yields.
    pub fn request_start(&mut self) {
        self.pump();
        self.service.go_live();
    }

    /// Cancel an in-flight room creation. The worker may still be in its HTTP call; it notices the
    /// new generation, ends any room it created, and discards its result. The next `request_start`
    /// is then free to create a fresh room.
    pub fn cancel_start(&mut self) {
        self.pump();
        self.service.cancel_start();
    }

    /// `Some` exactly once per `request_start`, when the room is ready (or failed).
    pub fn poll_start(&mut self) -> Option<Result<crate::service::RtmpCredentials>> {
        self.pump();
        self.service.take_start_result()
    }

    /// Call when the output stops, or fails to connect. Safe to call when not live.
    pub fn stream_stopped(&mut self) {
        self.pump();
        self.service.stream_stopped();
    }

    /// For app shutdown, from a non-async thread. Ends the room and waits (max 10 s).
    pub fn end_blocking(&mut self) {
        let _ = self.end_blocking_within(Duration::from_secs(10));
    }

    /// End the room, waiting at most `wait` for Streamlabs to answer. Returns true when the room is
    /// confirmed ended (or there was none); on timeout the session id stays in memory and on disk so
    /// `recover_orphan` can close it next launch.
    pub fn end_blocking_within(&mut self, wait: Duration) -> bool {
        self.pump();
        let ended = self.service.end_blocking_within(wait);
        self.pump();
        ended
    }

    /// The current room settings (clone; the service owns them).
    pub fn settings(&self) -> DockSettings {
        self.service.settings()
    }

    // ───────────────────────── internals ─────────────────────────

    /// Apply finished background work. Called by `ui` and by the host-facing polls.
    fn pump(&mut self) {
        loop {
            let events = self.service.poll_events(64);
            if events.is_empty() {
                return;
            }
            for event in events {
                match event {
                    ServiceEvent::LoginUrl(url) => {
                        self.ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                    ServiceEvent::Categories {
                        query,
                        result: Ok(categories),
                    } => {
                        // Ignore a result the person has already typed past (the producer checks its
                        // own sequence, but the event may still be queued when a newer search starts).
                        if query == self.service.settings().category_name.trim() {
                            self.suggestions = categories;
                            self.show_suggestions = true;
                        }
                    }
                    ServiceEvent::State(snapshot)
                        if matches!(snapshot.account, crate::service::AccountState::SignedOut) =>
                    {
                        self.suggestions.clear();
                        self.show_suggestions = false;
                    }
                    _ => {}
                }
            }
        }
    }

    fn maybe_search(&mut self) {
        let Some(edited) = self.search_edited else {
            return;
        };
        let wait = SEARCH_DEBOUNCE.saturating_sub(edited.elapsed());
        if !wait.is_zero() {
            self.ctx.request_repaint_after(wait);
            return;
        }
        self.search_edited = None;
        let q = self.service.settings().category_name.trim().to_owned();
        if q.is_empty() || q == self.last_searched {
            return;
        }
        self.last_searched = q.clone();
        self.service.search_categories(&q);
    }

    // ───────────────────────── UI ─────────────────────────

    /// The TikTok LIVE panel. `host` says what the rest of Ferrous Studio is doing; the answer says
    /// what the person pressed (the app starts or stops the stream).
    pub fn ui(&mut self, ui: &mut egui::Ui, host: &PanelHost) -> PanelAction {
        self.pump();
        self.maybe_search();
        let snapshot = self.service.snapshot();
        let mut settings = snapshot.settings.clone();
        let mut action = PanelAction::None;
        let live = host.streaming && snapshot.status == LiveStatus::Live;
        // Cards stretched over a wide dock put each label far from its control.
        ui.set_max_width(ui.available_width().min(520.0));
        ui.spacing_mut().item_spacing.y = 10.0;
        let look = self.look.clone();

        let AccountState::Ready(info) = &snapshot.account else {
            self.sign_in_ui(ui, &snapshot.account);
            self.trouble_ui(ui, &snapshot.status);
            return action;
        };
        self.account_card(ui, info, host, live);
        match &snapshot.status {
            _ if live => {
                self.live_ui(ui, &settings, host);
                let ink = Color32::from_rgb(255, 156, 148);
                let r = wide_button(ui, &look, "End LIVE", Icon::Stop, look.card, ink, 46.0);
                if r.clicked() {
                    action = PanelAction::EndLive;
                }
                note(ui, &look, "Stops the stream and closes the room on TikTok.");
            }
            LiveStatus::Starting => {
                let what = "This usually takes a few seconds";
                working(ui, &look, "Creating your room", what);
                if wide_button(ui, &look, "Cancel", Icon::Close, look.card, WHITE, 42.0).clicked() {
                    action = PanelAction::Cancel;
                }
            }
            LiveStatus::Ending => working(ui, &look, "Closing your room", "Almost done"),
            _ => {
                ui.add_enabled_ui(!host.streaming, |ui| {
                    self.switch_card(ui, &mut settings);
                    self.details_ui(ui, &mut settings);
                });
                self.trouble_ui(ui, &snapshot.status);
                let ready = !host.streaming && settings.enabled && info.can_be_live;
                let red = Color32::from_rgb(255, 83, 71);
                let r = ui
                    .add_enabled_ui(ready, |ui| {
                        let ink = Color32::from_rgb(43, 4, 1);
                        wide_button(ui, &look, "Go LIVE on TikTok", Icon::Stream, red, ink, 48.0)
                    })
                    .inner;
                if r.clicked() {
                    action = PanelAction::GoLive;
                }
                let why = match (host.streaming, info.can_be_live, settings.enabled) {
                    (true, ..) => "You're streaming without TikTok. Stop the stream first.",
                    (_, false, _) => "TikTok has to give this account LIVE access first.",
                    (.., false) => "Turn on the switch above first.",
                    _ => "Same as Start Streaming. The room closes when you stop.",
                };
                note(ui, &look, why);
            }
        }
        self.apply_settings(settings, &snapshot.settings);
        action
    }

    fn apply_settings(&self, settings: DockSettings, current: &DockSettings) {
        if &settings != current {
            self.service.update_settings(|s| *s = settings);
        }
    }

    /// Not signed in: one thing to do, in the middle of the dock.
    fn sign_in_ui(&mut self, ui: &mut egui::Ui, account: &AccountState) {
        let look = self.look.clone();
        let (title, text): (&str, String) = match account {
            AccountState::SigningIn { .. } => (
                "Finish signing in",
                "Your browser has the sign-in page open. Come back here when you're done.".into(),
            ),
            AccountState::Checking => ("Checking your account", "This takes a moment.".into()),
            AccountState::Failed(why) => ("Couldn't reach your account", why.clone()),
            AccountState::Expired => ("Your sign-in ran out", REAUTH.into()),
            _ => (
                "Go live on TikTok from here",
                "Sign in once with the Streamlabs account that is linked to your TikTok.".into(),
            ),
        };
        ui.add_space((ui.available_height() * 0.5 - 150.0).clamp(12.0, 220.0));
        ui.vertical_centered(|ui| {
            ui.set_max_width(ui.available_width().min(340.0));
            let (tile, _) = ui.allocate_exact_size(Vec2::splat(60.0), Sense::hover());
            let p = ui.painter();
            match account {
                AccountState::SigningIn { .. } | AccountState::Checking => {
                    spinner(ui, &look, tile.center(), 34.0);
                }
                AccountState::Failed(_) | AccountState::Expired => {
                    p.rect_filled(tile, 18.0, Color32::from_rgb(70, 54, 28));
                    look.icon(p, tile.center(), 32.0, Icon::Warn, AMBER);
                }
                _ => {
                    p.rect_filled(tile, 18.0, Color32::from_rgb(86, 52, 64));
                    look.icon(p, tile.center(), 34.0, Icon::Camera, PINK);
                }
            }
            ui.add_space(6.0);
            paragraph(ui, title, look.strong(18.0), WHITE);
            ui.add_space(-4.0);
            paragraph(ui, &text, look.text(14.0), SUB);
            ui.add_space(6.0);
            let accent = |ui: &mut egui::Ui, text, icon| {
                wide_button(ui, &look, text, icon, look.accent, look.on_accent, 44.0).clicked()
            };
            let quiet = |ui: &mut egui::Ui, text, icon| {
                wide_button(ui, &look, text, icon, look.card, WHITE, 40.0).clicked()
            };
            match account {
                AccountState::SigningIn { url } => {
                    if let Some(url) = url {
                        if quiet(ui, "Copy the sign-in link", Icon::External) {
                            ui.ctx().copy_text(url.clone());
                        }
                    }
                    if quiet(ui, "Cancel", Icon::Close) {
                        self.service.sign_out();
                    }
                }
                AccountState::Checking => {}
                AccountState::Failed(_) => {
                    if accent(ui, "Try again", Icon::Retry) {
                        self.service.retry();
                    }
                    if quiet(ui, "Sign out", Icon::Close) {
                        self.service.sign_out();
                    }
                }
                // Trying again would send the token that was just refused.
                AccountState::Expired => {
                    if accent(ui, "Sign in again", Icon::External) {
                        self.service.sign_in();
                    }
                    if quiet(ui, "Sign out", Icon::Close) {
                        self.service.sign_out();
                    }
                }
                _ => {
                    if accent(ui, "Sign in with Streamlabs", Icon::External) {
                        self.service.sign_in();
                    }
                }
            }
        });
    }

    fn account_card(
        &self,
        ui: &mut egui::Ui,
        info: &crate::api::AccountInfo,
        host: &PanelHost,
        live: bool,
    ) {
        let look = &self.look;
        let name = info
            .user
            .as_ref()
            .and_then(|u| u.username.as_deref())
            .unwrap_or("your account");
        let r = card(ui, look, 66.0);
        let p = ui.painter();
        let c = pos2(r.left() + 36.0, r.center().y);
        p.circle_filled(c, 21.0, Color32::from_rgb(158, 198, 255));
        if live {
            p.circle_stroke(c, 24.0, egui::Stroke::new(2.4, PINK));
        }
        let letter: String = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        let ink = Color32::from_rgb(14, 22, 44);
        p.text(c, Align2::CENTER_CENTER, letter, look.strong(18.0), ink);
        let mut right = r.right() - 14.0;
        if !host.streaming {
            let w = button_width(p, look, "Sign out", false, 13.5);
            let b = Rect::from_center_size(pos2(right - w / 2.0, c.y), vec2(w, 34.0));
            let quiet = Button {
                text: "Sign out",
                icon: None,
                size: 13.5,
                fill: mix(look.card, WHITE, 0.07),
                ink: WHITE,
                radius: 10.0,
            };
            if button(ui, p, look, ui.scope_id().with("sign-out"), b, quiet).clicked() {
                self.service.sign_out();
            }
            right = b.left() - 10.0;
        }
        let x = r.left() + 68.0;
        let left = Align2::LEFT_CENTER;
        line(
            p,
            pos2(x, c.y - 10.0),
            left,
            &format!("@{name}"),
            look.strong(15.0),
            WHITE,
            right - x,
        );
        let (text, ink) = if live {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
            let since = host.live_since.map(|s| clock(s.elapsed()));
            (
                format!("Live for {}", since.unwrap_or_else(|| "a moment".into())),
                PINK,
            )
        } else if info.can_be_live {
            ("Ready for LIVE".into(), GREEN)
        } else {
            ("No LIVE access yet".into(), AMBER)
        };
        line(
            p,
            pos2(x, c.y + 10.0),
            left,
            &text,
            look.text(13.5),
            ink,
            right - x,
        );
        if !info.can_be_live {
            note(
                ui,
                look,
                "TikTok hasn't given this account LIVE access through Streamlabs yet.",
            );
            if wide_button(
                ui,
                look,
                "Ask TikTok for access",
                Icon::External,
                look.card,
                WHITE,
                40.0,
            )
            .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(ACCESS_URL));
            }
        }
    }

    fn switch_card(&self, ui: &mut egui::Ui, settings: &mut DockSettings) {
        let look = &self.look;
        let r = card(ui, look, 60.0);
        let what = (
            "Use TikTok for the next stream",
            "Creates the room and fills in the key",
        );
        switch(
            ui,
            look,
            r.shrink2(vec2(14.0, 0.0)),
            what,
            &mut settings.enabled,
        );
    }

    fn details_ui(&mut self, ui: &mut egui::Ui, settings: &mut DockSettings) {
        let look = self.look.clone();
        let n = settings.title.chars().count();
        let count = match n {
            0 => String::new(),
            1 => "1 character".into(),
            _ => format!("{n} characters"),
        };
        label(ui, &look, "Title", &count);
        field(
            ui,
            &look,
            &mut settings.title,
            "What's your LIVE about?",
            None,
        );

        label(ui, &look, "Category", "");
        let r = field(
            ui,
            &look,
            &mut settings.category_name,
            "Search games and topics",
            Some(Icon::Search),
        );
        if r.changed() {
            settings.category_id.clear(); // typed text invalidates the earlier pick
            self.search_edited = Some(Instant::now());
            self.show_suggestions = true;
        }
        let mut picked = None;
        if self.show_suggestions && !self.suggestions.is_empty() {
            let row = 34.0;
            let shown = (self.suggestions.len() as f32).min(5.5);
            egui::Frame::new()
                .fill(look.card)
                .corner_radius(12)
                .inner_margin(egui::Margin::same(5))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    egui::ScrollArea::vertical()
                        .max_height(row * shown)
                        .auto_shrink([false, true])
                        .show_rows(ui, row, self.suggestions.len(), |ui, rows| {
                            for c in &self.suggestions[rows] {
                                let size = vec2(ui.available_width(), row);
                                let (r, hit) = ui.allocate_exact_size(size, Sense::click());
                                let on = !c.game_mask_id.is_empty()
                                    && settings.category_id == c.game_mask_id;
                                hit.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::Role::Button,
                                        true,
                                        on,
                                        &c.full_name,
                                    )
                                });
                                if on || hit.hovered() || hit.has_focus() {
                                    ui.painter().rect_filled(
                                        r,
                                        9.0,
                                        mix(look.card, look.accent, 0.28),
                                    );
                                }
                                let at = pos2(r.left() + 10.0, r.center().y);
                                let font = look.text(14.5);
                                line(
                                    ui.painter(),
                                    at,
                                    Align2::LEFT_CENTER,
                                    &c.full_name,
                                    font,
                                    WHITE,
                                    r.width() - 20.0,
                                );
                                if hit.clicked() {
                                    picked = Some(c.clone());
                                }
                            }
                        });
                });
        }
        if let Some(c) = picked {
            settings.category_name = c.full_name;
            settings.category_id = c.game_mask_id;
            self.last_searched = settings.category_name.clone();
            self.show_suggestions = false;
        }
        if settings.category_id.is_empty() {
            label(
                ui,
                &look,
                "Nothing picked yet, so TikTok will use \"Other\".",
                "",
            );
        }
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
        let what = ("Mature content", "Only viewers over 18 can watch");
        switch(
            ui,
            &look,
            r.shrink2(vec2(2.0, 0.0)),
            what,
            &mut settings.mature,
        );
    }

    fn live_ui(&self, ui: &mut egui::Ui, settings: &DockSettings, host: &PanelHost) {
        let look = &self.look;
        let or = |text: &str, other: &str| match text.trim() {
            "" => other.to_owned(),
            t => t.to_owned(),
        };
        let r = card(ui, look, 82.0).shrink2(vec2(14.0, 0.0));
        let p = ui.painter();
        let left = Align2::LEFT_CENTER;
        let at = |y: f32| pos2(r.left(), r.top() + y);
        line(
            p,
            at(19.0),
            left,
            "Your room",
            look.text(13.0),
            SUB,
            r.width(),
        );
        line(
            p,
            at(41.0),
            left,
            &or(&settings.title, "Untitled LIVE"),
            look.strong(16.0),
            WHITE,
            r.width(),
        );
        let mut kind = or(&settings.category_name, "Other");
        if settings.mature {
            kind.push_str(", over 18 only");
        }
        line(p, at(63.0), left, &kind, look.text(13.5), SUB, r.width());

        let steps = [
            (true, "Room created", ""),
            (true, "Stream key filled in", ""),
            (
                host.stream_connected,
                "Stream connected to TikTok",
                "Connecting to TikTok",
            ),
            (host.chat_connected, "Chat connected", "Connecting to chat"),
        ];
        let row = 30.0;
        let r = card(ui, look, row * steps.len() as f32 + 14.0).shrink2(vec2(14.0, 7.0));
        for (i, (done, yes, not_yet)) in steps.into_iter().enumerate() {
            let y = r.top() + row * (i as f32 + 0.5);
            let c = pos2(r.left() + 10.0, y);
            if done {
                look.icon(ui.painter(), c, 19.0, Icon::Ok, GREEN);
            } else {
                spinner(ui, look, c, 16.0);
            }
            let (text, ink) = if done { (yes, WHITE) } else { (not_yet, SUB) };
            line(
                ui.painter(),
                pos2(r.left() + 30.0, y),
                left,
                text,
                look.text(14.5),
                ink,
                r.width() - 30.0,
            );
        }
    }

    fn trouble_ui(&self, ui: &mut egui::Ui, status: &LiveStatus) {
        let LiveStatus::Error(why) = status else {
            return;
        };
        let look = &self.look;
        let wide = ui.available_width();
        let ink = Color32::from_rgb(255, 214, 208);
        let g = ui
            .painter()
            .layout(why.clone(), look.text(14.0), ink, wide - 56.0);
        let (r, _) = ui.allocate_exact_size(vec2(wide, g.size().y + 24.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 14.0, Color32::from_rgb(66, 32, 32));
        look.icon(
            p,
            pos2(r.left() + 24.0, r.center().y),
            20.0,
            Icon::Warn,
            Color32::from_rgb(255, 128, 116),
        );
        p.galley(pos2(r.left() + 44.0, r.top() + 12.0), g, ink);
    }
}

/// What the rest of Ferrous Studio is doing, for the panel.
#[derive(Debug, Clone, Default)]
pub struct PanelHost {
    /// A stream is running (or starting).
    pub streaming: bool,
    /// The stream is connected to TikTok's server.
    pub stream_connected: bool,
    /// The TikTok LIVE Chat dock is connected to the room.
    pub chat_connected: bool,
    /// When the LIVE started.
    pub live_since: Option<Instant>,
}

/// What the person pressed in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    None,
    /// Go LIVE on TikTok: start streaming (as Start Streaming does).
    GoLive,
    /// End LIVE: stop the stream (the room ends with it).
    EndLive,
    /// Give up on the room that is being created.
    Cancel,
}

// ───────────────────────── look ─────────────────────────

const PINK: Color32 = Color32::from_rgb(255, 122, 150);
const GREEN: Color32 = Color32::from_rgb(70, 217, 146);
const AMBER: Color32 = Color32::from_rgb(247, 201, 90);

/// A card as wide as the dock; what is on it is drawn by the caller.
fn card(ui: &mut egui::Ui, look: &Look, height: f32) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(r, 14.0, look.card);
    r
}

/// A line of small print under a button.
fn note(ui: &mut egui::Ui, look: &Look, text: &str) {
    ui.vertical_centered(|ui| paragraph(ui, text, look.text(13.0), SUB));
}

fn paragraph(ui: &mut egui::Ui, text: &str, font: egui::FontId, ink: Color32) {
    let text = egui::RichText::new(text).font(font).color(ink);
    ui.add(egui::Label::new(text).wrap());
}

/// A field's name, with something about it at the other end.
fn label(ui: &mut egui::Ui, look: &Look, text: &str, more: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
    let p = ui.painter();
    let y = r.center().y + 3.0;
    let right = line(
        p,
        pos2(r.right() - 2.0, y),
        Align2::RIGHT_CENTER,
        more,
        look.text(13.0),
        SUB,
        r.width() * 0.6,
    );
    let wide = right.left() - r.left() - 10.0;
    line(
        p,
        pos2(r.left() + 2.0, y),
        Align2::LEFT_CENTER,
        text,
        look.text(13.0),
        SUB,
        wide,
    );
}

fn field(
    ui: &mut egui::Ui,
    look: &Look,
    text: &mut String,
    hint: &str,
    icon: Option<Icon>,
) -> egui::Response {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let slot = ui.painter().add(egui::Shape::Noop);
    let mut inner = r.shrink2(vec2(13.0, 10.0));
    if let Some(icon) = icon {
        look.icon(
            ui.painter(),
            pos2(r.left() + 21.0, r.center().y),
            16.0,
            icon,
            SUB,
        );
        inner.min.x += 24.0;
    }
    let edit = egui::TextEdit::singleline(text)
        .hint_text(hint)
        .font(look.text(15.0))
        .text_color(WHITE)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .desired_width(f32::INFINITY);
    let out = ui.put(inner, edit);
    let edge = if out.has_focus() {
        egui::Stroke::new(1.6, look.accent)
    } else {
        egui::Stroke::new(1.0, mix(look.card, WHITE, 0.09))
    };
    let back = egui::epaint::RectShape::new(r, 12.0, look.field, edge, egui::StrokeKind::Inside);
    ui.painter().set(slot, back);
    out
}

fn wide_button(
    ui: &mut egui::Ui,
    look: &Look,
    text: &str,
    icon: Icon,
    fill: Color32,
    ink: Color32,
    height: f32,
) -> egui::Response {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    // Something that cannot be pressed yet is grey, not a faded red that still looks live.
    let (fill, ink) = if ui.is_enabled() {
        (fill, ink)
    } else {
        (look.card, SUB)
    };
    let b = Button {
        text,
        icon: Some(icon),
        size: if height > 44.0 { 16.0 } else { 14.5 },
        fill,
        ink,
        radius: 13.0,
    };
    button(ui, ui.painter(), look, ui.scope_id().with(text), r, b)
}

/// A setting that is on or off, over the whole of `r`: its name and what it does, then the switch.
fn switch(ui: &mut egui::Ui, look: &Look, r: Rect, (name, what): (&str, &str), on: &mut bool) {
    let mut hit = ui
        .interact(r, ui.scope_id().with(name), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if hit.clicked() {
        *on = !*on;
        hit.mark_changed();
    }
    let (enabled, now) = (ui.is_enabled(), *on);
    hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, now, name));
    let t = ui.ctx().animate_bool_responsive(hit.id, *on);
    let p = ui.painter();
    let track = Rect::from_center_size(pos2(r.right() - 21.0, r.center().y), vec2(42.0, 25.0));
    let off = mix(look.card, WHITE, if hit.hovered() { 0.22 } else { 0.15 });
    p.rect_filled(track, 12.5, mix(off, look.accent, t));
    if hit.has_focus() {
        let ring = egui::Stroke::new(2.0, WHITE);
        p.rect_stroke(track, 12.5, ring, egui::StrokeKind::Outside);
    }
    let x = egui::lerp((track.left() + 12.5)..=(track.right() - 12.5), t);
    p.circle_filled(pos2(x, track.center().y), 9.0, mix(SOFT, WHITE, t));
    let (left, y, wide) = (
        Align2::LEFT_CENTER,
        r.center().y,
        track.left() - r.left() - 10.0,
    );
    line(
        p,
        pos2(r.left(), y - 9.0),
        left,
        name,
        look.strong(14.5),
        WHITE,
        wide,
    );
    line(
        p,
        pos2(r.left(), y + 10.0),
        left,
        what,
        look.text(13.0),
        SUB,
        wide,
    );
}

fn working(ui: &mut egui::Ui, look: &Look, title: &str, what: &str) {
    let r = card(ui, look, 60.0);
    spinner(ui, look, pos2(r.left() + 30.0, r.center().y), 24.0);
    let (left, x, y) = (Align2::LEFT_CENTER, r.left() + 56.0, r.center().y);
    let wide = r.right() - 14.0 - x;
    line(
        ui.painter(),
        pos2(x, y - 10.0),
        left,
        title,
        look.strong(15.0),
        WHITE,
        wide,
    );
    line(
        ui.painter(),
        pos2(x, y + 10.0),
        left,
        what,
        look.text(13.0),
        SUB,
        wide,
    );
}

/// A ring with a gap, going round.
fn spinner(ui: &egui::Ui, look: &Look, at: egui::Pos2, side: f32) {
    let turn = (ui.input(|i| i.time) * 0.9).fract() as f32 * std::f32::consts::TAU;
    let points = (0..=28)
        .map(|i| {
            let a = turn + i as f32 / 28.0 * 4.9;
            at + (side / 2.0 - 1.5) * vec2(a.cos(), a.sin())
        })
        .collect();
    let stroke = egui::Stroke::new((side * 0.11).max(2.0), mix(look.base, AMBER, 0.95));
    ui.painter().add(egui::Shape::line(points, stroke));
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

/// 1:24:07.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
