//! Pure protocol/state-machine for the `ffdecode` helper (B7's second half: GPU-resident media for
//! the FFmpeg-only path — see `docs/archive/wip/ffmpeg-gpu/DESIGN.md`).
//!
//! **Status: scaffold, Phase 2 of that design, not wired into anything.** This crate is deliberately
//! free of FFI, Windows types and hardware access: it is the shared logic that both `tools/ffdecode`
//! (a C++ process, which would reimplement the same rules in C++, not link this crate) and a future
//! Rust-side client of it can be checked against with ordinary `cargo test`, independent of a Windows
//! box. Nothing here opens a real texture, a real fence, or a real process — see
//! `docs/archive/wip/ffmpeg-gpu/REPORT.md` for exactly what is and is not proven by these tests.
//!
//! - [`protocol`]: the JSON-lines message shapes exchanged with the helper process.
//! - [`ring`]: which ring slot the next decoded frame may use, and the drop-newest-when-full rule.
//! - [`backoff`]: the bounded helper-restart policy (reused from the OBS host's already-measured M1
//!   policy, `docs/PLUGIN-ISOLATION.md`).

pub mod backoff;
pub mod protocol;
pub mod ring;
