# ferrous-ffi

The C ABI between the Qt shell and the Rust engine (Phase 1 of `docs/QT-ENGINE-ABI.md`).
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

The header is plain C with `extern "C"` guards and compiles as both MSVC C and C++.

## First call sequence (C++)

```cpp
#include "ferrous.h"

if (ferrous_abi_version() != FERROUS_ABI_VERSION) {
    // wrong DLL; refuse to continue
}
FerrousEngine* engine = ferrous_engine_create();  // blocks ~1 s; null on failure
if (!engine) {
    char message[512];
    ferrous_last_error(message, sizeof message);
    // report, then give up
}
// Push the profile/collection the shell loaded from %APPDATA%\Ferrous Studio:
ferrous_engine_apply_settings(engine, settings_json_utf8);
ferrous_engine_set_collection(engine, collection_json_utf8);
// ... see ferrous.h ...
// Before unloading the DLL:
ferrous_engine_destroy(engine);
```

`ferrous_engine_create` starts with `Settings::default()` and `SceneCollection::default()`. The
shell loads `profiles/*.json` and `collections/*.json` itself and pushes them through the two
JSON calls above (Phase 2 adds profile/library entry points).

## Ownership

| Value | Owner | Rule |
|---|---|---|
| `FerrousEngine*` | caller (C++) | Created by `ferrous_engine_create`; destroyed exactly once by `ferrous_engine_destroy`. Null is a no-op. The pointer is invalid afterwards. |
| `char*` returned by the ABI | Rust | Free with `ferrous_string_free`, exactly once. Never `free()` it in C/C++; never free it in Rust twice. |
| `ferrous_version_string()` | process (`'static`) | Do **not** free. Valid for the lifetime of the DLL. |
| `const char*` arguments | caller | Borrowed for the call only; Rust never keeps the pointer. Must be NUL-terminated UTF-8. |
| `FerrousEvent` | caller (by value) | Its `payload_json` (when non-null) is a separate Rust-owned string; free it with `ferrous_string_free`. |
| `uint8_t* dst` (preview) | caller | Rust only writes into the caller's buffer; no allocation crosses the boundary. |

`ferrous_engine_destroy` joins the render thread and finalises recordings. Never call
`FreeLibrary` while an engine (or its threads) may still be alive: destroy first. The engine also
must not be destroyed concurrently with another call on the same handle.

## Error handling

Every fallible call returns a `FerrousCode`. `FERROUS_OK` is 0; errors are negative:

| Code | Meaning |
|---|---|
| `FERROUS_E_INVALID` (-1) | Null pointer, malformed UTF-8, bad JSON, value out of range. Nothing changed. |
| `FERROUS_E_NOT_RUNNING` (-2) | Reserved for a stopped engine. |
| `FERROUS_E_BUSY` (-3) | Reserved for a refused pipeline change while live. |
| `FERROUS_E_ENGINE` (-4) | The engine failed; see the message. |
| `FERROUS_E_PANIC` (-5) | A Rust panic was caught; the call had no effect. |
| `FERROUS_E_UNSUPPORTED` (-6) | Not implemented in this Phase 1 slice. |
| `FERROUS_E_TIMEOUT` (-7) | Reserved. |
| `FERROUS_E_AGAIN` (-8) | No data ready yet. |

Messages are available two ways:

- `ferrous_engine_last_error(engine, &out)` — the most recent error recorded on that handle
  (Rust-owned string, free it). It is sticky: successful calls do not clear it.
- `ferrous_last_error(buf, cap)` — the calling thread's last error, copied into a caller buffer;
  returns the byte count, 0 when there is none. The message is cleared at the start of each
  call, so read it on the same thread immediately after a failure.

## Threading

- The handle is thread-safe; commands are serialised internally.
- Cheap calls (JSON getters, `ferrous_engine_scene_count`, status, event poll, preview pull) may
  run on the Qt GUI thread.
- Blocking calls (`ferrous_engine_create`, `ferrous_engine_apply_settings` when video/audio
  devices change, and in Phase 2 output starts) belong on a worker thread.
- `ferrous_engine_poll_event` is designed for a 60 Hz `QTimer` on the GUI thread; it never blocks
  and returns 0 when the queue is empty.
- `ferrous_preview_copy_rgba` may be polled on the render/GUI thread; it never blocks.

## What is live in this slice

Implemented against the real `ferrous_engine::Engine`:

- ABI/version strings (`ferrous_abi_version`, `ferrous_version_string`);
- `ferrous_engine_create` / `ferrous_engine_destroy`;
- `ferrous_engine_apply_settings` (full `Settings` JSON, may restart the pipeline);
- `ferrous_engine_set_collection` (validates, clamps `current`, pushes `Engine::set_scenes`);
- `ferrous_engine_settings_json`, `ferrous_engine_collection_json`,
  `ferrous_engine_scene_count`, `ferrous_engine_status_json`, `ferrous_engine_renderer`;
- error plumbing (`ferrous_engine_last_error`, `ferrous_last_error`, `ferrous_string_free`).

Clearly marked TODO stubs (declared with their final signatures, returning
`FERROUS_E_UNSUPPORTED`; `ferrous_preview_copy_rgba` returns `FERROUS_E_AGAIN` because the shell
polls it every frame):

- scene and source CRUD (`ferrous_scene_*`, `ferrous_source_*`);
- outputs (`ferrous_record_*`, `ferrous_stream_*`, `ferrous_replay_*`, `ferrous_vcam_*`,
  `ferrous_outputs_get_json`);
- preview (`ferrous_preview_set_config`, `_copy_rgba`, `_attach_hwnd`, `_resize`,
  `_set_visible`, `_detach`).

`ferrous_engine_poll_event` keeps the final `FerrousEvent` layout but always returns 0 in Phase 1
(draining `Engine::drain_events` is the Phase 2 change). No audio, callback, shared-texture or log
bridge entry points are exposed yet.

## Tests

```powershell
cargo test -p ferrous-ffi
cargo clippy -p ferrous-ffi --all-targets -- -D warnings
cargo fmt -p ferrous-ffi --check
```

The integration tests start real engines (render, audio and Link threads), serialised so they do
not stack; expect them to take a few seconds. They use in-memory defaults and do not read or write
`%APPDATA%\Ferrous Studio`.
