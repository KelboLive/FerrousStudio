# Qt shell decisions (Phase 1)

Status: Phase 1 spikes complete, 2026-12-03; decisions added from the shipped shell at HEAD
`71eb427` (2026-12-04). The shipping 1.1.x app stays on egui until the Qt shell reaches parity.

## Decisions

**Shell: Qt 6.8 LTS (LGPLv3), C++/QML, D3D11 RHI.**
QML hover measured 0.038 ms/pass worst case (0.11 % at 30 fps) versus egui's
0.8 ms full-window pass (2.3 %, 4.2 % peak); a stationary hover presents no
frames. Evidence: `qt-spike/README.md`.

**Engine boundary: `crates/ferrous-ffi`, a C ABI cdylib (cbindgen header).**
Opaque handle, JSON settings/collection, Rust-owned strings, `catch_unwind` at
every entry. Blocking calls belong on Qt worker threads; events and meters are
polled from a 60 Hz timer on the GUI thread. See `docs/QT-ENGINE-ABI.md`.

**Docking: KDDockWidgets 2.5.1 QtQuick frontend, GPL-2.0/3.0.**
The RON layout tree stays canonical; KDDW's `LayoutSaver` JSON is a projection,
not a durable format (absolute geometry, ids, `serializationVersion == 3`). Keep
a versioned `ui.qt_layout` envelope, validate/floating-recover/rollback, and
apply the plan programmatically. Known gaps in the QML frontend: no segmented
drop indicator, no tab reordering (`moveTabTo` unimplemented), side bars crash;
tab order must be repaired or patched. Evidence: `qt-dock-spike/README.md`,
`qt-layout-spike/README.md`.

**Preview: shared texture through the Qt scene graph is the production path.**
Allocate a shareable texture outside wgpu (wgpu's DX12 backend cannot export),
adopt it in wgpu as the render target, open it on Qt's RHI device and draw it in
a `QSGSimpleTextureNode`. Verified in `qt-texture-spike/` with BGRA8, RGBA8 and
RGBA16F, popups/ComboBox/floating windows over the video, resize and DPR 1.25.
The engine half is proven in `qt-wgpu-share-spike/`: a D3D12 heap with
`D3D12_HEAP_FLAG_SHARED` and a resource with
`ALLOW_RENDER_TARGET | ALLOW_SIMULTANEOUS_ACCESS`, created `COMMON` (an
`_SRGB`/simultaneous-access heap flag does not exist); 90/90 frames matched
byte-for-byte in BGRA8, 10/10 RGBA8, 30/30 RGBA16F, 10/10 at 1080p, with zero
D3D12 validation errors. Use a **3-buffer ring** with one shared fence and
per-slot monotonic values; a single texture serialises producer and Qt.
`SharedCanvas` (spike `src/shared.rs`) is the integration shape for
`ferrous-render`. Qt must check the LUID, use `OpenSharedResource1` +
`ID3D11DeviceContext4::Wait/Signal`, and release from `afterFrameEnd`.
The child-HWND swapchain stays as a bring-up/diagnostic fallback only: it is
composited above QML, so popups cannot overlap it and clicks bypass QML
(`qt-preview-spike/README.md`).

**Browser docks: keep `wry`, parented to the Qt top-level HWND.**
Qt WebView has no WebView2 backend on 6.8; the raw C++ SDK duplicates wry and
keeps the same airspace limits. Requirements: explicit Win32 focus bridge,
`SetWindowRgn` clipping, physical-pixel geometry, and hide the child until
~180 ms after `NavigationCompleted` to avoid the white flash. Evidence:
`qt-webview-spike/README.md`.

**Theme: the parity singleton from `qt-theme-spike/Theme.qml`.**
All three palettes and derived tokens match `app/src/theme.rs`; 99 automated
checks pass. The glass backdrop is a cached Canvas (one RGBA layer), no blur.

**Vertical canvas preview is schematic until the shared-preview ring publishes a second texture.**
`776cd2a` ships the `vertical` dock as placement boxes, rotation/crop and advisory safe-area bands,
with Apply writing the real per-scene `Scene::vertical` array. The program preview is the only
texture the engine publishes through `ferrous_preview_shared_*`; the shell will not fake a second
renderer or recompose in QML. A live vertical dock needs a second ring/slot (or a vertical
publication path) in `ferrous-render`; until then the dock is labelled schematic and the engine
remains the only renderer.

**Remote control answers unsupported studio operations with 205, never a fake success.**
`2d4deb3`. `GetStudioModeEnabled` is a true `{enabled:false}` because there is no preview/program
pair; `SetStudioModeEnabled`, `SetCurrentPreviewScene` and `TriggerStudioModeTransition` return 205
with the reason (the dispatcher's 506 studio gate can answer first), and an unknown request type is
204. The same rule holds for every other unsupported op: report the limitation instead of returning
a success that did not happen.

## Open items

- **Shared texture in the shell — integrated.** The QSG path is the default and the engine
  publishes the program canvas through the shared ring (`f49f2c9`, consumer-fence fix
  `6280c58`); the local producer is now first paint/fallback only. Remaining: a second ring/slot
  for the vertical canvas (see the decision above).
- **FFI:** the engine boundary, async lifecycle, scene/source CRUD, outputs, audio,
  the shared-preview publish and the panel/dialog cdylibs are done
  (`docs/QT-ENGINE-ABI.md` §2.1).
- **KDDW:** integrated with the versioned envelope (schema v10), staged QML module and
  rollback. Open: tab-order repair (QML `moveTabTo` is a no-op) and side bars
  (2.5.1 crash).
- **Panels:** Scenes/Sources/Properties, Controls, Mixer, Stats/Performance,
  Filters, VST3, Soundboard (stub audio), TikTok, browser, multiview (config
  preview), vertical (schematic), Settings, Remote control and the Setup/import/
  diagnostics dialogs are in the shell. Open: Link/audio panel, P1-6
  multiview/projector renderer, hotkey chord capture (working tree), Soundboard
  audio, accessibility/IME.
- **Packaging:** Qt/KDDW licenses, `windeployqt` + staged `com/kdab/dockwidgets`,
  Inno Setup (`docs/QT-LICENSING.md`).
- **Startup budget:** S6 plugin discovery and the log file are done (`041e34a`, `515c6c0`);
  S1 (GPU preview default on DX12 with a CPU/window fallback) and the rest of
  `docs/STARTUP-UI-BUDGET.md` remain.
