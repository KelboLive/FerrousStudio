use std::borrow::Cow;
use std::panic::{catch_unwind, AssertUnwindSafe};

use ferrous_core::SourceConfig;
use ferrous_remote::{status, Reply};
use serde_json::{json, Value};

use crate::convert::{db_to_mul, mul_to_db, sane_mul};
use crate::host::{Host, HostError, HostResult, Scene, Studio};

pub(crate) type Fail = (u16, String);

/// The request types [`dispatch`] answers, in the order `GetVersion` reports them as
/// `availableRequests`. The first 36 are the egui shell's list; the rest were added after it.
pub const REQUESTS: &[&str] = &[
    "GetVersion",
    "GetStats",
    "GetSceneList",
    "GetCurrentProgramScene",
    "SetCurrentProgramScene",
    "GetCurrentPreviewScene",
    "SetCurrentPreviewScene",
    "GetStudioModeEnabled",
    "SetStudioModeEnabled",
    "TriggerStudioModeTransition",
    "GetSceneItemList",
    "GetSceneItemId",
    "GetSceneItemEnabled",
    "SetSceneItemEnabled",
    "GetInputList",
    "GetInputSettings",
    "SetInputSettings",
    "GetInputMute",
    "SetInputMute",
    "ToggleInputMute",
    "GetInputVolume",
    "SetInputVolume",
    "GetRecordStatus",
    "StartRecord",
    "StopRecord",
    "ToggleRecord",
    "GetStreamStatus",
    "StartStream",
    "StopStream",
    "ToggleStream",
    "GetReplayBufferStatus",
    "StartReplayBuffer",
    "StopReplayBuffer",
    "ToggleReplayBuffer",
    "SaveReplayBuffer",
    "BroadcastCustomEvent",
    // Added after the egui parity set (`docs/archive/qt/REMOTE-PROTOCOL.md` section 2.6), in `extra.rs`.
    "GetSceneItemTransform",
    "SetSceneItemTransform",
    "GetSceneTransitionList",
    "GetCurrentSceneTransition",
    "SetCurrentSceneTransition",
    "SetCurrentSceneTransitionDuration",
    "GetInputAudioTracks",
    "SetInputAudioTracks",
    "GetSourceFilterList",
    "SetSourceFilterEnabled",
    "SetSourceFilterSettings",
    "TriggerHotkeyByName",
    "GetHotkeyList",
];

/// `ferrous_remote_ffi` refuses a `comment` longer than this many characters, which would leave the
/// call pending until its 5 s budget ends.
const MAX_COMMENT_CHARS: usize = 1024;

/// The 506 answer for the three preview/transition requests. It names the state *and* what to do
/// about it: a client cannot reach a preview scene until studio mode is on, so the only correct
/// reaction is to wait for `StudioModeStateChanged` and retry. When studio mode lands
/// (`docs/archive/DESIGN-STUDIO-MODE.md`) these become 100s and the tests that pin this text change with
/// them, deliberately.
pub(crate) const STUDIO_OFF: &str = "studio mode is off: there is no preview scene yet; enable \
     studio mode and wait for StudioModeStateChanged, then retry";

static NULL: Value = Value::Null;

pub(crate) fn missing(field: &str) -> Fail {
    (
        status::MISSING_REQUEST_FIELD,
        format!("missing field `{field}`"),
    )
}

pub(crate) fn not_found(what: &str) -> Fail {
    (status::RESOURCE_NOT_FOUND, format!("{what} not found"))
}

/// `d[f]`, or null when `d` is not an object or has no such key. Never panics.
pub(crate) fn field<'a>(d: &'a Value, f: &str) -> &'a Value {
    d.get(f).unwrap_or(&NULL)
}

pub(crate) fn str_field<'a>(d: &'a Value, f: &str) -> Result<&'a str, Fail> {
    field(d, f).as_str().ok_or_else(|| missing(f))
}

pub(crate) fn bool_field(d: &Value, f: &str) -> Result<bool, Fail> {
    field(d, f).as_bool().ok_or_else(|| missing(f))
}

fn host_err(e: HostError) -> Fail {
    let code = if (101..=999).contains(&e.code) {
        e.code
    } else {
        status::GENERIC_ERROR
    };
    (code, e.message)
}

pub(crate) fn act(r: HostResult) -> Result<(), Fail> {
    r.map_err(host_err)
}

fn clamp_comment((code, mut msg): Fail) -> Fail {
    if msg.chars().count() > MAX_COMMENT_CHARS {
        msg = msg.chars().take(MAX_COMMENT_CHARS - 1).collect::<String>() + "…";
    }
    (code, msg)
}

/// The obs-websocket `inputKind` for a source. Plugin sources from OBS report their real kind.
pub fn input_kind(src: &SourceConfig) -> Cow<'static, str> {
    Cow::Borrowed(match src {
        SourceConfig::ObsPlugin { type_id, .. } => return Cow::Owned(type_id.clone()),
        SourceConfig::DisplayCapture { .. } | SourceConfig::DxgiDisplayCapture { .. } => {
            "monitor_capture"
        }
        SourceConfig::WindowCapture { .. } => "window_capture",
        SourceConfig::GameCapture { .. } => "game_capture",
        SourceConfig::Image { .. } => "image_source",
        SourceConfig::Color { .. } => "color_source_v3",
        SourceConfig::TestPattern { .. } => "ferrous_test_pattern",
        SourceConfig::VideoDevice { .. } => "dshow_input",
        SourceConfig::Media { .. } => "ffmpeg_source",
        SourceConfig::ApplicationAudio { .. } => "wasapi_process_output_capture",
        SourceConfig::Text { .. } => "text_gdiplus_v3",
        SourceConfig::Scene { .. } => "scene",
        SourceConfig::Clone { .. } => "source_clone",
        SourceConfig::Group => "group",
        SourceConfig::Browser { .. } => "browser_source",
        SourceConfig::Plugin { .. } => "ferrous_plugin_source",
        SourceConfig::LinkReceiver { .. } => "teleport-source",
    })
}

fn find_scene<'a>(scenes: &'a [Scene], name: &str) -> Option<&'a Scene> {
    scenes.iter().find(|s| s.name == name)
}

/// The preview scene's name and its index in the bottom-to-top `GetSceneList` array, or `None`.
///
/// `None` has three causes, all reported as null: studio mode is off (there is no preview scene),
/// the host reports no preview while studio mode is on, or the preview name is not in the
/// collection. The index is the same number the scene's own `sceneIndex` would be, so a client can
/// look the scene up in `scenes[]` without scanning names.
fn preview_scene<'a>(scenes: &[Scene], studio: &'a Studio) -> Option<(&'a str, usize)> {
    let name = studio.preview.as_deref().filter(|_| studio.enabled)?;
    let position = scenes.iter().position(|s| s.name == name)?;
    Some((name, scenes.len() - 1 - position))
}

/// `HH:MM:SS` of whole seconds, as the egui shell's `fmt_duration`.
fn timecode(elapsed_ms: u64) -> String {
    let s = elapsed_ms / 1000;
    format!("{:02}:{:02}:{:02}.000", s / 3600, (s / 60) % 60, s % 60)
}

/// Answers one obs-websocket request. `request_type` and `request_data` are the `requestType` and
/// `requestData` of the client's request (`{}` when it sent none, as `ferrous-remote` forwards it).
///
/// The reply is shaped for `ferrous_remote_reply`: `Ok(data)` (`Value::Null` meaning no
/// `responseData`) or `Err((status, comment))`. It never panics on any input: malformed data is a
/// 300, an unknown type a 204, and a panic inside the host is contained and answered with a 205.
/// Error comments are cut to the 1024 characters the FFI accepts.
pub fn dispatch(request_type: &str, request_data: &Value, host: &dyn Host) -> Reply {
    catch_unwind(AssertUnwindSafe(|| {
        handle(request_type, request_data, host)
    }))
    .unwrap_or_else(|_| {
        Err((
            status::GENERIC_ERROR,
            "internal error while handling the request".to_string(),
        ))
    })
    .map_err(clamp_comment)
}

pub(crate) fn handle(rt: &str, d: &Value, host: &dyn Host) -> Reply {
    match rt {
        "GetVersion" => Ok(json!({
            "obsVersion": "30.2.0",
            "obsWebSocketVersion": "5.5.0",
            "rpcVersion": 1,
            "availableRequests": REQUESTS,
            "supportedImageFormats": [],
            "platform": if cfg!(windows) { "windows" } else { "linux" },
            "platformDescription": format!("Ferrous Studio {}", host.app_version()),
        })),
        "GetStats" => {
            let st = host.stats();
            let o = host.outputs();
            Ok(json!({
                "activeFps": st.fps, "averageFrameRenderTime": st.render_ms,
                "renderSkippedFrames": st.lagged_frames, "renderTotalFrames": 0,
                "outputSkippedFrames": o.recording.frames_skipped.saturating_add(o.streaming.frames_skipped),
                "outputTotalFrames": o.recording.frames_written.saturating_add(o.streaming.frames_written),
                "cpuUsage": 0.0, "memoryUsage": 0.0, "availableDiskSpace": 0.0,
                "webSocketSessionIncomingMessages": 0, "webSocketSessionOutgoingMessages": 0,
            }))
        }
        "GetSceneList" => {
            let scenes = host.scenes();
            let n = scenes.len();
            // obs-websocket lists scenes bottom-to-top with sceneIndex.
            let list: Vec<Value> = scenes
                .iter()
                .enumerate()
                .rev()
                .map(|(i, s)| {
                    json!({
                        "sceneName": s.name,
                        "sceneIndex": n - 1 - i,
                        "sceneUuid": format!("ferrous-scene-{i}"),
                    })
                })
                .collect();
            let studio = host.studio();
            let preview = preview_scene(&scenes, &studio);
            Ok(json!({
                "currentProgramSceneName": host.program_scene(),
                "currentPreviewSceneName": preview.map(|(name, _)| name),
                "currentPreviewSceneIndex": preview.map(|(_, index)| index),
                "scenes": list,
            }))
        }
        "GetCurrentProgramScene" => {
            let name = host
                .program_scene()
                .ok_or_else(|| not_found("program scene"))?;
            // The preview fields are additive (OBS's response has only the program's): a client
            // that parses them gets null/null until studio mode is on, not a missing key.
            let studio = host.studio();
            let scenes = host.scenes();
            let preview = preview_scene(&scenes, &studio);
            Ok(json!({
                "sceneName": name,
                "currentProgramSceneName": name,
                "currentPreviewSceneName": preview.map(|(name, _)| name),
                "currentPreviewSceneIndex": preview.map(|(_, index)| index),
            }))
        }
        "SetCurrentProgramScene" => {
            let name = str_field(d, "sceneName")?;
            find_scene(&host.scenes(), name).ok_or_else(|| not_found("scene"))?;
            act(host.set_program_scene(name))?;
            Ok(Value::Null)
        }
        "GetCurrentPreviewScene" | "SetCurrentPreviewScene" | "TriggerStudioModeTransition"
            if !host.studio().enabled =>
        {
            Err((status::STUDIO_MODE_NOT_ACTIVE, STUDIO_OFF.into()))
        }
        "GetCurrentPreviewScene" => {
            let name = host
                .studio()
                .preview
                .ok_or_else(|| not_found("preview scene"))?;
            Ok(json!({ "sceneName": name, "currentPreviewSceneName": name }))
        }
        "SetCurrentPreviewScene" => {
            let name = str_field(d, "sceneName")?;
            find_scene(&host.scenes(), name).ok_or_else(|| not_found("scene"))?;
            act(host.set_preview_scene(name))?;
            Ok(Value::Null)
        }
        "TriggerStudioModeTransition" => {
            act(host.transition())?;
            Ok(Value::Null)
        }
        "GetStudioModeEnabled" => Ok(json!({ "studioModeEnabled": host.studio().enabled })),
        "SetStudioModeEnabled" => {
            let on = bool_field(d, "studioModeEnabled")?;
            if on != host.studio().enabled {
                act(host.set_studio_mode(on))?;
            }
            Ok(Value::Null)
        }
        "GetSceneItemList" => {
            let scenes = host.scenes();
            let scene = find_scene(&scenes, str_field(d, "sceneName")?)
                .ok_or_else(|| not_found("scene"))?;
            let items: Vec<Value> = scene
                .items
                .iter()
                .enumerate()
                .map(|(idx, it)| {
                    let mut row = json!({
                        "sceneItemId": it.id, "sceneItemIndex": idx, "sourceName": it.name,
                        "sceneItemEnabled": it.visible, "sceneItemLocked": it.locked,
                        "inputKind": input_kind(&it.source), "isGroup": false,
                        "sourceType": if matches!(it.source, SourceConfig::Scene { .. }) {
                            "OBS_SOURCE_TYPE_SCENE"
                        } else {
                            "OBS_SOURCE_TYPE_INPUT"
                        },
                    });
                    // Additive: present only when the host reports transforms, so a client never
                    // reads a made-up one.
                    if let Ok(t) = crate::extra::transform_json(it) {
                        row["sceneItemTransform"] = t;
                    }
                    row
                })
                .collect();
            Ok(json!({ "sceneItems": items }))
        }
        "GetSceneItemId" => {
            let scenes = host.scenes();
            let scene = find_scene(&scenes, str_field(d, "sceneName")?)
                .ok_or_else(|| not_found("scene"))?;
            let src = str_field(d, "sourceName")?;
            let it = scene
                .items
                .iter()
                .find(|it| it.name == src)
                .ok_or_else(|| not_found("source"))?;
            Ok(json!({ "sceneItemId": it.id }))
        }
        "GetSceneItemEnabled" | "SetSceneItemEnabled" => {
            let scenes = host.scenes();
            let scene = find_scene(&scenes, str_field(d, "sceneName")?)
                .ok_or_else(|| not_found("scene"))?;
            let id = field(d, "sceneItemId")
                .as_u64()
                .ok_or_else(|| missing("sceneItemId"))?;
            let it = scene
                .items
                .iter()
                .find(|it| it.id == id)
                .ok_or_else(|| not_found("scene item"))?;
            if rt == "SetSceneItemEnabled" {
                let on = bool_field(d, "sceneItemEnabled")?;
                act(host.set_scene_item_enabled(&scene.name, id, on))?;
                Ok(Value::Null)
            } else {
                Ok(json!({ "sceneItemEnabled": it.visible }))
            }
        }
        "GetInputList" => {
            let mut inputs: Vec<Value> = host
                .audio_inputs()
                .iter()
                .filter(|c| c.id == "desktop" || c.id == "mic")
                .map(|c| {
                    json!({
                        "inputName": c.name,
                        "inputKind": if c.id == "desktop" { "wasapi_output_capture" } else { "wasapi_input_capture" },
                        "unversionedInputKind": "wasapi",
                    })
                })
                .collect();
            for s in &host.scenes() {
                for it in &s.items {
                    if !matches!(it.source, SourceConfig::Scene { .. }) {
                        let kind = input_kind(&it.source);
                        inputs.push(json!({ "inputName": it.name, "inputKind": kind, "unversionedInputKind": kind }));
                    }
                }
            }
            Ok(json!({ "inputs": inputs }))
        }
        "GetInputSettings" | "SetInputSettings" => {
            let name = str_field(d, "inputName")?;
            let scenes = host.scenes();
            let item = scenes
                .iter()
                .flat_map(|s| s.items.iter())
                .find(|i| i.name == name)
                .ok_or_else(|| not_found("input"))?;
            if rt == "GetInputSettings" {
                let mut settings = serde_json::to_value(&item.source).unwrap_or(json!({}));
                if let SourceConfig::Browser { url, .. } = &item.source {
                    settings["url"] = json!(url);
                }
                return Ok(
                    json!({ "inputSettings": settings, "inputKind": input_kind(&item.source) }),
                );
            }
            let mut source = item.source.clone();
            apply_settings(&mut source, field(d, "inputSettings"))?;
            if source != item.source {
                act(host.set_input_source(name, &source))?;
            }
            Ok(Value::Null)
        }
        "GetInputMute" | "SetInputMute" | "ToggleInputMute" | "GetInputVolume"
        | "SetInputVolume" => {
            let name = str_field(d, "inputName")?;
            // A mixer channel first (the desktop and mic channels and any per-source channel the
            // host lists); otherwise the scene item of that name, which has its own audio block.
            let Some(ch) = host.audio_inputs().into_iter().find(|c| c.name == name) else {
                return crate::extra::item_audio(rt, d, host, name);
            };
            match rt {
                "GetInputMute" => Ok(json!({ "inputMuted": ch.muted })),
                "SetInputMute" => {
                    act(host.set_input_muted(name, bool_field(d, "inputMuted")?))?;
                    Ok(Value::Null)
                }
                "ToggleInputMute" => {
                    act(host.set_input_muted(name, !ch.muted))?;
                    // The reply reports what the host now says, as the egui adapter reads it back.
                    let now = host
                        .audio_inputs()
                        .into_iter()
                        .find(|c| c.name == name)
                        .map_or(!ch.muted, |c| c.muted);
                    Ok(json!({ "inputMuted": now }))
                }
                "GetInputVolume" => Ok(volume_json(ch.volume)),
                _ => {
                    act(host.set_input_volume(name, volume_request(d)?))?;
                    Ok(Value::Null)
                }
            }
        }
        "GetRecordStatus" => {
            let st = host.outputs().recording;
            Ok(json!({
                "outputActive": st.active, "outputPaused": false,
                "outputTimecode": timecode(st.elapsed_ms), "outputDuration": st.elapsed_ms,
                "outputBytes": 0,
            }))
        }
        "GetStreamStatus" => {
            let st = host.outputs().streaming;
            Ok(json!({
                "outputActive": st.active, "outputReconnecting": st.reconnecting,
                "outputTimecode": timecode(st.elapsed_ms), "outputDuration": st.elapsed_ms,
                "outputSkippedFrames": st.frames_skipped, "outputTotalFrames": st.frames_written,
                "outputBytes": 0, "outputCongestion": 0.0,
            }))
        }
        "GetReplayBufferStatus" => Ok(json!({ "outputActive": host.outputs().replay_active })),
        "StartRecord" | "StopRecord" | "ToggleRecord" => {
            let rec = host.outputs().recording;
            let on = rec.active;
            guard_output(rt, "Record", on, "already recording", "not recording")?;
            act(host.set_recording(!on))?;
            Ok(match rt {
                "ToggleRecord" => json!({ "outputActive": !on }),
                "StopRecord" => json!({ "outputPath": rec.path }),
                _ => Value::Null,
            })
        }
        "StartStream" | "StopStream" | "ToggleStream" => {
            let on = host.outputs().streaming.active;
            guard_output(rt, "Stream", on, "already streaming", "not streaming")?;
            act(host.set_streaming(!on))?;
            Ok(if rt == "ToggleStream" {
                json!({ "outputActive": !on })
            } else {
                Value::Null
            })
        }
        "StartReplayBuffer" | "StopReplayBuffer" | "ToggleReplayBuffer" => {
            let on = host.outputs().replay_active;
            guard_output(
                rt,
                "ReplayBuffer",
                on,
                "replay buffer already running",
                "replay buffer not running",
            )?;
            act(host.set_replay_buffer(!on))?;
            Ok(if rt == "ToggleReplayBuffer" {
                json!({ "outputActive": !on })
            } else {
                Value::Null
            })
        }
        "SaveReplayBuffer" => host
            .save_replay()
            .map(|_| Value::Null)
            .map_err(|e| (status::OUTPUT_NOT_RUNNING, e.message)),
        "BroadcastCustomEvent" => {
            act(host.broadcast_custom_event(field(d, "eventData")))?;
            Ok(Value::Null)
        }
        _ => crate::extra::handle(rt, d, host).unwrap_or_else(|| {
            Err((
                status::UNKNOWN_REQUEST_TYPE,
                format!("{rt} isn't supported by Ferrous Studio"),
            ))
        }),
    }
}

/// `inputVolumeMul` and `inputVolumeDb` for a linear multiplier.
pub(crate) fn volume_json(mul: f64) -> Value {
    let v = sane_mul(mul);
    json!({ "inputVolumeMul": v, "inputVolumeDb": mul_to_db(v) })
}

/// The linear multiplier a `SetInputVolume` asks for: `inputVolumeMul`, else `inputVolumeDb`.
pub(crate) fn volume_request(d: &Value) -> Result<f64, Fail> {
    let (mul, which) = if let Some(m) = field(d, "inputVolumeMul").as_f64() {
        (m, "inputVolumeMul")
    } else if let Some(db) = field(d, "inputVolumeDb").as_f64() {
        (db_to_mul(db), "inputVolumeDb")
    } else {
        return Err(missing("inputVolumeMul"));
    };
    if !mul.is_finite() {
        return Err((
            status::INVALID_REQUEST_FIELD,
            format!("`{which}` is out of range"),
        ));
    }
    Ok(mul)
}

/// Start while running is a 500, stop while not running a 501. Toggle is always allowed.
fn guard_output(rt: &str, what: &str, on: bool, running: &str, idle: &str) -> Result<(), Fail> {
    if on && rt == format!("Start{what}") {
        return Err((status::OUTPUT_RUNNING, running.into()));
    }
    if !on && rt == format!("Stop{what}") {
        return Err((status::OUTPUT_NOT_RUNNING, idle.into()));
    }
    Ok(())
}

/// The settings alert/overlay tools change most: text, URL, file. Keys of the wrong type are
/// ignored, like the egui adapter; any other source kind is a 400.
fn apply_settings(source: &mut SourceConfig, s: &Value) -> Result<(), Fail> {
    match source {
        SourceConfig::Text { text, .. } => {
            if let Some(t) = field(s, "text").as_str() {
                *text = t.to_string();
            }
        }
        SourceConfig::Browser { url, css, .. } => {
            if let Some(u) = field(s, "url").as_str() {
                *url = u.to_string();
            }
            if let Some(c) = field(s, "css").as_str() {
                *css = c.to_string();
            }
        }
        SourceConfig::Media { input, looping, .. } => {
            if let Some(f) = field(s, "local_file")
                .as_str()
                .or(field(s, "input").as_str())
            {
                *input = f.to_string();
            }
            if let Some(l) = field(s, "looping").as_bool() {
                *looping = l;
            }
        }
        SourceConfig::Image { path } => {
            if let Some(f) = field(s, "file").as_str() {
                *path = f.into();
            }
        }
        _ => {
            return Err((
                status::INVALID_REQUEST_FIELD,
                "this input's settings can't be changed remotely".into(),
            ));
        }
    }
    Ok(())
}
