# w2 — app bar (`Toolbar.qml`) and dock rail (`DockRail.qml`)

**Status:** replacement files, unregistered. Nothing imports them; they are authored for a later task that copies
them over `ui-qt/Toolbar.qml` and `ui-qt/DockRail.qml` and re-runs the gates. This lane ran **no** cmake, cargo,
`ferrous_qt.exe` or git — so the two files are **not compiled** here. They were checked with
`qmllint --bare` (Qt 6.8.3): both parse with **no error and no layout-positioning warning**; the only remaining
notes are qmllint not finding `FerrousButton`/`FerrousSegmented` on a bare import path (expected — those are sibling
components in `ui-qt/`) plus the `unqualified access` notes every existing file in `ui-qt/` already produces.

Sources: `docs/mockups/ui-studio-v4.html` (the app bar), `docs/mockups/ui-chrome.html` (command palette entry point,
status bar, icon sheet), `docs/mockups/ui-controls-settings.html` and `ui-switches.html` (tally key), `ui-kit.html`
(tally key), `docs/mockups/README.md` (palette, 9 px floor, radius scale, tally-key rule), `docs/archive/UI-REFRESH.md`
§3/§4 C04/§5, `docs/archive/NEXT-AGENT-BRIEF.md` wave 2.

---

# 1. `Toolbar.qml` — the app bar

## 1.1 Public surface preserved (nothing Main.qml binds was removed)

13 properties, 22 signals, 6 functions — all kept with the same names, types and defaults.

| Kind | Members |
|---|---|
| properties (13) | `string sceneName` `real measuredFps` `bool nativeFallback` `browserOpen` `soundboardOpen` `tiktokOpen` `tiktokChatOpen` `vst3Open` `filtersOpen` `multiviewOpen` `verticalOpen` `linkOpen` `diagnosticsMode` |
| signals (22) | `nativeFallbackToggled(bool)` `diagnosticsModeToggled(bool)` `menuOpenChanged(bool)` `browserToggleRequested` `soundboardToggleRequested` `tiktokToggleRequested` `tiktokChatToggleRequested` `vst3ToggleRequested` `filtersToggleRequested` `multiviewToggleRequested` `verticalToggleRequested` `linkToggleRequested` `saveLayoutRequested` `restoreLayoutRequested` `resetLayoutRequested` `setupRequested` `settingsRequested` `obsImportRequested` `preflightRequested` `diagnosticsRequested` `closeDockRequested` `floatDockRequested` |
| functions (6) | `openViewMenu()` `closeViewMenu()` `focusViewButton()` `themeButtons()` `focusThemeButton(index)` `themeButtonRingWidth(index)` |
| aliases | none existed; none added |
| ids kept | `root`, `viewButton`, `viewMenu`, `themeSwitch`, `layoutMenu`, `recordHover`, `streamHover` |

`themeButtons()`, `focusThemeButton()` and `themeButtonRingWidth()` are byte-for-byte the old implementations and
still read `themeSwitch.buttonAt(i)`, `.visualFocus` and `.background.border.width`, because the --verify a11y cases
assert on exactly those (see §3).

**Additive only** (three, each justified):

| Added | Why |
|---|---|
| `signal commandsRequested()` | the command field. The palette overlay is its own wave-2 component; the field emits, the host opens it |
| `readonly int appBarHeight: 40` | so the host can place what hangs under the bar instead of hard-coding 66 |
| `readonly int skippedFrames` | one honest expression for the dropped chip (the running output's `framesSkipped`) |

**Ids removed:** `layoutButton` (the Layout button is gone; the menu survives as `layoutMenu`, a submenu — nothing
outside this file referenced either: `grep layoutButton ui-qt` → `Toolbar.qml:414/418/423/425` only) and `chipText`
(inside the deleted `StatusChip`). Components `StatusChip` and `GroupRule` are gone with their replacements below.

## 1.2 The bar, left to right

| Item | Size | Holds |
|---|---|---|
| wordmark | 13 px, `letterSpacing 2` | `FERROUS`, `displayFont` DemiBold, `Theme.muted`, `Accessible.name` "Ferrous Studio" |
| scene chip | 24 px pill | label "Scene" (10 faint) + `root.sceneName` (11 DemiBold, elided at 120) |
| engine chip | 24 px pill | dot + `Ready`/`Starting`/`No engine` + renderer kind (`GPU`/`CPU`, same rule as `enginebridge.cpp:4762-4769`) |
| theme switch | 24 px segments | unchanged `FerrousSegmented` (72/92/78) + the Glass S/L/F switch at ≥ 1240 px |
| spacer | fill | — |
| command field | 250 × 28 (min 170) | ⌕ `Commands, scenes, sources` + `Ctrl+K` cap |
| fps chip | 24 px pill, mono 10 | `measuredFps` → `60.0 fps`, or `idle` at 0 |
| dropped chip | 24 px pill, mono 10 | `skippedFrames` → `0 dropped`, dot + warn ink above 0 |
| REC key | 34 × 30 | `REC`; red when recording, `…` + warn edge while pending, 40 % when disabled |
| record clock | 66 px pill, mono 10 | `record.elapsedText`, only while recording |
| LIVE key | 34 × 30 | `LIVE`; red when streaming |
| ⋯ overflow | 24 × 24 | one `Menu`: Settings / Setup / Pre-flight / OBS import · diagnostics · Docks ▸ · Layout ▸ · dock close/float |

Width policy (no clipping at the tested sizes): the wordmark hides below 1020 px, the fps and dropped chips at
`width >= 1220`, the Glass S/L/F switch at `>= 1240` (as before). The scene/engine chips and the two keys never hide —
the --verify focus cases and the operator's on-air state both need them at every width. Estimates from the token
widths: ≈ 1075 px used at 1440 (everything showing, not recording), ≈ 1230 px in Studio Glass at 1240 with the
recording clock up, ≈ 930 px at 1100 with the two chips hidden, ≈ 850 px at the 911 px 150 % capture (wordmark
hidden). **These are computed, not measured on screen** — the merge should confirm against the 1440/1100/911
captures.

## 1.3 Bindings kept (same source, same expression)

| Binding | Where in the new file |
|---|---|
| `root.sceneName` | scene chip value (was the SCENE readout) |
| `engineBridge.ready` / `.loaded` | engine chip label + dot (was `StatusChip.label`/`dotColor`) |
| `engineBridge.status`, `.detail`, `.sceneCount` | engine chip tooltip, character for character the old tooltip |
| `engineBridge.renderer` | engine chip value (**new use** of an existing property) |
| `controlsBridge.available`, `record.state`, `record.pending` | REC key armed/pending/enabled |
| `controlsBridge.record.summary`, `.path` | REC key tooltip (same text as before, plus "Starting…" while pending) |
| `controlsBridge.record.elapsedText` | record clock chip (**new use**) |
| `controlsBridge.stream.state`, `.pending`, `.summary` | LIVE key |
| `controlsBridge.*.framesSkipped` | dropped chip (**new use**) |
| `Theme.style`, `Theme.glassLevel` | theme + glass switches (unchanged model, index and `onActivated`) |
| `root.measuredFps` | fps chip (**new use** — the property was declared but unbound in the old file) |

No binding to `engineBridge` or the scene collection was dropped. The old `StatusChip` was the only holder of
`engineBridge.status/detail/sceneCount`, and all three moved into the engine chip's tooltip.

## 1.4 What changed, and what it replaced

- **Height 54 → 40**, bottom rule `Theme.lineSoft` → `Theme.border` (the mockup's `--line`). `docs/archive/UI-REFRESH.md` §5
  says "do not change the 54 px height"; that line predates the mockups and the wave-2 brief that sets the app bar to
  40 px. This is a deliberate override — see §5.1 for the two follow-ups it forces.
- **Brand mark removed.** The 28 px accent square with "F" and the separate "Ferrous Studio" label became one tracked
  wordmark, as drawn in `ui-studio-v4.html`.
- **`StatusChip` → `ContextChip`.** Same 24 px pill, same dot-and-word engine state; it now also carries the renderer
  kind as a value.
- **View + Layout + their two menus → one ⋯ overflow.** Every item survives: the four app commands, three diagnostics
  items, the nine dock toggles (as a **Docks** submenu) and Save/Restore/Reset (as a **Layout** submenu), plus
  close/float focused dock. A single 22-row menu would not fit the 480 px minimum window height; a submenu does.
  `menuOpenChanged` still fires from the one menu, so `root.viewMenuOpen` (Main.qml:366/377/396, the WebView2 airspace
  guard) is unaffected. The button that opens it is `viewButton`, so `focusViewButton()` still parks focus on a
  visible control.
- **Record / Stream text buttons → tally keys.** 34 × 30, flat `Theme.surface` at rest, flat `Theme.rec` when the
  output runs, a 2 px key-cap rule inside the bottom edge, `accentInk` text on red (white on `#e5484d` is 3.9:1, dark
  ink is 5.2:1). No knob, no switch, no iOS track. The keyboard ring is the key's own 2 px border, so focus never
  reflows the row.
- **New fps and dropped chips** (mono 10, 24 px pills). The fps chip returns the compositor readout the diagnostics
  move had taken away; it says `idle` rather than `0.0 fps`, because the shell is event-driven and a static scene
  repaints nothing.
- **New command field.** A field-shaped `Button` (not a `TextField`: the --verify audit counts a stock
  `QQuickTextField`, and the query belongs to the palette overlay, not to the bar). 2 px `Theme.accent` border on
  `visualFocus` only — clicking it does not draw the ring. `Ctrl+K` is shown in a 9 px mono cap.
- **The bar announces itself.** `Accessible.role: Accessible.ToolBar`, name "App bar" — one landmark before the
  chips, matching the rail's role.
- **Hover/press everywhere**: chips have tooltip-on-hover only (they are readouts); the field, the keys and the
  overflow button follow `FerrousButton`'s state model (+8 % hover, pressed fill, 40 % disabled).

## 1.5 Deliberate omissions (flag these in review)

- **No gradient/glow on an armed key.** The kit's tally uses `linear-gradient(180deg,#ff6b81,#e0344f)`, a 16 px glow
  and an inset highlight. This bar uses a flat `Theme.rec` fill and no shadow: chrome is level 0 and `GPU-BUDGET.md`
  takes a dim view of new blended quads in the 60 fps path. The state is still unambiguous (fill + label + tooltip).
- **No 2 px *offset* around the focus ring.** The ring is the control's own 2 px border (the `FerrousButton`
  compromise) so focus can never move a 40 px row. It is accent on the field, `text`/`accentInk` on the keys.
- **12.5 px wordmark → 13, 9.5 px chips → 10.** The ramp is integer-only (Qt 6.8.3 drops a fractional
  `font.pixelSize` silently, and `CMakeLists.txt:262-283` lints for it). 13 is `Theme.fontTitle`, documented as the
  toolbar product name; 10 is `Theme.fontMeta`.
- **The theme switch stays in the bar**, left cluster, although the approved app bar has no theme control. It is a
  hard dependency of the --verify a11y cases (§3): moving it into the overflow would make four cases report
  `visualFocus: false`, `ring px: 0` and capture empty focus screenshots. A design that drops it must move those
  cases first.
- **No `Shortcut { sequence: "Ctrl+K" }` in this file.** Main owns the shortcut table (`Main.qml:1003-1026`) and a
  second Ctrl+K would be an ambiguous activation once the palette registers its own.
- **No palette overlay.** Own component (wave 2); this file only draws the entry point.
- **The chip, kbd, tally-key and menu-frame parts are file-local inline components** (`Chip`, `ContextChip`, `Kbd`,
  `TallyKey`, `MenuFrame`). Wave 1's kit will ship equivalents as `Ferrous*` components; swapping one in is a rename
  per call site, not a redesign, and the local names cannot shadow a `Ferrous*` file type.
- **The menu frame is paint on the item-based popup path only.** If the Windows style serves `Menu` as
  `Popup.Native`, Qt draws it and ignores `background`/`x`/`y`. That was already true of the old `viewMenu` (it
  carried the same `background` override), so it is not a regression — but on that path the two new submenus are
  native submenus.

---

# 2. `DockRail.qml` — the panel header

## 2.1 Public surface preserved

| Kind | Members |
|---|---|
| properties (17) | `string label` `string detail` `bool active` `bool showAdd` `showRemove` `showEdit` `showMenu` `bool addEnabled` `removeEnabled` `editEnabled` `string addTooltip` `removeTooltip` `editTooltip` `string editGlyph` `string addAccessibleName` `removeAccessibleName` `editAccessibleName` |
| signals (5) | `addRequested` `removeRequested` `editRequested` `floatRequested` `closeRequested` |
| functions / aliases | none existed; none added |
| ids kept | `rail`, `moreButton`, `panelMenu` |

Every default is unchanged (`showMenu: true`, the three `*Enabled: true`, `editGlyph: "\uE70F"`, the tooltip
defaults, `addAccessibleName: addTooltip` and friends). Nothing added, nothing removed.

`implicitHeight` stays `Theme.railHeight` (28) and the `rail` id stays on the root, because `SourcesPanel.qml:325`
calls `rail.mapToItem(...)` and `:330/:335` read `rail.height` to place the Add menu.

## 2.2 What changed

- **One `RailAction` component** replaces four near-identical `FerrousButton` blocks: 24 px icon-only, tooltip at
  400 ms, `Accessible.name` from the call site. Same glyphs (`\uE710` `\uE738` edit-glyph `\uE712`).
- **The active dock's fact reads at full contrast**: `label` is `Theme.text` when `active` (was always `Theme.muted`)
  and `detail` is `Theme.muted` (was `Theme.faint`). The 2 px accent bar on the top edge is unchanged; it is the only
  selection signal, so ten rails never wash the window.
- **`Accessible.role: Accessible.ToolBar`** and `Accessible.name` = `label · detail`, so a screen reader landing in a
  dock hears "4 sources · Main Scene" instead of nothing.
- **The ⋯ menu is right-aligned under its button** (`x: moreButton.width - width`) and 236 px wide instead of 180,
  so the combined `Ctrl+W close · Ctrl+Shift+W float` hint fits on one row. Same two commands, same separator, same
  `floatRequested`/`closeRequested` wiring; the menu is declared outside the `RowLayout` (a `Popup` positioned from
  inside a layout is undefined behaviour / a Qt lint warning).
- **No structural change**: still 28 px, still label + detail + icon actions, still no side-bar mode. KDDW's QML
  frontend has no side-bar API and crashes on one, so the rail must not grow one.

## 2.3 Bindings the rail carries (kept)

The rail itself binds only `rail.*`; the facts come from its ten call sites and all of them still work unchanged:

| Panel | Binding |
|---|---|
| `ScenesPanel.qml:195-213` | `engineBridge.scenes.length` → label, `removeEnabled`/`editEnabled` |
| `SourcesPanel.qml:440-460` | `engineBridge.sources.length` → label, `engineBridge.activeSceneName` → detail, `removeEnabled`/`editEnabled` |
| `PreviewPanel.qml:60-66` | `root.textureLive` → label, `root.sceneName` → detail |
| `PerformancePanel.qml:205-214` | `statsBridge.stale`, `statsBridge.sampleState`/`statusText` → detail |
| `StatsPanel.qml:73-86` | `statsBridge.stale` → detail, "Choose statistics" → edit |
| `MixerPanel.qml:104-124` | `mixerBridge.available`, `channelCount`, `anySolo`, `soloStatus`, `trackCount` |
| `LinkPanel.qml:72-78` | `statsBridge.linkSummaryText` → detail |
| `PropertiesPanel.qml:214-220` | `root.sourceData.kindLabel` → label, `.name` → detail |
| `FiltersPanel.qml:86-95` | `filtersBridge.available`, `.media` → label |
| `ControlsPanel.qml:189-199` | `controlsBridge.available`, `.pendingCount`, `.engineState` |

## 2.4 Deliberate omissions

- **Still 28 px, not the kit's 30 px dock header.** KDDW already draws a 30 px tab bar; the rail is the second,
  denser row. Raising it would cost 2 px of content in every dock for no legibility gain, and this wave does not own
  the tab strip.
- **No accent wash under the active bar.** The kit's "2 px bar + 10–15 % wash" belongs to the tab strip's selection;
  a wash on ten rails at once is a different, louder surface.
- **No count chip.** `label` already *is* the count ("3 scenes"); a chip would say it twice.

---

# 3. Where `Main.qml` touches these files

| file:line | Use | Survives? |
|---|---|---|
| `Main.qml:1068` | `Toolbar { id: toolbar }` | yes |
| `Main.qml:1071-1083` | the 13 property bindings | yes, same names/types |
| `Main.qml:1084-1168` | the 22 signal handlers (incl. `onMenuOpenChanged` → `root.viewMenuOpen`) | yes, every signal still emitted by the same control |
| `Main.qml:955`, `989`, `6216` | `toolbar.focusViewButton()` | yes — now the ⋯ button, which is on screen at every width |
| `Main.qml:2082`, `2090` | `toolbar.openViewMenu()` / `closeViewMenu()` | yes — same `viewMenu` id |
| `Main.qml:2085` | logs `root.viewMenuOpen` after `openViewMenu()` (airspace case 54/55) | yes |
| `Main.qml:366`, `377`, `396` | `viewMenuOpen` feeds the WebView2 and VST3 airspace guards | yes |
| `Main.qml:4867-4870`, `4890-4892`, `4910-4912` | `focusThemeButton(n)`, `themeButtons()[n]`, `themeButtonRingWidth(n)` + captures 101/103/105 | yes — identical segmented control |
| `Main.qml:6236-6239` | same three calls for the focus-ring case | yes |
| `Main.qml:6208` | `a11yProbe.describeItem(toolbar)` | yes — the probe walks the bar's children; the root is still a plain `Rectangle` |
| `Main.qml:968-997` | `runDockCommand(id, command)` — the DockRail ⋯ menu path via each panel's `dockCommand()` | yes |
| `ScenesPanel.qml:195`, `SourcesPanel.qml:440`, `PreviewPanel.qml:60`, `FiltersPanel.qml:86`, `MixerPanel.qml:104`, `LinkPanel.qml:72`, `PropertiesPanel.qml:214`, `StatsPanel.qml:73`, `PerformancePanel.qml:205`, `ControlsPanel.qml:189` | `DockRail { }` | yes |

Nothing in `ui-qt/` names `toolbar.` except the lines above (grep `toolbar\.` → Main.qml only), and no file sets a
`DockRail` property that is not in §2.1.

---

# 4. To register these (merge checklist)

1. Copy both files into `ui-qt/`, replacing the originals. `Toolbar.qml` resolves `Theme`, `FerrousButton`,
   `FerrousSegmented` from that directory; `DockRail.qml` likewise. No new imports beyond Qt 6.8
   (`QtQuick`, `QtQuick.Controls`, `QtQuick.Layouts`); `QtQuick.Window` was dropped because `Window.width` became
   `root.width`.
2. `Main.qml:701` — the toast's `anchors.topMargin: 66` was `54 + 12`; make it `toolbar.appBarHeight + 12` (52) or
   the toast hangs 14 px too low.
3. `Main.qml:9` — the header comment still says "54 px toolbar".
4. Wire the command field:
   `onCommandsRequested: commandPalette.open()` on the `Toolbar` instance (or `commandPalette.open()` with the
   current query). Until then the field is clickable and does nothing — see §6.
5. Update `docs/archive/UI-REFRESH.md` §5 and §6.1/§6.2 (row 11) for the 40 px app bar, and `UI-REDESIGN-COVERAGE.md`'s
   Toolbar row when the surface actually lands.
6. `--verify` expectations: cases 54/55 (airspace), 217/221/225 (theme focus), 333-335 (rings) and 347 (the 911×512
   150 % capture) should be unchanged in *result*; cases 332 (tab walk order) and 256-259 (product chrome captures)
   will differ in *content* because the bar's item order and height changed. The focused-control count in the tab
   walk is unchanged (three theme segments, one field, two keys, one ⋯), and the theme segments stay visible at every
   width so the focus cases cannot land on a hidden control.

---

# 5. Where this disagrees with the tree, on purpose

## 5.1 40 px vs "do not change the 54 px toolbar"

`docs/archive/UI-REFRESH.md:811` forbids changing the toolbar height. The wave-2 brief and the approved mockup both specify
the app bar (40 px here, 44 px in `ui-studio-v4.html`). I followed the brief and flagged the collision rather than
silently keeping 54. If the reviewer wants 54 to win, `implicitHeight: appBarHeight` → `54` and the toast offset stays
at 66; nothing else in the file depends on the height.

## 5.2 The theme switch

The mockup has no theme control in the bar; the verify suite needs one that is visible and keyboard-focusable. It
sits in the left cluster, at the same size and with the same model as before, so the four a11y cases keep working.
This is the one place the file knowingly deviates from the page.

---

# 6. The one behaviour I am least sure survives the merge

**The command field.** It is the only control I added that has no listener in `Main.qml`: it emits
`commandsRequested()` and, until the palette component lands and is wired on the `Toolbar` instance, clicking it or
tabbing to it and pressing Enter does nothing. That is a live, focusable, named control that does not act — the exact
"dead action" the kit warns about. Two ways out, both acceptable: wire it in the same merge (§4.4), or hand it a
temporary job (open Settings with the query carried into its search field, per `ui-chrome.html` §C's "Search Settings
for it") instead of shipping it inert.

Runner-up: the toast offset. `Main.qml:701`'s `topMargin: 66` was measured for a 54 px bar and will hang 14 px low
until it is changed; it is cosmetic, but it is the one visual consequence of the new height that lives in a file this
lane may not edit.
