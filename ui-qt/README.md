# Ferrous Studio — Qt 6/QML shell (connected vertical slice)

First connected slice of the Qt Quick shell on branch `ui/modern-shell`. It
loads the real `ferrous_ffi.dll`, creates a live `FerrousEngine`, uses the
99-check parity theme from `qt-theme-spike/`, and hosts the D3D11 native child
preview from `qt-preview-spike/` inside `previewArea`.

The shell still starts and renders without the DLL: the engine chip reports
`engine: not built`, the preview keeps rendering its local gradient, and every
other control works.

- Window: 1440 × 860 (min 1100 × 700), Qt **6.8.3 msvc2022_64**, Release.
- Renderer: QRhi **Direct3D11**, set explicitly before the first window.
- Theme: `Theme.qml` singleton copied from the theme spike (Graphite, Studio
  Glass, Broadcast; glass levels 0/1/2; exact `theme.rs` tokens) plus
  `GlassBackdrop.qml` for the static Studio Glass blobs. `1`/`2`/`3` switch
  palettes; the toolbar has the same buttons and `S`/`L`/`F` glass levels.
- Engine: `EngineBridge` resolves every FFI symbol explicitly, checks
  `FERROUS_ABI_VERSION`, creates the engine, applies a whole settings JSON
  document, re-applies the default collection, polls `status_json` at 1 Hz, and
  destroys the handle before the DLL is released.
- Preview: `PreviewController` parents a hidden `WS_CHILD` HWND to the Qt
  window, maps `previewArea`'s scene rect × effective DPR to physical pixels,
  clips it with `SetWindowRgn`, shows it only after the first D3D11 Present,
  and tracks window and SplitView resizes. It can be switched off with the
  toolbar **Native preview** button.

## Build

From the repository root, in a VS 2022/2026 x64 developer prompt:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64
cmake --build ui-qt\build
```

The target is `ferrous_qt`; the executable is `ui-qt\build\ferrous_qt.exe`.
MSVC builds with `/W4 /permissive- /utf-8 /WX`.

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

`build\` is generated and git-ignored. Keep the generated `build\FerrousShell`
QML module directory next to the exe when copying the executable to another
staging directory; the engine DLL is optional, the QML module is not.

To see Qt/QML diagnostics from the GUI-subsystem exe:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe 2> ui-qt\build\stderr.log
```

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
| `engine: create failed` | `ferrous_engine_create()` returned null. |
| `engine: GPU · v1.1.6 · N scene(s)` | The engine is live; renderer family, engine version and scene count. |

The full tooltip/status bar adds the engine version, ABI, full renderer string,
scene count, settings/collection apply results, last error and DLL path.

## Engine lifecycle in this slice

On startup `EngineBridge::probe()`:

1. resolves `ferrous_abi_version`, `ferrous_version_string`,
   `ferrous_engine_create`/`_destroy`, `_apply_settings`, `_settings_json`,
   `_set_collection`, `_collection_json`, `_scene_count`, `_status_json`,
   `_last_error`, `_renderer`, `ferrous_string_free`, `ferrous_last_error`;
2. checks the ABI against `FERROUS_ABI_VERSION` (`0x00010000`);
3. calls `ferrous_engine_create()` (blocks ~1 s on the GUI thread; documented
   as a first-slice simplification);
4. reads `ferrous_engine_settings_json()` and writes that document to
   `%TEMP%\ferrous-qt-shell-settings.json`, then pushes the same complete JSON
   through `ferrous_engine_apply_settings()`. It never reads or writes the
   user's live profile;
5. reads `ferrous_engine_collection_json()` and re-applies it through
   `ferrous_engine_set_collection()` as an idempotent smoke test;
6. reads scene count, status JSON and renderer, then polls status at 1 Hz;
7. on shutdown (`EngineBridge` destructor, after the Qt window is gone) calls
   `ferrous_engine_destroy()` before the `QLibrary` is released.

`ferrous_engine_last_error()` is polled every second. It is sticky by design,
so a cleared error does not disappear from the engine; the UI simply shows the
current message (empty in the normal run).

## Preview mechanics

`PreviewController::attach(root, previewArea)` runs from
`Main.qml::Component.onCompleted`:

1. creates `WS_CHILD | WS_CLIPSIBLINGS` (no `WS_VISIBLE`) parented to
   `QQuickWindow::winId()`, and adds `WS_CLIPCHILDREN` to the Qt parent;
2. tracks `previewArea` x/y/width/height/visible plus window size, screen and
   visibility signals, with a 16 ms precise poll as the safety net;
3. computes `mapRectToScene(previewArea)` × `effectiveDevicePixelRatio`, rounds
   each edge to physical pixels, then applies `SetWindowPos` and
   `D3DRenderer::resize`;
4. rebuilds a `CreateRoundRectRgn` from `Theme.radiusSm × DPR`;
5. starts the D3D11 render thread (`FLIP_DISCARD`, 2 buffers, BGRA8) and keeps
   the child hidden until `frames() > 0` (first successful Present);
6. on disable, hide, minimize or shutdown, pauses/hides the child. Shutdown
   stops/joins the render thread, destroys the child HWND and removes the event
   filter before Qt destroys the top-level window.

The toolbar **Native preview** button toggles `PreviewController.enabled`.
The preview is a synthetic moving gradient; the engine's
`ferrous_preview_attach_hwnd` entry point is a Phase 1 stub, so this slice
proves the native child/swapchain mechanics independently of engine frames.

## Verification (this run)

Built with MSVC 19.52 (VS 18) / Qt 6.8.3 / CMake 4.5.1 / Ninja at Release; the
`/W4 /WX` build is warning-clean. `windeployqt --release --qmldir ui-qt` deployed
the runtime into `ui-qt\build`.

Command used for the evidence run:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ui-qt\build\ferrous_qt.exe --verify 2> ui-qt\build\verify\run.log
```

While the process was alive, `Get-Process ferrous_qt | Select-Object -Expand
Modules` listed (also saved in `ui-qt\build\verify\modules.txt`):

```text
ferrous_ffi.dll  D:\Kelbo AI Dashboard Projects\FerrousStudio\ui-qt\build\ferrous_ffi.dll
Qt6Quick.dll     D:\Kelbo AI Dashboard Projects\FerrousStudio\ui-qt\build\Qt6Quick.dll
d3d11.dll        C:\WINDOWS\SYSTEM32\d3d11.dll
```

The engine status shown in the toolbar/status bar was:

```text
engine: GPU · v1.1.6 · 1 scene
Ferrous Studio 1.1.6 (engine ABI 1.0.0) · GPU: NVIDIA GeForce RTX 4070 Ti SUPER (DX12)
1 scene · D:\Kelbo AI Dashboard Projects\FerrousStudio\ui-qt\build\ferrous_ffi.dll
```

Engine calls in `ui-qt\build\verify\run.log` (none returned an error):

```text
[engine] version: Ferrous Studio 1.1.6 (engine ABI 1.0.0) | ABI: 1
[engine] settings document: ...\Temp\ferrous-qt-shell-settings.json 2150 bytes
[engine] apply_settings -> OK
[engine] set_collection (defaults) -> OK
[preview] first present received, showing child at QRect(272,124 810x456)
[preview-d3d] ResizeBuffers -> 650 x 366      (window resize)
[preview-d3d] ResizeBuffers -> 560 x 315      (SplitView)
[preview-d3d] ResizeBuffers -> 810 x 456      (restore)
[preview] shutdown complete (child and swap chain gone)
[engine] destroying handle ...
```

PrintWindow screenshots are in `ui-qt\build\verify\` (generated, not committed):

| File | Shows |
|---|---|
| `01-default-graphite.png` | Default Graphite shell + live gradient preview + engine chip |
| `02-studio-glass.png` | Studio Glass blobs/panels, glass levels S/L/F, gradient |
| `03-broadcast.png` | Broadcast red-tally shell, gradient |
| `04-preview-window-resize.png` | Window resized to 1280 × 760; child resized 650 × 366 |
| `05-preview-splitter.png` | Controls widened to 420 px; child resized 560 × 315 |
| `06-preview-gradient.png` | Restored 1440 × 860 full shell, gradient |
| `07-preview-child.png` | Child HWND only (810 × 456), rounded region corners |
| `08-engine-loaded.png` | Same as default, captured after status polling; engine loaded |

PrintWindow includes the non-client frame, so the full-window images are
1456 × 899 for a 1440 × 860 client area.

Theme parity: the block from `enum Style` through `uppercaseHeaders` was
compared line-by-line with `qt-theme-spike/Theme.qml`; it is identical apart
from comments and the appended compatibility aliases (`hover`, `pressed`,
`accentInk`, `glass`, `animMs`, meter colours). No core token changed.

## Source layout

```
ui-qt/
  CMakeLists.txt        qt_add_executable + qt_add_qml_module (URI FerrousShell)
  main.cpp              D3D11 RHI, font, EngineBridge, PreviewController, --verify
  enginebridge.h/.cpp   explicit FFI symbol resolution, ABI check, lifecycle
  previewcontroller.*   child HWND lifecycle, DPI mapping, region, PrintWindow
  d3drenderer.*         D3D11 flip-discard gradient render thread
  Theme.qml             pragma Singleton, three palettes, glass levels, tokens
  GlassBackdrop.qml     cached Canvas bg + 3 static Glass blobs
  Main.qml              1440x860 window, SplitView, 1/2/3 shortcuts, verify run
  Toolbar.qml           brand, scene, theme/glass, FPS/engine chips, preview toggle
  ScenesPanel.qml       left 240 px Scenes dock
  SceneRow.qml          reusable scene row
  PreviewPanel.qml      previewArea + native-child anchor + preview status
  ControlsPanel.qml     right dock, three tabs
  ParamRow.qml          label + value + slider row
  MixerPanel.qml        bottom strip, six channels + master
  ChannelStrip.qml      reusable fader/meter/M-S strip
  FerrousButton.qml     flat button with HoverHandler + 90 ms animation
  TabBtn.qml            underline tab delegate
  StatusBar.qml         engine/version/renderer/scenes/error/path/preview/size
```

## Known limits

- **Child HWND airspace** (hard Win32 limitation): the native preview sits above
  all QML siblings. QML popups, tooltips, drag handles and hover effects that
  overlap `previewArea` are hidden behind the child, and clicks inside it bypass
  QML. All transport/controls stay outside the preview. Rounded corners come
  from `SetWindowRgn` and are hard-aliased; there is no per-pixel alpha or
  anti-aliased corner.
- The preview is a synthetic D3D11 gradient, not engine video. The FFI preview
  entry points (`ferrous_preview_attach_hwnd`, `_resize`, `_copy_rgba`, ...) are
  still Phase 1 stubs; when they land, the same controller can hand the child
  HWND to the engine instead of the local renderer.
- `ferrous_engine_create()` and `apply_settings()` run on the GUI thread at
  startup, so the first window appears after roughly 1 s. Move them to a worker
  (with a startup placeholder) before production.
- Settings are the engine defaults, recorded to `%TEMP%` and pushed back; the
  shell does not read `%APPDATA%\Ferrous Studio` yet. The egui and Qt shells
  must not share a live profile once real profile loading lands.
- The Mixer, Controls and scene list are still visual placeholders; only the
  engine lifecycle/status and native preview are wired.
- Clicks inside the native child are logged by the child `WndProc` only; no
  input forwarding.
- Screenshots are SDR `PrintWindow` captures at DPR 1.0; mixed-DPI multi-monitor
  moves were not exercised in this slice (the mapping uses
  `effectiveDevicePixelRatio` and rounds each edge).
- The engine status renderer string is populated by the engine's render thread
  shortly after create; the first chip text can read
  `engine: running · v1.1.6 · 1 scene` for under a second before it becomes
  `engine: GPU · v1.1.6 · 1 scene`.

No `app/`, `crates/`, `docs/`, `dist/`, `release/`, `Cargo.*`, other spike
directory or git history was modified. All changes are under `ui-qt/`; no commit
was made.
