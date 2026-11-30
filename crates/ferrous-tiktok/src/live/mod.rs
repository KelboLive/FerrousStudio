//! TikTok LIVE room events (chat, gifts, likes, follows, viewers) for the TikTok dock.

mod conn;
pub mod event;
mod proto;

pub use conn::LiveRoom;
pub use event::{Event, GiftInfo, Viewer};
#[cfg(feature = "egui")]
mod panel;
#[cfg(feature = "egui")]
pub use panel::{ChatSettings, LiveChat};
