//! obs-websocket event builders, and a tracker that turns state snapshots into events.
//!
//! Each builder returns an [`Event`]: pass `event_type`, `intent` and `data` to
//! `ferrous_remote_emit(h, event_type, intent, data_json)`. `intent` is always exactly one
//! `EventSubscription` bit, as that call requires.

use serde_json::{json, Value};

use ferrous_remote::intent;

use crate::convert::{mul_to_db, sane_mul};
use crate::host::{Host, Outputs};

/// An obs-websocket event: the `eventType`, `eventIntent` and `eventData` of an op-5 message.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub event_type: &'static str,
    /// One [`ferrous_remote::intent`] bit.
    pub intent: u64,
    /// An object (or `null`).
    pub data: Value,
}

impl Event {
    /// `{ "eventType", "eventIntent", "eventData" }`, the `d` of an op-5 message.
    pub fn to_json(&self) -> Value {
        json!({ "eventType": self.event_type, "eventIntent": self.intent, "eventData": self.data })
    }

    /// `data` as the text `ferrous_remote_emit` takes.
    pub fn data_json(&self) -> String {
        self.data.to_string()
    }

    fn new(event_type: &'static str, intent: u64, data: Value) -> Self {
        Self {
            event_type,
            intent,
            data,
        }
    }
}

/// `outputState` of an output event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputState {
    Starting,
    Started,
    Stopping,
    Stopped,
    Reconnecting,
    Reconnected,
}

impl OutputState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "OBS_WEBSOCKET_OUTPUT_STARTING",
            Self::Started => "OBS_WEBSOCKET_OUTPUT_STARTED",
            Self::Stopping => "OBS_WEBSOCKET_OUTPUT_STOPPING",
            Self::Stopped => "OBS_WEBSOCKET_OUTPUT_STOPPED",
            Self::Reconnecting => "OBS_WEBSOCKET_OUTPUT_RECONNECTING",
            Self::Reconnected => "OBS_WEBSOCKET_OUTPUT_RECONNECTED",
        }
    }

    /// `outputActive`: the output is up (started or reconnected), not on its way up or down.
    pub fn active(self) -> bool {
        matches!(self, Self::Started | Self::Reconnected)
    }
}

fn output_data(state: OutputState) -> Value {
    json!({ "outputActive": state.active(), "outputState": state.as_str() })
}

/// `CurrentProgramSceneChanged`, intent Scenes. egui shell: emitted.
pub fn current_program_scene_changed(scene_name: &str) -> Event {
    Event::new(
        "CurrentProgramSceneChanged",
        intent::SCENES,
        json!({ "sceneName": scene_name }),
    )
}

/// `CurrentPreviewSceneChanged`, intent Scenes (the category OBS uses for preview-scene changes,
/// not SceneItems). **New**: the egui shell does not emit it. Only meaningful while studio mode is
/// on: with studio mode off there is no preview scene, so [`Tracker`] never builds one.
pub fn current_preview_scene_changed(scene_name: &str) -> Event {
    Event::new(
        "CurrentPreviewSceneChanged",
        intent::SCENES,
        json!({ "sceneName": scene_name }),
    )
}

/// `RecordStateChanged`, intent Outputs. egui shell: emitted, with only `STARTED` and `STOPPED`.
pub fn record_state_changed(state: OutputState, path: Option<&str>) -> Event {
    let mut data = output_data(state);
    data["outputPath"] = json!(path);
    Event::new("RecordStateChanged", intent::OUTPUTS, data)
}

/// `StreamStateChanged`, intent Outputs. egui shell: emitted, with only `STARTED` and `STOPPED`.
pub fn stream_state_changed(state: OutputState) -> Event {
    Event::new("StreamStateChanged", intent::OUTPUTS, output_data(state))
}

/// `ReplayBufferStateChanged`, intent Outputs. **New**: the egui shell does not emit it.
pub fn replay_buffer_state_changed(state: OutputState) -> Event {
    Event::new(
        "ReplayBufferStateChanged",
        intent::OUTPUTS,
        output_data(state),
    )
}

/// `ReplayBufferSaved`, intent Outputs. **New.** `path` is the saved file.
pub fn replay_buffer_saved(path: &str) -> Event {
    Event::new(
        "ReplayBufferSaved",
        intent::OUTPUTS,
        json!({ "savedReplayPath": path }),
    )
}

/// `VirtualcamStateChanged`, intent Outputs. **New**: the egui shell does not emit it.
pub fn virtualcam_state_changed(state: OutputState) -> Event {
    Event::new(
        "VirtualcamStateChanged",
        intent::OUTPUTS,
        output_data(state),
    )
}

/// `InputMuteStateChanged`, intent Inputs. **New.** (obs-websocket also sends `inputUuid`; Ferrous
/// inputs have none.)
pub fn input_mute_state_changed(input_name: &str, muted: bool) -> Event {
    Event::new(
        "InputMuteStateChanged",
        intent::INPUTS,
        json!({ "inputName": input_name, "inputMuted": muted }),
    )
}

/// `InputVolumeChanged`, intent Inputs. **New.** Same units as `GetInputVolume`.
pub fn input_volume_changed(input_name: &str, mul: f64) -> Event {
    let mul = sane_mul(mul);
    Event::new(
        "InputVolumeChanged",
        intent::INPUTS,
        json!({ "inputName": input_name, "inputVolumeMul": mul, "inputVolumeDb": mul_to_db(mul) }),
    )
}

/// `StudioModeStateChanged`, intent **Ui**. egui shell: emitted.
pub fn studio_mode_state_changed(enabled: bool) -> Event {
    Event::new(
        "StudioModeStateChanged",
        intent::UI,
        json!({ "studioModeEnabled": enabled }),
    )
}

/// `CustomEvent`, intent General: what `BroadcastCustomEvent` sends. egui shell: emitted.
pub fn custom_event(data: &Value) -> Event {
    Event::new("CustomEvent", intent::GENERAL, data.clone())
}

/// The state [`Tracker`] compares between ticks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub program: Option<String>,
    /// The preview scene's name. `None` while studio mode is off: there is no preview scene then,
    /// whatever the host's last remembered index was.
    pub preview: Option<String>,
    pub recording: bool,
    pub record_path: Option<String>,
    pub streaming: bool,
    pub replay: bool,
    pub vcam: bool,
    pub studio: bool,
}

impl Snapshot {
    pub fn from_host(host: &dyn Host) -> Self {
        let Outputs {
            recording,
            streaming,
            replay_active,
            vcam_active,
        } = host.outputs();
        let studio = host.studio();
        Self {
            program: host.program_scene(),
            preview: if studio.enabled {
                studio.preview.clone()
            } else {
                None
            },
            recording: recording.active,
            record_path: recording.path,
            streaming: streaming.active,
            replay: replay_active,
            vcam: vcam_active,
            studio: studio.enabled,
        }
    }
}

/// Turns successive [`Snapshot`]s into events, as the egui shell's `tick_remote` does: call
/// [`observe`](Self::observe) once per UI tick (cheap), and emit what it returns. The first
/// observation only records the state (no events at start-up). Order of events within one tick:
/// program scene, preview scene, record, stream, replay buffer, virtual camera, studio mode (the
/// egui shell emits the program and studio events; the rest are new).
///
/// Stateless events (replay saved, input mute/volume, custom) have no state to compare: build them
/// with the functions above at the moment they happen.
#[derive(Debug, Default)]
pub struct Tracker {
    last: Option<Snapshot>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the last state (the next observation emits nothing). Call when the server restarts.
    pub fn reset(&mut self) {
        self.last = None;
    }

    pub fn observe_host(&mut self, host: &dyn Host) -> Vec<Event> {
        self.observe(Snapshot::from_host(host))
    }

    pub fn observe(&mut self, now: Snapshot) -> Vec<Event> {
        let Some(before) = self.last.replace(now.clone()) else {
            return Vec::new();
        };
        let state = |on: bool| {
            if on {
                OutputState::Started
            } else {
                OutputState::Stopped
            }
        };
        let mut out = Vec::new();
        if before.program != now.program {
            if let Some(name) = &now.program {
                out.push(current_program_scene_changed(name));
            }
        }
        // As with the program scene: a preview scene that goes away (studio mode off) has no name
        // to report, so it emits nothing. The studio event already says the mode changed.
        if before.preview != now.preview {
            if let Some(name) = &now.preview {
                out.push(current_preview_scene_changed(name));
            }
        }
        if before.recording != now.recording {
            out.push(record_state_changed(
                state(now.recording),
                now.record_path.as_deref(),
            ));
        }
        if before.streaming != now.streaming {
            out.push(stream_state_changed(state(now.streaming)));
        }
        if before.replay != now.replay {
            out.push(replay_buffer_state_changed(state(now.replay)));
        }
        if before.vcam != now.vcam {
            out.push(virtualcam_state_changed(state(now.vcam)));
        }
        if before.studio != now.studio {
            out.push(studio_mode_state_changed(now.studio));
        }
        out
    }
}
