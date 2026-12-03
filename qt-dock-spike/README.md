# Ferrous Studio — Qt Quick docking risk spike (KDDockWidgets 2.5.1)

Status: **untracked spike**, no commit. Everything here is disposable.
Phase-1 question: *is KDDockWidgets' Qt Quick frontend viable for Ferrous'
8-panel shell?*

**Verdict: viable with guardrails.** The Qt Quick frontend builds and runs an
8-panel, tabbed, nested-split, multi-floating-window layout with save/restore in
~30–50 ms, real native floating windows and correct high-DPI behaviour. Four sharp
edges are release-blocking if Ferrous needs them in phase 1:

1. **Side bars / auto-hide are broken.** Enabling
   `Flag_TitleBarShowAutoHide` or `Flag_AutoHideSupport` crashes the Qt Quick app
   at QML load with `0xC0000005` (access violation). The API-only path
   (`DockWidget::moveToSideBar()`) logs
   `Minimization supported, probably disabled in Config::self().flags()` and
   does nothing.
2. **Tab reordering is unimplemented.** `QtQuick::TabBar::moveTabTo()` is a no-op
   in v2.5.1 *and* `LayoutSaver` did not round-trip the visual tab order
   (saved `Controls,Browser` → restored `Browser,Controls`).
3. **Segmented drop indicator is QtWidgets-only.** The Qt Quick backend prints
   `Only QtWidget backend supports segmented drop indicators`; the Classic
   indicator works.
4. **`LayoutSaver::restoreLayout()` is not transactional.** A layout referencing
   a missing dock (`ghost-panel`) returned `true`, left an empty dock column,
   floated the replaced panel, and produced a third floating window. Ferrous
   must preflight + snapshot/rollback around it.

Recommendation: use **declarative QML for panel content and docking**, plus a
**small C++ adapter** for the layout envelope, preflight/rollback, tab-order
repair and platform checks. Do not ship a raw `LayoutSaver` blob as the
workspace format. See [Integration shape](#integration-shape).

---

## Environment

| Item | Value |
|---|---|
| OS | Windows 11, single 2560×1440 monitor @ 100% |
| Qt | **6.8.3** `msvc2022_64` (`D:\Qt\6.8.3\msvc2022_64`) |
| KDDockWidgets | **v2.5.1**, commit **674f28453219dddedafd4b8f33cf094e8e546be3** |
| Compiler | MSVC 19.52.37029.0 (Visual Studio 18 Community) |
| CMake / Ninja | CMake 4.5.1 / Ninja 1.13.2 |
| Git | 2.56.1 |
| Ferrous branch / HEAD | `ui/modern-shell` / `125283e` |

KDDockWidgets v2.5.1 is `GPL-2.0-only OR GPL-3.0-only`. It fits Ferrous'
GPL-3.0 licensing (see [Licensing](#licensing)).

## Layout of this spike

```
qt-dock-spike/
  CMakeLists.txt
  main.cpp                 # app bootstrap, flags, QML engine
  src/TestController.*     # C++ adapter: automation, LayoutSaver envelope,
                           # native-window inspection, screenshots
  qml/Main.qml             # ApplicationWindow + 8 declarative KDDW.DockWidgets
  qml/Panel.qml            # Ferrous-like panel content (one reusable component)
  scripts/run-phase.ps1    # runs one verification phase with the right PATH
  shots/                   # screenshots + *-report.json evidence
```

Build artefacts live outside the repo: `D:\KDDockWidgets`,
`D:\build\kddw`, `D:\build\kddw-install`, `D:\build\ferrous-dock-spike`.

## Build (reproducible)

All commands run from a **x64 Native Tools** prompt
(`vcvars64.bat`), or prefix with
`cmd /c "call "...\vcvars64.bat" && ..."`.

### 1. KDDockWidgets 2.5.1, Qt Quick frontend + QML module

```bat
git clone --depth 1 --branch v2.5.1 https://github.com/KDAB/KDDockWidgets.git D:\KDDockWidgets

cmake -S D:\KDDockWidgets -B D:\build\kddw -G Ninja ^
  -DCMAKE_BUILD_TYPE=Release ^
  -DKDDockWidgets_FRONTENDS=qtquick ^
  -DKDDockWidgets_QML_MODULE=ON ^
  -DKDDockWidgets_EXAMPLES=OFF ^
  -DKDDockWidgets_TESTS=OFF ^
  -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64 ^
  -DCMAKE_INSTALL_PREFIX=D:\build\kddw-install

cmake --build D:\build\kddw
cmake --install D:\build\kddw
```

Observed: 131 build edges, Release DLL
`D:\build\kddw\bin\kddockwidgets-qt62.dll`, QML module plugin
`D:\build\kddw\com\kdab\dockwidgets\kddockwidgetsplugin.dll`.
The configure step emits CMake policy warnings (`CMP0156`, `QTP0004`) but builds
cleanly.

**Packaging gotcha:** with a shared build, `cmake --install` installs headers,
the DLL and CMake config, but **not** the `com/kdab/dockwidgets` QML module
directory. The spike consumes the build-tree module
(`-DKDDW_QML_IMPORT_DIR=D:/build/kddw`, runtime override
`KDDW_QML_IMPORT`). A release must copy that directory (qmldir, QML files,
plugin DLL, qmltypes) next to the app or into the Qt QML import path.

Also: the installed `KDDockWidgets-qt6Config.cmake` unconditionally does
`find_dependency(Qt6Widgets)`, even in a Qt-Quick-only build. Qt Widgets must be
present at configure time.

### 2. Spike app

```bat
cmake -S qt-dock-spike -B D:\build\ferrous-dock-spike -G Ninja ^
  -DCMAKE_BUILD_TYPE=Release ^
  -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" ^
  -DKDDW_QML_IMPORT_DIR=D:/build/kddw

cmake --build D:\build\ferrous-dock-spike
```

The app is deliberately a **console** subsystem executable so the automated
checks are visible in CI logs. It links `KDAB::kddockwidgets`,
`Qt6::Quick`, `Qt6::QuickControls2`, `Qt6::Test` and uses the QML module at
runtime.

### 3. Run

```powershell
# one of: run1 | restore | sidebar | dpi | interactive
pwsh -File qt-dock-spike/scripts/run-phase.ps1 run1
pwsh -File qt-dock-spike/scripts/run-phase.ps1 restore
pwsh -File qt-dock-spike/scripts/run-phase.ps1 sidebar
pwsh -File qt-dock-spike/scripts/run-phase.ps1 dpi        # QT_SCALE_FACTOR=1.5
pwsh -File qt-dock-spike/scripts/run-phase.ps1 interactive
```

`run1` is the full demo/verification pass. It closes at the end (process exits),
then `restore` starts a **fresh process** and restores the JSON saved by `run1`.
`interactive` leaves the window open for manual use; close it yourself.

Screenshot/report output: `qt-dock-spike/shots/`.

## Demo

1440×860 `ApplicationWindow`, dark studio styling, 8 `KDDW.DockWidget`s:

| Panel | Initial docking |
|---|---|
| Scenes, Sources | tabbed group in the left column |
| Preview | centre (largest area) |
| Mixer | bottom of centre (nested split) |
| Stats, Performance | tabbed group bottom-right (nested split) |
| Controls | top of right column |
| Browser | below Controls (nested split) |

Tabs, nested splits, toolbar (Save/Restore/Float Stats), close buttons and
floating title bars are all KDDW widgets; the guest content is `Panel.qml`
with a `kddockwidgets_min_size` hint.

### Automated verification phases

`run1` (single process):

1. Screenshot the initial docked layout (`01-docked.png`).
2. Synthetic title-bar drag of **Mixer** out of the main window, with real
   cursor movement + `QMouseEvent`s → floating group. Captures the Classic drop
   indicator during a subsequent drag (`02b-drop-indicator.png`).
3. Drag the floating window back onto the main window → re-dock.
4. Float **Stats** and **Performance** as two independent floating groups
   (`05-two-floating.png`).
5. Dock both back; tab **Browser** into **Controls**; attempt tab reorder;
   screenshot (`06-tabs-reordered.png`).
6. Float Stats + Performance again, save the envelope + layout JSON
   (`ferrous-layout.json`), write a deliberately bad copy
   (`ferrous-layout-bad.json`, `scenes` → `ghost-panel`), then exit.

`restore` (fresh process): restore the saved envelope; compare 8 panels, two
floating windows, tab count, tab order; then restore the bad copy and inspect
the damage.

`sidebar`: restore, then `moveToSideBar(Browser)` + overlay toggle attempts.

`dpi`: float a panel under `QT_SCALE_FACTOR=1.5`; compare main/floating/screen
DPR.

## Results

Machine-readable evidence: `shots/run1-report.json`,
`shots/restore-report.json`, `shots/sidebar-report.json`,
`shots/dpi-report.json`. These contain the full panel/window state at each step,
native HWND hex handles, geometries, DPR, tab order and check results.

| Check | Result | Detail |
|---|---|---|
| 8 declarative DockWidgets | PASS | 8/8 |
| Initial tab groups / nested splits | PASS | 2 tabbed groups, nested left/right/bottom |
| Drag panel out to float | PASS | synthetic title-bar drag → `isFloating=true` |
| Floating is a native top-level window | PASS | distinct HWND, `QWindow::isTopLevel()`, separate `QQuickWindow` |
| Guest item reparented per window | PASS | guest Panel's `window()` is the floating `QQuickWindow` (own handle) |
| Drag floating panel back / re-dock | PASS | drop onto main window → `isFloating=false` |
| Two independent floating groups | PASS | 2 floating windows, 2 distinct visible HWNDs |
| Tab two panels | PASS | Controls + Browser tab group |
| Tab reordering | **FAIL** | `QtQuick::TabBar::moveTabTo()` is a no-op in 2.5.1 |
| Save envelope + JSON | PASS | schema `ferrous.dock-layout` v1, 35 KB |
| Restore in fresh process | PASS | `restoreLayout()` true in **30–52 ms**, 8/8 open, 2 floating |
| Restore tab order | **FAIL** | saved `[Controls,Browser]` → restored `[Browser,Controls]` |
| Restore unknown dock (transactional) | **FAIL** | returned `true`; empty column + 3rd floating window; 8/8 still open |
| Side bar move | **FAIL** | API no-op with minimization-disabled warning |
| Side bar overlay | **FAIL** | no side bar exists |
| Auto-hide flags | **CRASH** | `0xC0000005` at QML load (`--autohide`) |
| DPI 150% floating window | PASS | main/floating/screen DPR all 1.5 |

### What worked well

- **Declarative QML API is compact.** 8 panels + nested layout is ~60 lines of
  `addDockWidget`/`addDockWidgetAsTab`; no C++ view factory required.
- **Floating windows are real native windows.** Separate `QQuickWindow`s with
  distinct HWNDs and window titles; the guest Panel's `window()` becomes the
  floating window, so each floating group has its own scene graph. No "same item
  in two windows" warnings in our runs.
- **Save/restore is fast.** ~30–50 ms for this layout, including two floating
  windows and nested splits.
- **DPI is consistent.** At `QT_SCALE_FACTOR=1.5`, main, floating and screen DPR
  all report 1.5, and the floating window stays a separate top-level window.
- **Classic drop indicator works well** and is clearly visible
  (`02b-drop-indicator.png`): directional buttons plus the centre tab target.
- **Tabs and tab closing** work; tab content/current tab mostly behaves during
  the session.

### What did not work / caveats

- **Segmented indicator unsupported on Qt Quick** (warning at startup). It is a
  QtWidgets-only feature in 2.5.1.
- **Tab reorder + tab order persistence.** `moveTabTo` is empty in
  `src/qtquick/views/TabBar.cpp`. LayoutSaver restored a different visual order
  for a manually tabbed group. If Ferrous needs user-draggable tabs, patch KDDW
  (implement `moveTabTo` in the Qt Quick TabBar and mirror it in the model) or
  avoid the feature.
- **Empty group artifact after tabbing.** Immediately after moving Browser into
  Controls, an extra empty "Browser" title bar/group remained in the layout
  (visible on the right in `06-tabs-reordered.png`). It disappeared after
  save/restore. This is cosmetic in the spike but would be visible to users.
- **Side bars unusable.** See the crash/no-op above. `Flag_TitleBarShowAutoHide`
  and `Flag_AutoHideSupport` both crash before the window is shown:
  `--phase interactive --autohide` → `-1073741819` (`0xC0000005`). Reproduce
  with the built app; no source edits needed.
- **LayoutSaver is lenient, not transactional.** Unknown dock IDs are accepted;
  the restore returns `true` but mutates the layout (empty column, extra
  floating window). There is no rollback.
- **QML module install gap / Qt6Widgets dependency** described above.
- **Per-window scene graph:** each floating window gets its own
  `QQuickWindow`/scene graph. That is what makes native floating possible, but
  Qt Graphical Effects (and any shared-item tricks) cannot span windows;
  KDDW's own Qt Quick README warns about this. Our panels avoid cross-window
  effects.
- **Default QML chrome is system-palette based.** The spike sets an application
  palette to darken title bars/tabs, but the active-tab contrast is still weak.
  A product shell will need custom KDDW `TitleBar.qml`/`TabBar.qml` components
  (see KDDW's `examples/qtquick/customtitlebar` and `customtabbar`) to match the
  Ferrous theme rather than relying on the stock chrome.
- **Single-monitor DPI test.** The machine has one monitor at 100%; we could not
  physically drag between differently-scaled monitors. The 1.5× run exercises
  the DPR plumbing, not a mixed-DPI monitor transition.
- **Toolbar styling:** UI is intentionally minimal; Qt Quick Controls Basic
  style is forced for a dark look. Not a product UI.

## Is the QML frontend mature enough for an 8-panel app?

**Yes for the core docking shell, no for a "no-compromises" studio shell yet.**

The Qt Quick frontend is not a toy: declarative dock widgets, nested splits,
tabs, native floating groups, LayoutSaver round-trip and high-DPI all work. For
an 8-panel Ferrous layout it is a credible alternative to the QtWidgets
frontend, and it keeps the panel UI in QML.

The blockers are concentrated in secondary interactions (side bars, tab
reordering) and in restore robustness. Those are exactly the areas where a
studio shell accumulates product requirements. Treat them as explicit phase-1
scope decisions:

- If Ferrous needs auto-hide side bars or user-reorderable tabs in the first
  release, budget for **patching/vendoring KDDW** (GPL allows it) or choose the
  QtWidgets frontend.
- If the first release can ship fixed tab order and no auto-hide, the Qt Quick
  frontend is viable now, provided the C++ adapter below wraps restore.

## Integration shape

**Recommended: QML plugin for the shell + a thin C++ adapter.** This spike is
that shape.

- **QML plugin (`com.kdab.dockwidgets`)**
  - `DockingArea` + `DockWidget` declarations per workspace.
  - Panel content as ordinary QML components (`Panel.qml`), one source of truth
    for the Ferrous look.
  - Toolbar/menus in QML call into the adapter for persistence.
- **C++ adapter (not a full C++ frontend)**
  - Owns the layout envelope and schema/version migration.
  - Preflights restore: required unique names, expected floating count, tab
    groups; refuses unknown IDs **before** calling LayoutSaver.
  - Snapshots the current layout to a recovery slot and restores it if the new
    layout fails verification.
  - Repairs tab order after restore (or is the place where a KDDW patch is
    invoked).
  - Exposes window/HWND/DPR diagnostics, save/restore, reset, and future
    multi-window support.
  - Keeps KDDW types out of most of the app; QML only needs the import.
- **Why not pure QML?** QML `LayoutSaver` has no schema validation, preflight,
  rollback, or tab-order repair. Our `TestController` demonstrates the ~300-line
  adapter that closes those gaps.
- **Why not C++-only?** You would rebuild the declarative layout and lose QML
  hot-reload-friendly panel content for no benefit; the QML plugin already
  exposes the needed API.

### Layout JSON envelope

Save (atomic write, e.g. `QSaveFile`):

```json
{
  "schema": "ferrous.dock-layout",
  "schemaVersion": 1,
  "app": "FerrousStudio",
  "kddwVersion": "2.5.1",
  "qtVersion": "6.8.3",
  "savedAt": "2026-12-03T…Z",
  "workspace": {
    "panels": [ { "name": "scenes", "floating": false, "tabIndex": 0, ... } ],
    "groups": [ { "docks": ["scenes","sources"],
                  "tabOrder": ["Scenes","Sources"],
                  "currentIndex": 0 } ]
  },
  "layout": { "…": "verbatim KDDockWidgets LayoutSaver JSON…" }
}
```

Rules:

1. Reject unknown `schema`/`schemaVersion` without touching the layout; offer
   migration from older versions.
2. Compare `workspace.panels[].name` against the workspace manifest and the
   live `DockRegistry` before restore; refuse (or create a factory) if any ID is
   unknown.
3. Save a recovery copy of the current layout before restoring; verify 8 panels
   open, expected floating count, expected tab groups; on failure restore the
   recovery copy and report a non-fatal error.
4. Do not treat the inner `layout` object as a stable public API. Pin
   KDDW 2.5.1, keep a per-version migration hook, and regenerate fixtures when
   upgrading.
5. Persist tab order in `workspace` even though KDDW 2.5.1 does not restore it:
   the adapter can reapply it once the Qt Quick `moveTabTo` no-op is patched.
6. Store per-workspace files (e.g. `workspaces/<id>.json`) with a `layoutVersion`
   counter and a `.bak`; avoid a single global blob.

## Licensing — files to ship

KDDockWidgets v2.5.1 is dual-licensed **GPL-2.0-only OR GPL-3.0-only**. Ferrous
is GPL-3.0, so select **GPL-3.0-only** and comply with GPLv3:

- `LICENSE.txt` — KDDW's main license/notice (from the KDDW root).
- `LICENSE.GPL.txt` — KDDW's GPL text.
- `LICENSES/GPL-3.0-only.txt` — canonical GPLv3 text (KDDW ships it under
  `LICENSES/`; also keep `GPL-2.0-only.txt` if distributing dual-license
  notices).
- `3RDPARTY.md` — KDDW's third-party notices (zlib, etc.), if present in the
  release's dependency set.
- **Complete corresponding source**: KDDW v2.5.1 source (unmodified upstream
  tarball/URL + exact commit) together with the build scripts/flags used here.
  If Ferrous patches KDDW (e.g. tab reorder), publish the patched source or a
  written offer valid for three years. Do not rely on "it's on GitHub" alone;
  GPL requires conveying the source with the binary or a written offer.
- Attribution in the About dialog: KDDockWidgets/KDAB copyright and GPL notice.

Qt 6.8.3 is available under LGPLv3/GPLv3 (commercial otherwise). Ship the Qt
license texts used by the distribution (`LICENSE.LGPL3`, `LICENSE.GPL3` from the
Qt installation), keep Qt dynamically linked, and provide the corresponding Qt
source/offer as required. The KDDW QML plugin and library DLLs are GPLv3 in this
build, so the combined Ferrous binary is distributed under GPLv3-compatible
terms.

## Screenshots (`shots/`)

| File | Shows |
|---|---|
| `01-docked.png` | initial 1440×860 docked layout, tabs + nested splits |
| `01-docked-desktop.png` | desktop context |
| `02-drag-in-progress.png` | panel detached during synthetic drag |
| `02b-drop-indicator.png` | **Classic** drop indicator while dragging over the main window |
| `03-one-floating.png` | one floating group (native window) |
| `04-redocked.png` | panel re-docked into the layout |
| `05-two-floating.png` | **two independent floating groups** over the desktop |
| `06-tabs-reordered.png` | Controls+Browser tabs; note empty group artifact on the right |
| `07-before-save.png` | final state saved: 2 floating + 2 tab groups |
| `08-restored.png` | fresh process after restore (main window) |
| `08-restored-window-*-Stats.png`, `08-restored-window-*-Performance.png` | restored floating groups captured directly from their own `QQuickWindow` |
| `08-restored-desktop.png` | fresh process after restore; desktop context (floating windows can be behind a foreground app) |
| `10-bad-restore.png` / `10b-bad-restore-desktop.png` | damage from unknown dock ID: empty column, 3rd floating window |
| `10b-bad-window-*-Scenes.png` | the floating Scenes window created by the failed restore |
| `11-sidebar.png` | sidebar move attempt (no-op) |
| `14-dpi-floating.png`, `14-dpi-window-*.png` | 150% scaling: floating panel and main window DPR 1.5 |

Desktop grabs show the actual z-order; when another application is foreground,
KDDW's floating windows can be occluded, so the spike also captures each
floating window directly (`*-window-*.png`).

The sidebar phase stops after the failed move, so no overlay/restore-from-sidebar
screenshots exist; there is no side bar to toggle.

## Reproducing the crash finding

```powershell
pwsh -File qt-dock-spike/scripts/run-phase.ps1 interactive
# then close the window; or directly:
D:\build\ferrous-dock-spike\ferrous-dock-spike.exe --phase interactive --autohide
# exit code -1073741819 (0xC0000005), no window shown
```

The crash occurs before `Main.qml` is instantiated (even with the 2-widget
`minimal.qml` used during triage). `Flag_TitleBarShowAutoHide` alone and
`Flag_AutoHideSupport` both reproduce it; basic flags
(`Flag_AllowReorderTabs`, `Flag_TabsHaveCloseButton`) do not.

## Cleanup / scope

- Only `qt-dock-spike/` was added to the repo (untracked). No existing Ferrous
  files were modified; no commit.
- Build/QML trees are under `D:\KDDockWidgets`, `D:\build\kddw*`,
  `D:\build\ferrous-dock-spike`. Delete them to reclaim space.
- Every automated phase exits by itself. The `interactive` phase is the only one
  that leaves a process running; close it or kill
  `ferrous-dock-spike.exe`.
