# ferrous-remote-dispatch-ffi

The C ABI between the Qt shell and [`ferrous-remote-dispatch`](../ferrous-remote-dispatch): it
answers one obs-websocket `RemoteCall` at a time and asks the shell for host data through a single
callback. It has no engine, socket or window-system dependency.

| | |
|---|---|
| Library | `ferrous_remote_dispatch_ffi.dll` (+ import lib); also `staticlib` and `rlib` |
| Header | [`include/ferrous_remote_dispatch.h`](include/ferrous_remote_dispatch.h) |
| ABI | `ferrous_remote_dispatch_ffi_abi_version()` = `0x00010000` |

## Calls

```c
typedef struct FerrousRemoteHostCall {
    int32_t (*call)(void *user, const char *op, const char *args_json,
                    char *result_json, uint32_t result_capacity);
    void *user;
} FerrousRemoteHostCall;

int32_t ferrous_remote_dispatch_json(const char *request_json,
                                     const FerrousRemoteHostCall *call,
                                     char **out_reply);
```

`request_json` is exactly what `ferrous_remote_poll_call` produced
(`{ "requestType", "requestData" }`). `out_reply` is
`{ "ok": true, "data": ... }` or `{ "ok": false, "code": 205, "comment": "..." }`, ready for
`ferrous_remote_reply`. Free every returned string with `ferrous_remote_dispatch_string_free`.

## The host callback

The dispatcher calls back for each piece of data or action it needs. `op` is a stable name and
`args_json` is `null` or an object; the shell writes the JSON result into `result_json`
(NUL-terminated) and returns the byte count. A negative return is a failure and the message in the
buffer becomes the reply's `comment` (status 205 unless the op maps to a specific code).

The buffer is **64 KiB**. Results larger than that are an error, not a truncated list.

| op | args | result |
|---|---|---|
| `app_version` | null | version string |
| `stats` | null | `{fps, render_ms, lagged_frames}` |
| `scenes` | null | `[{name, items:[{id, name, visible, locked, source, ...}]}]`; items may also carry `transform`, `audio_volume`, `audio_muted`, `audio_tracks`, `video_filters`, `audio_filters`, `source_size` |
| `program_scene` | null | scene name or null |
| `studio` | null | `{enabled, preview}` |
| `audio_inputs` | null | `[{id, name, muted, volume}]` |
| `outputs` | null | `{recording, streaming, replay_active, vcam_active}` |
| `current_transition` | null | `{kind:{kind,...}, duration_ms}` or null (not reported) |
| `set_program_scene`, `set_preview_scene` | `{name}` | null |
| `set_studio_mode` | `{enabled}` | null |
| `transition`, `save_replay`, `stop_all_sounds` | null | null |
| `set_scene_item_enabled` | `{scene, item_id, enabled}` | null |
| `set_input_source` | `{input, source}` | null |
| `set_input_muted` | `{input, muted}` | null |
| `set_input_volume` | `{input, mul}` | null |
| `set_recording`, `set_streaming`, `set_replay_buffer` | `{on}` | null |
| `set_scene_item_transform` | `{scene, item_id, transform}` | null |
| `set_item_audio` | `{scene, item_id, audio}` | null |
| `set_item_filters` | `{scene, item_id, chain, filters}` | null |
| `set_transition` | `{transition}` | null |
| `broadcast_custom_event` | `{data}` | null |

An op a bridge does not know should fail with an error message (the dispatcher turns it into a 205);
the reads then count as "not reported". Args and shapes are authoritative in
`ferrous-remote-dispatch/src/json_host.rs`; the table that used to be here had drifted from it.

The exact field names, status codes and the list of answers that are constants rather than
measurements are in the dispatcher's README. Do not present those constants as measurements in the
UI.

## Change tracking

```c
FerrousRemoteTracker *ferrous_remote_tracker_new(void);
int32_t ferrous_remote_tracker_poll(FerrousRemoteTracker *tracker,
                                    const FerrousRemoteHostCall *call,
                                    char **out_events);
void ferrous_remote_tracker_reset(FerrousRemoteTracker *tracker);
void ferrous_remote_tracker_free(FerrousRemoteTracker *tracker);
```

`out_events` is `{ "events": [ { "eventType", "eventIntent", "eventData" } ] }`. Call `poll` once
per UI tick; the first poll after `new`/`reset` returns an empty list (no baseline). Emit each entry
through `ferrous_remote_emit(handle, eventType, eventIntent, eventData)`.

## Threading

Everything runs on the calling thread, synchronously. Calls are cheap (JSON in, JSON out) and safe
on the GUI thread, but the host callback must not call back into this library. The 5 s reply budget
belongs to `ferrous-remote-ffi`; this crate only shapes the answer.

## Qt recipe

```cpp
// On the poll timer, after ferrous_remote_poll_call returns a call:
char *reply = nullptr;
if (ferrous_remote_dispatch_json(call.requestJson, &m_hostCall, &reply) == FERROUS_DISPATCH_OK) {
    ferrous_remote_reply(handle, call.id, reply);   // JSON exactly as produced
    ferrous_remote_dispatch_string_free(reply);
}
// Same tick: events from state the shell changed itself
char *events = nullptr;
if (ferrous_remote_tracker_poll(tracker, &m_hostCall, &events) == FERROUS_DISPATCH_OK) {
    auto doc = QJsonDocument::fromJson(QByteArray(events));
    for (const auto &e : doc.object()["events"].toArray()) {
        ferrous_remote_emit(handle, utf8(e["eventType"]), e["eventIntent"].toInteger(),
                            utf8(e["eventData"]));
    }
    ferrous_remote_dispatch_string_free(events);
}
```

The host callback implementation reads the engine's collection/mixer/status FFI and performs
actions through the same FFI. It must answer immediately (start/stop reply "accepted", like the Go
Live and Record buttons) and let the tracker report the state change.

## Packaging

`tools/package-qt.ps1` stages FFI DLLs next to `ferrous_qt.exe`; this one needs the same two lines
beside the existing `ferrous_config_ffi.dll` ones once the shell links it:

```powershell
$dispatchFfiDll = Join-Path $RepoRoot 'target\release\ferrous_remote_dispatch_ffi.dll'
Assert-PathExists $dispatchFfiDll 'ferrous_remote_dispatch_ffi.dll (run cargo build --release -p ferrous-remote-dispatch-ffi)'
Copy-Item -LiteralPath $dispatchFfiDll -Destination (Join-Path $Staging 'ferrous_remote_dispatch_ffi.dll') -Force
```

## Regenerating the header

```powershell
cd crates/ferrous-remote-dispatch-ffi
cbindgen --config cbindgen.toml --crate ferrous-remote-dispatch-ffi --output include/ferrous_remote_dispatch.h
```

The header compiles as MSVC C11 and C++17 via `tests/header/check.bat`.
