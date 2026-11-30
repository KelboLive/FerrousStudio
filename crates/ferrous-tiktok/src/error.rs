use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Streamlabs rejected the request (HTTP {status}): {body}")]
    Api { status: u16, body: String },

    #[error("unexpected Streamlabs response: {0}")]
    Unexpected(String),

    #[error("this account has no TikTok LIVE access through Streamlabs")]
    NotEligible,

    #[error("not signed in to Streamlabs")]
    NotSignedIn,

    #[error("a TikTok stream is already running; end it first")]
    AlreadyLive,

    #[error("no TikTok stream is running")]
    NotLive,

    #[error("login timed out")]
    LoginTimeout,

    #[error("login failed: {0}")]
    Login(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("token store error: {0}")]
    Store(String),
}

pub type Result<T> = std::result::Result<T, Error>;
