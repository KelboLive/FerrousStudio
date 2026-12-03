# Qt native child-HWND preview spike

Phase 1 risk spike for the modern Qt Quick shell: prove that a **native Win32
child HWND** can host a **D3D11 flip-model swap chain** inside a Qt 6.8.3 QML
window, track a QML placeholder through resize/move/DPI changes, clip to rounded
corners, and shut down cleanly.

Scope is deliberately narrow: **animated gradient, no real video, no HDR, no
compositor**. Everything in this directory is untracked and self-contained; no
existing repository file (app, Cargo, docs, dist, release, ui-qt, qt-spike) was
modified.

## Result at a glance

| Check | Result |
|---|---|
| Qt Quick window + `previewArea` QML item | PASS |
| `WS_CHILD` HWND parented to Qt top-level (`QWindow::winId()`) | PASS |
| D3D11 `DXGI_SWAP_EFFECT_FLIP_DISCARD`, 2 buffers, BGRA8 | PASS (no fallback needed) |
| Child size = scene rect × `effectiveDevicePixelRatio`, physical pixels | PASS at DPR 1.0 and forced 1.25 |
| Resize tracking (window + SplitView splitter) | PASS, `ResizeBuffers` observed for every size change |
| Moving the placeholder (animated `x`) | PASS, child follows in 16 ms ticks |
| Rounded clipping with `SetWindowRgn` | PASS, corners visibly clipped |
| Child sits above QML / airspace | CONFIRMED: QML popup is hidden behind the child |
| ~60 fps child presentation | PASS: 59.95–60.92 fps measured |
| Qt UI stays responsive while rendering | PASS: event-loop max gap 16.6–19.7 ms |
| Clean shutdown (swap chain → child HWND → Qt window) | PASS, exit code 0, logs confirm order |

Renderer used: NVIDIA GeForce RTX 4070 Ti SUPER, feature level 11_0, BGRA8,
`FLIP_DISCARD`, 2 buffers. Qt Quick itself reported `Direct3D11 (enum 4)`.

## Files

| File | Purpose |
|---|---|
| `main.cpp` | App startup, forces Qt Quick D3D11 RHI, `--demo`/`--out` args, file logging |
| `previewcontroller.h/.cpp` | Child HWND lifecycle, scene→physical mapping, `SetWindowRgn`, PrintWindow/screen capture, shutdown |
| `d3drenderer.h/.cpp` | Render thread, D3D11 device, flip-discard swap chain, gradient shaders, `ResizeBuffers`, FPS |
| `Main.qml` | Qt Quick shell, `previewArea`, SplitView, buttons, overlapping QML `Popup`, demo script |
| `CMakeLists.txt`, `build.bat` | Build |
| `shots/` | DPR 1.0 evidence + `run.log` |
| `shots_dpi125/` | DPR 1.25 evidence + `run.log` |

## Build

Environment used:

- Qt **6.8.3** `msvc2022_64` at `D:\Qt\6.8.3\msvc2022_64`
- Visual Studio 18 Community `vcvars64.bat` (MSVC 19.52)
- CMake 3.24+ and Ninja

From PowerShell:

```powershell
cd "D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-preview-spike"
cmd /c build.bat
```

`build.bat` calls vcvars64, configures `build/` with Ninja + RelWithDebInfo and
builds `build\QtPreviewSpike.exe`. Equivalent manual commands:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo ^
  -DCMAKE_PREFIX_PATH=D:/Qt/6.8.3/msvc2022_64
cmake --build build
```

## Run

The executable is a console app so FPS/geometry logs are visible. Qt DLLs are
not deployed into `build/`, so add Qt's `bin` to `PATH`:

```powershell
$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"
.\build\QtPreviewSpike.exe
```

Manual controls in the window:

- **Open overlapping QML popup** — shows the airspace limitation.
- **Move placeholder (animate x)** — shifts the QML item; the HWND follows.
- **Resize splitter** — changes the item width; swap chain is resized.
- **Reset layout** — restores 1280×820.

Automated evidence run (topmost, 12 s, quits itself):

```powershell
.\build\QtPreviewSpike.exe --demo --out .\shots
```

The demo resizes the window to 1400×900, moves the splitter, animates the
placeholder, opens the popup, captures evidence, restores, then calls
`Qt.quit()`.

Forced fractional DPI run:

```powershell
$env:QT_SCALE_FACTOR = "1.25"
.\build\QtPreviewSpike.exe --demo --out .\shots_dpi125
Remove-Item Env:QT_SCALE_FACTOR
```

`run.log` is written inside the selected output directory.

## How the bridge works

1. QML calls `previewBridge.attach(root, previewArea)` on completion.
2. `PreviewController` gets the top-level HWND from `QWindow::winId()` and creates
   a registered `WS_CHILD | WS_VISIBLE` window. `WS_CLIPCHILDREN` is added to the
   Qt parent.
3. Geometry is tracked both by `QQuickItem` x/y/width/height signals and a
   16 ms precise timer (covers window resize, SplitView drags, screen changes).
4. Target rect:

   ```cpp
   sceneRect = item->mapRectToScene(QRectF(0, 0, item->width(), item->height()));
   dpr       = window->effectiveDevicePixelRatio();
   pixelRect = round(sceneRect * dpr);
   ```

   The result is applied with `SetWindowPos(child, HWND_TOP, ...)`. Child
   coordinates are client-relative, which matches Qt's scene coordinates.
5. `SetWindowRgn(CreateRoundRectRgn(..., 15 * dpr * 2, ...))` clips the child to
   the same 16 px rounded rect as the QML placeholder.
6. If the child HWND is created with a non-zero size, the render thread starts.
   All D3D objects are created/used/destroyed on **that thread**; the UI thread
   only posts atomic resize/pause requests.
7. Render loop: full-screen triangle, moving multi-sine gradient, `Present(1, 0)`
   plus a ~60 Hz deadline (so a 144 Hz panel still presents ~60). The render
   thread applies `ResizeBuffers` before the next present.
8. On `QEvent::Close` (and `aboutToQuit` as a fallback): stop/join the render
   thread (releases swap chain/device), `ShowWindow(SW_HIDE)` +
   `DestroyWindow(child)`, remove the event filter. Only then does Qt destroy
   the parent window.

On hide/minimize the child is hidden and the renderer is paused. DPI is polled
each tick, so a `DPR` change recomputes both the child rect and the region
radius.

## Evidence

DPR 1.0 (`shots/`):

- `01_docked_printwindow.png` — docked, gradient, rounded corners.
- `02_resized_splitter_printwindow.png` — window 1400×900, splitter 980, child
  924×722.
- `03_moved_placeholder_printwindow.png` — placeholder moved +64; child x moved
  28 → 92 scene px.
- `04_popup_overlap_printwindow.png` — **key airspace image**. The yellow QML
  popup is only visible to the right of the child; wherever the child overlaps,
  the popup disappears.
- `05_restored_printwindow.png` — restored 1280×820.
- `*_screen.png` are screen `BitBlt` grabs of the same window.
- `*_child_screen.png` / `*_child_printwindow.png` are close-ups of only the
  native child.

DPR 1.25 (`shots_dpi125/`): same five states. Example mapping from
`shots_dpi125/run.log`:

```text
item 764.0x642.0 logical @ (28.0,76.0) | DPR 1.250 | child 955x803 px @ (35,95) | radius 19 px
childScreen=(85,145 955x803)          ; window origin 50,50 physical + local 35,95
```

`PrintWindow` was called with `PW_RENDERFULLCONTENT` (2). It captured the D3D11
child contents and the popup clipping correctly, so DWM's redirection surface
includes the child swap chain. Screen BitBlt was kept as a second, independent
check. (The earlier non-topmost run had another app covering the window in
screen grabs; `--demo` now sets `WindowStaysOnTopHint` and positions the window
at 40,40 so screen evidence is unobstructed.)

## Measurements

From `shots/run.log` (DPR 1.0):

```text
childFPS=60.92 / 60.00 / 59.96 / 60.05 ...   (steady state)
uiMaxGap=16.6 -> 19.7 ms                     (session max)
ResizeBuffers -> 744 x 722                   (window height change)
ResizeBuffers -> 924 x 722                   (splitter)
ResizeBuffers -> 764 x 642                   (restore)
frames=718, render thread stopped after 719  (~12 s run)
```

From `shots_dpi125/run.log`:

```text
childFPS=59.96-60.06
uiMaxGap=21.5 ms (session max)
ResizeBuffers -> 930 x 903 -> 1155 x 903 -> 955 x 803
```

The first 1 s stats line shows `FPS=0.00` because it includes device/shader
startup; the next window is already ~60. The first capture in an early build
was taken at t=1 s and caught a white, not-yet-presented swap chain. The demo
now waits 2 s before the first capture; the real app should keep the child
hidden until the first successful present for the same reason.

### Resize / flicker notes

- Tracking is immediate (signals) and polled at 16 ms. Logs show the child rect
  changing on the same tick as the QML layout.
- The swap chain resize happens on the render thread, so `ResizeBuffers` never
  races the draw calls. With `DXGI_SCALING_STRETCH`, the previous frame can be
  stretched for at most one present between the HWND resize and the next
  `ResizeBuffers`; no blank/white frame appeared in any post-resize capture.
- Resize was not instrumented with a high-speed frame trace. A follow-up should
  record frames during a continuous splitter drag to quantify any one-frame
  stretch. The current evidence proves correct final size and no visible
  flicker in captured states, not sub-frame smoothness.
- `SetWindowRgn` gives a hard, aliased rounded edge. If anti-aliased corners and
  per-pixel transparency matter, a region is not enough; use a composited
  texture/shader path.

## Airspace findings

- The child is a real `WS_CHILD` HWND of the Qt top-level. DWM composites it
  **above** the Qt Quick D3D11 surface, regardless of QML `z`.
- The QML `Popup` uses `popupType: Popup.Item` (in-scene overlay). Its
  overlapped part is completely hidden behind the child; only the part outside
  the child rect is visible. This is exactly what `04_popup_overlap_*.png`
  shows.
- A native top-level popup/menu would be a separate window and should appear
  above the child. That path was not implemented here.
- Clicks/drags over the preview go to the child's `WndProc`; QML `MouseArea`s
  under it never see them. The child proc logs `WM_LBUTTONDOWN` if clicked. Any
  in-preview scrubbing/overlay UI therefore cannot be ordinary QML over the
  child.
- Child over Qt is expected and unavoidable for this architecture. If the shell
  needs popups, tooltips, drag handles, hover effects, or rounded/transformed
  video over the preview, the child-HWND path is a dead end for those features.

## DPI findings

- `effectiveDevicePixelRatio()` is the right multiplier; `devicePixelRatio` on
  the window is also available but effective DPR is what Qt actually rasterizes
  with.
- DPR 1.0: item 764×642 → child 764×642, radius 15.
- DPR 1.25: item 764×642 → child 955×803, radius 19; pixel positions are
  rounded per edge (`642 × 1.25 = 802.5 → 803`).
- Screen-global child rect matched window origin × DPR + local child rect
  (window at logical 40,40 → physical 50,50 at DPR 1.25).
- The 16 ms poll catches DPR/screen changes; a mixed-DPI multi-monitor move was
  not tested (only forced `QT_SCALE_FACTOR`). Per-monitor v2 behavior should be
  retested on two physical monitors with different scale factors.
- Fractional DPR rounding can differ by 1 px from Qt's own rounding at the
  right/bottom edge. If that matters, derive width/height from rounded edges
  rather than rounding the size independently.

## What is still missing for real video / HDR

Not implemented (out of scope): decoder, compositor, audio sync, color
management, HDR.

For real video on this path:

- Decode to a D3D11 texture (Media Foundation `DXVA2`/`D3D11VA` or FFmpeg D3D11
  hwaccel), typically NV12/P010.
- Convert YUV→RGB in a pixel shader (BT.709/2020 matrix, limited/full range) or
  use `MFCreateVideoProcessor` for conversion/scaling/deinterlacing.
- Feed the swap chain with proper frame pacing, present queue depth, and
  audio-clock sync; handle variable frame rate and dropped/late frames.
- Handle device-lost/removed, decoder reconfiguration, and seek/discontinuity.
- Add input forwarding only if needed; otherwise all transport controls stay
  outside the child rect.
- For capture/screenshot, note that HDR and protected content may not be
  readable through `PrintWindow`/BitBlt.

For HDR specifically:

- Use a 10-bit swap chain (`DXGI_FORMAT_R10G10B10A2_UNORM` or FP16), check
  `IDXGISwapChain3::CheckColorSpaceSupport`, then `SetColorSpace1`
  (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` for PQ/BT.2020, or scRGB for
  desktop compositing).
- Query `IDXGIOutput6::GetDesc1()` for display HDR support/luminance; call
  `SetHDRMetaData` with mastering display + MaxCLL/MaxFALL for HDR10.
- Apply the correct transfer function (PQ/HLG) and tone-map for SDR displays;
  avoid double gamma between decoder, shader, DWM and Qt Quick.
- The Qt window itself is SDR today. Mixing an HDR child swap chain with an SDR
  Qt Quick surface is the risky part: DWM advanced color / Windows 11 ACM must
  be validated, and screenshot tools will look washed out. This spike does not
  answer that question.

## Recommendation: child HWND first vs shared texture

**Recommended next step: use the child HWND for the first end-to-end video
slice, but do not adopt it as the final preview architecture.**

Why child HWND first:

- This spike proves it works with Qt 6.8.3/D3D11: flip-discard, 2 buffers,
  resize, region clipping, DPI, 60 fps, clean shutdown.
- It avoids touching Qt's scene graph/RHI and lets the engine/decode team bring
  up real frames quickly.
- A pure video rectangle with transport controls *outside* the video is a valid
  product shape and has acceptable airspace behavior.

Why it cannot be the end state if the modern shell needs overlays:

- QML popups/tooltips/hover/scrub bars over the preview are hidden behind the
  child; clicks bypass QML. This is a hard Win32 airspace limitation, not a bug.
- No per-pixel alpha, anti-aliased rounded corners, QML transforms, or effects
  over the child.
- Mixed HDR child + SDR Qt Quick UI needs separate validation.

The strategic alternative is a **shared texture presented through Qt's scene
graph**: engine/compositor produces a shared NT-handle texture (D3D11 now; if the
engine is D3D12, open the D3D12 shared handle on D3D11 or use D3D11On12), wrap it
in a `QSGTexture`/custom `QQuickItem`, and draw it as normal QML content. That
removes airspace entirely and enables rounded clipping, popups, overlays and
HDR experiments inside Qt's composition, at the cost of synchronization, format
support, and RHI integration work.

Suggested sequence:

1. Land the child-HWND path as a **fallback/vertical slice** with the decode
   pipeline; keep controls outside the preview.
2. In parallel, prototype the shared-texture path using the same D3D11 device
   family as Qt's RHI. Measure copy/sync overhead at 1080p/4K and HDR formats.
3. Make the shared texture the production preview once overlays/rounded UI are
   required. Keep the child HWND code as a diagnostic/fallback renderer.

## Process hygiene

The demo exits by itself (`Qt.quit()`); close-event shutdown was verified. No
`QtPreviewSpike` process was left running after the runs. Only the new
`qt-preview-spike/` directory, its `build/` output and screenshots were created.
