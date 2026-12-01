//! TikTok LIVE stream keys for Ferrous Studio, via the Streamlabs API.
//!
//! Derived from Loukious/StreamLabsTikTokStreamKeyGenerator (GPL-3.0).
//! Requires the user's account to have Streamlabs TikTok LIVE access.

pub mod api;
pub mod auth;
#[cfg(feature = "egui")]
pub mod dock;
pub mod error;
#[cfg(feature = "live")]
pub mod live;
pub mod service;
pub mod store;

pub use api::{AccountInfo, Category, LiveSession, StreamlabsClient};
pub use auth::LoginFlow;
#[cfg(feature = "egui")]
pub use dock::{DockConfig, DockSettings, PanelAction, PanelHost, TikTokDock};
pub use error::{Error, Result};
pub use service::{LiveParams, RtmpCredentials, RtmpHost, TikTokLive};
pub use store::{MemoryStore, TokenStore};
