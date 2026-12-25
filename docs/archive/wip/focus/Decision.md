# Focus ring — decision record

**Status:** resolves the conflict found by the control-reskin lane between `docs/mockups/ui-kit.html`
(2 px `accent`, 2 px offset) and the seven shipped `Ferrous*` components (2 px `text`, flush) — a
conflict that turns into a product-rule violation in the Broadcast theme, where `accent` *is* the
tally red.

**Deliverables:** `theme.diff` (tokens) and `controls.diff` (the seven-component sweep). Both were
generated from the working tree and verified to apply byte-exactly; every `-`/`+` pair is a real
edit, not a sketch.

**Scope:** `ui-qt/Theme.qml` and the seven components. Nothing else is edited; the companion changes
outside that set are listed in §8 with the exact lines, because the sweep makes some of them
mandatory.

---

## 1. The rule

Keyboard focus is a 2 px ring in `Theme.focusRing`, `Theme.focusOffset` (2 px) clear of the control's
own silhouette, drawn on an overlay that never participates in layout and appears only for
`visualFocus` — never for hover, a press, or a mouse click that moves focus; `focusRing` resolves to
`accent` in Graphite and Studio Glass and to `text` in Broadcast (and under high contrast), because
Broadcast's accent is the tally red and red means on air only, and where a control's seam is shared
(the segmented control) the same ring is drawn inside the segment, because an outboard ring there
would paint 2 px across the neighbouring segment.

## 2. Why the conflict is real (measured, not argued)

| Claim | Evidence |
|---|---|
| The kit asks for `accent` + offset | `ui-kit.html:92` `.ring{outline:2px solid var(--accent);outline-offset:2px}`, specimen label `ui-kit.html:303` "2 px · offset 2 · keyboard only", field specimen `:307`; `docs/mockups/README.md:43-45` "focus (2 px accent ring, 2 px offset, keyboard only)" |
| The shell draws `text`, flush | `FerrousButton.qml:106-111`, `FerrousField.qml:48-53`, `FerrousCombo.qml:70-75`, `FerrousArea.qml:37-42` replace their 1 px border with a 2 px `text`/`accent` border; `FerrousCheck.qml:50-58`, `FerrousSlider.qml:66-74` draw at `anchors.margins: -Theme.focusWidth`, which puts the ring in the 2 px *immediately* outside the shape — **zero** clearance, because an offset ring needs `-(focusOffset + focusWidth)`; `FerrousSegmented.qml:78-79` draws a flush `text` border |
| Broadcast's accent is the tally | `Theme.qml:177` accent `#ff3b30`; `Theme.qml:377-378` live/rec `#e5484d`. ΔE76 between them is **23.2**, hue 3° vs 358° — the accent ring and the tally are the same red to the eye |
| Red is reserved | `docs/mockups/README.md:33-34` "red `#ff4d6d` = on air and nothing else"; `docs/archive/UI-REFRESH.md:464` Broadcast "red means tally only" |

The accent ring fails twice, for two different reasons: in Broadcast it breaks a **product** rule
(a focused checkbox would read as live), and everywhere it breaks a **contrast** rule when it lands
on the control's own fill — accent on accent is 1.0:1 and accent on `accentSoft` is 4.77 / 4.20 /
13.31:1, while `accentInk` on an accent fill is the only legible combination (7.78 / 7.13 / 5.67:1,
which is why §3.6 carries the "on accent/danger fills" exception). A 2 px **offset** retires that
exception: an outboard ring never touches the fill.

## 3. Candidates

Contrast is WCAG 2.1 relative luminance against the theme's `surface` (and `panel` in parentheses);
"distinctness" is CIE ΔE76 from the live/tally colour `#e5484d` — ΔE 23 means "the same red family",
ΔE 80+ means "a different colour". Values measured from the real palette, not estimated.

| Candidate | Theme | Contrast vs surface (panel) | ΔE76 from live | Consistency with the kit | Verdict |
|---|---|---|---|---|---|
| `accent` | Graphite | 6.84 (7.61) | 99.5 | **matches** the specimen exactly | best |
| `accent` | Studio Glass | 5.98 (6.91) | 85.8 | **matches** the specimen exactly | best |
| `accent` | Broadcast | 4.68 (5.19) | **23.2** | matches the letter of the kit, breaks its colour meaning | **fails** |
| `accent2` | Graphite | 6.15 (6.84) | 88.7 | a second accent, not the specimen | loses |
| `accent2` | Studio Glass | 10.68 (12.34) | 113.0 | teal = "reporting state" per README | loses |
| `accent2` | Broadcast | 7.08 (7.85) | 37.5 (hue 24°) | orange, adjacent to tally and to `warn` | loses |
| `text` | Graphite | 14.25 (15.85) | 81.0 | contradicts the specimen, matches §3.6 as written | loses (wins in B) |
| `text` | Studio Glass | 13.68 (15.81) | 79.9 | same | loses (wins in B) |
| `text` | Broadcast | 16.61 (18.40) | 82.7 | same | **best** |
| `focusRing` | Graphite | 6.84 (7.61) | 99.5 | accent | **best** |
| `focusRing` | Studio Glass | 5.98 (6.91) | 85.8 | accent | **best** |
| `focusRing` | Broadcast | 16.61 (18.40) | 82.7 | `text`; documented deviation | **best** |

**Why each loser loses**

- **`accent`** — the only candidate that fails, and it fails on meaning rather than on legibility
  (4.68:1 is comfortably above the 3:1 that WCAG 1.4.11 asks of a focus indicator). ΔE76 23.2 from
  the tally is not "a red-ish ring", it is the tally: `#ff3b30` against `#e5484d`. In Graphite and
  Glass the same value is the right answer, which is why it survives in the chosen rule.
- **`accent2`** — it is a *second* accent, so it carries the theme's second meaning instead of a new
  one: teal is documented as "reporting state" (README:33), and in Broadcast it is `#ff8a3d`
  (hue 24°), 37.5 ΔE from the tally and one step from `warn` `#f2c04a`. It is neither distinct where
  accent fails nor consistent where accent works.
- **`text`** — passes every mechanical test (13.7–16.6:1, ΔE 80–83) and is what ships today, but it
  is also the colour of labels: on a hovered or selected row the ring becomes the loudest white on
  screen and competes with the text instead of reading as chrome, and it gives up the kit's accent
  identity in the two themes where accent is safe. It is exactly right *in Broadcast*, which is why
  the rule keeps it there.
- **A single computed colour** — any accent-derived value fails in Broadcast: blends of `#ff3b30`
  toward white measure ΔE76 11.5 (25 %), 20.0 (35 %) and 45.4 (60 %) from the tally, i.e. pink,
  salmon, still red. The only non-red computation is a neutral, and a neutral focus ring *is*
  `text`. So the honest answer to "compute one ring colour" is "there isn't one": the ring is
  conditional, and the condition is the theme's own palette.

## 4. The chosen rule, as code

`theme.diff`, both tokens in `Theme.qml`:

```qml
readonly property int focusOffset: 2
readonly property color focusRing: (style === Theme.Style.Broadcast || highContrast)
                                   ? text : accent
```

Resolved: Graphite `#6aa7ff`, Studio Glass `#c084fc`, Broadcast `#ffffff`, high contrast `#ffffff`.
`highContrast` takes `text` for the same reason as Broadcast — a 2 px ring is an aid, not a hue, and
the high-contrast accent is a lerp that no longer means "action".

It is a token rather than seven per-component conditionals so the theme decision lives in one file;
the components only say *where* the ring goes.

## 5. What "2 px offset" means in QML

CSS `outline-offset` has no QML equivalent, so the offset is geometry:

```qml
anchors.margins: -(Theme.focusOffset + Theme.focusWidth)   // outboard: ring at 2..4 px outside
radius: control.radius + Theme.focusOffset + Theme.focusWidth
```

A `Rectangle` draws its border inside its own bounds, so growing the rect by `offset + width` and
stroking 2 px puts the stroke in the 2 px band *outside* the control, 2 px clear of it. The shape's
existing `anchors.margins: -Theme.focusWidth` was the old, flush form — it occupied 0..2 px.

Two forms, one rule, chosen by geometry rather than taste:

- **Outboard** (button, field, combo, area; the box on a checkbox; the key on a slider) — the ring
  surrounds the control and sits on the container behind it, so it never lands on an accent/danger
  fill and never fights the control's own 1 px border.
- **Inboard** (the segmented control) — the segments are joined at 0 px seams; an outboard ring would
  paint its left and right strokes 2 px *inside* the neighbouring segment. `FerrousButton` therefore
  gained `focusRingInside`; the ring is drawn `+Theme.focusOffset` inside and the segment carries no
  border of its own. The ring over `accentSoft` (a selected segment) is the worst case and measures
  4.77 / 4.20 / 13.31:1 — still above 3:1.

**Never clipped.** QML clips only where an ancestor sets `clip: true`, so the audit is "does the
ring's paint rect stay inside the nearest clipping host?". The ring's rect is the control + 4 px per
side. Hosts checked: `SettingsDialog.qml:687` (body ScrollView), `FirstRunDialog.qml:185`,
`DiagnosticsDialog.qml:193/329`, `FiltersPanel.qml:314`, `ChannelStrip.qml:52`,
`ControlsPanel.qml:234`, `ScenesPanel.qml:230`, `SourcesPanel.qml:477`, `PropertiesPanel.qml:283` —
each pads its content (`Theme.space3`/`space4` at the call sites), so a 4 px overhang lands inside
the viewport rather than on the clip edge. Two accepted overhangs, both unclipped: the checkbox ring
is 26 px inside a 24 px control (1 px top and bottom) and the vertical fader ring is 28 px inside a
26 px well (1 px per side). If a future host pads by less than 4 px, the fix is padding at the host,
never a smaller ring.

The ring is a **child of the control**, not of `background`, so a call site that overrides the
background (the Settings rail does) cannot drop it. That choice is what makes §8's double-ring
cleanup mandatory rather than optional.

## 6. Keyboard only

`visualFocus` is the Qt property that is true only when focus arrived from the keyboard; `activeFocus`
is true for a mouse click too. Button, Segmented, Check and Slider already read `visualFocus`; Field,
Combo and Area read `activeFocus`, so today a click into a field draws a ring. The sweep changes those
three — **the only behavioural change in the diff**. Hover, press, selected and disabled branches are
untouched; `invalid` keeps its 2 px warn border and keeps priority (an invalid *and* focused field now
shows the warn border inside and the focus ring outside, two different geometries rather than one
border changing colour), and no animation was added.

## 7. Amendments this decision needs elsewhere (not applied here)

`docs/archive/UI-REFRESH.md`:

- §3.6 focus row: `**2 px text** (on accent/danger fills: accentInk)` → `**2 px focusRing**, 2 px
  clear (outboard ring: never on a fill, so the accentInk exception is retired)`.
- §3.4 token table: add `focusOffset | 2 | clearance between the ring and the control`.
- §4 C02 acceptance: `the focus ring is 2 px text` → `the focus ring is 2 px focusRing, 2 px clear`.
- §6.1 item 4: `focused row = 2 px text ring` → `focused row = 2 px focusRing`.
- §11.2 "Focus rings": same substitution; the evidence is the same three screenshots.

`docs/mockups/README.md` §State: keep the kit rule, add one clause — "accent, except where the theme
has given accent the tally meaning (Broadcast), where it is `text`". The kit page itself does not
change: the kit is the Graphite palette, and this is a theme rule.

## 8. Companion changes outside the seven (required)

| Where | Why it is required | Change |
|---|---|---|
| `ui-qt/Toolbar.qml:85-89` `themeButtonRingWidth()` | it returns `button.background.border.width`, which is now 0 — verify cases 340–342 would report a 0 px ring and fail | return `button.focusRingWidth` (added by `controls.diff`) |
| `ui-qt/SettingsDialog.qml:569-570` and `:619-620` | the rail overrides `background` and draws its own flush `text` border, so it would show **two** rings | delete the two `border.width/border.color` focus lines; the inherited ring draws it |
| `ui-qt/SceneRow.qml:49-50` | row focus still uses a flush `text` ring | rows are full-bleed inside a clipped `ListView`, so they take the inboard form: draw the ring 2 px inside the row edge in `Theme.focusRing` and drop the `Theme.text` |
| `ui-qt/SourceRow.qml:95-96` | same | same |
| `ui-qt/SettingsDragSpin.qml:94` | wraps a `bare` field and draws the ring itself | `field.activeFocus` → `field.visualFocus`, colour → `Theme.focusRing` |
| `ui-qt/DiagnosticsDialog.qml:450` | the notes area draws its own focus border | `activeFocus` → `visualFocus`, colour → `Theme.focusRing`, or drop it and use `FerrousArea` |
| `ui-qt/ChannelStrip.qml` M/S/MON keys (2 px gaps) | an outboard ring overlaps the neighbouring key by 2 px (no clip, but a 2 px stroke inside the next key) | if it reads badly, pass `focusRingInside: true` on those three buttons |

`FilterParamRow.qml:273/309/345` and `SourceRow.qml`'s mark bars are **not** focus (channel error
marks, drop hint) and stay as they are.

Known edge, not introduced here: an *editable* `FerrousCombo` whose inner editor holds focus may not
report `visualFocus` on the combo itself — the same limitation the old `activeFocus` test had, because
`activeFocus` is also false for the ComboBox in that case. If the verify walk finds it, the fix is
`visualFocus || contentItem.activeFocus`, not a new token.

## 9. Acceptance checks for the sweep

- `grep -c "Theme.focusRing" ui-qt/Ferrous*.qml` sums to 18 references; 0 raw `Theme.text` rings,
  0 `activeFocus ? Theme.accent`, 0 `anchors.margins: -Theme.focusWidth`.
- `grep -n "focusRingInside: true" ui-qt/*.qml` → exactly one call site (`FerrousSegmented`),
  because a joined group is the only place the offset cannot point outward.
- `--verify` cases 340–342 report `ring width 2` in all three themes once the Toolbar companion lands.
- Screenshot pair per theme: a focused, selected and focused+selected instance of the same control,
  to prove selection and focus are both visible (the failure the rail had before Phase 1).

## 10. Cost

Two tokens, seven files, no new dependency, no new render pass: a focus ring is one more stroked
quad inside an existing item and only while a control has keyboard focus, so the idle frame is
unchanged (`docs/GPU-BUDGET.md` is satisfied trivially — there is nothing to measure at rest, and the
focused frame adds one 2 px outline, not a pass).
