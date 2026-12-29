//! Engine tests, grouped by subject.
//!
//! Each file collects the test modules that exercise one area of the engine:
//! preview, output, encoder, link, capture, scene, settings, and misc.
//!
//! This split reduces token burn for agents: instead of reading the entire
//! 14k-line lib.rs, agents can read just the test file for the area they're working on.

use super::*;

mod capture;
mod encoder;
mod link;
mod misc;
mod output;
mod preview;
mod scene;
mod settings;

