//! The tile-sized picture a live grid draws, and its integer cost.
//!
//! The logic moved to the `ferrous-multiview` rlib with the rest of the data model (see
//! `config.rs`); this module is a re-export shim so `crate::sheet::…` resolves here and the C
//! surface is unchanged.
pub use ferrous_multiview::sheet::*;
