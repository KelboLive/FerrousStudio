//! The TikTok LIVE dock: signs in to Streamlabs, creates this stream's TikTok LIVE room (title,
//! category, mature flag) and hands its server and key to the stream when Start Streaming is pressed,
//! then ends the room when the stream stops. The dock itself lives in the `ferrous-tiktok` crate.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use ferrous_core::Settings;
use ferrous_tiktok::live::{ChatSettings, LiveChat};
use ferrous_tiktok::{
    DockConfig, DockSettings, MemoryStore, RtmpCredentials, TikTokDock, TokenStore,
};

/// TikTok dock and live-chat state for the app.
pub struct TikTok {
    pub dock: TikTokDock,
    /// The TikTok LIVE Chat dock: chat, gifts, follows and live numbers from the room.
    pub chat: LiveChat,
    chat_saved: String,
    /// Start Streaming was pressed and the LIVE room is being created.
    pub pending: bool,
    /// The popup row the room's server and key go into.
    pub fill: Option<usize>,
    /// A stream started with this room's key is (or was just) running.
    live_stream: bool,
    /// When that stream first connected.
    live_at: Option<Instant>,
    saved: String,
    last_save: Instant,
}

fn settings_path() -> std::path::PathBuf {
    ferrous_core::paths::config_dir().join("tiktok.json")
}

/// The app's fonts, icons and colour, for the docks the TikTok crate draws.
fn look() -> ferrous_tiktok::Look {
    use crate::icons::Icon as App;
    use ferrous_tiktok::{Icon, Look};
    Look {
        text: crate::fonts::family(crate::fonts::UI),
        strong: crate::fonts::family(crate::fonts::DISPLAY),
        numbers: crate::fonts::family(crate::fonts::NUMBERS),
        base: crate::theme::surface(),
        card: crate::theme::card_fill(),
        field: crate::theme::well(),
        accent: crate::theme::accent(),
        on_accent: crate::theme::on_accent(),
        icon: |icon| {
            match icon {
                Icon::Heart => App::Heart,
                Icon::Follower => App::UserPlus,
                Icon::Share => App::Share,
                Icon::Crown => App::Crown,
                Icon::Reply => App::Question,
                Icon::Menu => App::Dots,
                Icon::Done => App::Thanks,
                Icon::Close => App::Close,
                Icon::Chat => App::Chat,
                Icon::Warn => App::Warn,
                Icon::Down => App::ArrowDown,
                Icon::Bell => App::Alerts,
                Icon::Camera => App::Monitor,
                Icon::External => App::External,
                Icon::Stream => App::Broadcast,
                Icon::Stop => App::Square,
                Icon::Search => App::Search,
                Icon::Ok => App::Check,
                Icon::Retry => App::Redo,
                Icon::Game => App::Game,
                Icon::Recent => App::Clock,
                Icon::Muted => App::Muted,
                Icon::Mic => App::Mic,
                Icon::Watch => App::Eye,
                Icon::Open => App::CaretDown,
                Icon::Next => App::CaretRight,
            }
            .glyph()
        },
    }
}

fn chat_settings_path() -> std::path::PathBuf {
    ferrous_core::paths::config_dir().join("tiktok-chat.json")
}

/// Whether the saved TikTok dock settings have "Use TikTok for the next stream" on, without
/// building the dock (its runtime, HTTP client and keyring handle are only built when needed).
pub fn saved_enabled() -> bool {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<DockSettings>(&s).ok())
        .is_some_and(|s| s.enabled)
}

impl TikTok {
    /// Creates the TikTok state, or `None` if unavailable.
    pub fn new(ctx: &egui::Context) -> Option<Self> {
        // The dock's network work runs on a small runtime of its own, off the UI thread.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| log::warn!("TikTok dock disabled: {e}"))
            .ok()?;
        let handle = rt.handle().clone();
        std::thread::Builder::new()
            .name("tiktok".into())
            .spawn(move || rt.block_on(std::future::pending::<()>()))
            .ok()?;
        let store: Arc<dyn TokenStore> = match ferrous_tiktok::store::KeyringStore::new(
            "Ferrous Studio",
            "streamlabs-tiktok",
        ) {
            Ok(k) => Arc::new(k),
            Err(e) => {
                log::warn!("TikTok: can't use Windows Credential Manager ({e}); the sign-in lasts until Ferrous Studio closes");
                Arc::new(MemoryStore::default())
            }
        };
        let saved = std::fs::read_to_string(settings_path()).unwrap_or_default();
        let settings: DockSettings = serde_json::from_str(&saved).unwrap_or_default();
        let cfg = DockConfig {
            session_file: Some(ferrous_core::paths::config_dir().join("tiktok.session")),
            ..Default::default()
        };
        let chat_saved = std::fs::read_to_string(chat_settings_path()).unwrap_or_default();
        let mut chat = LiveChat::new(
            ctx.clone(),
            handle.clone(),
            serde_json::from_str::<ChatSettings>(&chat_saved).unwrap_or_default(),
        );
        chat.look = look();
        let mut dock = TikTokDock::new(ctx.clone(), handle, store, settings, cfg);
        dock.look = look();
        Some(Self {
            dock,
            chat,
            chat_saved,
            pending: false,
            fill: None,
            live_stream: false,
            live_at: None,
            saved,
            last_save: Instant::now(),
        })
    }

    /// Whether TikTok streaming is enabled.
    pub fn enabled(&self) -> bool {
        self.dock.tiktok_enabled()
    }

    /// Start Streaming was pressed with TikTok on: create the room first.
    pub fn request_start(&mut self, fill: usize) {
        self.pending = true;
        self.fill = Some(fill);
        self.dock.request_start();
    }

    /// The Start Streaming prompt was dismissed: abandon a room that is still being created.
    pub fn cancel_start(&mut self) {
        self.pending = false;
        self.fill = None;
        self.dock.cancel_start();
    }

    /// Once a frame: the room, when it's ready (or failed).
    pub fn poll_start(&mut self) -> Option<ferrous_tiktok::Result<RtmpCredentials>> {
        let r = self.dock.poll_start()?;
        self.pending = false;
        self.live_stream = r.is_ok();
        // Going live on TikTok: open the room's chat and numbers (it waits until the LIVE starts).
        // Always this account's, even when somebody else's was being watched.
        if r.is_ok() {
            if let Some(u) = self.dock.username() {
                if !self.chat.is_watching(&u) {
                    self.chat.connect(&u);
                }
            }
        }
        Some(r)
    }

    /// Once a frame: ends the room when the stream it was made for has stopped (or never connected).
    pub fn watch_stream(&mut self, streaming_or_starting: bool) {
        if self.live_stream && !streaming_or_starting {
            self.live_stream = false;
            self.live_at = None;
            // The room is ending: stop polling its chat instead of leaving a zombie connection.
            self.chat.disconnect();
            self.dock.stream_stopped();
        }
    }

    /// When this TikTok LIVE's stream connected (stamped the first time it's seen connected).
    pub fn live_since(&mut self, connected: bool) -> Option<Instant> {
        if self.live_stream && connected && self.live_at.is_none() {
            self.live_at = Some(Instant::now());
        }
        self.live_at
    }

    /// Saves the dock's settings when they change (checked every couple of seconds).
    pub fn persist(&mut self, force: bool) {
        if !force && self.last_save.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_save = Instant::now();
        if let Ok(now) = serde_json::to_string_pretty(&self.chat.settings) {
            if now != self.chat_saved {
                if let Err(e) = ferrous_core::paths::write_atomic(&chat_settings_path(), &now, None)
                {
                    log::warn!("TikTok: couldn't save the chat dock settings: {e}");
                }
                self.chat_saved = now;
            }
        }
        let Ok(now) = serde_json::to_string_pretty(&self.dock.settings()) else {
            return;
        };
        if now != self.saved {
            if let Err(e) = ferrous_core::paths::write_atomic(&settings_path(), &now, None) {
                log::warn!("TikTok: couldn't save the dock settings: {e}");
            }
            self.saved = now;
        }
    }

    /// App exit: end a room that is still open and save the settings.
    ///
    /// The end gets a short, bounded wait (`SHUTDOWN_END_WAIT`) instead of the old 10 s `end_blocking`
    /// hold on the window. The durable session file means a slower end is retried by `recover_orphan`
    /// on the next launch.
    pub fn shutdown(&mut self) {
        self.persist(true);
        if self.live_stream || self.dock.is_live() {
            self.dock
                .end_blocking_within(ferrous_tiktok::dock::SHUTDOWN_END_WAIT);
        }
    }
}

/// The popup row for the main stream, when no "ask each time" destination is TikTok's: its server
/// and key replace the main stream's for this session.
pub const MAIN_ENTRY: &str = "TikTok LIVE (main stream)";

/// The Start Streaming popup's rows when TikTok is on, and which row the LIVE room fills: an enabled
/// "ask each time" destination named like TikTok, or else a main-stream row added first.
pub fn prompt_entries(settings: &Settings) -> (Vec<(String, String, String)>, usize) {
    let mut entries: Vec<(String, String, String)> = settings
        .destinations
        .iter()
        .filter(|d| d.enabled && d.ask_each_time)
        .map(|d| (d.name.clone(), String::new(), String::new()))
        .collect();
    match entries
        .iter()
        .position(|(n, _, _)| n.to_ascii_lowercase().contains("tiktok"))
    {
        Some(i) => (entries, i),
        None => {
            entries.insert(0, (MAIN_ENTRY.to_string(), String::new(), String::new()));
            (entries, 0)
        }
    }
}

/// A server URL and stream key.
pub type Creds = (String, String);

/// Splits the popup's rows into destination keys and the main-stream override.
pub fn split_keys(mut keys: HashMap<String, Creds>) -> (HashMap<String, Creds>, Option<Creds>) {
    let main = keys.remove(MAIN_ENTRY);
    (keys, main)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiktok_destination_gets_the_room_else_a_main_stream_row() {
        let mut s = Settings::default();
        let (e, i) = prompt_entries(&s);
        assert_eq!((e.len(), e[i].0.as_str()), (1, MAIN_ENTRY));
        s.destinations.push(ferrous_core::StreamDestination {
            name: "TikTok".into(),
            enabled: true,
            ask_each_time: true,
            ..Default::default()
        });
        s.destinations.push(ferrous_core::StreamDestination {
            name: "Kick".into(),
            enabled: true,
            ask_each_time: true,
            ..Default::default()
        });
        let (e, i) = prompt_entries(&s);
        assert_eq!((e.len(), e[i].0.as_str()), (2, "TikTok"));
        let (keys, main) = split_keys(HashMap::from([
            (MAIN_ENTRY.to_string(), ("rtmp://a".into(), "k".into())),
            ("Kick".to_string(), ("rtmp://b".into(), "j".into())),
        ]));
        assert_eq!(main, Some(("rtmp://a".to_string(), "k".to_string())));
        assert!(keys.contains_key("Kick") && keys.len() == 1);
    }
}
