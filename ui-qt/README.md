# Ferrous Studio — Qt 6/QML shell (connected vertical slice)

First connected slice of the Qt Quick shell on branch `ui/modern-shell`. It
loads the real `ferrous_ffi.dll`, creates a live `FerrousEngine`, uses the
99-check parity theme from `qt-theme-spike/`, and hosts the production preview:
a **shared D3D11 texture imported into the Qt Quick scene graph** inside
`previewArea`. The old **native child-HWND preview** remains as a diagnostic
fallback behind the toolbar toggle.

The shell still starts and renders without the DLL: the engine chip reports
`engine: not built`, the preview keeps rendering its local shared texture, and
every other control works.

- Window: 1440 × 860 (min 1100 × 700), Qt **6.8.3 msvc2022_64**, Release.
- Renderer: QRhi **Direct3D11**, set explicitly before the first window.
- Theme: `Theme.qml` singleton copied from the theme spike (Graphite, Studio
  Glass, Broadcast; glass levels 0/1/2; exact `theme.rs` tokens) plus
  `GlassBackdrop.qml` for the static Studio Glass blobs. `1`/`2`/`3` switch
  palettes; the toolbar has the same buttons and `S`/`L`/`F` glass levels.
- Engine: `EngineBridge` resolves every FFI symbol explicitly, checks
  `FERROUS_ABI_VERSION`, starts the engine with `ferrous_engine_start_async`,
  applies settings with `ferrous_engine_apply_settings_async`, polls
  `ferrous_engine_poll_event` from a 50 Hz GUI timer, keeps the last 100 events
  in memory, and destroys the handle before the DLL is released. Older DLLs
  without the async entry points fall back to the original synchronous path.
- Preview: `SharedPreviewController` + `VideoProducer` + `TextureItem` render
  off-Qt into an NT-handle texture and draw it as a normal `QSGSimpleTextureNode`.
  `PreviewController` still owns the optional child-HWND/swap-chain fallback.

## Build

From the repository root, in a VS 2022/2026 x64 developer prompt:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64
cmake --build ui-qt\build
```

The target is `ferrous_qt`; the executable is `ui-qt\build\ferrous_qt.exe`.
MSVC builds with `/W4 /permissive- /utf-8 /WX`; the current source is
warning-clean. `textureitem.cpp` links `Qt6::GuiPrivate` for the semi-public
QRhi headers, the same as `qt-texture-spike/`.

Build the engine DLL first (or use an existing `target\release\ferrous_ffi.dll`):

```bat
cargo build --release -p ferrous-ffi
```

CMake copies `target\release\ferrous_ffi.dll` next to the exe after linking
when it exists. Manual copy is equivalent:

```bat
copy /Y target\release\ferrous_ffi.dll ui-qt\build\
```

## Deploy and run

```bat
D:\Qt\6.8.3\msvc2022_64\bin\windeployqt.exe --release --qmldir ui-qt ^
      ui-qt\build\ferrous_qt.exe
ui-qt\build\ferrous_qt.exe
```

`windeployqt` must deploy `Qt6QuickEffects.dll` as well now: `PreviewPanel.qml`
imports `QtQuick.Effects` for the rounded-corner mask.

`build\` is generated and git-ignored. Keep the generated `build\FerrousShell`
QML module directory next to the exe when copying the executable to another
staging directory; the engine DLL is optional, the QML module is not.

To see Qt/QML diagnostics from the GUI-subsystem exe:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe 2> ui-qt\build\stderr.log
```

## Preview paths

### Default: shared texture through the Qt scene graph

`SharedPreviewController` owns a `VideoProducer`. The producer runs a
`std::thread` with its own `ID3D11Device`/context and a 60 Hz target. It creates
a `B8G8R8A8_UNORM` texture with:

```cpp
desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE |
                 D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
```

It draws a moving gradient (plus orientation bars and a moving sweep) and
publishes a duplicated NT handle. `TextureItem::updatePaintNode()` runs on the
scene-graph render thread, opens that handle on Qt's D3D11 RHI device with
`OpenSharedResource1()`, wraps it with `QRhiTexture::createFrom({native, 0})`
and `QQuickWindow::createTextureFromRhiTexture()`, and draws it in a
`QSGSimpleTextureNode` with `setOwnsTexture(false)` and linear filtering.

Synchronisation is a DXGI keyed mutex:

```text
producer: AcquireSync(0) -> draw -> ReleaseSync(1)
consumer: AcquireSync(1) -> sample -> ReleaseSync(0)
```

The consumer acquires in `QQuickWindow::beforeRendering` and releases in
**`afterFrameEnd`**, not `afterRendering`. `afterRendering` fires after command
recording but before submission; releasing there lets the producer overwrite
the texture before Qt's GPU samples it and produced black frames in the spike.
`afterFrameEnd` is after submission.

The item also calls `window()->update()` from its 16 ms precise timer while
visible. Qt Quick's render loop can idle when nothing animates, which would
starve both sides. The producer has a watchdog that reclaims key 0 when no
consumer is attached, so a hidden window cannot wedge it.

Sizing is physical pixels:

```cpp
pixelSize = round(item.width() * window()->effectiveDevicePixelRatio()),
            round(item.height() * window()->effectiveDevicePixelRatio())
```

`TextureItem::geometryChange()` reacts to the `SplitView` and window resizes;
the producer recreates its shared texture, increments the generation, and the
item imports the new handle. Old native textures stay in a retired list for the
node lifetime so an in-flight GPU frame cannot sample freed memory.

Rounded clipping is done in QML, not with `SetWindowRgn`: the texture layer is
rendered through a `MultiEffect` whose `maskSource` is a rounded `Rectangle`.
The QML preview item therefore clips like any other scene-graph content, with
anti-aliased corners and normal popup/overlay composition.

UV orientation needs no flip: D3D's `v=0` is the top row, and
`QSGSimpleTextureNode` uses top-left window coordinates. The green top edge,
red bottom edge, yellow top-left corner, white left edge and black right edge
are visible in every texture screenshot.

### Fallback: native child HWND (toolbar toggle)

`PreviewController` parents a hidden `WS_CHILD | WS_CLIPSIBLINGS` HWND to the Qt
window, maps `previewArea`'s scene rect × effective DPR to physical pixels,
clips it with `SetWindowRgn`, shows it only after the first D3D11 Present, and
tracks window and `SplitView` resizes. `D3DRenderer` owns a flip-discard
swapchain on its own render thread.

The toolbar button **Child HWND fallback** toggles this path
(`root.nativeFallback`). The default is unchecked: shared texture. When it is
enabled, the shared path is paused and the QML texture layer is hidden; when it
is disabled, the child is hidden and the shared producer resumes. The preview
header shows a matching **SHARED TEXTURE (DEFAULT)** / **NATIVE CHILD
(FALLBACK)** chip.

### Overlays over the texture

`PreviewPanel.qml` adds both a QML `Popup` and an in-scene `ComboBox` on top of
`previewArea`. The ComboBox sets `popup.popupType = Popup.Item`, so its
dropdown is part of the same window and scene graph rather than a separate
top-level. Both are covered by `--verify` screenshots.

## Engine DLL lookup order

`EngineBridge` checks, in order:

1. **`FERROUS_FFI_DLL`** (or the `FERRROUS_FFI_DLL` spelling from the task
   brief): a full DLL path or a directory; a directory gets
   `\ferrous_ffi.dll` appended;
2. `<directory of ferrous_qt.exe>\ferrous_ffi.dll`;
3. `<exe dir>\..\..\target\release\ferrous_ffi.dll` (Cargo output when running
   from `ui-qt/build`).

It loads at most the first existing candidate. The DLL must export
`ferrous_abi_version`; a value other than `0x00010000` is refused. A missing or
incomplete DLL is never fatal. Toolbar and status bar report one of:

| Status | Meaning |
|---|---|
| `engine: not built` | No DLL found. The shell is fully usable. |
| `engine: ABI missing` | A DLL loaded but `ferrous_abi_version` is absent. |
| `engine: ABI invalid` | `ferrous_abi_version()` returned 0. |
| `engine: ABI mismatch` | The DLL ABI is not this shell's `0x00010000`. |
| `engine: ABI incomplete` | ABI matches but a required entry point is missing. |
| `engine: create failed` | `ferrous_engine_create()` / `start_async()` returned null. |
| `engine: starting…` | Async start is in flight; waiting for `FERROUS_EV_ENGINE_STARTED`. |
| `engine: applying…` | Async settings apply is queued/in flight; waiting for `FERROUS_EV_SETTINGS_APPLIED`. |
| `engine: start failed` | The completion event reported a failed async start. |
| `engine: GPU · v1.1.6 · N scene(s)` | The engine is live; renderer family, version and scene count. |

`ready` is only set by the `FERROUS_EV_ENGINE_STARTED` completion event (or by
the synchronous fallback after `ferrous_engine_create`). `state` is one of
`absent`, `loaded`, `starting`, `running`, `applying`, `busy` or `failed`.

The full tooltip/status bar adds the engine version, ABI, full renderer string,
lifecycle state, scene count, settings/collection apply results, event counts,
last event, last error and DLL path.

## Engine lifecycle in this slice

On startup `EngineBridge::probe()`:

1. resolves `ferrous_abi_version`, `ferrous_version_string`,
   `ferrous_engine_create`/`_destroy`, `_apply_settings`,
   `_apply_settings_async`, `_settings_json`, `_set_collection`,
   `_collection_json`, `_scene_count`, `_status_json`, `_last_error`,
   `_renderer`, `_poll_event`, `ferrous_string_free`, `ferrous_last_error`.
   `start_async`, `apply_settings_async` and `poll_event` are optional; a
   pre-async DLL falls back to the blocking `create`/`apply_settings` path;
2. checks the ABI against `FERROUS_ABI_VERSION` (`0x00010000`);
3. calls `ferrous_engine_start_async()`, which returns immediately. The status
   chip reads `engine: starting…`, `ready` stays false, and no engine-dependent
   call is made until the completion event arrives;
4. polls `ferrous_engine_poll_event()` every 20 ms (50 Hz) on the GUI thread,
   up to 64 events per tick. `FERROUS_EV_ENGINE_STARTED` sets `ready`/`running`
   and logs the startup timeline; `..._ENGINE_START_FAILED` records the payload
   as `lastError` and leaves the shell usable;
5. on `ENGINE_STARTED`, reads `ferrous_engine_settings_json()`, writes that
   document to `%TEMP%\ferrous-qt-shell-settings.json`, and queues the same
   complete JSON with `ferrous_engine_apply_settings_async()`. The status chip
   reads `engine: applying…` until `FERROUS_EV_SETTINGS_APPLIED` or
   `..._SETTINGS_FAILED`. It never reads or writes the user's live profile;
6. after the settings completion, reads `ferrous_engine_collection_json()` and
   re-applies it through `ferrous_engine_set_collection()` as an idempotent
   smoke test. `FERROUS_E_BUSY`/`FERROUS_E_AGAIN` schedule a short retry instead
   of failing the UI;
7. polls `status_json` at 1 Hz for renderer/fps/scene count and the `state` /
   `ready` fields. Polling is non-blocking: `state:"busy"` is reported rather
   than waiting, and the state machine never flips `ready` before the start
   event;
8. on shutdown (or Re-scan) stops both timers first, then calls
   `ferrous_engine_destroy()` before the `QLibrary` is released. `destroy`
   joins an in-flight async start/apply, so Re-scan and close are safe during
   `starting`/`applying`; the join is synchronous and is logged with its
   elapsed time.

### Events

Each polled `FerrousEvent` is copied into the bounded in-memory log (last 100
lines). Info events are emitted as `qInfo` + a toast; errors, failed starts and
failed settings are `qWarning` and keep the toast red. The status bar shows the
current `state`, total event count, dropped count and the last event, e.g.:

```text
engine: GPU · v1.1.6 · 1 scene · state: running · ready · events: 2
event: settings_applied · settings applied
```

Handled event codes: `INFO`, `ERROR`, `ENGINE_STARTED`, `ENGINE_START_FAILED`,
`SETTINGS_APPLIED`, `SETTINGS_FAILED`, `EVENTS_DROPPED`, plus the reserved
`OUTPUT_*`, `SOURCE_ERROR`, `PREVIEW_READY` and `DEVICE_LOST` kinds (the latter
records `lastError`). `EVENTS_DROPPED` parses the payload's `dropped` count,
adds it to the status-bar counter and logs one coalesced warning. Other error
codes handled gracefully: `FERROUS_E_BUSY` (-3) and `FERROUS_E_AGAIN` (-8)
retry settings/collection work; `FERROUS_E_NOT_RUNNING` (-2) is shown as a
sticky start failure; `FERROUS_E_INVALID` (-1) rejects malformed settings JSON
before it is queued.

`ferrous_engine_last_error()` is polled every second. It is sticky by design,
so a cleared error does not disappear from the engine; the UI simply shows the
current message (empty in the normal run).

## Verification (this run)

Built with MSVC 19.52 (VS 18) / Qt 6.8.3 / CMake 4.5.1 / Ninja at Release; the
`/W4 /WX` build is warning-clean. `windeployqt --release --qmldir ui-qt`
deployed the runtime into `ui-qt\build`, including `Qt6QuickEffects.dll`.

Command used for the evidence runs:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

`--verify-dir <path>` selects the screenshot/log directory (the default is
`<exe dir>\verify`). `--bench` is a no-capture cadence run: it logs for 8 s and
quits. Two lifecycle stress hooks are available for the shutdown checks below:
`--rescan-after <ms>` calls `EngineBridge::probe()` at that time (including
while an async start/apply is in flight) and `--quit-after <ms>` quits the
event loop at that time. Both are ignored unless present.

The engine status shown in the toolbar/status bar was:

```text
engine: GPU · v1.1.6 · 1 scene
state: running · ready · events: 2
event: settings_applied · settings applied
```

Engine and event calls in `ui-qt\build\verify\run.log` (none returned an error):

```text
[engine] async entry points: start_async | apply_settings_async | poll_event
[engine] start_async returned in 0 ms; waiting for FERROUS_EV_ENGINE_STARTED
[startup] ENGINE_STARTED observed at 238 ms from app start (start_async requested at 2 ms; completion within 236 ms) | 3 ms after window show (window shown at 235 ms)
[startup] first frame after 19 ms from window show | 256 ms from app start
[engine] settings document: ...\Temp\ferrous-qt-shell-settings.json 2150 bytes
[engine] apply_settings_async queued ( 2150 bytes)
[event] engine_started · engine started
[engine] apply_settings_async completed (SETTINGS_APPLIED)
[engine] set_collection (defaults) -> OK
[event] settings_applied · settings applied
```

### Startup timing (no ~1 s GUI stall)

`EngineBridge` starts its app clock in the constructor, logs the point where the
QML root is shown, the first `frameSwapped`, and the `ENGINE_STARTED` event on
the same timeline (`run.log`, this run):

```text
[startup] window shown at 235 ms from app start
[startup] ENGINE_STARTED observed at 238 ms from app start (start_async requested at 2 ms; completion within 236 ms) | 3 ms after window show (window shown at 235 ms)
[startup] first frame after 19 ms from window show | 256 ms from app start
```

The window is visible after ~0.24 s and presents its first frame 19 ms later; the
engine completion was already queued when the window was shown (upper bound
236 ms after the request, including the ~0.24 s QML load). The async settings
apply then runs without blocking the GUI. Compare the previous slice, where
`ferrous_engine_create()` ran on the GUI thread and pushed the first window out
by roughly a second.

### Async lifecycle / shutdown stress

`--quit-after 50` (quit just after the first frame) and
`--rescan-after 5 --quit-after 600` (destroy and re-create while the async start
was in flight) both exited 0. Re-scan stopped the poll timer, called
`ferrous_engine_destroy()`, and logged the join before loading/resolving the
DLL again:

```text
[test] re-scan after 5 ms (async work may be in flight)
[engine] destroying handle 0x... (destroy joins any in-flight async start/apply)
[engine] destroy/join returned in 4959 ms
[engine] loaded ...\ui-qt\build\ferrous_ffi.dll
[engine] start_async returned in 0 ms; waiting for FERROUS_EV_ENGINE_STARTED
```

The join is inherently synchronous (the DLL stops render/audio/Link and joins
its worker), so Re-scan and process exit can pause for several seconds when it
lands mid-start; correctness is preserved and no call touches the handle after
destroy. The normal `--verify` exit (engine already running, no work in flight)
joined in 53 ms and exited 0.

### Screenshots

Current run (DPR 1.0), `ui-qt\build\verify\` (earlier `dpr100\`/`dpr125\`
directories keep the same capture set for reference):

| File | Shows |
|---|---|
| `01-default-texture.png` | Default shared-texture preview, Graphite, engine chip, orientation bars, ComboBox/Popup overlays, and the live `settings_applied` event toast + `state: running · ready` status bar |
| `02-popup-over-texture.png` | **Key image**: QML `Popup` fully visible over the imported BGRA8 texture |
| `03-combobox-over-texture.png` | **Key image**: in-scene ComboBox dropdown covering the texture |
| `04-studio-glass-texture.png` | Studio Glass palette, glass levels S/L/F, shared texture still live |
| `05-broadcast-texture.png` | Broadcast red-tally shell, shared texture |
| `06-window-resize.png` | Window resized to 1280 × 760; texture recreated |
| `07-splitter.png` | Controls widened to 420 px; texture recreated |
| `08-texture-restored.png` | Restored 1440 × 860 shell; texture back to 810 × 456 |
| `09-native-child-fallback.png` | Toolbar fallback: native child HWND + swapchain, QML overlay hidden |
| `10-native-child-only.png` | Fallback child HWND only, rounded `SetWindowRgn` corners |
| `11-engine-loaded.png` | Restored shared texture after switching back; engine status loaded |
| `12-engine-ready-events.png` | **Async/event evidence**: toolbar engine chip, status bar `state: running · ready`, `events: 2`, `event: settings_applied · settings applied` (the toast shows the same text live) |

DPR 1.25 (run with `QT_SCALE_FACTOR=1.25`), `ui-qt\build\verify\dpr125\`:
the original eleven states, captured at full physical resolution (1816 × 1114
for the full frame). Logs confirm exact physical sizes:

```text
item 810 x 455.625 @ DPR 1.25  -> texture 1013 x 570
item 816 x 459     @ DPR 1.25  -> texture 1020 x 574   (window resize)
item 814 x 457.875 @ DPR 1.25  -> texture 1018 x 572   (SplitView)
```

### Measured frame cadence

No-capture run, `ui-qt\build\verify\bench.log` (`--bench`, 8 s):

```text
producerFPS = 59.95 .. 60.95
qtFPS       = 60 .. 77     (frames present per 1 s window)
frames      = 484 in 8 s   (~60.5 fps)
texture     = 810 x 456 BGRA8 (item 810 x 455.625 @ DPR 1.0)
skipped     = 0
exit code   = 0
```

During the scripted `--verify` run, producer FPS is `59.0 .. 61.1` at DPR 1.0
and `55.5 .. 64.6` at DPR 1.25; the spread comes from `PrintWindow` readbacks,
not the preview loop. The native fallback measures `60.0 .. 61.0` fps once its
stats tick catches up.

### Clean shutdown

Both `--verify` and `--bench` exit with code 0. The sequence is:

```text
[preview] window Close event: tearing down before Qt destroys the parent
[preview-d3d] render thread stopped after N frames
[preview] destroyed child HWND
[preview] shutdown complete (child and swap chain gone)
[texture] ~TextureNode ...
[texture] node clear: detach QSGTexture (leak at exit)
[texture] ~TextureNode done
[texture] sceneGraphInvalidated
[texture] releaseResources called
[texture] ~TextureItem
[producer] render thread stopped after M frames (0 skipped)
[engine] destroying handle ... (destroy joins any in-flight async start/apply)
[engine] destroy/join returned in 53 ms
```

Exit is 0 in both modes. The join took 53 ms with the engine idle in `--verify`
and up to ~5 s in the `--rescan-after`/`--quit-after` stress runs where the
handle was destroyed mid-start; `destroy` is the only call allowed after
shutdown starts, and the handle pointer is nulled immediately afterwards.

The `ReleaseSync(0)` happens in `afterFrameEnd` for every frame. At process
exit Qt 6.8 deletes the item's QSG node before `releaseResources()` and before
`sceneGraphInvalidated`; deleting the `QSGTexture` in `~TextureNode` would call
into a destroyed QRhi and crash, so the node detaches the wrapper without
deleting it (one small CPU wrapper leaked at process exit). The opened
`ID3D11Texture2D` and keyed mutex are released. This is the same deliberate
trade-off as `qt-texture-spike/`; production should release the wrapper from a
render-thread job scheduled before RHI teardown.

## Source layout

```
ui-qt/
  CMakeLists.txt           qt_add_executable + qt_add_qml_module (URI FerrousShell)
  main.cpp                 D3D11 RHI, font, EngineBridge, controllers, --verify/--bench, shutdown hooks
  enginebridge.h/.cpp      explicit FFI resolution, ABI check, async lifecycle, 50 Hz event poll, log
  sharedpreviewcontroller.* owns VideoProducer, exposes preview stats to QML
  videoproducer.*          off-Qt D3D11 producer, shared NT handle + keyed mutex
  textureitem.*            QQuickItem + QSGSimpleTextureNode, RHI import, resize/DPR
  previewcontroller.*      optional child-HWND lifecycle, DPI mapping, region
  d3drenderer.*            D3D11 flip-discard gradient render thread (fallback)
  Theme.qml                pragma Singleton, three palettes, glass levels, tokens
  GlassBackdrop.qml        cached Canvas bg + 3 static Glass blobs
  Main.qml                 1440x860 window, SplitView, preview-mode switch, verify run
  Toolbar.qml              brand, scene, theme/glass, FPS/engine chips, fallback toggle
  ScenesPanel.qml          left 240 px Scenes dock
  SceneRow.qml             reusable scene row
  PreviewPanel.qml         previewArea + TextureItem + rounded mask + overlays
  ControlsPanel.qml        right dock, three tabs
  ParamRow.qml             label + value + slider row
  MixerPanel.qml           bottom strip, six channels + master
  ChannelStrip.qml         reusable fader/meter/M-S strip
  FerrousButton.qml        flat button with HoverHandler + 90 ms animation
  TabBtn.qml               underline tab delegate
  StatusBar.qml            engine/state/events/error/path/preview/theme/size
```

## Known limits

- **One shared texture, one keyed mutex.** Correct and simple, but the render
  thread blocks up to 16 ms for the producer and a paused producer can starve
  the consumer for one frame. Production should use 2–3 shared textures with a
  shared fence (or per-buffer keyed mutexes) so neither side waits.
- **Same adapter required.** `OpenSharedResource1` fails if the producer and
  Qt pick different adapters. The producer logs its LUID; device-lost/adapter
  recovery is not implemented.
- **Synthetic gradient, not engine video.** The producer is a local 60 Hz
  gradient. The FFI preview entry points are still Phase 1 stubs; the same
  `VideoProducer`/`TextureItem` boundary can later receive decoded frames
  (NV12/P010 through a YUV→RGB step, then BGRA8/RGBA16F).
- **RGBA16F is imported but SDR-composited.** `SharedPreviewController` can
  switch formats (`setFormat("rgba16f")`), but the Qt swapchain remains SDR; HDR
  needs Qt's `QSG_RHI_HDR` path and color-space work.
- **Exit wrapper detach.** One `QSGTexture` wrapper is intentionally not
  deleted at process exit (see Clean shutdown). The native texture and mutex
  are released.
- **Child-HWND fallback airspace** (hard Win32 limitation): when the fallback is
  active, the native preview sits above all QML siblings. Popups, tooltips, drag
  handles and hover effects over `previewArea` are hidden behind it, and clicks
  inside it bypass QML. Rounded corners come from `SetWindowRgn` and are
  hard-aliased; there is no per-pixel alpha. The fallback is therefore a
  diagnostic/bring-up path, not the production preview.
- **Fallback gradient differs.** `D3DRenderer` draws a smooth two-colour
  gradient without the shared path's orientation bars or sweep, so the two
  paths are not pixel-identical by design.
- **Re-scan/exit join is synchronous.** `ferrous_engine_destroy()` joins the
  async worker and stops render/audio/Link. When Re-scan or close lands during
  `starting`/`applying`, the GUI thread can pause for several seconds (measured
  ~5 s mid-start in this environment; 53 ms when idle). Correctness is
  preserved; a background destroy plus a "restarting" placeholder would keep
  the UI animating during that join.
- Settings are the engine defaults, recorded to `%TEMP%` and pushed back; the
  shell does not read `%APPDATA%\Ferrous Studio` yet. The egui and Qt shells
  must not share a live profile once real profile loading lands.
- The Mixer, Controls and scene list are still visual placeholders; only the
  engine lifecycle/status and the preview paths are wired.
- Screenshots are SDR `PrintWindow` captures at DPR 1.0 and forced DPR 1.25;
  mixed-DPI multi-monitor moves were not exercised in this slice.
- The engine status renderer string is populated by the engine's render thread
  shortly after create; the first chip text can read
  `engine: running · v1.1.6 · 1 scene` for under a second before it becomes
  `engine: GPU · v1.1.6 · 1 scene`.

No `app/`, `crates/`, `docs/`, `dist/`, `release/`, `Cargo.*`, other spike
directory or git history was modified. All changes are under `ui-qt/`; no commit
was made.
