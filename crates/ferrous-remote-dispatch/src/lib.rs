//! The obs-websocket request semantics for Ferrous Studio, without an engine, sockets or a UI.
//!
//! `ferrous-remote` speaks the protocol and `ferrous-remote-ffi` queues requests for the host; this
//! crate answers them. [`dispatch`] is the egui shell's `handle_remote` (`app/src/remote.rs`) with
//! its direct reads of `FerrousApp` replaced by the [`Host`] trait: the same 36 request types, the
//! same `responseData` shapes, the same status codes. [`events`] builds the obs-websocket events
//! the shell emits, and [`events::Tracker`] reproduces its change detection.
//!
//! See the README for the request table, the events table, and which answers are approximations.

pub mod convert;
mod dispatch;
pub mod events;
mod extra;
pub mod host;
pub mod json_host;

pub use dispatch::{dispatch, input_kind, REQUESTS};
pub use events::{Event, OutputState, Snapshot, StudioInput, Tracker};
pub use host::{
    AudioInput, FilterChain, Host, HostError, HostResult, Item, Output, Outputs, Scene, Stats,
    Studio,
};
pub use json_host::JsonHost;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_requests;
