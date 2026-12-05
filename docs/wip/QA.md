# docs/wip merge gate — public-surface, import, theme-token and lint audit

Mechanical audit of every `docs/wip/<lane>/<File>.qml` that has a same-named `ui-qt/<File>.qml`.
No design comments; each row is a measurement.

**Snapshot:** 2026-12-05 00:12:04 (local), 26 pairs. Per-file MD5 of the audited bytes is in
[§9](#9-snapshot-provenance). `docs/wip` was still being written by lanes during the audit; if a hash
has changed, re-run §"Method" against the new bytes before applying.

**Nothing was built.** No `cmake`, `cargo`, `ferrous_qt.exe` or `git` command was run. `qmllint` was
run on **copies** in `%TEMP%\opencode\qa\lint\{orig,wip}`, never in place.

## Method

1. **Surface.** Each file is comment-stripped and string-blanked, then scanned for `property`,
   `readonly property`, `required property`, `property alias`, `signal`, `function` and `id:`. A
   member declared on the file's **root object** is public surface; one declared inside an inline
   `component X: … { }` is file-private (`ControlsPanel`'s old `OutputCard`, `SceneRow`'s tiles, …).
   Surface sets are diffed name-by-name, comparing type **and** the `readonly`/`required` modifier.
2. **References.** Every `id: x` is resolved to its instantiating component, then all `<id>.<member>`
   uses are collected from the files that stay (`ui-qt/*.qml` minus the 26 replaced files) and from
   the replacement set. Every removed/renamed name is also re-searched **inside** its own replacement
   file for leftovers (an in-file rename miss is a runtime `ReferenceError`).
3. **Imports.** Module + version strings compared as sets.
4. **Theme.** Every `Theme.<name>` in a replacement is checked against the 127 members declared in
   `ui-qt/Theme.qml` (plus `enum Style` and the `Theme.active.*` sub-object).
5. **Lint.** `qmllint 6.8.3` on two copies of the whole `ui-qt` QML set — `orig/` (today's targets)
   and `wip/` (same tree with the replacement swapped in) — with a `qmldir` declaring
   `singleton Theme 1.0 Theme.qml` in each (the singleton flag normally comes from
   `ui-qt/CMakeLists.txt:114`; without it every `Theme.*` is reported missing in *both* trees).
   Command: `qmllint.exe -I D:\Qt\6.8.3\msvc2022_64\qml <copy>.qml`. Diagnostics are compared by
   message kind, ignoring line/column.

## 1. Must fix before applying

Three items, three files. Everything else in the table is `safe`.

### M1 — `w4b/TransitionEditor.qml`: `cutSpin` id is gone but is still assigned (3 sites)

`ui-qt/TransitionEditor.qml:456` declared `id: cutSpin`; the replacement deletes that control (the cut
point became a scrub strip, `id: scrub` / `id: strip`, reading `root.cutPointMs`). Three assignments to
the deleted id remain:

| Replacement line | Code | Runs from |
|---|---|---|
| `docs/wip/w4b/TransitionEditor.qml:221` | `cutSpin.value = cutPointMs` | `load()` — called on open |
| `docs/wip/w4b/TransitionEditor.qml:288` | `cutSpin.value = ms` | `setCutFromFraction()` — drag/click on the scrub |
| `docs/wip/w4b/TransitionEditor.qml:297` | `cutSpin.value = ms` | `nudgeCut()` — Left/Right on the scrub (`:757`, `:758`) |

`cutSpin` appears nowhere else in the file (no declaration, no other use), so each line throws
`ReferenceError: cutSpin is not defined`. `load()` runs from `Component.onCompleted` (`:426`) and from
`onTransitionChanged` (`:425`), so the error fires the moment the editor is created — before any value
is shown. Fix: delete the three lines — state already lives in `root.cutPointMs` (`:287`, `:296`).

`qmllint` cannot see this as an error: an unresolvable id is reported as
`Warning: Unqualified access [unqualified]` in that file (2 → 10 occurrences vs the target).

### M2 — `w1b/FerrousArea.qml:60`: `Qt.WheelFocusReason` does not exist

```qml
readonly property bool keyRing: control.activeFocus
                                && control.focusReason !== Qt.MouseFocusReason
                                && control.focusReason !== Qt.WheelFocusReason   // :60
                                && control.focusReason !== Qt.PopupFocusReason
```

New lint diagnostic that the target does not produce (the target uses only `MouseFocusReason` and
`PopupFocusReason`, `ui-qt/FerrousArea.qml:59-61`):

```
Warning: docs/wip/w1b/FerrousArea.qml:60:71: Member "WheelFocusReason" not found on type "QtObject" [missing-property]
```

`Qt::FocusReason` has no `WheelFocusReason`, so the clause evaluates `undefined` → always true and the
guard against wheel focus is dead. One line; either drop it or use an enum that exists.

### M3 — `w3f/TikTokChatDock.qml:471,473`: required delegate contract retyped `int` → `double`

| Member | Target (`ui-qt/TikTokChatDock.qml`) | Replacement | Declared by the model |
|---|---|---|---|
| `count` | `required property int count` (:242) | `required property double count` (:471) | `CountRole` → `QVariant::fromValue(quint64)` |
| `diamonds` | `required property int diamonds` (:243) | `required property double diamonds` (:473) | `DiamondsRole` → `QVariant::fromValue(quint64)` |

(`ui-qt/tiktokchatmodel.cpp:37-42`, `ui-qt/tiktokchatmodel.h:51`; the same delegate also gains
`required property double total` at `:472`, whose `TotalRole` the model already publishes.)

No call site breaks: the roles are `quint64`, and a QML `double` accepts them (an `int` property
silently truncates above 2³¹). It is still a contract change on a delegate the C++ model feeds, so it
needs an explicit accept, not a silent carry-over.

## 2. Pair table

Legend — **removed**/**renamed**/**type changes** cover the public surface (root-object members);
`id:` names are file-scoped and cannot be referenced from another file, so they are shown as
`id −x` (removed) only, and each was re-checked for leftovers inside its own replacement (§1 M1 is
the one that failed). **Tokens** = `Theme.*` references not declared in `ui-qt/Theme.qml`.
**Added** = members the replacement declares that the target does not (informational).

| file | removed | renamed | type changes | missing Theme tokens | unused/added (ok) | verdict |
|---|---|---|---|---|---|---|
| `w1a/FerrousButton.qml` | — | — | — | none | `restFill` (ro color), `lift()`; id +`focusRing` +`plate` | safe |
| `w1a/FerrousCombo.qml` | — | — | — | none | `lift()` | safe |
| `w1a/FerrousField.qml` | — | — | — | none | `keyboardFocus`, `lift()` | safe |
| `w1b/FerrousArea.qml` | — | — | — | none | `keyRing` | **needs-fix** (M2) |
| `w1b/FerrousCheck.qml` | — | — | — | none | `box`, `well`, `lift()` | safe |
| `w1b/FerrousSegmented.qml` | — | — | — | none | none; id +`segment` | safe |
| `w1b/FerrousSlider.qml` | — | — | — | none | `face`; id +`cap` | safe |
| `w2/DockRail.qml` | — | — | — | none | none; 1 internal id added | safe |
| `w2/Toolbar.qml` | — | — | — | none | `appBarHeight`, `skippedFrames`, `commandsRequested`; id −`sceneRow` −`layoutButton`, +12 | safe |
| `w2b/StatusBar.qml` | — | — | — | none | 30: `lastActionText`, `lastActionStamp`, `lastActionOpacity`, `actionDwellMs`, `actionFadeMs`, `maxWarningChips`, `recording`, `streaming`, `replaying`, `hasOutput`, `hasFrameRate`, `encoderId`, `encoderLabel`, `bitrateKbps`, `bitrateText`, `droppedFrames`, `droppedText`, `droppedWarning`, `stateColor`, `activeWarnings`, `info`, `hot`, `dockInk`, `oneLine`, `firstWarning`, `friendlyEncoder`, `openWarning`, `noteAction`, `onEventLogged`, `onLastActionChanged` | safe |
| `w3a/SourceRow.qml` | — | — | — | none | 9: `tailWidth`, `bodyInset`, `metaWidth`, `faded`, `kindGlyph`, `kindShort`, `metaText`, `metaColor`, `kindGlyphFor()`; id −`grip` −`kindText` | safe |
| `w3a/SourcesPanel.qml` | — | — | — | none | none; 2 ids added | safe |
| `w3b/SceneRow.qml` | — | — | — | none | 15: `tile`, `canvasTag`, `sourceCount`, `gutter`, `thumbHeight`, `nameHeight`, `cellWidth`, `cellHeight`, `columnCount`, `dropEdge`, `dragOffsetX`, `dragTarget`, `dragging`, `dragMoved`, `targetIndexFor()` | safe |
| `w3b/ScenesPanel.qml` | — | — | — | none | 19: `gridColumns`, `tileGutter`, `tileThumbHeight`, `tileNameHeight`, `tileCellHeight`, `dragFrom`, `dropIndex`, `sceneFacts`, `collectionTransition`, `transitionKinds`, `selectedFacts`, `transitionText`, `transitionTooltip`, `transitionKindLabel()`, `transitionSummary()`, `refreshSceneFacts()`, `sceneFactsAt()`, `canvasTagFor()`, `dropEdgeFor()` | safe |
| `w3c/ChannelStrip.qml` | — | — | — | none | 31: `clipped`, `live`, `master`, `volumeEnabled`, `volumeTooltip`, `releaseDbPerSecond`, `holdMs`, `muteFadeMs`, `floorDb`, `clipLinear`, `bodyDb`, `bodyDurationMs`, `holdDb`, `lastTickMs`, `rowHovered`, `bodyFraction`, `holdFraction`, `hotGain`, `gainText`, `levelBucketText`, `stateText`, `inset`, `trackWidth`, `trackHeight`, `trackRadius`, `clipLatched`, `clipCleared`, `dbFraction()`, `dbFor()`, `levelText()`, `pushPeak()`; id −`hover` −`loudnessHover` | safe |
| `w3c/MixerPanel.qml` | — | — | — | none | 10: `rowHeight`, `minRowWidth`, `meterColumns`, `live`, `clipIds`, `clipCount`, `isClipped()`, `latchClip()`, `clearClip()`, `clearAllClips()`; id −`channelList` −`masterFader` −`faderHover` −`masterHover` −`tap` | safe (see §6 note) |
| `w3d/ControlsPanel.qml` | — | — | — | none | 25: `customServer`, `customKeySet`, `unavailableText`, `unavailableShort`, `mediaBlocked`, `streamLive`, `streamFailed`, `streamWorking`, `runningCount`, `failedCount`, `customReady`, `canStartOutputs`, `canStartStream`, `streamBlockReason`, `streamTone`, `recordTone`, `replayTone`, `vcamTone`, `tint()`, `humanBytes()`, `rateText()`, `startProblemText()`, `destinationText()`, `outputName()`, `toggleStream()`; id −5, +8 | safe |
| `w3e/PreviewPanel.qml` | — | — | — | none | 11: `mode`, `verticalKnown`, `verticalWidth`, `verticalHeight`, `safeTopPx`, `safeBottomPx`, `canvasPx`, `showCaption`, `captionHeight`, `frameHeight`, `frameWidth`; id −`programLabel`, +17 | safe |
| `w3f/TikTokChatDock.qml` | — | — | **`count` int→double, `diamonds` int→double** | none | 31: `following`, `mutedUsers`, `mutedCount`, `live`, `connecting`, `chip`, `chipTone`, `chipFilled`, `emptyTitle`, `emptyBody`, `emptyAction`, `user`, `nickname`, `text`, `gift`, `total`, `giftRow`, `errorRow`, `muted`, `tone`, `isMuted()`, `mute()`, `unmuteAll()`, `chipLetter()`, `handle()`, `compact()`, `trimOne()`, `copyText()`, `copyFeed()`, `rowTitle()`, `rowText()`; id −`chatChip` −`rowLayout` | **needs-fix** (M3) |
| `w3f/TikTokDock.qml` | — | — | — | none | 26: `onAir`, `starting`, `ending`, `failed`, `signedIn`, `signingIn`, `checking`, `expired`, `accountFailed`, `handle`, `chip`, `chipTone`, `chipFilled`, `accountName`, `accountDetail`, `signInText`, `goLiveReason`, `roomLine`, `railLabel`, `railDetail`, `pad2`, `elapsed`, `compact`, `trimOne`, `stat`, `initials`; id −6, +6 | safe |
| `w3g/PadEditor.qml` | — | — | — | none | 9: `holdIndex`, `retriggerIndex`, `bars`, `barWidth`, `index`, `modelData`, `chosen`, `segmentHasFocus`, `clipFactor`; id −`retriggerBox`, +5 | safe |
| `w3g/SoundboardPad.qml` | — | — | — | none | 19: `gate`, `sounding`, `stateColor`, `heatColor`, `tinted`, `inset`, `nameLineHeight`, `keyLineHeight`, `showDotRow`, `showKeyLine`, `nameY`, `keyY`, `waveTop`, `waveBottom`, `barCount`, `waveSeed`, `barWidth`, `index`, `barFactor`; id −`hotkeyText` −`bar`, +1 | safe |
| `w3g/SoundboardPanel.qml` | — | — | — | none | `live`, `innerWidth`, `zone1`, `zone2`; 4 ids added | safe |
| `w3g/SoundboardPreview.qml` | — | — | — | none | none | safe |
| `w4b/SceneTransitionDialog.qml` | — | — | — | none | `mediaError`; 3 ids added | safe |
| `w4b/TransitionEditor.qml` | — | — | — | none | 21: `mediaError`, `kindIndex`, `usingDefault`, `showDetails`, `kindGridWidth`, `kindCardWidth`, `cutFraction`, `index`, `modelData`, `kindHint`, `kindGlyph`, `selectKind()`, `setCutFromFraction()`, `nudgeCut()`, `timeText()`, `axisLabel()`, `cutStatusText()`, `previewText()`, `hasMediaError()`, `missingMediaBehaviourText()`, `monospace`; id −`kindCombo` −`cutSpin`, +5 | **needs-fix** (M1) |

Result: **0 removed** public members, **0 renames**, **2 type changes** (M3), **0 undeclared Theme
tokens**, **0 new imports**, `needs-fix` on 3 of 26 pairs.

Root object types are unchanged in all 26 pairs (`Button`, `ComboBox`, `TextField`, `TextArea`,
`CheckBox`, `Slider`, `Rectangle`, `Item`, `ApplicationWindow`, `FerrousDialog`), so the inherited
half of each surface is unchanged by construction.

## 3. External references

Ids are file-scoped, so the only way a removal can break another file is a member accessed through an
instance id (`toolbar.focusViewButton()`, `controlsPanel.sessionPreset`, …). Resolving every
`id: x` to its component and scanning all files that stay:

| component | refs from staying files | resolve to a declared member | inherited (base type unchanged) | unresolved |
|---|---|---|---|---|
| FerrousField | 179 | 0 | 179 | 0 |
| ScenesPanel | 51 | 51 | 0 | 0 |
| SourcesPanel | 51 | 51 | 0 | 0 |
| SoundboardPanel | 33 | 33 | 0 | 0 |
| FerrousCombo | 29 | 0 | 29 | 0 |
| MixerPanel | 19 | 19 | 0 | 0 |
| Toolbar | 18 | 18 | 0 | 0 |
| FerrousCheck | 13 | 0 | 13 | 0 |
| PreviewPanel | 12 | 12 | 0 | 0 |
| ControlsPanel | 7 | 7 | 0 | 0 |
| FerrousArea | 4 | 0 | 4 | 0 |
| FerrousButton | 3 | 0 | 3 | 0 |
| TransitionEditor | 3 | 3 | 0 | 0 |
| FerrousSlider | 2 | 0 | 2 | 0 |
| **total** | **424** | **194** | **230** | **0** |

Every one of the 424 sites resolves. Zero removed members means there is no call site to list here;
the "removed" column above is empty by measurement, not by omission.

The single historical candidate — `ChannelStrip.loudnessFraction()` — was already restored (ChannelStrip
has 0 surface removals in this snapshot). The one remaining call site of that name,
`ui-qt/MixerPanel.qml:463`, resolves to **MixerPanel's own** function (`ui-qt/MixerPanel.qml:94`),
because the `root` in that `delegate: ChannelStrip { … }` block is MixerPanel's root id, not
ChannelStrip's.

Leftover scan inside each replacement (removed ids + private members, whole-word):

* `w4b/TransitionEditor.qml` — `cutSpin` ×3 → **M1**.
* `w3c/ChannelStrip.qml:326` `Theme.hover` — false positive (`hover` was an id, `Theme.hover` is a token).
* `w3f/TikTokChatDock.qml` `tint` — false positive: the target's private `tint()` moved to the root scope.
* every other replacement: no references to any name it removed.

## 4. Imports

All 26 replacements import a subset of what their targets import; **no replacement adds a module**.

* `w2/Toolbar.qml` drops `QtQuick.Window`. The target uses it (`ui-qt/Toolbar.qml:253`
  `Window.width >= 1240`); the replacement has no `Window`/`Screen` use — verified by word search — so
  the import is dead in the target and its removal is safe.
* `w4b/TransitionEditor.qml` and `w4b/SceneTransitionDialog.qml` drop imports the target no longer
  needs after the rewrite (`qmllint` agrees: one fewer `unused-imports` info in each).
* Everything else is identical, including the C++ module used by the soundboard set
  (`import FerrousShell` in `w3g/*`, already imported by the four `ui-qt/Soundboard*.qml` targets and
  `ui-qt/PadEditor.qml`).

No module is introduced, so no new deploy/packaging requirement.

## 5. Theme tokens

76 distinct `Theme.<name>` references across the 26 replacements; all 76 are declared members of
`ui-qt/Theme.qml` (127 properties/functions/signals + `enum Style { Graphite, Glass, Broadcast }` +
the `Theme.active.*` sub-object). **0 undeclared tokens.** Per-file distinct counts:

`FerrousArea` 16, `FerrousButton` 26, `FerrousCheck` 22, `FerrousCombo` 29, `FerrousField` 17,
`FerrousSegmented` 13, `FerrousSlider` 14, `DockRail` 18, `Toolbar` 46, `StatusBar` 18, `SourceRow` 20,
`SourcesPanel` 21, `SceneRow` 33, `ScenesPanel` 21, `ChannelStrip` 27, `MixerPanel` 30,
`ControlsPanel` 44, `PreviewPanel` 29, `TikTokChatDock` 34, `TikTokDock` 39, `PadEditor` 22,
`SoundboardPad` 24, `SoundboardPanel` 23, `SoundboardPreview` 25, `SceneTransitionDialog` 14,
`TransitionEditor` 35.

## 6. Lint (`qmllint` 6.8.3, copy tree)

All 26 replacements exit 0 and introduce **no new `Error`-kind diagnostic**. Diagnostics the target
does *not* produce, per pair:

| pair | new diagnostic kinds | detail |
|---|---|---|
| `w1b/FerrousArea.qml` | 1 | `Member "WheelFocusReason" not found on type "QtObject"` @60:71 → **M2** |
| `w3c/MixerPanel.qml` | 1 kind, 97 sites | `Unqualified access [unqualified]` — the target produced none of this kind, the replacement 97. Not a break: 15 of the 26 targets already produce this exact kind, and Qt 6.8 resolves the outer ids (it only warns against `pragma ComponentBehavior: Bound`). No action needed to merge. |
| `w4b/TransitionEditor.qml` | 0 kinds | 2 → 10 `Unqualified access` (one of them is the `cutSpin` fallout, **M1**) |
| all other 23 pairs | 0 | — |

Count increases of a kind both files already produce (non-blocking): `Unqualified access` in
`FerrousCombo` 4→5, `Toolbar` 14→23, `StatusBar` 15→26, `ScenesPanel` 34→52, `ChannelStrip` 3→6,
`ControlsPanel` 20→53, `PreviewPanel` 14→26, `TikTokDock` 59→75, `SoundboardPad` 4→5; and
`Member "stateLabel" not found on type "QObject"` in `ControlsPanel` 1→2 (the `slot` is a C++ object;
the target already emits this for 7 other `slot.*` members).

Diagnostics the replacements **remove** (the merge also buys these): `Error: Found a duplicated id.
id tap was first declared at 661:21` in `ui-qt/MixerPanel.qml:736` (the current target file has a hard
compile error and cannot load); 3 `Member … not found on type "QQuickItem"` in `FerrousSegmented`;
7 `Member … not found on type "QObject"` in `ControlsPanel`; and 24 `Quick.layout-positioning`
occurrences (13 distinct messages) across `Toolbar`, `StatusBar`, `SourceRow`, `ChannelStrip`,
`SoundboardPreview`, `TikTokDock`, `TransitionEditor`.

## 7. Skipped (no same-named target)

| file | why |
|---|---|
| `dialogs/FiltersDialog.qml` | `ui-qt/` has `FiltersPanel.qml`, not `FiltersDialog.qml`; different component name, so no pair. |
| `dialogs/SourcePropertiesDialog.qml` | no `ui-qt/SourcePropertiesDialog.qml`. |
| `palette/FerrousCommandPalette.qml` | no `ui-qt/FerrousCommandPalette.qml`. |
| `w1c/FerrousBanner.qml`, `w1c/FerrousToast.qml`, `w1c/FerrousToastStack.qml` | new files, nothing to replace. |
| `reorder/.work/{SceneRow,ScenesPanel,SourceRow,SourcesPanel}.qml` | scratch fragments (5.4 KB vs 19–35 KB for the real files) inside a dot-directory, not a lane output. |

The six skipped QML files are additive: nothing in `ui-qt/*.qml` instantiates any of them (word search
for each component name over `ui-qt/*.qml` → 0 hits), so they cannot break the merge — they simply will
not be gated by this audit.

## 8. Apply order

Constraint measured mechanically: a replacement that binds a **new** member on a component must not
land before the replacement that declares it (a target cannot know the name → *Cannot assign to
non-existent property*). Three such edges exist, all inside a lane:

* `w3b/ScenesPanel.qml:385` binds `SceneRow { tile, sourceCount, canvasTag, columnCount, cellWidth,
  cellHeight, gutter, thumbHeight, nameHeight, dropEdge }` — **SceneRow first**.
* `w3c/MixerPanel.qml:353,446` binds `ChannelStrip { clipped, live, master, volumeEnabled,
  volumeTooltip }` — **ChannelStrip first**.
* `w4b/SceneTransitionDialog.qml:144` binds `TransitionEditor { mediaError }` — **TransitionEditor first**.

No edge crosses lanes; nothing in `ui-qt` (files that stay) binds a new member.

Recommended waves:

1. **w1a + w1b** (FerrousButton/Combo/Field, Area/Check/Segmented/Slider). Leaf primitives; every other
   lane consumes them only through members they preserve. Fix M2 while applying `w1b`.
2. **w2 + w2b** (DockRail, Toolbar, StatusBar). Independent of each other; consume the kit from wave 1.
3. **w3a** (SourceRow, SourcesPanel), **w3b** (SceneRow → ScenesPanel), **w3c** (ChannelStrip →
   MixerPanel — the target `MixerPanel` currently has a duplicate-`id` error, so this wave also repairs
   the tree), **w3d** (ControlsPanel), **w3e** (PreviewPanel). Lanes are independent of each other. w3b
   and w3c have the measured edge above; w3a, w3d and w3e have none (either file order works).
4. **w3f** (TikTokDock, TikTokChatDock), **w3g** (PadEditor, SoundboardPad, SoundboardPanel,
   SoundboardPreview — no intra-lane edge found).
5. **w4b** (TransitionEditor → SceneTransitionDialog). Fix M1 before applying; it is the only lane whose
   replacement is broken on its own.

`w3d/ControlsPanel.qml` alone deletes 11 private members of its old `component OutputCard`
(`bridgeAvailable`, `actionsEnabled`, `primaryAccent`, `secondaryText`, `showSecondary`,
`secondaryEnabled`, `primaryClicked`, `secondaryClicked`, `slotState()`, `stateColor()`,
`primaryLabel()`) — all file-private, no reader outside the file, so the removal is contained.

## 9. Snapshot provenance

MD5 (first 8 hex) of the exact bytes audited, 2026-12-05 00:12:04:

```
04769277  w1b/FerrousCheck.qml           9B51B668  w3b/SceneRow.qml
0E2D8CE5  w4b/TransitionEditor.qml       9D143100  w3b/ScenesPanel.qml
1163FE2C  w3a/SourceRow.qml              A883DAD1  w1b/FerrousSlider.qml
224B8CFF  w2/Toolbar.qml                 B0591885  w3g/SoundboardPad.qml
3C5F426A  w2b/StatusBar.qml              B9D6E64A  w3d/ControlsPanel.qml
52CBEDB4  w3c/ChannelStrip.qml           BD1CC94C  w3f/TikTokDock.qml
53CA56C8  w3a/SourcesPanel.qml           BF8C27AE  w3g/PadEditor.qml
5644DF59  w2/DockRail.qml                CA1902DD  w1b/FerrousArea.qml
6E5BC6BA  w4b/SceneTransitionDialog.qml  D9FA56A2  w3c/MixerPanel.qml
82A28FE8  w3g/SoundboardPreview.qml      DED39739  w1a/FerrousButton.qml
85826F5A  w1b/FerrousSegmented.qml       EFF712A7  w1a/FerrousCombo.qml
879EA87D  w1a/FerrousField.qml           F1A3672F  w3e/PreviewPanel.qml
958EFF6E  w3f/TikTokChatDock.qml         996AD18F  w3g/SoundboardPanel.qml
```

Three files changed between the first pass (00:08) and this snapshot: `w3f/TikTokChatDock.qml`
(the `id: state` → `id: room` rename removed 4 `state.*` shadowing bugs that an earlier pass caught),
`w3g/SoundboardPreview.qml`, `w4b/TransitionEditor.qml` (the `cutSpin` lines survived). Re-check any
file whose MD5 differs from the list above.
