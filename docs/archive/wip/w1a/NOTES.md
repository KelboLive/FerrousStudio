# w1a — FerrousButton, FerrousField, FerrousCombo

**Status:** drop-in replacements for `ui-qt/FerrousButton.qml`, `ui-qt/FerrousField.qml`, `ui-qt/FerrousCombo.qml`.
Nothing is applied; these files are inert until the merge copies them over the three `ui-qt/` originals. They import
exactly what the originals import (`QtQuick`, `QtQuick.Controls`) and add no C++ property, no new effect module and no
new signal.

Sources: `docs/mockups/ui-kit.html` (Focus cell, Number field cell, Context menu cell), `docs/mockups/README.md`
(palette, 9 px floor, radius ladder, "State" rules), `docs/mockups/ui-controls-settings.html` (`.btn` 28/24 px, 0 11 px
padding, radius 6, `.ctl` 28 px), and the tokens in `ui-qt/Theme.qml`.

**Verified** (nothing is compiled into the app): `qmllint` 6.8.3 on all three files; a `qml.exe -platform offscreen`
harness that loads the three files against a copy of the current `ui-qt/Theme.qml`, instantiates every call-site
property combination found in the tree (including a `FerrousSegmented`-style `background` override, a
`SettingsDialog`-style `contentItem` override, `iconOnly`+`glyph`, `checkable`/`checked`, `enabled: false`, `bare`,
`echoMode: Password`, editable/placeholder combos and an open popup), forces focus with `Qt.TabFocusReason`,
`Qt.MouseFocusReason` and `Qt.OtherFocusReason` and grabs the result at 2–4×. No QML warnings, no binding loops, no
`undefined` colour assignments. Measured: focused plain
button draws the 2 px accent ring 2 px outside the plate; focused field/combo border width 2; invalid field border red;
disabled button at 40 %; `selected` fill `#336aa7ff` (accent at 0.20); `lift(surface, 0.045)` = `#232830`;
`shade(surface, 0.92)` = `#171c23`; field ring on Tab / dialog focus, none on `Qt.MouseFocusReason`.

Re-run it after the merge with `QT_QUICK_CONTROLS_STYLE=Basic` (the harness otherwise picks the Windows native style,
which refuses `background`/`contentItem` overrides): `D:\Qt\6.8.3\msvc2022_64\bin\qml.exe -platform offscreen
C:\Users\Administrator\AppData\Local\Temp\opencode\w1a-harness\main.qml` (and `states.qml`, `reasons.qml`). The harness
directory holds `Ferrous*.qml` + a *patched copy* of `Theme.qml` (see item 1 below) and is disposable.

---

## `FerrousButton.qml` (base: `Button`)

### Public surface preserved

| Member | Type | Notes |
|---|---|---|
| `accent` | `bool` | 60 call sites |
| `danger` | `bool` | 20 |
| `compact` | `bool` | 339 |
| `selected` | `bool` | 31 |
| `iconOnly` | `bool` | 16 |
| `glyph` | `string` | 16 |
| `radius` | `real` | 2 sites (`FerrousSegmented` passes `radiusSm` / `0`) |
| `text`, `checkable`, `checked`, `down`, `hovered`, `visualFocus`, `activeFocusOnTab`, `enabled`, `visible`, `opacity`, `width`/`height`/`implicitWidth`/`implicitHeight`, `leftPadding`/`rightPadding`, `font.*`, `implicitContentWidth`, `Layout.*`, `Accessible.*`, `ToolTip.*`, `onClicked` … | inherited `Button` | untouched; all 40 distinct members the tree sets on a `FerrousButton` still resolve |
| `contentItem` | `Text` | still the default, still replaceable (4 call sites replace it) |
| `background` | `Rectangle` | still the default, still replaceable (6 call sites replace it) |

Signals: none declared here (inherits `clicked`, `pressed`, `released`, `toggled`, `canceled`, …). No aliases.

`id`s preserved: `control` (root), `hover` (`HoverHandler`). Added: `focusRing`, `plate` (internal).

Additive members (unused by the tree, no name clash in `ui-qt/`): `readonly color restFill`, `function lift(c, t)`.

### Deliberately changed

1. **Focus ring moved out of `background`.** It is now a sibling `Rectangle` (`focusRing`): 2 px accent, a 2 px gap,
   radius = the control's radius, drawn *behind* the plate (`z: -1`) so only the offset ring is visible. It does not
   change geometry. `background.border.width` is therefore always `Theme.borderWidth` (1) — before, it was 2 while
   focused. The only reader of that value is `Toolbar.themeButtonRingWidth()`, which reads `FerrousSegmented`'s own
   `background` override, so it still reports 2 (checked at `ui-qt/Toolbar.qml:88`).
2. **Keyboard only.** `visualFocus`, not `activeFocus`: a mouse click focuses the button without drawing the ring.
3. **No second ring where the call site owns the plate.** `focusRing.visible` also requires
   `control.background === plate`, so `FerrousSegmented` and the `SettingsDialog` rail (which replace `background` and
   draw their own 2 px `visualFocus` ring) keep exactly one ring. If a future call site replaces `background` without a
   focus treatment it will get none — that is the trade for not drawing two rings.
4. **Hover is +4.5 % white** (kit) instead of `Theme.hover` (+8 % white). Applied to every fill, so accent and danger
   lift by the same amount as surface; `Qt.lighter(1.12)` is gone.
5. **Press is −8 % brightness** (`Theme.shade(restFill, 0.92)`) instead of `Theme.pressed` (+14 % white, which went
   *lighter*), plus a real **1 px translate down**. The translate is a `Translate` on the control, so nothing reflows;
   it is instant rather than the kit's 60 ms because a 1 px move eased over 60 ms reads as a wobble.
6. **Disabled dims once.** The fill and border no longer multiply their own 0.40 alpha on top of the item's
   `Theme.disabledOpacity` (that composed to 0.16); the item opacity is the only dim now, which is what "40 % opacity"
   means in the kit. A disabled button also draws no ring.
7. **Ring colour:** `Theme.text` on an accent/danger fill, `Theme.accent` on every other fill. The old colours
   (`accentInk` on fills, `Theme.text` on plain) assumed a ring drawn *inside* the fill; near-black is invisible on a
   dark panel once the ring sits outside it.
8. **Label** is still `Theme.muted` at rest and `Theme.text` on hover/press, and now also on keyboard focus (the ring
   is no longer the only focus cue).
9. **Kept on purpose:** implicit heights 30 (24 compact / icon-only), paddings `space4` / `space3`, font sizes
   `fontBody` / `fontTable`, `hoverEnabled: true` (call-site `parent.hovered` in `FerrousSegmented` and
   `SettingsDialog` depends on it), the `accentSoft` + `accentDim` `selected`/`checked` wash, the accent/danger solid
   fills with dark ink (the mockups' gradients are not painted; there is no gradient token and the AA decisions in the
   header were measured against the solid fills).

---

## `FerrousField.qml` (base: `TextField`)

### Public surface preserved

| Member | Type | Notes |
|---|---|---|
| `invalid` | `bool` | 4 sites (`FilterParamRow`, `PadEditor`) |
| `compact` | `bool` | 28 |
| `fill` | `color` | 32 |
| `bare` | `bool` | 8 |
| `text`, `placeholderText`, `echoMode`, `passwordCharacter`, `readOnly`, `validator`, `horizontalAlignment`, `padding`, `leftPadding`, `rightPadding`, `font.family`, `font.pixelSize`, `enabled`, `visible`, `width`, `implicitHeight`, `onAccepted`, `onEditingFinished`, `onTextChanged`, `onTextEdited`, `onActiveFocusChanged`, `Keys.*`, `Layout.*`, `Accessible.*`, `Component.onCompleted` | inherited `TextField` | untouched |

Signals: none declared. No aliases. `id`s preserved: `control`, `hover`. Additive: `readonly bool keyboardFocus`,
`function lift(c, t)`.

### Deliberately changed

1. **Focus is keyboard only.** `TextField` is a `TextInput`, not a `Control`: it has **no `visualFocus` property**
   (`qml.exe` 6.8.3 reports it `undefined`; `qmllint` says `Member "visualFocus" not found on type "TextField"`), so
   the ring is derived from `focusReason`: anything except `Qt.MouseFocusReason` and `Qt.ActiveWindowFocusReason` rings
   (Tab, Backtab, shortcut, a dialog's `forceActiveFocus()`), a click does not. Measured all four cases.
2. **The ring stays on the edge** (2 px accent border), it is not the button's offset ring: `ui-kit.html` draws a
   focused field as `border-color: accent` + a 2 px accent shadow with no offset, and the a11y run measures ring width
   on the background border. The soft 25 %-alpha accent shadow is *not* drawn (an extra blended node per field).
3. **Invalid is red** (`Theme.live`) instead of `Theme.warn` amber, per the kit's `.num.inv`. It still wins over focus.
   **This is the one change that needs a decision at merge — see "Before you copy this in" below.**
4. **Hover lifts the fill** by +4.5 % white as well as the `hoverBorder` lift.
5. `radius: Theme.radiusControl` → `Theme.radiusSm` (same value; `radiusControl` is the alias).
6. **No message slot.** The kit pairs `invalid` with a red message line and the line is drawn by the row that owns the
   label today (`SettingsField.localError`, `FilterParamRow.qml:390` `visible: root.marked; text: root.paramError`). A
   slot inside a `TextField` would either change `implicitHeight` (moving every measured form row) or paint outside its
   bounds over the next row, so it is left out rather than invented. If wave 2 wants it, it belongs in the row.
7. Everything else is byte-for-byte behaviour: 28/24 px, `selectByMouse`, `Theme.text` / `Theme.faint`,
   `Accessible.name: placeholderText`, `opacity: disabledOpacity`, `bare` still hides the plate.

---

## `FerrousCombo.qml` (base: `ComboBox`)

### Public surface preserved

| Member | Type | Notes |
|---|---|---|
| `invalid` | `bool` | |
| `compact` | `bool` | 28 |
| `fill` | `color` | 10 |
| `placeholder` | `bool` | 6 (faint text while `displayText` is a hint) |
| `model`, `currentIndex`, `textRole`, `valueRole`, `editable`, `editText`, `displayText`, `count`, `popup`, `delegateModel`, `highlightedIndex`, `selectTextByMouse`, `validator`, `inputMethodHints`, `enabled`, `visible`, `width`, `implicitWidth`, `objectName`, `onActivated`, `onAccepted`, `onActiveFocusChanged`, `Layout.*`, `Accessible.*`, `ToolTip.*`, `Component.onCompleted` | inherited `ComboBox` | untouched |

`displayText` is deliberately **not** bound here — 8 call sites bind it themselves. Signals: none declared. No
aliases. `id`s preserved: `control`, `hover`, `row` (delegate). Additive: `function lift(c, t)`.

### Deliberately changed

1. **Focus is keyboard only**: `activeFocus` → `visualFocus` (a `ComboBox` *is* a `Control`, so the real property is
   available here; the field has to derive it, see above — that asymmetry is deliberate).
2. **Invalid is red** (`Theme.live`), as the field.
3. **Hover was dead on disabled combos**: the `HoverHandler` now has `enabled: control.enabled` (the field already had
   it), and hover lifts the fill +4.5 % white and uses `hoverBorder` while open (`down`) as well.
4. **Open/pressed** uses `Theme.shade(fill, 0.92)` (kit: −8 % brightness) instead of `Theme.pressed` (+14 % white).
5. **Popup/tokens:** popup radius `radiusControl` → `radiusSm` (same value); delegate rows `radiusXs` (4 in Graphite,
   off the kit's 2/3/6/8/12 ladder) → `radiusSm`; the highlighted row is `Theme.accentSoft` (the kit's context-menu
   hover) instead of `Theme.hover`; popup rows follow `compact` (24 px) instead of being 28 px in a 24 px combo.
6. **Kept:** the MDL2 chevron indicator, the `contentItem` `TextField` contract (always a `TextField`, read-only unless
   editable, `readOnly` while the popup is open — `accepted()`/`activated()`/`editText` unchanged), the faint
   `placeholder` colour, the 12 px font, `space3` padding, the 260 px popup ceiling, and **no popup shadow** (an extra
   blended pass; `docs/GPU-BUDGET.md`).

---

## Before you copy this in

1. **`ui-qt/Theme.qml` is broken in the tree right now.** A wave-1 token lane added the kit aliases at the bottom
   (`line`, `good`, `bad`, `panel`, `radiusMd`, `radiusLg`, `warn`) and `panel` is now declared twice
   (`ui-qt/Theme.qml:286` and `:389`) — `qml.exe` refuses to load it (`Duplicate property name`). These three files
   only need `surface`, `border`, `accent`, `accentDim`, `accentInk`, `accentSoft`, `rec`, `live`, `warn` (no longer
   used), `text`, `muted`, `faint`, `faint`-based `disabledText`, `hoverBorder`, `popupFill`, `radiusSm`,
   `radiusControl` (alias), `focusWidth`, `borderWidth`, `controlSm`/`controlMd`, `space1..5`, `fontBody`,
   `fontTable`, `animMs`, `disabledOpacity` — all of which exist both before and after that edit. Land the token lane
   (or drop its duplicate `panel`) before running the suite; my harness had to patch a *copy* of Theme.qml to load.
2. **Invalid red vs the amber family.** `FerrousField`/`FerrousCombo` now draw `Theme.live`; `FerrousArea`,
   `FerrousCheck` and `FilterParamRow`'s hand-rolled channel borders (`FilterParamRow.qml:274,310,346`), its label
   (`:139`) and its error line (`:392`) still use `Theme.warn`. Until those are switched in the same commit, one form
   shows a red field next to an amber one. Either apply the follow-ups (`FerrousArea:39`, `FerrousCheck:34`,
   `FilterParamRow:139/274/310/346/392`), or change `Theme.live` back to `Theme.warn` in these two files — the kit
   (`.num.inv` = red) and `docs/mockups/README.md` ("red = on air and nothing else") disagree, so this is the owner's
   call, not the lane's.
3. **Heights are unchanged** (button 30 / 24, field and combo 28 / 24). The mockups say 28 for a control and 26 in
   `ui-kit.html`; every panel row was measured against 30, so changing the default button height is a separate,
   app-wide diff. `Theme.controlMd` (28) is the token to use if that decision is taken.

## Riskiest assumptions a merge would have to check

- **The focus ring is no longer inside `background`.** It is a sibling that paints 4 px outside the control, so:
  (a) inside a `clip: true` ancestor (a ScrollView/Flickable) the outer edge is clipped; (b) at `spacing: 0` (the
  toolbar segmented control) it overdraws 4 px into the neighbour; (c) anything that reads
  `background.border.width` on a *plain* `FerrousButton` to detect focus now reads 1 — today only
  `Toolbar.themeButtonRingWidth()` does that, and only on `FerrousSegmented`'s overridden background, which is
  unaffected. The `--verify` a11y cases 217/221/225 log `visualFocus` and that ring width: they must still print
  `true` / `2`. Check the 101/103/105 screenshots for a *single* ring per focused segment.
- **`FerrousField.keyboardFocus` depends on `TextField.focusReason`** (a `TextInput` property, verified present and
  correct on 6.8.3 for Tab / mouse / programmatic focus, but not documented in the Qt Quick Controls manual). If a
  future Qt changes it, a focused field silently stops ringing — the field is the only one of the three that cannot use
  `visualFocus`. A `--verify` case that force-focuses a `FerrousField` with `Qt.TabFocusReason` and asserts
  `background.border.width === 2` would pin it; there is none today.
