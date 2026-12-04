# ferrous-remote-dispatch

What the Qt shell's remote control needs besides a transport: the obs-websocket **request
semantics**. It is the egui shell's `handle_remote` (`app/src/remote.rs`) with the reads of
`FerrousApp` replaced by a small `Host` trait, plus builders for the events the shell emits.

Portable Rust (no engine, no sockets, no Windows API): it builds and tests on Linux. It depends on
`ferrous-core` (`SourceConfig`), `ferrous-remote` (`Reply`, `status`, `intent`) and `serde`/`serde_json`.
No C ABI yet (see "Wiring the Qt shell").

```rust
pub fn dispatch(request_type: &str, request_data: &serde_json::Value, host: &dyn Host)
    -> ferrous_remote::Reply;          // Result<Value, (u16, String)>
```

`ferrous-remote` speaks the protocol, `ferrous-remote-ffi` queues requests and owns the **5 s reply
budget** (an unanswered call gets a 500 from it; this crate has no timer). `dispatch` answers one
request synchronously, on the caller's thread, from `Host` calls. It never panics: malformed data is
a 300, an unknown type a 204, a panic inside the host is contained and answered with a 205. Error
comments are cut to 1024 characters and codes are always 101 to 999, which is what
`ferrous_remote_reply` accepts (an invalid reply would leave the call pending until the budget ran
out).

## The host

All methods take `&self` (implement with interior mutability or FFI handles). Reads are snapshots a
host may answer from cache; the dispatcher calls them freely, a few per request.

| Method | Kind | egui adapter reads / does |
|---|---|---|
| `app_version()` | read, default | `CARGO_PKG_VERSION` of the app (`platformDescription`) |
| `stats()` | read | `engine.status()`: `fps`, `render_ms`, `lagged_frames` |
| `scenes()` | read | `self.scenes.scenes` (names; items with id, name, visible, locked, `SourceConfig`) |
| `program_scene()` | read | `scenes[current]`'s name |
| `studio()` | read | `studio_mode`, and the `studio_scene`'s name |
| `audio_inputs()` | read | `engine.mixer().channels()` (id, name, muted, volume multiplier) |
| `outputs()` | read | `engine.status()` recording/streaming (`active`, `reconnecting`, `elapsed`, frame counters, `recording_path`), `is_replay_active()`; `vcam_active` is for events only |
| `set_program_scene(name)` | action | `scenes.current = i` (also in studio mode: no transition) |
| `set_studio_mode(on)` | action | `studio_mode = on; studio_scene = current` (called only on a change) |
| `set_preview_scene(name)` | action | `studio_scene = i` |
| `transition()` | action | `perform(HotkeyAction::Transition)`: `current = studio_scene` (a cut) |
| `set_scene_item_enabled(scene, id, on)` | action | `item.visible = on` |
| `set_input_source(name, &SourceConfig)` | action | replaces the **first** item named `name` (scenes in order) |
| `set_input_muted(name, bool)` / `set_input_volume(name, mul)` | action | `AudioChannel::set_muted` / `set_volume` (the engine clamps volume to 0 to 2) |
| `set_recording(on)` / `set_streaming(on)` / `set_replay_buffer(on)` | action | `perform(Toggle…)`; see "answers that are not facts" |
| `save_replay()` | action | `engine.save_replay()` |
| `broadcast_custom_event(&Value)` | action | `server.emit("CustomEvent", GENERAL, data)` |
| `current_transition()` | read, default `None` | `SceneCollection::transition` (kind and `duration_ms`) |
| `set_scene_item_transform(scene, id, &patch)` | action, default 205 | `ferrous_source_update_json(id, {"transform": patch})` |
| `set_item_audio(scene, id, &patch)` | action, default 205 | `ferrous_source_update_json(id, patch)`: `audio_volume`, `audio_muted`, `audio_tracks` |
| `set_item_filters(scene, id, chain, &filters)` | action, default 205 | `ferrous_source_update_json(id, {"video_filters" or "audio_filters": [...]})` (the whole chain) |
| `set_transition(&Transition)` | action, default 205 | `ferrous_transition_set_json` (collection transition) |
| `stop_all_sounds()` | action, default 205 | the soundboard's stop-all (`HotkeyAction::StopAllSounds`) |

The six methods in the last block have defaults, so a host written before them compiles and answers
the original 36 requests unchanged; the new requests that need them answer 205 (`the host doesn't
report ...` / `this host does not support ...`) rather than a made-up value. `Item` also gained
optional detail (`transform`, `source_size`, `audio_volume`, `audio_muted`, `audio_tracks`,
`video_filters`, `audio_filters`): the names of `ferrous_core::SceneItem`'s fields, so the engine's
collection JSON fills them with no mapping. A value of the wrong shape reads as "not reported" and
never makes the scene list fail.

Failures: `HostError { code, message }`; `HostError::new(msg)` is a 205, `with_code` any 101 to 999
(else 205). There is **no** virtual-camera, hotkey or source-list method: `app/remote.rs` handles no
request that needs one (its `GetInputList` is built from `scenes()` + `audio_inputs()`). Adding
`GetVirtualCamStatus` and friends later is one host method and one match arm each.

## Request table

49 types (the egui shell's 36, then 13 added for Stream Deck / Touch Portal), the same list `GetVersion` reports as `availableRequests` (`REQUESTS`). Fields are
`requestData` in, `responseData` out; "none" means success with no `responseData`. Errors: **300**
missing field *or wrong type* (the egui adapter does not distinguish), **400** invalid field, **500**
output already running, **501** not running, **506** studio mode off, **600** not found, **204** unknown
type, **205** host failure.

| Request | Host calls | Request fields | Response fields | Errors |
|---|---|---|---|---|
| `GetVersion` | `app_version` | | `obsVersion` "30.2.0", `obsWebSocketVersion` "5.5.0", `rpcVersion` 1, `availableRequests`, `supportedImageFormats` [], `platform`, `platformDescription` | |
| `GetStats` | `stats`, `outputs` | | `activeFps`, `averageFrameRenderTime`, `renderSkippedFrames`, `renderTotalFrames` 0, `outputSkippedFrames`, `outputTotalFrames`, `cpuUsage` 0.0, `memoryUsage` 0.0, `availableDiskSpace` 0.0, `webSocketSessionIncomingMessages` 0, `webSocketSessionOutgoingMessages` 0 | |
| `GetSceneList` | `scenes`, `program_scene`, `studio` | | `currentProgramSceneName`, `currentPreviewSceneName` + `currentPreviewSceneIndex` (both null unless studio mode has a preview scene), `scenes[]` {`sceneName`, `sceneIndex`, `sceneUuid`} bottom-to-top | |
| `GetCurrentProgramScene` | `program_scene`, `scenes`, `studio` | | `sceneName`, `currentProgramSceneName`, plus `currentPreviewSceneName` and `currentPreviewSceneIndex` (both null unless studio mode) | 600 |
| `SetCurrentProgramScene` | `scenes`, `set_program_scene` | `sceneName` | none | 300, 600 |
| `GetCurrentPreviewScene` | `studio` | | `sceneName`, `currentPreviewSceneName` | 506 |
| `SetCurrentPreviewScene` | `studio`, `scenes`, `set_preview_scene` | `sceneName` | none | 506, 300, 600 |
| `GetStudioModeEnabled` | `studio` | | `studioModeEnabled` | |
| `SetStudioModeEnabled` | `studio`, `set_studio_mode` | `studioModeEnabled` | none | 300 |
| `TriggerStudioModeTransition` | `studio`, `transition` | | none | 506 |
| `GetSceneItemList` | `scenes` | `sceneName` | `sceneItems[]` {`sceneItemId`, `sceneItemIndex`, `sourceName`, `sceneItemEnabled`, `sceneItemLocked`, `inputKind`, `isGroup` false, `sourceType`} | 300, 600 |
| `GetSceneItemId` | `scenes` | `sceneName`, `sourceName` | `sceneItemId` | 300, 600 |
| `GetSceneItemEnabled` | `scenes` | `sceneName`, `sceneItemId` (u64) | `sceneItemEnabled` | 300, 600 |
| `SetSceneItemEnabled` | `scenes`, `set_scene_item_enabled` | `sceneName`, `sceneItemId`, `sceneItemEnabled` | none | 300, 600 |
| `GetInputList` | `audio_inputs`, `scenes` | | `inputs[]` {`inputName`, `inputKind`, `unversionedInputKind`} | |
| `GetInputSettings` | `scenes` | `inputName` | `inputSettings` (the `SourceConfig` JSON, `{"kind": ...}`), `inputKind` | 300, 600 |
| `SetInputSettings` | `scenes`, `set_input_source` | `inputName`, `inputSettings` | none | 300, 600, 400 |
| `GetInputMute` | `audio_inputs` | `inputName` | `inputMuted` | 300, 600 |
| `SetInputMute` | `audio_inputs`, `set_input_muted` | `inputName`, `inputMuted` | none | 300, 600 |
| `ToggleInputMute` | `audio_inputs`, `set_input_muted` | `inputName` | `inputMuted` (read back after) | 300, 600 |
| `GetInputVolume` | `audio_inputs` | `inputName` | `inputVolumeMul`, `inputVolumeDb` | 300, 600 |
| `SetInputVolume` | `audio_inputs`, `set_input_volume` | `inputName`, `inputVolumeMul` or `inputVolumeDb` | none | 300, 600, 400 |
| `GetRecordStatus` | `outputs` | | `outputActive`, `outputPaused` false, `outputTimecode`, `outputDuration` (ms), `outputBytes` 0 | |
| `StartRecord` | `outputs`, `set_recording(true)` | | none | 500 |
| `StopRecord` | `outputs`, `set_recording(false)` | | `outputPath` (string or null) | 501 |
| `ToggleRecord` | `outputs`, `set_recording` | | `outputActive` (the new state, predicted) | |
| `GetStreamStatus` | `outputs` | | `outputActive`, `outputReconnecting`, `outputTimecode`, `outputDuration`, `outputSkippedFrames`, `outputTotalFrames`, `outputBytes` 0, `outputCongestion` 0.0 | |
| `StartStream` / `StopStream` / `ToggleStream` | `outputs`, `set_streaming` | | none / none / `outputActive` | 500 / 501 / |
| `GetReplayBufferStatus` | `outputs` | | `outputActive` | |
| `StartReplayBuffer` / `StopReplayBuffer` / `ToggleReplayBuffer` | `outputs`, `set_replay_buffer` | | none / none / `outputActive` | 500 / 501 / |
| `SaveReplayBuffer` | `save_replay` | | none | 501 (any host failure) |
| `BroadcastCustomEvent` | `broadcast_custom_event` | `eventData` | none | host error |
| `GetSceneItemTransform` | `scenes` | `sceneName`, `sceneItemId` | `sceneItemTransform` {`positionX`, `positionY`, `rotation`, `scaleX`, `scaleY`, `cropLeft`, `cropTop`, `cropRight`, `cropBottom`, `sourceWidth`, `sourceHeight`, `width`, `height`, `alignment` 5, `boundsType` `OBS_BOUNDS_NONE`, `boundsAlignment` 0, `boundsWidth` 1.0, `boundsHeight` 1.0} | 300, 600, 205 (host reports no transforms) |
| `SetSceneItemTransform` | `scenes`, `set_scene_item_transform` | `sceneName`, `sceneItemId`, `sceneItemTransform` (any of the settable fields) | none | 300, 600, 400, 205 |
| `GetSceneTransitionList` | `current_transition` | | `currentSceneTransitionName`, `...Uuid`, `...Kind`, `transitions[]` {`transitionName`, `transitionUuid`, `transitionKind`, `transitionFixed`, `transitionConfigurable`} | 205 |
| `GetCurrentSceneTransition` | `current_transition` | | `transitionName`, `transitionUuid`, `transitionKind`, `transitionFixed`, `transitionConfigurable`, `transitionDuration` (null for a cut), `transitionSettings` | 205 |
| `SetCurrentSceneTransition` | `current_transition`, `set_transition` | `transitionName` | none | 300, 600, 205 |
| `SetCurrentSceneTransitionDuration` | `current_transition`, `set_transition` | `transitionDuration` (ms, 50 to 20000) | none | 300, 400, 205 |
| `GetInputAudioTracks` | `scenes` | `inputName` | `inputAudioTracks` {"1".."6": bool} | 300, 600 |
| `SetInputAudioTracks` | `scenes`, `set_item_audio` | `inputName`, `inputAudioTracks` (any subset of "1".."6") | none | 300, 600, 400, 205 |
| `GetSourceFilterList` | `scenes` | `sourceName` | `filters[]` {`filterEnabled`, `filterIndex`, `filterKind`, `filterName`, `filterSettings`} | 300, 600 |
| `SetSourceFilterEnabled` | `scenes`, `set_item_filters` | `sourceName`, `filterName`, `filterEnabled` | none | 300, 600, 205 |
| `SetSourceFilterSettings` | `scenes`, `set_item_filters` | `sourceName`, `filterName`, `filterSettings` (`overlay` true or absent) | none | 300, 600, 400, 205 |
| `GetHotkeyList` | none | | `hotkeys[]` (names) | |
| `TriggerHotkeyByName` | the request the hotkey equals, or `stop_all_sounds` | `hotkeyName` | none | 300, 600, and the request's own (500, 501, 506, 205) |

`GetSceneItemList` gained `sceneItemTransform` (the same object) on each item **when the host reports
transforms**; without it the field is absent, never zeros. `GetInputMute`, `SetInputMute`,
`ToggleInputMute`, `GetInputVolume` and `SetInputVolume` look up a mixer channel first (unchanged),
then the first scene item of that name **whose host reported its audio block** (`audio_volume`,
`audio_muted`): `SetInputVolume` clamps that one to 0 to 2 and succeeds, as the engine does for
channels. An item the host reported no audio for is still a 600, as before. Lookups by source name
(`SetInputSettings`, the filter requests, audio tracks) take the first item of that name, scenes in
order.

### Host-op contract for the added requests

The dispatcher validates before it calls the host, so a host sees only well-formed arguments and
returns only `HostError`s that mean "I could not do it" (always **205** through the C callback: a
negative return has no way to pick a code). The error codes a **client** sees are the dispatcher's.

| Host op (JSON, `JsonHost`) | Args | Returns | Dispatcher answers before the call | Host failure |
|---|---|---|---|---|
| `current_transition` (read) | | `{kind:{kind,...}, duration_ms}` or null | | read as "not reported" -> 205 |
| `set_scene_item_transform` | `{scene, item_id, transform}`; `transform` any of `x`, `y`, `scale_x`, `scale_y`, `rotation`, `crop` (`[l,t,r,b]`, complete) | null | 300 missing/ill-typed field, 600 scene or item, 400 non-finite, over 1e9, negative or fractional crop, `alignment` != 5, `boundsType` != `OBS_BOUNDS_NONE` | 205 |
| `set_item_audio` | `{scene, item_id, audio}`; `audio` any of `audio_volume` (0 to 2), `audio_muted`, `audio_tracks` (0 to 63) | null | 300, 600, 400 (a track not 1 to 6, a non-bool) | 205 |
| `set_item_filters` | `{scene, item_id, chain: "video"\|"audio", filters:[{enabled, kind, ...}]}`: the **whole** chain | null | 300, 600 source or filter, 400 settings that no longer parse as that kind | 205 |
| `set_transition` | `{transition:{kind:{kind,...}, duration_ms}}` | null | 300, 600 unknown name, 400 duration out of 50 to 20000 or the current transition is a cut | 205 |
| `stop_all_sounds` | | null | 300/600 for `TriggerHotkeyByName` | 205 |

Reads the dispatcher answers from the `scenes` snapshot, with no host op of their own:
`GetSceneItemTransform`, `GetInputAudioTracks`, `GetSourceFilterList`, `GetHotkeyList` (a constant),
and the item branch of the audio reads. `GetSceneTransitionList` and `GetCurrentSceneTransition`
need the one new read, `current_transition`; the transition **catalogue** is
`ferrous_core::TransitionKind::all()` and needs no host.


Anything else (including `Sleep`, which `ferrous-remote` handles inside batches only): **204**
`"<type> isn't supported by Ferrous Studio"`.

Order of checks, as in the egui adapter, and tested: the studio gate (506) comes before any field
check; an input/scene lookup (600) comes before the per-request fields (so a missing input beats a
missing `inputMuted`); a start of a running output or a stop of an idle one is refused (500/501)
before the host is called, so a host only sees sensible actions.

The 506 comment (`STUDIO_OFF`) says what a client should do: there is no preview scene until studio
mode is on, so wait for `StudioModeStateChanged` and retry. The tests pin the three 506s and the
205 for `SetStudioModeEnabled(true)` on purpose, so implementing studio mode has to update them.

`inputKind` strings: `monitor_capture`, `window_capture`, `game_capture`, `image_source`,
`color_source_v3`, `ferrous_test_pattern`, `dshow_input`, `ffmpeg_source`,
`wasapi_process_output_capture`, `text_gdiplus_v3`, `scene`, `source_clone`, `browser_source`,
`ferrous_plugin_source`, `teleport-source`; an OBS plugin source reports its real `type_id`; the two
mixer channels report `wasapi_output_capture` (id `desktop`) and `wasapi_input_capture` (id `mic`).
`sourceType` is `OBS_SOURCE_TYPE_SCENE` for a scene source, else `OBS_SOURCE_TYPE_INPUT`.

### Volume units

`inputVolumeDb = 20·log10(mul)`; a multiplier of 0 (or one the host reports as negative/NaN/infinite)
reports `-100.0` and mul 0. Setting by dB uses `10^(db/20)`, so **-100 dB sets 1e-5, not 0** (as the
egui adapter does). If both fields are sent, `inputVolumeMul` wins; a mistyped Mul falls through to Db.
The dispatcher does not range-check: the egui engine clamps to 0 to 2 (about +6 dB) **silently and the
request succeeds**. The one hardening: a value that is not finite after conversion (`inputVolumeDb`
of `1e308`) is a 400. `ferrous_audio`'s limit is the host's business; a Qt host that wants OBS's
-100..26 dB range should return a `HostError` or clamp itself.

## Answers that are not facts

Where the egui adapter fakes or approximates an answer, this crate reproduces it so that a client
sees the same thing from either shell. The Qt dispatcher should not mistake these for measurements:

| Where | What the answer is |
|---|---|
| `GetStats` | `cpuUsage`, `memoryUsage`, `availableDiskSpace`, `renderTotalFrames` and both WebSocket counters are **constant 0**. Only fps, render time, lagged frames and the output frame counters are real. |
| `GetVersion` | `obsVersion` "30.2.0" and `obsWebSocketVersion` "5.5.0" are constants (compatibility claims, not the app version). |
| `GetRecordStatus`, `GetStreamStatus` | `outputBytes` is constant 0; `outputPaused` constant false; `outputCongestion` constant 0.0; the timecode fraction is always `.000` (whole seconds only). |
| `GetReplayBufferStatus` | only `outputActive`. |
| `Start*`/`Stop*`/`Toggle*` (all three outputs) | The reply means **the request was accepted**, not that the output is running. The egui shell starts on a helper thread (and may open a "Go live" / stream-key / TikTok prompt, or toast "add your stream key" and succeed anyway). `Toggle*`'s `outputActive` is `!state at request time`, a prediction. A start that is already underway is a no-op that still returns success. Clients that care watch `RecordStateChanged` / `StreamStateChanged`. |
| `StopRecord` | `outputPath` is the path read **before** stopping; null when unknown. |
| `SaveReplayBuffer` | Every failure is a 501 "output not running", whatever the real cause (the message is the host's). It returns no `savedReplayPath`. |
| `GetSceneList` | `sceneUuid` is `ferrous-scene-<collection index>`: synthetic and not stable across a reorder or delete. `currentProgramSceneUuid` is not sent. |
| `GetSceneItemList` | `inputKind` of a scene source is `"scene"` (OBS sends null); `sceneItemTransform` only when the host reports it; no blend fields; `isGroup` constant false. |
| `GetInputList` | Not an OBS input list: the two mixer channels, then **every non-scene scene item of every scene**, so one input used in two scenes appears twice. Other mixer channels (per-source audio, application audio) are not listed, though `GetInputMute`/`Volume` accept them by name. |
| `GetInputSettings` / `SetInputSettings` | Settings are Ferrous's `SourceConfig` JSON, not OBS's per-kind settings. Set changes only: Text `text`; Browser `url`, `css`; Media `local_file` (or `input`), `looping`; Image `file`. Keys of the wrong type or unknown keys are ignored with success; every other source kind is a 400. There is no `overlay` flag and no default merging. Lookup is by name across scenes: the first match wins. |
| `SetCurrentProgramScene` | Sets program directly, also in studio mode (no transition animation). `TriggerStudioModeTransition` is a cut. |
| `GetSceneItemTransform` | `alignment` is constant **5** (top-left) and the bounds are constant none (`OBS_BOUNDS_NONE`, alignment 0, size 1.0): Ferrous positions an item by its top-left corner and has no bounding box, so these are what it is, not what was set. `width`/`height` are the cropped, scaled size, and they and `sourceWidth`/`sourceHeight` are **0** until the source has a picture. `cropToBounds` and the other newer OBS fields are not sent. `SetSceneItemTransform` refuses (400) an `alignment` other than 5 and a `boundsType` other than none rather than accept and ignore them, and ignores the read-only fields as OBS does. |
| `GetSceneTransitionList`, `GetCurrentSceneTransition` | The list is Ferrous's own transition catalogue (`Cut`, `Fade`, `Fade to Color`, `Swipe`, `Slide`, `Stinger`, `Track Matte`, `Luma Wipe`), not OBS's configured transitions: one entry per kind, named by its label. `transitionKind` is OBS's id where OBS has one and `ferrous_matte_transition` where it does not. `transitionUuid` is `ferrous-transition-<kind id>`: synthetic. `transitionFixed` is true only for Cut. The answer is the **collection's** transition; a scene's own override (`Scene::transition`) is not reported, though it wins when that scene goes live. `transitionSettings` is the kind's own fields as Ferrous stores them (a swipe's `direction`), not OBS's. |
| `SetCurrentSceneTransition` | Picking a kind gives it that kind's **default parameters** (`TransitionKind::all()`), keeping the current duration. |
| `GetSourceFilterList` and the two setters | Ferrous filters have **no names or ids**. `filterName` is the filter's label (`Chroma Key`, `Gain`), numbered from the second one with the same label (`Gain 2`); names are unique across the item's video chain (first) and audio chain, and **change if the chain is reordered or a filter before them is removed**. `filterKind` is the stored kind id; `filterSettings` is the filter's own fields (Ferrous's, not OBS's). `SetSourceFilterSettings` always overlays (`overlay: false` is a 400) and refuses a result that is no longer a valid filter of its kind. |
| `GetInputAudioTracks` | Only scene items (mixer channels have no track mask the host reports): a name that is only a mixer channel is a 600. |
| `TriggerHotkeyByName` | The six parameterless catalog actions (`toggle_recording`, `toggle_streaming`, `toggle_replay_buffer`, `save_replay`, `transition`, `stop_all_sounds`), **not** OBS's `OBSBasic.*` names. Each does what the equivalent request does, including its guards and its "accepted, not confirmed" start/stop caveat. `switch_scene`, `toggle_source_visibility`, `toggle_mute` and `play_sound` need arguments the OBS request cannot carry and are not offered. `TriggerHotkeyByKeySequence` stays a 204 (it needs the OS hook). |
| `BroadcastCustomEvent` | Emits whatever `eventData` is (null if absent). A host over `ferrous_remote_emit` can only send an object or null of at most 64 KiB and should answer anything else with a 400 `HostError`. |

**Security note** (same as the egui shell): an authenticated client can set a browser source's URL,
a media/image file path, and so on. Nothing here validates a URL scheme or a path. Remote control
already requires a password to listen beyond this PC; keep it so.

## Events

`events::*` build an `Event { event_type, intent, data }` (and `to_json()` for the op-5 `d`). Pass
the three fields to `ferrous_remote_emit(h, event_type, intent, data_json)`; `intent` is always exactly
one `EventSubscription` bit, as that call requires.

| Builder | `eventType` | Intent | `eventData` | egui shell |
|---|---|---|---|---|
| `current_program_scene_changed(name)` | `CurrentProgramSceneChanged` | Scenes 4 | `{sceneName}` | emits |
| `current_preview_scene_changed(name)` | `CurrentPreviewSceneChanged` | Scenes 4 | `{sceneName}` | **new** |
| `record_state_changed(state, path)` | `RecordStateChanged` | Outputs 64 | `{outputActive, outputState, outputPath}` | emits (STARTED/STOPPED) |
| `stream_state_changed(state)` | `StreamStateChanged` | Outputs 64 | `{outputActive, outputState}` | emits (STARTED/STOPPED) |
| `replay_buffer_state_changed(state)` | `ReplayBufferStateChanged` | Outputs 64 | `{outputActive, outputState}` | **new** |
| `replay_buffer_saved(path)` | `ReplayBufferSaved` | Outputs 64 | `{savedReplayPath}` | **new** |
| `virtualcam_state_changed(state)` | `VirtualcamStateChanged` | Outputs 64 | `{outputActive, outputState}` | **new** |
| `input_mute_state_changed(name, muted)` | `InputMuteStateChanged` | Inputs 8 | `{inputName, inputMuted}` | **new** |
| `input_volume_changed(name, mul)` | `InputVolumeChanged` | Inputs 8 | `{inputName, inputVolumeMul, inputVolumeDb}` | **new** |
| `studio_mode_state_changed(on)` | `StudioModeStateChanged` | **Ui 1024** | `{studioModeEnabled}` | emits |
| `current_scene_transition_changed(name)` | `CurrentSceneTransitionChanged` | Transitions 16 | `{transitionName}` | **new** |
| `current_scene_transition_duration_changed(ms)` | `CurrentSceneTransitionDurationChanged` | Transitions 16 | `{transitionDuration}` | **new** |
| `custom_event(&data)` | `CustomEvent` | General 1 | the client's `eventData` | emits |

`outputState` is `OBS_WEBSOCKET_OUTPUT_` + `STARTING`, `STARTED`, `STOPPING`, `STOPPED`,
`RECONNECTING` or `RECONNECTED`; `outputActive` is true for STARTED and RECONNECTED only. The shell
only ever emits STARTED/STOPPED. The "new" events follow the obs-websocket v5 shape but omit
`inputUuid`/`sceneUuid` (Ferrous has none); verify them against a real client before relying on them.

`Tracker` reproduces the egui shell's change detection: call `observe_host(&host)` (or
`observe(Snapshot)`) once per UI tick, emit the returned events. The first observation emits nothing;
order within a tick is program scene, preview scene, record, stream, replay buffer, virtual camera,
studio mode, transition kind, transition duration (`observe_host` reads `Host::current_transition`;
`observe_transition` is the same step on its own, and a host that reports none emits nothing).
A scene item's transform, audio and filters have **no** events: obs-websocket's transform event is
opt-in high-volume, and the Qt shell does not emit `InputMuteStateChanged`/`InputVolumeChanged` or
filter events for changes made through the remote requests (the builders for the first two exist). Events with no state to diff (mute, volume, replay saved, custom) are built at the
moment they happen. Call `reset()` when the server restarts. `Snapshot::preview` is null while studio
mode is off, so `CurrentPreviewSceneChanged` only fires while there is a preview scene and never when
studio mode is turned off (the studio event covers that).

## Wiring the Qt shell

Everything is in Rust except the host, which only the shell can implement. `JsonHost` reduces the
trait to **one callback**, which is the shape a C ABI crate would take:

```c
/* op: see the table below. args_json: a JSON object, or NULL for none. Return a JSON result (reads) or
 * NULL/"null" (actions) and set *err_json to {"code":701,"message":"..."} to fail; strings are freed by
 * the provided free function. Called on the thread that calls dispatch (the GUI thread). */
typedef int (*FerrousHostCall)(void *user, const char *op, const char *args_json,
                               char **result_json, char **err_json);
/* one entry point: request in, FerrousRemote reply JSON out ({"ok":true,"data":...} / {"ok":false,"code","comment"}) */
int ferrous_remote_dispatch(const char *request_json, FerrousHostCall call, void *user, char **reply_json);
```

(`ferrous_remote_dispatch` is the future ~60-line FFI crate: parse `request_json`
(`{"requestType","requestData"}`, as `ferrous_remote_poll_call` returns it), build a
`JsonHost::new(move |op, args| ...)` that calls `call`, run `dispatch`, and serialize the `Reply` as
`ferrous_remote_reply` expects. The events side needs no new ABI: `Tracker`/builders can sit in the
same crate behind one more entry point, or the shell can build the JSON itself from the table above.)

Host ops (`args` → `result`; the serde shape of every type is in `src/host.rs`, and
`json_host_answers_exactly_like_the_direct_host` in `src/tests.rs` is a runnable reference
implementation):

| Op | Args | Result |
|---|---|---|
| `app_version` | | string |
| `stats` | | `{fps, render_ms, lagged_frames}` |
| `scenes` | | `[{name, items:[{id, name, visible, locked, source, ...}]}]` (`source` is the `SourceConfig` JSON; the `ferrous_engine_collection_json` scenes deserialize as is, extra keys ignored). Optional per item, all `ferrous_core::SceneItem` names: `transform`, `audio_volume`, `audio_muted`, `audio_tracks`, `video_filters`, `audio_filters`, plus `source_size` `[w, h]` (the running source's size, if known) |
| `current_transition` | | `{kind:{kind,...}, duration_ms}` (the collection's `transition`) or null |
| `program_scene` | | string or null |
| `studio` | | `{enabled, preview}` |
| `audio_inputs` | | `[{id, name, muted, volume}]` |
| `outputs` | | `{recording:{active, reconnecting, elapsed_ms, frames_skipped, frames_written, path}, streaming:{…}, replay_active, vcam_active}` |
| `set_program_scene` / `set_preview_scene` | `{name}` | |
| `set_studio_mode` | `{enabled}` | |
| `transition`, `save_replay` | | |
| `set_scene_item_enabled` | `{scene, item_id, enabled}` | |
| `set_input_source` | `{input, source}` | |
| `set_input_muted` | `{input, muted}` | |
| `set_input_volume` | `{input, mul}` | |
| `set_recording` / `set_streaming` / `set_replay_buffer` | `{on}` | |
| `broadcast_custom_event` | `{data}` | |
| `set_scene_item_transform` | `{scene, item_id, transform}` | |
| `set_item_audio` | `{scene, item_id, audio}` | |
| `set_item_filters` | `{scene, item_id, chain, filters}` | |
| `set_transition` | `{transition}` | |
| `stop_all_sounds` | | |

Missing keys read as empty (`[]`, null, zeros): a callback that returns garbage makes the request
answer from nothing, not crash.

### Recipe (GUI thread)

```cpp
void Remote::drain() {                                   // woken by ferrous_remote's wake callback
  FerrousRemoteCall calls[16] = {};  uint64_t dropped = 0;  int n;
  while ((n = ferrous_remote_poll_call(h, calls, 16, &dropped)) > 0) {
    for (int i = 0; i < n; ++i) {
      char *reply = nullptr;
      ferrous_remote_dispatch(calls[i].request_json, &Remote::hostCall, this, &reply);
      ferrous_remote_reply(h, calls[i].call_id, reply);  // within the 5 s budget (ferrous-remote-ffi owns it)
      ferrous_remote_string_free(calls[i].request_json);  ferrous_remote_string_free(reply);
    }
  }
}
int Remote::hostCall(void *u, const char *op, const char *args, char **res, char **err) {
  // reads: from the shell's cached collection / mixer / engine status (ferrous_engine_collection_json,
  //   the mixer FFI, ferrous_engine_status ...); actions: the matching ferrous-* FFI call.
  //   set_input_source -> ferrous_source_update_json(engine, id, {"source": ...}) for the first item
  //   with that name. Start/stop: the same code path as the Go Live / Record buttons, reply at once.
}
void Remote::tick() {                                    // once per UI tick
  for (const auto &e : tracker.observe_host(host))
    ferrous_remote_emit(h, e.event_type, e.intent, e.data_json());
}
```

Slow operations (starting a stream) must return as soon as the engine accepted them, as the egui
shell does; the dispatcher blocks on every host call.

## Tests

```
cargo test -p ferrous-remote-dispatch
cargo clippy -p ferrous-remote-dispatch --all-targets -- -D warnings
cargo fmt -p ferrous-remote-dispatch -- --check
```

`src/tests.rs` (45 tests) and `src/tests_requests.rs` (32 tests: every added request, the transition events, the JSON host's op shapes, an older bridge that does not know the new ops) uses a fake host that records every action and emulates the engine's volume
clamp and an asynchronous start. One test per request type asserts the exact `responseData`; error
paths (bad scene, missing input, bad volume types, start when running, stop when idle, studio off,
host failures with in-range and out-of-range codes, long comments, a panicking host, an empty
collection); the order of checks; the 49-name list (the egui shell's 36 first) and "every listed type is
handled / unlisted ones are 204"; 20 odd JSON values against every type plus 20,000 random requests
(no panic, valid code and comment length); dB/multiplier conversion at 0, negative, NaN, infinity,
the smallest positive value and a round trip; every event's exact JSON, its single intent bit and
the intent table; the tracker; `JsonHost` against the direct host (identical replies and host
calls); and a real `ferrous-remote` server with a tungstenite client getting dispatcher replies and
an event on the wire.
