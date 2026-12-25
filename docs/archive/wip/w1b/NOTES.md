# Wave 1b — the shared controls, kit-drawn

**Status: authored, not applied, not built.** These four files are replacements for
`ui-qt/FerrousCheck.qml`, `ui-qt/FerrousSlider.qml`, `ui-qt/FerrousSegmented.qml` and
`ui-qt/FerrousArea.qml`. Nothing in the tree was modified to produce them, and no cmake /
cargo / `ferrous_qt.exe` / git command was run (per the lane instructions). A reviewer copies
them over and runs the verification listed at the end.

**Scope.** Drawing and interaction states only. The base type of every component is unchanged, so
every inherited property, signal, method and attached group is untouched by construction; what
this document tracks is what each file adds, what a panel binds to, and what visibly moved.

**Evidence used.** `docs/mockups/README.md` (palette, 9 px floor, radius 2/3/6/8/12/14/999, the
state and ballistics rules), `docs/mockups/ui-kit.html` (tally key, number field, focus, the
state list), `docs/mockups/ui-controls-settings.html` (`.seg2` well + lifted tile, the field
surface), `docs/mockups/ui-switches.html` (an output is armed with a tally key, a preference may
be a checkbox), `docs/mockups/ui-firstrun.html` (`.chk`, the kit's 13 px checkbox key),
`docs/mockups/ui-mixer-obs.html` / `ui-mixer-vertical.html` (the fader well and cap),
`ui-qt/Theme.qml` (tokens), `docs/archive/UI-REFRESH.md` §3.6 (the shipped state table), and a grep of
every call site in `ui-qt/`.

**Radii.** `Theme.radiusBadge` (the "chips, swatches and tiles" rung) and
`Theme.radiusControl` (controls) are tokens and follow the theme. The one literal is `2` — the
kit's "bars and handles" rung — because `Theme.qml` has no 2 px radius and `radiusBadge`
(4/6/3) turns a 4 px track into a pill. No other radius value appears in these files.

**Type.** `Theme.fontBody`, `Theme.fontMicro` (the only 9 px token) and the existing
`Theme.iconFont` glyphs only; no literal `font.pixelSize`.

---

## Cross-cutting state model

The kit's state list is implemented in all four files the same way, so a reviewer can compare
them side by side:

| State | How it is drawn | Where it differs from 1.1.x |
|---|---|---|
| rest | well / surface token, 1 px `border` | — |
| hover | base +4.5 % white (`Theme.lerp(base, Qt.rgba(1,1,1,1), 0.045)`), 1 px `hoverBorder`, label to `text` | 1.1.x used `Theme.hover` (8 % white) |
| pressed | fill −8 % brightness (`Qt.darker(fill, 1.08)`); the check key and nothing else also moves 1 px down | 1.1.x used `Theme.pressed` (14 % white) and never moved |
| focus | 2 px `accent` ring, keyboard only, 2 px offset where there is room | 1.1.x used a 2 px `text` ring, flush, and the area drew it on mouse focus too |
| invalid | 2 px `warn` ring / border | same as the field recipe; the check went 1 px → 2 px |
| disabled | parent at `Theme.disabledOpacity` (40 %), hover inert | unchanged |

Two deviations from `docs/archive/UI-REFRESH.md` §3.6 are deliberate and are the two things to argue
about before merge:

1. **Hover is 4.5 %, not `Theme.hoverSurface` (8 %).** The kit states one hover step and the
   wave-1 job is to match it; `Theme.hover` stays the token for the components that were not in
   this lane. If the owner prefers one alpha across the tree, either retune
   `Theme.hoverSurface` to 0.045 or revert the four `0.045` expressions — they are one line
   each and are marked in every file.
2. **The focus ring is `accent`, not `text`.** On the Broadcast theme `accent` *is* the tally
   red (`#ff3b30`) and the palette rule says red is on air and nothing else, so a red ring
   around a focused checkbox or segment says something it must not. Graphite and Glass are
   unambiguous. This needs an owner decision; the ring colour is one expression per file.

---

## FerrousCheck.qml

**Base type: `CheckBox`** (unchanged, so `checked`, `checkState`, `tristate`, `text`, `down`,
`pressed`, `hovered`, `visualFocus`, `activeFocus`, `enabled`, `spacing`, `font`, `padding`,
`indicator`, `contentItem`, `Accessible.*`, and the `toggled()`, `clicked()`,
`checkStateChanged()` signals all still answer).

| Preserved | Notes |
|---|---|
| `property bool invalid` | same name, type and default; still wins the border |
| `implicitHeight: Theme.controlSm` | unchanged (24); `FilterParamRow` passes the same value again |
| `spacing: Theme.space3` | `StatsPanel` overrides it with the same value |
| `font.family` / `font.pixelSize` | `Theme.uiFont` / `Theme.fontBody`; call sites override with `fontMeta` and `fontBody` |
| `hoverEnabled`, `opacity` | unchanged expressions |
| `indicator` | still a `Rectangle` that is the whole box; `contentItem` still pads by `indicator.width + spacing` |
| `id: control` | kept — `contentItem`, the indicator and both Behaviours bind to it |
| `contentItem` | byte-identical to 1.1.x (label colour, elide, vertical centring) |

**Nothing was added to the root.** There is deliberately no `fill` property: `VerifyAudit.kindOf`
classifies a check as `checked !== undefined && fill === undefined`, so adding one would silently
turn every checkbox into an "unknown" control in the `--verify` migration report.

**What changed**

- Box 18 px → **13 px**, the kit's `.chk` (`ui-firstrun.html`), `radiusXs` → `radiusBadge`. The
  label therefore starts 5 px further left in every row (`contentItem.leftPadding` is derived).
- Unchecked fill `transparent` → the well (`Theme.bg`), which is what makes the box read as an
  empty slot rather than a hole in the panel.
- Checked fill is still the accent with an `accentInk` tick, but the tick is 9 px
  (`Theme.fontMicro`) instead of 12 (`Theme.iconSm`), matching the kit's 9 px glyph in a 13 px box.
- `invalid` is a **2 px** warn border (was 1 px) so the state is legible at 13 px.
- Press darkens the fill 8 % and moves the key 1 px down; hover lifts the fill 4.5 %.
- The focus ring is 2 px `accent` at 2 px offset (was 2 px `text` at 2 px offset).
- The file is explicitly *not* a switch and does not grow a tally key: `docs/mockups/ui-switches.html`
  reserves the 34 × 30 key for arming an output, and every call site here is a preference
  (`Mute group`, `Enabled`, stat visibility, `Auto`, `Use collection default`, …).

**Call sites checked (grep):** `FilterParamRow:235`, `FirstRunDialog:455/487/541`,
`PropertiesPanel:486`, `ObsPropertyForm:432`, `SettingsDialog:1006/1166`, `StatsPanel:537`,
`TransitionEditor:254/503/559`, `SourceField:165/406`, `SettingsField:369/489/505`.
`SettingsDialog` uses `onClicked` (reads `checked` after the toggle) and `StatsPanel` uses
`Component.onCompleted: check.checked = …` — both keep working because the base type did not change.

## FerrousSlider.qml

**Base type: `Slider`** (unchanged: `from`, `to`, `value`, `valueAt()`, `stepSize`, `snapMode`,
`orientation`, `vertical`, `position`, `visualPosition`, `pressed`, `hovered`, `visualFocus`,
`increase()`, `decrease()`, `moved()` and every handler).

| Preserved | Notes |
|---|---|
| `property bool dimmed` | same name, type and default; still only greys the fill |
| `implicitWidth: vertical ? 26 : 120` | unchanged — `ChannelStrip` and `MixerPanel` set `Layout.preferredWidth: 26` against it |
| `implicitHeight: vertical ? 120 : 20` | unchanged — `ParamRow` (26), `TransformRow`, `Vst3Panel`, `SetupDialog` (24) override it |
| `hoverEnabled`, `opacity` | unchanged expressions |
| `id: control`, `background`, `handle` | both roles kept; the fill is still a child `Rectangle` of the background and the ring a child of the handle |

**The value model is untouched.** `from`/`to`/`value`/`stepSize`/`snapMode`/`orientation` are not
re-bound, `visualPosition` still drives the fill, the handle `x`/`y` expressions are the 1.1.x
ones character for character, and nothing animates the value or the position — the 20 ms fader
ramp and the 250 ms mute fade stay in `mixerbridge`, so the control remains ballistics-free.

**What changed**

- Track: `Theme.track` (a surface strip) → the well (`Theme.bg`); the vertical fader's track is
  6 px → 10 px, horizontal stays 4 px; radius 2 (a bar, per the kit) instead of `thickness / 2`.
- Fill radius 2; colour semantics unchanged (`accentDim`, full `accent` while dragged,
  `Theme.faint` when `dimmed`).
- Handle: the horizontal 12 px white circle is now a **10 × 14 cap** and the vertical key stays
  **20 × 10**; both use the same face (`Theme.hoverSurface`, the raised-surface token) and the
  same 1 px border, so the "two fader languages" `docs/archive/UI-REFRESH.md` C10 flagged are gone. Hover
  lifts the face 4.5 %; press fills it accent. The vertical cap gains an 8 × 1 grip line
  (`Theme.muted`, `accentInk` while pressed).
- Focus ring: 2 px `accent` (was `text`), still flush on the cap. Flush rather than the kit's 2 px
  offset on purpose: a 20 px key centred in a 26 px column has 3 px on each side, so an offset
  ring would be clipped by the mixer dock.
- The cap face is a flat token, not the kit's gradient: `docs/GPU-BUDGET.md` does not pay for a
  2 px ramp on a 20 px item.

**Call sites checked:** `ChannelStrip:145` (vertical, `dimmed: root.muted`, `from: -60`, `to: 6`),
`MixerPanel:267` (vertical, `dimmed: !enabled`), `ParamRow:52` (`onMoved`), `TransformRow:110`
(`stepSize`, `snapMode: Slider.SnapAlways`), `PadEditor:354` (`from: 0`, `to: 2`,
`stepSize: 0.01`), `SetupDialog:108` (`component FlatSlider`), `Vst3Panel:408` (`snapMode`,
`enabled: !readOnly`, `onMoved`).

## FerrousSegmented.qml

**Base type: `Rectangle`.**

| Preserved | Notes |
|---|---|
| `property var model` | same shape (`[{ label, width, accessibleName }]`) |
| `property int currentIndex` | same default `-1` |
| `property int segmentHeight` | same default `Theme.controlSm`; `Toolbar:230/252`, `FiltersPanel:113` pass 24 |
| `signal activated(int index)` | same name and arity; `onActivated: function (index)` call sites untouched |
| `function buttonAt(index)` | kept verbatim — `Toolbar.themeButtons()` and `themeButtonRingWidth()` depend on it |
| `implicitHeight: segmentHeight + Theme.borderWidth * 2` | unchanged |
| `id: root`, `id: row`, `id: segmentRepeater` | all kept |
| the segments | still `FerrousButton` delegates with `selected`, `PageTab` role, `Accessible.selected`, `onClicked: root.activated(index)` |

**What changed**

- The container is the kit's well (`Theme.bg`, `radiusControl`, 1 px `border`) instead of a
  `surface` panel, and the current segment is a raised `surface` tile instead of an `accentSoft`
  wash. That is the `.seg2` decision from `ui-controls-settings.html` and closes the C04 defect
  ("selected and unselected differ only by border colour + 20 % fill").
- The 2 px well is one inset around the run, not a gutter between segments, so the group still
  reads as one control. Consequences: the control is **4 px wider** (`implicitWidth` gained
  `2 × (borderWidth + space1)`) and the tiles are `segmentHeight - 4` tall (20 px for the usual
  24). Height of the control itself is unchanged at 26.
- The old per-index corner dance (`index === 0 ? radiusSm : …`) is gone: every tile uses
  `radiusBadge`, which is what the kit's `.seg2` does. `FerrousButton.radius` is no longer set
  on the delegates (nothing reads it any more).
- Focus: 2 px `accent` border on the tile (was 2 px `text`). Because the run is joined there is
  no outside 2 px offset — the ring is drawn on the tile's own edge, inside the well.
  `background.border.width` still reports `Theme.focusWidth` only while the segment has
  keyboard focus, which is what `Main.qml:4870/4892/4912` and `6242` log.
- Hover on an unselected segment is the 4.5 % lift plus the label going `muted` → `text` (the
  label change is FerrousButton's, unchanged); press darkens the tile 8 %.

**Call sites checked:** `Toolbar:230` (3 theme segments, 72/92/78 px),
`Toolbar:252` (3 glass-level segments, 24 px each), `FiltersPanel:113` (Video/Audio, 64 px each).

## FerrousArea.qml

**Base type: `TextArea`** (unchanged: `text`, `placeholderText`, `readOnly`, `wrapMode`, `color`,
`font`, `selectByMouse`, `inputMethodHints`, `activeFocus`, `focusReason`, and the
`textChanged` / `activeFocusChanged` handlers).

| Preserved | Notes |
|---|---|
| `property bool invalid` | same name, type and default; still wins the border |
| `property color fill` | same name, type and default (`Theme.surface`); `Theme.panelFill` at call sites |
| `property bool bare` | same name, type and default; `visible: !bare` on the background |
| paddings | `space3` / `space3` / `space2` / `space2`, unchanged |
| `id: control`, `id: hover` | kept; `HoverHandler` still the hover source |
| `Accessible.name: placeholderText` | unchanged |

**What changed.** One thing: the focus ring is keyboard-only. It was
`activeFocus ? accent : …`, which also fired on a click; it is now `activeFocus` **and** the last
focus reason was not `MouseFocusReason`/`WheelFocusReason`/`PopupFocusReason`. A field's ring is
its border (`FerrousField` / `FerrousCombo` do the same), so there is no outside offset to add —
the 2 px accent ring the kit asks for was already the shape here; only *when* it appears moved.
The expression is written as "anything but a pointer" so that a Qt build which never populates
`focusReason` falls back to the 1.1.x behaviour instead of losing the ring for keyboard users.

Hover still changes only the border (`hoverBorder`), never the fill: a field that lights up under
the pointer reads as a button. Invalid is still a 2 px `warn` border and outranks focus.

**`VerifyAudit` constraints respected:** `kindOf` needs `dimmed` for slider, `invalid && bare &&
wrapMode` for area and `checked && fill === undefined` for check — all still true, and no
component gained a colliding property.

**Call sites checked:** `DiagnosticsDialog:453` (`bare`), `ObsPropertyForm:503` (`fill`,
`readOnly`, `wrapMode`), `SettingsField:664` (mono font, 54 px), `SourceEditor:547`
(`readOnly`, `color`), `SourceField:265/491` (`onTextChanged`).

---

## Deliberate non-changes

- **No tally key** was introduced here. An armed output is a distinct component (34 × 30 / 26 × 24);
  folding it into `FerrousCheck` would make a checkbox that lies about what it is doing. It is
  still listed as a wave-1 kit part that does not exist yet.
- **No new imports.** Both imports (`QtQuick`, `QtQuick.Controls`) are the ones each file already
  had; nothing beyond Qt 6.8 is used (`TextArea.focusReason` and `Theme.*` are both shipped).
- **No gradients, no ambient animation.** Only the existing 90 ms colour Behaviours
  (`Theme.animMs`, which is 0 when Windows reduces motion).
- **The area keeps the stock text-selection colours.** The kit's 32 % accent wash belongs to all
  text surfaces at once (`FerrousField`, `FerrousCombo`), so it is a wave-1 follow-up, not a
  single-component change.

## How to verify after applying

1. `cargo fmt`/clippy are irrelevant here; the Qt build and the verify suite are the gate.
2. Full suite: `ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify`.
   The cases that touch these files are the toolbar-focus trio (217/221/225 and 6241), which log
   `visualFocus` and `ring px` from `buttonAt(i).background.border.width`, plus the migration
   report cases that count checks/sliders/areas.
3. Look for new QML warnings in the run log: `background`/`indicator`/`handle` geometry and
   binding loops are the only structural risks in these files.
4. Screenshot each theme (Graphite / Studio Glass / Broadcast) for: a checked and an unchecked
   checkbox row, a focused vertical fader, a focused theme segment, and an invalid area — the
   four states that changed colour rather than geometry.
