//! The requests a Stream Deck / Touch Portal user hits beyond the egui shell's 36: scene item
//! transforms, scene transitions, per-input audio on scene items, source filters and hotkeys.
//!
//! Every answer here is built from data the host already reports ([`crate::host::Item`]'s optional
//! detail, [`Host::current_transition`]) or from a constant that is a fact about Ferrous (the
//! transition catalogue, the alignment of a transform). Where Ferrous has no equivalent of an OBS
//! field the request is refused with a 400 that says so, never answered with a plausible default.
//! The README's "answers that are not facts" lists the few constants.

use ferrous_core::filters::{AudioFilter, Filter, VideoFilter};
use ferrous_core::{Transform, Transition, TransitionKind};
use ferrous_remote::{status, Reply};
use serde_json::{json, Map, Value};

use crate::dispatch::{act, bool_field, field, missing, not_found, str_field, Fail};
use crate::host::{FilterChain, Host, Item, Scene};

/// The hotkeys `TriggerHotkeyByName` accepts: the parameterless `HotkeyAction`s of
/// `ferrous-hotkeys-ffi`'s catalog (`id`). `switch_scene`, `toggle_source_visibility`,
/// `toggle_mute` and `play_sound` need arguments the OBS request cannot carry; clients have
/// `SetCurrentProgramScene`, `SetSceneItemEnabled` and `SetInputMute` for those.
pub const HOTKEYS: &[&str] = &[
    "toggle_recording",
    "toggle_streaming",
    "toggle_replay_buffer",
    "save_replay",
    "transition",
    "stop_all_sounds",
];

/// OBS's `OBS_ALIGN_LEFT | OBS_ALIGN_TOP`: Ferrous positions an item by its top-left corner and has
/// no other anchor.
const ALIGN_TOP_LEFT: i64 = 5;
const BOUNDS_NONE: &str = "OBS_BOUNDS_NONE";
/// obs-websocket's limits for `transitionDuration`.
const MIN_TRANSITION_MS: i64 = 50;
const MAX_TRANSITION_MS: i64 = 20_000;
/// Audio tracks Ferrous routes (`SceneItem::audio_tracks` is a 6-bit mask).
const TRACKS: u32 = 6;

fn invalid(msg: impl Into<String>) -> Fail {
    (status::INVALID_REQUEST_FIELD, msg.into())
}

fn not_reported(what: &str) -> Fail {
    (
        status::GENERIC_ERROR,
        format!("the host doesn't report {what}"),
    )
}

/// An `f32` as the shortest JSON number that reads back the same, so `0.1` is not `0.10000000149…`.
fn num(v: f32) -> Value {
    json!(format!("{v}").parse::<f64>().unwrap_or(f64::from(v)))
}

/// The first item named `name`, scenes in order (how `SetInputSettings` finds one), and its scene.
fn first_named<'a>(scenes: &'a [Scene], name: &str) -> Option<(&'a Scene, &'a Item)> {
    scenes
        .iter()
        .find_map(|s| s.items.iter().find(|i| i.name == name).map(|i| (s, i)))
}

fn scene_item<'a>(scenes: &'a [Scene], d: &Value) -> Result<(&'a Scene, &'a Item), Fail> {
    let name = str_field(d, "sceneName")?;
    let scene = scenes
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| not_found("scene"))?;
    let id = field(d, "sceneItemId")
        .as_u64()
        .ok_or_else(|| missing("sceneItemId"))?;
    let item = scene
        .items
        .iter()
        .find(|i| i.id == id)
        .ok_or_else(|| not_found("scene item"))?;
    Ok((scene, item))
}

/// Answers a request this module owns, or `None` for any other type.
pub(crate) fn handle(rt: &str, d: &Value, host: &dyn Host) -> Option<Reply> {
    Some(match rt {
        "GetSceneItemTransform" => get_transform(d, host),
        "SetSceneItemTransform" => set_transform(d, host),
        "GetSceneTransitionList" => transition_list(host),
        "GetCurrentSceneTransition" => current_transition(host),
        "SetCurrentSceneTransition" => set_transition(d, host),
        "SetCurrentSceneTransitionDuration" => set_duration(d, host),
        "GetInputAudioTracks" => get_tracks(d, host),
        "SetInputAudioTracks" => set_tracks(d, host),
        "GetSourceFilterList" => filter_list_request(d, host),
        "SetSourceFilterEnabled" => set_filter_enabled(d, host),
        "SetSourceFilterSettings" => set_filter_settings(d, host),
        "GetHotkeyList" => Ok(json!({ "hotkeys": HOTKEYS })),
        "TriggerHotkeyByName" => trigger_hotkey(d, host),
        _ => return None,
    })
}

// ---- transforms ---------------------------------------------------------------------------------

/// `sceneItemTransform` for one item, in OBS's field names.
///
/// `alignment` is always top-left and the bounds are always "none" because that is all Ferrous has
/// (see [`ALIGN_TOP_LEFT`]); `sourceWidth`/`sourceHeight` and the derived `width`/`height` are 0
/// until the source has produced a picture.
pub(crate) fn transform_json(it: &Item) -> Result<Value, Fail> {
    let t = it
        .transform
        .ok_or_else(|| not_reported("scene item transforms"))?;
    let [sw, sh] = it.source_size.unwrap_or([0, 0]);
    let (w, h) = if sw > 0 && sh > 0 {
        t.output_size(sw, sh)
    } else {
        (0.0, 0.0)
    };
    Ok(json!({
        "positionX": num(t.x), "positionY": num(t.y),
        "rotation": num(t.rotation),
        "scaleX": num(t.scale_x), "scaleY": num(t.scale_y),
        "cropLeft": t.crop[0], "cropTop": t.crop[1], "cropRight": t.crop[2], "cropBottom": t.crop[3],
        "sourceWidth": sw, "sourceHeight": sh,
        "width": num(w), "height": num(h),
        "alignment": ALIGN_TOP_LEFT,
        "boundsType": BOUNDS_NONE, "boundsAlignment": 0,
        "boundsWidth": 1.0, "boundsHeight": 1.0,
    }))
}

fn get_transform(d: &Value, host: &dyn Host) -> Reply {
    let scenes = host.scenes();
    let (_, item) = scene_item(&scenes, d)?;
    Ok(json!({ "sceneItemTransform": transform_json(item)? }))
}

fn number(t: &Map<String, Value>, key: &str) -> Result<Option<f64>, Fail> {
    match t.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() && n.abs() <= 1e9 => Ok(Some(n)),
            _ => Err(invalid(format!("`{key}` must be a finite number"))),
        },
    }
}

fn crop_value(t: &Map<String, Value>, key: &str) -> Result<Option<u32>, Fail> {
    match number(t, key)? {
        None => Ok(None),
        Some(n) if n >= 0.0 && n <= f64::from(u32::MAX) && n.fract() == 0.0 => Ok(Some(n as u32)),
        Some(_) => Err(invalid(format!(
            "`{key}` must be a whole number, 0 or more"
        ))),
    }
}

/// The `transform` patch for `ferrous_source_update_json` that `sceneItemTransform` asks for.
///
/// Read-only OBS fields (`width`, `height`, `sourceWidth`, `sourceHeight`, `boundsAlignment`,
/// `boundsWidth`, `boundsHeight`) are ignored, as OBS ignores them. `alignment` other than top-left
/// and `boundsType` other than none are refused: Ferrous cannot honour them.
pub(crate) fn transform_patch(current: &Transform, t: &Map<String, Value>) -> Result<Value, Fail> {
    let mut patch = Map::new();
    for (key, out) in [
        ("positionX", "x"),
        ("positionY", "y"),
        ("scaleX", "scale_x"),
        ("scaleY", "scale_y"),
        ("rotation", "rotation"),
    ] {
        if let Some(n) = number(t, key)? {
            patch.insert(out.into(), json!(n));
        }
    }
    let mut crop = current.crop;
    let mut crop_changed = false;
    for (i, key) in ["cropLeft", "cropTop", "cropRight", "cropBottom"]
        .iter()
        .enumerate()
    {
        if let Some(v) = crop_value(t, key)? {
            crop[i] = v;
            crop_changed = true;
        }
    }
    if crop_changed {
        patch.insert("crop".into(), json!(crop));
    }
    if let Some(a) = t.get("alignment").filter(|v| !v.is_null()) {
        if a.as_i64() != Some(ALIGN_TOP_LEFT) {
            return Err(invalid(
                "`alignment` must be 5 (top left): Ferrous Studio positions items by their top-left corner",
            ));
        }
    }
    if let Some(b) = t.get("boundsType").filter(|v| !v.is_null()) {
        if b.as_str() != Some(BOUNDS_NONE) {
            return Err(invalid(
                "`boundsType` must be OBS_BOUNDS_NONE: Ferrous Studio items have no bounding box",
            ));
        }
    }
    Ok(Value::Object(patch))
}

fn set_transform(d: &Value, host: &dyn Host) -> Reply {
    let scenes = host.scenes();
    let (scene, item) = scene_item(&scenes, d)?;
    let t = field(d, "sceneItemTransform")
        .as_object()
        .ok_or_else(|| missing("sceneItemTransform"))?;
    let current = item
        .transform
        .ok_or_else(|| not_reported("scene item transforms"))?;
    let patch = transform_patch(&current, t)?;
    if patch.as_object().is_some_and(|o| !o.is_empty()) {
        act(host.set_scene_item_transform(&scene.name, item.id, &patch))?;
    }
    Ok(Value::Null)
}

// ---- transitions --------------------------------------------------------------------------------

/// obs-websocket's `transitionKind` for a Ferrous transition. The first six are OBS's own ids
/// (the same ones the OBS importer writes); `Matte` has no OBS counterpart as a separate type, so it
/// gets a Ferrous id.
pub(crate) fn transition_kind_id(kind: &TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Cut => "cut_transition",
        TransitionKind::Fade => "fade_transition",
        TransitionKind::FadeToColor { .. } => "fade_to_color_transition",
        TransitionKind::Swipe { .. } => "swipe_transition",
        TransitionKind::Slide { .. } => "slide_transition",
        TransitionKind::Stinger { .. } => "obs_stinger_transition",
        TransitionKind::Matte { .. } => "ferrous_matte_transition",
        TransitionKind::Luma { .. } => "wipe_transition",
    }
}

fn is_fixed(kind: &TransitionKind) -> bool {
    matches!(kind, TransitionKind::Cut)
}

fn is_configurable(kind: &TransitionKind) -> bool {
    !matches!(kind, TransitionKind::Cut | TransitionKind::Fade)
}

fn transition_entry(kind: &TransitionKind) -> Value {
    json!({
        "transitionName": kind.label(),
        "transitionUuid": format!("ferrous-transition-{}", transition_kind_id(kind)),
        "transitionKind": transition_kind_id(kind),
        "transitionFixed": is_fixed(kind),
        "transitionConfigurable": is_configurable(kind),
    })
}

fn current_of(host: &dyn Host) -> Result<Transition, Fail> {
    host.current_transition()
        .ok_or_else(|| not_reported("the current transition"))
}

fn transition_list(host: &dyn Host) -> Reply {
    let cur = current_of(host)?;
    let all: Vec<Value> = TransitionKind::all().iter().map(transition_entry).collect();
    Ok(json!({
        "currentSceneTransitionName": cur.kind.label(),
        "currentSceneTransitionUuid": format!("ferrous-transition-{}", transition_kind_id(&cur.kind)),
        "currentSceneTransitionKind": transition_kind_id(&cur.kind),
        "transitions": all,
    }))
}

fn current_transition(host: &dyn Host) -> Reply {
    let cur = current_of(host)?;
    let mut v = transition_entry(&cur.kind);
    v["transitionDuration"] = if is_fixed(&cur.kind) {
        Value::Null
    } else {
        json!(cur.duration_ms)
    };
    // The kind's own parameters (direction, colour, file, ...), as Ferrous stores them.
    let mut settings = serde_json::to_value(&cur.kind).unwrap_or(Value::Null);
    if let Some(o) = settings.as_object_mut() {
        o.remove("kind");
    }
    v["transitionSettings"] = settings;
    Ok(v)
}

fn set_transition(d: &Value, host: &dyn Host) -> Reply {
    let name = str_field(d, "transitionName")?;
    let wanted = TransitionKind::all()
        .into_iter()
        .find(|k| k.label() == name)
        .ok_or_else(|| not_found("transition"))?;
    let cur = current_of(host)?;
    if cur.kind.label() == wanted.label() {
        return Ok(Value::Null);
    }
    act(host.set_transition(&Transition {
        kind: wanted,
        duration_ms: cur.duration_ms,
    }))?;
    Ok(Value::Null)
}

fn set_duration(d: &Value, host: &dyn Host) -> Reply {
    let ms = field(d, "transitionDuration")
        .as_i64()
        .ok_or_else(|| missing("transitionDuration"))?;
    if !(MIN_TRANSITION_MS..=MAX_TRANSITION_MS).contains(&ms) {
        return Err(invalid(format!(
            "`transitionDuration` must be {MIN_TRANSITION_MS} to {MAX_TRANSITION_MS} ms"
        )));
    }
    let cur = current_of(host)?;
    if is_fixed(&cur.kind) {
        return Err(invalid(format!(
            "the current transition ({}) has a fixed duration",
            cur.kind.label()
        )));
    }
    if i64::from(cur.duration_ms) != ms {
        act(host.set_transition(&Transition {
            kind: cur.kind,
            duration_ms: ms as u32,
        }))?;
    }
    Ok(Value::Null)
}

// ---- audio of scene items -----------------------------------------------------------------------

/// The item an audio request on `name` means, when `name` is not a mixer channel: the first item
/// with that name whose host reported its audio block.
fn audio_item<'a>(scenes: &'a [Scene], name: &str) -> Result<(&'a Scene, &'a Item), Fail> {
    scenes
        .iter()
        .flat_map(|s| s.items.iter().map(move |i| (s, i)))
        .find(|(_, i)| i.name == name && i.audio_volume.is_some())
        .ok_or_else(|| not_found("audio input"))
}

/// `GetInputMute` / `SetInputMute` / `ToggleInputMute` / `GetInputVolume` / `SetInputVolume` for a
/// scene item's own audio, used when the name is not a mixer channel.
pub(crate) fn item_audio(rt: &str, d: &Value, host: &dyn Host, name: &str) -> Reply {
    let scenes = host.scenes();
    let (scene, item) = audio_item(&scenes, name)?;
    let muted = item.audio_muted.unwrap_or(false);
    let volume = item.audio_volume.unwrap_or(1.0);
    let set = |patch: Value| act(host.set_item_audio(&scene.name, item.id, &patch));
    match rt {
        "GetInputMute" => Ok(json!({ "inputMuted": muted })),
        "SetInputMute" => {
            set(json!({ "audio_muted": bool_field(d, "inputMuted")? }))?;
            Ok(Value::Null)
        }
        "ToggleInputMute" => {
            set(json!({ "audio_muted": !muted }))?;
            let now = host
                .scenes()
                .iter()
                .flat_map(|s| s.items.iter())
                .find(|i| i.id == item.id)
                .and_then(|i| i.audio_muted)
                .unwrap_or(!muted);
            Ok(json!({ "inputMuted": now }))
        }
        "GetInputVolume" => Ok(crate::dispatch::volume_json(volume)),
        _ => {
            let mul = crate::dispatch::volume_request(d)?;
            // The mixer channel path lets the engine clamp; the item's own block refuses a value
            // outside 0 to 2, so clamp here and still succeed.
            set(json!({ "audio_volume": mul.clamp(0.0, 2.0) }))?;
            Ok(Value::Null)
        }
    }
}

fn tracks_json(mask: u32) -> Value {
    let mut o = Map::new();
    for t in 1..=TRACKS {
        o.insert(t.to_string(), json!(mask & (1 << (t - 1)) != 0));
    }
    Value::Object(o)
}

fn get_tracks(d: &Value, host: &dyn Host) -> Reply {
    let name = str_field(d, "inputName")?;
    let scenes = host.scenes();
    let item = scenes
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|i| i.name == name && i.audio_tracks.is_some())
        .ok_or_else(|| not_found("input"))?;
    Ok(json!({ "inputAudioTracks": tracks_json(item.audio_tracks.unwrap_or(1)) }))
}

fn set_tracks(d: &Value, host: &dyn Host) -> Reply {
    let name = str_field(d, "inputName")?;
    let scenes = host.scenes();
    let (scene, item) = scenes
        .iter()
        .flat_map(|s| s.items.iter().map(move |i| (s, i)))
        .find(|(_, i)| i.name == name && i.audio_tracks.is_some())
        .ok_or_else(|| not_found("input"))?;
    let wanted = field(d, "inputAudioTracks")
        .as_object()
        .ok_or_else(|| missing("inputAudioTracks"))?;
    let mut mask = item.audio_tracks.unwrap_or(1);
    for (key, value) in wanted {
        let track = key
            .parse::<u32>()
            .ok()
            .filter(|t| (1..=TRACKS).contains(t))
            .ok_or_else(|| invalid(format!("`{key}` is not an audio track (1 to {TRACKS})")))?;
        let on = value
            .as_bool()
            .ok_or_else(|| invalid(format!("track {track} must be true or false")))?;
        if on {
            mask |= 1 << (track - 1);
        } else {
            mask &= !(1 << (track - 1));
        }
    }
    if Some(mask) != item.audio_tracks {
        act(host.set_item_audio(&scene.name, item.id, &json!({ "audio_tracks": mask })))?;
    }
    Ok(Value::Null)
}

// ---- filters ------------------------------------------------------------------------------------

/// One filter of an item, as obs-websocket sees it.
struct FilterRef {
    chain: FilterChain,
    /// Position inside its own chain.
    at: usize,
    name: String,
    kind: String,
    enabled: bool,
    settings: Value,
}

fn label_of(chain: FilterChain, v: &Value, kind: &str) -> String {
    let typed = match chain {
        FilterChain::Video => serde_json::from_value::<Filter<VideoFilter>>(v.clone())
            .map(|f| f.filter.label().to_string())
            .ok(),
        FilterChain::Audio => serde_json::from_value::<Filter<AudioFilter>>(v.clone())
            .map(|f| f.filter.label().to_string())
            .ok(),
    };
    typed.unwrap_or_else(|| kind.to_string())
}

/// The item's filters, video chain first, then audio, with names made unique.
///
/// Ferrous filters have no names of their own, so a filter's `filterName` is its label (`Chroma
/// Key`, `Gain`); a second filter with the same label is `Gain 2`, and so on. `filterKind` is the
/// stored kind id (`chroma_key`). `filterSettings` is the filter's own fields.
fn filters_of(it: &Item) -> Vec<FilterRef> {
    let mut out: Vec<FilterRef> = Vec::new();
    for (chain, list) in [
        (FilterChain::Video, &it.video_filters),
        (FilterChain::Audio, &it.audio_filters),
    ] {
        for (at, v) in list.iter().enumerate() {
            let obj = v.as_object().cloned().unwrap_or_default();
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let mut settings = obj;
            settings.remove("kind");
            settings.remove("enabled");
            let base = label_of(chain, v, &kind);
            let seen = out
                .iter()
                .filter(|f| f.name == base || is_numbered(&f.name, &base))
                .count();
            let name = if seen == 0 {
                base
            } else {
                format!("{base} {}", seen + 1)
            };
            out.push(FilterRef {
                chain,
                at,
                name,
                kind,
                enabled,
                settings: Value::Object(settings),
            });
        }
    }
    out
}

/// `name` is `base` followed by a space and a number (`Gain 2` for base `Gain`).
fn is_numbered(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .and_then(|rest| rest.strip_prefix(' '))
        .is_some_and(|n| n.parse::<u32>().is_ok())
}

fn source_item<'a>(scenes: &'a [Scene], d: &Value) -> Result<(&'a Scene, &'a Item), Fail> {
    let name = str_field(d, "sourceName")?;
    first_named(scenes, name).ok_or_else(|| not_found("source"))
}

fn filter_list_request(d: &Value, host: &dyn Host) -> Reply {
    let scenes = host.scenes();
    let (_, item) = source_item(&scenes, d)?;
    let list: Vec<Value> = filters_of(item)
        .iter()
        .enumerate()
        .map(|(i, f)| {
            json!({
                "filterEnabled": f.enabled, "filterIndex": i, "filterKind": f.kind,
                "filterName": f.name, "filterSettings": f.settings,
            })
        })
        .collect();
    Ok(json!({ "filters": list }))
}

/// Finds the source, the filter and the chain it is in; the caller edits a copy of that chain.
fn locate_filter<'a>(
    scenes: &'a [Scene],
    d: &Value,
) -> Result<(&'a Scene, &'a Item, FilterRef, Vec<Value>), Fail> {
    let (scene, item) = source_item(scenes, d)?;
    let fname = str_field(d, "filterName")?;
    let found = filters_of(item)
        .into_iter()
        .find(|f| f.name == fname)
        .ok_or_else(|| not_found("filter"))?;
    let chain = match found.chain {
        FilterChain::Video => item.video_filters.clone(),
        FilterChain::Audio => item.audio_filters.clone(),
    };
    Ok((scene, item, found, chain))
}

fn set_filter_enabled(d: &Value, host: &dyn Host) -> Reply {
    let scenes = host.scenes();
    let (scene, item, f, mut chain) = locate_filter(&scenes, d)?;
    let on = bool_field(d, "filterEnabled")?;
    if f.enabled != on {
        if let Some(o) = chain.get_mut(f.at).and_then(Value::as_object_mut) {
            o.insert("enabled".into(), json!(on));
        }
        act(host.set_item_filters(&scene.name, item.id, f.chain, &chain))?;
    }
    Ok(Value::Null)
}

fn set_filter_settings(d: &Value, host: &dyn Host) -> Reply {
    let scenes = host.scenes();
    let (scene, item, f, mut chain) = locate_filter(&scenes, d)?;
    let patch = field(d, "filterSettings")
        .as_object()
        .ok_or_else(|| missing("filterSettings"))?;
    if field(d, "overlay").as_bool() == Some(false) {
        return Err(invalid(
            "`overlay` false isn't supported: a Ferrous filter has no defaults to reset to",
        ));
    }
    if patch.contains_key("kind") || patch.contains_key("enabled") {
        return Err(invalid(
            "`filterSettings` can't change `kind` or `enabled` (use SetSourceFilterEnabled)",
        ));
    }
    let Some(entry) = chain.get_mut(f.at).and_then(Value::as_object_mut) else {
        return Err(not_found("filter"));
    };
    for (k, v) in patch {
        entry.insert(k.clone(), v.clone());
    }
    // The merged filter must still be a valid filter of its kind, and every key must be one that
    // kind actually has: serde ignores an unknown field, so without this check a misspelled
    // setting (`similarityy`) would be stored in the collection and silently do nothing.
    let merged = Value::Object(entry.clone());
    let known = accepted_keys(f.chain, &merged).map_err(|e| {
        invalid(format!(
            "`filterSettings` isn't valid for a {} filter: {e}",
            f.kind
        ))
    })?;
    if let Some(unknown) = entry.keys().find(|k| !known.contains(*k)).cloned() {
        return Err(invalid(format!(
            "`{unknown}` isn't a field of a {} filter",
            f.kind
        )));
    }
    act(host.set_item_filters(&scene.name, item.id, f.chain, &chain))?;
    Ok(Value::Null)
}

/// The keys a valid filter of `chain` has (`kind`, `enabled` and the kind's own fields), read back
/// from serde so a key the kind does not have can be refused rather than stored.
fn accepted_keys(chain: FilterChain, merged: &Value) -> Result<Vec<String>, String> {
    let round_trip = match chain {
        FilterChain::Video => serde_json::from_value::<Filter<VideoFilter>>(merged.clone())
            .map_err(|e| e.to_string())
            .and_then(|f| serde_json::to_value(f).map_err(|e| e.to_string())),
        FilterChain::Audio => serde_json::from_value::<Filter<AudioFilter>>(merged.clone())
            .map_err(|e| e.to_string())
            .and_then(|f| serde_json::to_value(f).map_err(|e| e.to_string())),
    }?;
    Ok(round_trip
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default())
}

// ---- hotkeys ------------------------------------------------------------------------------------

fn trigger_hotkey(d: &Value, host: &dyn Host) -> Reply {
    let name = str_field(d, "hotkeyName")?;
    if !HOTKEYS.contains(&name) {
        return Err(not_found("hotkey"));
    }
    // Each hotkey is exactly the request that does the same thing, so its guards and its answers
    // (already running, studio mode off, ...) are the ones a client already knows.
    let rt = match name {
        "toggle_recording" => "ToggleRecord",
        "toggle_streaming" => "ToggleStream",
        "toggle_replay_buffer" => "ToggleReplayBuffer",
        "save_replay" => "SaveReplayBuffer",
        "transition" => "TriggerStudioModeTransition",
        _ => {
            act(host.stop_all_sounds())?;
            return Ok(Value::Null);
        }
    };
    crate::dispatch::handle(rt, &json!({}), host).map(|_| Value::Null)
}
