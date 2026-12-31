//! Thin typed client for the Streamlabs TikTok endpoints.

use reqwest::{header, multipart::Form, Client};
use serde::{de::DeserializeOwned, Deserialize};

use crate::error::{Error, Result};

/// Default Streamlabs API base URL.
pub const DEFAULT_BASE: &str = "https://streamlabs.com/api/v5/slobs";

/// Streamlabs' private desktop API expects its own client's user agent.
pub(crate) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
(KHTML, like Gecko) StreamlabsDesktop/1.17.0 Chrome/122.0.6261.156 Electron/29.3.1 Safari/537.36";

/// The API returns 500 for category queries longer than this many characters.
const MAX_CATEGORY_QUERY_CHARS: usize = 25;

/// Account information returned by the Streamlabs API.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct AccountInfo {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub application_status: Option<ApplicationStatus>,
    #[serde(default)]
    pub can_be_live: bool,
}

/// A Streamlabs user.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct User {
    pub username: Option<String>,
}

/// The signed-in application's status.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ApplicationStatus {
    pub status: Option<String>,
}

/// A TikTok category (game or "Other").
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Category {
    pub full_name: String,
    #[serde(default)]
    pub game_mask_id: String,
}

impl Category {
    /// The "no category" choice the official client offers.
    pub fn other() -> Self {
        Self {
            full_name: "Other".into(),
            game_mask_id: String::new(),
        }
    }
}

/// Request to start a TikTok LIVE stream.
#[derive(Debug, Clone)]
pub struct StartRequest {
    pub title: String,
    pub category_id: String,
    pub mature: bool,
}

/// A running Streamlabs/TikTok LIVE session.
#[derive(Clone)]
pub struct LiveSession {
    pub id: String,
    pub rtmp_url: String,
    pub stream_key: String,
}

// Never print the stream key.
impl std::fmt::Debug for LiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSession")
            .field("id", &self.id)
            .field("rtmp_url", &self.rtmp_url)
            .field("stream_key", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IdValue {
    Str(String),
    Num(i64),
}

#[derive(Deserialize)]
struct StartResponse {
    id: IdValue,
    rtmp: String,
    key: String,
}

#[derive(Deserialize)]
struct CategoriesResponse {
    #[serde(default)]
    categories: Vec<Category>,
}

#[derive(Deserialize)]
struct EndResponse {
    #[serde(default)]
    success: bool,
}

/// Cheap to clone (shares one connection pool).
#[derive(Clone)]
pub struct StreamlabsClient {
    http: Client,
    base: String,
}

impl StreamlabsClient {
    /// Creates a client against the default base URL.
    pub fn new(token: &str) -> Result<Self> {
        Self::with_base(token, DEFAULT_BASE)
    }

    /// Creates a client against a custom base URL.
    pub fn with_base(token: &str, base: impl Into<String>) -> Result<Self> {
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| Error::Login("token contains invalid characters".into()))?;
        auth.set_sensitive(true);

        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, auth);

        let http = Client::builder()
            .user_agent(USER_AGENT)
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(30))
            .build()?;

        Ok(Self {
            http,
            base: base.into().trim_end_matches('/').to_owned(),
        })
    }

    pub async fn account_info(&self) -> Result<AccountInfo> {
        let resp = self
            .http
            .get(format!("{}/tiktok/info", self.base))
            .send()
            .await?;
        read_json(resp).await
    }

    /// Search categories. Always appends the "Other" fallback, like the official client.
    pub async fn search_categories(&self, query: &str) -> Result<Vec<Category>> {
        let query: String = query.chars().take(MAX_CATEGORY_QUERY_CHARS).collect();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let resp = self
            .http
            .get(format!("{}/tiktok/info", self.base))
            .query(&[("category", query.as_str())]) // properly URL-encoded
            .send()
            .await?;
        let mut cats = read_json::<CategoriesResponse>(resp).await?.categories;
        cats.push(Category::other());
        Ok(cats)
    }

    pub async fn start(&self, req: &StartRequest) -> Result<LiveSession> {
        let form = Form::new()
            .text("title", req.title.clone())
            .text("device_platform", "win32")
            .text("category", req.category_id.clone())
            .text("audience_type", if req.mature { "1" } else { "0" });

        let resp = self
            .http
            .post(format!("{}/tiktok/stream/start", self.base))
            .multipart(form)
            .send()
            .await?;
        let r: StartResponse = read_json(resp).await?;
        Ok(LiveSession {
            id: match r.id {
                IdValue::Str(s) => s,
                IdValue::Num(n) => n.to_string(),
            },
            rtmp_url: r.rtmp,
            stream_key: r.key,
        })
    }

    pub async fn end(&self, session_id: &str) -> Result<()> {
        let resp = self
            .http
            .post(format!("{}/tiktok/stream/{session_id}/end", self.base))
            .send()
            .await?;
        if read_json::<EndResponse>(resp).await?.success {
            Ok(())
        } else {
            Err(Error::Unexpected(
                "Streamlabs reported the stream was not ended".into(),
            ))
        }
    }
}

/// Read the body once so a failure can include what the server actually said.
async fn read_json<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T> {
    let status = resp.status();
    let body = resp.text().await?;
    if !status.is_success() {
        return Err(Error::Api {
            status: status.as_u16(),
            body,
        });
    }
    serde_json::from_str(&body).map_err(|e| Error::Unexpected(format!("{e}: {body}")))
}
