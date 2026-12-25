# States matrix — normal / empty / loading / error

**Scope.** The requirement is `docs/archive/UI-REDESIGN-COVERAGE.md` §7 (line 136): every dock and dialog
must have **normal · empty · loading · error**, system rules §4.11–13 (loading = skeleton in the
same layout; empty = icon + sentence + action; error = inline banner with the engine's own text and
a Retry where retrying is meaningful). This file is the first sweep of that requirement against the
sources and the captures already in `ui-qt/build/verify/`.

**Method.** Read-only. Every verdict below comes from the QML source (`ui-qt/*.qml`) and the PNGs in
`ui-qt/build/verify/`; no cargo, cmake, `ferrous_qt` or git was run, nothing was rebuilt or captured.
Branch `ui/modern-shell`, 2026-12-05.

**Legend.**

- `YES` — the state exists and is reachable from a real bridge property.
- `PARTIAL` — something is drawn for it, but it is not a designed state (a per-row line, a status
  word, a "no data yet" label, or the empty block doubling as loading).
- `NO` — it does not exist. Nothing was invented to fill the cell.
- "All four" counts `YES` only. A `PARTIAL` cell counts as missing.

Line numbers are from this tree; they move.

---

## 1 · The matrix

| # | Surface | normal | empty | loading | error | Evidence in `ui-qt/build/verify/` (gaps in bold) |
|---|---|---|---|---|---|---|
| 1 | **Scenes** (`ScenesPanel.qml`, `SceneRow.qml`) | YES — list, tiles, drag, lock (`21-scenes-populated.png`) | YES — `ScenesPanel.qml:504` FerrousEmptyState, "No scenes yet" / engine-off copy, New scene + Diagnostics | **NO** — no skeleton, no spinner; while the engine boots the block shows the *engine-off* copy | **NO** — no banner in the panel; `engineBridge.lastError` only reaches `StatusBar.qml:144` | `21-scenes-populated.png`, `22-source-selected.png`, `107/108/109-a11y-scene-row-*.png`. **No empty capture, no error capture.** |
| 2 | **Sources** (`SourcesPanel.qml`, `SourceRow.qml`) | YES — tree, groups, visibility, drag (`groups-01-tree-*`) | YES — `SourcesPanel.qml:724`, "No sources in <scene>", Add source | **NO** | YES — inline text `:744` (action refusal) and `:762` (`lastError`), plus per-row `SourceRow.qml:273` | `124/125/126-empty-sources-*.png` (**all three show the Scenes tab forward — the empty block is not in frame**), `groups-03-refusal-*-2.png`, `306/307/308-missing-device-*.png`, `315-create-mode.png`, `316-add-source-fixture-kind.png` |
| 3 | **Preview** (`PreviewPanel.qml`) | YES — shared ring, frame tag, PGM/studio (`18`, `19`, `mig-04-preview-*`) | YES — `PreviewPanel.qml:562`, "No preview yet" + Diagnostics | **NO** — the empty block is also the boot state | **PARTIAL** — the panel has no error row of its own; media/GPU errors are the app-level banner (`Main.qml:1510`, `:1623`) | `18-preview-floating.png`, `19-preview-redocked.png`, `mig-04-preview-*.png`, `117/118/119-gpu-reset-*.png` (banner, not panel). **No empty capture.** |
| 4 | **Controls** (`ControlsPanel.qml`) | YES — tally keys, outputs, destination (`53-controls-panel.png`) | **NO** — there is no empty case; with no outputs the list says "no outputs available" (`:305`), which is *unavailable*, not empty | YES — per-key busy/STARTING (`:588`, `:1236`), no skeleton | YES — `NoteStrip` with the engine's text (`:633`, `:1079`), unavailability copy (`:221`, `:1254`), media gate | `53-controls-panel.png`, `mig-07-controls-*.png`, `113/114/115-media-gate-*`, `116-media-gate-cleared-graphite.png`, `121/122/123-product-status-*` |
| 5 | **Mixer** (`MixerPanel.qml`, `ChannelStrip.qml`) | YES — strips, meters, master (`54`, `55`, `56`) | YES — `MixerPanel.qml:411`, also the FFI-missing copy | YES — device-switch pending strip `:632` (text, no spinner) | YES — `:654` `deviceResultText` tinted by `deviceError`; reason strings `:460`, `:824`. Result line, **not** a banner | `54-mixer-panel.png`, `55-mixer-volume-roundtrip.png`, `56-mixer-glass.png`, `91/92/93-mixer-solo-*`, `110/111/112-a11y-mixer-devices-*`. **No empty capture, no device-error capture.** |
| 6 | **Stats** (`StatsPanel.qml`) | YES — sample grid, outputs (`69-stats-graphite-2.png`) | **PARTIAL** — absent rows plus the footer detail line `:452`; no block | **NO** | **PARTIAL** — per-output `errorText` `:439`, otherwise only the footer `:457` | `69/70/72/74-stats-*.png`. **No error capture.** |
| 7 | **Performance** (`PerformancePanel.qml`) | YES — frame graph, stage work, encoder (`71-performance-*-2.png`) | YES — `:282` "No data - no frame has been measured yet" (data-empty, a literal sentence, not a block) | **NO** — the data-empty doubles as loading (<10 frames) | **NO** — no error surface at all | `71/73/75-performance-*.png` |
| 8 | **Link** (`LinkPanel.qml`) | YES — sender/receiver cards, RTT, fps (`271/272/273-link-*-2.png`) | YES — `LinkPanel.qml:757`, "Ferrous Link is idle" + Open Settings (`276-link-empty-graphite-2.png`) | **PARTIAL** — "no data - connected, waiting for frames" `:616`, `:730` (a data state, no busy indicator) | YES — receiver card `errorText` `:703`; "No senders are running" `:390` | `276-link-empty-graphite-2.png` (empty, real), `275-link-no-receivers-graphite-2.png`, `274-link-reset-graphite-2.png`. **No error capture.** |
| 9 | **Soundboard** (`SoundboardPanel.qml`, `SoundboardPad.qml`) | YES — pads, level, 3 pad states (`35`, `35b`, `36`) | YES — `SoundboardPanel.qml:693`, "No pads yet" + Add pad | **NO** | **NO** | `35-soundboard-dock.png`, `35b`, `36-soundboard-pressed.png`, `38-soundboard-closed.png`. **No empty capture.** |
| 10 | **TikTok** (`TikTokDock.qml`) | YES — signed out / ready / on air (`40-tiktok-dock.png`) | **PARTIAL** — "Unavailable until you sign in." `:104` and the bridge line `:112`; no empty block | YES — `:28` `busy` on the sign-in / Go-live keys (pending) | YES — `:932` `tiktokBridge.lastError` inline | `40-tiktok-dock.png`, `40b`, `42-tiktok-closed.png`. **No error capture.** |
| 11 | **TikTok chat** (`TikTokChatDock.qml`) | YES — feed, gift rows, filter (`41-tiktok-chat-dock.png`) | YES — `:624` block with per-status titles `:88–106` (closed / waiting / connecting / reconnecting / feed problem) | YES — `busy: room.connecting` `:631`, 16 px spinner | YES — status 5 "Room feed problem" + row-level error rows `:478` | `41-tiktok-chat-dock.png`, `41b`. **No connecting/error capture.** |
| 12 | **Vertical** (`VerticalPanel.qml`) | YES — canvas, placements, boxes, live preview (`91-vertical-*`, `mig-05-vertical-*`, `vertical-preview-live.png`) | **PARTIAL** — in-canvas sentence `:313–319` ("No placement to draw…", "Waiting for the engine and the scene plan.") | **NO** — the waiting copy above is the only boot state | YES — footer `:1245` `lastError` tinted by `errorCount`, canvas `:315` bridge copy | `91/92/93-vertical-*`, `91b`, `vertical-preview-live.png`, `mig-05-vertical-*`. **No empty/error capture.** |
| 13 | **Multiview** (`MultiviewPanel.qml`) | YES — canvas, tiles, safe area, projector cards (`88/89/90`, `mig-02-*`) | YES — canvas copy `:244` "No tiles yet…" + "empty N" cells `:287` | **NO** | YES — canvas `:185` / `:251` geometry+bridge copy, footer `:1146` `lastError` | `88/89/90-multiview-*(+-2)`, `88b/89b/90b-root`, `mig-02-multiview-*`. **No no-tiles capture.** |
| 14 | **Filters** (`FiltersPanel.qml`, `FiltersDialog.qml`, `FilterParamRow.qml`) | YES — chain rows, params, preview (`85/86/87`, `dialog-filters-graphite.png`) | YES — `FiltersDialog.qml:721` "No filters"; panel no-source copy `FiltersPanel.qml:150–172`, disabled picker `:594` | **NO** — `FilterParamRow.qml:52` `loading` is a synchronous guard, nothing visible | YES — `FiltersPanel.qml:572` `lastError`, dialog row `:544`/`:954`, gate `:1038` | `85/86/87-filters-*(+-2)`, `85b/86b/87b-root`, `dialog-filters-graphite.png`, `mig-08-filters-*`. **No empty/error capture.** |
| 15 | **Properties** (`PropertiesPanel.qml`, `SourcePropertiesDialog.qml`, `SourceEditor.qml`) | YES — Source/Transform tabs, 12 kinds (`dialog-properties-graphite.png`, `303–305`) | YES — `:224` "Nothing selected" + Add source; empty group `:385` | **NO** | YES — `PropertiesPanel.qml:518` refusal text (engine's own words) | `dialog-properties-graphite.png`, `groups-02-panel-*`, `22-source-selected.png`, `303/304/305-source-editor-*-2.png`. **No "Nothing selected" capture.** |
| 16 | **Settings** (`SettingsDialog.qml`, `SettingsField.qml`) | YES — tabs, search, pickers (`61/62/63`, `261–263`) | YES — `:834` "No field matches '<q>'."; `:80` "Showing schema defaults - the engine is not running." | YES — `:1428` busy dim + disabled Apply/Reload `:426`, `:543` (no spinner) | YES — error count footer `:378–419` (click-to-jump), per-field `:775`, refused apply `:464` | `61/62/63`, `64-settings-search.png`, `64b`, `65`, `66`, `67`, `68`, `94`, `261/262/263`, `270`, `344-a11y-settings-125pct.png`. **No no-match capture, no refused-apply capture** (only log lines, `Main.qml:3350`, `:3363`). |
| 17 | **First run** (`FirstRunDialog.qml`) | YES — 5-step strip, consent cards (`97/98/99-migration-*`) | **PARTIAL** — per-source "no settings file to import" `:812`, "no scene collection to import" `:906`; no whole-surface empty | YES — step strip `pending` `:327`, `busy` `:473`, "Converting" phase | YES — "IMPORT FAILED" block `:664–700` with the engine's verbatim text, footer `:1352` | `97/98/99-migration-*`, `100-migration-rerun.png`. **No converting capture, no failed capture.** |
| 18 | **Setup** (`SetupDialog.qml`) | YES — autotune sweep, chosen mic (`57/59/60`) | YES — `:784` "No sweep yet. Start a sweep to measure this PC…" | YES — progress `:620` (indeterminate while `progress < 0`), Stop `:515` | YES — `:748` `autotuneBridge.errorText` | `57/58/59/60-setup-autotune-*` (`58` is the disabled/idle run). **No error capture.** |
| 19 | **Pre-flight** (`PreflightDialog.qml`) | YES — check rows, verdict, elapsed (`79/80/81`) | YES — "NOT RUN" `:83`, "no result yet" `:91` | YES — `state === "running"`: "Running N checks." `:73`/`:100` + dimmed `pending` rows `:288` | YES — `error: …` line `:209`, "Pre-flight bridge unavailable" `:192` | `79/80/81-preflight-*`, `345-a11y-preflight-125pct.png`. **No running capture.** |
| 20 | **Diagnostics** (`DiagnosticsDialog.qml`) | YES — consent preview, chips, write (`82/83/84` + 11 real bundles in `diagnostics/`) | YES — "No warnings." `:521`, "No preview." `:328` | YES — "Building the preview…" `:69` | YES — `state === "error"` → `errorText` `:65`, rec colour `:54` | `82/83/84-diagnostics-*`, `diagnostics/diagnostics-*.zip`. **No error capture.** |
| 21 | **OBS import** (`ObsImportDialog.qml`) | YES — scan, report, per-item choice (`76/77/78`) | YES — "No OBS profile found" `:434` | YES — "Scanning..." `:242`, "Reading the collection..." `:528`, `busy` disables both | YES — bridge unavailable `:215`, `reportError` `:513` | `76/77/78-obs-import-*`. **No scanning capture, no reportError capture.** |
| 22 | **Transition editor** (`SceneTransitionDialog.qml`, `TransitionEditor.qml`) | YES — 8 kinds, duration, stinger scrub (`264/265/266`) | **PARTIAL** — empty `transition` means "nothing known" (`TransitionEditor.qml:40–42`); no visible state | **NO** — `loading` `:196` is a synchronous re-entrancy guard, never drawn | **PARTIAL** — missing-media block `:589–660` exists but **nothing ever assigns `mediaError`**, so it is dead | `264/265/266-scene-transition-*`. **No missing-file capture (unreachable).** |
| 23 | **Add source** (`AddSourceMenu.qml`) | YES — full catalog, sections, pick-first (`300/301/302`, `obs-01..03`) | YES — `:347` "No source kind matches" | **PARTIAL** — `:351` "Engine starting…" (a word, no spinner) | YES — `:80` `stateWord()` "unavailable" + reason | `300/301/302-add-source-*`, `obs-01/02/03-add-source-*`, `315-create-mode.png`, `316-add-source-fixture-kind.png` |
| 24 | **Pickers** (`SourcePicker.qml` + display/window/process/plugin pickers) | YES — search, list, preferred row (`309–314`, `obs-04..06`) | YES — `SourcePicker.qml:432` "No match for the search"; never an empty list with no text (`:244`) | **PARTIAL** — "Starting the OBS plugin host" / "Another request is already scanning" `:54`, `:80` (spinner-free word) | YES — "The OBS plugin host did not answer" `:57`, `host_missing` / `obs_missing` / raw reason `:81–91` | `309/310/311-display-picker-*`, `312/313/314-window-picker-*`, `obs-04/05/06-type-picker-*`, `306/307/308-missing-device-*` (error) |
| 25 | **Pad editor** (`PadEditor.qml`) | YES — name, volume, trim, retrigger (`37-soundboard-editor.png`, `mig-03-padeditor-*`) | **PARTIAL** — blank fields; the clip strip is a documented placeholder (`:87`), nothing names "no sound loaded" | **NO** | **NO** | `37-soundboard-editor.png`, `mig-03-padeditor-*` |
| 26 | **OBS properties** (`ObsPropertyForm.qml`) | YES — generated tree, conditional rows, staged footer (`obs-07/08/09-*-2.png`) | YES — "This source has no settings." `:333` | YES — "Asking the plugin for its properties…" `:323` | YES — state banner `:236–269` (not_running / errored, engine text + Retry) | `obs-07/08/09-property-form-*-2.png`, `obs-10/11/12-not-running-*-2.png` |
| 27 | **About** | **NO** — no About dialog exists in `ui-qt/*.qml` (grep finds no version/commit/license surface) | **NO** | **NO** | **NO** | **None.** `UI-REDESIGN-COVERAGE.md` §10 lists "About/update/crash" as still open. |

---

## 2 · Counts

- Surfaces swept: **27** (15 docks/panels + 12 dialogs).
- **All four states `YES`: 8** — Mixer, TikTok chat, Settings, Setup, Pre-flight, Diagnostics,
  OBS import, OBS properties.
- **Missing at least one state: 19.**
- Per column: loading `YES` 11 / `PARTIAL` 3 / `NO` 13; empty `YES` 19 / `PARTIAL` 6 / `NO` 2;
  error `YES` 19 / `PARTIAL` 3 / `NO` 5.

Caveats that keep the 8 from being a clean 8: Mixer's error is a result line, not a banner, and its
empty/error cells are uncaptured; Settings' loading is a dim rather than a skeleton. Read strictly
against §7's wording ("skeleton in the same layout", "inline banner"), no surface is fully compliant —
but the 8 do have something real in all four cells, which is more than §7 assumes anyone checked.

---

## 3 · Known issues that undercut a claimed state

From `docs/KNOWN-ISSUES.md`; these are the reasons a cell above must not be read as "done".

| Issue | Surface whose state it breaks | What it means for the matrix |
|---|---|---|
| **F-09** (profile store) | Scenes, Sources, Settings | Settings/collection now load from `profiles/`+`collections/`; the load happens after the window is up, and no surface has a loading state, so the **Scenes/Sources empty block can flash** on a normal launch with existing data. |
| **F-10** (18-kind catalog, pick-first) | Add source, Pickers | Pick-first kinds refuse without a pick (`Main.qml:6236`) and engine-owned kinds (scene/clone/group) have no form — so Add source's "normal" is really *normal + refusal path*, and Properties can legitimately be empty right after a create. |
| **F-11** (device-loss recovery) | Preview, Controls | Recovery is reported by the **app-level** banner (`Main.qml:1623`) and status text, not by the Preview panel; Preview's error cell is therefore `PARTIAL` by construction, and after repeated losses the floor is CPU fallback (KI-05) with **no manual Retry**. |
| **F-12** (Link per-receiver truth) | Link | The card states (live / error / offline) are real and captured, which is why Link's error cell is `YES` — but see KI-31 for what "no data" can mean. |
| **F-13** (encoder picker from pre-flight) | Settings | Settings' normal state **differs before and after Pre-flight has run**: the encoder/preset fields are pickers only once the probe has filled them (KI-23). The `61/62/63` captures were taken post-probe; a first-launch capture would show text fields. |
| **KI-23** (some fields still text) | Settings | Hotkey targets and scene/channel/device sources are unresolved strings, so Settings' "normal" contains half-resolved fields; its only error affordance is validation, not a load failure. |
| **KI-26** (a11y verified, AT not) | every surface | Focus rings, names and roles are captured for 3 themes and 125/150 %, but NVDA/Narrator, high contrast, 4K@100 % and mixed-DPI native children are unverified (the dock-chrome build added named Tab-focusable Float/Close title keys). Do not claim the *focus* state of these surfaces is proven. |
| **KI-27** (legacy documents retarget) | Sources, Properties | A pre-stable-ID document resolves by index/title, so the "normal" state can show a **different device** than the one saved; the empty/error cells are honest, the normal cell is not always. |
| **KI-31** (Reset clears the window only; rows exist only while running) | Link | After Reset a receiver reads "waiting for frames" and a stopped receiver's row **disappears** — so the no-data/loading look-alike state can be a `KI-31` artefact, and Link's loading cell stays `PARTIAL`. |
| **KI-32** (OBS edit stores one key) | OBS properties | The form is honest live, but after a restart it shows the last one-key patch plus plugin defaults, so "normal" is not necessarily what was live. Its four states are still the best in the app. |
| KI-05 (CPU fallback, no Retry) | Preview, Controls | The GPU banner's only action is dismissal; "error" has no retry path once the rebuild floor is hit. |

---

## 4 · Evidence quality — what the captures actually show

`ui-qt/build/verify/` holds **304 files: 294 PNG + 8 JSON + 2 INI**, and the sub-folders `config/`,
`diagnostics/` (11 real bundles), `layout-fixtures/`, `logs/`, `profile/`, `recordings/`,
`webview2-profile/`. Three problems found while reading them:

1. **The first capture of every newly floated dock is a stale frame of the *previously* floated
   panel.** Twelve PNGs are exactly 26,381 B and the ones opened (`271-link-graphite.png`,
   `303-source-editor-graphite.png`) decode to the **Soundboard** dock under unrelated
   names: `271-link-graphite.png`, `274-link-reset-graphite.png`, `275-link-no-receivers-graphite.png`,
   `276-link-empty-graphite.png`, `303-source-editor-graphite.png`, `304-source-editor-glass.png`,
   `groups-01-tree-graphite.png`, `groups-02-panel-graphite.png`, `groups-03-refusal-graphite.png`,
   `mig-02-multiview-graphite.png`, `obs-07-property-form-graphite.png`,
   `obs-10-not-running-graphite.png`. **Use the `-2` file** (`276-link-empty-graphite-2.png` is the
   real Link empty block) — the name without `-2` is not evidence.
2. **`124/125/126-empty-sources-*.png` do not show the empty Sources block.** They show the Scenes
   tab forward (three scenes) while the Sources tab is inactive; the frame does contain the media
   gate banner, but not the C07 empty state it is named for. The only genuinely captured empty states
   are Link (`276-…-2`) and the OBS bridge states.
3. **The restore-phase captures are missing from the folder.** `Main.qml` writes
   `16b-restored-floating.png`, `20b-bad-restore-desktop.png`, `39/39b-soundboard-restored*.png`,
   `43/43b/44/44b-tiktok*-restored*.png`, `52/52b-vst3-restored*.png` and `size-<w>x<h>.png`
   (`Main.qml:8788`, `8826–8951`); none of those files exist, so the last full run's evidence stops
   before the restore block.

There is **no loading capture for any surface**, and no empty capture for Scenes, Preview, Mixer,
Soundboard, Properties, Multiview, Vertical or Pad editor. Every state in this matrix that is
marked `YES` has a normal capture; the other columns mostly do not.

Doc conflict worth recording: `UI-REDESIGN-COVERAGE.md` line 99 still says
`Empty state … SYS - needs icon + action variants`, but `FerrousEmptyState.qml` (131 lines) already
has the glyph, title, 280 px body, primary/secondary actions and the `busy` spinner.

---

## 5 · Top gaps, by user impact

1. **No loading state on 13 of 27 surfaces (3 more have only a status word) — cold start tells the
   user the engine is off.** Scenes
   (`:509`), Sources (`:731`) and Preview (`:568`) print "The engine is not running" / "No preview
   yet" for the whole boot, which is false and looks like a failure.
   *Fix:* expose an `engineBridge.starting` phase and pass `busy: true` + "Starting the engine…" to
   each `FerrousEmptyState` — the component already draws the spinner.
2. **Errors are ad hoc text, not a banner.** Only Controls has a real component (`NoteStrip`); Sources
   `:744`, Link `:703`, Mixer `:654`, Vertical `:1245`, Multiview `:1146`, Filters `:572` and VST3
   `:508` use a bare warn-coloured `Text`, and Scenes/Preview/Soundboard/Pad editor have nothing.
   *Fix:* promote `NoteStrip` to `FerrousBanner` (title, engine text, Retry, dismiss) and use it for
   every error row, per §7's "inline banner with the engine's own text".
3. **The captures do not prove the states they are named for.** The empty-sources trio is the wrong
   tab, twelve 26,381 B frames show the previously floated dock, restore-phase files were never
   written, and there is not one loading capture.
   *Fix:* gate `captureFloating`/`captureRoot` on a painted frame, activate the dock's tab before
   capturing, and add a `--verify-state <surface>:<state>` fixture that forces each of the four
   states and asserts the block's title.
4. **About does not exist (0/4 states).** No version, commit, license or update surface anywhere in
   the QML, which is also why §10 lists it open.
   *Fix:* add `AboutDialog.qml` with build/commit/license text and Diagnostics + check-update
   actions, then sweep its four states with the rest.
5. **The transition editor's missing-stinger error is dead code.** `TransitionEditor.qml:589` renders
   "The stinger video is not there. The path is kept…" but nothing in the tree assigns `mediaError`
   (`TransitionEditor.qml:42`, `SceneTransitionDialog.qml:24`), so a deleted stinger keeps a path
   that cannot play and the user sees no error.
   *Fix:* assign `mediaError` from the engine's `stinger:` log line when the scene is loaded, and
   mark the file field invalid.

Adjacent surfaces seen while sweeping but not in this request: the **Browser** dock has a good
three-way explanation (`BrowserPanel.qml:148–163`: floating-blocked / not-ready / covered) but no
loading or error state; **VST3** has an editor-unavailable line (`Vst3Panel.qml:225`) and `lastError`
(`:508`) but no empty or loading; the **status bar** is where most engine errors actually surface
(`StatusBar.qml:144`), which is why several docks' error cells read `NO`.
