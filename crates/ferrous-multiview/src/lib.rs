//! Multiview grid and projector geometry and configuration: **data and integer math only**.
//!
//! This crate is a plain rlib. It exists because `ferrous-engine` needs to read and validate
//! `ferrous.multiview/*` documents, and it used to depend on [`ferrous-multiview-ffi`] to do it —
//! which meant the engine linked a `cdylib` crate, so `ferrous_ffi.dll` re-exported this crate's
//! ten `#[no_mangle]` C symbols. Two DLLs exporting the same names and carrying the same
//! `thread_local` state is an ABI accident waiting to happen, so the logic lives here and the FFI
//! crate is a thin wrapper over it.
//!
//! Nothing here touches a GPU, the engine, a window system or `ferrous-core`, so it builds and
//! tests on any OS.

pub mod config;
pub mod geometry;
pub mod grid;
pub mod sheet;
pub mod validate;

/// The crate's own name and version, for callers that log what they loaded.
pub const NAME: &str = concat!("ferrous-multiview ", env!("CARGO_PKG_VERSION"));
