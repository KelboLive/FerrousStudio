//! A [`Host`] that forwards every call as one JSON command to a single function: the shape a C
//! callback table reduces to. See the README, "Wiring the Qt shell".
//!
//! Each [`Host`] method becomes `call(op, args) -> Result<result, HostError>`. Reads return the
//! JSON form of the data types in [`crate::host`] (their serde shape); actions return `null`
//! (the value is ignored). A malformed result from the callback is a [`HostError`] on an action and
//! an empty/default value on a read (the dispatcher then answers from nothing rather than crash).

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use ferrous_core::{SourceConfig, Transition};

use crate::host::{
    AudioInput, FilterChain, Host, HostError, HostResult, Outputs, Scene, Stats, Studio,
};

/// `call(op, args)`: runs one host operation. `Err` becomes the request's error status.
pub type CallFn = dyn Fn(&str, Value) -> Result<Value, HostError>;

pub struct JsonHost {
    call: Box<CallFn>,
}

impl JsonHost {
    pub fn new(call: impl Fn(&str, Value) -> Result<Value, HostError> + 'static) -> Self {
        Self {
            call: Box::new(call),
        }
    }

    fn read<T: DeserializeOwned + Default>(&self, op: &str) -> T {
        (self.call)(op, Value::Null)
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    fn act(&self, op: &str, args: Value) -> HostResult {
        (self.call)(op, args).map(|_| ())
    }
}

impl Host for JsonHost {
    fn app_version(&self) -> String {
        (self.call)("app_version", Value::Null)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
    }
    fn stats(&self) -> Stats {
        self.read("stats")
    }
    fn scenes(&self) -> Vec<Scene> {
        self.read("scenes")
    }
    fn program_scene(&self) -> Option<String> {
        self.read("program_scene")
    }
    fn studio(&self) -> Studio {
        self.read("studio")
    }
    fn audio_inputs(&self) -> Vec<AudioInput> {
        self.read("audio_inputs")
    }
    fn outputs(&self) -> Outputs {
        self.read("outputs")
    }
    fn set_program_scene(&self, name: &str) -> HostResult {
        self.act("set_program_scene", json!({ "name": name }))
    }
    fn set_studio_mode(&self, on: bool) -> HostResult {
        self.act("set_studio_mode", json!({ "enabled": on }))
    }
    fn set_preview_scene(&self, name: &str) -> HostResult {
        self.act("set_preview_scene", json!({ "name": name }))
    }
    fn transition(&self) -> HostResult {
        self.act("transition", Value::Null)
    }
    fn set_scene_item_enabled(&self, scene: &str, item_id: u64, enabled: bool) -> HostResult {
        self.act(
            "set_scene_item_enabled",
            json!({ "scene": scene, "item_id": item_id, "enabled": enabled }),
        )
    }
    fn set_input_source(&self, input_name: &str, source: &SourceConfig) -> HostResult {
        let source = serde_json::to_value(source)
            .map_err(|e| HostError::new(format!("can't encode the source: {e}")))?;
        self.act(
            "set_input_source",
            json!({ "input": input_name, "source": source }),
        )
    }
    fn set_input_muted(&self, input_name: &str, muted: bool) -> HostResult {
        self.act(
            "set_input_muted",
            json!({ "input": input_name, "muted": muted }),
        )
    }
    fn set_input_volume(&self, input_name: &str, mul: f64) -> HostResult {
        self.act(
            "set_input_volume",
            json!({ "input": input_name, "mul": mul }),
        )
    }
    fn set_recording(&self, on: bool) -> HostResult {
        self.act("set_recording", json!({ "on": on }))
    }
    fn set_streaming(&self, on: bool) -> HostResult {
        self.act("set_streaming", json!({ "on": on }))
    }
    fn set_replay_buffer(&self, on: bool) -> HostResult {
        self.act("set_replay_buffer", json!({ "on": on }))
    }
    fn save_replay(&self) -> HostResult {
        self.act("save_replay", Value::Null)
    }
    fn current_transition(&self) -> Option<Transition> {
        self.read("current_transition")
    }
    fn set_scene_item_transform(&self, scene: &str, item_id: u64, patch: &Value) -> HostResult {
        self.act(
            "set_scene_item_transform",
            json!({ "scene": scene, "item_id": item_id, "transform": patch }),
        )
    }
    fn set_item_audio(&self, scene: &str, item_id: u64, patch: &Value) -> HostResult {
        self.act(
            "set_item_audio",
            json!({ "scene": scene, "item_id": item_id, "audio": patch }),
        )
    }
    fn set_item_filters(
        &self,
        scene: &str,
        item_id: u64,
        chain: FilterChain,
        filters: &[Value],
    ) -> HostResult {
        self.act(
            "set_item_filters",
            json!({ "scene": scene, "item_id": item_id, "chain": chain.as_str(), "filters": filters }),
        )
    }
    fn set_transition(&self, transition: &Transition) -> HostResult {
        let transition = serde_json::to_value(transition)
            .map_err(|e| HostError::new(format!("can't encode the transition: {e}")))?;
        self.act("set_transition", json!({ "transition": transition }))
    }
    fn stop_all_sounds(&self) -> HostResult {
        self.act("stop_all_sounds", Value::Null)
    }
    fn broadcast_custom_event(&self, data: &Value) -> HostResult {
        self.act("broadcast_custom_event", json!({ "data": data }))
    }
}
