# Qt Quick shared-texture preview spike

Phase 1 risk spike for the modern Qt Quick shell: prove the production video
path where a **GPU texture is produced outside Qt**, imported into the Qt Quick
scene graph as a normal item, and therefore **QML popups / overlays / floating
docks can draw over it**. This is the alternative to the child-HWND path in
`../qt-preview-spike/`, which is limited by Win32 airspace.

Everything here is untracked and self-contained. No existing repository file
(app, Cargo, docs, dist, release, ui-qt, `qt-preview-spike`, `qt-dock-spike`,
`qt-theme-spike`) was modified, and nothing was committed.

## Result at a glance

| Check | Result |
|---|---|
| Qt Quick window + custom `QQuickItem` | PASS |
| Producer in its own thread with its own D3D11 device | PASS |
| Shared NT-handle texture (`SHARED_NTHANDLE | SHARED_KEYEDMUTEX`) | PASS |
| Open the shared handle on Qt's D3D11 RHI device | PASS, NVIDIA RTX 4070 Ti SUPER |
| BGRA8 import via `QRhiTexture::createFrom` + `createTextureFromRhiTexture` | PASS |
| RGBA16F import via the same `createFrom` path | PASS |
| RGBA8 import via `QNativeInterface::QSGD3D11Texture::fromNative` | PASS (RGBA8 only; see finding) |
| `QSGSimpleTextureNode` + `update()` per producer frame | PASS |
| QML `Popup` over the texture | PASS, fully visible |
| ComboBox dropdown over the texture | PASS, fully visible |
| Floating QML `Window` over the texture | PASS |
| Window + item resize (producer texture recreated) | PASS |
| DPR 1.0 and forced DPR 1.25 mapping | PASS |
| UV orientation (D3D v=0 at top) | PASS, no flip needed |
| ~60 fps texture updates / Qt render loop | PASS, 59.9–61.2 fps steady |
| Clean shutdown / exit code 0 | PASS (one intentional QSG wrapper leak at process exit; see below) |
| HDR end-to-end | NOT IMPLEMENTED (documented below) |

Environment: Qt **6.8.3 msvc2022_64** at `D:\Qt\6.8.3\msvc2022_64`,
Visual Studio 18 (MSVC 19.52), CMake 4.5.1, Ninja 1.13.2. GPU: NVIDIA GeForce
RTX 4070 Ti SUPER, feature level 11_0. Qt Quick RHI backend: Direct3D11
(`graphicsApi == 4`, D3D11).

## Files

| File | Purpose |
|---|---|
| `main.cpp` | Startup, forces D3D11 RHI, args (`--demo`, `--out`, `--format`, `--screen-only`, `--no-capture`, `--seconds`), file logging |
| `videoproducer.h/.cpp` | Producer thread/device, shared NT-handle texture, keyed-mutex protocol, HLSL gradient, readback hook |
| `textureitem.h/.cpp` | `QQuickItem` + `QSGSimpleTextureNode`, imports the handle on Qt's device, resize/DPR, keyed-mutex hooks |
| `spikecontroller.h/.cpp` | Producer ownership, stats, scripted evidence run, screen/`grabWindow` capture |
| `Main.qml` | Qt Quick shell, popup, ComboBox dropdown, floating `Window`, format buttons |
| `CMakeLists.txt`, `build.bat` | Build |
| `shots/` | DPR 1.0 evidence, `_grab.png` composition grabs, `_screen.png` desktop grabs, `run.log` |
| `shots_dpi125/` | DPR 1.25 evidence, `run.log` for the demo, `steady/run.log` for the no-capture FPS run |

## Build

From PowerShell:

```powershell
cd "D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-texture-spike"
cmd /c build.bat
```

`build.bat` calls:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo ^
  -DCMAKE_PREFIX_PATH=D:/Qt/6.8.3/msvc2022_64
cmake --build build
```

The executable is `build\QtTextureSpike.exe`. It is a console app so FPS,
geometry and capture logs are visible. Qt DLLs are not deployed, so add Qt's
`bin` to `PATH`:

```powershell
$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"
```

`QtTextureSpike` links `Qt6::GuiPrivate` for `rhi/qrhi.h` (QRhi is semi-public
since Qt 6.6).

## Run

Interactive run:

```powershell
.\build\QtTextureSpike.exe
```

Controls: format ComboBox (BGRA8 / RGBA16F / RGBA8-fromNative), **Popup**,
**Floating**, **Capture**, **Quit**.

Scripted evidence run (16 s, quits itself, writes `run.log`):

```powershell
.\build\QtTextureSpike.exe --demo --out .\shots
```

The demo resizes to 1400×900, narrows the sidebar, switches BGRA8 → RGBA16F →
RGBA8 → BGRA8, opens the popup and ComboBox, shows the floating window, captures
each state, restores 1280×820 and calls `Qt.quit()`.

`grabWindow()` (the Qt scene grab) perturbs the render loop in this environment:
around each grab the Qt frame rate drops for up to ~1 s. Therefore the final
images are produced twice:

```powershell
# Stable 60 fps run + desktop BitBlt screenshots (no Qt scene grabs)
.\build\QtTextureSpike.exe --demo --screen-only --out .\shots

# Adds _grab.png composition images as well
.\build\QtTextureSpike.exe --demo --out .\shots
```

Other useful flags:

```powershell
# No captures at all: pure steady-state FPS/CPU measurement
.\build\QtTextureSpike.exe --seconds 10 --no-capture --out .\shots

# Forced fractional DPI
$env:QT_SCALE_FACTOR = "1.25"
.\build\QtTextureSpike.exe --demo --screen-only --out .\shots_dpi125
.\build\QtTextureSpike.exe --seconds 6 --no-capture --out .\shots_dpi125\steady
Remove-Item Env:QT_SCALE_FACTOR

# Start in a different producer format
.\build\QtTextureSpike.exe --format rgba16f
```

## How the bridge works

### 1. Producer owns its own device and thread

`VideoProducer` runs a `std::thread` with its own `ID3D11Device` /
`ID3D11DeviceContext` (hardware, BGRA support, debug layer first then retry
without). It creates a 2D texture with:

```cpp
desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE |
                 D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
```

It renders a full-screen gradient (plus orientation bars and a moving bar) at
a 60 Hz target. `IDXGIResource1::CreateSharedHandle` produces the NT handle;
`DuplicateHandle` publishes a copy for the consumer. A generation counter is
incremented for every new texture.

Formats: `DXGI_FORMAT_B8G8R8A8_UNORM` (default), `R8G8B8A8_UNORM`, and
`R16G16B16A16_FLOAT`.

### 2. Consumer opens the handle on Qt's RHI device

`TextureItem::updatePaintNode()` runs on the scene-graph render thread. It gets
Qt's device from:

```cpp
QRhi *rhi = window()->rhi();
auto *handles = static_cast<const QRhiD3D11NativeHandles *>(rhi->nativeHandles());
auto *qtDevice = static_cast<ID3D11Device *>(handles->dev);
qtDevice->QueryInterface(IID_PPV_ARGS(&qtDevice1));
qtDevice1->OpenSharedResource1(frame.handle, IID_PPV_ARGS(&native));
```

`OpenSharedResource1()` requires the producer and Qt to use the **same
adapter**. On this box both are the RTX 4070 Ti SUPER. If the engine and Qt ever
pick different adapters this fails with `OpenSharedResource1`; the log prints
the HRESULT and the producer LUID.

### 3. Wrap in a normal QSG node

`TextureItem` derives from `QQuickItem` (registered to QML with
`QML_ELEMENT`). It returns a `QSGSimpleTextureNode` subclass with
`setOwnsTexture(false)` and linear filtering.

- **BGRA8:** `QRhiTexture::createFrom({native, 0})` with
  `QRhiTexture::BGRA8`, then
  `QQuickWindow::createTextureFromRhiTexture()`.
- **RGBA16F:** same, with `QRhiTexture::RGBA16F`.
- **RGBA8:** `QNativeInterface::QSGD3D11Texture::fromNative()`.

`createTextureFromRhiTexture()` is documented as render-thread only and takes
ownership of the `QRhiTexture`. Native ownership is **not** taken by
`createFrom`; `TextureNode` holds the opened `ID3D11Texture2D` in a `ComPtr` for
the lifetime of the wrapper. Old native textures/mutexes are moved to a retired
list on resize/format switch, because the GPU may still be sampling them.

### 4. Synchronisation: producer 0 → 1, consumer 1 → 0

One shared texture, one keyed mutex:

```text
producer: AcquireSync(0) -> draw -> ReleaseSync(1)
consumer: AcquireSync(1) -> sample -> ReleaseSync(0)
```

The producer also has a watchdog: if key 0 is not returned within the timeout
and it can reacquire key 1, it restores key 0 and continues. This keeps the
producer alive while the Qt window is hidden or between render frames.

The consumer's acquire happens in `QQuickWindow::beforeRendering` (direct
connection, render thread). The release happens in **`afterFrameEnd`**:

- `afterRendering` is emitted when Qt has recorded its commands but before the
  frame is submitted. Releasing there produced a black texture: the producer
  acquired key 0 and overwrote the texture before Qt's GPU commands sampled it.
- `afterFrameEnd` is emitted after submission. Releasing there queues the
  `ReleaseSync(0)` after Qt's draws, so the producer's next acquire waits for
  the sampler.

This was the main correctness finding of the spike. The consumer uses a short
16 ms acquire timeout. If the producer is paused or between frames, Qt renders
the previous texture instead of freezing the UI; production should use
N-buffered textures or a shared fence so there is no blocking/tearing window at
all.

### 5. Resize and DPR

The item requests:

```cpp
pixelSize = round(item.width() * window()->effectiveDevicePixelRatio()),
            round(item.height() * effectiveDevicePixelRatio())
```

The producer sees the pending size and recreates its shared texture. The
generation changes, and the consumer opens the new handle and creates a new
`QSGTexture`/`QRhiTexture`. Qt does **not** resize an imported texture in place;
the app does the recreation. Logs show the generation and size change:

```text
[texture] requested producer size QSize(1180, 860) for item QSizeF(944, 688) DPR 1.25
[texture] imported 1180 x 860 BGRA8 via createFrom(BGRA8) gen 1
...
[texture] requested producer size QSize(1168, 960) for item QSizeF(934, 768) DPR 1.25
[texture] imported 1168 x 960 BGRA8 via createFrom(BGRA8) gen 2
```

### 6. Driving the render loop

Calling `QQuickItem::update()` only when the producer has a new frame is not
enough on this setup: with no QML animations, Qt Quick's threaded render loop
settled into a low-power cadence (~3 fps), which in turn starved the producer
through the keyed mutex. `TextureItem` therefore calls `window()->update()` on
its 16 ms tick while the item is visible. That keeps both sides at 60 fps
without a dummy QML animation. A production video preview must do the same (or
use a custom animation driver / render loop).

### 7. UV orientation

D3D texture row 0 / `v=0` is the top. `QSGSimpleTextureNode` uses top-left
window coordinates, so the texture is used with the default texture
coordinates; **no vertical flip is needed**. The producer draws markers:
green top edge, red bottom edge, yellow top-left corner, white left edge,
black right edge. They arrive in the correct orientation in every screenshot.

## Evidence

### Screenshots

DPR 1.0, `shots/`:

- `01_texture_bgra8_grab.png` / `_screen.png` — BGRA8 gradient, orientation
  markers, overlay label, ComboBox.
- `02_popup_over_texture_grab.png` / `_screen.png` — **key image**. The yellow
  QML `Popup` is fully visible on top of the texture. Compare with
  `../qt-preview-spike/shots/04_popup_overlap_printwindow.png`, where the popup
  disappears behind the child HWND.
- `03_combobox_over_texture_grab.png` / `_screen.png` — ComboBox dropdown
  covering the texture; the dropdown items are fully visible.
- `04_resized_1400x900_grab.png` / `_screen.png` — 1400×900 window, sidebar
  430, texture recreated at 934×768.
- `05_rgba16f_grab.png` / `_screen.png` — `createFrom(RGBA16F)`.
- `06_floating_window_grab.png` / `_screen.png` — separate QML `Window` over
  the texture. `_grab.png` shows only the main window; `_screen.png` includes
  the floating window because it is a separate top-level.
- `07_rgba8_from_native_grab.png` / `_screen.png` — `fromNative(RGBA8)`.
- `08_restored_bgra8_grab.png` / `_screen.png` — restored layout.

DPR 1.25, `shots_dpi125/`:

- Same eight states (`_screen.png` only; captures used `--screen-only`).
- `steady/run.log` — no-capture FPS/CPU run.

### Measurements

Steady state, DPR 1.0 (`shots/run.log`, 10 s, no captures):

```text
producerFPS = 59.97 .. 60.94
qtFPS       = 61.9 .. 64.1   (frameSwapped count over a 1 s window; ~60)
producerCPU = 0.08 .. 0.10 ms per frame
uiMaxGap    = 32.8 ms        (session max, includes startup)
texture     = 944 x 688      (item 944 x 688 @ DPR 1.0)
exit code   = 0
```

Steady state, DPR 1.25 (`shots_dpi125/steady/run.log`, 6 s, no captures):

```text
producerFPS = 59.96 .. 60.91
qtFPS       = 62.7 .. 64.9
producerCPU = 0.06 .. 0.08 ms per frame
uiMaxGap    = 33.9 ms
texture     = 1180 x 860     (item 944 x 688 @ DPR 1.25)
exit code   = 0
```

Demo run (`shots_dpi125/run.log`, with scripted resize/format/floating changes):

```text
1180 x 860  BGRA8   gen 1   59.1 .. 60.9 fps
1168 x 960  BGRA8   gen 2   60.1 .. 61.2 fps
1168 x 960  RGBA16F gen 3   59.7 .. 60.9 fps
1168 x 960  RGBA8   gen 4   60.9 fps (fromNative)
1180 x 860  BGRA8   gen 5   60.9 fps
```

`uiMaxGap` in the scripted demo is 200–390 ms (up to ~1.4 s with
`grabWindow`), caused by scripted window flag changes/resize/format switches and
by capture readback, not by steady-state rendering. The no-capture runs above
are the steady-state numbers.

Producer CPU is the time spent in the producer's draw + keyed-mutex release
call. It excludes GPU execution and the consumer's scene-graph cost. GPU cost
was not measured: Qt Quick does not expose its swapchain timestamps through a
public API unless QRhi timestamps are enabled. At 1080p the producer is one
full-screen triangle and Qt does one textured quad; use PIX / RenderDoc /
PresentMon if GPU numbers are needed.

### Resize / DPR

- DPR 1.0: item 944×688 → producer texture 944×688.
- DPR 1.25: item 944×688 → texture 1180×860; item 934×768 → texture 1168×960.
- `1180×860` and `1168×960` are exact `lround(w*dpr) × lround(h*dpr)`.
- Every size change increments the generation and creates a new shared texture
  and a new `QSGTexture`/`QRhiTexture` wrapper. The old native texture is kept
  in the node's retired list until node destruction so an in-flight GPU frame
  cannot sample freed memory.
- Fractional DPR rounding is per-dimension. If matching Qt's right/bottom edge
  exactly matters, derive width/height from rounded edges rather than rounding
  the size independently.

### Clean shutdown

`--seconds` and `--demo` both exit with code 0. The producer thread is joined,
the D3D device is released on its own thread, and the Qt window/scene graph is
destroyed afterwards. The log order is:

```text
[producer] render thread stopped after N frames
[spike] requesting early scene-graph release
[spike] shutdown complete
[shutdown] event loop returned 0
[texture] ~TextureNode ...
[texture] sceneGraphInvalidated
[texture] releaseResources called
[texture] ~TextureItem
```

One caveat: on this Qt 6.8.3 path, Qt deletes the item's QSG node **before**
`QQuickItem::releaseResources()` and before `QQuickWindow::sceneGraphInvalidated`.
Deleting the `QSGTexture` in `~TextureNode` then calls into an already-destroyed
QRhi and crashes. The node destructor therefore detaches the `QSGTexture`
without deleting it at process exit (one small CPU wrapper leaked; the native
`ID3D11Texture2D` and keyed mutex are released). This is deliberate and only
affects process exit. A production implementation should release the wrapper
earlier, e.g. from a render-thread job scheduled before teardown, or on an
explicit item-destruction path while the RHI is still alive.

## Findings / pitfalls

1. **`afterRendering` is too early for a write-after-read handshake.** It fires
   after recording, not after submission. The producer overwrote the texture
   and Qt sampled black. `afterFrameEnd` is the correct release point.
2. **`QNativeInterface::QSGD3D11Texture::fromNative()` is RGBA8-only in
   practice.** It calls the private native-texture path with
   `nativeFormat = 0`, which defaults the QRhi format to `RGBA8`. A BGRA8
   shared texture needs `QRhiTexture::createFrom()` with
   `QRhiTexture::BGRA8` + `createTextureFromRhiTexture()`. The spike uses
   `fromNative` only for the RGBA8 mode.
3. **`createTextureFromRhiTexture()` is render-thread only** and owns the
   `QRhiTexture`. `QRhiTexture::createFrom()` sets `owns = false`, so the
   opened `ID3D11Texture2D` must be kept alive separately. We keep it in the
   `QSGNode`.
4. **Never call `QSGSimpleTextureNode::setTexture(nullptr)`.** In Qt 6.8 it has
   `Q_ASSERT(texture)` and then dereferences the pointer; a release build
   crashes. Detach by deleting the wrapper instead.
5. **Qt Quick can idle the render loop when nothing animates.** A custom
   texture item's `update()` is not enough to sustain 60 fps here. Drive
   `window()->update()` at the producer cadence (or use an animation driver).
6. **The keyed mutex serialises producer and consumer.** It is correct and
   simple, but a long consumer acquire freezes the render thread, and a paused
   producer can starve it. The spike uses a 16 ms consumer timeout and a
   producer watchdog. Production should use 2–3 shared textures with a shared
   fence (or keyed mutex per buffer) so the producer never waits for the
   renderer and the renderer never waits for the producer.
7. **Same adapter is required for `OpenSharedResource1`.** Log the producer and
   Qt adapter LUIDs if opening fails; use D3D11On12 or an explicit adapter LUID
   if the engine and Qt can choose differently.
8. **`grabWindow()` perturbs the render loop** in this environment (UI gap up to
   ~1.4 s, FPS dips around grabs). Use desktop `BitBlt` for FPS runs and keep
   `grabWindow` for composition evidence.
9. **No device-loss handling yet.** A removed/reset device sets an error in the
   producer and stops it; the consumer would need to rebuild the import and the
   producer would need to recreate its device.
10. **One shared texture means one reader at a time.** A second Qt window or a
    capture path sampling the same texture would need separate acquire/release
    coverage or a buffered design.
11. **Retired textures grow with the number of resizes.** Fine for the demo;
    production should retire for a bounded number of frames, not until exit.

## What would be needed for HDR

Not implemented, as scoped. RGBA16F here is only a texture-format test; the Qt
window is still an SDR Qt Quick swapchain.

What is needed:

- **HDR swapchain.** Qt 6.8 supports `QSG_RHI_HDR=scrgb` (scRGB / extended
  linear sRGB), `QSG_RHI_HDR=hdr10` (PQ / BT.2020), or `QSG_RHI_HDR=p3`
  (extended linear Display P3). The same can be requested per window with the
  private `_qt_sg_hdr_format` QWindow property. Qt checks display support and
  falls back to SDR if the window is not on an HDR-enabled display.
  `QRhiSwapChain::Format` is `SDR`, `HDRExtendedSrgbLinear`, `HDR10`, or
  `HDRExtendedDisplayP3Linear`.
- **Correct swapchain format / color space.** scRGB is typically FP16 with
  linear values and `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`; HDR10 is
  10-bit (`RGB10A2`) with PQ/BT.2020 metadata. QRhi handles
  `SetColorSpace1`/`SetHDRMetaData` internally; do not open a second swapchain
  for the Qt window.
- **HDR metadata / luminance.** Query `QRhiSwapChain::hdrInfo()`
  (`QRhiSwapChainHdrInfo`, `sdrWhiteLevel`, luminance range) and use it for
  tone mapping and UI white level. There is no public
  `QQuickWindow::hdrInfo()` in 6.8.
- **Consistent transfer function.** The producer must know whether it is
  writing linear scRGB, PQ-encoded HDR10, or SDR values. Avoid applying gamma
  in the producer shader and then again in Qt/DWM. The current gradient is
  authored as display-referred SDR values; for HDR it should be authored in
  linear light and tone-mapped.
- **10-bit / FP16 end-to-end.** The producer already supports RGBA16F. For
  HDR10 use `DXGI_FORMAT_R10G10B10A2_UNORM` and the right color space; for
  scRGB use FP16. Check `IDXGISwapChain3::CheckColorSpaceSupport()` if
  bypassing Qt, but the Qt path should stay inside Qt's swapchain.
- **Validation.** Test on a real HDR display with Windows HDR enabled, check
  `QSG_INFO=1` / `qt.scenegraph.general` for the chosen swapchain, and note
  that `PrintWindow`/BitBlt screenshots of HDR content are not color-accurate.
- **Tone mapping for SDR.** When HDR is unavailable, tone-map the same content
  to SDR instead of showing clipped/washed-out values.

## Comparison with the child-HWND spike

From `../qt-preview-spike/README.md`:

| Aspect | Child HWND + swapchain | Shared texture + QSG item |
|---|---|---|
| QML popup / overlay over video | **Hidden** (airspace) | **Works** (same scene graph) |
| Input over video | Goes to child `WndProc`; QML never sees it | Normal QML input, hover, drag |
| Rounded corners / per-pixel alpha | Hard `SetWindowRgn`, aliased; no alpha | Normal QML clipping/effects/alpha possible |
| QML transforms / effects over video | Not possible | Possible |
| Resize / DPR | `ResizeBuffers`, child rect follows | Recreate shared texture + new QSG wrapper |
| Synchronisation | DWM presentation | Keyed mutex (or fence) + render-thread hooks |
| Complexity | Lower | Medium (RHI import, sync, ownership) |
| HDR | Separate HDR swapchain, must be validated against SDR Qt UI | Inside Qt's composition; Qt's HDR path can be used |
| Evidence | 60 fps, resize/DPI, clean exit; airspace hole proven | 60 fps, resize/DPI, clean exit; overlays proven |

The child-HWND path remains useful as a **bring-up/fallback** renderer: it is
independent of Qt's RHI and can get decoded frames on screen quickly. It is not
the right production preview for this shell because the shell needs popups,
tooltips, hover/scrub UI, floating docks and rounded/transformed video over the
preview — all of which the child HWND blocks.

## Recommendation

**Use the shared-texture + `QSGSimpleTextureNode` path as the production
preview.** This spike proves the hard parts on Qt 6.8.3/D3D11:

- an engine-owned texture on its own device/thread can be imported with a
  shared NT handle and keyed mutex;
- the item composites like any other QML content, so popups, ComboBoxes,
  overlays and floating QML windows draw over it;
- resize and fractional DPR are correct;
- it holds 60 fps with ~0.1 ms producer CPU per frame;
- shutdown is clean.

Keep the child-HWND renderer as a **diagnostic/fallback** for decode bring-up
or for a deliberately plain "video only, controls outside" surface. Do not make
it the main preview if the modern shell needs overlays.

Before production:

1. Replace the single-texture keyed mutex with 2–3 buffers plus a shared fence
   (or per-buffer keyed mutexes) so the render thread never blocks and the
   producer never waits on the compositor.
2. Add device-lost/removed recovery and adapter selection; log LUIDs.
3. Feed real decoded frames (NV12/P010) through a YUV→RGB shader or
   `MFCreateVideoProcessor`; keep the BGRA8/RGBA16F import as the final step.
4. Add audio-clock frame pacing, dropped/late frame handling, seek/flush.
5. Release the QSG wrapper before RHI teardown (or use a render-thread job) so
   there is no exit leak.
6. Decide the HDR policy (SDR now; scRGB or HDR10 later) and validate on an HDR
   display.
7. Test a mixed-DPI multi-monitor move and a second Qt window sampling the
   same producer.

## Process hygiene

The demo exits by itself (`Qt.quit()`); `--seconds` also exits by itself. Only
`qt-texture-spike/` (plus its `build/`, `shots/`, `shots_dpi125/`) was created.
No existing app/Cargo/docs/dist/release/ui-qt or other spike files were
modified, and no commit was made. No `QtTextureSpike` process was left running.
