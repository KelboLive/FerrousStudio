//! UI-agnostic TikTok LIVE service.
//!
//! This is the layer a non-egui host (the Qt bridge, a test harness, a CLI) drives. It owns
//! sign-in, room creation/teardown, category search and, with the `live` feature, the public room
//! feed (chat, gifts, likes, follows, shares, viewers). No `egui` type appears here.
//!
//! # Driving it
//!
//! ```ignore
//! let service = TikTokService::new(rt.handle().clone(), store, settings, cfg);
//! service.execute(Command::SetTitle("Tonight's build".into()));
//! service.go_live();
//! loop {
//!     for event in service.poll_events(64) { /* render */ }
//!     if let Some(result) = service.take_start_result() { /* hand creds to the encoder */ }
//! }
//! service.shutdown();
//! ```
//!
//! # Threading and runtime ownership
//!
//! * `TikTokService` is `Send + Sync`. Commands and queries may be called from any thread; state
//!   lives behind a `std::sync::Mutex` and only background work touches the network.
//! * The service does **not** create or own a Tokio runtime. The caller passes a
//!   [`tokio::runtime::Handle`] to a runtime that stays alive for the service's lifetime. All I/O
//!   (login callback, HTTP, WebSocket) is spawned there.
//! * Nothing here assumes a UI thread. An optional `notify` callback is invoked after events are
//!   queued; the egui dock uses it to request a repaint, the Qt bridge can use it to wake its GUI
//!   loop. The service never calls back into Qt/egui directly.
//! * Events are delivered through a bounded channel. Poll with [`TikTokService::poll_events`] from
//!   one consumer (the GUI thread is a good choice). If the consumer stalls, new events are
//!   dropped and counted in [`ServiceSnapshot::dropped_events`] instead of growing without bound.
//! * [`TikTokService::end_blocking_within`] blocks the calling thread and must not be called from
//!   inside a Tokio runtime; prefer [`TikTokService::stream_stopped`] (async) everywhere else.
//!   Dropping the service aborts the chat poll/login tasks; call `shutdown` to also close the room.

#[cfg(feature = "live")]
use std::time::Instant;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    runtime::Handle,
    sync::{mpsc, Mutex as AsyncMutex},
    task::AbortHandle,
};

#[cfg(feature = "live")]
use crate::live::{Event as RoomEvent, LiveRoom};
use crate::{
    api::{AccountInfo, Category, DEFAULT_BASE},
    auth::LoginFlow,
    error::{Error, Result},
    service::{LiveParams, RtmpCredentials, TikTokLive},
    store::TokenStore,
    StreamlabsClient,
};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// What a rejected/expired Streamlabs sign-in tells the person. Retrying the same token only loops.
pub const REAUTH: &str =
    "Your Streamlabs sign-in expired or was rejected. Sign in again to go live.";
/// How long app exit waits for the room's end to reach Streamlabs.
pub const SHUTDOWN_END_WAIT: Duration = Duration::from_millis(1500);
/// Events buffered for the host. A stalled consumer loses new events rather than growing forever.
const EVENTS_MAX: usize = 1024;
/// How often the headless chat task drains the room connection.
#[cfg(feature = "live")]
const CHAT_TICK: Duration = Duration::from_millis(100);

/// Persist these in the host's own settings (serde).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DockSettings {
    /// "Use TikTok for the next stream".
    pub enabled: bool,
    pub title: String,
    pub category_name: String,
    /// Empty = "Other".
    pub category_id: String,
    pub mature: bool,
    /// Titles of earlier LIVEs, the newest first.
    pub recent_titles: Vec<String>,
}

/// How many earlier titles are kept.
const RECENT_TITLES: usize = 8;

impl DockSettings {
    /// Remembers the title a LIVE was started with.
    pub(crate) fn used_title(&mut self) {
        let title = self.title.trim().to_owned();
        if title.is_empty() {
            return;
        }
        self.recent_titles.retain(|t| *t != title);
        self.recent_titles.insert(0, title);
        self.recent_titles.truncate(RECENT_TITLES);
    }
}

/// Configuration for the TikTok dock.
#[derive(Debug, Clone, Default)]
pub struct DockConfig {
    /// Where to remember a running room so a crash can't leave it open.
    pub session_file: Option<PathBuf>,
    /// Override for tests/mocks.
    pub api_base: Option<String>,
    pub web_base: Option<String>,
}

/// Sign-in / account state. Mirrors the values the egui dock used to keep privately.
#[derive(Debug, Clone)]
pub enum AccountState {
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

impl AccountState {
    /// Signed in and the account is allowed to go live.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(info) if info.can_be_live)
    }

    /// The signed-in account's TikTok @handle (without the @), once known.
    pub fn username(&self) -> Option<String> {
        match self {
            Self::Ready(info) => info
                .user
                .as_ref()
                .and_then(|u| u.username.clone())
                .filter(|n| !n.is_empty()),
            _ => None,
        }
    }

    /// Whether the stored sign-in was rejected and the person has to sign in again.
    pub fn needs_sign_in(&self) -> bool {
        matches!(self, Self::Expired)
    }
}

/// Room lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveStatus {
    Idle,
    /// A room is being created (`go_live` is in flight).
    Starting,
    Live,
    /// A room is being ended.
    Ending,
    Error(String),
}

impl LiveStatus {}

/// The public room feed state (requires the `live` feature).
#[cfg(feature = "live")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChatStatus {
    #[default]
    Off,
    /// The account exists but isn't live yet; the client checks again periodically.
    Waiting,
    Connecting,
    Live,
    Reconnecting {
        attempt: u32,
        delay_secs: u64,
    },
    Problem(String),
}

/// Live numbers aggregated from the room feed, matching the egui chat dock.
#[cfg(feature = "live")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatStats {
    pub viewers: u64,
    pub peak: u64,
    pub likes: u64,
    pub follows: u32,
    pub shares: u32,
    pub diamonds: u64,
    pub gifts: u32,
}

/// A point-in-time snapshot of live-chat state.
#[cfg(feature = "live")]
#[derive(Debug, Clone, Default)]
pub struct ChatSnapshot {
    pub status: ChatStatus,
    /// The account being watched (without `@`).
    pub watching: String,
    pub stats: ChatStats,
    /// When the room was joined, for a LIVE timer.
    pub live_since: Option<Instant>,
}

/// Everything a host needs to render the current state.
#[derive(Debug, Clone)]
pub struct ServiceSnapshot {
    pub account: AccountState,
    pub status: LiveStatus,
    pub settings: DockSettings,
    /// `true` while `go_live` is in flight.
    pub start_pending: bool,
    /// Latest category search results.
    pub categories: Vec<Category>,
    /// Events dropped because the consumer wasn't polling fast enough.
    pub dropped_events: u64,
    #[cfg(feature = "live")]
    pub chat: ChatSnapshot,
}

/// A room was created. Hand these credentials to the encoder.
#[derive(Debug, Clone)]
pub struct LiveStarted {
    pub credentials: RtmpCredentials,
    pub room_id: String,
}

/// Notifications for the host. State changes carry a full [`ServiceSnapshot`], so a binding can
/// simply re-render on `State` and only special-case the granular variants.
#[derive(Debug, Clone)]
pub enum ServiceEvent {
    /// Account, room status, settings, category results or chat status changed.
    State(ServiceSnapshot),
    /// Open this URL in the user's browser (sign-in).
    LoginUrl(String),
    /// A category search finished. Errors are already stringified for easy FFI mapping.
    Categories {
        query: String,
        result: std::result::Result<Vec<Category>, String>,
    },
    LiveStarted(LiveStarted),
    LiveStartFailed {
        error: String,
    },
    /// A superseded/cancelled start finished; no credentials will be published.
    StartCancelled,
    LiveEnded {
        error: Option<String>,
    },
    /// A room left open by a previous run was cleaned up.
    Recovered {
        ended_orphan: bool,
    },
    /// One room-feed event (chat, gift, like, follow, share, join, viewers, connection state).
    #[cfg(feature = "live")]
    Room(RoomEvent),
}

/// Commands accepted from the host. All are non-blocking except `Shutdown`.
#[derive(Debug, Clone)]
pub enum Command {
    SignIn,
    SignOut,
    Retry,
    SetEnabled(bool),
    SetTitle(String),
    /// Pick a category. `id` empty means "Other".
    SetCategory {
        name: String,
        id: String,
    },
    /// The person typed a category name; clears the previously picked id.
    SetCategoryQuery(String),
    SetMature(bool),
    SearchCategories(String),
    /// Create the room from the current settings.
    GoLive,
    CancelStart,
    /// The output stopped (or failed to connect): end the room.
    StreamStopped,
    /// End the room without waiting for the output to stop.
    EndLive,
    /// Start watching `@user`'s public room feed.
    ConnectChat(String),
    DisconnectChat,
    /// Ask Streamlabs for the account again.
    CheckAccount,
    /// End the room and wait up to `wait`. Call from a non-async thread.
    Shutdown {
        wait: Duration,
    },
}

/// Headless TikTok LIVE service. See the module docs for threading.
pub struct TikTokService {
    shared: Arc<Shared>,
}

impl TikTokService {
    /// Build the service and, if the store already holds a token, start checking it.
    pub fn new(
        rt: Handle,
        store: Arc<dyn TokenStore>,
        settings: DockSettings,
        cfg: DockConfig,
    ) -> Self {
        Self::build(rt, store, settings, cfg, None)
    }

    /// Like [`new`](Self::new), plus a callback invoked after events are queued (e.g. to wake the
    /// GUI loop / request an egui repaint).
    pub fn new_with_notify(
        rt: Handle,
        store: Arc<dyn TokenStore>,
        settings: DockSettings,
        cfg: DockConfig,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self::build(rt, store, settings, cfg, Some(notify))
    }

    fn build(
        rt: Handle,
        store: Arc<dyn TokenStore>,
        settings: DockSettings,
        cfg: DockConfig,
        notify: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::channel(EVENTS_MAX);
        let shared = Arc::new(Shared {
            rt,
            store: store.clone(),
            cfg,
            inner: Mutex::new(Inner {
                settings,
                client: None,
                live: None,
                account: AccountState::SignedOut,
                status: LiveStatus::Idle,
                login_task: None,
                start_gen: 0,
                start_active: Arc::new(AtomicU64::new(0)),
                start_result: None,
                search_seq: 0,
                categories: Vec::new(),
                #[cfg(feature = "live")]
                chat: ChatRuntime::default(),
            }),
            events_tx,
            events_rx: Mutex::new(events_rx),
            notify,
            dropped: AtomicU64::new(0),
        });
        if let Ok(Some(token)) = store.load() {
            shared.connect(&token);
        }
        Self { shared }
    }

    /// Apply a command. Returns immediately except for `Command::Shutdown`.
    pub fn execute(&self, command: Command) {
        match command {
            Command::SignIn => self.sign_in(),
            Command::SignOut => self.sign_out(),
            Command::Retry => self.retry(),
            Command::SetEnabled(enabled) => self.update_settings(|s| s.enabled = enabled),
            Command::SetTitle(title) => self.update_settings(|s| s.title = title),
            Command::SetCategory { name, id } => self.update_settings(|s| {
                s.category_name = name;
                s.category_id = id;
            }),
            Command::SetCategoryQuery(name) => self.update_settings(|s| {
                s.category_name = name;
                s.category_id.clear();
            }),
            Command::SetMature(mature) => self.update_settings(|s| s.mature = mature),
            Command::SearchCategories(query) => self.search_categories(&query),
            Command::GoLive => self.go_live(),
            Command::CancelStart => self.cancel_start(),
            Command::StreamStopped | Command::EndLive => self.stream_stopped(),
            Command::ConnectChat(user) => self.connect_chat(&user),
            Command::DisconnectChat => self.disconnect_chat(),
            Command::CheckAccount => self.check_account(),
            Command::Shutdown { wait } => {
                self.end_blocking_within(wait);
            }
        }
    }

    /// The current state. Cheap enough to call once per frame.
    pub fn snapshot(&self) -> ServiceSnapshot {
        self.shared.snapshot()
    }

    /// Copy of the room settings. Mutate with [`update_settings`](Self::update_settings).
    pub fn settings(&self) -> DockSettings {
        lock(&self.shared.inner).settings.clone()
    }

    /// Edit room settings without exposing the lock.
    pub fn update_settings(&self, edit: impl FnOnce(&mut DockSettings)) {
        self.shared.update_settings(edit);
    }

    /// Drain up to `max` queued events. Only one consumer should poll.
    pub fn poll_events(&self, max: usize) -> Vec<ServiceEvent> {
        let mut rx = lock(&self.shared.events_rx);
        let mut out = Vec::with_capacity(max.min(64));
        while out.len() < max {
            match rx.try_recv() {
                Ok(event) => out.push(event),
                Err(_) => break,
            }
        }
        out
    }

    /// Begin the browser sign-in. `ServiceEvent::LoginUrl` follows, then `State` changes.
    pub fn sign_in(&self) {
        self.shared.start_login();
    }

    /// Forget the stored token and drop the in-memory client.
    pub fn sign_out(&self) {
        self.shared.sign_out();
    }

    /// Re-read the stored token and check the account.
    pub fn retry(&self) {
        self.shared.retry();
    }

    /// Re-check the signed-in account and its LIVE access.
    pub fn check_account(&self) {
        self.shared.check_account();
    }

    /// Debouncing is a UI concern; call this after the person stops typing.
    pub fn search_categories(&self, query: &str) {
        self.shared.search_categories(query);
    }

    /// Create the room from the current settings. Non-blocking; watch `take_start_result` /
    /// `ServiceEvent::LiveStarted`.
    pub fn go_live(&self) {
        self.shared.go_live();
    }

    /// Abandon an in-flight `go_live`; any room it created is ended.
    pub fn cancel_start(&self) {
        self.shared.cancel_start();
    }

    /// Exactly one start outcome per `go_live` (success, failure or cancellation).
    pub fn take_start_result(&self) -> Option<Result<RtmpCredentials>> {
        lock(&self.shared.inner).start_result.take()
    }

    /// End the room after the output stopped/failed. Non-blocking.
    pub fn stream_stopped(&self) {
        self.shared.end_async();
    }

    /// End the room, waiting at most `wait` for Streamlabs to answer. Returns true when the room is
    /// confirmed ended (or there was none). **Blocks the calling thread** — do not call from inside
    /// a Tokio runtime.
    pub fn end_blocking_within(&self, wait: Duration) -> bool {
        self.shared.end_blocking_within(wait)
    }

    /// App-exit helper: [`end_blocking_within`](Self::end_blocking_within) with
    /// [`SHUTDOWN_END_WAIT`].
    pub fn shutdown(&self) -> bool {
        self.end_blocking_within(SHUTDOWN_END_WAIT)
    }

    /// Start watching a public room feed (requires the `live` feature).
    pub fn connect_chat(&self, user: &str) {
        #[cfg(feature = "live")]
        self.shared.connect_chat(user);
        #[cfg(not(feature = "live"))]
        let _ = user;
    }

    /// Stop watching the room feed (requires the `live` feature).
    pub fn disconnect_chat(&self) {
        #[cfg(feature = "live")]
        self.shared.disconnect_chat();
    }
}

impl Drop for TikTokService {
    fn drop(&mut self) {
        let mut inner = lock(&self.shared.inner);
        if let Some(task) = inner.login_task.take() {
            task.abort();
        }
        #[cfg(feature = "live")]
        if let Some(task) = inner.chat.task.take() {
            task.abort();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Inner {
    settings: DockSettings,
    client: Option<StreamlabsClient>,
    live: Option<Arc<AsyncMutex<TikTokLive>>>,
    account: AccountState,
    status: LiveStatus,
    login_task: Option<AbortHandle>,
    /// Bumped whenever a start is requested or cancelled; each worker checks it before and after
    /// the HTTP call so a superseded create ends its own room instead of leaving it behind.
    start_gen: u64,
    start_active: Arc<AtomicU64>,
    /// One-shot result for `take_start_result`.
    start_result: Option<Result<RtmpCredentials>>,
    search_seq: u64,
    categories: Vec<Category>,
    #[cfg(feature = "live")]
    chat: ChatRuntime,
}

#[cfg(feature = "live")]
#[derive(Default)]
struct ChatRuntime {
    task: Option<AbortHandle>,
    status: ChatStatus,
    watching: String,
    stats: ChatStats,
    live_since: Option<Instant>,
}

#[cfg(feature = "live")]
impl ChatRuntime {
    /// Folds one room event into the aggregate. Returns whether the connection state changed.
    fn apply(&mut self, event: &RoomEvent) -> bool {
        match event {
            RoomEvent::Connected { .. } => {
                self.status = ChatStatus::Live;
                self.live_since.get_or_insert_with(Instant::now);
                true
            }
            RoomEvent::Waiting => {
                let changed = self.status != ChatStatus::Waiting;
                self.status = ChatStatus::Waiting;
                changed
            }
            RoomEvent::Reconnecting {
                attempt,
                delay_secs,
            } => {
                self.status = ChatStatus::Reconnecting {
                    attempt: *attempt,
                    delay_secs: *delay_secs,
                };
                true
            }
            RoomEvent::Blocked(why) | RoomEvent::Error(why) => {
                self.status = ChatStatus::Problem(why.clone());
                true
            }
            RoomEvent::LiveEnded => {
                self.status = ChatStatus::Waiting;
                self.live_since = None;
                true
            }
            RoomEvent::Gift {
                gift,
                count,
                streak_done,
                ..
            } => {
                if *streak_done {
                    self.stats.diamonds += u64::from(gift.diamonds) * u64::from(*count);
                    self.stats.gifts += *count;
                }
                false
            }
            RoomEvent::Like {
                count, room_total, ..
            } => {
                // TikTok sends the room's running total; count taps ourselves only when it doesn't.
                self.stats.likes = if *room_total > 0 {
                    self.stats.likes.max(*room_total)
                } else {
                    self.stats.likes + u64::from(*count)
                };
                false
            }
            RoomEvent::Follow { .. } => {
                self.stats.follows += 1;
                false
            }
            RoomEvent::Share { .. } => {
                self.stats.shares += 1;
                false
            }
            RoomEvent::Viewers { now, .. } => {
                self.stats.viewers = *now;
                self.stats.peak = self.stats.peak.max(*now);
                false
            }
            RoomEvent::Chat { .. } | RoomEvent::Join { .. } => false,
        }
    }
}

struct Shared {
    rt: Handle,
    store: Arc<dyn TokenStore>,
    cfg: DockConfig,
    inner: Mutex<Inner>,
    events_tx: mpsc::Sender<ServiceEvent>,
    events_rx: Mutex<mpsc::Receiver<ServiceEvent>>,
    notify: Option<Arc<dyn Fn() + Send + Sync>>,
    dropped: AtomicU64,
}

impl Shared {
    fn publish(&self, event: ServiceEvent) {
        match self.events_tx.try_send(event) {
            Ok(()) => {
                if let Some(notify) = &self.notify {
                    notify();
                }
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    fn publish_state(&self) {
        self.publish(ServiceEvent::State(self.snapshot()));
    }

    fn snapshot(&self) -> ServiceSnapshot {
        let inner = lock(&self.inner);
        ServiceSnapshot {
            account: inner.account.clone(),
            status: inner.status.clone(),
            settings: inner.settings.clone(),
            start_pending: inner.status == LiveStatus::Starting,
            categories: inner.categories.clone(),
            dropped_events: self.dropped.load(Ordering::Relaxed),
            #[cfg(feature = "live")]
            chat: ChatSnapshot {
                status: inner.chat.status.clone(),
                watching: inner.chat.watching.clone(),
                stats: inner.chat.stats.clone(),
                live_since: inner.chat.live_since,
            },
        }
    }

    fn update_settings(&self, edit: impl FnOnce(&mut DockSettings)) {
        let changed = {
            let mut inner = lock(&self.inner);
            let before = inner.settings.clone();
            edit(&mut inner.settings);
            inner.settings != before
        };
        if changed {
            self.publish_state();
        }
    }

    fn api_base(&self) -> String {
        self.cfg
            .api_base
            .clone()
            .unwrap_or_else(|| DEFAULT_BASE.into())
    }

    fn connect(self: &Arc<Self>, token: &str) {
        match StreamlabsClient::with_base(token, self.api_base()) {
            Ok(client) => {
                let mut live = TikTokLive::new(client.clone());
                if let Some(path) = &self.cfg.session_file {
                    live = live.with_session_file(path);
                }
                let live = Arc::new(AsyncMutex::new(live));
                {
                    let mut inner = lock(&self.inner);
                    inner.client = Some(client.clone());
                    inner.live = Some(live.clone());
                    inner.account = AccountState::Checking;
                }
                self.publish_state();

                let shared = self.clone();
                let recovered = live;
                self.rt.spawn(async move {
                    let result = recovered.lock().await.recover_orphan().await;
                    shared.finish_recover(result);
                });

                let shared = self.clone();
                self.rt.spawn(async move {
                    let result = client.account_info().await;
                    shared.finish_account(result);
                });
            }
            Err(e) => {
                lock(&self.inner).account = AccountState::Failed(e.to_string());
                self.publish_state();
            }
        }
    }

    fn sign_out(&self) {
        {
            let mut inner = lock(&self.inner);
            if let Some(task) = inner.login_task.take() {
                task.abort();
            }
            // Invalidate an in-flight start: it will end any room it created rather than strand it.
            inner.start_gen = inner.start_gen.wrapping_add(1);
            inner.start_active.store(inner.start_gen, Ordering::SeqCst);
            let _ = self.store.clear();
            inner.client = None;
            inner.live = None;
            inner.account = AccountState::SignedOut;
            inner.categories.clear();
            inner.status = LiveStatus::Idle;
            inner.start_result = None;
        }
        self.publish_state();
    }

    fn retry(self: &Arc<Self>) {
        if let Ok(Some(token)) = self.store.load() {
            self.connect(&token);
        } else {
            self.sign_out();
        }
    }

    fn check_account(self: &Arc<Self>) {
        let Some(client) = lock(&self.inner).client.clone() else {
            return;
        };
        lock(&self.inner).account = AccountState::Checking;
        self.publish_state();
        let shared = self.clone();
        self.rt.spawn(async move {
            let result = client.account_info().await;
            shared.finish_account(result);
        });
    }

    fn start_login(self: &Arc<Self>) {
        if let Some(task) = lock(&self.inner).login_task.take() {
            task.abort();
        }
        lock(&self.inner).account = AccountState::SigningIn { url: None };
        self.publish_state();

        let api = self.api_base();
        let web = self
            .cfg
            .web_base
            .clone()
            .unwrap_or_else(|| "https://streamlabs.com".into());
        let shared = self.clone();
        let task = self.rt.spawn(async move {
            match LoginFlow::begin_with_base(&api, &web).await {
                Ok(flow) => {
                    shared.on_login_url(flow.url.clone());
                    let result = flow.complete(LOGIN_TIMEOUT).await;
                    shared.on_token(result);
                }
                Err(e) => shared.on_token(Err(e)),
            }
        });
        lock(&self.inner).login_task = Some(task.abort_handle());
    }

    fn on_login_url(&self, url: String) {
        lock(&self.inner).account = AccountState::SigningIn {
            url: Some(url.clone()),
        };
        self.publish_state();
        self.publish(ServiceEvent::LoginUrl(url));
    }

    fn on_token(self: &Arc<Self>, token: Result<String>) {
        lock(&self.inner).login_task = None;
        match token {
            Ok(token) => {
                if let Err(e) = self.store.save(&token) {
                    lock(&self.inner).status =
                        LiveStatus::Error(format!("Couldn't save sign-in: {e}"));
                    self.publish_state();
                }
                self.connect(&token);
            }
            Err(e) => {
                {
                    let mut inner = lock(&self.inner);
                    inner.account = AccountState::SignedOut;
                    inner.status = LiveStatus::Error(e.to_string());
                }
                self.publish_state();
            }
        }
    }

    fn finish_account(&self, result: Result<AccountInfo>) {
        match result {
            Ok(info) => lock(&self.inner).account = AccountState::Ready(info),
            Err(e) if is_unauthorized(&e) => self.session_expired(),
            Err(e) => lock(&self.inner).account = AccountState::Failed(e.to_string()),
        }
        self.publish_state();
    }

    fn finish_recover(&self, result: Result<bool>) {
        let ended_orphan = matches!(result, Ok(true));
        if ended_orphan {
            lock(&self.inner).status =
                LiveStatus::Error("Ended a TikTok room left open by a previous session.".into());
        }
        self.publish_state();
        self.publish(ServiceEvent::Recovered { ended_orphan });
    }

    /// The stored token was rejected. Drop the in-memory client so retry/sign-in rebuilds it, but
    /// keep the token on disk: only an explicit sign-out clears it.
    fn session_expired(&self) {
        let mut inner = lock(&self.inner);
        Self::expire_locked(&mut inner);
    }

    fn expire_locked(inner: &mut Inner) {
        inner.client = None;
        if inner.status != LiveStatus::Live {
            inner.live = None;
            inner.status = LiveStatus::Idle;
        }
        inner.account = AccountState::Expired;
        inner.start_gen = inner.start_gen.wrapping_add(1);
        inner.start_active.store(inner.start_gen, Ordering::SeqCst);
    }

    fn search_categories(self: &Arc<Self>, query: &str) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let Some(client) = lock(&self.inner).client.clone() else {
            return;
        };
        let seq = {
            let mut inner = lock(&self.inner);
            inner.search_seq = inner.search_seq.wrapping_add(1);
            inner.search_seq
        };
        let shared = self.clone();
        self.rt.spawn(async move {
            let result = client.search_categories(&query).await;
            if lock(&shared.inner).search_seq != seq {
                return; // superseded by a newer search
            }
            let event = match result {
                Ok(categories) => {
                    lock(&shared.inner).categories = categories.clone();
                    ServiceEvent::Categories {
                        query,
                        result: Ok(categories),
                    }
                }
                Err(e) => ServiceEvent::Categories {
                    query,
                    result: Err(e.to_string()),
                },
            };
            shared.publish(event);
        });
    }

    fn go_live(self: &Arc<Self>) {
        let (live, params, gen, active) = {
            let mut inner = lock(&self.inner);
            if inner.status == LiveStatus::Starting {
                // A create is already running; it will deliver its own result.
                return;
            }
            if inner.status == LiveStatus::Live {
                inner.start_result = Some(Err(Error::AlreadyLive));
                drop(inner);
                self.publish(ServiceEvent::LiveStartFailed {
                    error: Error::AlreadyLive.to_string(),
                });
                return;
            }
            let Some(live) = inner.live.clone() else {
                let error = if inner.account.needs_sign_in() {
                    Error::Login(REAUTH.into())
                } else {
                    Error::NotSignedIn
                };
                let text = error.to_string();
                inner.start_result = Some(Err(error));
                drop(inner);
                self.publish(ServiceEvent::LiveStartFailed { error: text });
                return;
            };
            if !inner.account.is_ready() {
                let error = match &inner.account {
                    AccountState::Checking => Error::Unexpected(
                        "still checking this account's TikTok LIVE access; try again in a moment"
                            .into(),
                    ),
                    AccountState::Failed(msg) => Error::Login(msg.clone()),
                    AccountState::Expired => Error::Login(REAUTH.into()),
                    _ => Error::NotEligible,
                };
                let text = error.to_string();
                inner.start_result = Some(Err(error));
                drop(inner);
                self.publish(ServiceEvent::LiveStartFailed { error: text });
                return;
            }
            inner.status = LiveStatus::Starting;
            inner.start_gen = inner.start_gen.wrapping_add(1);
            inner.start_active.store(inner.start_gen, Ordering::SeqCst);
            let gen = inner.start_gen;
            let active = inner.start_active.clone();
            let s = &inner.settings;
            let params = LiveParams {
                title: s.title.clone(),
                category: (!s.category_id.is_empty()).then(|| Category {
                    full_name: s.category_name.clone(),
                    game_mask_id: s.category_id.clone(),
                }),
                mature: s.mature,
            };
            (live, params, gen, active)
        };
        self.publish_state();

        let shared = self.clone();
        self.rt.spawn(async move {
            let owner = live.clone();
            let mut live = live.lock().await;
            // Cancelled while waiting for another call: don't create a room at all.
            if active.load(Ordering::SeqCst) != gen {
                return;
            }
            let result = live
                .go_live(&params)
                .await
                .map(|session| (RtmpCredentials::from(session), session.id.clone()));
            if result.is_ok() && active.load(Ordering::SeqCst) != gen {
                // The host cancelled while the request was in flight and the room exists now. Close
                // it before the next start can see it as "already live".
                let _ = live.end().await;
                return;
            }
            let room_id = result.as_ref().ok().map(|(_, id)| id.clone());
            // Publish the start outcome before releasing the room lock so an `end_async` worker
            // waiting behind us can never run first and then be overwritten by `Live`.
            shared.finish_start(gen, result, room_id, owner);
        });
    }

    fn cancel_start(&self) {
        let cancelled = {
            let mut inner = lock(&self.inner);
            if inner.status != LiveStatus::Starting {
                false
            } else {
                inner.start_gen = inner.start_gen.wrapping_add(1);
                inner.start_active.store(inner.start_gen, Ordering::SeqCst);
                inner.status = LiveStatus::Idle;
                inner.start_result = None;
                true
            }
        };
        if cancelled {
            self.publish_state();
            self.publish(ServiceEvent::StartCancelled);
        }
    }

    fn finish_start(
        self: &Arc<Self>,
        gen: u64,
        result: Result<(RtmpCredentials, String)>,
        room_id: Option<String>,
        live: Arc<AsyncMutex<TikTokLive>>,
    ) {
        let mut inner = lock(&self.inner);
        if inner.start_gen != gen {
            drop(inner);
            // A cancelled/superseded create finished anyway: end the room it made (by id, so a
            // newer room is never touched) and never publish its credentials.
            if let Some(id) = room_id {
                self.rt.spawn(async move {
                    let _ = live.lock().await.end_room(&id).await;
                });
            }
            return;
        }

        if matches!(&result, Err(e) if is_unauthorized(e)) {
            // The token went stale between the account check and the start.
            Self::expire_locked(&mut inner);
            inner.start_result = Some(Err(Error::Login(REAUTH.into())));
            drop(inner);
            self.publish_state();
            self.publish(ServiceEvent::LiveStartFailed {
                error: REAUTH.into(),
            });
            return;
        }

        let event = match &result {
            Ok((credentials, id)) => {
                inner.status = LiveStatus::Live;
                ServiceEvent::LiveStarted(LiveStarted {
                    credentials: credentials.clone(),
                    room_id: id.clone(),
                })
            }
            Err(e) => {
                inner.status = LiveStatus::Error(e.to_string());
                ServiceEvent::LiveStartFailed {
                    error: e.to_string(),
                }
            }
        };
        inner.start_result = Some(result.map(|(credentials, _)| credentials));
        drop(inner);
        self.publish_state();
        self.publish(event);
    }

    fn end_async(self: &Arc<Self>) {
        let Some(live) = lock(&self.inner).live.clone() else {
            return;
        };
        {
            let mut inner = lock(&self.inner);
            if inner.status == LiveStatus::Idle {
                return;
            }
            inner.status = LiveStatus::Ending;
        }
        self.publish_state();
        let shared = self.clone();
        self.rt.spawn(async move {
            // Serialised behind any in-flight start by the mutex.
            let result = match live.lock().await.end().await {
                Err(Error::NotLive) => Ok(()),
                result => result,
            };
            shared.finish_end(result);
        });
    }

    fn finish_end(&self, result: Result<()>) {
        let event = match &result {
            Ok(()) => {
                lock(&self.inner).status = LiveStatus::Idle;
                ServiceEvent::LiveEnded { error: None }
            }
            Err(e) => {
                let message = format!("Couldn't end the TikTok room: {e}");
                lock(&self.inner).status = LiveStatus::Error(message.clone());
                ServiceEvent::LiveEnded {
                    error: Some(message),
                }
            }
        };
        self.publish_state();
        self.publish(event);
    }

    fn end_blocking_within(&self, wait: Duration) -> bool {
        let Some(live) = lock(&self.inner).live.clone() else {
            return false;
        };
        // Leave the status untouched while waiting: on timeout the room is still live and the host
        // must keep showing it that way (the durable session id is retried by `recover_orphan`).
        let outcome: Option<Result<()>> = self.rt.block_on(async move {
            tokio::time::timeout(wait, async move {
                match live.lock().await.end().await {
                    Err(Error::NotLive) => Ok(()),
                    result => result,
                }
            })
            .await
            .ok()
        });

        match outcome {
            Some(Ok(())) => {
                lock(&self.inner).status = LiveStatus::Idle;
                self.publish_state();
                self.publish(ServiceEvent::LiveEnded { error: None });
                true
            }
            Some(Err(e)) => {
                let message = format!("Couldn't end the TikTok room: {e}");
                lock(&self.inner).status = LiveStatus::Error(message.clone());
                self.publish_state();
                self.publish(ServiceEvent::LiveEnded {
                    error: Some(message),
                });
                false
            }
            // Timed out: leave the status and the durable session id alone for `recover_orphan`.
            None => false,
        }
    }

    #[cfg(feature = "live")]
    fn connect_chat(self: &Arc<Self>, user: &str) {
        let user = user.trim().trim_start_matches('@').to_string();
        if user.is_empty() {
            return;
        }
        let notify = self
            .notify
            .clone()
            .unwrap_or_else(|| Arc::new(|| {}) as Arc<dyn Fn() + Send + Sync>);
        let mut inner = lock(&self.inner);
        if let Some(task) = inner.chat.task.take() {
            task.abort();
        }
        inner.chat.status = ChatStatus::Connecting;
        inner.chat.watching = user.clone();
        inner.chat.stats = ChatStats::default();
        inner.chat.live_since = None;
        let mut room = LiveRoom::connect(&self.rt, &user, notify);
        let shared = self.clone();
        let task = self.rt.spawn(async move {
            let mut ticker = tokio::time::interval(CHAT_TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let events: Vec<RoomEvent> = room.drain().collect();
                for event in events {
                    shared.apply_chat_event(event);
                }
            }
        });
        inner.chat.task = Some(task.abort_handle());
        drop(inner);
        self.publish_state();
    }

    #[cfg(feature = "live")]
    fn disconnect_chat(&self) {
        let mut inner = lock(&self.inner);
        if let Some(task) = inner.chat.task.take() {
            task.abort();
        }
        inner.chat.status = ChatStatus::Off;
        inner.chat.watching.clear();
        inner.chat.live_since = None;
        drop(inner);
        self.publish_state();
    }

    #[cfg(feature = "live")]
    fn apply_chat_event(&self, event: RoomEvent) {
        let changed = lock(&self.inner).chat.apply(&event);
        if changed {
            self.publish_state();
        }
        self.publish(ServiceEvent::Room(event));
    }
}

/// Streamlabs answers 401 when the stored token is rejected or expired.
fn is_unauthorized(e: &Error) -> bool {
    matches!(e, Error::Api { status: 401, .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "live")]
    use crate::{live::Event as RoomEvent, live::GiftInfo, live::Viewer};
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn store_with_token(token: &str) -> Arc<dyn TokenStore> {
        let store = crate::store::MemoryStore::default();
        store.save(token).unwrap();
        Arc::new(store) as Arc<dyn TokenStore>
    }

    fn api_base(server: &MockServer) -> String {
        format!("{}/api/v5/slobs", server.uri())
    }

    async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn earlier_titles_are_kept_once_and_the_newest_first() {
        let mut s = DockSettings::default();
        s.used_title();
        assert!(s.recent_titles.is_empty(), "an empty title is none");
        for t in ["one", "two", " one ", "three"] {
            s.title = t.into();
            s.used_title();
        }
        assert_eq!(s.recent_titles, ["three", "one", "two"]);
        for n in 0..20 {
            s.title = n.to_string();
            s.used_title();
        }
        assert_eq!(s.recent_titles.len(), RECENT_TITLES);
        // Settings from before there were any still open.
        let old: DockSettings = serde_json::from_str(r#"{"enabled":true,"title":"x"}"#).unwrap();
        assert!(old.enabled && old.recent_titles.is_empty());
    }

    #[tokio::test]
    async fn commands_round_trip_through_the_snapshot() {
        let service = TikTokService::new(
            Handle::current(),
            Arc::new(crate::store::MemoryStore::default()),
            DockSettings::default(),
            DockConfig::default(),
        );
        service.execute(Command::SetEnabled(true));
        service.execute(Command::SetTitle("Build night".into()));
        service.execute(Command::SetCategory {
            name: "Software".into(),
            id: "42".into(),
        });
        service.execute(Command::SetMature(true));
        service.execute(Command::SetCategoryQuery("Games".into()));

        let snapshot = service.snapshot();
        assert!(snapshot.settings.enabled);
        assert!(snapshot.settings.mature);
        assert_eq!(snapshot.settings.title, "Build night");
        assert_eq!(snapshot.settings.category_name, "Games");
        assert!(snapshot.settings.category_id.is_empty());
        assert_eq!(snapshot.status, LiveStatus::Idle);
        assert!(matches!(snapshot.account, AccountState::SignedOut));

        let states = service
            .poll_events(100)
            .into_iter()
            .filter(|e| matches!(e, ServiceEvent::State(_)))
            .count();
        assert!(states >= 5, "every settings change should publish a state");
    }

    #[tokio::test]
    async fn start_and_end_round_trip_with_a_mocked_streamlabs() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v5/slobs/tiktok/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "user": {"username": "kel"},
                "can_be_live": true
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v5/slobs/tiktok/stream/start"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "123",
                "rtmp": "rtmp://tiktok.example/live",
                "key": "secret"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v5/slobs/tiktok/stream/123/end"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": true})))
            .mount(&server)
            .await;

        let service = TikTokService::new(
            Handle::current(),
            store_with_token("token"),
            DockSettings {
                title: "Hello".into(),
                ..Default::default()
            },
            DockConfig {
                api_base: Some(api_base(&server)),
                ..Default::default()
            },
        );
        wait_until("account ready", || service.snapshot().account.is_ready()).await;

        service.go_live();
        wait_until("live", || service.snapshot().status == LiveStatus::Live).await;
        let creds = service
            .take_start_result()
            .expect("one start result")
            .expect("start succeeds");
        assert_eq!(creds.server, "rtmp://tiktok.example/live");
        assert_eq!(creds.key, "secret");

        service.stream_stopped();
        wait_until("idle", || service.snapshot().status == LiveStatus::Idle).await;

        let events = service.poll_events(100);
        assert!(events
            .iter()
            .any(|e| matches!(e, ServiceEvent::LiveStarted(_))));
        assert!(events
            .iter()
            .any(|e| matches!(e, ServiceEvent::LiveEnded { error: None })));
    }

    #[tokio::test]
    async fn a_rejected_token_maps_to_the_expired_state() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v5/slobs/tiktok/info"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": "nope"})))
            .mount(&server)
            .await;

        let service = TikTokService::new(
            Handle::current(),
            store_with_token("stale"),
            DockSettings::default(),
            DockConfig {
                api_base: Some(api_base(&server)),
                ..Default::default()
            },
        );
        wait_until("expired", || service.snapshot().account.needs_sign_in()).await;
        assert!(!service.snapshot().account.is_ready());
    }

    #[cfg(feature = "live")]
    #[test]
    fn chat_stats_fold_room_events() {
        let mut chat = ChatRuntime::default();
        assert!(chat.apply(&RoomEvent::Connected {
            room_id: "1".into()
        }));
        assert_eq!(chat.status, ChatStatus::Live);
        assert!(chat.live_since.is_some());

        let viewer = Viewer {
            id: 7,
            handle: "fan".into(),
            nickname: "Fan".into(),
            ..Default::default()
        };
        chat.apply(&RoomEvent::Viewers { now: 12, total: 40 });
        chat.apply(&RoomEvent::Viewers { now: 9, total: 41 });
        chat.apply(&RoomEvent::Follow {
            viewer: viewer.clone(),
        });
        chat.apply(&RoomEvent::Share {
            viewer: viewer.clone(),
        });
        chat.apply(&RoomEvent::Like {
            viewer: viewer.clone(),
            count: 3,
            room_total: 0,
        });
        chat.apply(&RoomEvent::Like {
            viewer: viewer.clone(),
            count: 3,
            room_total: 20,
        });
        let gift = GiftInfo {
            id: 1,
            name: "Rose".into(),
            image_url: String::new(),
            diamonds: 2,
        };
        // A running combo doesn't count until the streak is done.
        assert!(!chat.apply(&RoomEvent::Gift {
            viewer: viewer.clone(),
            gift: gift.clone(),
            count: 5,
            streak_done: false,
            group_id: 1,
        }));
        assert_eq!(chat.stats.diamonds, 0);
        chat.apply(&RoomEvent::Gift {
            viewer,
            gift,
            count: 5,
            streak_done: true,
            group_id: 1,
        });

        assert_eq!(
            chat.stats,
            ChatStats {
                viewers: 9,
                peak: 12,
                likes: 20,
                follows: 1,
                shares: 1,
                diamonds: 10,
                gifts: 5,
            }
        );
        assert!(chat.apply(&RoomEvent::LiveEnded));
        assert_eq!(chat.status, ChatStatus::Waiting);
        assert!(chat.live_since.is_none());
    }
}
