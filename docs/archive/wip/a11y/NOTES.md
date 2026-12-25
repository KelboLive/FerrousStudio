# Round 2 (a11y/pass, 2026-12-05) - read this first

`a11y.diff` below was never applied and no longer applies to the tip (the component migration and scene
groups moved every file it touched). Its contents landed, re-cut, as commits `f2b16d0` (names, status
announcements) and `707fc32` (contrast) on `a11y/pass`; treat `a11y.diff` as superseded. The rows it left
open are closed in the same branch (`6703854` reorder keys + Ctrl+L, `dd8a378` text scaling, `74a23a5` focus,
`d890e87` timer gating); the status of every row of `docs/archive/A11Y-GAPS.md` is at the end of that file.

## `main-qml.patch` - the `Main.qml` hunks (not applied; `Main.qml` is another lane's file)

`git apply --ignore-whitespace docs/wip/a11y/main-qml.patch` (checked against 690c01d). What it changes:

1. **Window floor** (`windowGeometry()`, `windowBox`): the default size and the floor are computed from the work
   area and the Windows text size and are held 16 px inside the work area. 911x512 (1366x768 at 150 %) gives
   895x496 instead of the old 520 px height; every screen that fit the old numbers gets the same numbers
   (1920x1040 -> 1440x860, floor 1100x700). Case 347's restore uses the same box.
2. **fps timer**: runs for verify/bench runs, or while an engine is up and the window is active; stops and
   zeroes the readout otherwise.
3. **`id: statusBar`** on the StatusBar instance (the new cases measure it).
4. **Cases 416-437** (22): scene and source Ctrl+Up/Down/Ctrl+L through `a11yProbe.sendKey`, pad-grid roving focus
   and one-Tab-stop, the text-size ramp at 100/125/150/200 % with the window geometry and the status bar, and the
   new contrast tokens in all three themes (pad ink 108 pairs, edges, chat text >= 14.5:1).
5. **The run's single exit** (`finishVerify("end")`) moves from case 415 to 437. If a lane has appended cases after
   415 since, re-point it to the last one.

For text scaling beyond these cases: `FERROUS_TEXT_SCALE=150 ferrous_qt.exe --verify-sizes` (and 125, 200) runs
the size gate at that Windows text size.

---

# a11y lane — contrast, names and status announcements

Cheap, high-value rows from `docs/archive/A11Y-GAPS.md` §1 and §3, fixed as a unified diff
(`a11y.diff`) against the tree as it stands on `ui/modern-shell`. Every hunk is
additive to behaviour: no layout moves, no state machine changes, no new
dependency, no colour invented outside `Theme.qml` (three derived tokens and two
helpers were added there, all built from existing palette tokens).

| `A11Y-GAPS.md` row | state |
|---|---|
| §3 `SoundboardPad.qml:52`, `:139` active pad label 2.97–3.79 | **fixed** |
| §3 `SoundboardPad.qml:60`, `:151` second line 2.88–4.81 | **fixed** |
| §3 `FerrousField.qml:46`, `:53` resting field boundary 1.11 / 1.31 | **fixed** |
| §3 `FerrousButton.qml:115` selected edge 2.30 / 2.18 / 1.76 | **fixed** |
| §1 `SourceRow.qml:144`, `:199` group chevron + eye unnamed | **fixed** |
| §1 `PadEditor.qml:354` volume slider unnamed | **fixed** |
| §1 `PadEditor.qml:269`, `:332` combos unnamed | **fixed** |
| §1 `FilterParamRow.qml:290` R/G/B name is `""` | **fixed** |
| §1 `StatusBar.qml:62` nothing announced | **fixed** |
| §3 `SourceRow.qml:324` group count 3.64 on hover | open — see §5 |
| §4 text scaling (`main.cpp:182`) | open — needs a design decision, §6 |

**Ratios fixed: 52 measured pairs** — 11 pad labels, 32 pad second lines,
6 field boundaries (3 rest + 3 hover), 3 selection edges.

## How the numbers were taken

* WCAG 2.1 relative luminance and the ratio formula from `Theme.qml:267-281`;
  translucent colours are flattened with `Theme.composite()` over the surface
  they are actually painted on, which is the convention the audit used.
* Every "after" value was re-measured by instantiating the **edited** QML under
  `D:\Qt\6.8.3\msvc2022_64\bin\qml.exe` (offscreen) and calling the shipped
  `Theme.contrastRatio` — not by re-deriving it on paper. The harness is a
  throwaway module in `%TEMP%\opencode\a11y\mod\` (Theme + the edited files); it
  is not part of this diff. Nothing else was run: no cmake, cargo,
  `ferrous_qt.exe` or git.
* 4.5:1 is the text bar (1.4.3), 3:1 the non-text bar (1.4.11).

## 1. Contrast

### 1.1 The active pad label — `SoundboardPad.qml:52` fill, `:59` ink, label at `:139`

The fill is the pad colour at 55 % lightened another 25 % when the pad plays
(`:52`). The ink came from `Theme.inkOn()`, which only thresholds perceived
luminance at 150, so every mid-light pad stayed white on a fill it no longer
clears.

Fix: `Theme.legibleInk(bg)` (`Theme.qml:244`). It keeps `inkOn()`'s answer
wherever that answer already clears 4.5:1 and swaps to the other ink where it
does not. A swap is always above 4.58:1 by construction — the two contrast
curves cross at relative luminance 0.179 — so the helper is safe on any fill,
including a custom hex the user typed.

`SoundboardPad.qml:67-68`:

```qml
readonly property color ink: Theme.legibleInk(fillColor)
readonly property color subInk: Theme.subInkOn(ink, fillColor)
```

The fill ladder (rest / hover +10 % / pressed +14 % / active +25 %) is
unchanged, and the rest ink is unchanged for all eight swatches and the default
surface pad, because white already passed there:

| pad | active fill | before | after |
|---|---|---|---|
| teal `#5eead4` | `#67a097` | white **2.97** | black **7.07** |
| amber `#f2c04a` | `#a48f5e` | white **3.15** | black **6.66** |
| green `#46c97a` | `#5d9372` | white **3.59** | black **5.86** |
| orange `#ff8a3d` | `#a97959` | white **3.78** | black **5.55** |
| blue `#6aa7ff` | `#6b85a9` | white **3.79** | black **5.54** |
| purple `#c084fc` | `#8f76a8` | white **3.94** | black **5.33** |
| violet `#a78bfa` | `#8579a7` | white **3.97** | black **5.29** |
| red `#e5484d` | `#9e5d60` | white 4.99 | white 4.99 (kept) |
| no colour | `#53565c` | white 7.35 | white 7.35 (kept) |

Two hover/pressed states were failing for the same reason and are fixed by the
same rule, because a hovered teal pad at 3.87:1 is the same defect one state
earlier: teal hover 3.87 → **5.43**, teal pressed 3.60 → **5.83**, amber hover
4.21 → **4.99**, amber pressed 3.89 → **5.40**. Green pressed stays white at
4.52 (it already passed; `legibleInk` does not churn a passing fill). Visible
effect: the lightest two pads' ink flips to black while the pointer is over them
or while they play, which is the same "lit pad" reading the active state wanted.

### 1.2 The second line — `SoundboardPad.qml:60`, drawn at `:151`

The 9 px sound name was `ink` at 64 % alpha. Fix: `Theme.subInkOn(ink, bg)`
(`Theme.qml:258`) keeps the 64 % hierarchy where that clears 4.5:1 and goes to
full ink where it does not.

| pad | rest, 64 % ink | before | after |
|---|---|---|---|
| teal | 2.88 | fail | **4.64** (100 %) |
| amber | 3.14 | fail | **5.15** (100 %) |
| green | 3.55 | fail | **6.14** (100 %) |
| orange | 3.74 | fail | **6.62** (100 %) |
| blue | 3.86 | fail | **6.80** (100 %) |
| purple | 4.03 | fail | **7.19** (100 %) |
| violet | 4.10 | fail | **7.33** (100 %) |
| red | 4.81 | pass | 4.81 (64 %, kept) |
| no colour | 7.53 | pass | 7.53 (64 %, kept) |

Same walk over hover / pressed / active: before 2.40–4.05, after **4.52–7.40**.
(The audit lists violet 4.03 and purple 4.10; measured here it is violet 4.10 /
purple 4.03 — the two rows are transposed in the document, both failed anyway.)

### 1.3 The resting field boundary — `FerrousField.qml:52-53`

Before: the fill itself is only 1.11:1 from the panel (Graphite and Broadcast)
and 1.16 Glass, and the border that was supposed to identify the control is
`#242b36` — 1.31:1 on the panel (1.38 Glass, 1.35 Broadcast), 1.17:1 on the
fill. A resting text field read as a blank patch of panel.

Fix: a resting edge derived from the existing ramp, `Theme.qml:372-373`:

```qml
readonly property color fieldEdge: lerp(border, faint, 0.68)
readonly property color fieldEdgeHover: lerp(fieldEdge, muted, 0.5)
```

| | Graphite | Glass | Broadcast |
|---|---|---|---|
| `fieldEdge` on the fill | **3.03** | **3.58** | **3.21** |
| `fieldEdge` on the panel | **3.37** | **3.93** | **3.55** |
| hover edge on the fill (was 1.46 / 1.85 / 1.49) | **4.27** | **5.02** | **4.49** |

The hover notch is part of the fix, not scope creep: without it, hovering a
field would have dropped the boundary from 3.03 back to the old 1.46 — a hover
state dimmer than rest. The fill is untouched (it is the call site's choice:
`panel`, `panelFill` and `surface` are all in use; the edge clears 3:1 on all
three). The Glass token keeps the palette's translucency (alpha 0.734), so it
must be composited before it is measured — the numbers above are the composited
ones.

### 1.4 The selected button edge — `FerrousButton.qml:115` → `:116`

Before: `accentDim` (accent at 42 %) measured 2.32 Graphite / 2.23 Glass /
1.80 Broadcast on the panel (the audit lists 2.30 / 2.18 / 1.76 — same formula,
slightly different background assumption), so "selected" rested on the DemiBold
label alone. After: `Theme.selectedEdge` (`Theme.qml:390`), the same accent at
75 %:

| | Graphite | Glass | Broadcast |
|---|---|---|---|
| on the panel (was 2.32 / 2.23 / 1.80) | **4.76** | **4.41** | **3.36** |
| on a surface (buttons also sit in cards) | **4.44** | **4.00** | **3.12** |

It stays the accent hue on purpose: the selected *fill* already is accent
(`accentSoft`), so this is a stronger edge on an existing meaning, not the
"red ring means on air" problem `docs/archive/wip/focus/Decision.md` solved for the
focus ring. `accentDim` itself is unchanged, so the other uses of it
(segmented rails, dividers, `SourceRow`'s synthetic chip) are untouched.

## 2. Names

Names now sit on the click target, and the decorative glyph is out of the tree.

| element (before → after) | now exposes |
|---|---|
| `SourceRow.qml:144` chevron `MouseArea` → `:151-156` | `Button`, "Collapse Game Capture" / "Expand Game Capture"; `ignored` on non-group rows, whose slot is empty |
| `SourceRow.qml:195` name on the glyph `Text` → name on the `MouseArea` at `:199`/`:212` | the `Text` is `ignored`; the target is `Button` "Hide Game Capture" / "Show Mic" |
| `SourceRow.qml:175` lock `MouseArea` (`:187`) | role added: `Button` "Lock Mic" / "Unlock Game Capture" (it had a name, no role — announced as a generic element) |
| `SourceRow.qml:338` far-right lock glyph `Text` → `:342` | `ignored`: it duplicated the row's own ", locked", which stays |
| `PadEditor.qml:269` slot combo → `:276` | `ComboBox` "Sound slot" (Qt announces the value: "Sound slot, combo box, 12") |
| `PadEditor.qml:332` retrigger combo → `:340` | `ComboBox` "Pressed again" |
| `PadEditor.qml:354` volume slider → `:368-370` | `Slider` "Volume", description is the live dB (`0.0 dB`, `−∞ dB`), same shape as `TransformRow.qml:116-120` — Qt 6.8's Slider has no value interface for the reader |
| `FilterParamRow.qml:290/326/362` → `:300/337/374` | `TextField` "Red" / "Green" / "Blue"; before, `Accessible.name` inherited the empty placeholder and the reader said only "editing" |

## 3. Status announcements — `StatusBar.qml:21-65`

Qt Quick has no live region, but **Qt 6.8 does have `Accessible.announce()`** —
`QAccessibleAnnouncementEvent` (declared `Q_REVISION(6,8) Q_INVOKABLE` in
`qquickaccessibleattached_p.h:188`, present in the installed 6.8.3 headers and
resolvable from QML: the probe printed `Polite = 0, Assertive = 1`). That is the
real announcement path, so the status bar uses it instead of hoping a name change
is noticed.

* `statusLine` (`:32`) is the single string: "Engine ready" / "Engine starting" /
  "No engine", plus ", recording" while `controlsBridge.record.state === "running"`,
  plus ", last error: <text>".
* `Accessible.name: statusLine` (`:51`) — the bar answers "where am I" with the
  same words it speaks. The old name also carried a `preview N fps` clause that
  changed every second; that is gone from the bar (the product-line `Text` still
  exposes "Preview 60 frames per second"), so the bar is no longer a 1 Hz
  `NameChanged` source.
* Update path (`:53-65`), **no timer and no polling**: `Connections` on
  `engineBridge.statusChanged` and on `controlsBridge.record.changed` call
  `announceStatus()`, which compares against `lastAnnounced` and returns if the
  line did not change. The launch value is recorded silently in
  `Component.onCompleted`, so the first thing spoken is a change.

What a screen reader actually hears:

| client | what happens |
|---|---|
| NVDA 2023.1+ / Narrator (UIA) | the new line is spoken as a notification without focus moving: "Engine ready", "Engine ready, recording", "No engine", "Engine ready, last error: FFmpeg not found". A line with an error is sent `Assertive` (interrupts); everything else is `Polite` (queues behind the current utterance). |
| older NVDA, or a reader that ignores UIA notifications | nothing is spoken automatically. The bar is still readable on demand (object navigation / NVDA+End for the status bar), and every `Accessible.name` change pushes a `NameChanged` event (`qquickaccessibleattached_p.h:96-104`), so a reader that tracks the focused object picks the new text up. |
| no accessible client / no screen reader | `announce()` is a no-op; nothing else changes. |

The visible text is unchanged, and nothing is announced while the line is
unchanged, so a running clock or fps cannot flood the reader. Record state is in
the accessible line only — the visible record control is the toolbar chip.

## 4. Verification performed

* `qmllint` (6.8.3) over the eight edited files: no errors (the pre-existing
  `unqualified access` / `layout-positioning` warnings are unchanged).
* Instantiation probes under `qml.exe` (offscreen) against the edited files:
  * 9 pads × 4 states through the shipped `Theme.legibleInk` / `Theme.subInkOn`:
    worst label 4.52 (green pressed, unchanged), worst second line 4.52; every
    other pair 4.64–16.7.
  * the three edge tokens per theme, e.g.
    `Graphite fieldEdge #5f6a79 onSurface 3.03 onPanel 3.37 | fill/panel 1.11`,
    `Studio Glass fieldEdge #a18fbe@0.734 onSurface 3.58 onPanel 3.93`,
    `Broadcast fieldEdge #6c6c76 onSurface 3.21 onPanel 3.55`,
    `selectedEdge #c084fc@0.750 onPanel 4.41 onSurface 4.00`.
  * `SourceRow`: `MouseArea role 43 name 'Expand Game Capture'`, `'Hide Game Capture'`,
    `'Unlock Game Capture'`; the non-group chevron reports `ignored true`; the
    glyph Texts `ignored true`.
  * `PadEditor`/`FilterParamRow`: the field names print `Red / Green / Blue`.
  * `StatusBar` with stubbed bridges: launch name "Engine starting" recorded
    silently, then "Engine ready" → "Engine ready, recording" →
    "Engine ready, recording, last error: FFmpeg not found" → "Engine starting,
    …", and a `statusChanged` that left the line alone did not re-announce.

Not run (forbidden for this lane): the `--verify` suite and a real screen-reader
session, so the "what is heard" column above is Qt's documented event path plus
the probe, not an NVDA recording.

## 5. Not fixed, and why

* `A11Y-GAPS.md` §3 `SourceRow.qml:324` (group count 3.64 on hover) — the same
  class of fix, but it is a *hover* text pair in a file another lane is
  reworking (`docs/wip/w3a`), and it is not one of the rows this task names. The
  fix is already specified there (`muted` while hovered, as `SceneRow.qml:175`
  does); it should land with that lane rather than as a conflicting hunk here.
* §1 `Toolbar.qml:471` ("● Record" read as "black circle Record") and `:135`
  (chip word as a bare `Text`) — the w2 lane reworks `Toolbar.qml`
  (`docs/wip/w2/Toolbar.qml`, including the record chip), so these two belong in
  that file's own pass rather than as hunks against the version being replaced.
* §2 reorder (`ScenesPanel.qml:269`, `SourcesPanel.qml:300`), lock key
  (`SourceRow.qml:175`), roving pad focus (`SoundboardPad.qml:100`), Return in
  multi-line editors (`FerrousDialog.qml:63`) — all behaviour/key-map changes,
  each needs its own task and a verify case; deliberately out of a contrast and
  naming pass.
* §2 `Main.qml:874` dock maximise, §4 `SourceRow.qml:161` lock icon size — KDDW
  menu work and a cosmetic token, both low value next to the open blockers.
* §5 idle timers (`Main.qml:1035`, `SourcesPanel.qml:388`,
  `SourceEditor.qml:283`) — idle-budget work, not accessibility.

## 6. The one item left for a design decision

**Text scaling (`A11Y-GAPS.md` §4, `main.cpp:182` + `Theme.qml:49-56`).** The
type ramp is eight fixed integer pixel sizes and dozens of components consume
them as pixels; `main.cpp` pins the base at 12 px, so Windows "text size" 125 /
150 % enlarges nothing. This is not a patch: it is a decision about whether the
ramp becomes metric-derived (`Math.round(Theme.fontBody * scale)`), what happens
to the 9 px floor and to the fixed 24/28/30 px control heights that the layouts
assume, and whether the window floor (`Main.qml:43`) also follows the work area.
It needs the owner's call before code, and it should come with 125/150 % verify
cases.

## 7. Merge notes

* `docs/wip/focus/controls.diff` rewrites `FerrousField.qml`'s border block
  (removing the `activeFocus` branch and the 2 px focus border). Both patches
  touch the same three lines; the merged result should be

  ```qml
  border.color: control.invalid ? Theme.warn
                                 : hover.hovered ? Theme.fieldEdgeHover
                                                 : Theme.fieldEdge
  ```

  (focus is a ring in that lane, so only the hover/rest pair is left here).
  Their `FerrousButton.qml` hunk keeps `accentDim` in the selected branch, so
  the `selectedEdge` one-liner applies on top unchanged.
* No token value was edited: `accentSoft`, `accentDim`, `border`, `faint`,
  `muted`, `hoverBorder` and every palette are byte-identical. Added:
  `fieldEdge`, `fieldEdgeHover`, `selectedEdge`, `legibleInk()`, `subInkOn()`.
* `A11Y-GAPS.md` was left as-is (it is the audit of record); this file is the
  evidence for the rows above.
