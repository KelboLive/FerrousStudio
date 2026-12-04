//! obs-websocket event builders, and a tracker that turns state snapshots into events.
//!
//! Each builder returns an [`Event`]: pass `event_type`, `intent` and `data` to
//! `ferrous_remote_emit(h, event_type, intent, data_json)`. `intent` is always exactly one
//! `EventSubscription` bit, as that call requires.

use serde_json::{json, Value};

use ferrous_remote::intent;

use crate::convert::{mul_to_db, sane_mul};
use ferrous_core::Transition;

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

/// `CurrentSceneTransitionChanged`, intent Transitions. **New.** `transitionName` is the
/// transition's label (`Fade`), the same name `GetSceneTransitionList` uses. (obs-websocket also
/// sends `transitionUuid`; Ferrous's is derived from the kind, see `GetSceneTransitionList`.)
pub fn current_scene_transition_changed(transition_name: &str) -> Event {
    Event::new(
        "CurrentSceneTransitionChanged",
        intent::TRANSITIONS,
        json!({ "transitionName": transition_name }),
    )
}

/// `CurrentSceneTransitionDurationChanged`, intent Transitions. **New.** Milliseconds.
pub fn current_scene_transition_duration_changed(duration_ms: u32) -> Event {
    Event::new(
        "CurrentSceneTransitionDurationChanged",
        intent::TRANSITIONS,
        json!({ "transitionDuration": duration_ms }),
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

/// A studio change reported by the engine itself (`EngineEvent::StudioModeStateChanged` and
/// `CurrentPreviewSceneChanged`), as the second input of [`Tracker`] next to the polled
/// [`Snapshot`]. Feeding it is an optimisation and a source of truth, not a requirement: the poll
/// reads the same state, and the two never emit the same change twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioInput {
    /// Studio mode was switched on or off.
    Mode { enabled: bool },
    /// The preview scene changed; `None` when studio mode went off.
    Preview { scene: Option<String> },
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
    /// The transition's label and duration the last poll saw. The outer `None` is "no baseline
    /// yet"; the inner is a host that does not report transitions.
    transition: Option<Option<(&'static str, u32)>>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the last state (the next observation emits nothing). Call when the server restarts.
    pub fn reset(&mut self) {
        self.last = None;
        self.transition = None;
    }

    /// [`observe`](Self::observe) on the host's state, then the transition (see
    /// [`observe_transition`](Self::observe_transition)): the events of one tick, in that order.
    pub fn observe_host(&mut self, host: &dyn Host) -> Vec<Event> {
        let mut events = self.observe(Snapshot::from_host(host));
        events.extend(self.observe_transition(host.current_transition()));
        events
    }

    /// Emits `CurrentSceneTransitionChanged` when the transition's kind changes and
    /// `CurrentSceneTransitionDurationChanged` when its duration does (in that order). The first
    /// observation, and any observation where the host does not report a transition (`None`), emit
    /// nothing. A change of the kind's own settings (a swipe's direction) is not reported: the name
    /// and the duration are what the two events carry.
    pub fn observe_transition(&mut self, now: Option<Transition>) -> Vec<Event> {
        let now = now.map(|t| (t.kind.label(), t.duration_ms));
        let Some(before) = self.transition.replace(now) else {
            return Vec::new();
        };
        let (Some(before), Some(now)) = (before, now) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if before.0 != now.0 {
            out.push(current_scene_transition_changed(now.0));
        }
        if before.1 != now.1 {
            out.push(current_scene_transition_duration_changed(now.1));
        }
        out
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

    /// Applies one engine-reported studio change to the remembered state and returns the event for
    /// it, if it is news.
    ///
    /// * Before the first [`observe`](Self::observe) there is no baseline: nothing is emitted and
    ///   nothing is remembered (the first poll records the truth).
    /// * A change the last poll already reported is not reported again, and a later poll does not
    ///   repeat one reported here: both compare against the same remembered snapshot.
    /// * A preview change while studio mode is off is ignored (a preview scene only exists in
    ///   studio mode), and `Preview { scene: None }` never emits (as in [`observe`](Self::observe)).
    /// * The engine sends `Mode(true)` then `Preview(Some)`; this emits them in that order. A poll
    ///   that sees both at once emits preview first, as before: the order differs, the set does
    ///   not.
    pub fn observe_studio(&mut self, input: StudioInput) -> Vec<Event> {
        let Some(last) = self.last.as_mut() else {
            return Vec::new();
        };
        match input {
            StudioInput::Mode { enabled } => {
                if last.studio == enabled {
                    return Vec::new();
                }
                last.studio = enabled;
                if !enabled {
                    last.preview = None;
                }
                vec![studio_mode_state_changed(enabled)]
            }
            StudioInput::Preview { scene } => {
                if !last.studio {
                    return Vec::new();
                }
                if last.preview == scene {
                    return Vec::new();
                }
                last.preview = scene.clone();
                scene
                    .map(|name| vec![current_preview_scene_changed(&name)])
                    .unwrap_or_default()
            }
        }
    }
}

#[cfg(test)]
mod studio_input_tests {
    use super::*;

    fn snapshot(studio: bool, preview: Option<&str>) -> Snapshot {
        Snapshot {
            studio,
            preview: preview.map(str::to_string),
            ..Snapshot::default()
        }
    }

    fn types(events: &[Event]) -> Vec<&'static str> {
        events.iter().map(|event| event.event_type).collect()
    }

    #[test]
    fn nothing_before_the_baseline() {
        let mut tracker = Tracker::new();
        assert!(tracker
            .observe_studio(StudioInput::Mode { enabled: true })
            .is_empty());
        // The first poll still records the truth and emits nothing.
        assert!(tracker.observe(snapshot(true, Some("A"))).is_empty());
    }

    #[test]
    fn enabling_emits_mode_then_preview_and_the_next_poll_adds_nothing() {
        let mut tracker = Tracker::new();
        tracker.observe(snapshot(false, None));
        let mode = tracker.observe_studio(StudioInput::Mode { enabled: true });
        assert_eq!(types(&mode), ["StudioModeStateChanged"]);
        let preview = tracker.observe_studio(StudioInput::Preview {
            scene: Some("A".into()),
        });
        assert_eq!(types(&preview), ["CurrentPreviewSceneChanged"]);
        assert_eq!(preview[0].data["sceneName"], "A");
        assert!(tracker.observe(snapshot(true, Some("A"))).is_empty());
    }

    #[test]
    fn a_poll_that_ran_first_makes_the_event_a_no_op() {
        let mut tracker = Tracker::new();
        tracker.observe(snapshot(false, None));
        let polled = tracker.observe(snapshot(true, Some("A")));
        assert_eq!(
            types(&polled),
            ["CurrentPreviewSceneChanged", "StudioModeStateChanged"]
        );
        assert!(tracker
            .observe_studio(StudioInput::Mode { enabled: true })
            .is_empty());
        assert!(tracker
            .observe_studio(StudioInput::Preview {
                scene: Some("A".into())
            })
            .is_empty());
    }

    #[test]
    fn a_preview_move_emits_once() {
        let mut tracker = Tracker::new();
        tracker.observe(snapshot(true, Some("A")));
        let events = tracker.observe_studio(StudioInput::Preview {
            scene: Some("B".into()),
        });
        assert_eq!(types(&events), ["CurrentPreviewSceneChanged"]);
        assert!(tracker
            .observe_studio(StudioInput::Preview {
                scene: Some("B".into())
            })
            .is_empty());
        assert!(tracker.observe(snapshot(true, Some("B"))).is_empty());
    }

    #[test]
    fn disabling_emits_only_the_mode_event() {
        let mut tracker = Tracker::new();
        tracker.observe(snapshot(true, Some("A")));
        assert!(tracker
            .observe_studio(StudioInput::Preview { scene: None })
            .is_empty());
        let events = tracker.observe_studio(StudioInput::Mode { enabled: false });
        assert_eq!(types(&events), ["StudioModeStateChanged"]);
        assert_eq!(events[0].data["studioModeEnabled"], false);
        assert!(tracker.observe(snapshot(false, None)).is_empty());
    }

    #[test]
    fn a_preview_while_studio_is_off_is_ignored() {
        let mut tracker = Tracker::new();
        tracker.observe(snapshot(false, None));
        assert!(tracker
            .observe_studio(StudioInput::Preview {
                scene: Some("A".into())
            })
            .is_empty());
    }
}
