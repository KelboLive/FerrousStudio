//! The piece Ferrous Studio actually talks to.
//!
//! Wire it up in three places:
//!   * dock "Go Live"/Start Streaming  -> `TikTokLive::go_live`, then `host.set_custom_rtmp(..)`
//!   * Stop Streaming                  -> `TikTokLive::end`, then `host.restore_rtmp()`
//!   * dock fields                     -> `search_categories` (debounce keystrokes in the UI)

use std::path::PathBuf;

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

#[derive(Debug, Clone, Default)]
pub struct LiveParams {
    pub title: String,
    /// `None` means the "Other" category.
    pub category: Option<Category>,
    pub mature: bool,
}

pub struct TikTokLive {
    client: StreamlabsClient,
    session: Option<LiveSession>,
    session_file: Option<PathBuf>,
}

impl TikTokLive {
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

    /// End a room left over from a previous run. Returns `true` if one was found.
    /// The file is removed either way, so a stale id can't be retried forever.
    pub async fn recover_orphan(&self) -> Result<bool> {
        let Some(path) = &self.session_file else {
            return Ok(false);
        };
        let Ok(id) = std::fs::read_to_string(path) else {
            return Ok(false);
        };
        let id = id.trim().to_owned();
        let _ = std::fs::remove_file(path);
        if id.is_empty() {
            return Ok(false);
        }
        self.client.end(&id).await?;
        Ok(true)
    }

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

    /// End the LIVE room. The local session is cleared even if the server call fails,
    /// so a dead room can't wedge the dock in "already live".
    pub async fn end(&mut self) -> Result<()> {
        let s = self.session.take().ok_or(Error::NotLive)?;
        if let Some(path) = &self.session_file {
            let _ = std::fs::remove_file(path);
        }
        self.client.end(&s.id).await
    }

    pub async fn end_into(&mut self, host: &mut dyn RtmpHost) -> Result<()> {
        let r = self.end().await;
        host.restore_rtmp();
        r
    }
}
