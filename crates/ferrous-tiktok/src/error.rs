//! TikTok integration errors.
//!
//! Error types for TikTok LIVE streaming via Streamlabs API.

use thiserror::Error;

/// TikTok integration errors.
#[derive(Debug, Error)]
pub enum Error {
    #[error("Network error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Streamlabs rejected the request (HTTP {status}): {body}")]
    Api { status: u16, body: String },

    #[error("Unexpected Streamlabs response: {0}")]
    Unexpected(String),

    #[error("This account has no TikTok LIVE access through Streamlabs")]
    NotEligible,

    #[error("Not signed in to Streamlabs")]
    NotSignedIn,

    #[error("A TikTok stream is already running; end it first")]
    AlreadyLive,

    #[error("No TikTok stream is running")]
    NotLive,

    #[error("Login timed out")]
    LoginTimeout,

    #[error("Login failed: {0}")]
    Login(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Token store error: {0}")]
    Store(String),
}

/// Result alias for TikTok operations.
pub type Result<T> = std::result::Result<T, Error>;
