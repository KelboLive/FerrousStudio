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
5. Only then move rows in `docs/archive/UI-REDESIGN-COVERAGE.md`, each with its capture name.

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

### 2026-12-06 — grid-parity batch (flush 1 px cells, owner: "1:1 parity, no compromise")

The owner rejected the remaining dock-framework difference: the mockup's studio area is
`.studio{display:grid;gap:1px;background:var(--line)}` with **flat** `.dock` cells (no radius, no
frame) and a `border-bottom:1px solid var(--line)` header rule. The build had rounded panels with
their own `lineSoft` frame inside KDDW's 5 px window-coloured separator strips and a
transparent `systemPalette.mid`-framed Group — a 9 px dark gutter per boundary, measured at
x=174–182 in `parity-vibe-normal.png`. Four coordinated changes make the grid flush:

* `Config::self().setSeparatorThickness(1)` in `main.cpp` (startup-only per KDDW's contract; also
  sets `layoutSpacing`, which defaults to the same gap).
* `FerrousSeparator.qml` via `separatorFilename()`: fill `Theme.border` (the mockup's `--line`),
  the stock SeparatorView drag contract forwarded unchanged (press/release/move/double-click).
* `FerrousGroup.qml` via `groupFilename()`: derived from KDDW's `Group.qml` with every property and
  C++ hook byte-identical and exactly three visual changes — opaque `Theme.panelFill` on the flat
  shells (`"transparent"` on Studio Glass, where stacking two 88 % films would erase the blobs),
  radius 0, no frame. The stock file's transparent fill let the window background show through the
  1 px content margin and the radius-2 corners around every cell.
* The 16 dock-guest panel roots (`ScenesPanel` … `SoundboardPanel`, `BrowserPanel` was already
  flat) lose `radius: Theme.radius` / their 1 px `lineSoft` frame: flat cells, the hairline is the
  only edge. `FerrousTitleBar`'s bottom rule moves `lineSoft` → `Theme.border` (the mockup's
  `.dockh` uses the full line token).

Evidence (normal run, fresh layout, 1440 x 860): `ui-qt/build/verify/parity-grid-normal.png` —
exactly 1 px `#1B2133` hairlines at every cell boundary (x=176 / 403 / 1253 at y=300; y=651 at
x=600) and a 1 px `#1B2133` header rule at y=74; zero white pixels outside the app-bar text (124
bright pixels, all text); startup column widths 176 / 226 / 186 / 182 — the mockup's grid columns
verbatim; zero `dock chrome: … not found` fallbacks. A11y smoke 330–332: 87 contrast pairs × 3
themes, 0 below 4.5; 140-stop focus chain, 0 unnamed.

Two known costs / open points, not silently dropped:

* **Resize is now a 1 px target.** The mockup has no resize at all; KDDW's drag lives on the
  separator strip, so docking edges are hairline-aimed now (double-click still works). If the owner
  wants a fatter invisible grab margin, the MouseArea can overhang its 1 px parent — untested, the
  neighbouring Group's hover-claiming MouseArea likely eats the overlap.
* **Control borders stay a11y-gated.** The mockup draws control borders in `--line`, which measures
  1.31:1 on the panel — below the 3:1 floor `docs/archive/A11Y-GAPS.md` §3 set for identifying edges. The
  kit keeps `fieldEdge`/`selectedEdge` (≥3:1) on inputs and selected controls; a decorative sweep of
  tile/hairline borders toward `--line` is queued as its own step, inputs stay gated.

### 2026-12-06 — 1:1 surface batch (all six mockup docks + every panel header)

Owner: "Make everything a 1:1 with the mockup… do not stop until the UI is 1:1 parity with the
entire mockup." This batch closes the structural gap the earlier batches left open: the build was
still **two headers per dock** (KDDW title bar + DockRail) and the panels still carried pre-mockup
bodies. Evidence capture: `ui-qt/build/verify/parity-full-normal.png` (normal run, fresh layout,
1440 x 860), startup/settled columns 176 / 226 / stats 186 / band 182.

**Header fold (all 13 docks).** `DockActions.qml` (new singleton): a panel registers a Component of
header actions keyed by its KDDW title — `register` (right-aligned, after the mockup's `grow`),
`registerLead` (hugging the kicker), `registerKicker` (header text override without renaming the
dock). `FerrousTitleBar.qml` renders exactly one 30 px `.dockh` row: 9 px uppercase tracked faint
kicker, lead actions, right actions, then the quiet Float/Close keys (`DockHeaderKey.qml`, 24 px,
named, Tab-focusable — the mockup draws no keys but removing them strands the user). Scenes,
Sources, Preview, Stats, Mixer, Filters, Controls, Performance, Properties, Link, TikTok and TikTok
Chat no longer draw a rail row; the seven non-mockup docks had no dock actions at all (their rails
were text facts + a Float/Close duplicate), so their headers are now kicker + keys with nothing
lost. The mixer registers the kicker "Audio" (its dock stays titled "Mixer" for layout files).

**Shared components.** `FerrousChip.qml` (new): the mockup `.chip` — 22 px, mono 10 DemiBold,
letter-spacing 0.5, 999 pill, 1 px `--line`, tones plain / acc / clip / live. `FerrousSegmented`
restyled to `.seg`: `--raise` well (Theme.surface, radius 6), DARK `--panel` selected tile
(radius 3, 10 px, no weight shift) — the inverse of the old raised-surface tile. `FerrousButton`
gained `ghost` (transparent fill, `.btn.ghost`) and `liveChip` (`.chip.live` #ff4d6d; ink stays
dark at 5.8:1 — white on #ff4d6d is 3.2:1). `Theme.qml` gained the mockup-exact literals the
palettes cannot carry (`mockLive/Good/Warn/Well/Shell/Inset/ClipCap/Box/Master/TrOff/TrOn/KnobA/B/
Edge/KeyA/B/HotInk/MonInk/Tag/Ink`, `lockOff/On`, `clipInk`, `radius6/3/2`) — theme.rs status
tokens untouched.

**Surfaces, mockup line → change.**
* App bar (`Toolbar.qml`): shell fill (`.appbar background:var(--shell)`), full `--line` bottom
  rule, muted context kind, 29 px cmdk on `#05070d` radius 6, kbd radius 3 / 17 px, REC live pill
  (#ff4d6d, 24 px, mono 10), trailing `⋯` 26 px ghost, lens glyph as `\uE721` (was a raw literal).
* Scenes (`ScenesPanel.qml`, `SceneRow.qml`): header `+` and lens (opens the command palette);
  tiles radius 8, `.thumb` gradient with 5 px `--live` dot and a 1 px accent ring; removed the
  invented picture glyph, "N src" label, in-tile rule and selected bold name (the mockup has none);
  transitions card radius 8 with the ghost **Configure** and the primary **Transition** present and
  disabled (D1, no switch-with-transition ABI).
* Sources (`SourcesPanel.qml`, `SourceRow.qml`): header `+` / new-group / `⋯` (rename, group,
  ungroup, remove); rows 26 px radius 6, 15 px icon column, 15 px child indent, 6 px gaps,
  `--text` names, faint meta, `--accent2` eye, `#5d6779`/`#9db4ff` lock.
* Preview (`PreviewPanel.qml`): header fold (frame switch leads; H|V + 1080p chip right — the H|V
  switch is the build's one sanctioned addition), 9 px `.prevwrap` inset, bare 9 px PGM tag at 8/6,
  18 px `#eaf1ff` centred scene name, black screen edge, `.duo` gap 8 with the wedge bottom-aligned
  at 72 px, PVW wedge radius 8 + `rgba(255,192,77,.55)` edge + bare warn PVW tag + 6 px gap,
  `Fade →` present and disabled (D2 empty state), prevbar gap 6 with FerrousChip guides.
* Stats (`StatsPanel.qml`): header fold (gear → choose-statistics kept); `.st` padding 8/9, gap 6;
  spark bars with the accent2 → 22 % vertical gradient; at the approved 186 px column the body is
  the mockup cluster — ENCODE / COMPOSE / DROPPED / VRAM, then GPU and CPU each over a 4 px
  accent→accent2 bar on `#05070d`; wide layout keeps the full instrument list and outputs table.
  Values come from the bridge's own rows (ENCODE prints `—`: no encode-time counter exists).
* Mixer (`MixerPanel.qml`, `ChannelStrip.qml`): header chips `− LUFS` (acc, real EBU R128 I),
  `48 kHz` (compile-time engine rate), clip chip (real latches, hidden at 0) and Reset; band
  1 px `--line` gutters, `.mcol` padding 4/6, master 248 px on `#0d1019`; rows 34 px radius 6,
  2 px left edge + accentSoft when selected, `.trs` chips (real track mask), 7 px hmeters (master
  9) with the mockup zone blend, `#141c2e` inset, `#eaf1ff` hold and `#241016`→`--live` clip cap;
  3 px vol rail on `#05070d`, unity tick, `#5a6577→#2b3240` knob; 22 px keys with the mockup's
  amber M-on / cyan MON-on states; master INT/TP/LRA boxes on `#0b0e18`. No LIMITER row (D3).

**Evidence / gates.** Full build green; a11y smoke 330–332 PASS (contrast pairs 0 below 4.5, focus
chain 0 unnamed — the new `DockHeaderKey`/`FerrousChip` stops are named); capture above. The full
`--verify` suite ran twice on this tree with the GPU released: **655 ticks / 0 failures** before the
rate-chip addition and **654 ticks / 0 failures / 813.7 s** after it — every case, including the
vertical pane (438–442). That is the release gate, not deferred any more.

**Rate chip bitrate.** `statsbridge` gained `activeOutputBitrateText` (a read over the
`OutputRowModel` it already maintains — the live output's own text, record/stream/replay/vcam, empty
when idle; no new sampling, no new timer). The preview chip appends ` · <bitrate>` only when it is
non-empty, so the mockup's "60.0 fps · 14.2 Mbps" is drawn with a measured value, never a literal.

**Deviations, stated not hidden.** ENCODE reads `—` (no counter in the ABI); the preview rate chip
appends the live output's own bitrate text (`statsBridge.activeOutputBitrateText`, record/stream/
replay/vcam from the stats model) and omits the segment when nothing runs — no Snapshot chip (no
capture path); Stats keeps the real gear for
its preset picker instead of a decorative `⋯`; the mixer master draws the real Devices + LUFS chips
where the mockup draws M/◉ (the audio ABI has no master mute/monitor); the unity tick sits at the
true 0 dB (90.9 %) rather than the mockup's arbitrary 78 %; the master fader is kept (the mockup
shows only its readout) so the shipped post-mix gain is not stranded; the Transition and Fade keys
are present-but-disabled per D1/D2; the outputs table appears only in the wide stats layout; glow
shadows in the mockup are solid colours (no blur passes).

### 2026-12-06 — remaining UI work: kit menus, dead rail retired, text-scale robustness

* **Menus.** Every stock `Menu` / `MenuItem` / `MenuSeparator` in the shell is now
  `FerrousMenu` / `FerrousMenuItem` / `FerrousMenuRule`: the Scenes context menu; the Sources
  header `⋯` menu and the row menu (the latter was a hand-rolled `Popup` of `FerrousButton`s that
  merely looked like a menu — its `openAt()` now clamps after `open()`, because a Menu sizes its
  content on open); the ChannelStrip channel menu including the nested "Mix tracks" submenu
  (widened to the kit's row minimum); the Filters add-menu including its dynamic `Repeater` rows;
  the Soundboard pad menu. `FerrousMenuItem` gained a `section` mode (22 px, uppercase micro
  faint) so the Filters group headers keep reading as sections.
* **Dead rail retired.** `DockRail.qml` had no call sites after the header fold; the file and its
  `CMakeLists.txt` entry are gone.
* **Text scale.** The 200 % case caught the folded header painting over its neighbouring docks.
  `FerrousTitleBar` now degrades in a stated order — kicker elides, then the lead actions drop,
  then the right actions; Float/Close stay — with `clip` as the backstop. Preview's segment
  widths, the chip metrics (including the rate readout), and the PVW wedge track width now follow
  the text ramp; `FerrousChip` sizes through `implicitWidth` (a bare `width:` made a RowLayout
  collapse it to zero).
* **Open policy question for the polish pass:** at 200 % text the default 176 / 226 / 186 px
  columns are still the mockup's 100 % geometry, so the stats dock clips its values. Scaling the
  default columns with the text ramp (and re-fitting when the scale changes) is a layout-policy
  decision, not a mechanical fix.
* **Evidence.** Full `--verify` after this batch: **670 ticks / 0 failures / 832.9 s**; text cases
  432–436 PASS; captures `parity-full-normal.png` (100 %, unchanged) and `a11y-text-200.png`
  (headers clean, chips/wedge sized).

### 2026-12-06 — owner polish pass: toasts and the View menu (renders first)

* **Toasts.** Three directions were rendered over the real studio capture
  (`ui-qt/build/verify/toast-renders.html`) and the owner picked the **chip row**. `ToastHost` is
  now a 30 px pill: 5 px state dot, 11 px sentence, inline `UNDO`, and a bare dismiss glyph in a
  22 px target with its own focus ring. A warn wears an amber dot and a tinted border and still
  never times out. The saturated 2 px edge bar and the filled 24 px close plate are gone. Main.qml
  now passes the event's message instead of splicing the raw key into prose (`settings_applied ·
  settings applied` → `Settings applied`); the key stays in the event log and the status rail.
* **View menu.** Two structures were rendered (`viewmenu-renders.html`) and the owner picked
  **grouped sections**. The flat 20-row menu is now 8 rows: Command palette, Appearance, **Panels**
  (the nine dock toggles as a ticked checklist, plus close/float focused dock), **Layout**
  (save/restore/reset), **Session** (stream, diagnostics, overlay, native fallback, setup,
  pre-flight, OBS import), Settings, About. Sections are **inline disclosures** (`FerrousMenuItem
  .disclosure` + a chevron) rather than flyout submenus: a nested Menu becomes a separate native
  popup on Windows and **flashed white** before its QML painted (owner: "white flashbang when
  highlighting"). One plate cannot. Every handler and binding is unchanged. The `⋯` key toggles:
  the menu ignores presses on its own anchor (`CloseOnPressOutsideParent`) and the click closes
  when open.
* **Readability pass (owner, renders first).** `stats-readout-options.html` and
  `source-row-icons.html` were rendered at 2x over the real widths; the owner picked A for both
  with two corrections:
  * **Stats.** The values were 10 px regular mono — thin, and their units were glued on so digits
    never lined up. `StatLine` now draws a 12 px DemiBold number in a fixed column and the unit in
    its own 9 px muted column. The spark no longer peak-normalises (idle data drew full-height
    blocks, a skeleton loader): bars scale against the 60 Hz budget (16.7 ms) with a 6 % floor, so
    healthy reads small and a spike reads tall.
  * **Sources.** The 12 px monochrome kind glyphs dissolved into the text, and the meta column
    repeated the name ("Display · Display"). Kind glyphs are now 14 px (`Theme.iconDense`, the
    icon sheet's rung that had no token) in one hue per kind (display/link accent2, camera amber,
    audio green, browser blue, generic muted); the meta only shows a fact the name does not carry;
    the eye is 14 px with a hover lift and a 16 px hit target.
* **Cohesion (owner P1–P3 + vocabulary).** `Start stream` sits beside Record (ghost key, live
  dot, real bridge call); the Controls dock is titled **Session** (uniqueName unchanged); the
  palette says "panel" and plain names; **Mixer** is the kicker and the tab; the stats footnote
  moved into the gear tooltip; no-data rows and the invalid `— LUFS` chip are absent instead of
  dashed; **Get set up** strip (Add a source → Choose a scene → Start streaming) shows only while
  the workspace is unconfigured.
* **Error copy.** `ErrorText.qml` translates engine strings for the toast and status rail: device
  paths, handles and cause chains are stripped, recognised failures get a plain sentence and the
  next step, and the raw string stays in Diagnostics/tooltips. `Accessible` text uses the
  sentence.

### 2026-12-06 — polish pass: icon sheet, master mute, tile variants, View menu popup

* **Icon sheet live.** `Icon.qml` moved to the module root (subdirectory QML files are not
  registered as types) and the 47-sheet svgs + per-colour variants ship as module resources.
  `icons/generate-tinted.ps1` runs at configure time over the union of the three palettes' icon
  colours (plus status/mock tokens and `#000000`), because Qt 6.8 paints `currentColor` black and
  a runtime tint would need a shader pass. `FerrousButton`/`DockHeaderKey` gained `iconName`
  (`icon` is FINAL on `AbstractButton`), and the five sweeps replaced the MDL2 sites across the
  chrome, scenes/sources, preview/stats, mixer/controls and the remaining panels. `FerrousEmptyState`
  keeps its public `glyph` argument and maps it to a sheet name internally. Colours are one hue per
  source kind (display/link accent2, camera amber, audio green, browser blue, generic muted).
* **Master mute (audio ABI).** `Mixer` has `master_muted` (an `AtomicBool` applied at the same
  post-mix point as the fader, which keeps its position), the FFI exports
  `ferrous_audio_set_master_mute` and the state JSON carries `"master_muted"`; the Qt bridge reads
  it and the mixer's master row draws the **M** key. Unit test
  `master_mute_silences_without_moving_the_fader` passes. The master **◉** is still not drawn: the
  audio ABI has no master-monitor concept, and a dead key is worse than none.
* **Tile variants.** The mockup's three placeholder thumbs (accent / cyan / amber) cycle per tile
  from the row's `variant`, still gradient-only (no invented images).
* **View menu rebuilt as a `Popup`.** The Qt `Menu` was the wrong base: its list view kept the
  slot of a `visible: false` row (blank bands between collapsed sections) and activating a
  `MenuItem` dismissed the menu, so a disclosure row could not expand it. `ViewMenu.qml` is a
  plain `Popup` with a `Column` of `MenuRow`s: sections collapse to nothing, actions close, the
  `⋯` toggles (presses on its own anchor are ignored), and there is no submenu popup window that
  could flash white. The existing verify case 54/55 now captures it (`33c-view-menu.png`).
* **Still deferred, stated:** the stats `ENCODE` counter needs a measurement threaded from the
  NVENC submission on the output thread into the stats document (not a UI field), and the preview
  Snapshot/live PVW need a readback path (GPU budget).

### 2026-12-07 — feature-completion batch (post-beta lanes)

Owners asked for the whole mockup and the post-beta set. The feature lanes:

* **Studio Mode.** New `StudioBridge` (2 Hz state poll, enable/preview/take, availability and
  device-epoch handling) + `StudioTextureItem` over the engine's `"preview"` shared ring. The
  Preview dock shows a 16:9 preview pane, preview-scene selector and Fade take while Studio is on;
  the 9:16 PVW wedge remains the vertical target (it is live only when a vertical canvas/output
  publishes, otherwise "No vertical output"). Off by default; the `Studio mode` chip and command
  palette toggle it. Verified with `--studio-mode`: ring 1280x720 BGRA8, pane live, scene combo and
  Fade present. Evidence: `studio-mode-1440x725.png`. The 9:16 wedge no longer holds a vertical-ring
  lease at all: the vertical target lives in the Vertical dock (or the Preview's vertical canvas).
  A second consumer on the same controller stalled the shared preview after a GPU-epoch rebuild
  (the migrate-preview crash and a 45-minute run), so the wedge is the mockup placeholder/tag and
  Studio Mode's 16:9 pane is the live PVW. 361-367 smoke green; GPU-reset 250-259 green.
* **Audio master monitor + limiter.** `MasterLimiter` (lookahead-free -0.8 dBFS brickwall, 120 ms
  release, snaps to unity below -0.009 dB), master monitor modes Off/Only/AndOutput, state/FFI
  (`ferrous_audio_set_master_monitor`, `ferrous_audio_master_limiter`, 16-byte struct), mixer
  master ◉ and LIMITER row. `cargo test -p ferrous-audio`: 52 passed; `-p ferrous-ffi`: 100+39+5
  passed. The master block fits the default 182 px band. The limiter-in-path mix tick measures
  **20.6 µs for 8 channels x 960 samples (0.2% of the 10 ms period)**.
* **Stats ENCODE.** The output/NVENC submission time is EMA'd on the owning thread and published as
  `encode_ms` (gauge, null when idle); StatsBridge parses it and the ENCODE row is visible (dash
  when nothing encodes). Output/NVENC tests pass; ABI additive key added to the header test.
* **Settings staged diff.** 1180x640 three-column Settings, search in the 52 px header, 250 px
  staged rail built from `ConfigBridge::changes`/`revertPath` over `m_baseDocument`, footer count.
  Committed in `b8a7a88`.
* **Snapshot.** User-initiated grab of the program preview to `Pictures/Ferrous Studio` plus toast.
* **Dock lane.** Filters dock now the dialog's 27 px chain with A/B and the 62/rail/52 parameter
  row; Multiview one header + presets + radius-3 tiles + 27 px rows; Link 38 px rows, sparkline and
  one legend; Performance 5 gridlines/callout/targets; TikTok scroll + gifts-only; Soundboard meter
  and empty slot.
* **OBS plugin UI.** Import dialog progress/report/bridged-vs-dropped review, grouped collapsible
  property form with inline validation/masking, device-state pickers, host-state Add Source.
* **Projector output.** Program projector window on the shared ring's N-consumer fence, open/close
  from the Multiview cards; lane in progress (docs/archive/wip/ui-parity/PROJECTOR-OUTPUT.md).
* **Transition GPU mix.** `transition.rs` plan + GPU mix pass (two scratch pictures + one mix into
  the program target), cut has no pass, state JSON `ferrous_transition_state_json`; plan/FFI/GPU
  tests pass (5 engine, 1 FFI, 1 GPU). Header regenerated with cbindgen. Measurement vs
  GPU-BUDGET is still required before calling the cost final.

Evidence captures: `feature-batch-1440x725.png` (ENCODE dash, LIMITER/◉, Studio off),
`parity-1440x725-{graphite,glass,broadcast}.png`, `studio-mode-1440x725.png`, the usual verify set,
plus lane docs under `docs/wip/ui-parity/`. Full gate on the final tree: **677 ticks / 0 failures /
850.4 s** (`verify-final5.err.log`), composition 176/226/186/182, a11y **140 stops / 0 unnamed**,
**0 contrast failures**; projector 166-167, Studio `--studio-mode`, GPU-reset 250-259 and
migrate-preview 361-367 smokes green. `pipeline-budget.ps1`: **PASS, no regressions in 6 scenes**.
The two access violations found while gating were the vertical preview's window/RHI path: a second
consumer in the 9:16 wedge and the floating Vertical panel. The wedge no longer holds a ring lease,
and the Vertical panel's texture hides while the dock floats (schematic remains); the live vertical
picture is the docked panel / vertical canvas.

**A/V soak on the Qt shell** (`tools/soak-av.ps1 -Shell qt -Exe ui-qt/build/ferrous_qt.exe -Minutes 2
-Encoder libx264`, report `ui-qt/build/verify/soak-av-qt.mkv.report.txt`): **PASS**. Container
122.631 s; h264 High 1920x1080 at measured 60.000/60.000 fps (r/avg), 7353 packets against 7353
expected = **0.000 % shortfall**; AAC 48 kHz stereo 122.631 s; A/V delta **0.081 s** (gate 0.500);
start offset 0.000; **no PTS discontinuity**; host GPU mean **3.1 %**, max 8.0 %, 0 samples above
60 %. The harness stops through the app's own hotkey, so the stop path is exercised end to end.

**Packaging** (`tools/package-qt.ps1`): payload check **passed** (manifest complete, no undeclared
DLL, imports resolved, 13 licences), the staged executable launched from a temporary clean profile
and stayed alive, and every FFI/runtime (KDDW, TikTok, VST3, config, OBS import, pre-flight,
diagnostics, migration, remote, vcam, OBS host) is staged beside it.

**Link soak** (rebuilt `link_soak.exe`, `-Minutes 2 -Codec jpeg85`): **PASS**. Picture latency p50
**24 ms** / p95 **30 ms** / max 31 ms (p95 limit 250, max 500), **0 unexpected disconnects**, audio
reached the sink at **0.96x** nominal PCM over 122.47 s. Receiver-memory and send-queue depth stay
UNMEASURED at 2 min by the harness's own rule (it needs >= 2 min of 1 s samples); the full 30-minute
run remains the release soak.

### 2026-12-07 — 1:1 pixel audit, Step 1 (measured geometry, kit and chrome)

Four parallel read-only audits compared every mockup group against the build captures at 1:1,
plus a measurement script for colours and boundaries. The full record (fixed table, open items,
inherent differences, Step 2 queue) is `docs/archive/wip/ui-parity/PIXEL-AUDIT.md`. The corrections in this
batch:

* **Dock cell.** `FerrousGroup.contentsMargin`/`titleBarContentsMargin` 1 -> 0: the header is now
  30 px plus its rule, the guest fills the 176/226/849/186 columns, and the rule is full width.
* **Scenes.** 7 px gutter (mockup `.tiles gap`), 73-76 px tiles in two columns, the add tile is the
  last grid entry (a GridView footer always started a new row), the grid is content-height so the
  TRANSITION card follows it, and the reorder grip is hover-only. One 3.5 px tile residual remains:
  a GridView cannot express two 76.5 px tiles plus a 7 px gap in a 160 px viewport without dropping
  to one column; a Grid/Flow layout is the only exact answer.
* **Sources.** 12 px lead inset (was 27): depth-0 rows no longer sit at the mockup's depth-1 indent.
* **Preview.** The Studio/Program/Vertical switch is in the trailing action group before the 1080p
  chip with intrinsic segment widths; the PVW wedge mirrors the 16:9 screen's centring slack.
* **Stats.** Performance is a closed tab by default, so the KDDW 28 px tab strip no longer pushes
  the body down. Wide `/ frame` unit no longer elides.
* **Mixer.** INT/TP/LRA returns at the default 182 px band (`shortPanel` measured the guest height,
  not the dock); the studio band's 56 px rail is correct for `ui-studio-v4` (the 120 px rail in the
  audit was the standalone `ui-mixer-obs` variant, not the approved band).
* **Kit/chrome.** 6 px control radius, full-text button/menu ink, `#05070d` input wells,
  `#141926` line-soft, `#0c0f18` menu plate + accent-soft hover, 32 px menu check column, status
  bar shell/cyan fps/green dot, 26 px tab strip with a panel-fill ring instead of the accent
  underline.
* **Other measured fixes.** Performance no longer overflows its 186 px column; Link gains the
  WINDOW column and aligned SAMPLES/Reset; Soundboard pads are square; the pre-flight five-row
  merge stays; dialog scrims paint; the View menu has Up/Down/Home/End + Enter + disclosure keys.
* **Harness.** `--theme graphite|glass|broadcast` and `--window-size WxH` start a run in a named
  palette and at the mockup's 1440x725 client size without reading/writing the saved appearance.

Gate: **656 ticks / 0 failures / 817.2 s**, composition 176/226/186/182
(`ui-qt/build/verify/verify-parity2.err.log`); the pre-cell-width run was 657 / 0 / 816.0 s.

### 2026-12-06 — final gate: icon sheet live on the whole tree

The polish batch above is gated as one change. `cargo build --release -p ferrous-ffi` (40.5 s) and
the Qt build (179 targets) are green; the release DLL in `target/release` postdates the last audio
edit. Full `--verify` (`ui-qt/build/verify/verify-final2.err.log`): **675 ticks / 0 failures /
840.0 s**, composition **176 / 226 / 186 / 182**, a11y round-2 0 failures, vertical ring live
(`live vertical canvas · BGRA8 · 1080×1920 · 30 fps`). Unit test
`master_mute_silences_without_moving_the_fader` passes. Icon lint: **47 svgs, manifest parity, 24
grid, 1.7, round, fill=none, currentColor — OK**. Captures: `polish-normal.png` (normal run),
`33c-view-menu.png`, `vertical-preview-live.png`, `toast-chips.png`.

Cleanup in the same change: `FerrousIcon.qml` (the interim name→MDL2 component) is deleted with its
`CMakeLists.txt` line; `ui-qt/icons/variants/` is git-ignored because `generate-tinted.ps1` writes it
at configure time; the docs that still called the sheet inert (coverage, ICON-SET §10/§11,
icons/README, the A11Y-GAPS path) now state the shipped wiring.

One harness flake fixed, not hidden: case 441 asserted the vertical ring after a fixed two-tick wait.
On the loaded full-suite run at 22:56 the async settings apply landed after that wait and the case
read `vertical preview paused (dock hidden)`. It now waits for `verticalPreview.live` (bounded at 90
ticks) before asserting; the targeted 438–442 smoke passes (`ticks=6`, 8.4 s) and the full rerun
above passes.

### 2026-12-07 - tooltip parity: one frame for every hover

The audit's tooltip row is closed. The mockup specifies a 238 px bubble, 7/9 px
padding, 8 px radius, 11/16 type in `--muted`, and an 8 px notch
(`ui-kit.html:53-60`). Qt's attached `ToolTip` renders Basic: radius 0,
`palette.toolTipBase`, 6 px padding, no notch, no width - and the attached API
has no per-site frame hook.

The global route was tried and rejected: pointing `QQuickStyle` at a QML-only
style directory (`:/qt/qml/FerrousShell/style` with one `ToolTip.qml`) makes Qt
classify it as a native style, and every `background`/`contentItem`
customization in the shell then logs *"The current style does not support
customization of this control"* (`FerrousButton.qml:135`, `FerrousField.qml:78`).
A non-native style needs a `QQuickStylePlugin` DLL for one hover frame, so the
style path was reverted to Basic.

Instead `ui-qt/FerrousToolTip.qml` is the frame as a component, and all **135**
attached sites in **35** files were converted in one sweep. `shown` replaces
`ToolTip.visible`, `text` replaces `ToolTip.text`, 45 default 400 ms delays were
dropped and the 18 non-default ones became `hoverDelay`. Placement is above the
control, flipped below with no room, clamped inside the window, notch on the
edge facing the control; it opens after the delay, closes with the hover, and
takes no focus. Attached bindings that resolved unqualified names against the
control are now `parent.hovered`/`parent.text`/`parent.enabled`/`parent.live`.

Evidence: `qmlformat` parses all 35 files; the 69 `parent.hovered` sites are all
inside Controls that own `hovered`; a temporary runtime probe (removed) proved
the Popup's `parent` is the control. Full `--verify`: **656 ticks / 0 failures /
814.8 s**, 174 assertions, composition 176/226/186/182
(`verify-tooltip.err.log`). Frame capture: `tooltip-frame-1440x860.png`, forced
`shown` in a diagnostic build and reverted (this desktop will not give the app
the foreground, and hover needs the pointer over the focused window). Lane doc:
`docs/archive/wip/ui-parity/TOOLTIPS.md`.

### 2026-12-07 - prose parity: prose leading, dashed empty state, one-row banner

The last prose-level audit rows are closed on the same tree.

- **Type ramp.** `Theme.leadingMeta/Table/Body` are 14/16/18 px via `Theme.scaled()`
  (1.40/1.45/1.50 against the mockups' 1.45-1.6), documented next to the font ramp. 101 wrapped
  prose `Text` items now use the matching token with `lineHeightMode: Text.FixedHeight`: banner and
  empty-state bodies, dock notices/reasons, Settings help, Diagnostics, OBS import/property warnings,
  recovery/setup/pre-flight prose, transition, tooltip and palette copy. 9 px mono notes keep their
  13 px leading; single-line labels, table cells, chips, metrics and editable text are untouched.
- **Empty state.** The solid frame that only appeared above 220x120 is now the mockup's dashed 1 px
  frame at any size (5 px dashes / 4 px gaps, plain Rectangles - no shader, canvas or texture). The
  one solid cell in the mockup ("Not connected") is an explicit `solidFrame` opt-in, used by Link.
- **Banner.** One row: tone icon, wrapping title/body, action inline at the trailing edge, dismiss;
  `implicitHeight` comes from the row, so 200 % text grows instead of clipping. The API
  (`actionText`, action signal, tone, dismiss, a11y names) is unchanged.
- **Source identity.** The 30 px identity row was already hoisted above the Source/Transform tabs in
  `b8a7a88`; this pass gives it the mockup's eye key (same checked binding, action and accessible
  name) and prose leading. The mockup has no kind glyph there, so none was invented.

Full `--verify` on this tree: **656 ticks / 0 failures / 817.3 s**, 174 assertions, composition
176/226/186/182 (`verify-prose.err.log`). Residual, stated: the Soundboard empty-state host is a
fixed 150 px (`SoundboardPanel.qml:754`), so at 200 % text its 12/18 body can outgrow the host;
geometry was not changed in a prose batch.

### 2026-12-07 - canvas editing, soundboard playback, concurrent projectors

Three lanes landed together on the same tree (details in CANVAS-EDITING.md, SOUNDBOARD-PLAYBACK.md
and PROJECTOR-OUTPUT.md).

- **Canvas editing, both surfaces.** `ui-qt/CanvasEditor.qml` is one overlay: click-select, drag with
  snapping and guide lines, eight resize handles (Shift aspect, opposite edge anchored), rotation
  handle (Shift 15 degrees), crop mode with source clamping, keyboard nudges/rotate/scale and Esc.
  The program surface patches only changed transform fields through `updateSourceJson` (one queued
  mutation per gesture; the engine treats `transform` as a patch); the vertical surface stages the
  plan through `setPlacement*` and still writes only on Apply. Groups stay move-only (no picture box
  in the engine, and group scale pivots at the origin); the selection is one named Tab stop (+1 at
  most), the handles are pointer targets. Smoke 438-447: program resize read back `0,0 @0.55x0.55`,
  vertical move staged `dirty`, 0 failures; captures `canvas-edit-program.png`,
  `canvas-edit-vertical.png`.
- **Soundboard playback.** New `crates/ferrous-ffi/src/soundboard.rs` exposes the engine's existing
  `SoundboardEngine` (`play`/`release`/`stop_all`/`playing_json`/`set_ducking`, a 1100-byte pad
  struct, bounded ids/paths/ducking). The Qt store resolves the symbols, keeps the pad document, polls
  the playing list at 4 Hz while something sounds, and the panel drives real playback, lamps, Stop all
  and the Test action (the fake 1.4 s timer is gone). No per-pad stop exists in the engine, so a
  latch stop re-issues a `STOP_IF_PLAYING` play for a pad the poll believes sounds (documented
  sub-250 ms deferral). Rust: fmt clean; `ferrous-ffi` 39 + 5 tests pass, soundboard layout/argument/
  play-release/stop/ducking tests included; header regenerated with cbindgen 0.29.4.
- **Concurrent projector consumers.** Program-ring leases are now one per open window plus the
  Preview dock, shaped through `EngineBridge` (`consumers` on the enable, joins never lower it), with
  both nodes keyed by `(generation, ring slot, consumer_index)`. Fixed a lease leak that could stall
  the program render thread (a failed import released without signalling `free_value`) and a
  foreign-adapter re-acquire loop (LUID remembered). Smoke 165-168: two windows hold distinct
  consumer indexes, both live, `consumers=3/3`; close one, the other stays live; close the last and
  the dock still owns the ring (`owners=1`).

### 2026-12-07 - update check, source projector, packaged long run

- **Update check (GitHub, user-initiated).** `UpdateBridge` ports `app/src/update.rs`: async `GET
  https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest` with the same headers and a
  10 s bound, numeric semver compare against `applicationVersion()`, drafts/prereleases ignored, and
  a specific reason for offline/HTTP/rate-limit/JSON/version failures. About gains **Check for
  updates** plus a status line and **Open release page**; nothing downloads or installs and there is
  no startup request. Qt Network is linked (package-qt stages it via windeployqt). Docs:
  `docs/archive/wip/ui-parity/UPDATE-CHECK.md`. Build fix found by the gate: the request construction was a
  most-vexing-parse function declaration; brace-init fixed it.
- **Source projector (one watched source).** The engine already composed a watched item alone at
  30 fps (`watch_source`/`source_view`); new FFI `ferrous_engine_watch_source` and
  `ferrous_engine_source_view` (caller-owned buffer, size query, serial gating) plus
  `SourceProjectorController`/`SourceProjectorItem` and `SourceProjectorWindow.qml`. One window at a
  time (the engine watches one id); opening another replaces it with the reason, close/hide clears
  the watch. Smoke 446-447: opened on Display, `live 1280x720`, `14 fps`, close cleared the watch,
  0 failures. Docs: `docs/archive/wip/ui-parity/SOURCE-PROJECTOR.md`.
- **Packaged long run (not the full 30 minutes).** The soak script's wrapper exited early (exit 1)
  after starting the recording; the app kept recording, and the app's own hotkey finalized the file
  at 25.7 min. Manual ffprobe on that file: container 1540.86 s; h264 1920x1080 r/avg 60/60 (the
  shell applied its compiled defaults, not the soak's requested 720p30); **92,430 video packets**,
  first 0 / last 1540.483 s, **0 PTS gaps > 1.5 frames, max gap 16.67 ms** (exactly one frame);
  audio first -0.021 / last 1540.821, **A/V last delta 0.338 s** (gate 0.5); 63.2 MB. A clean
  30-minute run on the final artifact is still owed before release.

### 2026-12-07 - Main.qml split: the evidence harness moves out

`Main.qml` was 9,724 lines, ~6,900 of them the `--verify` case switch inside one timer. The helpers
(finish/assert/advance plus the row lookups), the case timer, the watchdog and the restore timer now
live in `ui-qt/VerifyHarness.qml` (7,148 lines); `Main.qml` is **2,616 lines**: window chrome, the
default layout, panel wiring and test-only properties. Nothing about the shipping window changed.

The harness receives two handles: `root` (the Main window, for its verify state/properties and
helpers such as `selectedSourceId`) and `ctx` (a `QtObject` bound in Main listing the 43 QML ids the
cases drive - docks, panels, dialogs, `verifyAudit`, `verifySourcePicker`). Context properties
(`verifyMode`, `verifyDir`, `engineBridge`, `dockLayout`, `previewBridge`, ...) are global and resolve
unchanged. Ids inside the moved cases were rewritten to `ctx.<id>`; the verify state stayed on the
window, so no external reference moved.

One QML trap hit on the first boot: the harness root cannot be a `QtObject`, because `QtObject` has
no default property and the three `Timer`s could not be declared in it ("Cannot assign to non-existent
default property"). It is an invisible zero-size `Item` instead.

Evidence: `qmlformat` parses both files; the boot smoke and the 438-449 range (vertical, canvas,
source projector) pass with no ReferenceError/TypeError; the full suite runs on the split tree
(`verify-split.err.log`). The split also makes the harness removable from release builds (CMake flag
plus a stub) if we want the QML compile/parse saving.

### 2026-12-07 - release evidence status

Status of the beta release gates at `bf54d86` (`2026-12-07 10:21 -0500`), with the artifact that
exists. **PROVEN** = artifact in the tree; **STALE** = artifact for an earlier commit/build;
**RECORDED** = stated in a doc, no log; **OWED** = no artifact. Nothing here is a forecast.

| Gate | State | Evidence |
|---|---|---|
| Frozen tree | **OWED** | `git status --porcelain`: 17 modified + 4 untracked (engine, render, Link, studio/preview/vertical); the last full gate predates them |
| Full `--verify` (committed tree) | **PROVEN for `bf54d86`** | `ui-qt\build\verify\verify-split3.err.log`: `ticks=506 failures=0 seconds=630.0 RESULT=PASS`, both `verify done` phases |
| Full `--verify` (packaged payload) | **OWED** | no run against `target\qt-package\FerrousStudio-Qt\ferrous_qt.exe` |
| Workspace tests | **STALE** | `docs/VALIDATION.md`: 1,471 passed / 0 failed / 28 ignored at `1daf3a8`, 2026-12-04 |
| clippy / fmt | **OWED** | no logs for this tree |
| Pipeline budget | **RECORDED** | this file's 2026-12-07 batch: *PASS, no regressions in 6 scenes*; no log file kept |
| `bench-all` Quick/Full/Soak | **OWED** | `ui-qt\build\bench` does not exist; no `run-*.json` |
| 2-min Qt A/V soak (dev build) | **PROVEN** | `ui-qt\build\verify\soak-av-qt.mkv.report.txt`: 7353/7353 frames, A/V 0.081 s, 0 PTS gaps, exe SHA `66E6C4D5…` |
| 30-min A/V soak (packaged) | **STALE / OWED** | 2026-12-04 PASS in `docs/VALIDATION.md` (exe SHA `FB7C6C95…`); the 2026-12-07 packaged wrapper exited 1 and the app recorded 25.7 min (`soak30-packaged.out.log`) |
| Link soak | **PROVEN (2 min) / OWED (30 min)** | `ui-qt\build\verify\soak-link.out.log`: `RESULT=PASS`, p50 24 / p95 30 / max 31 ms, 0 unexpected disconnects, memory `UNMEASURED` |
| Package + payload audit | **PROVEN for 2026-12-07 payload** | `ui-qt\build\verify\package-after-canvas.log`: 1443 files / 383.1 MB / 107 DLLs / 13 licences; `target\qt-package\verify\launch-summary.txt`: all 15 FFI DLLs staged, `alive after 6 s` |
| KDDW QML from the staged folder | **OWED** | `launch-summary.txt` and `launch-stderr.log` use the `D:/build/kddw` compile-time fallback; clean-machine proof missing |
| Installer compile | **STALE** | `target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe`, 2026-12-05, 121,391,790 bytes; older than the 2026-12-07 zip |
| Clean install / uninstall / coexistence | **OWED** | installer has never been run (`docs/QT-INSTALLER.md`) |
| Live RTMP ingest | **OWED** | `crates/ferrous-engine/examples/stream_probe.rs` is untracked; no `stream-proof.json` |
| Hardware report | **STALE** | `%TEMP%\hardware-report-KELBOSGAMINGPC-20261203-234446.*` only |
| GPU series: studio on/off, transition frames, projector open/paused/closed | **OWED** | verify covers open/close and Studio smoke only (`studio-mode-1440x725.png`) |
| A11y automated | **PROVEN** | verify a11y block: 140 stops / 0 unnamed, 87 contrast pairs × 3 themes / 0 below 4.5; captures `a11y-text-125/150/200.png`, `343/346-*` |
| NVDA, high contrast, 4K, mixed DPI | **OWED** | `docs/VALIDATION.md` §E |
| Soundboard audible run | **OWED** | `docs/archive/wip/ui-parity/SOUNDBOARD-PLAYBACK.md` §6 |

Consequence for a cut: the only full-suite evidence is for the committed tree at `bf54d86`; the
in-flight engine/preview/studio/Link batch has no `--verify`, budget, soak or package run against it.
Commit and gate it, or park it, before quoting any of the rows above for a release. The checklist that
turns these rows into an ordered run is `docs/RELEASE-CHECKLIST.md`.

### 2026-12-07 - performance batch landed; live ingest proven on loopback

The performance batch is committed on top of `bf54d86`: `e3b36fb` (A3 Lanczos hoist + A2 vertical
fused NV12), `fda2306` (Link C1-C5: audio denominator, send-queue gauges, per-picture hand-off
latency, stale JPEG drop, idle ring release, C9 counters), `52d29d6` (engine teardown detach/join +
`AcquireTarget` guard; the preview cadence attempt is parked, not shipped), `3ca2e4d` (results +
adversarial review), `93b5e27`/`9a2af5c` (stream_probe + loopback proof), `339bfbd` (release docs and
licences) and `227d0ee` (machine-readable bench tools + `bench-all`).

Gates: full `--verify` **505 ticks / 0 failures / 634.8 s**, 185 assertions, composition
176/226/186/182, a11y 140 stops / 0 unnamed (`verify-perf2.err.log`); `pipeline-budget` **PASS**, six
scenes, 281.1 s, encode work 1.02 -> 0.78 ms, counters identical; Link 2-minute soak **PASS**
(hand-off p50 29 / p95 50 ms over 3,580 pictures, queue 0 KB/cuts, audio 0.999 over connected time,
reconnect 1.87 s, 0 drops). Render matrix and the not-measured list are in
`docs/archive/wip/perf/RESULTS-PERF-BATCH.md`; the review that found the teardown P0 and the C5 resume-latency
bug is `docs/archive/wip/perf/REVIEW-PERF-BATCH.md`.

**Live ingest on loopback (first receiver proof):** `stream_probe` streamed 10 s to
`ffmpeg -listen 1`; probe `started=true first_frame_ms=83 seconds_streamed=10.010 frames=295
stop_result=ok reconnects=0`, listener exit 0, `ferrous-listen.flv` **7,446,738 bytes**, ffprobe
`h264 1280x720 @ 30/1` + `aac`, duration **10.136 s**. That proves handshake/FLV/H.264/start-stop;
a real service key is still owed, and `docs/archive/wip/perf/STREAM-PROBE.md` says what the probe cannot prove.

**Still owed:** a release-mode `bench-all` run on a frozen commit (the first Quick run is recorded as a
dev run with `-Pending preview`: `ui-qt\build\bench\run-20261207-165035Z-227d0ee3cf45.json`), the live
GPU four-state series, the 30-minute packaged soak, installer/clean-VM install, hardware matrix,
NVDA/mixed-DPI, soundboard audible run, and the preview C1/C2 redesign (parked with measurements).

### 2026-12-07 - dogfood build packaged (`f7effb6`)

`tools/package-qt.ps1` on the committed tree (`f7effb6`, C3 + loudness verdict + stream health) passed
the payload audit and the staged launch from a temporary clean profile:

- folder `target\qt-package\FerrousStudio-Qt` (383.6 MB), exe `ferrous_qt.exe` 14,922,752 bytes
  (2026-12-07 12:47);
- zip `target\qt-package\FerrousStudio-Qt-1.1.6-win64.zip` (165.5 MB);
- every FFI/runtime staged (KDDW, TikTok, VST3, config, OBS import, pre-flight, diagnostics,
  migration, remote, vcam, OBS host); KDDW QML module present (dev builds still fall back to the
  compile-time import dir - a clean machine uses the staged module);
- package check log `ui-qt\build\verify\package-dogfood.log`, launch stderr under
  `target\qt-package\verify`.

The old `target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe` predates this build; the installer was
not rebuilt (Inno Setup is not installed). Tester guide: `docs/archive/DOGFOODING.md`.

### 2026-12-07 - release polish: loudness verify cases, Link report validation

Files: `ui-qt/VerifyHarness.qml`, `tools/bench-all.ps1`, `docs/BENCH-AUTOMATION.md`, this note. No
build or run in this lane (parser checks only: `qmllint` exits 0 on the harness with only that file's
pre-existing unqualified-access/import warnings, PowerShell AST parse clean on `bench-all`); the next
full `--verify` and the next `Full` bench run are the first real executions of both changes.

**Verify harness: cases 452-455 (loudness), appended after the documented stream-health/toast cases.**
448-451 are unchanged except that 451 no longer calls `finishVerify("end")` — 455 does. Appended
instead of inserted so the documented case numbers in `docs/archive/wip/ui-parity/STREAM-HEALTH.md` stay
valid (that file still says 451 ends the run; its owner should move that one sentence to 455).

- 452: logs `mixerBridge.loudnessReport()` before/after `setLoudnessTargetPreset(0)`; asserts target
  `-14`, preset 0, label `Streaming -14`.
- 453: same-tick reports at `-14`/`-23`; asserts preset 1 / target `-23` / label `Broadcast -23`, and
  that the broadcast delta sits exactly 9 LU below streaming **when a reading exists** (skipped, not
  failed, when the fixture has no audio).
- 454: `setLoudnessTargetPreset(2)` keeps the number and takes `Custom -23`.
- 455: from Broadcast, `setLoudnessTarget(-18)` selects preset 2 / `Custom -18`; restores preset 0 and
  ends the run.

Every stop has named asserts. The state assert is derived from the bridge's own report: measured only
while `available && integratedValid && !stale`, then `|deltaLu| <= 1` is `onTarget`, below `quiet`,
above `loud`; with no reading it must be `unknown` with a delta of 0. `peaksClipping` must equal
exactly `available && truePeakValid && !stale && truePeak > -1` dBTP. Target writes go to the isolated
`mixer-settings.ini` the verify path already gives `MixerBridge`, and 455 restores preset 0 anyway.
Expected suite delta: four more stops (452-455). Do not assume an a11y focus-chain total from this
lane: it adds no focusable QML, and the number is read from the run's `[verify] a11y focus chain:`
line.

**bench-all Link: the `audio 3 x nominal over 1 s` line had two causes; both are fixed.**

1. `Format-Num $v 1` / `3` passed an integer as the .NET *custom format string* — `"1"`/`"3"` are
   literal text there, so the audio ratio, connected/down/wall seconds and required ratio all printed
   digits (the same pattern was on the preview, vertical, encode and soak lines). All call sites now
   pass `'0.0'` / `'0.000'`.
2. Nothing tied the parsed document to the run. `link_soak` now validates `report.json` first:
   `run.minutes`/`run.seconds` must match `-LinkMinutes`, and `numbers.audio.wallSec` must be at least
   `length - max(15 s, 10 %)` (117.6 s of 120 s passes; 1 s does not) and at most
   `2 x length + 120 s`. A mismatch is re-read once after 1.5 s; if it still does not match, the phase
   **fails** with the path, the requested length and what the document says, and nothing from it is
   gated or printed as this run's (`link.matchesRun = false`, `link.runMismatch[]`). Null stays null,
   thresholds (p95 250 / max 500 ms, the tool's verdict) unchanged. `docs/BENCH-AUTOMATION.md` has the
   rule, the new `run.*` fields and the loudness cases.
