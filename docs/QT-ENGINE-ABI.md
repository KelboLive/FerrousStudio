# Qt shell <-> Rust engine ABI (Phase 1)

Design note for `ui/modern-shell`. **Read-only investigation; no code changed.** Target: Qt 6.8.3
`msvc2022_64` (`D:\Qt\6.8.3\msvc2022_64`), MSVC v143 (VS 2022 toolset), Rust 1.100.0
`x86_64-pc-windows-msvc`. The Rust engine stays; a new `crates/ferrous-ffi` exposes a C ABI to a
C++/QML shell.

## 1. The current boundary
`FerrousApp::new` loads the active profile/collection (`app/src/app.rs:405-411`), starts FFmpeg
probing and Link discovery (`:412-413`), optionally lends the window GPU device (`:414`), calls
`Engine::start(settings, scenes)` (`:421`), and wires `set_frame_notify` (`:422-427`). `Engine::start`
(`crates/ferrous-engine/src/lib.rs:793-853`) loads plugins, builds `Shared`, starts audio (`:831`),
soundboard, sysmon, the CPU mask, the render thread (`:841, 1694-1724`), then `sync_links` (`:844`).

| Concern | Current mechanism | Where |
|---|---|---|
| Settings/profiles | One `Settings`; `apply_settings(&mut self)` restarts the render thread/audio and **refuses pipeline changes while any output is live (record, stream, replay, vcam)**. `Library` reads/writes `%APPDATA%\Ferrous Studio\{profiles,collections}\*.json` and `active.json` | engine `:866-914`; `settings.rs:574-606`; `library.rs:56-170`, `paths.rs:4-20` |
| Scenes/sources | Shell owns `SceneCollection` and calls `engine.set_scenes(&self.scenes)` **every UI frame**; the engine swaps an `Arc` only when changed. Switch/reorder/visibility are plain mutations. `SourceConfig` has 16 serde variants (display, window, game, image, media, browser, plugin, ...) | `app/src/app.rs:883, 1479, 1541, 3358`; engine `:916-921`; `scene.rs:7-144, 548-596, 762-774, 981-992` |
| Outputs | `Engine` delegates to a cheap `Control` (`Arc<Shared> + Arc<AudioEngine> + Settings`) intended for helper threads. Start **blocks** (FFmpeg spawn, GPU encoder up to 3 s, `:740`); stop returns fast and finalizes on a thread (`:1225-1243`) | engine `:1104-1172, 1174-1290`; `app/src/app.rs:3240-3277` |
| Events | Bounded 1024 crossbeam queue; `try_send` from many threads; UI drains per frame. Only `Info`/`Error` | engine `:267-271, 795, 1063-1065`; app `:757-762` |
| Preview CPU | `PreviewFrame { width, height, rgba, serial }` from the render thread or a `preview` worker | engine `:260-265, 1820-1864`; app `:897-913` |
| Preview GPU | `gpu_preview` + DX12 only: window adapter/device/queue lent **before** `Engine::start`; compositor draws `PreviewPass` into `Rgba8Unorm` at `PreviewConfig` width (dock pixels, rounded to 64) and publishes `WindowPreview { texture, generation, serial }` | app `:8226-8258, 8264-8290, 5608-5653`; `gpu.rs:854-870, 910-919, 1979-1994, 2338-2397`; engine `:40-64, 249-258, 2727-2738` |
| Audio | `engine.mixer()`; `channels()` snapshot. Volume/mute/tracks/monitor are atomics, `peak()` non-destructive, `LevelTap::take()` destructive peak/RMS; GUI calls it once per frame | engine `:1050-1052`; audio `:56-104, 109-217, 272-279`; app `:4040` |

Threads today: `render` (`:1701-1724`), compose pool (`:1709-1712`), `preview` (`:1830`), `start
source <id>` (`:3678-3683`), `reconnect` (`:3859-3865`), `output-{video,audio,log}`
(`ferrous-output/src/lib.rs:617, 700, 756`), `sysmon` (`ferrous-sysmon/src/lib.rs:105`),
`audio-{devices,mixer}` (`ferrous-audio/src/lib.rs:343, 416`), `virtual-camera` (`:1393`), plus
capture/browser/Link workers.

## 2. C ABI for Phase 1
**Rules.** `extern "C"`, opaque `FerrousEngine*`, `#[repr(C)]` POD only. Rich values (`Settings`,
`SceneCollection`, `SceneItem`, stream session keys) cross as UTF-8 JSON: both types derive serde
(`settings.rs:574-576`, `scene.rs:7-9`) and the app already persists them (`library.rs:141-170`), so
the 16 `SourceConfig` variants are not mirrored. Scene/source CRUD is typed; whole-collection JSON is
the escape hatch for undo/OBS import. **Rust owns every allocation it returns**
(`ferrous_string_free`); caller buffers otherwise. Never mix allocators - `.cargo/config.toml:4`
builds with `+crt-static`. Non-trivial structs start with `struct_size`; C++ checks
`ferrous_abi_version()` at startup. Fallible calls return `int32_t`; the message comes from
`ferrous_last_error` (thread-local, same thread). Every entry wraps `catch_unwind` and returns
`FERROUS_E_PANIC`; do not build the FFI with `panic = "abort"`. Calls are thread-safe unless noted;
Qt puts blocking calls on workers. The block below is a sketch; cbindgen emits one declaration per line.

```c
#ifndef FERROUS_FFI_H
#define FERROUS_FFI_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
#define FERROUS_ABI_VERSION 0x00010000u
typedef struct FerrousEngine FerrousEngine;
typedef enum { FERROUS_OK=0, FERROUS_E_INVALID=-1, FERROUS_E_NOT_RUNNING=-2, FERROUS_E_BUSY=-3,
  FERROUS_E_ENGINE=-4, FERROUS_E_PANIC=-5, FERROUS_E_UNSUPPORTED=-6, FERROUS_E_TIMEOUT=-7,
  FERROUS_E_AGAIN=-8 } FerrousCode;
typedef struct { uint32_t struct_size; int32_t code; char message[512]; } FerrousError;
uint32_t ferrous_abi_version(void);
/* lifecycle: create loads the profile/collection; create/start/stop block (stop finalizes recordings) */
int32_t ferrous_engine_create(const char* profile, const char* collection, FerrousEngine** out, FerrousError*);
int32_t ferrous_engine_start(FerrousEngine*, FerrousError*);  void ferrous_engine_destroy(FerrousEngine*);
int32_t ferrous_engine_stop(FerrousEngine*, uint32_t timeout_ms);
/* status: poll 4-10 Hz */
typedef struct { uint32_t struct_size; float fps, render_ms, max_frame_ms, gpu_ms; uint64_t lagged_frames,
  gpu_stalls; uint8_t recording, streaming, replay, virtual_camera, reconnecting; float record_kbps,
  stream_kbps; uint64_t record_seconds, stream_seconds, record_frames, stream_frames;
  char renderer[96]; char recording_path[512]; } FerrousStatus;
int32_t ferrous_status_get(const FerrousEngine*, FerrousStatus* out);
/* settings/library: JSON out (free with ferrous_string_free) or in; apply blocks, may refuse while live */
int32_t ferrous_settings_get_json(const FerrousEngine*, char** out_json);
int32_t ferrous_settings_apply_json(FerrousEngine*, const char* json, FerrousError*);
int32_t ferrous_profile_load(FerrousEngine*, const char* name, FerrousError*);  int32_t ferrous_profile_save(FerrousEngine*, const char* name, FerrousError*);
int32_t ferrous_library_get_json(const FerrousEngine*, char** out_json); /* profiles, collections, active */
int32_t ferrous_library_set_active_json(FerrousEngine*, const char* json, FerrousError*);
/* scenes/sources: cheap sync mutations; each pushes set_scenes() to the engine */
int32_t ferrous_scenes_get_json(const FerrousEngine*, char** out_json);
int32_t ferrous_scenes_apply_json(FerrousEngine*, const char* collection_json, FerrousError*);
uint32_t ferrous_scene_count(const FerrousEngine*);  int32_t ferrous_scenes_save(FerrousEngine*);
int32_t ferrous_scene_add(FerrousEngine*, const char* name, uint32_t* out_index);  int32_t ferrous_scene_remove(FerrousEngine*, uint32_t index);
int32_t ferrous_scene_rename(FerrousEngine*, uint32_t index, const char* name);
int32_t ferrous_scene_move(FerrousEngine*, uint32_t from, uint32_t to);  int32_t ferrous_scene_set_current(FerrousEngine*, uint32_t index);
/* item_json = {"name":..,"source":{"kind":..},"transform":{..},"visible":..} */
int32_t ferrous_source_add_json(FerrousEngine*, uint32_t scene, const char* item_json, uint64_t* out_id, FerrousError*);
int32_t ferrous_source_update_json(FerrousEngine*, uint64_t id, const char* item_json, FerrousError*);  int32_t ferrous_source_remove(FerrousEngine*, uint64_t id);
int32_t ferrous_source_move(FerrousEngine*, uint64_t id, uint32_t scene, uint32_t index);  int32_t ferrous_source_set_visible(FerrousEngine*, uint64_t id, uint8_t visible);
int32_t ferrous_source_info(const FerrousEngine*, uint64_t id, uint32_t* w, uint32_t* h, char** out_error);
int32_t ferrous_source_retry(FerrousEngine*, uint64_t id); /* failed plugin host: retry; OK for any known id (healthy = no-op), FERROUS_E_INVALID if unknown */
/* outputs: start blocks (FFmpeg/GPU encoder), call from a worker; stop returns immediately */
int32_t ferrous_record_start(FerrousEngine*, char** out_path, FerrousError*);  void ferrous_record_stop(FerrousEngine*);
/* session_json = {"main":["url","key"]|null,"destinations":{"Name":["url","key"]}} */
int32_t ferrous_stream_start(FerrousEngine*, const char* session_json, FerrousError*);  void ferrous_stream_stop(FerrousEngine*);
int32_t ferrous_replay_start(FerrousEngine*, FerrousError*);  void ferrous_replay_stop(FerrousEngine*);
int32_t ferrous_replay_save(FerrousEngine*, char** out_path, FerrousError*);  int32_t ferrous_outputs_get_json(const FerrousEngine*, char** out_json);
int32_t ferrous_vcam_start(FerrousEngine*, FerrousError*);  void ferrous_vcam_stop(FerrousEngine*);
/* link: outputs_get_json's `link` array also carries running receivers with role:"receiver";
   see §2.2 for the entry fields and ferrous_link_quality_reset. */
/* preview: A0 CPU pull, A child-HWND swapchain, B shared texture (phase 2) */
typedef struct { uint32_t struct_size, width, height; uint8_t main, vertical; uint32_t max_fps, width_px,
  vertical_width_px; } FerrousPreviewConfig;
int32_t ferrous_preview_set_config(FerrousEngine*, const FerrousPreviewConfig*);
/* copies one RGBA8 frame; w/h/serial in/out; FERROUS_E_AGAIN when none is ready */
int32_t ferrous_preview_copy_rgba(FerrousEngine*, uint8_t* dst, size_t cap, uint32_t* w, uint32_t* h, uint64_t* serial);
int32_t ferrous_preview_attach_hwnd(FerrousEngine*, void* child_hwnd, uint32_t w, uint32_t h, uint8_t vsync, FerrousError*);
int32_t ferrous_preview_resize(FerrousEngine*, uint32_t w, uint32_t h);  int32_t ferrous_preview_set_visible(FerrousEngine*, uint8_t visible);
void    ferrous_preview_detach(FerrousEngine*);
typedef struct { uint32_t struct_size; void* nt_handle; uint32_t width, height, dxgi_format;
  uint64_t adapter_luid, frame_id; } FerrousSharedTexture;
int32_t ferrous_preview_shared_acquire(FerrousEngine*, FerrousSharedTexture* out);  void ferrous_preview_shared_release(FerrousEngine*);
/* audio: setters are atomics; meter calls are destructive (one consumer, GUI thread) */
typedef struct { uint32_t struct_size; char id[64]; char name[128]; float volume, peak;
  uint8_t muted, active, monitor; uint32_t tracks, delay_ms; } FerrousAudioChannel;
uint32_t ferrous_audio_count(const FerrousEngine*);  int32_t ferrous_audio_get(const FerrousEngine*, uint32_t index, FerrousAudioChannel* out);
int32_t ferrous_audio_levels(FerrousEngine*, const char* id, float* peak_l, float* peak_r, float* rms_l, float* rms_r);  int32_t ferrous_audio_master_levels(FerrousEngine*, float* peak_l, float* peak_r, float* rms_l, float* rms_r);
int32_t ferrous_audio_set_volume(FerrousEngine*, const char* id, float v); /* clamp 0..2 */
int32_t ferrous_audio_set_muted(FerrousEngine*, const char* id, uint8_t m);  int32_t ferrous_audio_set_tracks(FerrousEngine*, const char* id, uint32_t mask);
int32_t ferrous_audio_set_monitor(FerrousEngine*, const char* id, uint8_t mode); /* 0/1/2 */
int32_t ferrous_audio_set_delay_ms(FerrousEngine*, const char* id, uint32_t ms);
/* events/errors/logging: poll from a QTimer on the GUI thread */
typedef enum { FERROUS_EV_INFO=0, FERROUS_EV_ERROR=1, FERROUS_EV_OUTPUT_STARTED=2,
  FERROUS_EV_OUTPUT_STOPPED=3, FERROUS_EV_SOURCE_ERROR=4, FERROUS_EV_PREVIEW_READY=5,
  FERROUS_EV_DEVICE_LOST=6 } FerrousEventKind;
typedef struct { uint32_t struct_size; int32_t kind, code; uint64_t subject_id; char message[512]; } FerrousEvent;
uint32_t ferrous_event_poll(FerrousEngine*, FerrousEvent* out, uint32_t capacity);
typedef void (*FerrousEventCallback)(void* user, const FerrousEvent*); /* may run on any thread */
int32_t ferrous_event_set_callback(FerrousEngine*, FerrousEventCallback cb, void* user);
int32_t ferrous_last_error(char* buf, size_t cap); /* thread-local, "" if none */
typedef void (*FerrousLogCallback)(void* user, int32_t level, const char* target, const char* msg);
int32_t ferrous_log_init(FerrousLogCallback cb, void* user, int32_t level);  void ferrous_string_free(char* s);
#ifdef __cplusplus
}
#endif
#endif
```

`FerrousEngine*` is C++-owned; `destroy` is the only free. Returned `char*` and NT handles are
Rust-owned until freed/released; Qt may `DuplicateHandle` but closes only its duplicate. `FerrousEvent`
is a value copy, so nothing outlives the poll. Callbacks are C++-owned and must be unset before
`destroy`. Mapping: settings/apply = `Settings` + `Engine::apply_settings`; scene CRUD = FFI's
`SceneCollection` + `set_scenes`; outputs = `Control`; CPU preview = `Engine::preview`; GPU =
`WindowPreview`/`PreviewPass`; audio = `Mixer`/`AudioChannel`; events = `drain_events`. Link outputs
are settings-only (`Settings.links`, synced by `apply_settings`) and reported by
`ferrous_outputs_get_json`; there is no separate Link start call.

| Group | Sync / blocking | Call from | Ownership |
|---|---|---|---|
| lifecycle | sync; create/start ~1 s, stop finalizes recordings | GUI at startup, worker at exit | opaque pointer, caller-owned |
| settings/library | apply blocks (render/audio restart), reads cheap | GUI or worker, not while live | JSON freed by Rust |
| scenes/sources | sync, cheap; clones the collection | one thread (GUI) | item ids are values; JSON freed by Rust |
| outputs | start blocks (FFmpeg/GPU); stop finalizes async | worker for start, GUI for stop | returned path freed by Rust |
| preview | attach/resize sync; copy is a poll | GUI/render thread | caller buffer; NT handle borrowed |
| audio/status/events | sync, non-blocking | GUI; meters exactly once per frame | value structs |

### 2.1 The cdylibs the shell loads now

The shell loads each library below at startup with `QLibrary::PreventUnloadHint` from an explicit
bridge; the ABI is checked against the crate's `*_ABI_VERSION` (`0x00010000`) and a missing or
older DLL disables only its panel. Every one of them is **required, staged and load-asserted by
`tools/package-qt.ps1`** (present and non-empty, loaded from the staging folder, path named in the
Qt log). Signatures are the committed headers under `crates/<crate>/include/`; a sketch is not
needed for these because cbindgen emits them.

| Library | Shell bridge | Added by | Notes |
|---|---|---|---|
| `ferrous_hotkeys_ffi.dll` | `HotkeysBridge` (`ui-qt/hotkeysbridge.{h,cpp}`) | `ff220f5`, staged by `fa30342` | chord grammar/validation/conflicts; Win32 registration stays in C++ |
| `ferrous_vertical_ffi.dll` | `VerticalBridge` (`ui-qt/verticalbridge.*`) | `776cd2a` | presets, plan, defaults, validation; persistence through `ferrous_engine_set_collection` |
| `ferrous_migrate_ffi.dll` | `MigrateBridge` (`ui-qt/migratebridge.*`) | `af60515` | discover/plan/convert; the layout plan is reported, not applied |
| `ferrous_remote_ffi.dll` | `RemoteBridge` | `2d4deb3` | listener, calls, replies, events |
| `ferrous_remote_dispatch_ffi.dll` | `RemoteBridge` | `2d4deb3` | request → reply + change tracker over one host callback |
| `ferrous_vst3_ffi.dll` | `Vst3Bridge` | `5377228`; cache `b23b901` | the bridge still resolves `ferrous_vst3_scan_json`; that call is itself incremental/cached since `b23b901` |
| `ferrous_ffi.dll` | `EngineBridge` | `c07e209` | gains `ferrous_link_quality_reset` in `2e3a2d8`; the shell has no Link panel yet, so it does **not** resolve that export |

```c
/* hotkeys: pure chord library; no Win32, no state (ferrous_hotkeys.h) */
#define FERROUS_HOTKEYS_ABI_VERSION 0x00010000u
uint32_t ferrous_hotkeys_abi_version(void);  const char* ferrous_hotkeys_version_string(void);
const char* ferrous_hotkeys_last_error(void);  void ferrous_hotkeys_string_free(char* s);
FerrousHotkeysCode ferrous_hotkeys_actions_json(char** out_json);
FerrousHotkeysCode ferrous_hotkeys_format(const char* chord, char** out_json); /* text or {modifiers,key} */
FerrousHotkeysCode ferrous_hotkeys_validate(const char* chord, char** out_json);
FerrousHotkeysCode ferrous_hotkeys_conflicts_json(const char* bindings_json, const char* pads_json, char** out_json);
FerrousHotkeysCode ferrous_hotkeys_match(const char* event_json, const char* bindings_json, const char* pads_json, char** out_json);
FerrousHotkeysCode ferrous_hotkeys_defaults_json(char** out_json);

/* vertical: canvas presets + per-scene placements; the engine still renders (ferrous_vertical.h) */
#define FERROUS_VERTICAL_ABI_VERSION 0x00010000u
uint32_t ferrous_vertical_abi_version(void);  const char* ferrous_vertical_version_string(void);
const char* ferrous_vertical_last_error(void);  void ferrous_vertical_string_free(char* s);
FerrousVerticalCode ferrous_vertical_presets_json(char** out_json);
FerrousVerticalCode ferrous_vertical_defaults_json(const char* scene_json, uint32_t canvas_width, uint32_t canvas_height, const char* mode, char** out_json);
FerrousVerticalCode ferrous_vertical_validate_json(const char* scene_json, uint32_t canvas_width, uint32_t canvas_height, char** out_json);
FerrousVerticalCode ferrous_vertical_plan_json(const char* scene_json, uint32_t canvas_width, uint32_t canvas_height, char** out_json); /* mode comes from the scene envelope */

/* migrate: discovery/plan/conversion; nothing writes or deletes (ferrous_migrate.h) */
#define FERROUS_MIGRATE_ABI_VERSION 0x00010000u
uint32_t ferrous_migrate_abi_version(void);  const char* ferrous_migrate_version_string(void);
const char* ferrous_migrate_last_error(void);  void ferrous_migrate_string_free(char* s);
FerrousMigrateCode ferrous_migrate_discover_json(char** out_json);
FerrousMigrateCode ferrous_migrate_plan_json(const char* settings_path, const char* collection_path, char** out_json); /* redacted */
FerrousMigrateCode ferrous_migrate_settings_json(const char* path, char** out_json);   /* contains secrets */
FerrousMigrateCode ferrous_migrate_collection_json(const char* path, char** out_json);
FerrousMigrateCode ferrous_migrate_layout_json(const char* path, char** out_json);     /* ferrous.layout.plan/1 */

/* remote listener: one handle, 8 clients, 5 s reply budget; password never returned (ferrous_remote.h) */
#define FERROUS_REMOTE_ABI_VERSION 0x00010000u
typedef void (*FerrousRemoteWakeFn)(void* user); /* server worker thread; post to the GUI thread */
typedef struct { uint32_t struct_size, reserved; uint64_t call_id; char* request_json; } FerrousRemoteCall;
uint32_t ferrous_remote_abi_version(void);  const char* ferrous_remote_version_string(void);
const char* ferrous_remote_last_error(void);  void ferrous_remote_string_free(char* s);
FerrousRemote* ferrous_remote_start(const char* config_json, FerrousRemoteWakeFn wake, void* user); /* {"port","password","allow_network"} */
FerrousRemoteCode ferrous_remote_stop(FerrousRemote*);  void ferrous_remote_free(FerrousRemote*);
int32_t ferrous_remote_poll_state(FerrousRemote*);      /* FERROUS_REMOTE_STATE_* */
FerrousRemoteCode ferrous_remote_status_json(FerrousRemote*, char** out);
int32_t ferrous_remote_poll_call(FerrousRemote*, FerrousRemoteCall* out, uint32_t max, uint64_t* dropped);
FerrousRemoteCode ferrous_remote_reply(FerrousRemote*, uint64_t call_id, const char* response_json);
FerrousRemoteCode ferrous_remote_emit(FerrousRemote*, const char* event_type, uint64_t intent, const char* data_json);

/* remote dispatcher: {requestType,requestData} -> {ok,data} | {ok:false,code,comment} + change tracker */
#define FERROUS_DISPATCH_ABI_VERSION 0x00010000u
#define FERROUS_DISPATCH_HOST_BUFFER (64 * 1024)
typedef struct { int32_t (*call)(void* user, const char* op, const char* args_json, char* result_json, uint32_t result_capacity); void* user; } FerrousRemoteHostCall;
uint32_t ferrous_remote_dispatch_ffi_abi_version(void);  const char* ferrous_remote_dispatch_ffi_version_string(void);
int32_t ferrous_remote_dispatch_json(const char* request_json, const FerrousRemoteHostCall* call, char** out_reply);
const char* ferrous_remote_dispatch_last_error(void);  void ferrous_remote_dispatch_string_free(char* text);
FerrousRemoteTracker* ferrous_remote_tracker_new(void);  void ferrous_remote_tracker_free(FerrousRemoteTracker*);
int32_t ferrous_remote_tracker_poll(FerrousRemoteTracker*, const FerrousRemoteHostCall* call, char** out_events); /* {"events":[...]} */
void ferrous_remote_tracker_reset(FerrousRemoteTracker*);

/* VST3 scan cache: scan_json is incremental/cached; scan_ex adds cache path, progress and cancel */
typedef void (*FerrousVst3ScanProgressFn)(void* user, uint32_t scanned, uint32_t total);
typedef int32_t (*FerrousVst3ScanCancelFn)(void* user);
FerrousVst3Code ferrous_vst3_scan_json(const char* search_paths_json, char** out);   /* the Qt bridge calls this */
FerrousVst3Code ferrous_vst3_scan_ex_json(const char* search_paths_json, const char* cache_path, int32_t use_cache,
    FerrousVst3ScanProgressFn on_progress, void* progress_user, FerrousVst3ScanCancelFn should_cancel, void* cancel_user, char** out);
```

`FerrousHotkeysCode`/`FerrousVerticalCode`/`FerrousMigrateCode`/`FerrousRemoteCode` are `int32_t`
enums in their headers; success is 0 and failures are negative. All JSON results are Rust-owned and
freed with the matching `*_string_free`. The dispatcher host callback writes at most
`FERROUS_DISPATCH_HOST_BUFFER` bytes including the NUL; a longer reply is an error, never a
truncation. `ferrous_remote_dispatch_json` turns one request into the exact reply and applies the
dispatcher's own codes (`204` for an unknown request type, the `506` studio gate, `300`/`400`/
`500`/`501`/`600`); the Qt host answers a studio operation the shell cannot perform with `205` and
the reason (`2d4deb3`). Neither path returns a fake success.

### 2.2 Link receiver entries (engine FFI)

`ferrous_outputs_get_json` appends one entry per running Link **receiver** with
`"role":"receiver"`, `source_id`, `sender` and the serialized `LinkQuality`
(`jitter_ms_p95`, `jitter_ms_std`, `loss_permille`, `late_permille`, `decode_p50/p95/p99_ms`,
`reordered`, `window_ms`, `samples`, `displayed`, `decodes`). Sender entries are byte-identical to
before (`2e3a2d8`). Rates are per mille; `samples == 0` means "no data", not a perfect link.

```c
/* clears one running receiver's quality window by scene item id ("7") or case-insensitive name;
   lifetime counters and the advertised frame rate are untouched (ferrous.h) */
int32_t ferrous_link_quality_reset(FerrousEngine* handle, const char* source_id_or_name);
```

The Qt shell does not resolve `ferrous_link_quality_reset` yet: there is no Link/audio panel. The
export ships in the staged `ferrous_ffi.dll`, so a panel can bind it without a payload change.

### 2.3 Stats JSON: the `gpu` object (M2 stage 4)

`ferrous_engine_stats_json` also carries the device epoch and recovery state as
`"gpu": {"epoch": 12, "resets": 11, "recovering": false, "cpu_fallback": false, "reason": "..."|null}`
(additive: no ABI version change and no new entry point). `epoch` is the device generation behind
the shared preview: 1 before any rebuild and +1 per compositor rebuild, so everything opened from
the device under an earlier epoch (shared textures, fences, encoder groups) is dead and the shell
re-opens its preview when the number changes - a rebuild also advances the ring's `generation`, but
ordinary preview toggles/resizes advance only that generation, so compare the epoch for recovery
and the acquired generation for re-open. `resets` counts completed rebuilds; `recovering` is true
from a confirmed loss until the publish (keep drawing the last frame, which stays valid through its
lease, and `ferrous_preview_shared_acquire` keeps returning its existing not-ready code meanwhile);
`cpu_fallback` says the last recovery gave up on the GPU, so the CPU compositor is in use until
restart; `reason` is the last loss text or null. The object is always present - when the status
cannot be read (async start/apply, `try_lock` miss) it reports `epoch: 1, resets: 0, recovering:
false, cpu_fallback: false, reason: null` rather than inventing a loss.

## 3. GPU handoff: recommendation

| Option | Mechanism | Qt 6.8 risk | HDR | Resize | Vsync | Device loss |
|---|---|---|---|---|---|---|
| **A. Child HWND + Rust swapchain** | Qt supplies the parent HWND; C++ creates a native child window and Rust/wgpu owns `Surface`, presenting the preview texture | **Low**: standard wgpu surface, no cross-API sharing, no Qt RHI dependency | 8-bit SDR (tone-map later) | `surface.configure` | `PresentMode::Fifo` | Rust reconfigures/rebuilds |
| B. Shared D3D12 texture | Rust exports an NT handle; Qt imports via `QSGD3D12Texture::fromNative` | Medium/high: needs Qt **D3D12 RHI** (`QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D12)`), not the Windows default; manual fence sync | possible | new texture generation | Qt's swapchain | both sides recover |
| C. Shared wgpu device / raw handles | Hand wgpu device/queue to Qt | **Not viable**: QRhi owns its D3D12 device and has no public API to adopt an external one; wgpu can wrap a hal device (`create_device_from_hal`), but that does not make Qt use it | - | - | - | - |

**Lowest risk: A; ship A0 (CPU pull) first.**

- **A0:** a QML `QQuickItem` pulls `ferrous_preview_copy_rgba` in `updatePaintNode`/`beforeRendering`
  and wraps it in a `QImage`/`QQuickTextureFactory` - the existing non-GPU path (`PreviewFrame`,
  engine `:260-265`). Leave `settings.video.gpu_preview` off; size it like the egui shell
  (`app/src/app.rs:5608-5653`); ~3.5 MB/frame at 1280.
- **A:** C++ creates a child `HWND` (`WS_CHILD|WS_CLIPSIBLINGS|WS_CLIPCHILDREN`) parented to
  `QQuickWindow::winId()`, positions it from `QQuickItem::mapRectToScene()` x DPR, and calls
  `ferrous_preview_attach_hwnd`. Rust creates the surface with `create_surface_unsafe` +
  `Win32WindowHandle`, blits `PreviewPass` (`Rgba8Unorm`, `gpu.rs:2390`), and presents on the render
  thread when due. Use `Bgra8Unorm` (not `*Srgb`), `Fifo`, `desired_maximum_frame_latency = 2`.
- **B later** if QML overlays/rounded corners over the preview are required. Qt 6.8 exposes
  `QSGD3D12Texture::fromNative` (`D:\Qt\6.8.3\msvc2022_64\include\QtQuick\qsgtexture_platform.h:60-71`)
  only on its D3D12 RHI, selected before the `QQuickWindow` is created.
  Rust must create a shareable resource (`D3D12_HEAP_FLAG_SHARED`,
  `D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS`, `CreateSharedHandle`) and import it as `open_shared`
  does (`gpu.rs:1175-1232`). C++ opens the handle on the QRhi device (`OpenSharedHandle`) and passes
  the `ID3D12Resource*` to `fromNative`. Qt does not wait on a Rust fence: use 3 textures, hand out
  only completed ones, and wait before reuse. That complexity is why B is riskier than A.

**HDR/colour.** The preview is SDR `Rgba8Unorm` with sRGB-encoded values (`gpu.rs:2390-2395`); HDR
capture is tone-mapped before composition (`crates/ferrous-capture/src/hdr.rs:1-5, 25-37`). Never attach an
sRGB view or `*Srgb` swapchain, or it is decoded twice and darkens (`app/src/app.rs:8261-8263`).

**Resize/device/airspace.** One `ferrous_preview_resize` per `geometryChange`/`screenChanged`, in
physical pixels; `PreviewPass` already bumps `preview_generation` (`gpu.rs:1981-1988`). Device loss:
`Lost/Outdated` -> `configure`, `Timeout` -> skip, `DeviceLost` -> emit `FERROUS_EV_DEVICE_LOST` and let
the shell stop/start. A child HWND draws above all QML siblings: no overlay, rotation, rounded
clipping, or automatic DPI - keep controls outside the preview and choose B if overlays are required.

## 4. Threading and event delivery
- The engine keeps its threads; the ABI never moves the compositor or audio into Qt. Commands enter
  from the Qt GUI thread (cheap) or a Qt worker (`apply_settings`, output start/stop, `destroy`).
- The FFI holds `Mutex<Engine>`; an output start clones a `Control` **out of the lock** first
  (`engine.control()`), then blocks, so status polling never waits 3 s on FFmpeg. Preview/status lock
  only to clone an `Arc`/read atomics; the pixel copy happens after unlocking. Add
  `fn _assert_send<T: Send>()` for `Engine`; if it fails, use a dedicated owner thread.
- **Events: poll from a 60 Hz `QTimer` on the GUI thread.** Matches today's per-frame `drain_events`
  (`app/src/app.rs:757-762`), keeps every Qt object on the GUI thread, and avoids callback lifetime
  hazards; 16 ms latency is invisible for toasts/errors. The callback form exists for future needs: if
  used, it runs on the FFI pump thread and C++ must only queue it with
  `QMetaObject::invokeMethod(..., Qt::QueuedConnection)` - never touch QML from it.
- **Preview:** never call back per frame. A0 pulls in `beforeRendering`; A presents from the Rust
  render thread. `Engine::set_frame_notify` (`:924-926`) is egui-specific and not exposed.
- **Meters:** pull in the same timer. `LevelTap::take()` is destructive (`audio/lib.rs:91-104`; app
  `:4040`), so exactly one consumer may call `ferrous_audio_levels`. Slow data (settings, scenes,
  destinations, links, system) as JSON at 1-4 Hz, not per frame.

## 5. Crate, header and build layout
```
crates/ferrous-ffi/
  Cargo.toml  # crate-type = ["cdylib", "staticlib"]; add to root workspace members
  build.rs    # cbindgen -> include/ferrous/ferrous.h; cbindgen.toml: language="C", cpp_compat=true
  src/{lib,engine,scenes,outputs,preview,audio,events}.rs
```

Deps: `ferrous-engine`, `ferrous-core`, `ferrous-audio`, `ferrous-render` (surface/presenter),
`serde_json`, `parking_lot`, `log`; build-dep `cbindgen` (0.27+). Commit the generated header and diff
it in CI. Use `cdylib` for Phase 1; a `staticlib` later needs `ws2_32`, `userenv`, `ntdll`, ... and
duplicates CRT state. MSVC `cdylib` emits `ferrous_ffi.dll` plus an import library
(`ferrous_ffi.dll.lib`; verify on first build). Never `FreeLibrary` while engine threads may live;
`destroy` first, or let exit unload. **CRT:** `.cargo/config.toml:4` forces `+crt-static`; keep it and
never pass `FILE*`, `std::string`, or C++-allocated memory to Rust, or free C++ memory in Rust.

**CMake sketch**

```cmake
set(FFI_DIR "${CMAKE_SOURCE_DIR}/target/release")
add_custom_command(OUTPUT "${FFI_DIR}/ferrous_ffi.dll"
  COMMAND cargo build --release -p ferrous-ffi WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}" VERBATIM)
add_custom_target(ferrous_ffi ALL DEPENDS "${FFI_DIR}/ferrous_ffi.dll")
add_library(ferrous_ffi SHARED IMPORTED)
set_target_properties(ferrous_ffi PROPERTIES
  IMPORTED_LOCATION "${FFI_DIR}/ferrous_ffi.dll" IMPORTED_IMPLIB "${FFI_DIR}/ferrous_ffi.dll.lib")
add_dependencies(FerrousShell ferrous_ffi)
target_include_directories(FerrousShell PRIVATE "${CMAKE_SOURCE_DIR}/crates/ferrous-ffi/include")
target_link_libraries(FerrousShell PRIVATE ferrous_ffi Qt6::Quick Qt6::QuickControls2)
add_custom_command(TARGET FerrousShell POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
  "${FFI_DIR}/ferrous_ffi.dll" "$<TARGET_FILE_DIR:FerrousShell>")
```

If import-lib linking is awkward, load at runtime with
`LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` +
`GetProcAddress`; the header works either way. The DLL must sit next to the Qt exe. Deploy
`ffmpeg.exe`, `ffprobe.exe`, `ferrous-obs-host.exe`, `ferrous_vcam.dll`, `WebView2Loader.dll`,
`assets/`, `plugins/` beside it (see `dist/`). `tools/package-qt.ps1` stages the engine DLL plus 14
panel/dialog DLLs (including `ferrous_hotkeys_ffi.dll`, `ferrous_vertical_ffi.dll`,
`ferrous_migrate_ffi.dll`, `ferrous_remote_ffi.dll` and `ferrous_remote_dispatch_ffi.dll`) and
asserts each is loaded from the staging folder. Config stays at `%APPDATA%\Ferrous Studio`
(`paths.rs:4-20`), so the egui and Qt shells must not run simultaneously on one profile. Call
`ferrous_log_init` before `engine_create`; it forwards `log` records to C++
(`qCDebug/qCInfo/qCWarning/qCCritical`). Panics are caught at every entry and reported as
`FERROUS_E_PANIC` plus a log line.

## 6. Scope, stubs and work order
Day 1: crate skeleton, cbindgen header, `abi_version`, create/destroy, panic guard, `string_free`, log
bridge. Day 2: settings/profile JSON, scenes + CRUD, status, event poll. Day 3: outputs on worker
threads, audio channels/meters. Day 4: A0 CPU preview in a minimal QML scene, then A behind a flag.
**Engine work before A:** a `PreviewPresenter` (surface/blit/present) fed by `GpuCompositor`, a
preview texture available without the window device, and surface-loss handling - new code in
`ferrous-render`/`ferrous-engine`.

**Stub initially** (as written in the phase-0 plan) was: OBS import, TikTok, remote/web API, VST3
UI, browser docks/WebView2 UI, global hotkeys, soundboard pads, update check, setup wizard, themes,
multiview, studio preview, projectors, transition editor, filters UI, system/performance docks,
crash reporter, virtual-camera and Link UIs. **Status at HEAD `71eb427`:** OBS import, TikTok,
remote/dispatcher, VST3, browser, hotkeys, setup/auto-tune, themes, filters, Stats/Performance,
pre-flight, diagnostics and migration have shipped (`ui-qt/README.md`); soundboard **audio**, update
check, multiview/projector rendering, studio preview/transitions, the crash reporter, the vcam/Link
UIs and the benchmark tab are still absent. Source kinds need no stubs: all 16 variants use the same
JSON parser.

**Risks.** (1) `apply_settings` joins the render thread and restarts audio, refusing pipeline changes
while live (`:866-914`); surface that as a modal. (2) `ferrous_link::discovery::start_listening()` is
called by the app (`app/src/app.rs:413`), not `Engine::start`; the FFI must call it or Link discovery
is dead. `prefer_gpu_encoder` (`:380-401`) and `goxlr::detect` (`:417`) are also shell/setup policy.
(3) Qt 6.8's D3D12 RHI is non-default and less exercised; validate B on target GPUs. (4) Confirm no
controls/badges overlap the preview (airspace).
