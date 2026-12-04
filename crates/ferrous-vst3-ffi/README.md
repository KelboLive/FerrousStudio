# ferrous-vst3-ffi

A C ABI over [`ferrous-vst3`](../ferrous-vst3) for the Qt shell (`ui-qt/`). It lists VST3
plugins, loads one, exposes its parameters and programs, and **embeds the plugin's own editor in
a window the shell owns**. The C header is checked in at
[`include/ferrous_vst3.h`](include/ferrous_vst3.h), so the shell needs no Rust toolchain to
compile against it.

| | |
|---|---|
| Library | `ferrous_vst3_ffi.dll` (+ import lib `ferrous_vst3_ffi.dll.lib`); also `staticlib` and `rlib` |
| Header | `include/ferrous_vst3.h` (C11 and C++17 clean, `extern "C"` guarded) |
| ABI version | `ferrous_vst3_abi_version() == 0x00010000` (`major << 16 \| minor`) |
| Editors | Windows only (`FERROUS_VST3_E_UNSUPPORTED` elsewhere); everything else works on all platforms |

## API at a glance

| Area | Functions |
|---|---|
| Meta | `ferrous_vst3_abi_version`, `ferrous_vst3_version_string`, `ferrous_vst3_last_error`, `ferrous_vst3_string_free` |
| Enumerate | `ferrous_vst3_default_search_paths_json`, `ferrous_vst3_scan_json`, `ferrous_vst3_scan_ex_json` |
| Instance | `ferrous_vst3_plugin_load`, `_destroy`, `_name`, `_save_state` |
| Parameters | `ferrous_vst3_plugin_params_json`, `_get_param`, `_set_param` |
| Programs | `ferrous_vst3_plugin_programs_json`, `_set_program` |
| Editor | `ferrous_vst3_plugin_has_editor`, `ferrous_vst3_editor_open`, `_close`, `_is_open`, `_get_size`, `_can_resize`, `_set_size`, `_set_dpi_scale` |

Rich values are JSON strings:

```jsonc
// scan_json / scan_ex_json (cached and loaded count *bundles*; has_editor is null until learned)
{"plugins":[{"path":"C:\\...\\EQ.vst3","cid":"ABCD...32 hex","name":"EQ","vendor":"Acme",
             "category":"Fx|EQ","has_editor":true}],
 "errors":[{"path":"C:\\...\\Broken.vst3","message":"..."}],   // a bad bundle never fails the scan
 "cached":12,"loaded":1,"total":13,"cancelled":false,"elapsed_ms":1.8}
// params_json: value/default are normalised 0..1; steps: 0 continuous, 1 toggle, n = n+1 steps
[{"id":0,"name":"Gain","units":"dB","steps":0,"default":0.5,"value":0.25,"display":"-6.0 dB","read_only":false,"is_bypass":false}]
// programs_json: param_id is null when the plugin has no programs
{"param_id":3,"current":0,"list_name":"Factory","programs":["Init","Warm","Bright"]}
```

User presets are plugin **state strings**: `ferrous_vst3_plugin_save_state` returns one; pass it to
`ferrous_vst3_plugin_load` (its `state` argument) to restore.

## Incremental scanning and the cache

`ferrous_vst3_scan_json` is cache-aware: the scan walks the folders, and for every bundle whose
payload binary is unchanged (same size and write time) it publishes the classes from the cache
**without loading the DLL**. Only new or changed bundles are loaded; a bundle that disappeared is
pruned from the cache. `Plugin::load` still loads the module, so a cached plugin is fully usable —
the load just happens when it is instantiated rather than when it is listed.

`ferrous_vst3_scan_ex_json` adds the knobs the Vst3 panel wants:

```c
static void on_progress(void *user, uint32_t scanned, uint32_t total) { /* worker thread */ }
static int32_t should_cancel(void *user) { return app_is_quitting() ? 1 : 0; }

char *json = NULL;
FerrousVst3Code code = ferrous_vst3_scan_ex_json(paths_json, /*cache*/ NULL, /*use_cache*/ 1,
                                                 on_progress, this, should_cancel, this, &json);
```

* `cache_path` — share one file between processes that scan the same folders; `NULL` is the
  settings folder (`%APPDATA%\Ferrous Studio\vst3-plugins.cache.json`, `FERROUS_CONFIG_DIR` and
  `FERROUS_VST3_CACHE` honoured).
* `use_cache == 0` forces a full rescan (every bundle loaded) and rewrites the cache.
* `on_progress` runs before the first bundle and after each one, so the panel can show
  `scanned / total`.
* `should_cancel` is polled **between** bundles (a `LoadLibrary` is never interrupted). The scan
  returns what it finished with `cancelled: true`, and keeps the cache it built: the next call
  resumes instead of starting over.

The cache is an optimisation, never a source of truth: versioned (a mismatch is ignored), bounded
(512 entries / 512 KiB, newest kept), written atomically, invalid entries dropped one by one, and
a failed load is **never** cached (the next scan retries it). `has_editor` is learned when a plugin
is instantiated (`plugin_load`) and is `null` in the scan output until then.

Measured with `cargo run --release -p ferrous-vst3 --example scan_bench -- <folder>` (8 copies of
the workspace test plugin, then the real `MJUCjr.vst3`):

| Folder | Cold (all loaded) | Warm (all cached) |
|---|---|---|
| 8 test bundles | 5.1 ms | 0.75–0.85 ms |
| `C:\Program Files\Common Files\VST3` (1 real plugin) | 6.8–11.0 ms | 0.15–0.31 ms |

A warm scan does no `LoadLibrary`, so a plugin that would crash while being listed cannot crash a
warm rescan; the panel's rescan is a folder walk plus one small file read.

## Threading: GUI-thread affinity

A VST3 view must be created, attached, resized and removed on the thread that owns its parent
window. In the Qt shell that is the **GUI thread**.

* `ferrous_vst3_editor_*` **must** be called on the thread that owns the parent `HWND`. The
  resize callback runs on that thread too, from inside a call into the plugin.
* `scan_json` / `scan_ex_json` load only the bundles that changed (the rest come from the cache),
  but still load plugin binaries into the process. Run them on a worker thread (or in a helper
  process: a misbehaving plugin can still crash its host).
* Other plugin calls are serialised by an internal lock; plugins expect the GUI thread for
  parameter edits, so prefer it.
* Do not call `editor_close` or `plugin_destroy` from inside the resize callback.

## Ownership and errors

* `FerrousVst3Plugin*` is created by `plugin_load` and released exactly once by `plugin_destroy`
  (null is accepted). Destroying a plugin closes its editor first.
* Every `char*` the library **returns** is Rust-allocated: release it with
  `ferrous_vst3_string_free`, never `free()`. `ferrous_vst3_version_string` is static: do not free.
  Every `const char*` you **pass** is borrowed for the call only (NUL-terminated UTF-8).
* Fallible calls return `FerrousVst3Code`: `FERROUS_VST3_OK` (0) or a negative `FERROUS_VST3_E_*`.
  The message is in `ferrous_vst3_last_error()` (thread-local, cleared by the next fallible call).
* Every entry point is wrapped in `catch_unwind`: a Rust panic becomes `FERROUS_VST3_E_PANIC` and
  never reaches C++.

## Qt integration steps

1. **Add the library.** Build `cargo build -p ferrous-vst3-ffi --release`; link
   `ferrous_vst3_ffi.dll.lib`, ship `ferrous_vst3_ffi.dll` next to the exe, and add
   `crates/ferrous-vst3-ffi/include` to the include path. Check
   `ferrous_vst3_abi_version() == 0x00010000` at startup and refuse a mismatch.
2. **Enumerate** on a worker thread (`QtConcurrent::run`): call `ferrous_vst3_scan_json(nullptr,
   &json)`, parse with `QJsonDocument`, then `ferrous_vst3_string_free(json)`. The call is
   incremental, so a rescan after installing one plugin loads only that plugin. Use
   `ferrous_vst3_scan_ex_json` when the worker should report `scanned / total` or be cancellable
   (e.g. when the dock closes mid-scan); it returns the same JSON plus the `cached`/`loaded`
   counts and `cancelled`.
3. **Load** with `ferrous_vst3_plugin_load(path, cid, 48000.0, 480, state, &plugin)`. On failure read
   `ferrous_vst3_last_error()`.
4. **Give the editor a native host widget.** Make a plain `QWidget` (no layout) and call
   `setAttribute(Qt::WA_NativeWindow)` so it has its own `HWND`; `winId()` is that handle. The
   plugin creates its child window inside it.
5. **Open** on the GUI thread, after the widget is shown, passing `0` for `dpi_scale` to read the
   window's DPI (or `devicePixelRatioF()`):

   ```cpp
   static void onPluginResize(void* user, int32_t w, int32_t h) {
       auto* self = static_cast<PluginEditorHost*>(user);   // already on the GUI thread
       const qreal dpr = self->devicePixelRatioF();
       self->setFixedSize(qRound(w / dpr), qRound(h / dpr)); // sizes are device pixels
   }

   FerrousVst3Size size{};
   if (ferrous_vst3_editor_open(m_plugin, reinterpret_cast<void*>(winId()), 0.0,
                                &onPluginResize, this, &size) == FERROUS_VST3_OK) {
       const qreal dpr = devicePixelRatioF();
       setFixedSize(qRound(size.width / dpr), qRound(size.height / dpr));
   }
   ```
6. **Resize.** If `ferrous_vst3_editor_can_resize()` is 1, forward `resizeEvent` as
   `ferrous_vst3_editor_set_size(plugin, w * dpr, h * dpr, &applied)` and resize the widget to
   `applied`. Fixed-size editors ignore it. Plugin-requested sizes arrive through the callback.
7. **DPI changes** (window moved to another monitor): on `QEvent::DpiChange` /
   `QWindow::screenChanged` call `ferrous_vst3_editor_set_dpi_scale(plugin, devicePixelRatioF())`,
   then re-read `ferrous_vst3_editor_get_size` and resize the widget. `E_UNSUPPORTED` means that
   plugin cannot rescale: keep its size.
8. **Close.** In the host widget's destructor (or `closeEvent`), call `ferrous_vst3_editor_close`
   before the widget is destroyed, and `ferrous_vst3_plugin_destroy` when the plugin is removed from
   the chain. Never destroy the widget while the editor is open.

Parameters: show them from `params_json`, write with `set_param`. Edits made inside the plugin's
editor reach the audio processor on their own; poll `params_json` (or `get_param`) on a timer to
mirror them in Qt controls. Programs: list from `programs_json`, select with `set_program`.

### Known risks (from `docs/QT-UI-INVENTORY.md`, risk #7)

Native plugin windows live outside Qt's compositor: expect focus, keyboard-routing (some plugins
want `WM_KEYDOWN`) and z-order quirks, and per-monitor DPI differences between plugins. Embedding
in a native child widget as above is the recommended shape; if a specific plugin misbehaves the
shell can host it in a separate top-level window, which this ABI also supports (pass that
window's `HWND`).

## Relationship to `ferrous-vst3`

This crate uses the `ferrous-vst3` public API for scanning, parameters, state and the audio
processor, so an edit in the editor is the same edit the engine hears. It needs the plugin's edit
controller to create the editor view, which `ferrous-vst3` did not expose, so that crate gains one
additive accessor, `Plugin::edit_controller()` (no behaviour change). The scan cache and the
incremental scanner live in `ferrous-vst3` (`cache`, `scan::scan_dirs`) and are driven by
`ferrous_vst3_scan_ex_json`; `ferrous_vst3::scan` (one bundle, always loaded) and the existing top-level
editor window (`Plugin::open_editor`) are untouched.

## Regenerating the header

```
cargo install cbindgen --locked          # 0.29 generated the committed header
cd crates/ferrous-vst3-ffi
cbindgen --config cbindgen.toml --crate ferrous-vst3-ffi --output include/ferrous_vst3.h
```

## Tests

```
cargo test -p ferrous-vst3                        # scan/cache behaviour, real test bundles
cargo test -p ferrous-vst3-ffi
cargo clippy -p ferrous-vst3 -p ferrous-vst3-ffi --all-targets -- -D warnings
cargo fmt -p ferrous-vst3 -p ferrous-vst3-ffi -- --check
cargo run --release -p ferrous-vst3 --example scan_bench -- <plugin-folder>   # cold/warm timing
crates\ferrous-vst3-ffi\tests\header\check.bat      # MSVC: header as C11 and C++17, link, run
```

* `ferrous-vst3` unit tests cover the cache itself: round trip, changed stamp misses, corrupt and
  foreign files, one bad entry/class dropped, entry and byte bounds, pruning, and that an
  unchanged cache is not rewritten.
* `ferrous-vst3/tests/scan_cache.rs` scans real copies of `vst3-test-gain`: cold scan caches, warm
  scan loads nothing (asserted by the `cached`/`loaded` counts), changed bundle re-read, removed
  bundle pruned, corrupt cache ignored, failed loads never cached, cancel mid-scan partial and
  resumable, and the learned editor hint.
* `src/*` unit tests drive the editor host against a mock `IPlugView` (attach, content scale,
  constraints, plugin-initiated resize, double close). These run on every platform.
* `tests/abi.rs` drives the C ABI against the workspace's real `vst3-test-gain` plugin: scan
  (including a broken bundle), load failures, parameters, state round-trip, programs, null
  handles, and editor error paths.
* `tests/scan_cache.rs` covers the cache-aware scan through the ABI: cold then warm counts, forced
  rescan, progress callbacks, cancellation returning partial results and the next scan resuming,
  a bad cache path, and that `scan_json` still returns the original fields.
* `tests/header.rs` compiles `smoke.c`/`smoke.cpp` with `cc`/`c++` (-Wall -Wextra -Wpedantic
  -Werror), links against the built library and runs them. `check.bat` does the same with MSVC.

The test plugin has no editor and no programs, so the real attach path (a plugin's own HWND child
window) is covered only by the mock view plus a manual Windows check with a real plugin.
