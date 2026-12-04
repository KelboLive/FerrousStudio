//! The operations the dispatcher needs from the application, and the plain data it reads.
//!
//! The egui shell answers requests by reading `FerrousApp` directly on the UI thread. This trait is
//! that state access, written down. Every method takes `&self`: an implementor owns its own
//! interior mutability (Qt: calls into the `ferrous-*` FFI; tests: a `RefCell`). The dispatcher
//! calls the host from one thread, one request at a time, and never holds a host call across
//! requests.
//!
//! **Reads are snapshots.** A host may answer them from cached state. The egui shell does, for
//! everything that is not engine status: scenes, studio mode and the mixer are in-memory app state,
//! and `stats`/`outputs` come from `engine.status()`, which is itself a snapshot the render thread
//! publishes. Nothing here forces a new engine call.

use serde::{Deserialize, Serialize};

use ferrous_core::SourceConfig;
use ferrous_remote::status;

/// A host failure: becomes `requestStatus {result: false, code, comment}`.
#[derive(Clone, Debug, PartialEq)]
pub struct HostError {
    /// An obs-websocket request status, 101 to 999. Anything else is sent as 205.
    pub code: u16,
    pub message: String,
}

impl HostError {
    /// A generic failure (205).
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: status::GENERIC_ERROR,
            message: message.into(),
        }
    }

    pub fn with_code(code: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub type HostResult<T = ()> = Result<T, HostError>;

/// One scene item, as the request layer sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Unique within the collection.
    pub id: u64,
    pub name: String,
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    /// The item's source, exactly as `ferrous_core::SceneItem::source` (the scene collection JSON
    /// the engine FFI returns has this shape).
    pub source: SourceConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    /// Bottom-most first, as in `ferrous_core::Scene::items`.
    pub items: Vec<Item>,
}

/// Studio mode (the preview/program pair). App state, not engine state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Studio {
    pub enabled: bool,
    /// The preview scene's name; only meaningful while `enabled`.
    #[serde(default)]
    pub preview: Option<String>,
}

/// One mixer channel. `volume` is the linear multiplier (1.0 = unity).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioInput {
    /// The mixer channel id: `"desktop"` and `"mic"` are the two the request layer lists.
    pub id: String,
    /// The display name requests address the input by.
    pub name: String,
    pub muted: bool,
    pub volume: f64,
}

/// Status of one output (recording or streaming).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Output {
    pub active: bool,
    #[serde(default)]
    pub reconnecting: bool,
    /// How long it has been running. Whole seconds are shown in the timecode.
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub frames_skipped: u64,
    #[serde(default)]
    pub frames_written: u64,
    /// The file being written (recording only; the egui shell reads it before a stop).
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outputs {
    pub recording: Output,
    pub streaming: Output,
    pub replay_active: bool,
    /// Used by the event tracker only: no request type reads the virtual camera (the egui shell
    /// has none), so the host may leave it `false` if it does not want `VirtualcamStateChanged`.
    #[serde(default)]
    pub vcam_active: bool,
}

/// The engine figures `GetStats` reports. Output frame counters come from [`Outputs`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub fps: f64,
    pub render_ms: f64,
    /// Frames the compositor missed its deadline on.
    pub lagged_frames: u64,
}

/// What the dispatcher needs from the application.
///
/// "Actions" change state; the dispatcher validates the request first (names exist, the output is
/// in the right state) so a host only sees requests that make sense. A host that cannot do what is
/// asked returns a [`HostError`]; the client sees its code and message.
pub trait Host {
    // ---- reads ----------------------------------------------------------------------------

    /// The shell's version, for `platformDescription`. Defaults to this workspace's version.
    fn app_version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    /// `engine.status()` (egui). A snapshot; no engine call is made for it.
    fn stats(&self) -> Stats;

    /// All scenes in collection order. egui: `self.scenes.scenes`.
    fn scenes(&self) -> Vec<Scene>;

    /// The program (live) scene's name. `None` only for an empty collection.
    fn program_scene(&self) -> Option<String>;

    fn studio(&self) -> Studio;

    /// Every mixer channel (`engine.mixer().channels()` in egui), including ones the request layer
    /// does not list in `GetInputList`.
    fn audio_inputs(&self) -> Vec<AudioInput>;

    /// Recording, streaming and replay-buffer state (`engine.status()` and `is_replay_active()`).
    fn outputs(&self) -> Outputs;

    // ---- actions --------------------------------------------------------------------------

    /// Makes `name` the program scene. In studio mode too: the egui adapter writes the program
    /// scene directly, with no transition.
    fn set_program_scene(&self, name: &str) -> HostResult;

    /// Turns studio mode on or off. Called only when the state changes. Turning it on starts the
    /// preview scene as the current program scene (egui: `studio_scene = scenes.current`).
    fn set_studio_mode(&self, on: bool) -> HostResult;

    /// Sets the preview scene. Called only while studio mode is on.
    fn set_preview_scene(&self, name: &str) -> HostResult;

    /// Promotes the preview scene to program (egui: `HotkeyAction::Transition`: a cut, no
    /// transition animation). Called only while studio mode is on.
    fn transition(&self) -> HostResult;

    fn set_scene_item_enabled(&self, scene: &str, item_id: u64, enabled: bool) -> HostResult;

    /// Replaces the source of the **first** scene item named `input_name` (scenes in order), with
    /// settings the dispatcher already changed. egui mutates `item.source` in place.
    fn set_input_source(&self, input_name: &str, source: &SourceConfig) -> HostResult;

    fn set_input_muted(&self, input_name: &str, muted: bool) -> HostResult;

    /// `mul` is a finite linear multiplier, otherwise unchecked. The engine clamps it (egui:
    /// `AudioChannel::set_volume` clamps to 0.0..=2.0, about +6 dB) and the request still succeeds.
    fn set_input_volume(&self, input_name: &str, mul: f64) -> HostResult;

    /// Starts (`true`) or stops (`false`) recording. **May return before the output is running**:
    /// the egui shell starts it on a helper thread (and may open a popup instead) and still
    /// replies success. See the README's "answers that are not facts" table.
    fn set_recording(&self, on: bool) -> HostResult;

    /// Starts or stops streaming. Same caveat as [`set_recording`](Self::set_recording); egui may
    /// also open the Go Live / stream-key prompt instead of starting.
    fn set_streaming(&self, on: bool) -> HostResult;

    /// Starts or stops the replay buffer. Same caveat.
    fn set_replay_buffer(&self, on: bool) -> HostResult;

    /// Saves the replay buffer. An error becomes status 501 (the egui adapter reports every
    /// failure of `engine.save_replay()` as "output not running").
    fn save_replay(&self) -> HostResult;

    /// Broadcasts `CustomEvent` (intent General) with `data` as `eventData`. `data` is whatever
    /// the client sent, `null` when it sent none; `ferrous_remote_emit` accepts an object or `null`
    /// of at most 64 KiB, so a host over that FFI returns a 400 `HostError` for anything else.
    fn broadcast_custom_event(&self, data: &serde_json::Value) -> HostResult;
}
