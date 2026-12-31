//! UI-agnostic service layer.
//!
//! [`TikTokLive`] is the low-level room handle: create with `go_live`, write the credentials into
//! the host's RTMP fields, end with `end`. [`TikTokService`] is the headless state machine built on
//! it - sign-in, settings, room lifecycle, category search and the public chat feed - with a
//! command/event API that both the egui dock and the Qt bridge drive.
//!
//! Wire the low-level handle up in three places:
//!   * Start Streaming -> `TikTokLive::go_live`, then `host.set_custom_rtmp(..)`
//!   * Stop Streaming  -> `TikTokLive::end`, then `host.restore_rtmp()`
//!   * category field  -> `search_categories` (debounce keystrokes in the UI)

mod session;

pub use session::{
    AccountState, Command, DockConfig, DockSettings, LiveStarted, LiveStatus, ServiceEvent,
    ServiceSnapshot, TikTokService, REAUTH, SHUTDOWN_END_WAIT,
};
#[cfg(feature = "live")]
pub use session::{ChatSnapshot, ChatStats, ChatStatus};

use std::path::PathBuf;
use std::time::Duration;

use crate::api::{AccountInfo, Category, LiveSession, StartRequest, StreamlabsClient};
use crate::error::{Error, Result};

/// What Ferrous must implement: write into / restore its custom-RTMP fields.
pub trait RtmpHost {
    fn set_custom_rtmp(&mut self, server: &str, key: &str);
    /// Put back whatever the user had in the fields before we overwrote them.
    fn restore_rtmp(&mut self);
}

/// What gets written into the host's custom-RTMP fields.
#[derive(Clone)]
pub struct RtmpCredentials {
    pub server: String,
    pub key: String,
}

impl From<&LiveSession> for RtmpCredentials {
    fn from(s: &LiveSession) -> Self {
        Self {
            server: s.rtmp_url.clone(),
            key: s.stream_key.clone(),
        }
    }
}

// Never print the stream key.
impl std::fmt::Debug for RtmpCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtmpCredentials")
            .field("server", &self.server)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// Parameters for starting a live session.
#[derive(Debug, Clone, Default)]
pub struct LiveParams {
    pub title: String,
    /// `None` means the "Other" category.
    pub category: Option<Category>,
    pub mature: bool,
}

/// A TikTok LIVE session managed through the Streamlabs client.
pub struct TikTokLive {
    client: StreamlabsClient,
    session: Option<LiveSession>,
    session_file: Option<PathBuf>,
}

impl TikTokLive {
    /// Creates a session manager with no active session.
    pub fn new(client: StreamlabsClient) -> Self {
        Self {
            client,
            session: None,
            session_file: None,
        }
    }

    /// Remember the running room's id on disk (id only, never the key) so a room
    /// orphaned by a crash can be ended on the next launch via `recover_orphan`.
    pub fn with_session_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.session_file = Some(path.into());
        self
    }

    /// End a room, retrying transient failures. The id is kept until the server confirms (or says
    /// the room no longer exists), so a failed end can still be recovered on the next launch.
    async fn end_confirmed(&self, id: &str) -> Result<()> {
        let mut delay = Duration::from_secs(1);
        let mut last = None;
        for attempt in 0..3 {
            match self.client.end(id).await {
                Ok(()) => return Ok(()),
                Err(Error::Api { status: 404, .. }) => return Ok(()),
                Err(e) => {
                    last = Some(e);
                    if attempt < 2 {
                        tokio::time::sleep(delay).await;
                        delay *= 2;
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| Error::Unexpected("stream end failed".into())))
    }

    /// End a room left over from a previous run. Returns `true` if one was found and ended.
    /// The file is removed only after the server confirms, so a failed end is retried next launch.
    pub async fn recover_orphan(&self) -> Result<bool> {
        let Some(path) = &self.session_file else {
            return Ok(false);
        };
        let Ok(id) = std::fs::read_to_string(path) else {
            return Ok(false);
        };
        let id = id.trim().to_owned();
        if id.is_empty() {
            let _ = std::fs::remove_file(path);
            return Ok(false);
        }
        self.end_confirmed(&id).await?;
        let _ = std::fs::remove_file(path);
        Ok(true)
    }

    /// Whether a session is currently active.
    pub fn is_live(&self) -> bool {
        self.session.is_some()
    }

    pub async fn account(&self) -> Result<AccountInfo> {
        self.client.account_info().await
    }

    pub async fn search_categories(&self, query: &str) -> Result<Vec<Category>> {
        self.client.search_categories(query).await
    }

    /// Create the LIVE room and return the credentials. Does not touch the host.
    pub async fn go_live(&mut self, params: &LiveParams) -> Result<&LiveSession> {
        if self.session.is_some() {
            return Err(Error::AlreadyLive);
        }
        if !self.client.account_info().await?.can_be_live {
            return Err(Error::NotEligible);
        }
        let session = self
            .client
            .start(&StartRequest {
                title: params.title.clone(),
                category_id: params
                    .category
                    .as_ref()
                    .map(|c| c.game_mask_id.clone())
                    .unwrap_or_default(),
                mature: params.mature,
            })
            .await?;
        if let Some(path) = &self.session_file {
            let _ = std::fs::write(path, &session.id); // best effort
        }
        Ok(self.session.insert(session))
    }

    /// Convenience: `go_live` + write the result into the host's RTMP fields.
    pub async fn go_live_into(
        &mut self,
        params: &LiveParams,
        host: &mut dyn RtmpHost,
    ) -> Result<()> {
        let s = self.go_live(params).await?;
        host.set_custom_rtmp(&s.rtmp_url, &s.stream_key);
        Ok(())
    }

    /// End the LIVE room. The local session is kept if the server cannot confirm the end, so a
    /// retry (or `recover_orphan` on the next launch) can still close it instead of orphaning it.
    pub async fn end(&mut self) -> Result<()> {
        let id = self.session.as_ref().ok_or(Error::NotLive)?.id.clone();
        self.end_room(&id).await
    }

    /// End one specific room, even if a newer session has replaced the local one (a cancelled start
    /// can finish after the next start began). The in-memory session and the session file are only
    /// cleared when they still name this room, so a newer room is never forgotten.
    pub async fn end_room(&mut self, id: &str) -> Result<()> {
        self.end_confirmed(id).await?;
        if self.session.as_ref().is_some_and(|s| s.id == id) {
            self.session = None;
            if let Some(path) = &self.session_file {
                let still_this_room = std::fs::read_to_string(path)
                    .map(|s| s.trim() == id)
                    .unwrap_or(false);
                if still_this_room {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        Ok(())
    }

    pub async fn end_into(&mut self, host: &mut dyn RtmpHost) -> Result<()> {
        let r = self.end().await;
        host.restore_rtmp();
        r
    }
}
