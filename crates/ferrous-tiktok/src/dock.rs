//! Ready-made egui dock for TikTok LIVE.
//!
//! Drop `dock.ui(ui)` into any Ferrous dock/tile body. The host additionally calls:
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
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{runtime::Handle, sync::Mutex, task::AbortHandle};

use crate::{
    api::{AccountInfo, Category, DEFAULT_BASE},
    auth::LoginFlow,
    error::{Error, Result},
    service::{LiveParams, RtmpCredentials, TikTokLive},
    store::TokenStore,
    StreamlabsClient,
};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const ACCESS_URL: &str = "https://tiktok.com/falcon/live_g/live_access_pc_apply/result/index.html?id=GL6399433079641606942&lang=en-US";
/// What a rejected/expired Streamlabs sign-in tells the person. Retrying the same token only loops.
const REAUTH: &str = "Your Streamlabs sign-in expired or was rejected. Sign in again to go live.";
/// How long app exit waits for the room's end to reach Streamlabs.
pub const SHUTDOWN_END_WAIT: Duration = Duration::from_millis(1500);

/// Persist these in Ferrous' own settings (serde).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DockSettings {
    /// "Use TikTok for the next stream".
    pub enabled: bool,
    pub title: String,
    pub category_name: String,
    /// Empty = "Other".
    pub category_id: String,
    pub mature: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DockConfig {
    /// Where to remember a running room so a crash can't leave it open.
    pub session_file: Option<PathBuf>,
    /// Override for tests/mocks.
    pub api_base: Option<String>,
    pub web_base: Option<String>,
}

enum Account {
    SignedOut,
    SigningIn {
        url: Option<String>,
    },
    Checking,
    Ready(AccountInfo),
    Failed(String),
    /// The stored token was rejected (HTTP 401): ask for a fresh sign-in instead of retrying it.
    Expired,
}

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Working(&'static str),
    Live,
    Error(String),
}

enum Event {
    LoginUrl(String),
    Token(Result<String>),
    Account(Result<AccountInfo>),
    Categories {
        seq: u64,
        result: Result<Vec<Category>>,
    },
    Started {
        /// Which `request_start` this belongs to. A stale result is discarded.
        gen: u64,
        result: Result<RtmpCredentials>,
        /// The room the request created, so a stale success can still be ended by id.
        room_id: Option<String>,
        /// The live handle that owns the room, so a stale success is cleaned up even if the dock
        /// has since dropped its own reference (sign-out/re-auth).
        live: Arc<Mutex<TikTokLive>>,
    },
    StartCancelled {
        gen: u64,
    },
    Cleaned,
    Ended(Result<()>),
    Recovered(Result<bool>),
}

pub struct TikTokDock {
    ctx: egui::Context,
    rt: Handle,
    store: Arc<dyn TokenStore>,
    cfg: DockConfig,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,

    pub settings: DockSettings,
    client: Option<StreamlabsClient>,
    live: Option<Arc<Mutex<TikTokLive>>>,
    account: Account,
    status: Status,
    login_task: Option<AbortHandle>,
    /// Bumped whenever a start is requested or cancelled; each worker checks it before and after
    /// the HTTP call so a superseded create ends its own room instead of leaving it behind.
    start_gen: u64,
    start_active: Arc<AtomicU64>,

    suggestions: Vec<Category>,
    show_suggestions: bool,
    search_seq: u64,
    search_edited: Option<Instant>,
    last_searched: String,

    ready: Option<Result<RtmpCredentials>>,
}

impl TikTokDock {
    pub fn new(
        ctx: egui::Context,
        rt: Handle,
        store: Arc<dyn TokenStore>,
        settings: DockSettings,
        cfg: DockConfig,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut d = Self {
            ctx,
            rt,
            store,
            cfg,
            tx,
            rx,
            settings,
            client: None,
            live: None,
            account: Account::SignedOut,
            status: Status::Idle,
            login_task: None,
            start_gen: 0,
            start_active: Arc::new(AtomicU64::new(0)),
            suggestions: Vec::new(),
            show_suggestions: false,
            search_seq: 0,
            search_edited: None,
            last_searched: String::new(),
            ready: None,
        };
        if let Ok(Some(token)) = d.store.load() {
            d.connect(&token);
        }
        d
    }

    // ───────────────────────── host-facing API ─────────────────────────

    pub fn tiktok_enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Signed in and the account is allowed to go live.
    pub fn is_ready(&self) -> bool {
        matches!(&self.account, Account::Ready(i) if i.can_be_live)
    }

    /// The signed-in account's TikTok @handle (without the @), once known.
    pub fn username(&self) -> Option<String> {
        match &self.account {
            Account::Ready(info) => info
                .user
                .as_ref()
                .and_then(|u| u.username.clone())
                .filter(|n| !n.is_empty()),
            _ => None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.status == Status::Live
    }

    /// A room creation is in flight (Start Streaming should keep holding the output back).
    pub fn is_starting(&self) -> bool {
        matches!(self.status, Status::Working(_))
    }

    /// Whether the stored sign-in was rejected and the person has to sign in again.
    pub fn needs_sign_in(&self) -> bool {
        matches!(self.account, Account::Expired)
    }

    /// Begin creating the LIVE room. Hold the output back until `poll_start` yields.
    pub fn request_start(&mut self) {
        self.pump();
        if matches!(self.status, Status::Working(_)) {
            // A create is already running; it will deliver its own result. Overwriting `ready` here
            // would discard a success that the app still needs.
            return;
        }
        if self.status == Status::Live {
            self.ready = Some(Err(Error::AlreadyLive));
            return;
        }
        let Some(live) = self.live.clone() else {
            let err = if self.needs_sign_in() {
                Error::Login(REAUTH.into())
            } else {
                Error::NotSignedIn
            };
            self.ready = Some(Err(err));
            return;
        };
        if !self.is_ready() {
            let err = match &self.account {
                Account::Checking => Error::Unexpected(
                    "still checking this account's TikTok LIVE access; try again in a moment"
                        .into(),
                ),
                Account::Failed(msg) => Error::Login(msg.clone()),
                Account::Expired => Error::Login(REAUTH.into()),
                _ => Error::NotEligible,
            };
            self.ready = Some(Err(err));
            return;
        }
        self.status = Status::Working("Creating TikTok LIVE room…");
        self.start_gen = self.start_gen.wrapping_add(1);
        self.start_active.store(self.start_gen, Ordering::SeqCst);
        let gen = self.start_gen;
        let active = self.start_active.clone();
        let s = &self.settings;
        let params = LiveParams {
            title: s.title.clone(),
            category: (!s.category_id.is_empty()).then(|| Category {
                full_name: s.category_name.clone(),
                game_mask_id: s.category_id.clone(),
            }),
            mature: s.mature,
        };
        self.spawn(move || async move {
            let owner = live.clone();
            let mut live = live.lock().await;
            // Cancelled while waiting for another call: don't create a room at all.
            if active.load(Ordering::SeqCst) != gen {
                return Event::StartCancelled { gen };
            }
            let r = live
                .go_live(&params)
                .await
                .map(|s| (RtmpCredentials::from(s), s.id.clone()));
            if r.is_ok() && active.load(Ordering::SeqCst) != gen {
                // The UI cancelled while the request was in flight and the room exists now. Close
                // it before the next start can see it as "already live". On failure the id stays on
                // disk, so `recover_orphan` can still end it next launch.
                let _ = live.end().await;
                return Event::StartCancelled { gen };
            }
            let room_id = r.as_ref().ok().map(|(_, id)| id.clone());
            Event::Started {
                gen,
                result: r.map(|(creds, _)| creds),
                room_id,
                live: owner,
            }
        });
    }

    /// Cancel an in-flight room creation. The worker may still be in its HTTP call; it notices the
    /// new generation, ends any room it created, and discards its result. The next `request_start`
    /// is then free to create a fresh room.
    pub fn cancel_start(&mut self) {
        self.pump();
        if !matches!(self.status, Status::Working(_)) {
            return;
        }
        self.start_gen = self.start_gen.wrapping_add(1);
        self.start_active.store(self.start_gen, Ordering::SeqCst);
        self.status = Status::Idle;
        self.ready = None;
    }

    /// `Some` exactly once per `request_start`, when the room is ready (or failed).
    pub fn poll_start(&mut self) -> Option<Result<RtmpCredentials>> {
        self.pump();
        self.ready.take()
    }

    /// Call when the output stops, or fails to connect. Safe to call when not live.
    pub fn stream_stopped(&mut self) {
        self.pump();
        let Some(live) = self.live.clone() else {
            return;
        };
        if self.status == Status::Idle {
            return;
        }
        self.status = Status::Working("Ending TikTok LIVE room…");
        self.spawn(move || async move {
            // Serialised behind any in-flight start by the mutex.
            let r = match live.lock().await.end().await {
                Err(Error::NotLive) => Ok(()),
                r => r,
            };
            Event::Ended(r)
        });
    }

    /// For app shutdown, from a non-async thread. Ends the room and waits (max 10 s).
    pub fn end_blocking(&mut self) {
        let _ = self.end_blocking_within(Duration::from_secs(10));
    }

    /// End the room, waiting at most `wait` for Streamlabs to answer. Returns true when the room is
    /// confirmed ended (or there was none); on timeout the session id stays in memory and on disk so
    /// `recover_orphan` can close it next launch.
    pub fn end_blocking_within(&mut self, wait: Duration) -> bool {
        let Some(live) = self.live.clone() else {
            return false;
        };
        let outcome: Option<Result<()>> = self.rt.block_on(async move {
            tokio::time::timeout(wait, async move {
                match live.lock().await.end().await {
                    Err(Error::NotLive) => Ok(()),
                    r => r,
                }
            })
            .await
            .ok()
        });
        match outcome {
            Some(Ok(())) => {
                self.status = Status::Idle;
                true
            }
            Some(Err(e)) => {
                self.status = Status::Error(format!("Couldn't end the TikTok room: {e}"));
                false
            }
            // Timed out: leave the status and the durable session id alone for `recover_orphan`.
            None => false,
        }
    }

    pub fn settings(&self) -> &DockSettings {
        &self.settings
    }

    // ───────────────────────── internals ─────────────────────────

    fn spawn<F, Fut>(&self, make: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Event> + Send + 'static,
    {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.rt.spawn(async move {
            let _ = tx.send(make().await);
            ctx.request_repaint();
        });
    }

    fn api_base(&self) -> String {
        self.cfg
            .api_base
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE.into())
    }

    fn connect(&mut self, token: &str) {
        match StreamlabsClient::with_base(token, self.api_base()) {
            Ok(client) => {
                let mut live = TikTokLive::new(client.clone());
                if let Some(p) = &self.cfg.session_file {
                    live = live.with_session_file(p);
                }
                let live = Arc::new(Mutex::new(live));
                self.client = Some(client.clone());
                self.live = Some(live.clone());
                self.account = Account::Checking;

                self.spawn({
                    let live = live.clone();
                    move || async move { Event::Recovered(live.lock().await.recover_orphan().await) }
                });
                self.spawn(move || async move { Event::Account(client.account_info().await) });
            }
            Err(e) => self.account = Account::Failed(e.to_string()),
        }
    }

    fn sign_out(&mut self) {
        if let Some(h) = self.login_task.take() {
            h.abort();
        }
        // Invalidate an in-flight start: it will end any room it created rather than strand it.
        self.start_gen = self.start_gen.wrapping_add(1);
        self.start_active.store(self.start_gen, Ordering::SeqCst);
        let _ = self.store.clear();
        self.client = None;
        self.live = None;
        self.account = Account::SignedOut;
        self.suggestions.clear();
        self.status = Status::Idle;
        self.ready = None;
    }

    /// The stored token was rejected. Drop the in-memory client so Retry/sign-in rebuilds it, but
    /// keep the token on disk: only an explicit sign-out clears it.
    fn session_expired(&mut self) {
        self.client = None;
        if !self.is_live() {
            self.live = None;
            self.status = Status::Idle;
        }
        self.account = Account::Expired;
        self.start_gen = self.start_gen.wrapping_add(1);
        self.start_active.store(self.start_gen, Ordering::SeqCst);
    }

    fn start_login(&mut self) {
        if let Some(h) = self.login_task.take() {
            h.abort();
        }
        self.account = Account::SigningIn { url: None };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let (api, web) = (
            self.api_base(),
            self.cfg
                .web_base
                .clone()
                .unwrap_or_else(|| "https://streamlabs.com".into()),
        );
        let task = self.rt.spawn(async move {
            let send = |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
            };
            match LoginFlow::begin_with_base(&api, &web).await {
                Ok(flow) => {
                    send(Event::LoginUrl(flow.url.clone()));
                    send(Event::Token(flow.complete(LOGIN_TIMEOUT).await));
                }
                Err(e) => send(Event::Token(Err(e))),
            }
        });
        self.login_task = Some(task.abort_handle());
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
        let q = self.settings.category_name.trim().to_owned();
        let Some(client) = self.client.clone() else {
            return;
        };
        if q.is_empty() || q == self.last_searched {
            return;
        }
        self.last_searched = q.clone();
        self.search_seq += 1;
        let seq = self.search_seq;
        self.spawn(move || async move {
            Event::Categories {
                seq,
                result: client.search_categories(&q).await,
            }
        });
    }

    /// Apply finished background work. Called by `ui` and by the host-facing polls.
    fn pump(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::LoginUrl(url) => {
                    self.ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
                    self.account = Account::SigningIn { url: Some(url) };
                }
                Event::Token(Ok(t)) => {
                    if let Err(e) = self.store.save(&t) {
                        self.status = Status::Error(format!("Couldn't save sign-in: {e}"));
                    }
                    self.login_task = None;
                    self.connect(&t);
                }
                Event::Token(Err(e)) => {
                    self.login_task = None;
                    self.account = Account::SignedOut;
                    self.status = Status::Error(e.to_string());
                }
                Event::Account(Ok(info)) => self.account = Account::Ready(info),
                Event::Account(Err(e)) => {
                    if is_unauthorized(&e) {
                        self.session_expired();
                    } else {
                        self.account = Account::Failed(e.to_string());
                    }
                }
                Event::Categories { seq, result } => {
                    if seq == self.search_seq {
                        if let Ok(c) = result {
                            self.suggestions = c;
                            self.show_suggestions = true;
                        }
                    }
                }
                Event::Started {
                    gen,
                    result,
                    room_id,
                    live,
                } => {
                    if gen != self.start_gen {
                        // A cancelled/superseded create finished anyway: end the room it made (by
                        // id, so a newer room is never touched) and never publish its credentials.
                        if result.is_ok() {
                            if let Some(id) = room_id {
                                self.spawn(move || async move {
                                    let _ = live.lock().await.end_room(&id).await;
                                    Event::Cleaned
                                });
                            }
                        }
                        continue;
                    }
                    if matches!(&result, Err(e) if is_unauthorized(e)) {
                        // The token went stale between the account check and the start.
                        self.session_expired();
                        self.ready = Some(Err(Error::Login(REAUTH.into())));
                        continue;
                    }
                    self.status = match &result {
                        Ok(_) => Status::Live,
                        Err(e) => Status::Error(e.to_string()),
                    };
                    self.ready = Some(result);
                }
                Event::StartCancelled { gen } => {
                    if gen == self.start_gen && matches!(self.status, Status::Working(_)) {
                        self.status = Status::Idle;
                    }
                }
                Event::Cleaned => {}
                Event::Ended(r) => {
                    self.status = match r {
                        Ok(()) => Status::Idle,
                        Err(e) => Status::Error(format!("Couldn't end the TikTok room: {e}")),
                    };
                }
                Event::Recovered(r) => {
                    if let Ok(true) = r {
                        self.status = Status::Error(
                            "Ended a TikTok room left open by a previous session.".into(),
                        );
                    }
                }
            }
        }
    }

    // ───────────────────────── UI ─────────────────────────

    /// The TikTok LIVE panel. `host` says what the rest of Ferrous Studio is doing; the answer says
    /// whether the person pressed Go LIVE or End LIVE (the app starts or stops the stream).
    pub fn ui(&mut self, ui: &mut egui::Ui, host: &PanelHost) -> PanelAction {
        self.pump();
        self.maybe_search();
        let mut action = PanelAction::None;
        let live = host.streaming && matches!(self.status, Status::Live);
        ui.spacing_mut().item_spacing.y = 8.0;

        self.account_ui(ui, host.streaming, live, host);
        if !self.is_ready() {
            self.status_ui(ui);
            return action;
        }
        if live {
            self.live_ui(ui, host);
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
            let busy = matches!(self.status, Status::Working(_)) || host.streaming;
            ui.add_enabled_ui(!busy, |ui| {
                self.switch_card(ui);
                self.details_ui(ui);
            });
            self.status_ui(ui);
            let label = if matches!(self.status, Status::Working(_)) {
                "Creating your room…"
            } else {
                "📡  Go LIVE on TikTok"
            };
            let enabled = !busy && self.settings.enabled;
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
                if self.settings.enabled {
                    "Same as Start Streaming · the room ends when you stop"
                } else {
                    "Turn on “Use TikTok for next stream” first"
                },
            );
        }
        action
    }

    fn account_ui(&mut self, ui: &mut egui::Ui, streaming: bool, live: bool, host: &PanelHost) {
        enum Act {
            None,
            Login,
            Cancel,
            SignOut,
            Retry,
        }
        let mut act = Act::None;
        card(ui, |ui| match &self.account {
            Account::SignedOut => {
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
            Account::SigningIn { url } => {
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
            Account::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking your account…");
                });
            }
            Account::Ready(info) => {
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
            Account::Failed(msg) => {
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
            Account::Expired => {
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
            Act::Login => self.start_login(),
            Act::Cancel | Act::SignOut => self.sign_out(),
            Act::Retry => {
                if let Ok(Some(t)) = self.store.load() {
                    self.connect(&t);
                } else {
                    self.sign_out();
                }
            }
        }
    }

    fn switch_card(&mut self, ui: &mut egui::Ui) {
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
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    toggle(ui, &mut self.settings.enabled)
                });
            });
        });
    }

    fn details_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            hint(ui, "Title");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                hint(
                    ui,
                    &format!("{} characters", self.settings.title.chars().count()),
                )
            });
        });
        ui.add(field(&mut self.settings.title, "What's your LIVE about?"));

        hint(ui, "Category");
        let r = ui.add(field(
            &mut self.settings.category_name,
            "🔍  Search games and topics…",
        ));
        if r.changed() {
            self.settings.category_id.clear(); // typed text invalidates the earlier pick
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
                            let on = self.settings.category_id == c.game_mask_id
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
            self.settings.category_name = c.full_name;
            self.settings.category_id = c.game_mask_id;
            self.last_searched = self.settings.category_name.clone();
            self.show_suggestions = false;
        }
        if self.settings.category_id.is_empty() {
            hint(ui, "No category picked: TikTok will use “Other”.");
        }

        ui.horizontal(|ui| {
            ui.label("Mature content");
            hint(ui, "· 18+ viewers only");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                toggle(ui, &mut self.settings.mature)
            });
        });
    }

    fn live_ui(&mut self, ui: &mut egui::Ui, host: &PanelHost) {
        card(ui, |ui| {
            hint(ui, "Room");
            let title = if self.settings.title.trim().is_empty() {
                "Untitled LIVE"
            } else {
                self.settings.title.as_str()
            };
            ui.label(egui::RichText::new(title).strong());
            let cat = if self.settings.category_name.trim().is_empty() {
                "Other"
            } else {
                self.settings.category_name.as_str()
            };
            hint(
                ui,
                &format!(
                    "🎮 {cat}{}",
                    if self.settings.mature { " · 18+" } else { "" }
                ),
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

    fn status_ui(&mut self, ui: &mut egui::Ui) {
        match &self.status {
            Status::Idle | Status::Live => {}
            Status::Working(m) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(*m);
                });
            }
            Status::Error(e) => {
                ui.colored_label(egui::Color32::from_rgb(240, 120, 120), e.as_str());
            }
        }
    }
}

/// Streamlabs answers 401 when the stored token is rejected or expired.
fn is_unauthorized(e: &Error) -> bool {
    matches!(e, Error::Api { status: 401, .. })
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
