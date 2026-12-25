//! TikTok LIVE stream keys for Ferrous Studio, via the Streamlabs API.
//!
//! Two layers:
//! * [`TikTokService`] — UI-agnostic sign-in, room lifecycle, category search and (with `live`)
//!   the public chat/gift/follow/viewer feed, driven by [`Command`]s and [`ServiceEvent`]s. This
//!   is what the Qt bridge calls; it compiles with no features at all.
//! * [`TikTokDock`] — the egui view over the service, behind the default `egui` feature.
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
#[cfg(feature = "egui")]
mod look;
pub mod service;
pub mod store;

pub use api::{AccountInfo, Category, LiveSession, StreamlabsClient};
pub use auth::LoginFlow;
#[cfg(feature = "egui")]
pub use dock::{PanelAction, PanelHost, TikTokDock};
pub use error::{Error, Result};
#[cfg(feature = "egui")]
pub use look::{Icon, Look};
pub use service::{
    AccountState, Command, DockConfig, DockSettings, LiveParams, LiveStarted, LiveStatus,
    RtmpCredentials, RtmpHost, ServiceEvent, ServiceSnapshot, TikTokLive, TikTokService, REAUTH,
    SHUTDOWN_END_WAIT,
};
#[cfg(feature = "live")]
pub use service::{ChatSnapshot, ChatStats, ChatStatus};
pub use store::{MemoryStore, TokenStore};
