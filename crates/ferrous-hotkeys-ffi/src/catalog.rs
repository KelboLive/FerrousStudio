//! The action catalog: every `HotkeyAction` variant, its serde identity, label and parameters.

use ferrous_core::HotkeyAction;
use serde_json::{json, Value};

/// One sample of every variant, in declaration order. `variant_index` is an exhaustive `match`, so
/// adding a variant to the enum stops this crate compiling until the sample list and the catalog
/// are updated (the parity test also checks each index appears exactly once).
pub(crate) fn samples() -> Vec<HotkeyAction> {
    vec![
        HotkeyAction::ToggleRecording,
        HotkeyAction::ToggleStreaming,
        HotkeyAction::ToggleReplayBuffer,
        HotkeyAction::SaveReplay,
        HotkeyAction::SwitchScene {
            scene: String::new(),
        },
        HotkeyAction::Transition,
        HotkeyAction::ToggleSourceVisibility {
            scene: String::new(),
            source: String::new(),
        },
        HotkeyAction::ToggleMute {
            channel: String::new(),
        },
        HotkeyAction::PlaySound { pad: String::new() },
        HotkeyAction::StopAllSounds,
    ]
}

/// Position of a variant in [`samples`]. Exhaustive on purpose.
pub(crate) fn variant_index(a: &HotkeyAction) -> usize {
    match a {
        HotkeyAction::ToggleRecording => 0,
        HotkeyAction::ToggleStreaming => 1,
        HotkeyAction::ToggleReplayBuffer => 2,
        HotkeyAction::SaveReplay => 3,
        HotkeyAction::SwitchScene { .. } => 4,
        HotkeyAction::Transition => 5,
        HotkeyAction::ToggleSourceVisibility { .. } => 6,
        HotkeyAction::ToggleMute { .. } => 7,
        HotkeyAction::PlaySound { .. } => 8,
        HotkeyAction::StopAllSounds => 9,
    }
}

/// The serde `action` tag (`"toggle_recording"`).
pub(crate) fn action_id(a: &HotkeyAction) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v.get("action").and_then(Value::as_str).map(String::from))
        .unwrap_or_default()
}

/// What a parameter holds, so the shell can offer the right picker.
fn param_kind(name: &str) -> &'static str {
    match name {
        "scene" => "scene",
        "source" => "source",
        "channel" => "mixer_channel",
        "pad" => "soundboard_pad",
        _ => "text",
    }
}

pub(crate) fn catalog() -> Value {
    let listed = HotkeyAction::all();
    let entries: Vec<Value> = samples()
        .iter()
        .map(|s| {
            let id = action_id(s);
            let template_src = listed
                .iter()
                .find(|l| variant_index(l) == variant_index(s))
                .unwrap_or(s);
            let template = serde_json::to_value(template_src).unwrap_or(Value::Null);
            let params: Vec<Value> = serde_json::to_value(s)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .map(|o| {
                    o.keys()
                        .filter(|k| k.as_str() != "action")
                        .map(|k| json!({ "name": k, "kind": param_kind(k) }))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": id,
                "label": s.label(),
                "has_params": !params.is_empty(),
                "params": params,
                // Every action is registered through the same global-hotkey manager, so all of
                // them fire while another app has focus. None is in-app only.
                "scope": "global",
                // false: not offered by `HotkeyAction::all()` (the Settings "Add" list); the
                // Soundboard binds PlaySound from the pad itself.
                "listed_in_settings": listed.iter().any(|l| variant_index(l) == variant_index(s)),
                "bound_from": if matches!(s, HotkeyAction::PlaySound { .. }) { "soundboard_pad" } else { "settings" },
                "template": template,
            })
        })
        .collect();
    json!({ "schema": "ferrous.hotkeys.actions/1", "actions": entries })
}
