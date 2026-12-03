# Qt shell decisions (Phase 1)

Status: Phase 1 spikes complete, 2026-12-03. The shipping 1.1.x app stays on egui
until the Qt shell reaches parity.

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

## Open items

- **Shared texture in the shell:** the QSG path is integrated (default), and
  wgpu rendering into a shared D3D12 texture is proven. The remaining step is
  `SharedCanvas` in `ferrous-render` + preview publication through the FFI, then
  replacing the shell's local producer with engine frames.
- **FFI:** events, async lifecycle, scene/source CRUD are done; outputs and the
  shared-preview publish remain.
- **KDDW:** integrated with the versioned envelope and rollback. Open: tab-order
  repair (QML `moveTabTo` is a no-op), side bars (2.5.1 crash), and staging the
  QML module in packaging.
- **Panels:** Scenes/Sources in progress; then Controls, Mixer, and the rest.
- **Packaging:** Qt/KDDW licenses, `windeployqt` + staged `com/kdab/dockwidgets`,
  Inno Setup (`docs/QT-LICENSING.md`).
- **Startup budget:** start-up marks and the idle repaint rule are not measured
  yet (`docs/STARTUP-UI-BUDGET.md`).
