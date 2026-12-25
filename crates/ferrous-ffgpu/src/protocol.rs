//! Messages between Ferrous and the `ffdecode` helper process.
//!
//! One JSON object per line, matching `crates/ferrous-obs/src/protocol.rs`'s convention for the OBS
//! plugin host exactly (same `#[serde(tag = ..., rename_all = "snake_case")]` shape, same
//! direction-split naming), rather than inventing a different framing for a second helper process in
//! the same codebase.
//!
//! The video ring's shared handles travel as plain integers inside [`Reply::Opened`]/[`Reply::Ring`]
//! — a `DuplicateHandle`/named-`CreateSharedHandle` value, not a byte pipe — so this module carries no
//! Windows types and no `unsafe`; turning the integer back into a real `HANDLE` and opening it with
//! `OpenSharedResource1`/`OpenSharedFence` is `tools/ffdecode/`'s and the Rust client's job, named but
//! not implemented here (see `docs/archive/wip/ffmpeg-gpu/DESIGN.md`'s IPC section).

use serde::{Deserialize, Serialize};

/// Ferrous -> `ffdecode` (one JSON object per line on the helper's stdin).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command_ {
    /// Opens `path` and builds the shared ring. `epoch` identifies this start attempt, echoed back in
    /// [`Reply::Opened::epoch`] so a reply from a helper the parent has already given up on (a slow
    /// `Open` racing a restart) is told apart and ignored — mirrors `ferrous-obs`'s
    /// `Command_::Create::epoch`/`Reply::Created::source_id` exactly.
    Open {
        path: String,
        looping: bool,
        /// The canvas rate; 0 = unknown, matching `ffsource::Input::Media::fps`.
        fps: u32,
        epoch: u64,
    },
    Seek {
        pts_100ns: i64,
    },
    Pause,
    Resume,
    /// Stops decode but keeps the process and the ring alive (not currently used by the Phase 1
    /// design, which restarts the whole process on failure; named for symmetry and a possible future
    /// "pooled helper" optimisation, not required by this task).
    Stop,
    /// Clean process exit.
    Shutdown,
}

/// `ffdecode` -> Ferrous (one JSON object per line on the helper's stdout).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Ready {
        version: String,
    },
    /// The file opened and the shared ring is built. One per successful [`Command_::Open`].
    Opened {
        epoch: u64,
        width: u32,
        height: u32,
        /// The adapter the ring's textures live on; the parent must open them on a device with the
        /// same LUID (`docs/archive/wip/ffmpeg-gpu/DESIGN.md`'s "LUID mismatch" row) or refuse the ring.
        luid: i64,
        /// `CreateSharedHandle`'s value, duplicated into Ferrous's process (or a name the parent opens
        /// by; the exact mechanism is an implementation choice for `tools/ffdecode/`, not fixed here).
        fence_handle: u64,
    },
    /// A new frame is ready in the ring. One per decoded picture, dropped (not sent) rather than
    /// queued when [`crate::ring`]'s drop-newest rule fires — see that module.
    Frame {
        epoch: u64,
        slot: u32,
        seq: u64,
        pts_100ns: i64,
        /// The shared texture handle for this slot. Sent once per slot the first time it is used
        /// (the ring is a fixed small set of slots, not a new handle per frame); a `Frame` for a slot
        /// already opened by the parent omits it from the JSON line entirely.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        texture_handle: Option<u64>,
        /// Wait for the ring's fence to reach this value before reading `slot`.
        fence_value: u64,
    },
    /// Any failure after `Opened` that ends playback for this `epoch`: device loss, an unsupported
    /// stream (10-bit/HDR, see `docs/archive/wip/ffmpeg-gpu/DESIGN.md`), decode error, or the file ending
    /// (`looping: false`) with [`Error::class`] `"end_of_stream"` so the parent doesn't treat normal
    /// completion as a crash to restart.
    Error {
        epoch: u64,
        class: String,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_round_trips_through_json() {
        let cmd = Command_::Open {
            path: r"C:\clips\4k60.mp4".into(),
            looping: true,
            fps: 60,
            epoch: 7,
        };
        let line = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            line,
            r#"{"cmd":"open","path":"C:\\clips\\4k60.mp4","looping":true,"fps":60,"epoch":7}"#
        );
        let back: Command_ = serde_json::from_str(&line).unwrap();
        assert_eq!(back, cmd);
    }

    #[test]
    fn frame_without_a_new_handle_omits_it() {
        let reply = Reply::Frame {
            epoch: 1,
            slot: 2,
            seq: 9,
            pts_100ns: 300_000,
            texture_handle: None,
            fence_value: 9,
        };
        let line = serde_json::to_string(&reply).unwrap();
        assert!(
            !line.contains("texture_handle"),
            "a None field should be omitted or null, not crash serialisation: {line}"
        );
    }

    /// A reply tagged for an older epoch is exactly how the parent tells a slow/stale helper reply
    /// apart from the one it is currently listening to — the field round-trips, telling them apart is
    /// the caller's job (see `docs/archive/wip/ffmpeg-gpu/DESIGN.md`'s helper-crash row).
    #[test]
    fn a_stale_epoch_is_still_well_formed_and_distinguishable() {
        let a = Reply::Opened {
            epoch: 1,
            width: 1920,
            height: 1080,
            luid: 1,
            fence_handle: 100,
        };
        // Enum struct-variants can't use `..` functional update syntax on stable Rust (it needs a
        // struct, not an enum, as the base), so this is written out rather than `..a.clone()`.
        let b = Reply::Opened {
            epoch: 2,
            width: 1920,
            height: 1080,
            luid: 1,
            fence_handle: 100,
        };
        assert_ne!(a, b);
        match (a, b) {
            (Reply::Opened { epoch: e1, .. }, Reply::Opened { epoch: e2, .. }) => {
                assert_ne!(e1, e2);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn one_json_object_per_line_parses_from_a_stream() {
        let stream = concat!(
            r#"{"reply":"ready","version":"ffdecode 0.1"}"#,
            "\n",
            r#"{"reply":"opened","epoch":1,"width":3840,"height":2160,"luid":1,"fence_handle":55}"#,
            "\n",
        );
        let lines: Vec<Reply> = stream
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(matches!(lines[0], Reply::Ready { .. }));
        assert!(matches!(lines[1], Reply::Opened { .. }));
    }
}
