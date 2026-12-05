//! Tile placement and fit math.
//!
//! The logic moved to the \errous-multiview\ rlib so the engine can link it without linking a
//! cdylib crate (which was re-exporting this crate's C symbols from \errous_ffi.dll\). This module
//! is a re-export shim: every \crate::geometry::…\ path in this crate still resolves, and the C surface
//! is unchanged.
pub use ferrous_multiview::geometry::*;
