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
| `ferrous_scene_rename(handle, index, name)` | Rename a scene, retargeting every nested-scene reference; a name another scene uses is refused. |
| `ferrous_scene_move(handle, from, to)` | Move a scene to a final index. |
| `ferrous_scene_set_current(handle, index)` | Make a scene the program/live scene. |
| `ferrous_engine_scene_count(handle)` | Read the scene count. |
| `ferrous_engine_collection_json(handle, &json)` | Read the whole collection as JSON. |
| `ferrous_source_add_json(handle, scene, item_json, &id)` | Add a source, returning its stable id. |
| `ferrous_source_update_json(handle, id, item_json)` | Update name/config/visibility/transform/filters. |
| `ferrous_source_remove(handle, id)` | Remove a source and its vertical placement. A clone of it keeps the id and draws nothing. |
| `ferrous_source_move(handle, id, scene, index)` | Move/reorder by stable id. |
| `ferrous_source_set_visible(handle, id, visible)` | Show or hide a source. |
| `ferrous_source_set_parent(handle, id, parent_id, keep_visual)` | Move a source into the group `parent_id`, or to the top level with `0`. `keep_visual=1` rewrites its placement so it stays where it appears on screen. |
| `ferrous_source_info(handle, id, &w, &h, &error)` | Read native size and last source error. |
| `ferrous_source_retry(handle, id)` | Ask a failed plugin host to restart; `FERROUS_OK` for any known id (a healthy source ignores it). |

**Ids and indices.** Scene indices are positions in `SceneCollection::scenes` and change when a
scene is moved or removed. Source ids are the model's stable `u64` `SceneItem::id` values: adding
allocates a fresh id, and rename/config/visibility/transform/move/remove-by-id never change it.
Indices and ids are validated before any mutation. Out-of-range indices, unknown ids, malformed
JSON, a missing `source` object, an invalid opacity (outside `0.0..=1.0`) or a non-finite
transform number return `FERROUS_E_INVALID` with a precise message, and change nothing.

**Groups.** A group is an ordinary item whose `source` is `{"kind":"group"}`; membership is the
member's `parent` field (the id of a group in the same scene, absent or `null` at the top level),
and the item list order is the draw order inside the group. `ferrous_source_add_json` accepts
`"parent"` and `"collapsed"`; `ferrous_source_update_json` accepts them as a patch (the parent
through the same rules as `ferrous_source_set_parent`, without re-basing the placement). Every
edit is validated centrally after it is applied and rolled back on failure, so a rejected tree is
never published: a `parent` that is not a group of the same scene, a group inside itself or one of
its own members, a chain deeper than 16, a clone of a group, and the v1 group restrictions (a
group is position plus **uniform** scale only — no crop, rotation, opacity, blend, filters, or
audio beyond `audio_volume`/`audio_muted`) all return `FERROUS_E_INVALID` with a path-named message
through `ferrous_engine_last_error`. Group visibility, fader and mute multiply down to the members.
Removing a group removes its members and their vertical placements. `schema_version` is `2` while
any scene has a group and is written only then, so a document without groups is byte-identical to
a v1 save; a document whose `schema_version` is newer than `2` is refused by name instead of being
part-loaded, and a v1 build fails the whole collection on `"kind":"group"` (no partial load).

**`item_json`.** `ferrous_source_add_json` requires `source`; `name`, `visible`, `locked`,
`keep_running`, `video_filters`, `audio_filters` and `transform` are optional (name defaults to the
source kind's label, visible to true, transform to identity). `ferrous_source_update_json` only
changes the fields present, and its `transform` is itself a patch, so `{"transform":{"crop":[1,2,3,4]}}`
or `{"transform":{"opacity":0.5}}` updates one field without resending the rest. `source` is a whole
`SourceConfig`, covering every serde variant (display, window, game, image, colour, text, scene,
clone, browser, link, plugin, media, application audio, …).

**Filter chains.** `video_filters` and `audio_filters` carry the `SceneItem`'s filter chains in the
same JSON `ferrous_engine_collection_json` returns, so the Qt Filters panel can round-trip an item:
`{"video_filters":[{"kind":"chroma_key","enabled":true,"key_rgb":[0,255,0],"similarity":400,
"smoothness":80,"spill":100}],"audio_filters":[{"kind":"gain","enabled":true,"db":-3.0}]}`. A key
that is present replaces the whole chain (no item-by-item merge) and `[]` clears it; a key that is
omitted leaves the stored chain untouched. Each entry needs `kind` and `enabled` (`Filter<T>` has no
serde default for `enabled`) plus that variant's settings, exactly as the filter service emits them.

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

## Capture probe and the source catalog

Four JSON calls let a shell populate an editor from the machine instead of a hard-coded list.
They read no engine state; the handle is validated only, so they work while the engine is still
starting. Monitor/window/camera enumeration touches Win32 (cameras start Media Foundation), so
call them from a worker thread, not the GUI thread.

| Call | JSON | Notes |
|---|---|---|
| `ferrous_capture_monitors_json(handle, &out)` | `{"monitors":[…],"count":N}` | One entry per display: `index` (the `monitor_index` value), stable `id`/`device_name`, `friendly_name`, `x`/`y`/`width`/`height`, `dpi`/`scale`, `primary`, `refresh_hz`, and a ready `source`. |
| `ferrous_capture_windows_json(handle, &out)` | `{"windows":[…],"count":N,"limit":400,"truncated":bool}` | Capturable top-level windows only (visible, titled, not tool/child/cloaked/minimized/zero-area), z-order, capped at 400. Each has `hwnd` (hex string), `title`, `class`, `process_id`, `process_name`, `capturable`, rect and a `window_capture` `source`. |
| `ferrous_capture_cameras_json(handle, &out)` | `{"cameras":[…],"count":N,"limit":64,"truncated":bool}` | Media Foundation video devices; `id` is the friendly name `VideoDevice.device` expects. May legitimately be empty. |
| `ferrous_source_kinds_json(handle, &out)` | `{"kinds":[…],"count":N}` | Every `SourceConfig` variant the engine can create on this platform, with `label`, a complete `default` config and `fields`. |

Samples (truncated):

```json
{"monitors":[{"index":0,"id":"\\\\.\\DISPLAY1","device_name":"\\\\.\\DISPLAY1",
  "friendly_name":"DELL U2720Q","x":0,"y":0,"width":3840,"height":2160,"dpi":144,
  "scale":1.5,"primary":true,"refresh_hz":60,
  "source":{"kind":"display_capture","monitor_index":0,"capture_cursor":true,"max_fps":0}}],
 "count":1}
```

```json
{"windows":[{"hwnd":"0x1A2B3C","title":"Notepad","class":"Notepad","process_id":4242,
  "process_name":"notepad.exe","capturable":true,"x":80,"y":60,"width":800,"height":600,
  "source":{"kind":"window_capture","title_contains":"Notepad","capture_cursor":true,
  "max_fps":0}}],"count":1,"limit":400,"truncated":false}
```

```json
{"kinds":[{"kind":"display_capture","label":"Display Capture",
  "default":{"kind":"display_capture","monitor_index":0,"capture_cursor":true,"max_fps":0},
  "engine_owned":false,
  "fields":[
    {"name":"monitor_index","label":"Monitor","type":"choice","source":"monitors","default":0},
    {"name":"capture_cursor","label":"Capture cursor","type":"bool","default":true},
    {"name":"max_fps","label":"Max FPS","type":"int","min":0,"max":240,"step":1,
     "default":0,"note":"0 = automatic"}]}],"count":17}
```

`fields[].type` is `string`, `text`, `path`, `bool`, `int`, `float`, `color`, `choice`, `size`,
`json`, `outline` or `id`; `source` names the list that fills a choice: `monitors`, `windows`,
`cameras`, `audio_inputs`, `audio_outputs`, `scenes`, `collection_items`,
`windows.process_name`, `files`, `plugins`, `obs_plugins`. A field may be `optional`, and
`min`/`max`/`step`/`options`/`default` bound the editor. Kinds the platform cannot run
(display/window/game/application-audio off Windows) are absent, not disabled. `scene` and
`clone` are marked `engine_owned`: the engine composes them, but they are still valid
`SourceConfig` values to add. Text's `outline` is one `outline` field carrying `bgra` and
`width` (the model's pair), so the editor does not have to invent a key.

The catalog is generated from `ferrous_core::SourceConfig` in `src/capture.rs`: the macro pairs
one representative value with each variant and matches every variant exhaustively, so adding a
variant without an editor entry fails the build. The unit tests deserialize each `default` back
into `SourceConfig`.

## Ownership

| Value | Owner | Rule |
|---|---|---|
| `FerrousEngine*` | caller (C++) | Created by `ferrous_engine_create` or `ferrous_engine_start_async`; destroyed exactly once by `ferrous_engine_destroy`. Null is a no-op. The pointer is invalid afterwards. |
| `char*` returned by the ABI | Rust | Free with `ferrous_string_free`, exactly once. Never `free()` it in C/C++; never free it in Rust twice. |
| `ferrous_version_string()` | process (`'static`) | Do **not** free. Valid for the lifetime of the DLL. |
| `const char*` arguments | caller | Borrowed for the call only; Rust never keeps the pointer. Must be NUL-terminated UTF-8. The async settings call copies the parsed value before returning. |
| `FerrousEvent` | caller (by value) | Its `payload_json` (when non-null) is a separate Rust-owned string; free it with `ferrous_string_free` before the next poll overwrites it. |
| `uint8_t* dst` (preview) | caller | Rust only writes into the caller's buffer; no allocation crosses the boundary. |
| `FerrousSharedPreview.texture_handle` / `.fence_handle` | engine | Borrowed NT handles, valid while the generation is acquired. Never `CloseHandle` them; `DuplicateHandle` if keeping one past `ferrous_preview_shared_release`. |

`ferrous_engine_destroy` joins the worker and render threads and finalises recordings. Never call
`FreeLibrary` while an engine (or its threads) may still be alive: destroy first. The engine also
must not be destroyed concurrently with another call on the same handle.

## Shared preview (production path)

The engine compositor can render into an app-owned, NT-shareable D3D12 texture ring. Qt opens the
handles on its own D3D11 device and samples the texture in a `QSGSimpleTextureNode`; this is the
path proven by `qt-wgpu-share-spike/` and `qt-texture-spike/`.

```c
/* max_fps and consumers are additive; pass the size of this struct (or 0). */
typedef struct { uint32_t struct_size, width, height, format, max_fps, consumers;
} FerrousSharedPreviewConfig;
typedef struct {
    uint32_t struct_size, width, height, format, ring_size, consumer_index, consumers, slot;
    uint64_t generation;
    void *texture_handle;      /* NT texture handle, borrowed */
    void *fence_handle;        /* this consumer's NT fence handle, borrowed */
    int64_t adapter_luid;
    uint64_t signal_value;     /* wait for the fence to reach this */
    uint64_t free_value;       /* signal this after sampling is submitted */
    uint64_t serial;
} FerrousSharedPreview;

int32_t ferrous_preview_shared_supported(FerrousEngine*);             /* 1/0/<0 */
int32_t ferrous_preview_shared_enable(FerrousEngine*, const FerrousSharedPreviewConfig*);
int32_t ferrous_preview_shared_disable(FerrousEngine*);
int32_t ferrous_preview_shared_acquire(FerrousEngine*, FerrousSharedPreview*);
int32_t ferrous_preview_shared_release(FerrousEngine*, uint64_t generation);
/* Target-aware calls: target is "program", "preview" or "vertical" (the vertical renderer's
   program picture, at the vertical canvas size; an unknown name is FERROUS_E_INVALID and is
   named in the last error). Release stays generation-keyed: generations are process-unique
   across targets. */
int32_t ferrous_preview_shared_enable_target(FerrousEngine*, const char *target,
                                             const FerrousSharedPreviewConfig*);
int32_t ferrous_preview_shared_disable_target(FerrousEngine*, const char *target);
int32_t ferrous_preview_shared_acquire_target(FerrousEngine*, const char *target,
                                              FerrousSharedPreview*);
```

**Flags and layout.** The resource is created on wgpu's own `ID3D12Device` with heap
`D3D12_HEAP_FLAG_SHARED` and resource
`D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS`,
initially `D3D12_RESOURCE_STATE_COMMON`, then exported with `CreateSharedHandle`. wgpu adopts the
same resource with `create_texture_from_hal` (initial `TextureUses::UNINITIALIZED`, so the first
frame emits one `COMMON -> RENDER_TARGET` barrier). BGRA8 is the supported format
(`DXGI_FORMAT_B8G8R8A8_UNORM`); `FERROUS_PREVIEW_FORMAT_RGBA16F` is reserved for an HDR canvas and
currently returns `FERROUS_E_UNSUPPORTED`.

**Ring and VRAM.** Three textures, each the compositor canvas size
(`video.base_width` x `video.base_height`), plus one shared fence per consumer per slot. VRAM is
`3 x width x height x 4` bytes: 2.8 MB at 640x360, 11.1 MB at 1280x720, 24.9 MB at 1920x1080.
`width`/`height` in the config are hints; the real size comes back in `FerrousSharedPreview`.
Normal compositing is unaffected until shared mode is enabled; the engine env var
`FERROUS_SHARED_CANVAS=1` enables BGRA8 at startup for bring-up.

**Targets.** `"program"` is the picture the outputs encode; `"preview"` is studio mode's pane, composed
on its own `max_fps` tick into a ring of its own (default 30 fps; `0` means the target's default), only
while a window holds it. Each target has its own generation, size and VRAM. Two windows may lease one
generation when `consumers` is 2 (up to 4): `acquire_*` hands out a distinct `consumer_index` per lease,
and `fence_handle` is that consumer's fence, so the values below are per fence exactly as at one
consumer. The producer waits only for the consumers that acquired a slot.

**Protocol (per frame).**

1. Qt calls `ferrous_preview_shared_acquire`; on `FERROUS_OK` it gets the newest slot and one
   lease on `generation`.
2. Qt must verify `adapter_luid` matches its D3D11 device's LUID (use
   `IDXGIAdapter::GetDesc`/`EnumAdapterByLuid`). Opening the handles on a different GPU fails.
3. On first sight of `(generation, slot)`, call
   `ID3D11Device1::OpenSharedResource1(texture_handle)` and
   `ID3D11Device5::OpenSharedFence(fence_handle)`; wrap the texture with
   `QRhiTexture::createFrom({resource, 0})` / `QSGSimpleTextureNode`.
4. Before sampling: `ID3D11DeviceContext4::Wait(fence, signal_value)`.
5. After the frame's sampling commands have been submitted, signal `free_value` on the same fence
   and `Flush()` so the producer's next wait can proceed. Do this from **`afterFrameEnd`**, not
   `afterRendering`: the latter runs before submission and would let the producer overwrite a
   texture Qt is about to read.
6. Call `ferrous_preview_shared_release(handle, generation)` once per successful acquire. It is a
   CPU-side generation lease, separate from the fence signal.

Do not `Map` the texture in production: Qt samples it as an SRV. The engine copies the finished
slot into its private canvas only when the normal CPU/window preview, NV12 conversion or in-process
encoder needs it, then restores the shared texture's tracker state to `RENDER_TARGET` so the next
frame uses the same implicit-promotion path as the spike.

**Resize/format switch.** The engine allocates the ring at the canvas size; applying a new video
size recreates the compositor, and enabling shared mode again publishes a new `generation`. Qt
must drop/rebuild its per-generation D3D11 resources when `generation` changes, and must not
release the old generation until it has finished sampling it: an acquire keeps the old ring alive
after a switch. If `ferrous_preview_shared_supported` is 0 or enable/acquire returns
`FERROUS_E_UNSUPPORTED`, fall back to `ferrous_preview_copy_rgba` (A0) or the window preview.

**Threading.** Enabling/disabling and acquiring/releasing are cheap, short-lock calls and may run
on the Qt GUI thread. Never call them per-frame from more than one thread; acquisition is
reference-counted, so a single consumer per frame is expected. The textures are produced on the
engine render thread; the only cross-thread handoff is the fence and the published metadata.

## Outputs (recording, streaming, replay, virtual camera)

The FFI owns a four-slot state machine and runs every blocking engine call on the handle's
existing worker thread. A start returns as soon as it is **queued**; the Qt Controls panel must
treat `FERROUS_OK` as "accepted", not "open", and wait for an output event. Stops are queued too,
so a stop issued while a start is still blocking runs in order and the output never survives
unnoticed.

| Call | Blocks? | Completion |
|---|---|---|
| `ferrous_record_start(handle, &path)` | no (queued) | `FERROUS_EV_OUTPUT_STARTED` / `_STOPPED` / `_FAILED` |
| `ferrous_record_stop(handle)` | no (queued) | `FERROUS_EV_OUTPUT_STOPPED` after the file is finalised |
| `ferrous_stream_start(handle, session_json)` | no (JSON parsed on the caller) | same as record |
| `ferrous_stream_stop(handle)` | no (queued) | `FERROUS_EV_OUTPUT_STOPPED` after the connection is closed |
| `ferrous_replay_start(handle)` | no (queued) | same as record |
| `ferrous_replay_stop(handle)` | no (queued) | `FERROUS_EV_OUTPUT_STOPPED` after the segments are closed |
| `ferrous_replay_save(handle, &path)` | no (snapshots + spawns) | returns the path; the clip finishes as `info`/`error` |
| `ferrous_vcam_start(handle)` | no (queued) | same as record |
| `ferrous_vcam_stop(handle)` | no (queued) | `FERROUS_EV_OUTPUT_STOPPED` after the camera is released |
| `ferrous_outputs_get_json(handle, &json)` | no (`try_lock`) | - |

**Stop completion.** `FERROUS_EV_OUTPUT_STOPPED` no longer means "stop requested": the handle's
worker calls the engine's stop, waits for the engine's finaliser (FFmpeg closes the file/connection,
up to 15 s and then it is killed; a stream stop covers the main stream plus every destination, a
replay stop covers both buffers) and only then moves the slot to `stopped` and emits the event. The
event carries the final `bytes` (the size on disk for a recording) and, when finalising failed,
`error`. The GUI thread never waits: it sees `stopping` and then `stopped`. A second start is
accepted as soon as the previous stop's completion has been published, so record → stop → record
gives two separate, complete files.

**Recording path.** `ferrous_record_start` always writes `*out_path = NULL`: the engine creates
the file on the worker, after the call has returned. The path is in the started event
(`payload.path`, also `payload.target`) and in `ferrous_outputs_get_json` as `record.path`.

**State machine.** `state` is one of `stopped`, `starting`, `running`, `stopping`, `failed`:

```text
                  start accepted                 worker success
  Stopped/Failed -------------> Starting ---------------------> Running
       ^                          |                                |
       |                          | worker failure                 | stop accepted
       |                          v                                v
       |                        Failed <---- (stop also accepted) Stopping
       |                          |                                |
       +--------- stop -----------+---------- worker stop --------+
```

- A second start while `starting`, `running` or `stopping` returns `FERROUS_E_BUSY` and changes
  nothing.
- A stop while `starting` cancels the engine's start (the engine checks the token while it waits up
  to three seconds for the render thread to attach its GPU encoder, and between stream
  destinations) and sets `stopping`; the worker then stops whatever the start produced — nothing,
  when it was cancelled — and emits exactly one `FERROUS_EV_OUTPUT_STOPPED`. No encoder is left
  behind: a cancelled GPU request is answered by the render thread without taking a session, and a
  cancelled recording never creates its file.
- A stop while `stopped` is a no-op and emits no event. A stop while `failed` clears the slot,
  moves it to `stopped` and emits `FERROUS_EV_OUTPUT_STOPPED`, so a toggle can recover.
- The worker serialises starts/stops with settings applies, so a settings apply queued before a
  start runs first and the start uses the new settings.
- `ferrous_outputs_get_json` reconciles an output the engine already ended on its own (FFmpeg
  exited, connection dropped, device lost): the slot becomes `failed` and an
  `FERROUS_EV_OUTPUT_FAILED` event (`phase:"runtime"`) is queued. A stream that is reconnecting
  stays `running` with `reconnecting:true`.

**Error mapping.** Null pointers and malformed session JSON return `FERROUS_E_INVALID` before
anything is queued. `FERROUS_E_AGAIN` means the engine is still starting;
`FERROUS_E_NOT_RUNNING` means startup failed; `FERROUS_E_BUSY` means the engine is applying
settings, another synchronous command owns it, the output is already starting/running/stopping,
or the 16-slot worker queue is full. Engine start failures are delivered asynchronously as
`FERROUS_EV_OUTPUT_FAILED` with `code = FERROUS_E_ENGINE`; the message is also on the handle.

**Session JSON.** `ferrous_stream_start` accepts
`{"main":["rtmp://ingest/live","key"]|null,"destinations":{"Name":["url","key"]}}`. A missing or
`null` `main` uses the saved server/key; `{}` is valid and means "saved settings"; `null` (the
pointer) and malformed JSON are `FERROUS_E_INVALID`. Destination names match
`settings.destinations`. Stream keys are never copied into events or JSON: `target` is the main
server URL only, or `"saved stream settings"`.

**Output snapshot.** `ferrous_outputs_get_json` returns:

```json
{
  "engine_state": "running",
  "record": {
    "state": "running", "active": true,
    "target": "C:\\recordings\\clip.mkv", "path": "C:\\recordings\\clip.mkv",
    "elapsed_secs": 12.4, "frames": 744, "frames_skipped": 0,
    "bytes": 18350080, "bitrate_kbps": 6000.0, "speed": 1.0,
    "reconnecting": false, "connected": false, "error": null
  },
  "stream": { "...": "same keys" },
  "replay": { "...": "same keys" },
  "vcam":   { "...": "same keys plus connected/frames from the camera driver" },
  "link":   [ { "name": "Ferrous Link", "port": 7331, "clients": 1, "frames_sent": 300,
                "frames_dropped": 0, "frames_skipped": 0, "bytes_sent": 123456,
                "kbps": 8000, "quality": 90 } ]
}
```

`bytes` is a counter for every output: the recording file's size on disk when its path is known (the
authoritative figure once STOPPED has been seen), otherwise the engine's `bytes_written` (bytes
handed to the muxer, or NV12 bytes a camera app accepted for the vcam), and 0 before anything was
written. `elapsed_secs`, `frames`, `frames_skipped`, `bitrate_kbps` and `speed` are the engine's own
counters while the output runs (`EngineStatus::{recording, streaming, replay, vcam}`); a stopped
output keeps the span it was last observed running, because there is no output left to ask. vcam
frames/bytes only advance while a camera app has the camera open (`connected`). `error` is the
current failure, a warning for a partially successful start, or the finalise error of a stop.

**Event payloads.** Output events set `subject_id` to `FERROUS_OUTPUT_RECORD` (1),
`FERROUS_OUTPUT_STREAM` (2), `FERROUS_OUTPUT_REPLAY` (3) or `FERROUS_OUTPUT_VCAM` (4):

| Kind | `code` | `payload_json` |
|---|---|---|
| `FERROUS_EV_OUTPUT_STARTED` | 0 | `{"kind":"output_started","output":"record","target":"...","path":"...","warning":null}` |
| `FERROUS_EV_OUTPUT_STOPPED` | 0 | `{"kind":"output_stopped","output":"record","target":"...","path":"...","elapsed_secs":1.2,"bytes":18350080,"error":null}` |
| `FERROUS_EV_OUTPUT_FAILED` | error | `{"kind":"output_failed","output":"stream","phase":"start","message":"..."}` |

`phase` is `start`, `stop` or `runtime`. A partial stream start (some destinations live, others
failed) is reported as `running` with a `warning` in the started event and a non-null `error`; the
warning and the failure message name each destination (`Vertical: no server URL`), and the engine
also emits one `error` event per failed destination. A start where nothing is live is
`FERROUS_EV_OUTPUT_FAILED` whose message names every destination that failed and why.

**Ownership.** Event payloads and `ferrous_outputs_get_json` strings are Rust-owned; free them
with `ferrous_string_free`. Paths in events are copies, not handles. The handle owns all output
state; the engine owns the encoder processes/threads. `ferrous_engine_destroy` stops them (the
engine's `Drop` flushes a recording synchronously and stops replay/stream/vcam), so do not
unload the DLL while outputs may still be running.

**Engine hooks (implemented).** The ABI no longer approximates the lifecycle:

- `Control::stop_recording`/`stop_streaming`/`stop_replay`/`stop_virtual_camera` return a
  `ferrous_engine::StopCompletion` (`Receiver<anyhow::Result<()>>`): one message once the file or
  connection is finalised, or the finalise error. A receiver was chosen over an engine event because
  it is per-caller, ordered with the caller's own stop and carries the error itself; the handle's
  worker already runs the stop, so it parks on exactly that stop. `Engine::save_replay_with_completion`
  does the same for replay clips (main and vertical combined).
- `EngineStatus::replay` and `EngineStatus::vcam` are full `OutputStatus` values (elapsed, frames,
  bytes), and `OutputStatus::bytes_written` exposes `OutputStats::bytes_piped` for every output.
- `Control::start_*_cancellable` take a `StartCancel`: the token is checked inside
  `start_zero_copy`'s wait for the render thread (and between stream destinations), and a request
  that was cancelled is answered by the render thread without attaching an encoder.
- `Control::start_streaming_report` returns a `StreamStartReport` (main plus one
  `DestinationReport` per destination) instead of one flattened `Result`.

**Still open.**

- `Control` can only be obtained from a `Running` engine. That is safe here because settings
  applies are refused while recording/streaming, and output jobs are serialised with applies;
  a future engine that allows pipeline restarts with live outputs would need a stop handle that
  outlives the `Engine` borrow.
- The virtual camera is created and dropped on the FFI worker; Media Foundation apartment
  requirements are unverified on this machine (the camera source is not installed here, so
  `ferrous_vcam_start` reports `failed` with the driver's message).
## Audio mixer

The mixer is engine state, so it lives behind the same handle (`src/audio.rs`). Nothing is copied:
volume, mute, tracks, monitor and delay are the engine's own atomics, and meters are its own
`LevelTap`s. Calls never block (`FERROUS_E_AGAIN` while the engine starts, `FERROUS_E_BUSY` while
settings apply) and are safe on the GUI thread, except `ferrous_audio_devices_json`, which asks the
OS for its device lists: run it on a worker thread.

| Need | Call |
|---|---|
| Per-frame poll (faders + meters + master) | `ferrous_audio_snapshot` |
| Slow state, 1-4 Hz or on change (JSON) | `ferrous_audio_state_json` |
| Device lists (JSON, worker thread) | `ferrous_audio_devices_json` |
| One channel by index | `ferrous_audio_count`, `ferrous_audio_get` |
| Controls | `ferrous_audio_set_volume`, `_set_muted`, `_set_solo`, `_set_tracks`, `_set_monitor`, `_set_delay_ms` |
| Master fader | `ferrous_audio_set_master_volume` |
| Switch a capture device (worker thread) | `ferrous_audio_set_device` |
| Single-channel / master meters (tooling only) | `ferrous_audio_levels`, `ferrous_audio_master_levels` |

Structs (`FerrousAudioChannel`, `FerrousAudioLevels`, `FerrousAudioStrip`) carry a `struct_size`;
set it to `sizeof` before the call. A non-zero value smaller than ours is `FERROUS_E_INVALID`. The
array stride passed to `ferrous_audio_snapshot` must equal `sizeof(FerrousAudioStrip)`.
Channels have a `kind` (`FERROUS_AUDIO_KIND_DESKTOP/MIC/SOUNDBOARD/DEVICE/SOURCE`). Volume is
linear 0..2 (1.0 = 0 dB), `monitor` is 0 off, 1 monitor only, 2 monitor and output, `tracks` is a
6-bit mask. Unknown channel ids are `FERROUS_E_INVALID`.

**Meters have exactly one consumer.** The engine's `LevelTap::take()` returns the peak/RMS since the
previous call and resets it. In the Qt shell, call `ferrous_audio_snapshot` once per timer tick
and nowhere else; a second reader (`ferrous_audio_levels`, `ferrous_audio_master_levels`) would
split the signal between the two. `get`, `state_json` and the `held_*` peak-hold values are
non-destructive.

```cpp
// MixerModel::poll(), driven by one QTimer on the GUI thread (30-60 Hz)
std::vector<FerrousAudioStrip> strips(m_strips.capacity() ? m_strips.capacity() : 16);
uint32_t count = 0;
FerrousAudioLevels master{};
master.struct_size = sizeof master;
int32_t rc = ferrous_audio_snapshot(m_engine, strips.data(), sizeof(FerrousAudioStrip),
                                    (uint32_t)strips.size(), &count, &master);
if (rc == FERROUS_OK && count > strips.size()) {   // channels were added: grow and poll again
    strips.resize(count);
    rc = ferrous_audio_snapshot(m_engine, strips.data(), sizeof(FerrousAudioStrip),
                                (uint32_t)strips.size(), &count, &master);
}
```

**Solo is global (per channel), not per track.** `ferrous_audio_set_solo(handle, id, solo)`; while
any channel is soloed, every channel that is not is silent in *all* track sends and in the monitor
mix. Mute state and the fader are untouched, so clearing the last solo restores exactly the set that
was audible before; a muted channel stays silent even when soloed. The mixer re-derives the
predicate from the live channel list on every 10 ms tick (one relaxed atomic load per channel, no
allocation, nothing to reset), so a channel that disappears with its source cannot leave the mixer
stuck in solo. `"solo"` is in `ferrous_audio_state_json`.

**Master fader.** `ferrous_audio_set_master_volume(handle, volume)` is a post-mix gain for every
track and the monitor mix, linear 0..2 like a channel fader (1.0 = 0 dB, clamped; NaN is rejected).
At unity the hot loop takes no extra multiply. `"master_volume"` is in the JSON.

**Device switching.** `ferrous_audio_set_device(handle, kind, id)` switches the capture device for
`FERROUS_AUDIO_DEVICE_OUTPUT` (Desktop Audio, an output device captured through WASAPI loopback) or
`FERROUS_AUDIO_DEVICE_INPUT` (Mic/Aux). `id` is a label from `ferrous_audio_devices_json`, or null /
empty for the system default. The engine opens and plays the new stream *before* dropping the old
one, so a failed switch changes nothing audible: it returns `FERROUS_E_ENGINE` and the message says
which device is still in use (or that the channel is silent because none was open). Unknown kinds
are `FERROUS_E_INVALID`, a missing device thread `FERROUS_E_NOT_RUNNING`, and a driver that does not
answer within five seconds `FERROUS_E_TIMEOUT` (the switch may still complete). Opening a device can
take hundreds of ms, so call it from a worker thread like `ferrous_audio_devices_json`. The switch
is live and records the successful choice in the settings snapshot (audio.desktop_device / audio.mic_device), so a later
`ferrous_engine_apply_settings` with a different audio device still restarts the audio engine.
`selected_devices` in the state JSON is the live selection (a successful default switch shows
`null`).

**Solo and the master fader are not in `ferrous_audio_snapshot`.** `FerrousAudioChannel` (216 B),
`FerrousAudioLevels` (32 B) and `FerrousAudioStrip` (248 B) are full to the last byte and pinned by
`tests/header/audio_smoke.c`, and `struct_size` is validated as *at least* our size, so a shorter
struct is refused rather than interpreted. Adding a `solo` flag or a master gain there means a
deliberate ABI change: append the fields (channel 216 -> 220 for `solo`; a master gain would grow
`FerrousAudioLevels` 32 -> 36, making the strip 248 -> 256, or need a separate master struct),
accept the previously published sizes and write the tail only when the caller's `struct_size`
covers it, and accept both strides in `ferrous_audio_snapshot`. Until then the shell reads both
from the 1-4 Hz JSON and keeps its own copy of the controls it set.

`ferrous_audio_devices_json` is unchanged: it still returns `{"outputs":[...],"inputs":[...]}`;
`set_device` matches those labels exactly, as the engine does at startup.

## GPU timestamps (Stats/Performance)

GPU pass timestamps are opt-in. The engine starts with collection off (unless `FERROUS_GPU_STATS=1`
or `FERROUS_PERF_LOG=1` was set at process start), so a composition does no timestamp query work.
The Stats/Performance dock should enable collection while it is visible and disable it when it
closes:

| Call | Result |
|---|---|
| `ferrous_engine_set_gpu_timestamps(handle, active)` | `FERROUS_OK`; `active` is 0/1 |
| `ferrous_engine_gpu_timestamps(handle)` | 1 on, 0 off, or a negative `FERROUS_E_*` |

Both mirror `ferrous_engine_set_system_monitor`: they use `try_lock`, report `FERROUS_E_BUSY` while
a synchronous command owns the engine, and are safe to call every UI frame. While collection is on,
each compositor adds **one resolve/copy/map (and read) per composed frame**; off costs nothing.
`ferrous_engine_stats_json` reports `"gpu_timestamps": bool` (so "off" is distinguishable from "no
data yet") and `"gpu_ms"` (null while off, before the first reading, or on an adapter without
timestamp-query support). The status block is published once per second, so after enabling allow up
to about a second and a composed frame for `gpu_ms` to become non-null.

### Loudness (EBU R128)

`ferrous_audio_loudness(handle, track, &out)` and `ferrous_audio_master_loudness(handle, &out)` read
gated integrated loudness, the 3 s short-term value, 4x true peak and LRA for one track or the master;
`valid` is a bit mask because silence is `None`, never `-inf`. `ferrous_audio_loudness_reset` clears
every window, and `ferrous_audio_loudness_clock_ms` tells the shell how old a reading is. Non-destructive;
poll at 1-4 Hz, not with the 30 Hz meter timer.

## Events

`ferrous_engine_poll_event` drains `Engine::drain_events()` into a bounded queue inside the
handle and returns one event per call: `1` = event written, `0` = empty, `-1` = invalid
argument. It never blocks and is meant for a 60 Hz `QTimer` on the GUI thread.

`FerrousEvent.kind` is stable; new values are appended:

| Code | Value | Meaning | `payload_json` `kind` | `code` |
|---|---|---|---|---|
| `FERROUS_EV_INFO` | 0 | Engine informational message | `"info"` | `0` |
| `FERROUS_EV_ERROR` | 1 | Engine error | `"error"` | `FERROUS_E_ENGINE` |
| `FERROUS_EV_OUTPUT_STARTED` | 2 | An output started | `"output_started"` | `0` |
| `FERROUS_EV_OUTPUT_STOPPED` | 3 | An output stopped | `"output_stopped"` | `0` |
| `FERROUS_EV_SOURCE_ERROR` | 4 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_PREVIEW_READY` | 5 | Reserved (A0 pulls preview instead) | - | - |
| `FERROUS_EV_DEVICE_LOST` | 6 | Reserved; engine does not emit it yet | - | - |
| `FERROUS_EV_ENGINE_STARTED` | 7 | Async start finished | `"engine_started"` | `0` |
| `FERROUS_EV_ENGINE_START_FAILED` | 8 | Async start failed | `"engine_start_failed"` | `FERROUS_E_ENGINE` |
| `FERROUS_EV_SETTINGS_APPLIED` | 9 | Async settings applied | `"settings_applied"` | `0` |
| `FERROUS_EV_SETTINGS_FAILED` | 10 | Async settings failed | `"settings_failed"` | `FERROUS_E_ENGINE`, `FERROUS_E_AGAIN`, `FERROUS_E_NOT_RUNNING` or `FERROUS_E_PANIC` |
| `FERROUS_EV_EVENTS_DROPPED` | 11 | FFI event queue overflowed | `"events_dropped"` | `0` |
| `FERROUS_EV_OUTPUT_FAILED` | 12 | An output failed to start/stop or ended on its own | `"output_failed"` | `FERROUS_E_ENGINE`, `FERROUS_E_BUSY` or `FERROUS_E_NOT_RUNNING` |
| (13, 14) | | Reserved for the transition events (`docs/DESIGN-TRANSITIONS.md` §6.2) | - | - |
| `FERROUS_EV_STUDIO_MODE_CHANGED` | 15 | Studio mode switched on or off | `"studio_mode_state_changed"` (`enabled`) | `0` |
| `FERROUS_EV_PREVIEW_SCENE_CHANGED` | 16 | The studio preview scene changed (`scene` is null when studio mode went off) | `"current_preview_scene_changed"` | `0` |

Engine events carry `{"kind":"info"|"error","message":"..."}`. Async completion events and the
overflow warning carry no message unless something failed; failure payloads include `message`.
Output events are documented in [Outputs](#outputs-recording-streaming-replay-virtual-camera)
and use `subject_id` = `FERROUS_OUTPUT_*`.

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
| `FERROUS_E_BUSY` (-3) | The worker is applying settings, a synchronous command holds the engine, an output is already starting/running/stopping, or the async job queue is full. Retry after the next event. |
| `FERROUS_E_ENGINE` (-4) | The engine failed; see the message. |
| `FERROUS_E_PANIC` (-5) | A Rust panic was caught; the call had no effect. |
| `FERROUS_E_UNSUPPORTED` (-6) | Not implemented in this ABI slice (`ferrous_scene_save`, or a renderer without the shared preview). |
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
- Blocking calls (`ferrous_engine_create` and synchronous `ferrous_engine_apply_settings`)
  belong on a worker thread. The `*_async` lifecycle/settings forms do that work internally.
- Output starts/stops and replay saves never block the GUI: the start/stop calls queue work on the
  handle's worker and return immediately; completion arrives as an output event. The worker
  serialises output jobs with async settings applies. See
  [Outputs](#outputs-recording-streaming-replay-virtual-camera).
- `ferrous_engine_poll_event` drains and pops one event; call it from one timer/thread. It never
  blocks on engine work, including while the worker applies settings.
- `ferrous_preview_copy_rgba` may be polled on the render/GUI thread; it never blocks.
- `ferrous_preview_shared_enable` / `_disable` / `_acquire` / `_release` only take short metadata
  locks and may run on the Qt GUI thread; the render thread owns the GPU ring.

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
  `_info`, `_retry`) with model-stable `u64` ids, partial transform/crop/opacity updates, and the
  same synchronous `set_scenes` publication. `_retry` is the M1 plugin-host recovery hook: it
  queues a restart after the host gave up (5 attempts) and returns `FERROUS_OK` for any known id
  (a healthy source ignores the request), and `_info`'s `out_error` carries "attempt N/5";
- `ferrous_engine_settings_json`, `ferrous_engine_collection_json`,
  `ferrous_engine_scene_count`, `ferrous_engine_status_json` (includes `state`/`ready`),
  `ferrous_engine_stats_json` (the Stats/Performance dock: GPU time/wait/stalls, the
  `gpu_timestamps` collection flag, lagged frames, worst frame time, the frame count,
  per-destination stream state and the full pipeline counters — divide a work counter by `frames`
  for a per-frame figure; a `try_lock` miss reports `"state":"busy"` with zeroed counters instead
  of waiting), `ferrous_engine_renderer`;
- `ferrous_engine_poll_event` with the real bounded event queue and stable event codes;
- outputs: recording, streaming, replay, virtual camera and the `ferrous_outputs_get_json`
  snapshot, with the async state machine, completion events and runtime reconciliation described
  above;
- error plumbing (`ferrous_engine_last_error`, `ferrous_last_error`, `ferrous_string_free`).

Clearly marked TODO stubs (declared with their final signatures):

- `ferrous_scene_save` returns `FERROUS_E_UNSUPPORTED`: the FFI has no active collection path;
  write `ferrous_engine_collection_json` in the shell instead;
- `ferrous_preview_copy_rgba` returns `FERROUS_E_AGAIN` because the engine's CPU `PreviewFrame` is
  not wired into the FFI yet; use the shared preview (above) or keep polling.

The shared preview is live: `ferrous_preview_shared_*` enables/disables the D3D12 ring, publishes
the current slot, and tracks generation leases. `ferrous_preview_set_config` applies the engine's
normal preview sizing/rate settings.

The audio mixer (`ferrous_audio_*`, above) is live. No callback or log bridge entry points are
exposed yet.

## Tests

```powershell
cargo test -p ferrous-ffi
cargo clippy -p ferrous-ffi --all-targets -- -D warnings
cargo fmt -p ferrous-ffi --check
crates\ferrous-ffi\tests\header\check.bat   # MSVC: ferrous.h as C11 and C++17 (compile-only)
```

Unit tests cover event mapping, queue ordering and overflow accounting, outputs event payloads,
output state/session parsing, elapsed freezing, the status JSON schema, and shared-preview struct
layout/format constants. Integration tests cover null/error paths, the sync lifecycle, async start
+ settings completion events, scene CRUD and active-scene preservation, source config/id
round-trips (colour, test pattern, display capture, application audio), collection JSON
round-trip/validation, concurrent polling during mutations, recording start/stop against a
test-owned folder (CPU `libx264` when no hardware encoder is present), double start/stop and
stream session validation/failure completion, and shared-preview enable/acquire/release including
null and unsupported paths. `ferrous-render` adds ring/fence unit tests and a GPU test that
composes a known pattern into the shared canvas and reads it back on a second D3D11 device. Tests
that start a real engine (render, audio and Link threads) are serialised so they do not stack;
expect them to take a few seconds each. They use in-memory defaults and do not read or write
`%APPDATA%\Ferrous Studio`; recordings go to a temporary directory that is deleted afterwards.
