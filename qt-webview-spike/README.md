# Qt QML + WebView2 child-HWND dock spike

Phase 1 risk spike for the modern Qt Quick shell: prove that a **windowed
Microsoft WebView2 controller** can be hosted inside a **Qt 6.8.3 QML window**,
positioned from a QML placeholder in physical pixels, clipped to rounded
corners, and driven by real mouse/keyboard input — and document exactly where
the architecture breaks.

Everything in this directory is untracked and self-contained. No app, crate,
docs, dist, release, ui-qt, or other spike file was modified.

## Result at a glance

| Check | Result |
|---|---|
| Qt Quick window + `browserDock` QML placeholder | PASS |
| `ICoreWebView2Controller` created with the Qt top-level HWND as parent | PASS |
| Local page served via `SetVirtualHostNameToFolderMapping` | PASS (`https://ferrous.spike/index.html`) |
| Bounds = QML scene rect × `effectiveDevicePixelRatio`, physical pixels | PASS at DPR 1.0 and 1.25 |
| `put_RasterizationScale(DPR)` for correct CSS/device scaling | PASS (page reports `devicePixelRatio` 1.25) |
| Rounded clipping with `SetWindowRgn` on the WebView2 host HWND | PASS (corners visibly clipped) |
| Tracks window resize, SplitView splitter, and layout changes | PASS (signals + 16 ms watchdog) |
| Click, wheel, and typing reach the page | PASS (real `SendInput`, not synthetic DOM events) |
| Focus hand-off QML → web → QML | PASS **with an explicit Win32 focus bridge** (raw hand-off fails; see findings) |
| Overlapping QML popup above the dock | CONFIRMED hidden behind the native child (airspace) |
| DPI 1.25 layout, bounds, page scale, input | PASS |
| `DefaultBackgroundColor` avoids the white flash | **NO** - white for ~120-180 ms at both settings |
| Hide child until content is painted (180 ms after navigation) | PASS — max white fraction 0.999 → 0.002 |
| Evergreen runtime actually used | PASS (158.0.4370.45, exact exe path logged) |
| Clean shutdown | PASS, exit code 0, no leftover WebView2 processes for our profile |

Renderer: Qt Quick reported D3D11 on the target machine (NVIDIA RTX 4070 Ti
SUPER). The WebView2 page itself is GPU-composited by the Evergreen runtime.

## Environment

- Qt **6.8.3** `msvc2022_64` at `D:\Qt\6.8.3\msvc2022_64`
- Visual Studio 18 Community, MSVC 19.52, CMake + Ninja
- Microsoft.Web.WebView2 **1.0.4370.26** (x64 native SDK from NuGet)
- Evergreen runtime **158.0.4370.45** at
  `C:\Program Files (x86)\Microsoft\EdgeWebView\Application\158.0.4370.45\msedgewebview2.exe`
- Windows 11 25H2, 2560×1440, system scale 1.0 (1.25 forced for the DPI run)

The SDK version was chosen to match the installed runtime's browser build
(4370). The SDK is only headers + loader; the runtime is Evergreen.

## Build

The SDK is not committed. Download/extract it once:

```powershell
cd "D:\Kelbo AI Dashboard Projects\FerrousStudio\qt-webview-spike"
powershell -NoProfile -ExecutionPolicy Bypass -File .\download-sdk.ps1
```

Then build (calls `vcvars64.bat`, configures Ninja + RelWithDebInfo):

```bat
cmd /c build.bat
```

Equivalent manual commands:

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo ^
  -DCMAKE_PREFIX_PATH=D:/Qt/6.8.3/msvc2022_64
cmake --build build
```

Post-build copies `WebView2Loader.dll` and `web/` next to
`build\ferrous-webview-spike.exe`. The executable is a console app so all
geometry/focus/input evidence is visible in the terminal and `run.log`.

## Run

Qt DLLs are not deployed into `build/`; add Qt's `bin` to `PATH`:

```powershell
$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"

# Manual window (buttons: Focus web, Overlap popup, Reload)
.\build\ferrous-webview-spike.exe --phase interactive --shots .\shots

# Scripted evidence run (~10 s, quits itself)
.\build\ferrous-webview-spike.exe --phase auto --shots .\shots --bg dark

# Regenerate every evidence run: DPR 1.0, DPR 1.25, white flash, hide-until-ready
powershell -NoProfile -ExecutionPolicy Bypass -File .\run-evidence.ps1
```

Options:

```
--phase interactive|auto     interactive window or scripted evidence sequence
--shots <dir>                screenshots + run.log (default: shots)
--bg dark|default            set DefaultBackgroundColor #14151a, or leave white
--hide-until-ready           keep the child hidden until 180 ms after navigation
--dwell <ms>                 reserved for interactive experiments
```

Forced DPI 1.25:

```powershell
$env:QT_SCALE_FACTOR = "1.25"
.\build\ferrous-webview-spike.exe --phase auto --shots .\shots\dpi125 --bg dark
Remove-Item Env:QT_SCALE_FACTOR
```

## Evidence

Primary PNGs are `PrintWindow` captures cropped to the client area, so they
exclude unrelated desktop windows. `_screen.png` is an independent BitBlt grab
and can show other applications if the desktop is busy. `_webview.png` is a
crop of only the native child (useful to inspect the page while resizing).

DPR 1.0 (`shots/`):

| File | Shows |
|---|---|
| `01-dock-page.png` | WebView2 page live inside the rounded dock |
| `02-overlap-popup.png` | **Key airspace image**: amber QML popup is visible over QML only; the part over the native child is gone |
| `03-web-input.png` | Counters after real click/wheel/typing reached the page |
| `04-input-handoff.png` | QML field holds `qml1`; page holds `ferrousweb2`; both focus directions worked |
| `05-resize-mid.png`, `05b-resize-mid.png` | Page intact during a live window resize |
| `06-splitter.png` | Child follows a programmatic SplitView width change (508 → 628 logical) |
| `08-dpi125-dock-page.png`, `09-dpi125-overlap-popup.png` | DPR 1.25 states copied up from `shots/dpi125/` |
| `10-white-flash-peak.png` | The pure-white first frame with `DefaultBackgroundColor` set dark |
| `11-hide-until-ready-first-frame.png` | Dark placeholder frame when the child is hidden until ready |
| `corner-closeup.png` | 4× crop of the clipped top-left corner |
| `run.log` | Full timing, geometry, focus, flash, input, shutdown log |

DPR 1.25 (`shots/dpi125/`): same states; geometry log:

```text
dock 508x605 @ (916,88) logical | DPR 1.250 | webview 635x756 px @ (1145,110) | radius 15
```

Flash experiments (`shots/experiments/`):

- `default-white/` — startup with no `DefaultBackgroundColor` change.
- `hide-until-ready/` — child hidden until 180 ms after `NavigationCompleted`.
- `startup-fresh-profile.log` — timings with a deleted WebView2 profile.

Expected flash result:

```text
dark/default background: firstLuma=254.8 maxWhiteFraction=0.999 (~120-180 ms pure white)
hide-until-ready:        firstLuma=14.8  maxWhiteFraction=0.002
```

## How the bridge works

1. QML calls `bridge.attach(root, browserDock, qmlProbe)` from
   `Component.onCompleted`.
2. `WebViewHost` takes `QQuickWindow::winId()` as the parent HWND, adds
   `WS_CLIPCHILDREN` to the top-level, and calls
   `CreateCoreWebView2EnvironmentWithOptions` and then
   `CreateCoreWebView2Controller(parentHwnd, ...)`. COM is initialized as STA
   before `QGuiApplication`.
3. Target rect:

   ```cpp
   sceneRect = dockItem->mapRectToScene(QRectF(0, 0, w, h));
   dpr       = window->effectiveDevicePixelRatio();
   pixelRect = round(sceneRect * dpr);
   controller->put_Bounds({x, y, right + 1, bottom + 1});
   ```

   Child HWND coordinates are client-relative physical pixels, matching Qt's
   scene origin.
4. `ICoreWebView2Controller3::put_RasterizationScale(dpr)` and
   `ShouldDetectMonitorScaleChanges(FALSE)` keep CSS pixels aligned with Qt's
   logical pixels at fractional DPI.
5. The WebView2 host child (`Chrome_WidgetWin_0`) is found with
   `EnumChildWindows`. `SetWindowRgn(CreateRoundRectRgn(...))` clips it to the
   same 12 px (× DPR) radius as the QML frame. The nested
   `Chrome_WidgetWin_1`/`Chrome_RenderWidgetHostHWND` windows are inside that
   host, so the parent region clips them too.
6. Geometry is updated by `QQuickItem` x/y/width/height signals, window
   resize/visibility/screen signals, and a 16 ms precise timer as a watchdog.
   A separate "target" and "applied" rect matter: the pre-controller
   placeholder rect must not be treated as already applied.
7. Focus is explicitly bridged in both directions:
   - QML mouse press / `qmlProbe.activeFocusChanged` → `SetFocus(Qt top-level)`
     so keystrokes return from the child HWND to Qt.
   - WebView2 `GotFocus` → clear the stale QML `activeFocusItem` (otherwise the
     QML text field keeps its focus ring while the page receives keys).
8. Optional `--hide-until-ready` keeps `put_IsVisible(FALSE)` until 180 ms
   after `NavigationCompleted`, then reveals the child.
9. On close/aboutToQuit: `ICoreWebView2Controller::Close()`, release all COM
   references and the HWND, then Qt destroys the parent. Logs confirm order.

## Findings

### Input and focus

Real `SendInput` was used against screen coordinates derived from the QML
scene rect (not JavaScript-injected events). The automated run reports:

```text
web input: clicks=1 wheels=1 keys=7 typed=ferrous
QML field text="qml1" activeFocus=1; web keys 7 -> 7
final web:  clicks=2 wheels=1 keys=11 typed=ferrousweb2
RESULT click=PASS wheel=PASS qmlTyping=PASS qmlNoLeak=PASS
       webTypingAfterRefocus=PASS qmlTextRetained=PASS
```

Quirks found without the bridge:

- Clicking the QML text field set QML `activeFocus` but **did not move Windows
  keyboard focus** back from `Chrome_WidgetWin_1`. Typed text continued to go
  to the page (`web keys 7 → 11`) while the QML field looked focused.
- Clicking the page gives keyboard focus to the WebView2 child, but Qt keeps
  its `activeFocusItem` (focus ring/cursor visible in QML). The OS focus and
  Qt focus are independent.
- Tab does not naturally move from QML into the page. The spike uses an
  explicit “Focus web” button / `MoveFocus(PROGRAMMATIC)`. Tab inside the page
  stays in the page (not tested exhaustively).
- IME, clipboard, drag/drop, accessibility, and accelerator-key routing were
  not tested.

These are not WebView2 bugs; they are the standard consequence of a child HWND
living outside Qt's focus model. Any production integration needs the same
two-way bridge.

### Airspace and z-order

- The native child is a real `WS_CHILD` of the Qt top-level. It composites
  **above all QML content**, regardless of QML `z`.
- `02-overlap-popup.png` places a QML card at `x = dockX - 190` with `z:999`.
  Its left 190 px is visible over QML; the right 280 px over the dock is
  completely hidden. A QML badge placed just above the dock frame is visible,
  proving QML still renders above/beside the child when it does not overlap.
- A native top-level popup (or `Popup { popupType: Popup.Window }`) would be a
  separate window and can sit above the child; that path was **not tested**.
  In-scene QML popups, tooltips, hover effects, drag indicators, and context
  menus cannot overlay the page.
- Clicks on the page never reach QML `MouseArea`s underneath. This is the same
  limitation the current egui shell handles by hiding the webview when a
  higher egui layer covers it (`app/src/webdock.rs`).
- Rounded clipping works, but `SetWindowRgn` produces hard, aliased edges. No
  per-pixel alpha, QML transforms, blur, or effects over the page.

### DPI

- `effectiveDevicePixelRatio()` is the correct multiplier for child bounds.
- DPR 1.0: dock 508×605 → WebView2 508×605, radius 12.
- DPR 1.25: dock 508×605 → 635×756 px, radius 15; the page reports
  `devicePixelRatio = 1.25`, so text/layout scale correctly.
- Without `put_RasterizationScale(dpr)`, the page would render at 1 CSS px per
  physical px and look too small at 125%.
- Bounds/screen coordinates were verified with `ClientToScreen` in the input
  tests; click/wheel/typing passed at 1.25.
- Only forced `QT_SCALE_FACTOR=1.25` was tested. A mixed-DPI move between two
  physical monitors was not.

### Startup latency

From `shots/run.log` (warm profile, attach → page ready):

```text
environment ready:   3 ms
controller ready:  143 ms
navigation done:   209 ms   (process t=493 ms)
```

Other warm runs: controller 132–161 ms, navigation 192–231 ms. The very first
run after building (cold browser/disk) was environment 27 ms, controller
427 ms, navigation 495 ms. A fresh WebView2 profile after deleting the folder
was controller 161 ms, navigation 231 ms. The QML window is already responsive
during all of this; controller creation is asynchronous. In practice budget
**0.2–0.5 s** from attach to a visible page, plus content paint.

The WebView2 browser process is launched lazily during controller creation —
environment creation alone is single-digit milliseconds when the runtime is
installed.

### White flash and `DefaultBackgroundColor`

This was measured by grabbing the child screen rect every 60 ms from controller
creation until after navigation.

- Default (`A255 R255 G255 B255`) and explicit
  `put_DefaultBackgroundColor(#14151a)` produce the **same** initial frames:
  luma 254.8, 99.9% pure-white pixels, lasting roughly 120–180 ms.
- So setting `DefaultBackgroundColor` did **not** avoid the pre-first-paint
  white flash in this setup. The host surface is white before the page paints,
  independent of the page background.
- `--hide-until-ready` keeps the child invisible until 180 ms after
  `NavigationCompleted`. The flash probe then sees the dark QML placeholder
  (luma 14.8, white 0.000), and the first visible WebView frame is the page
  (luma 31.3, white 0.002). This is the mitigation to use in production.
- The 180 ms value is empirical for this page/runtime; a real integration
  should wait for a paint signal or poll `CapturePreview`, not hard-code it.

### Resize, splitter, flicker

- Bounds updates are driven by QML geometry signals plus a 16 ms watchdog. Logs
  show dock size and webview pixel size changing on the same tick for most
  steps (e.g. `508x570 → 635x713` at DPR 1.25).
- During the SplitView pulse the child followed `508 → 628 → 508` logical px.
- Mid-resize captures (`05`, `05b`) show the page fully painted; no blank or
  white webview frame appeared. `05-resize-mid_webview.png` is a clean page.
- This is not a sub-frame smoothness measurement. A native child can trail Qt
  by one layout tick; the watchdog bounds that to ~16 ms. One capture also
  showed a transient unpainted strip at the window edge during resize (DWM
  surface catch-up), not in the page content.
- Set `WS_CLIPCHILDREN` on the Qt top-level (done here) to stop Qt from painting
  over the child region.

### Runtime confirmation

Logs from every run include:

```text
Evergreen runtime: 158.0.4370.45
browser process pid 8496 exe C:\Program Files (x86)\Microsoft\EdgeWebView\Application\158.0.4370.45\msedgewebview2.exe
```

This proves the installed Evergreen runtime is used, not a bundled fixed
version. The page’s reduced UA reports `Edg/158.0.0.0` (normal UA reduction).

### Shutdown

`---phase auto` calls `QCoreApplication::quit()`. The close path:

```text
window Close event → controller->Close() → release webview/controller/env
→ Qt destroys the parent → exit code 0
```

Shutdown takes ~260 ms after the controller closes. No
`ferrous-webview-spike.exe` and no `msedgewebview2.exe` process referencing this
spike’s user-data folder remained after the runs. Verified with
`Get-CimInstance Win32_Process`.

## Limits / not covered

- In-scene QML overlays over the page (the core airspace limit). Native
  top-level popups were not implemented/tested.
- IME/CJK input, clipboard, drag/drop, accessibility, downloads, permission
  prompts, context menus (disabled), devtools, and popup windows.
- Mixed-DPI multi-monitor moves; only forced scale factor.
- Long-run memory/leak behavior, many docks, and page crashes/recovery.
- WebView2 composition-controller mode (no child HWND) was not attempted.
- No Rust↔C++ integration; the wry alternative below is analysis, not code.

## Integration gotchas (things that cost time here)

1. **Bounds before controller = dropped.** The first build cached the target
   rect as “applied” before the controller existed. When the controller arrived
   the rect looked unchanged, so `put_Bounds` was never called and the child
   stayed 0×0 while claiming to be visible. Keep target and applied rects
   separate and force the first apply when the controller appears.
2. `WebView2.h` must be included **after** `<windows.h>`; otherwise the MIDL
   interface declarations fail to compile.
3. The visible host is `Chrome_WidgetWin_0` in the app process; its children
   `Chrome_WidgetWin_1` / `Chrome_RenderWidgetHostHWND` belong to
   `msedgewebview2.exe` and are cross-process children. Apply the region to the
   host, not the renderer child.
4. Use the dynamic `WebView2Loader.dll` (copied next to the exe) or the static
   `WebView2LoaderStatic.lib`; both ship in the NuGet package.
5. Call `CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED)` before creating the
   Qt app/window; Qt also uses STA OLE, which is compatible.
6. Child bounds are **physical** pixels relative to the parent client area.
   `QQuickItem::mapRectToScene` returns logical pixels; multiply by
   `effectiveDevicePixelRatio`.
7. Track the QML dock item, not just the window: SplitView drags and layout
   animations move/resize the item without a window resize.
8. `DefaultBackgroundColor` is not a white-flash fix; hide the child until
   content is painted.
9. Qt focus and Win32 focus are separate; bridge both directions explicitly.
10. `SetWindowRgn` clips correctly, including the nested renderer windows, but
    edges are aliased. If smooth corners are required, this path cannot deliver
    them.

## Keeping the existing Rust `wry` WebView2

The current egui app already creates WebView2 via `wry 0.58` as a child window
(`app/src/webdock.rs`, `WebViewBuilder::build_as_child(window)`). Reusing it
from Qt is feasible and avoids reimplementing the ~1,500 lines of C++ in this
spike. What it would take:

1. **Hand the HWND to Rust.** Add a small C ABI (in `ferrous-ffi` or a
   dedicated cdylib), e.g.
   `ferrous_webdock_create(parent_hwnd, url, x, y, w, h)`, plus
   `set_bounds`, `set_visible`, `focus`, `load_url`, and `destroy`. Qt passes
   `QQuickWindow::winId()` and physical pixel rects.
2. **Implement `HasWindowHandle` for the HWND.** wry 0.58.2’s
   `build_as_child` requires only `HasWindowHandle` (no display handle). Wrap
   the HWND in `raw_window_handle::Win32WindowHandle` (non-zero `isize`) and
   return `RawWindowHandle::Win32`. wry then parents its controller to the Qt
   window.
3. **Create/destroy on the Qt GUI thread.** `wry::WebView` is not `Send`, and
   WebView2 needs an STA message pump. The current engine has its own threads;
   route create/destroy/bounds calls through the Qt main thread (FFI invoked
   from the GUI thread, or a queued command processed by a Qt timer). Do not
   create it on the engine thread.
4. **Ownership/lifecycle.** Rust owns the `WebView`, `WebContext`, profile, and
   new-window policy; Qt owns the HWND. Destroy the webview before Qt destroys
   the parent (same close path as this spike). Keep one profile folder for all
   docks, as the egui app does, so sign-ins persist.
5. **Rounded corners.** wry does not expose the controller HWND. Use the same
   `EnumChildWindows` + `SetWindowRgn` trick from this spike (C++ side) after
   creation/bounds changes, or add a small wry hook, or accept square corners.
6. **Focus bridge.** wry does not expose WebView2 `GotFocus`. Either:
   - implement `SetFocus(Qt top-level)` on QML mouse press (C++),
   - poll `GetFocus()` / handle `WM_ACTIVATE` around the child, and clear QML
     `activeFocusItem` when the child gains focus, or
   - add a wry feature/callback for focus changes.
   Without this, typing leaks between QML and the page exactly as observed here.
7. **White flash.** wry’s `with_background_color` maps to
   `DefaultBackgroundColor`, which did not help. Keep the webview hidden
   (`set_visible(false)`) until wry’s page-load callback + a short paint delay,
   then show it.
8. **DPI.** wry’s Win32 backend handles DPI via the parent HWND; verify
   `RasterizationScale` and physical bounds at 1.25/1.5. Existing code already
   passes physical `Rect`s from egui’s `pixels_per_point`.
9. **Airspace policy remains.** wry has the same child-HWND airspace. Port the
   `covered()` logic from `webdock.rs`: hide the webview whenever a higher QML
   layer overlaps it, or use native top-level popups. There is no way to draw
   QML over the page with this architecture.
10. **Testing.** Re-run the same evidence matrix: input/focus, DPR 1.25,
    resize, popup overlap, flash, clean shutdown. The C++ spike is a good
    reference implementation for the Win32-side helpers.

Estimated effort: ~1–2 days for FFI + lifecycle + bounds + focus bridge,
plus a few days for clipboard/IME/drag-drop/accessibility and overlay policy.
Most of the hard work (WebView2 lifecycle, profile, new-window policy) is
already done by wry.

## Recommendation

**Keep wry; do not adopt the raw C++ SDK for production and do not switch to
Qt WebView/QtWebEngine for this milestone.**

- **Keep wry + HWND (recommended).** The existing Rust code already handles
  WebView2 lifecycle and browser-dock policy. Passing the Qt HWND to wry gives
  the same result as this spike with far less duplicate code. Add the focus
  bridge, hide-until-painted, and (if needed) the `SetWindowRgn` helper. Treat
  the airspace limit as a product constraint.
- **Qt WebView: not viable on this Qt.** Qt 6.8.3 here has no Qt WebView or
  Qt WebEngine module installed. Qt WebView’s WebView2 backend on Windows
  arrived in Qt 6.10; even then it wraps the same native child surface, so it
  would not remove airspace. Adopting it means upgrading Qt and re-testing.
- **Qt WebEngine: only if overlaying the browser is mandatory.** It composites
  Chromium in-process and would solve airspace, but it adds a large Chromium
  runtime, packaging/licensing burden, and a different security-update model.
  It is not currently installed, and no measurement was made.
- **Raw C++ WebView2 SDK: reference/fallback.** It is proven here and gives
  direct access to the controller for region and rasterization scale, but it
  duplicates wry and still has every limitation above.

Recommended sequence:

1. Implement the Qt HWND → wry bridge behind the existing `ferrous-ffi`
   boundary (or a small separate cdylib), GUI-thread-only.
2. Add the two-way focus bridge and hide-until-painted behavior.
3. Port the “webview hidden while an overlay covers it” policy; test native
   top-level popups for menus/tooltips.
4. Use this spike’s C++ helpers (`EnumChildWindows`, `SetWindowRgn`,
   `RasterizationScale`, `ClientToScreen` mapping) as the reference for the
   Win32 edge cases.
5. Only revisit a composited browser (WebView2 CompositionController into Qt’s
   D3D11/12 scene graph, or Qt WebEngine) if rendering UI above the page
   becomes a hard product requirement.

## Process hygiene

The auto run exits by itself (`QCoreApplication::quit()`); the close path was
also exercised by the interactive window. No spike process or WebView2 process
using this spike’s profile was left running. Only `qt-webview-spike/` was
created/modified.
