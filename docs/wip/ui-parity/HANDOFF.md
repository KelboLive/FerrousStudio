# UI parity handoff - for whoever can build and run the shell

Written 2026-12-06 against `ui/modern-shell` 57326b2. Everything below was written **without a compiler,
Qt or the exe** (the authoring session could only read and edit files). Nothing in this branch has been built.
Treat each commit as a proposal that has to survive `cmake --build` and a capture.

## 0. The target and the comparison that matters

Target: `docs/mockups/ui-studio-v4.html` (1440 x 725). Geometry from the mockup, colours from `Theme.qml`.
The state to compare against is `ui-qt/build/verify/13-docked-default.png` (and a clean, un-fixtured capture;
see section 3). The coverage doc marks every session surface DONE, but that capture is visibly not the mockup.
Do not trust a DONE row without a capture beside the mockup.

## 1. What this branch contains (3 commits on top of 57326b2)

| Commit | Files | What |
|---|---|---|
| dock chrome | `FerrousTitleBar.qml`, `FerrousTabBar.qml`, `main.cpp`, `CMakeLists.txt` | KDDW's SystemPalette title bar and tab strip replaced through a `ViewFactory` subclass (`titleBarFilename()` / `tabbarFilename()`). 30 px kicker header, Float/Close keys (named, Tab-focusable), 28 px tab strip with accent underline. Both derive from KDDW's `TitleBarBase` / `TabBarBase` (read from `D:\build\kddw\com\kdab\dockwidgets`), so drag, double-click, tab select and floating windows keep KDDW's wiring |
| rail | `DockRail.qml` | `showMenu` now defaults to false (the title bar carries Float/Close); a rail with no actions is a 24 px fact strip, with actions 30 px |

## 2. First things to check when it builds

1. **Resource path.** The factory looks for `:/qt/qml/FerrousShell/FerrousTitleBar.qml` (QTP0001 NEW). If it is not
   there the log says `dock chrome: ... not found, using KDDW's own` and the old look returns. Fix the prefix in
   `FerrousViewFactory::pick` rather than the QML.
2. **Qt cache trap.** `cmake --build` alone does not restage edited QML: delete `ui-qt\build\.rcc\qmlcache` first.
3. **Title bar contract.** `TitleBarBase` reads `parent.titleBarCpp`; if the Loader parent changes in a KDDW update
   the title bar goes blank. Floating windows load the same file (`FloatingWindow.qml` reads `heightWhenVisible`).
4. **Tab strip.** Needs two docks in one group to appear (KDDW hides it for one tab). Check click-to-select and
   tab drag-out; selection comes through KDDW's redirector and `getTabIndexAtPosition()`, not our mouse handling.
5. **a11y walk (case 332) and VALIDATION.md.** The panel `⋯` is gone from most rails, and the title keys are new Tab
   stops. The walk asserts only "no unnamed stop", but `docs/VALIDATION.md` lines ~436-437 list the old stops.
6. **Overlay.** The captures in hand have a hardware-monitor overlay (GPU/MEM/CPU/RAM/D3D11) drawn over the top-left.
   Close it before capturing; it hides the app bar chips and the Scenes/Sources headers.

## 3. Capture protocol (so the comparison is honest)

* Rebuild clean, close any overlay, one `ferrous_qt` at a time.
* The default composition needs `Layout -> Reset to default` (View menu now), because a saved layout overrides it.
* `--verify` forces fixtures (Verify Game scenes, colour bars, diagnostics overlay); it is evidence for behaviour,
  not a picture of the product. Take the parity capture from a normal run at 1440 x 725 and the mockup beside it.
* Run `--verify` in the foreground with stdout captured (see the brief: `QT_ASSUME_STDERR_HAS_CONSOLE=1`, `cmd /c ... > log`).

## 4. Measured gaps, capture 13 vs the mockup (what is still different)

| Surface | Mockup | Build | Cause | Status |
|---|---|---|---|---|
| Dock header | one 30 px row, kicker left, actions right | KDDW title bar **and** a rail row | title bar was stock | title bar restyled here; the rail still adds a row where it has actions (Scenes, Sources, Stats, Mixer). Folding rail actions into the title bar needs the guest to reach `titleBarCpp` (e.g. a property on the DockWidget guest that the title bar reads); not started |
| Tab strip | 28 px, accent underline | stock QQC TabBar | stock | restyled here |
| App bar | wordmark, 2 chips, command entry, fps, dropped, REC pill, `⋯` | matches since 57326b2; idle shows a Record button | the mockup has no idle state | decision D5 |
| Scenes | 2-column tiles, name 10.5 px, TRANSITION card with Configure **and Transition** | tiles + "3 SRC" meta, card has Configure only | no ABI for "switch with transition" | decision D1 |
| Sources | tree, mono meta right, eye/lock | tree present | - | compare after the title bar change |
| Preview | PGM tile + 72 px PVW tile + `Fade ->` button | PGM + a 9:16 *target* schematic | no Studio-Mode render half, so no live PVW | decision D2 |
| Preview header | one dockh row | title bar + 24 px "Live  Main Scene" strip + switch row | rail | partly improved by the 24 px strip |
| Stats | kicker rows ENCODE/COMPOSE/DROPPED/VRAM + GPU/CPU bars, spark above | Stats/Performance tabs, long labelled list | narrow mode exists but the capture is the wide form | check at the real 186 px column |
| Mixer | rows with track badges 1/2/3, M/S/MON, master block with INT/TP/LRA boxes and LIMITER | rows + master; INT/TP/LRA boxes landed in 878cf5a | no limiter field in the ABI | decision D3 |
| Status bar | engine state, fps, last action | present | - | compare |

## 5. Decisions the owner has to make (none are mine to make silently)

All five are resolved (owner, 2026-12-06):

* **D1 Transition button (Scenes).** **KEEP disabled with a stated reason** ("needs Studio Mode").
  The a11y walk confirms the stop ("Configure transition?", disabled).
* **D2 PVW tile (Preview).** **Empty state.** Draw the tile with "Studio Mode off" and a disabled
  `Fade ->`; the 9:16 schematic stays the Vertical frame mode only. (Still to build — §6 step 2.)
* **D3 LIMITER row (Mixer).** **Leave absent** — no field in `ferrous.h` / `mixerbridge.h`, and a
  `no data` row is a dead control. (Decided earlier; unchanged.)
* **D4 Collection/Profile chips hide below 900 / 1080 px.** **Keep the width gates.**
* **D5 Idle Record button in the app bar.** **Keep as a plain accent button.** (Decided earlier;
  unchanged; landed in 57326b2.)

## 6. Suggested order for the next session

1. Build this branch clean; fix compile errors; capture and compare the dock chrome first (section 2).
2. Resolve D1-D5 with the owner, then do Preview and Scenes.
3. Convert the remaining stock `Menu {}` blocks (Scenes/Sources context menus etc.) to `FerrousMenu` + `FerrousMenuItem`.
4. Fold rail actions into the title bar if the double header still reads as two rows.
5. Only then move rows in `docs/UI-REDESIGN-COVERAGE.md`, each with its capture name.

## 7. Result log

### 2026-12-06 — vibe-parity batch (white edges + palette drift)

Owner feedback on `parity-dock-chrome-normal.png`: "white edges are hideous … not at all very
similar to the mockup". Pixel forensics found two concrete causes, both fixed:

* **White edges.** KDDW's stock `DockWidgetView.qml` is a `Rectangle` with no `color` — opaque
  white. Our panels are rounded (`Theme.radius` 12), so pure `#FFFFFF` showed through the corner
  cut-outs wherever docks met (measured in the old capture at the Scenes/Sources boundary, and at
  every dock edge, on all three themes). Fixed by `FerrousDockWidgetView.qml` (same contract,
  `color: "transparent"`) wired through `FerrousViewFactory::dockwidgetFilename()`; a missing
  resource degrades to the stock file, same `pick()` path as the title bar.
* **Palette drift.** Graphite had drifted warm/gray next to the mockup's cool blue-blacks, and the
  `QPalette` seed left `Mid`/`Dark`/`Light`/`Midlight`/`Shadow` unset, so KDDW's `Group.qml` frame
  (`systemPalette.mid`) and any Basic-style fallback drew system neutrals (`#282828` strips, the
  white view). Graphite tokens now match `ui-studio-v4.html :root` verbatim (`--bg #04050a`,
  `--panel #0a0c15`, `--raise #10131d`, `--line #1b2133`, `--text #f4f7ff`, `--muted #9aa6bd`,
  `--accent #5f8bff`, `--accent2 #22d3ee`) with two documented AA-gated exceptions: `faint` stays
  `#7b8798` because the mockup's `#6b7691` measures 4.29:1 on panel (< 4.5 floor), and the palette
  seed sets every role KDDW or a Basic control can read.

Evidence (normal run, fresh layout, 1440 x 860): `ui-qt/build/verify/parity-vibe-normal.png` —
zero white pixels in the old wedge zone, zero `dock chrome: … not found` fallback warnings, zero
QML errors. A11y smoke 330–332 re-run on the new tokens: 87 contrast pairs × 3 themes, 0 below
4.5; 140-stop focus chain, 0 unnamed.

Still structural, not this batch: the mockup's docks are flush 1 px-grid cells while KDDW keeps a
dark splitter gap with its own handles; decide whether to chase it (KDDW `Separator`/splitter
styling) or accept it as the documented dock-framework difference.
