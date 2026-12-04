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
use serde_json::Value;

use ferrous_core::{SourceConfig, Transform, Transition};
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
    // ---- optional detail -----------------------------------------------------------------------
    // Everything below is `None`/empty when the host does not report it (an older host, or a test
    // that does not care). A request that needs a missing field answers 205 "the host doesn't
    // report ..." rather than inventing a value. The names are `ferrous_core::SceneItem`'s.
    /// Placement on the canvas (`SceneItem::transform`).
    #[serde(default, deserialize_with = "lenient")]
    pub transform: Option<Transform>,
    /// The source's native size in pixels, when it is running and has produced a picture.
    #[serde(default, deserialize_with = "lenient")]
    pub source_size: Option<[u32; 2]>,
    /// The item's own audio block (`SceneItem::audio_volume`, linear 0 to 2).
    #[serde(default, deserialize_with = "lenient")]
    pub audio_volume: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    pub audio_muted: Option<bool>,
    /// Bit 0 = track 1.
    #[serde(default, deserialize_with = "lenient")]
    pub audio_tracks: Option<u32>,
    /// `SceneItem::video_filters`, each as the item JSON has it: `{"enabled", "kind", ...}`.
    #[serde(default)]
    pub video_filters: Vec<Value>,
    /// `SceneItem::audio_filters`, same shape.
    #[serde(default)]
    pub audio_filters: Vec<Value>,
}

/// Reads an optional detail field, treating a value of the wrong shape as "not reported".
///
/// The scene list is one JSON read; a detail field a host got wrong must not make every request
/// that reads the scenes (including the original 36) see an empty collection.
fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value(v).ok())
}

impl Item {
    /// An item with no optional detail.
    pub fn new(id: u64, name: impl Into<String>, visible: bool, source: SourceConfig) -> Self {
        Self {
            id,
            name: name.into(),
            visible,
            locked: false,
            source,
            transform: None,
            source_size: None,
            audio_volume: None,
            audio_muted: None,
            audio_tracks: None,
            video_filters: Vec::new(),
            audio_filters: Vec::new(),
        }
    }
}

/// Which of an item's two filter chains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterChain {
    Video,
    Audio,
}

impl FilterChain {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }
}

/// The error a [`Host`] default method returns for an operation the host does not implement.
pub fn unsupported(op: &str) -> HostError {
    HostError::new(format!("this host does not support `{op}`"))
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

    // ---- added for the Stream Deck / Touch Portal request set ------------------------------------
    // Every method below has a default so an existing host keeps compiling and answering exactly as
    // before: reads return "unknown" and actions fail with 205. The dispatcher validates first (names
    // exist, values are in range), so a host only sees well-formed arguments.

    /// The collection's current transition (`SceneCollection::transition`): what a program-scene
    /// change uses unless the scene has its own. `None` when the host does not report it.
    fn current_transition(&self) -> Option<Transition> {
        None
    }

    /// Applies a validated patch to the item's transform. `patch` is the `transform` object of
    /// `ferrous_source_update_json`'s item patch: any of `x`, `y`, `scale_x`, `scale_y`, `rotation`
    /// and `crop` (`[left, top, right, bottom]`, always complete when present).
    fn set_scene_item_transform(&self, scene: &str, item_id: u64, patch: &Value) -> HostResult {
        let _ = (scene, item_id, patch);
        Err(unsupported("set_scene_item_transform"))
    }

    /// Applies a validated patch to the item's audio block: any of `audio_volume` (0 to 2),
    /// `audio_muted` and `audio_tracks` (0 to 63).
    fn set_item_audio(&self, scene: &str, item_id: u64, patch: &Value) -> HostResult {
        let _ = (scene, item_id, patch);
        Err(unsupported("set_item_audio"))
    }

    /// Replaces one of the item's filter chains with `filters` (the whole chain, as
    /// `ferrous_source_update_json` replaces it).
    fn set_item_filters(
        &self,
        scene: &str,
        item_id: u64,
        chain: FilterChain,
        filters: &[Value],
    ) -> HostResult {
        let _ = (scene, item_id, chain, filters);
        Err(unsupported("set_item_filters"))
    }

    /// Sets the collection's transition (`kind` and `duration_ms`).
    fn set_transition(&self, transition: &Transition) -> HostResult {
        let _ = transition;
        Err(unsupported("set_transition"))
    }

    /// Stops every soundboard sound (`HotkeyAction::StopAllSounds`).
    fn stop_all_sounds(&self) -> HostResult {
        Err(unsupported("stop_all_sounds"))
    }

    /// Broadcasts `CustomEvent` (intent General) with `data` as `eventData`. `data` is whatever
    /// the client sent, `null` when it sent none; `ferrous_remote_emit` accepts an object or `null`
    /// of at most 64 KiB, so a host over that FFI returns a 400 `HostError` for anything else.
    fn broadcast_custom_event(&self, data: &serde_json::Value) -> HostResult;
}
