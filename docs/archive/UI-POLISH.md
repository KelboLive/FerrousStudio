# UI polish: the classic shell's visual language

The binding style guide for the shipping egui shell (`app/`). Three sibling lanes polish the docks,
the mixer and the Settings dialog against *this* document; they may not edit `app/src/theme.rs`, so
every token they need is exported from there and named here.

Scope: shapes, spacing, type, colour and state. **No behaviour change, no layout model change, no new
features.** Every value below is a token in `app/src/theme.rs`; a literal hex colour or a bare number
in a call site is a bug, not a decision. Everything here is static geometry and text: no render pass,
no new texture, no timer.

Status: written 2026-12-08 (spine lane), implemented in the same change. `docs/archive/UI-REFRESH.md` is the
Qt shell's equivalent; `docs/archive/A11Y-GAPS.md` and `docs/archive/POLISH-LEDGER.md` remain the accessibility and
perf ledgers.

---

## 0. Token index

| Group | Tokens (all in `app/src/theme.rs`) |
|---|---|
| spacing | `SPACE_XS` 4, `SPACE_S` 8, `SPACE_M` 12, `SPACE_L` 16, `SPACE_XL` 24, `row_gap()` 6 |
| controls | `control_height()` 28, `control_height_compact()` 24, `icon_column()` 20 (and the const twins `CONTROL_HEIGHT`, `CONTROL_HEIGHT_COMPACT`, `ROW_GAP`) |
| component metrics | `LABEL_W` 168 (the form-label column), `line_height_micro()` 18 (a reserved micro line), `strip_key()` 20 (a mixer M/S/monitor key) |
| chrome size | `top_bar_height()` 46, `status_bar_height()` 30, `tab_height()` 34, `pad()` 12, `gap()` 8, `toast_width()` 420 |
| radius | `radius_control()` 6 (= `radius_sm()`), `radius_card()` 10 (= `radius()`), `radius_panel()` 14 |
| type | `TYPE_MICRO` 11, `TYPE_BODY` 12, `TYPE_TITLE` 13, `TYPE_DIALOG` 15 |
| state | `control_fill()`, `hover_fill()`, `pressed_fill()`, `selected_fill()`, `focus_ring()`, `disabled(c)`, `selection_rail(painter, rect, radius, color)`, `DISABLED_ALPHA`, `SELECTED_RAIL` |
| elevation | `shadow()` |

There is deliberately no `space(n)`: a numbered scale in Rust is harder to audit than five named
constants, and a call site that reads `theme::SPACE_M` states its intent. The palette fields
`radius`/`radius_sm`/`pad`/`tab` remain (the Settings style preview reads them) and a test pins them
to the scale, so they cannot drift.

## 1. Spacing scale

One scale, in points: **4, 8, 12, 16, 24**. Nothing between it and nothing outside it except the two
fixed control metrics below (a 6 pt row gap is the *rhythm* between stacked rows, not a padding).

| Token | Value | Use |
|---|---|---|
| `SPACE_XS` | 4 | gap inside a compound unit (dot ↔ label, label ↔ value) |
| `SPACE_S` | 8 | **inline gap** — between peer controls on one row |
| `SPACE_M` | 12 | **dock padding** — dock/card body, popup body, toast body, menu padding |
| `SPACE_L` | 16 | section gap between groups of a different kind; window edge inset |
| `SPACE_XL` | 24 | separation of major blocks (page header ↔ body) |
| `row_gap()` | 6 | gap between stacked rows inside one group |
| `control_height()` | 28 | every clickable row/button at normal density |
| `control_height_compact()` | 24 | the same row when the dock is short (`controls_compact`) |
| `icon_column()` | 20 | the left gutter an action's icon lives in; the label starts 8 pt after it |

Consequences: a dock's body is inset 12 on all four sides; rows inside it are 6 apart; a row of peer
controls is 8 apart; a button is 28 high (24 compact). The global `item_spacing` is exactly
`(8, 6)`, `button_padding` is `(12, 4)`, and window/menu margins are 12.

## 2. Radius scale

Three radii. Nothing else — no 4, 5, 7, 8, 11, 12, 16 on a control.

| Token | Value | Use |
|---|---|---|
| `radius_control()` (alias `radius_sm()`) | 6 | buttons, rows, chips, inputs, meter wells |
| `radius_card()` (alias `radius()`) | 10 | dock bodies, cards, tab bodies, floating tiles |
| `radius_panel()` | 14 | menus, popups, the command palette, toasts, dialogs |

The per-shell radii are retired: Graphite, Studio Glass and Broadcast share 6/10/14. A shell differs
in **colour** (and Broadcast in `uppercase_headers()`), not in geometry. The tab bar keeps the
control radius on its top corners.

## 3. Type ramp

Four sizes, **integers only**. A fractional size silently renders nothing on some backends (the Qt
shell was bitten by `font.pixelSize: 10.5`); egui tolerates fractions, so the shared language does
not use them.

| Token | Value | Family | Use |
|---|---|---|---|
| `TYPE_MICRO` | 11 | UI / Mono | units, ids, timestamps, captions, uppercase section labels, status-bar labels |
| `TYPE_BODY` | 12 | UI | body text, buttons, menu items, tab labels, status-bar values |
| `TYPE_TITLE` | 13 | Display | section titles, the app title, card titles |
| `TYPE_DIALOG` | 15 | Display | dialog and page titles, the Simple-mode big buttons |

One weight per context: a role is regular **or** semibold, never both at the same size next to each
other. Semibold (`font_display`) is for titles; body, buttons and micro text are regular. Action
button labels are `TYPE_BODY` in every tone: the primary action is larger by height and gradient,
not by type size, and a narrow button shrinks to `TYPE_MICRO` before it would clip.

`TextStyle` mapping in the global style: `Small` = 11 UI, `Body` = 12 UI, `Button` = 12 UI,
`Heading` = 15 Display, `Monospace` = 12 Mono, `caption`/`dock` = 11 UI, `display` = 26 Display (the
brand mark only). `theme::label()` is 11.

**Mono is a column face, not a value face.** At one size its cap and x-height are larger than the UI
face's, so it may only sit beside UI text where the digits line up in a column (mixer readouts, Stats
values) or stand alone. A flowing row — the status bar, a chip, a caption — uses the UI face for its
figures too, or states the size difference deliberately. Numbers that update are mono (`font_mono`), so columns do
not jitter.

## 4. States

Every interactive element uses the same four. These are functions, so a lane cannot invent a fifth:

| State | Token | Definition |
|---|---|---|
| **Hover** | `hover_fill()` | the control fill lifted 6 % toward white (on Glass, 7 % more white film). The hairline stays; no accent. |
| **Pressed** | `pressed_fill()` | 4 % of lift instead of 6 % — 2 % darker than hover. |
| **Focus** | `focus_ring()` | 2 px accent at 60 % alpha (3 px, opaque, in high contrast), always drawn while focused — never hover-only. |
| **Disabled** | `disabled(ink)`, `Visuals::disabled_alpha` | 40 % alpha and no hover/pressed response at all. |
| **Selected** | `selected_fill()` + `selection_rail()` | surface tinted 14 % toward the accent **and** a 2 px accent rail on the left edge. |

Selected is not "hovered and louder": it always carries the rail, so it survives a screenshot, a
colour-blind viewer and the Glass film. Accent stays reserved for focus, selection and the primary
action (the Start Streaming gradient) — hover and pressed are fill-only.

`Visuals.selection.stroke` stays **opaque** accent (2 px): egui also uses it as the text colour of a
selected row, and 60 % accent text would fall under AA. The translucent ring is `focus_ring()`.

## 5. Elevation and separators

One shadow for every floating surface (menus, popups, palette, toasts, dialogs): `shadow()` — 0/10
offset, 24 blur, black at 43 %. Docks get **no** shadow. The primary action's soft accent glow
(`widgets::action_button`, `Tone::Primary`) is part of its gradient treatment, not an elevation: it
exists only on the one element the language reserves colour for.

One separator per surface, never two:

| Surface | Separator |
|---|---|
| dock / card | fill + 1 px `line_soft()` hairline |
| popup / menu / toast / dialog | fill + the one shadow (**no** border; `window_stroke` is `Stroke::NONE`) |
| selected row/button | accent-tinted fill + 2 px left rail (no border) |

## 6. Chrome specifics

### 6.1 Menu bar

- Items share one padding (`SPACE_M` horizontally, 0 vertically inside the 28 pt row) and one hover
  fill; a menu is a peer of the next, not a link.
- A `ui.separator()` closes every group, and there is always one **before a destructive or quit
  item** (`Exit`, `Uninstall Virtual Camera`).
- Menu items are `TYPE_BODY`, text ink; no accent, no bold.

### 6.2 Top bar (46 px)

- Brand: a 26 px gradient tile (`radius_control`), the title (`TYPE_TITLE`, Display), the version
  chip (`TYPE_MICRO`, faint). The title, the version and the chip's border are **painted** on the
  row's baseline (`theme::baseline_in` + `Align2::LEFT_BOTTOM`, §6.4) rather than centred in their
  boxes, so the 13 pt title, the 11 pt version and the 12 pt menu labels share one line.
- The `Simple | Advanced` switch is one **segmented control**: a single rounded container
  (`radius_control`), two equal halves, one selected fill + rail, hover on the unselected half, the
  focus ring around the whole control. It is one widget with two hit areas, not two
  `selectable_label`s side by side. Each half keeps its own hover explanation.
- Status pills (`LIVE 00:42`, `REC 00:03:12`) use one chip shape: `radius_control`,
  `SPACE_S`/`SPACE_XS` padding, an 8 px dot, `TYPE_MICRO`.

### 6.3 Controls column

- **Primary action** — Start Streaming — keeps the accent gradient (`Tone::Primary`), the only
  decorative use of colour in the column.
- **Secondary actions** (Start Recording, Replay Buffer, Save Replay, Virtual Camera, Studio Mode)
  are one widget (`app::secondary_action`): `control_fill` + one hairline, `radius_control`,
  `control_height` (24 compact), the icon in the 20 px left gutter, the label 8 pt after it.
  Selected (recording, live replay, camera on) = accent tint + 2 px rail. The red recording dot is
  *data*, so it stays `theme::rec()` even when the row is selected.
- `More` is a disclosure row on the same grid (`app::disclosure_row`): 28 high, chevron in the 20 px
  gutter, `TYPE_BODY` label. Studio Mode lives in it, so Stop never gets pushed off the dock.
- The Settings / Recordings footer sits under one hairline, `SPACE_S` below it, two equal halves
  separated by the standard 8 pt gap, 28 high — the same grid as the actions above.

### 6.4 Status bar (30 px)

Groups by meaning, in this order: **GPU · fps · render · lagged · stream · rec · loudness · dropped ·
network · encoder**. The per-output encoder health (`stream`, `rec`) stays as its own groups between
`lagged` and `loudness` because they carry information no other group does.

- **One size for the whole bar: `TYPE_MICRO` (11).** Labels, numbers and units are all 11; only the
  face changes (UI for words, mono for figures so columns do not jitter). A status bar is one line to
  scan, not a type hierarchy: emphasis is **colour** — `muted` for labels, `text` for values, `warn`
  for a non-zero `lagged`/`dropped`, `faint` for `offline`, the loudness verdict's own tone.
- **One size, one face, one baseline on the ink.** Every token — label, number, unit — is
  `TYPE_MICRO` in the **UI face**. Mono does not belong in this bar: at one point size its cap and
  x-height are visibly larger than the UI face's, so a mono figure outgrows the word beside it (and
  two faces cannot share an ink band). Mono earns its place only where digits must line up in a
  column — the mixer readouts and the Stats values — not in a flowing row.
  egui lays widgets out by box, so the bar is painted: one y from `theme::ink_baseline_in(ui, bar, font)`
  and every token drawn with `Align2::LEFT_BOTTOM` at it (`status_token`), which returns the next x, so
  a group is a chain of tokens, never a row of widgets. `ink_baseline_in` centres the *glyph band*
  (cap top to descender bottom) rather than the line box: a font's ascent carries headroom above the
  capitals, so box centring leaves the text visibly low in a tall row. Measured at 100 %: ink 10 px
  above / 9 px below in the 30 px bar (it was 14 / 6 before), and `fps` and `60.0` now have the same
  ink height (8 pt) and the same rows.
- **The loudness verdict says its unit.** `12 LU under target` / `12 LU over target` / `on target` /
  `no reading yet`; the integrated reading (`-26.0 LUFS` against the target) is in the hover, where
  there is room to name it. Never two bare numbers on one line.
- **One rhythm**, in one function used by both the measurement and the paint (`status_gap_before`):
  4 pt between a label and its value, **12 pt between groups with the 4 pt dot centred in it — 4 pt of
  clearance on each side** (the dot adds no width beyond that gap). Its vertical middle is the tokens'
  middle.
- **One gutter.** The bar's first token sits on the chrome's 12 pt inset, and `dock_area` sets the
  dock area's padding to the same 12 pt at the call site (`layout::style` defaults it to 4), so the
  first dock tile's left edge lines up with the token below it. Measured: token 12 pt, tile edge 12 pt.
- The encoder group is right-aligned to the bar's right inset, with `network` just left of it.
- The narrow-window collapse drops **whole cells in one stated priority order** (`status_layout` in
  `app/src/app/status.rs`): render, lagged, the GPU adapter, an output's speed, an output's skipped
  count, then the output mode; `fps` and the live bitrates are never dropped. It is decided from the
  measured widths of every cell and of the two right-hand runs, so the loudness/dropped run and the
  right-aligned network/encoder pair never overlap; a bar too narrow for even the mandatory cells
  stops at a cell boundary rather than cutting a word.

The same defect is fixed wherever chrome put two sizes on one line: the top bar's title/version
(§6.2) and the palette's group tag (§6.5) sit on the row's baseline / at the row's size.

### 6.5 Command palette and toasts

- Palette (`app/src/palette.rs`, hosted from `app.rs`): `radius_panel`, the one shadow, `SPACE_M`
  body padding, rows at `control_height`, the selected row carries the rail, the group tag is
  `TYPE_BODY` muted — the same size as the row label, because two sizes on one line centre their
  boxes and lose the baseline (§6.4). The query field's focus border is `selection.stroke` (opaque
  accent), because egui paints a focused text edit with it.
- Toasts: `radius_panel`, `shadow()`, `SPACE_M` body padding, `row_gap()` between stacked toasts.
  The success/error colour is a 2 px left rail (the same rail as a selected row), not a full border:
  the surface's separator is already the shadow. Anchored `SPACE_L` in from the right and
  `status_bar_height() + SPACE_S` up from the bottom. Title and detail are stacked lines (12 / 11),
  so they do not share a baseline by design; only text that sits *beside* other text on one line
  needs the painted baseline.

### 6.6 Tab strip

The tab bar is the dock's header: 34 px, `radius_control` on its top corners, the title on the 12 pt
inset, the close action in a 20 pt column, the active tab marked by a 2 pt accent underline, muted
inactive labels, hover as a fill (not accent). **It is drawn by `layout::style` + `layout::TAB_PAINTER`
in `layout.rs`, which the docks lane owns**; `app.rs` wires the painter into `DockArea` and supplies
the tokens the two halves read (`tab_height()` 34, `pad()` 12, `radius_sm()`, `line_soft()`,
`panel_fill()`, `icon_column()` 20, `SPACE_M`). The body's inner margin is the same 12 as the title's
inset, so the first tab and the body share a left edge. In Simple mode the layout is locked, so no
close buttons appear; the strip keeps the title so a lone dock is still named.

### 6.7 Scene and source rows (`app.rs`)

The two lists are the most-used surface in the app; both rows are hand-painted on the same grid.

| Element | Value |
|---|---|
| Row height | `control_height()` 28, both lists |
| Text inset | `SPACE_S` 8 from the row's left edge |
| Hover | `hover_fill()` — the fill lift, no border, no accent |
| Selected | `selected_fill()` + `selection_rail(radius_control())` (the scene being edited; the source selection) |
| Focus | `focus_ring()`, inside the row |
| Row text | `TYPE_BODY`; hidden sources read muted **and** say "name (hidden)", so the state is not colour-only |
| Truncation | the name ellipsises inside the row; a long name never widens the dock |
| Source toggles | a fixed right-hand column of two 24 pt slots (eye, lock). The lock's slot is reserved even when the lock is not shown, so the eye sits at the same x in every row whatever the name length or state; per-canvas visibility is the eye's tooltip, not a second icon |
| Toggle ink | on = `text()`, off = `disabled(muted())` (the 40 % token, not an ad-hoc fade) |
| Row toolbar | `widgets::toolbar`: compact 24 pt buttons, `SPACE_XS` gaps, hairline above, `TOOLBAR_HEIGHT` = row gap + compact row + 4 |

The scene tile decorations (`●` live, `⇄` transition) stay inside the row text; both are shapes, not
colours. The empty-sources chooser keeps its six affordance tiles (removing it would remove the
add-source path); only its fills and type move to the tokens.

### 6.8 Mixer strips: height and width (`app.rs`)

**Height.** The vertical strip card takes the dock body's height and lets `mixer::strip` shrink the
rack into it; the only floor is `MIXER_STRIP_MIN_H` (108 pt), below which the name, readout and M/S row
would collide. It used to have a 240 pt *minimum*, which made the card taller than a short dock, so
the dock clipped the card's bottom and the `0.0 dB` readout went first.

**Width.** The cards divide the dock (minus the group headers and the `SPACE_XS` gaps between
elements) into equal shares, clamped to the strip's own floor (`mixer::STRIP_MIN_W` inside its own
range, `strip_width` decides) and a **140 pt ceiling**; the leftover is split into equal margins, so
the group is **centred** rather than packed left. The rule is one function, `mixer_strip_row(available,
strips, headers_w, slots) -> (card, leading)`, tested for 1..=8 strips: three strips in a wide dock are
capped and centred (`mixer-wide-3.png`), six fill the width exactly (`mixer-wide-6.png`), and a dock
too narrow for the floor keeps the floor and scrolls. The horizontal layout stacks full-width rows
inside the dock's own width, so the same rule holds there with no divisor and no dead column.

### 6.9 Simple mode

Simple mode is not "Advanced with things removed": it has the same chrome and the same dock tree
(`Preset::Simple` is the Ferrous tree with a wider Controls column), one Controls card with two big
buttons (`TYPE_DIALOG`, `radius_control`, 52 pt) and a **bottom-pinned** Settings/Recordings footer,
and a status bar that drops `render`/`lagged`/`network`/`encoder` rather than leaving empty slots.
Because the tree holds the same docks, hiding the advanced ones cannot leave an orphaned tab header;
the `Controls` header is not drawn twice (the tab already names the dock).

---

## 7. What did not change

- No dock can be added, removed, reordered or resized by this work. The dock **tab strip** is drawn
  by `layout::style` in `layout.rs` (the docks lane's file), so this pass only supplies the tokens it
  reads; the tree is untouched.
- No new repaint, timer, texture or pass. The new widgets are `allocate_exact_size` + shapes, the
  same cost class as the buttons they replace (and a couple of small `Vec`s of status cells per
  frame, which the old code matched with per-frame `format!`s). The status bar lays out each token
  twice (measure, then paint) — a handful of cached galleys, still far below a widget row.
- The tab strip's painter is wired in `app.rs` (`.painter(&crate::layout::TAB_PAINTER)`); the strip's
  own drawing stays in `layout.rs`.
- All hit areas are the same or larger; the palette's keyboard contract, the source row's keys
  (Enter/Space/arrows/F2/Del), the right-click menus and every hotkey are untouched. Copy, menus and
  tooltips are unchanged.
- The scene and source rows are still the same widgets semantics-wise: click selects, double-click
  renames or opens Properties, and the accessible role/toggled state is reported as the buttons
  reported it.
- `widgets::Tone::Record`/`Ghost` are no longer constructed by the chrome; they are marked
  `#[allow(dead_code)]` (a comment-only change in `widgets.rs`) rather than deleted, so a call site
  that still wants the framed action button compiles.

## 8. Verification, and what needs a screenshot

Local (no app launch — four lanes share the single-instance lock):

```powershell
cargo test -p ferrous
cargo check -p ferrous
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings
cargo fmt --all -- --check
```

Plus the pure-function tests: `theme::tests` (the geometry scale in every shell, the spacing scale,
integer type ramp, disabled alpha) and `app::tests::the_status_bar_collapses_in_two_steps`.

Needs a screenshot to confirm, because it is a matter of reading, not of arithmetic. The status bar
and the chrome around it have been captured and iterated on (crops in `docs/screenshots/`, all at
3× the point size; both captures are 100 % DPI, so 3× the pixels too):

| Crop | What it shows |
|---|---|
| `status-bar-before.png` / `status-bar-after.png` | the bar before this pass (`app-now.png`) and after it: one size, one face, one ink-centred baseline, 12 pt group gaps with 4 pt around each dot, the encoder flush right |
| `status-bar-after-right.png` | the right end: the leading dot has air, `network` + `encoder`, the encoder's last glyph on the bar's right inset |
| `top-bar-after.png` | the 13 pt title, the 11 pt version chip and the 12 pt menus on one baseline, and the frameless menu labels |
| `tab-strip-after.png` | the tab bar on the 12 pt gutter, its title inset, the close column and the accent underline under the selected tab |
| `mixer-wide-3.png` | three strips in a wide dock: cards capped at 140 pt, group centred, no dead column to the right |
| `mixer-wide-6.png` | six strips in the same dock: equal shares filling the width, names ellipsised |
| `mixer-short-after.png` | a vertical strip in a short dock (client 741 pt tall): the card fills the body and the `0.0 dB` readout is still inside it |

Still to confirm by eye:

1. **Status bar with a live stream and a dropped frame.** Warn colour the only colour, the dot a
   separator rather than a bullet, and `stream`/`rec`'s extra figures still readable on one line.
2. **Status bar at other zooms.** The captures are 100 % (DPI 96, no UI zoom). At 125/150 % the ink
   centring and the dot clearance are the same points, scaled; check the mixed mono/UI faces still
   share the line at 150 %.
3. **Segmented control in the three shells.** Graphite, Studio Glass, Broadcast: is the selected half
   distinct from the hovered half at a glance, and does the rail read as an indicator rather than a
   divider at the mid-point?
4. **Controls column.** Does the 20 px icon gutter read as a column down Recording → Replay → Save
   Replay → Virtual Camera, and do the Settings/Recordings halves align with it? Does the record row
   (red icon on an accent-tinted selected fill) read as active without competing with the primary?
5. **Scene and source rows.** Selected and hovered side by side in both lists: is the rail visible at
   a glance, does the eye stay at the same x down a list of mixed name lengths, and does a hidden
   source read as hidden (muted text plus "(hidden)") rather than just dimmer?
6. **A dock holding two tabs** — the underline moves and the tabs stay equal-width while a title
   changes length (Properties with a source kind, the vertical canvas with its size).
7. **Simple mode.** The bottom-pinned footer at a tall dock and at a short one (with `More` open) —
   no gap that looks like a missing panel.
8. **Toasts + palette over the Glass backdrop.** The one shadow must separate them from the glow
   without a border; if the fill alone is not enough on Glass, the answer is a stronger shadow token,
   not a border back.
9. **Disabled state.** A disabled action (Save Replay with the buffer off) at 40 %: legible as text,
   clearly not clickable, and its hover explains why.
