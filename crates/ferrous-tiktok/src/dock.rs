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

use crate::{
    api::Category,
    error::Result,
    service::{ServiceEvent, TikTokService},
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
    /// whether the person pressed Go LIVE or End LIVE (the app starts or stops the stream).
    pub fn ui(&mut self, ui: &mut egui::Ui, host: &PanelHost) -> PanelAction {
        self.pump();
        self.maybe_search();
        let snapshot = self.service.snapshot();
        let mut settings = snapshot.settings.clone();
        let mut action = PanelAction::None;
        let live = host.streaming && snapshot.status == crate::service::LiveStatus::Live;
        ui.spacing_mut().item_spacing.y = 8.0;

        self.account_ui(ui, &snapshot.account, host.streaming, live, host);
        if !snapshot.account.is_ready() {
            self.status_ui(ui, &snapshot.status);
            self.apply_settings(settings, &snapshot.settings);
            return action;
        }
        if live {
            self.live_ui(ui, &settings, host);
            if big_button(
                ui,
                "⏹  End LIVE",
                egui::Color32::from_rgb(36, 35, 46),
                egui::Color32::from_rgb(240, 150, 150),
            )
            .clicked()
            {
                action = PanelAction::EndLive;
            }
            hint(ui, "Stops the stream and ends the TikTok room");
        } else {
            let busy = snapshot.status.is_working() || host.streaming;
            ui.add_enabled_ui(!busy, |ui| {
                self.switch_card(ui, &mut settings);
                self.details_ui(ui, &mut settings);
            });
            self.status_ui(ui, &snapshot.status);
            let label = if snapshot.status == crate::service::LiveStatus::Starting {
                "Creating your room…"
            } else {
                "📡  Go LIVE on TikTok"
            };
            let enabled = !busy && settings.enabled;
            let r = ui
                .add_enabled_ui(enabled, |ui| {
                    big_button(
                        ui,
                        label,
                        egui::Color32::from_rgb(226, 75, 74),
                        egui::Color32::WHITE,
                    )
                })
                .inner;
            if r.clicked() {
                action = PanelAction::GoLive;
            }
            hint(
                ui,
                if settings.enabled {
                    "Same as Start Streaming · the room ends when you stop"
                } else {
                    "Turn on “Use TikTok for next stream” first"
                },
            );
        }
        self.apply_settings(settings, &snapshot.settings);
        action
    }

    fn apply_settings(&self, settings: DockSettings, current: &DockSettings) {
        if &settings != current {
            self.service.update_settings(|s| *s = settings);
        }
    }

    fn account_ui(
        &mut self,
        ui: &mut egui::Ui,
        account: &crate::service::AccountState,
        streaming: bool,
        live: bool,
        host: &PanelHost,
    ) {
        use crate::service::AccountState;
        enum Act {
            None,
            Login,
            Cancel,
            SignOut,
            Retry,
        }
        let mut act = Act::None;
        card(ui, |ui| match account {
            AccountState::SignedOut => {
                ui.label(egui::RichText::new("Go live on TikTok from Ferrous Studio").strong());
                hint(
                    ui,
                    "Sign in once with the Streamlabs account linked to your TikTok.",
                );
                if big_button(
                    ui,
                    "Sign in with Streamlabs",
                    egui::Color32::from_rgb(83, 74, 183),
                    egui::Color32::WHITE,
                )
                .clicked()
                {
                    act = Act::Login;
                }
            }
            AccountState::SigningIn { url } => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label("Waiting for sign-in in your browser…");
                });
                ui.horizontal(|ui| {
                    if let Some(url) = url {
                        if pill(ui, "Copy link").clicked() {
                            ui.ctx().copy_text(url.clone());
                        }
                    }
                    if pill(ui, "Cancel").clicked() {
                        act = Act::Cancel;
                    }
                });
            }
            AccountState::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking your account…");
                });
            }
            AccountState::Ready(info) => {
                let name = info
                    .user
                    .as_ref()
                    .and_then(|u| u.username.clone())
                    .unwrap_or_else(|| "unknown".into());
                ui.horizontal(|ui| {
                    avatar(ui, &name, live);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(egui::RichText::new(format!("@{name}")).strong());
                        if live {
                            let t = host
                                .live_since
                                .map(|s| clock(s.elapsed()))
                                .unwrap_or_default();
                            ui.label(
                                egui::RichText::new(format!("● LIVE · {t}"))
                                    .small()
                                    .color(egui::Color32::from_rgb(240, 150, 150)),
                            );
                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                        } else if info.can_be_live {
                            ui.label(
                                egui::RichText::new("✔ LIVE access")
                                    .small()
                                    .color(egui::Color32::from_rgb(93, 202, 165)),
                            );
                        } else {
                            ui.label(
                                egui::RichText::new("⚠ No LIVE access")
                                    .small()
                                    .color(egui::Color32::from_rgb(239, 159, 39)),
                            );
                        }
                    });
                    if !streaming {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if round_button(ui, "⎋").on_hover_text("Sign out").clicked() {
                                act = Act::SignOut;
                            }
                        });
                    }
                });
                if !info.can_be_live {
                    hint(
                        ui,
                        "This account has no TikTok LIVE access through Streamlabs yet.",
                    );
                    ui.hyperlink_to("Request access", ACCESS_URL);
                }
            }
            AccountState::Failed(msg) => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 120), msg.as_str());
                ui.horizontal(|ui| {
                    if pill(ui, "Retry").clicked() {
                        act = Act::Retry;
                    }
                    if pill(ui, "Sign out").clicked() {
                        act = Act::SignOut;
                    }
                });
            }
            AccountState::Expired => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 120), REAUTH);
                ui.horizontal(|ui| {
                    // Retry would replay the rejected token; only a fresh sign-in helps.
                    if pill(ui, "Sign in again").clicked() {
                        act = Act::Login;
                    }
                    if pill(ui, "Sign out").clicked() {
                        act = Act::SignOut;
                    }
                });
            }
        });
        match act {
            Act::None => {}
            Act::Login => self.service.sign_in(),
            Act::Cancel | Act::SignOut => self.service.sign_out(),
            Act::Retry => self.service.retry(),
        }
    }

    fn switch_card(&mut self, ui: &mut egui::Ui, settings: &mut DockSettings) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("♪")
                        .size(18.0)
                        .color(egui::Color32::from_rgb(237, 147, 177)),
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(egui::RichText::new("Use TikTok for next stream").strong());
                    hint(ui, "Creates the room and fills in the key");
                });
                // The toggle is the switch for the label beside it, so it sits a readable gap
                // away rather than at the card's far edge where the pair reads as unrelated.
                ui.add_space(12.0);
                toggle(ui, &mut settings.enabled);
            });
        });
    }

    fn details_ui(&mut self, ui: &mut egui::Ui, settings: &mut DockSettings) {
        ui.horizontal(|ui| {
            hint(ui, "Title");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                hint(
                    ui,
                    &format!("{} characters", settings.title.chars().count()),
                )
            });
        });
        ui.add(field(&mut settings.title, "What's your LIVE about?"));

        hint(ui, "Category");
        let r = ui.add(field(
            &mut settings.category_name,
            "🔍  Search games and topics…",
        ));
        if r.changed() {
            settings.category_id.clear(); // typed text invalidates the earlier pick
            self.search_edited = Some(Instant::now());
            self.show_suggestions = true;
        }
        let mut picked = None;
        if self.show_suggestions && !self.suggestions.is_empty() {
            card(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for c in &self.suggestions {
                            let on = settings.category_id == c.game_mask_id
                                && !c.game_mask_id.is_empty();
                            if ui
                                .selectable_label(on, format!("🎮  {}", c.full_name))
                                .clicked()
                            {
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
            hint(ui, "No category picked: TikTok will use “Other”.");
        }

        ui.horizontal(|ui| {
            ui.label("Mature content");
            hint(ui, "· 18+ viewers only");
            // Grouped with its label, not pinned to the far edge of a wide card.
            ui.add_space(12.0);
            toggle(ui, &mut settings.mature);
        });
    }

    fn live_ui(&mut self, ui: &mut egui::Ui, settings: &DockSettings, host: &PanelHost) {
        card(ui, |ui| {
            hint(ui, "Room");
            let title = if settings.title.trim().is_empty() {
                "Untitled LIVE"
            } else {
                settings.title.as_str()
            };
            ui.label(egui::RichText::new(title).strong());
            let cat = if settings.category_name.trim().is_empty() {
                "Other"
            } else {
                settings.category_name.as_str()
            };
            hint(
                ui,
                &format!("🎮 {cat}{}", if settings.mature { " · 18+" } else { "" }),
            );
        });
        let ok = egui::Color32::from_rgb(93, 202, 165);
        let wait = egui::Color32::from_rgb(138, 136, 160);
        for (done, text) in [
            (true, "Room created"),
            (true, "Key filled in"),
            (host.stream_connected, "Stream connected to TikTok"),
            (host.chat_connected, "Chat dock connected"),
        ] {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(if done { "✔" } else { "…" }).color(if done {
                        ok
                    } else {
                        wait
                    }),
                );
                ui.label(egui::RichText::new(text).small().color(if done {
                    ui.visuals().text_color()
                } else {
                    wait
                }));
            });
        }
    }

    fn status_ui(&mut self, ui: &mut egui::Ui, status: &crate::service::LiveStatus) {
        match status {
            crate::service::LiveStatus::Idle | crate::service::LiveStatus::Live => {}
            crate::service::LiveStatus::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Creating TikTok LIVE room…");
                });
            }
            crate::service::LiveStatus::Ending => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Ending TikTok LIVE room…");
                });
            }
            crate::service::LiveStatus::Error(e) => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 120), e.as_str());
            }
        }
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
}

// ───────────────────────── look ─────────────────────────

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color.gamma_multiply(1.6))
        .stroke(egui::Stroke::new(
            1.0,
            ui.visuals()
                .widgets
                .noninteractive
                .bg_stroke
                .color
                .gamma_multiply(0.6),
        ))
        .corner_radius(12)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().weak());
}

fn field<'a>(text: &'a mut String, placeholder: &'a str) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(placeholder)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin::symmetric(10, 8))
}

fn big_button(
    ui: &mut egui::Ui,
    text: &str,
    fill: egui::Color32,
    ink: egui::Color32,
) -> egui::Response {
    // A disabled primary action is unavailable, not "live": it takes the neutral control fill
    // and weak ink, and egui's 40 % disabled alpha does the rest. Painting the red/tone fill
    // under that fade still reads as an active accent.
    let (fill, ink) = if ui.is_enabled() {
        (fill, ink)
    } else {
        (
            ui.visuals().widgets.inactive.bg_fill,
            ui.visuals().weak_text_color(),
        )
    };
    ui.add_sized(
        [ui.available_width(), 40.0],
        egui::Button::new(egui::RichText::new(text).strong().color(ink).size(14.0))
            .fill(fill)
            .corner_radius(12),
    )
}

fn pill(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(text).small()).corner_radius(99))
}

fn round_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add_sized([28.0, 28.0], egui::Button::new(text).corner_radius(99))
}

/// A sliding on/off switch.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(38.0, 22.0);
    let (rect, mut r) = ui.allocate_exact_size(size, egui::Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(r.id, *on);
    let off = ui.visuals().widgets.inactive.bg_fill;
    let fill = if ui.is_enabled() {
        lerp_color(off, ui.visuals().selection.bg_fill, t)
    } else {
        off
    };
    let p = ui.painter();
    p.rect_filled(rect, 11.0, fill);
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    p.circle_filled(
        egui::pos2(x, rect.center().y),
        8.0,
        if *on {
            egui::Color32::WHITE
        } else {
            ui.visuals().weak_text_color()
        },
    );
    r
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    egui::Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// A round initial for the account, ringed in red while live.
fn avatar(ui: &mut egui::Ui, name: &str, live: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
    let p = ui.painter();
    if live {
        p.circle_stroke(
            rect.center(),
            19.0,
            egui::Stroke::new(2.0, egui::Color32::from_rgb(226, 75, 74)),
        );
    }
    p.circle_filled(rect.center(), 16.5, egui::Color32::from_rgb(83, 74, 183));
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(15.0),
        egui::Color32::from_rgb(238, 237, 254),
    );
}

/// 1:24:07.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
