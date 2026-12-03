# ferrous-ffi

The C ABI between the Qt shell and the Rust engine (`docs/QT-ENGINE-ABI.md`).
The header is [`include/ferrous.h`](include/ferrous.h); the DLL is `ferrous_ffi.dll`.

This crate owns no UI and no configuration files. It wraps `ferrous_engine::Engine` in an opaque
handle and crosses the boundary with:

- whole `ferrous_core::Settings` and `ferrous_core::SceneCollection` values as UTF-8 JSON;
- `#[repr(C)]` POD structs for events, preview config and error codes;
- `int32_t` result codes (`FERROUS_OK` or a negative `FERROUS_E_*`);
- every entry point wrapped in `catch_unwind`, so a Rust panic becomes `FERROUS_E_PANIC` and a
  log line instead of unwinding into C++.

## Build

From the repository root:

```powershell
cargo build -p ferrous-ffi --release
```

Outputs (MSVC, `x86_64-pc-windows-msvc`):

| File | Purpose |
|---|---|
| `target/release/ferrous_ffi.dll` | The DLL to load/copy next to the Qt executable |
| `target/release/ferrous_ffi.dll.lib` | Import library for link-time loading |
| `target/release/ferrous_ffi.lib` | Static library (`staticlib` crate type) |
| `target/release/libferrous_ffi.rlib` | Rust library for tests |

`.cargo/config.toml` builds with `-C target-feature=+crt-static`: the DLL carries its C runtime
and needs no Visual C++ Redistributable. Never share allocations across the boundary (see
[Ownership](#ownership)); the C and Rust CRTs are separate.

## Regenerate the header

`cbindgen` 0.29 generated the committed header; it is checked in so the shell builds without a
Rust toolchain.

```powershell
# once, if cbindgen is not on PATH:
cargo install cbindgen --locked

cd crates/ferrous-ffi
cbindgen --config cbindgen.toml --crate ferrous-ffi --output include/ferrous.h
```

The header is plain C with `extern "C"` guards and compiles as both MSVC C and C++ (`cl /c /W4
/WX`, with `/EHsc` for C++).

## First call sequence (C++)

```cpp
#include "ferrous.h"

if (ferrous_abi_version() != FERROUS_ABI_VERSION) {
    // wrong DLL; refuse to continue
}

// Blocking create, or the non-blocking form:
FerrousEngine* engine = ferrous_engine_create();       // blocks ~1 s
// FerrousEngine* engine = ferrous_engine_start_async(); // returns at once
if (!engine) {
    char message[512];
    ferrous_last_error(message, sizeof message);
    // report, then give up
}

// With start_async, wait for completion on the event timer:
//   FERROUS_EV_ENGINE_STARTED -> ready
//   FERROUS_EV_ENGINE_START_FAILED -> read the payload / ferrous_engine_last_error

// Push the profile/collection the shell loaded from %APPDATA%\Ferrous Studio:
ferrous_engine_apply_settings_async(engine, settings_json_utf8); // or the blocking form
ferrous_engine_set_collection(engine, collection_json_utf8);
// In the 60 Hz QTimer:
FerrousEvent event;
while (ferrous_engine_poll_event(engine, &event) == 1) {
    // use event.kind / event.code / event.payload_json
    ferrous_string_free(event.payload_json); // if non-null
}

// Before unloading the DLL:
ferrous_engine_destroy(engine);
```

`ferrous_engine_create` and `ferrous_engine_start_async` both begin with `Settings::default()`
and `SceneCollection::default()`. The shell loads `profiles/*.json` and `collections/*.json`
itself and pushes them through the JSON calls above (Phase 2 adds profile/library entry points).

## Async lifecycle and settings

The blocking work stays on a worker thread owned by the handle, so the Qt GUI thread never waits
for the ~1 s engine start or a video/audio pipeline restart.

| Call | Blocks? | Completion |
|---|---|---|
| `ferrous_engine_create` | yes (~1 s) | returns the ready handle |
| `ferrous_engine_start_async` | no | `FERROUS_EV_ENGINE_STARTED` or `FERROUS_EV_ENGINE_START_FAILED` |
| `ferrous_engine_apply_settings` | yes (pipeline restart) | return code |
| `ferrous_engine_apply_settings_async` | no (JSON parse only) | `FERROUS_EV_SETTINGS_APPLIED` or `FERROUS_EV_SETTINGS_FAILED` |

- `ferrous_engine_start_async` returns a handle immediately. Until the start event arrives,
  calls that need the engine return `FERROUS_E_AGAIN`; status JSON reports
  `"state":"starting"`. A failed start is sticky: those calls return `FERROUS_E_NOT_RUNNING`.
  If a synchronous command holds the engine lock, status reports `"state":"busy"` instead of
  waiting.
- `ferrous_engine_apply_settings_async` parses and validates JSON on the caller's thread, then
  queues the parsed `Settings`. Success means **queued**, not applied. Jobs run in submission
  order after any pending start.
- The handle accepts at most 16 pending async jobs. A full queue returns `FERROUS_E_BUSY`
  without blocking; retry after the next completion event.
- While the worker applies settings it moves the engine to an internal `applying` state, so
  `ferrous_engine_poll_event` and `ferrous_engine_status_json` stay non-blocking. Calls that
  need the engine itself (`settings_json`, `renderer`, `set_collection`, and the
  scene/source mutations) return `FERROUS_E_BUSY` until the settings event arrives (and also
  while a synchronous command holds the engine).
- `ferrous_engine_destroy` stops the worker's queue and joins the worker before freeing the
  handle, so it waits for an in-flight start/apply (about a second). Do not destroy the handle
  concurrently with another call.

Synchronous `ferrous_engine_create` / `ferrous_engine_apply_settings` keep their Phase 1
behaviour and are still available for callers that already use a worker thread.

## Scenes and sources

The handle keeps the authoritative `ferrous_core::SceneCollection` loaded by
`ferrous_engine_set_collection`. The per-scene and per-source calls edit that copy and publish
the result through the same `Engine::set_scenes` path; there is no second, partial update path
inside the engine.

| Call | Purpose |
|---|---|
| `ferrous_scene_add(handle, name, &index)` | Append a scene, returning its index. |
| `ferrous_scene_remove(handle, index)` | Remove a scene, keeping at least one. |
| `ferrous_scene_rename(handle, index, name)` | Rename a scene. |
| `ferrous_scene_move(handle, from, to)` | Move a scene to a final index. |
| `ferrous_scene_set_current(handle, index)` | Make a scene the program/live scene. |
| `ferrous_engine_scene_count(handle)` | Read the scene count. |
| `ferrous_engine_collection_json(handle, &json)` | Read the whole collection as JSON. |
| `ferrous_source_add_json(handle, scene, item_json, &id)` | Add a source, returning its stable id. |
| `ferrous_source_update_json(handle, id, item_json)` | Update name/config/visibility/transform. |
| `ferrous_source_remove(handle, id)` | Remove a source and its vertical placement. |
| `ferrous_source_move(handle, id, scene, index)` | Move/reorder by stable id. |
| `ferrous_source_set_visible(handle, id, visible)` | Show or hide a source. |
| `ferrous_source_info(handle, id, &w, &h, &error)` | Read native size and last source error. |

**Ids and indices.** Scene indices are positions in `SceneCollection::scenes` and change when a
scene is moved or removed. Source ids are the model's stable `u64` `SceneItem::id` values: adding
allocates a fresh id, and rename/config/visibility/transform/move/remove-by-id never change it.
Indices and ids are validated before any mutation. Out-of-range indices, unknown ids, malformed
JSON, a missing `source` object, an invalid opacity (outside `0.0..=1.0`) or a non-finite
transform number return `FERROUS_E_INVALID` with a precise message, and change nothing.

**`item_json`.** `ferrous_source_add_json` requires `source`; `name`, `visible`, `locked`,
`keep_running` and `transform` are optional (name defaults to the source kind's label, visible to
true, transform to identity). `ferrous_source_update_json` only changes the fields present, and
its `transform` is itself a patch, so `{"transform":{"crop":[1,2,3,4]}}` or
`{"transform":{"opacity":0.5}}` updates one field without resending the rest. `source` is a whole
`SourceConfig`, covering every serde variant (display, window, game, image, colour, text, scene,
clone, browser, link, plugin, media, application audio, …).

**Synchronous publication.** Every mutation is synchronous: on `FERROUS_OK` the FFI's
authoritative collection *and* the engine's `Arc<SceneCollection>` already hold the new value.
Pixels are still produced asynchronously; the render thread sees the new collection on its next
frame. Calls return `FERROUS_E_AGAIN` while an async start is still in flight,
`FERROUS_E_BUSY` while a synchronous settings apply (or another long synchronous command) owns
the engine, and `FERROUS_E_NOT_RUNNING` after a failed start. A mutation waits briefly (50 ms)
for short lock holders such as `ferrous_engine_poll_event`/status polling, so a 60 Hz GUI timer
does not cause spurious busy errors.

`ferrous_scene_save` remains unsupported: the FFI does not know the shell's active collection
path. Write the string from `ferrous_engine_collection_json` atomically (and keep a backup) in
the shell, where `collections/*.json` and `active.json` already live.

## Ownership

| Value | Owner | Rule |
|---|---|---|
| `FerrousEngine*` | caller (C++) | Created by `ferrous_engine_create` or `ferrous_engine_start_async`; destroyed exactly once by `ferrous_engine_destroy`. Null is a no-op. The pointer is invalid afterwards. |
| `char*` returned by the ABI | Rust | Free with `ferrous_string_free`, exactly once. Never `free()` it in C/C++; never free it in Rust twice. |
| `ferrous_version_string()` | process (`'static`) | Do **not** free. Valid for the lifetime of the DLL. |
| `const char*` arguments | caller | Borrowed for the call only; Rust never keeps the pointer. Must be NUL-terminated UTF-8. The async settings call copies the parsed value before returning. |
| `FerrousEvent` | caller (by value) | Its `payload_json` (when non-null) is a separate Rust-owned string; free it with `ferrous_string_free` before the next poll overwrites it. |
| `uint8_t* dst` (preview) | caller | Rust only writes into the caller's buffer; no allocation crosses the boundary. |

`ferrous_engine_destroy` joins the worker and render threads and finalises recordings. Never call
`FreeLibrary` while an engine (or its threads) may still be alive: destroy first. The engine also
must not be destroyed concurrently with another call on the same handle.

## Events

`ferrous_engine_poll_event` drains `Engine::drain_events()` into a bounded queue inside the
handle and returns one event per call: `1` = event written, `0` = empty, `-1` = invalid
argument. It never blocks and is meant for a 60 Hz `QTimer` on the GUI thread.

`FerrousEvent.kind` is stable; new values are appended:

| Code | Value | Meaning | `payload_json` `kind` | `code` |
|---|---|---|---|---|
| `FERROUS_EV_INFO` | 0 | Engine informational message | `"info"` | `0` |
| `FERROUS_EV_ERROR` | 1 | Engine error | `"error"` | `FERROUS_E_ENGINE` |
| `FERROUS_EV_OUTPUT_STARTED` | 2 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_OUTPUT_STOPPED` | 3 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_SOURCE_ERROR` | 4 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_PREVIEW_READY` | 5 | Reserved (A0 pulls preview instead) | - | - |
| `FERROUS_EV_DEVICE_LOST` | 6 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_ENGINE_STARTED` | 7 | Async start finished | `"engine_started"` | `0` |
| `FERROUS_EV_ENGINE_START_FAILED` | 8 | Async start failed | `"engine_start_failed"` | `FERROUS_E_ENGINE` |
| `FERROUS_EV_SETTINGS_APPLIED` | 9 | Async settings applied | `"settings_applied"` | `0` |
| `FERROUS_EV_SETTINGS_FAILED` | 10 | Async settings failed | `"settings_failed"` | `FERROUS_E_ENGINE`, `FERROUS_E_AGAIN`, `FERROUS_E_NOT_RUNNING` or `FERROUS_E_PANIC` |
| `FERROUS_EV_EVENTS_DROPPED` | 11 | FFI event queue overflowed | `"events_dropped"` | `0` |

Engine events carry `{"kind":"info"|"error","message":"..."}`. Async completion events and the
overflow warning carry no message unless something failed; failure payloads include `message`.

**Overflow.** The FFI queue holds 1024 events. When a newly drained event does not fit, the
*oldest* queued event is discarded and a counter is incremented. The next poll returns one
coalesced `FERROUS_EV_EVENTS_DROPPED` event with `{"kind":"events_dropped","dropped":N}` before
the remaining events, so overflow is never silent. The newest events are kept. If the queue
stays overrun, warnings and real events alternate so repeated warnings cannot starve the
consumer.

The engine also has its own bounded (1024) queue; if the shell stops polling entirely, the
engine drops new events before the FFI can see them. Poll continuously to keep both queues
short.

`EngineEvent` currently has only `Info` and `Error`; every engine event kind therefore has a
mapping. Codes 2-6 are reserved for future engine-side kinds.

## Error handling

Every fallible call returns a `FerrousCode`. `FERROUS_OK` is 0; errors are negative:

| Code | Meaning |
|---|---|
| `FERROUS_E_INVALID` (-1) | Null pointer, malformed UTF-8, bad JSON, unknown scene index/source id, value out of range. Nothing changed. |
| `FERROUS_E_NOT_RUNNING` (-2) | The engine failed to start, or has been destroyed. |
| `FERROUS_E_BUSY` (-3) | The worker is applying settings, a synchronous command holds the engine, or the async job queue is full. Retry after the next event. |
| `FERROUS_E_ENGINE` (-4) | The engine failed; see the message. |
| `FERROUS_E_PANIC` (-5) | A Rust panic was caught; the call had no effect. |
| `FERROUS_E_UNSUPPORTED` (-6) | Not implemented in this ABI slice (outputs, preview, `ferrous_scene_save`). |
| `FERROUS_E_TIMEOUT` (-7) | Reserved. |
| `FERROUS_E_AGAIN` (-8) | No data ready yet, or the async start is still in progress. Retry after the start event. |

Messages are available two ways:

- `ferrous_engine_last_error(engine, &out)` — the most recent error recorded on that handle
  (Rust-owned string, free it). It is sticky: successful calls do not clear it.
- `ferrous_last_error(buf, cap)` — the calling thread's last error, copied into a caller buffer;
  returns the byte count, 0 when there is none. The message is cleared at the start of each
  call, so read it on the same thread immediately after a failure.

## Threading

- The handle is thread-safe; commands are serialised internally.
- Cheap calls (JSON getters, scene/source queries and mutations, `ferrous_engine_scene_count`,
  status, event poll, preview pull) may run on the Qt GUI thread.
- Scene/source mutations are synchronous but cheap: they clone the collection once and publish
  it to the engine before returning. They may be called while a poller runs on another thread;
  short lock contention is absorbed, and a long synchronous settings apply returns
  `FERROUS_E_BUSY` instead of blocking the GUI.
- Blocking calls (`ferrous_engine_create`, synchronous `ferrous_engine_apply_settings`, and in
  Phase 2 output starts) belong on a worker thread. The `*_async` forms do that work internally.
- `ferrous_engine_poll_event` drains and pops one event; call it from one timer/thread. It never
  blocks on engine work, including while the worker applies settings.
- `ferrous_preview_copy_rgba` may be polled on the render/GUI thread; it never blocks.

## What is live in this slice

Implemented against the real `ferrous_engine::Engine`:

- ABI/version strings (`ferrous_abi_version`, `ferrous_version_string`);
- `ferrous_engine_create` / `ferrous_engine_start_async` / `ferrous_engine_destroy`;
- `ferrous_engine_apply_settings` and `ferrous_engine_apply_settings_async`;
- `ferrous_engine_set_collection` (validates scenes and source ids, clamps `current`, pushes
  `Engine::set_scenes`);
- scene CRUD (`ferrous_scene_add`, `_remove`, `_rename`, `_move`, `_set_current`) with the
  current scene preserved by identity;
- source CRUD (`ferrous_source_add_json`, `_update_json`, `_remove`, `_move`, `_set_visible`,
  `_info`) with model-stable `u64` ids, partial transform/crop/opacity updates, and the same
  synchronous `set_scenes` publication;
- `ferrous_engine_settings_json`, `ferrous_engine_collection_json`,
  `ferrous_engine_scene_count`, `ferrous_engine_status_json` (includes `state`/`ready`),
  `ferrous_engine_renderer`;
- `ferrous_engine_poll_event` with the real bounded event queue and stable event codes;
- error plumbing (`ferrous_engine_last_error`, `ferrous_last_error`, `ferrous_string_free`).

Clearly marked TODO stubs (declared with their final signatures):

- `ferrous_scene_save` returns `FERROUS_E_UNSUPPORTED`: the FFI has no active collection path;
  write `ferrous_engine_collection_json` in the shell instead;
- outputs (`ferrous_record_*`, `ferrous_stream_*`, `ferrous_replay_*`, `ferrous_vcam_*`,
  `ferrous_outputs_get_json`) return `FERROUS_E_UNSUPPORTED`;
- preview (`ferrous_preview_set_config` and the attach/resize/visible controls) return
  `FERROUS_E_UNSUPPORTED`; `ferrous_preview_copy_rgba` returns `FERROUS_E_AGAIN` because the
  shell polls it every frame.

No audio, callback, shared-texture or log bridge entry points are exposed yet.

## Tests

```powershell
cargo test -p ferrous-ffi
cargo clippy -p ferrous-ffi --all-targets -- -D warnings
cargo fmt -p ferrous-ffi --check
```

Unit tests cover event mapping, queue ordering and overflow accounting. Integration tests cover
null/error paths, the sync lifecycle, async start + settings completion events, scene CRUD and
active-scene preservation, source config/id round-trips (colour, test pattern, display capture,
application audio), collection JSON round-trip/validation, and concurrent polling during
mutations. Tests that start a real engine (render, audio and Link threads) are serialised so they
do not stack; expect them to take a few seconds each. They use in-memory defaults and do not read
or write `%APPDATA%\Ferrous Studio`.
