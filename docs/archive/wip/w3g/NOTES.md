# w3g — Soundboard: pads, master row, pad editor

**Status:** replacement files for `ui-qt/SoundboardPanel.qml`, `ui-qt/SoundboardPad.qml`,
`ui-qt/PadEditor.qml` and `ui-qt/SoundboardPreview.qml`. Not compiled into the shell (no cmake, cargo,
`ferrous_qt.exe` or git in this lane); nothing outside `docs/wip/w3g/` was edited.

Validated two ways:

1. `qmllint` 6.8.3 against a staged `FerrousShell` module (the four files + the kit components +
   `Theme.qml`). Remaining findings are the pre-existing classes: unqualified `root.`/`model.` access
   inside Repeater delegates (the shipped files warn identically — verified by linting the shipped
   `SoundboardPad.qml` and `SoundboardPanel.qml` side by side) and `padItem()`'s `item.padId` on
   `QQuickItem` (shipped code, unchanged). `SoundboardPreview.qml` lints clean.
2. Ran the harness itself with Qt 6.8.3 `qml.exe` (Basic style, staged module, `--verify`):

```text
qml: [soundboard-verify] RESULTS PASS
     {"padsRender":true,"gridColumns":true,"editorWasOpen":true,"editedLabel":true,
      "editedColor":true,"editedHoldMode":true,"editedRetrigger":true,"stopAll":true,
      "momentaryPress":true,"momentaryRelease":true,"latchPress":true,
      "latchReleaseKeepsPlaying":true,"togglePress":true,"toggleReleaseKeepsPlaying":true,
      "toggleSecondPressStops":true}
```

No QML warnings or errors were printed in a full-text run (grep for `TypeError`, `ReferenceError`,
`is not a type`, `Cannot assign`, `binding loop`: 0). The five captures were inspected, and the same
window was re-run with `Theme.style` forced to Glass and to Broadcast and with the pad cell clamped to
`padMaxHeight: 44` (the panel's minimum) to check both themes and the compressed pad.

Sources: `docs/mockups/ui-editing-docks.html` §3 (pad grid, three states, master row, Edit-pad
popover), `docs/mockups/ui-kit.html` (meter, progress, tally/controls, focus ring), `docs/mockups/README.md`
(palette, 9 px floor, radius scale, state, motion, honesty), `ui-qt/Theme.qml`, `ui-qt/SOUNDBOARD.md`.

---

## 1. Public surface — preserved exactly

Every member `Main.qml`, the verify suite and `soundboardStore` reach is unchanged in name, type,
default and meaning. A mechanical diff of the property/signal/function signatures against the shipped
files shows **zero removals** in all four files and **zero changes in `SoundboardPanel` and
`SoundboardPreview`**.

### `SoundboardPanel.qml` — unchanged, nothing added

| Member | Used by |
|---|---|
| `columns`, `rows`, `padMinWidth`, `padMinHeight`, `padMaxHeight`, `padGap`, `defaultHoldMode` | the `SoundboardPanel` instance in `dw-soundboard`, the harness |
| `editMode`, `selectedPadId`, `editorOpen`, `playingCount` | verify cases 57-63, harness sidebar |
| `seedDemoPads`, `idCounter` | the instance, verify cases 57 and 357, harness |
| `padCount`, `requestedColumns`, `effectiveColumns`, `fitColumns`, `gridWidth`, `cellWidth`, `rowFitHeight`, `cellHeight` | verify case 58 (logs `effectiveColumns`), harness assert `gridColumns` |
| `pads` (read-only `ListModel`, roles `padId`/`label`/`soundName`/`soundSlot`/`hotkey`/`color`/`holdMode`/`retrigger`/`volume`/`playing`) | `soundboardPadList()` → `soundboardStore.persist` |
| `keyHeldPadId`, `previewPadId` | internal keyboard/preview state |
| `padTriggered(var)`, `padReleased(string)`, `padAdded(var)`, `padRemoved(string)`, `padPatched(var)`, `stopAllRequested`, `browseRequested(string)` | the instance's `onPad*` wiring to `soundboardStore` |
| `indexOfPad`, `padById`, `padItem`, `recountPlaying`, `normalizePad`, `setPads`, `loadDemoPads`, `addPad`, `removePad`, `applyPatch`, `openEditor`, `closeEditor`, `setPadPlaying`, `handleTriggered`, `handleReleased`, `pressPad`, `releasePad`, `triggerPad`, `stopPad`, `previewPad`, `stopAll`, `comboForEvent`, `normalizeCombo` | `setPads`/`padById`/`addPad`/`openEditor`/`applyPatch`/`pressPad`/`releasePad`/`stopAll` in verify cases 57-65, 357-360 and the restore block; `onSoundboardPadRequested` |

Added: nothing. Every function body is the shipped body, character for character.

### `SoundboardPad.qml` — unchanged, additions only

Unchanged: `padId`, `label`, `soundName`, `soundSlot`, `hotkey`, `padColor`, `hasCustomColor`,
`holdMode`, `retrigger`, `playing`, `selected`, `editMode`, `held`, `pressedFlash`; read-only
`active`, `momentary`, `toggle`, `baseColor`, `fillColor`, `ink`, `subInk`; signals `triggered`,
`released`, `editRequested`, `contextRequested`; `beginPress()`, `endPress()`; the whole
`Accessible.role/name/description/pressed/onPressAction` block (byte-identical strings) and the
`ToolTip` text.

Added (new, nothing reads them yet): `gate`, `sounding`, `stateColor`, `heatColor`, `tinted`,
`inset`, `nameLineHeight`, `keyLineHeight`, `showDotRow`, `showKeyLine`, `nameY`, `keyY`, `waveTop`,
`waveBottom`, `barCount`, `waveSeed`, `barFactor(i)`.

`padItem()` in the panel still finds pads through `padId` and drives them through
`beginPress()`/`endPress()`; the `padRepeater` and `padModel` ids keep their names.

### `PadEditor.qml` — unchanged, additions only

Unchanged: `padId`, `padLabel`, `soundName`, `soundSlot`, `hotkey`, `padColor`, `holdMode`,
`retrigger`, `volume`, `confirmRemove`, `original`; read-only `hasFocus`, `swatches`; signals
`patchApplied(var)`, `removeRequested(string)`, `previewRequested(string)`, `browseRequested(string)`,
`closed`; functions `validHex`, `fmtDb`, `loadPad`, `currentPatch`, `applyCurrent`, `revertCurrent`.

Verify-critical details kept on purpose:

- `labelField` is a `FerrousField` with `placeholderText: "Pad label"`, and `loadPad()` still assigns
  `labelField.text` — verify case 359 finds it by that placeholder
  (`verifyAudit.find(soundboardPanel, "field", f.placeholderText === "Pad label")`) and asserts the
  text equals the model label.
- `volumeSlider` is a `FerrousSlider` with `from: 0`, `to: 2` — the same case finds it by those two
  numbers (`from === 0 && s.to === 2`) and the next one sets `value = 1.5` and reads it back.
- The editor stays a `Rectangle` **child of the panel**, not a QML `Popup`: `verifyAudit.walk()` only
  descends `data`/`contentItem`, so a Popup's fields would be invisible to the migration cases
  358-359. The mockup's popover anatomy is reproduced inside the inline card instead.

Added: `holdIndex`, `retriggerIndex`, `segmentHasFocus(seg)`, `clipFactor(i, count)`.

`swatches` keeps six values (was eight): the two dropped ones (`#c084fc` violet-pink, `#ff8a3d`
orange) are still reachable through the hex field. Six 18 px swatches + the hex field + `Default` fit
one unwrapped row at the narrowest editor width (~300 px); eight did not.

### `SoundboardPreview.qml` — unchanged

Same properties (`verifying`, `verifyDir`, `verifyStep`, `lastEvent`, `verifyResults`,
`editorWasOpen`, `stopAllClean`), same functions (`defaultVerifyDir`, `argAfter`, `initDemo`,
`capture`, `runVerification`, `verifyTick`, `finishVerification`), same five capture names
(`01-grid.png` … `05-stopped.png`), same JSON keys and same `Qt.quit()` path. The harness is not in
`ui-qt/CMakeLists.txt` and stays out.

---

## 2. What changed

### Pads — three legible states, kit encoding

The shipped pad encoded state in the **fill** (`padColor * 0.55` brightened 25 %) and put a 2 px
`Theme.ok` border plus an infinite three-bar ripple on top. The mockup encodes it in a **ring, a dot,
a waveform and a key colour**, and the kit says a pad's identity colour must not be readable as a
state. So:

| | shipped | now |
|---|---|---|
| idle | surface/(custom colour) fill, hairline border | `Theme.surface` + 8 % identity wash, 1 px `lineSoft` ring, 6 px `faint` dot at 60 %, waveform `faint` at 55 %, key `faint` |
| playing | fill +25 %, 2 px `ok` border, animated bars | 1 px `Theme.ok` ring, `ok` dot at 100 %, `ok` waveform, `ok` key, 2 px `ok` activity line (38 % of the width, bottom-left) |
| held | not distinguished | 1 px `Theme.warn` ring, `warn` dot, `warn` waveform, `warn` key, `HELD` at the top right |

Precedence is explicit and one-way: `gate` (momentary + `held`) wins over `sounding` (`playing`
without a gate). A latch/toggle pad held down stays green; only a momentary gate is amber, which is
the mockup's "amber = held" and keeps a green ring meaning "this pad is sounding".

- **Text is no longer `inkOn(fillColor)`.** The fill is always a dark surface, so the name is
  `Theme.text` (11 px DemiBold) and the key is the state colour at 9 px mono — legible in all three
  shells regardless of the pad's colour.
- **Selection and keyboard focus are 2 px rings drawn outside the cell** (`anchors.margins: -2`), so
  neither changes layout. The shipped 1.5 px border (the A11Y-AUDIT's headline table notes
  `SoundboardPad` was the only control with a visible focus indicator) is gone; the focus ring uses
  `activeFocus`, not `visualFocus`, because the pad is a plain `Rectangle` and `visualFocus` is a
  `Control`-only property — the ring therefore also follows a click, exactly as the shipped pad's
  border did. Flag for review if keyboard-only is required: it would need the pad to become a
  `Control` (a bigger change than this lane).
- **No animation while a pad sounds.** The three-bar ripple was an infinite `SequentialAnimation`
  running for the whole playback, i.e. per-frame work during every sound; it is replaced by a static
  lit waveform. What remains is the kit's event motion only: 90 ms colour, 70 ms press scale (both
  `Theme.reduceMotion`-aware). This is a GPU-budget improvement, not a cost.
- **Geometry:** the panel's published cell is 96-150 × 44-64 px, so the mockup's square pad is
  compressed into: dot row (only ≥ 56 px tall), waveform band (fills the remaining height, one bar
  per ~7 px, 6-26 bars), name line (16 px), hotkey line (13 px, only ≥ 46 px tall). The 44 px clamp
  was captured and checked: no clipping, no overlap, the hotkey/dot facts fall back to the tooltip.
- Right-click → `contextRequested(sceneX, sceneY)` and double-click → `editRequested` unchanged.

### Panel — dock row, grid, master row

- The in-panel `SOUNDBOARD` eyebrow + title is gone. KDDW already names the dock and the wave-3
  convention is one 28 px action row (`UI-REFRESH §9.3`: "36 px: 28 px rail + 8 px body inset, one
  title"). The row is: state chip (`3 playing` in `ok` on a 20 % ok wash, or `idle`), the master
  meter well, the `—` level readout, then `+` and the edit-mode toggle as 24 px icon-only
  `FerrousButton`s (MDL2 add/edit glyphs, `Accessible.name` on both).
- **Master meter:** the well, the scale (three zones at 22 %, `ok`/`warn`/`live`) and the −18/−6 dB
  hairlines are painted once, as the kit's meter rule asks; **nothing is lit and the readout is
  `—`**. There is no level source in this panel, so no dBFS is invented (README: "A number is never
  invented"). When the audio backend publishes a board level, bind the lit part to it.
- **Master row** (bottom): `Stop all` (compact, disabled when nothing plays), `N pads`, and the
  context hint (`Click to play · right-click to edit`, `Edit mode · …`, or `Space plays the selected
  pad · …` when a pad is selected). The mockup's `Master` fader is deliberately absent — see §4.
- **Grid, scroll and editor host are the shipped ones:** same `Flickable`, same `Grid` +
  `Repeater` (needed by `padItem()`), same `contentColumn` containing the grid, the empty state and
  the editor, same `openEditor()` scroll-to-editor behaviour. Empty state is now the shared
  `FerrousEmptyState` (MDL2 audio glyph, `No pads yet`, `Add pad` → `addPad()`).
- The right-click `Menu` keeps Edit pad / Preview / Remove pad and gets the kit's popup surface
  (`popupFill`, `radiusSm`, 1 px `border`). The emoji glyphs (`✏ ▶ 🗑`) are gone; the labels are words,
  because `MenuItem` cannot use the icon font.
- Panel root gained `Accessible.role: Accessible.Grouping` / `Accessible.name: "Soundboard"`; the
  root still takes `focus: true` because local chord matching lives on it (see §4, item 7).

### Pad editor — the popover's anatomy, inline

`Edit pad` + the pad name + Test (`▶`, MDL2 play) + close (`✕`); a 40 px clip strip with the
placeholder waveform and a 10 px caption that says what it is; `LABEL` / `SOUND` (+ Browse) /
`HOTKEY` (+ clear) / `SLOT` as 9 px tracked-mono field labels over `FerrousField`/`FerrousCombo`,
two columns at ≥ 380 px and one column below; `HOLD` as a `FerrousSegmented`
(`Momentary | Latch | Toggle`) and `WHEN PRESSED AGAIN` as the mockup's three words
(`Restart | Overlay | Stop`, disabled for momentary); `VOLUME` slider + dB; `COLOUR` with the six
swatches (chosen one ringed in `accent`), hex field and `Default`; footer with `Clear pad`
(two-step confirm, `danger` when armed) separated from `Revert` and `Save` (`accent`).

`Revert`/`Save` keep the shipped `revertCurrent()`/`applyCurrent()`; the patch object is unchanged
(including `soundSlot` from the combo, `volume` rounded to 2 dp and `color: ""` = theme default).

The clip strip has **no trim handles and no timecodes**: the pad model has no offset, duration or
peak data, and a draggable handle that cannot change playback would be a dead control.

---

## 3. The waveform is a documented placeholder (not data)

The pad model (`normalizePad`, `soundboardStore` JSON) carries `soundName` — a string — and nothing
else: no samples, no peaks, no duration. There is no audio backend yet (`SOUNDBOARD.md`, `README.md`:
"Soundboard dock (stub audio)"). So both waveforms are generated shapes:

```js
// FNV-1a over "padId|soundName" (panel) or soundName (editor), then an LCG per bar:
x      = lcg(seed + i * 2654435761)
noise  = (x % 1000) / 1000
env    = sin(((i + 0.5) / count) * PI)
factor = 0.22 + noise * 0.38 + env * 0.34      // pad:  0.22 .. 0.94
factor = 0.10 + noise * 0.62 + env * 0.28      // clip: 0.10 .. 1.00
```

- Deterministic: the same pad always draws the same profile; two pads with different ids do not
  collide by accident.
- Not a spectrum and not a file's peaks. The envelope taper is there so it reads as audio rather than
  as noise, and the code comments say exactly that.
- Never animated, never tied to `playing` beyond colour — no idle work.
- The editor states it in the UI: *"The waveform is a placeholder — the sound has not been analysed."*
  plus a tooltip. The pad does not explain itself (no room); the comment and this note do.
- **To make it real:** the backend must publish per-sound peaks (e.g. a downsampled min/max array on
  the pad model) and the two `barFactor`/`clipFactor` functions are the only call sites to replace.

The 38 % "progress" line on a playing pad is the mockup's own shape and is explicitly **a marker, not
a position** — the model has no duration, so it never grows.

---

## 4. Deliberate omissions (flag these in review)

1. **No master fader.** The mockup's master row has one, but the board has no master level property
   and `soundboardStore` persists pads only — a slider here would be unpersisted, unheard, and would
   duplicate the Mixer. The mockup's own rail says it: *"The board is channel 5 of the mixer, so its
   level is one fader."* The `−4.0 dB` readout is gone with it.
2. **The header meter is drawn but unlit** (`—`). No level source; see §2.
3. **The editor is a card under the grid, not a floating popover.** Verify cases 358-359 read the
   editor's controls through `verifyAudit.find(soundboardPanel, …)`, which cannot see a `Popup`'s
   content. The mockup's note ("a popover beside the grid, not a modal") is satisfied by the card;
   a real popover needs the audit to learn about popups first.
4. **No trim handles, no timecodes, no duration** in the clip strip — no data (see §3).
5. **No `HOLD` word or dot below 56 px cell height**, no hotkey line below 46 px: the panel's
   published `padMinHeight` is 44, and two 9 px facts plus a waveform do not fit. Both facts stay in
   the tooltip and the accessible description.
6. **Two colour swatches dropped** (violet-pink, orange) to keep one row at the narrow width; the hex
   field takes any value.
7. **`focus: true` stays on the panel root** even though A11Y-AUDIT §1.6 asks for it to be dropped:
   the panel's local chord matching (`Keys.onPressed` → `pressPad`, `keyHeldPadId`) is a documented
   behaviour and only works while the panel holds focus; the real hotkey path is the global bridge
   (the `onSoundboardPadRequested` handler in `Main.qml`), so this is the in-dock fallback. Dropping
   it should be a separate task that rehomes chord matching.
8. **No `FocusRevealer`** for the scrolling grid → editor: the component does not exist yet
   (A11Y-AUDIT §2.3); `openEditor()` still scrolls the editor into view the way it always did.
9. **The "sound name" line on a pad is gone.** At 44-64 px the pad carries name + key (mockup); the
   sound file stays in the tooltip and the editor. Nothing reads it from the pad.

---

## 5. Tokens, sizes, motion

- Colour: `panelFill`, `panel`, `surface`, `bg`, `lineSoft`, `border`, `text`, `muted`, `faint`,
  `ok`, `warn`, `live`, `accent`, `accentSoft`, `accentDim`, `popupFill`, `focusWidth`,
  `disabledOpacity`, `radius*`, `pill()`. The only non-token colours are computed alphas of those
  tokens (`ok`/`warn`/`live`/`faint`/`bg`/`text` at 0.20-0.65, the mockup's own alphas) and the six
  swatch hexes, which are pad colours (content, not chrome).
- Type: every `font.pixelSize` is a `Theme` integer — 9 (`fontMicro`) for the dot-row word, key,
  chip, level, field labels and facts; 10 (`fontMeta`) for the footer hint and the clip caption;
  11 (`fontTable`) for the pad name and the field/segment text. No fractional sizes (Qt 6.8.3 drops
  them silently).
- Sizes: pads 96-150 × 44-64 (published), waveform 6-26 bars, dot 6, activity line 2 px × 38 %,
  chip 18 (pill), meter 56 × 6, icon buttons 24 (`controlSm`), editor card padding 12 (`space4`),
  fields 24 (`controlSm`), swatches 18, clip strip 40. All integers.
- Radii: `radiusSm` (pads, editor card, popup), `radiusXs` (swatches, clip box), `pill()` (chip,
  meter), 2 px bars/handles. No new radii.
- Motion: none added. Removed the only looping animation in the component. Hover/press/focus behave
  like the rest of the kit (`hover` fill, `-8 %` brightness on press, 90 ms colour, 70 ms scale,
  `Theme.reduceMotion` → 0 ms).

---

## 6. Evidence impact when this is applied

- `01-grid.png` now shows all three states at once (green playing, amber gated, grey idle) because
  the harness sets state in one tick and captures in the next — `grabToImage` renders **after** the
  tick returns, so a capture in the same tick as a state change photographs the wrong frame (this is
  why the shipped harness's `02-pressed-pad.png` could show a half-faded ring). `02` is the momentary
  pad gated (amber + `HELD`), `03` the editor scrolled into view, `04` the applied patch, `05` idle.
- The `--verify` cases that touch the dock need no code change; their *captures* change:
  `35/35b-soundboard-dock`, `36-soundboard-pressed`, `37-soundboard-editor`,
  `39/39b-soundboard-restored`, `mig-03-padeditor-{graphite,glass,broadcast}`.
- Comments that now describe the old pixels (not part of this lane's output, worth a one-line edit
  with the apply): the comment above verify case 59 ("bright fill, green border, level bars" — a
  momentary pad now reads as an amber ring + `HELD`), and `SOUNDBOARD.md` §"Visual behaviour" (custom
  colour × 0.55 as the fill, `✎`/`■` header text buttons, `EDIT PAD` eyebrow).
  (`Main.qml` is being edited by another lane while this was written, so line numbers move; the
  citations above are by symbol and case number on purpose.)
- The two `--verify` performance/a11y runs should get cheaper, not costlier: the pads no longer run
  an infinite animation while playing, and the panel adds no `ShaderEffect`, `MultiEffect`,
  `grabToImage` or texture.

## 7. Applying this

1. Copy the four files over `ui-qt/SoundboardPanel.qml`, `ui-qt/SoundboardPad.qml`,
   `ui-qt/PadEditor.qml`, `ui-qt/SoundboardPreview.qml`. No `CMakeLists.txt`, `Main.qml`, C++ or
   import change — all four keep their existing imports (`QtQuick`, `QtQuick.Controls`,
   `QtQuick.Layouts`, `FerrousShell`; the pad has no `Layouts`, as before). Line endings are CRLF to
   match the tree.
2. Re-run the five soundboard verify blocks unchanged (cases 57-65), the migration block 357-360 and
   the restore block, then re-capture the shots listed above.
3. Worth a human pass: Gate a momentary pad and confirm amber, release and confirm it returns to
   idle; open the editor at a 340 px float (one-column fields) and at 700 px (two columns); check the
   chip and meter at a narrow width (`< 360 px` hides the meter, the chip and buttons stay).
