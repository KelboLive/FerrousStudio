//! TikTok LIVE room events (chat, gifts, likes, follows, viewers) for the TikTok dock.

// The gift-image decoder rides with `live` (the egui chat dock is its only consumer) so the
// default egui-only build doesn't pull in an image codec it can't use.
use image as _;

mod conn;
pub mod event;
mod proto;

pub use conn::LiveRoom;
pub use event::{Event, GiftInfo, Viewer};
#[cfg(feature = "egui")]
mod panel;
#[cfg(feature = "egui")]
pub(crate) use panel::Portrait;
#[cfg(feature = "egui")]
pub use panel::{ChatSettings, LiveChat};
