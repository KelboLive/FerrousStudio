# UI polish: dock bodies (`app/src/docks.rs`)

The decisions and the evidence for the dock-body lane of `docs/archive/UI-POLISH.md`. That document is the
binding language; this one records what was applied where, what had to stay as it was, and what is
still owed by the files this lane may not edit.

Status: 2026-12-08. Files: `app/src/docks.rs` (only), this document. **No behaviour, gate, string or
hit-area change** except the three empty-state hints named in §4.

## 0. What this lane owns

`docks.rs` is not "the docks": it is the View → Docks menus, the **Stats** dock (including the Link
section that lives inside it), the **Performance Monitor** dock, and the **Multiview** dock body.
This lane also owns the shared chrome now: **`widgets.rs`** (toolbar, chip, action button, focus
ring) and **`layout.rs`** (the tab strip and its painter). The scene/source/control rows and the
`DockArea` call site are in `app.rs`, which belongs to the design-spine lane; §6.3 and §6.2 record
the exact remaining edits there (function plus line) instead of making them here.

## 1. Tokens, not numbers

Every geometry, type and colour value in the changed code now comes from `theme.rs`
(`docs/archive/UI-POLISH.md` §1–§5): `SPACE_XS/S/M`, `control_height()`/`control_height_compact()`,
`radius_control()`/`radius_card()`, `TYPE_MICRO`/`TYPE_BODY`, `line_soft()`, `faint()`.

The one spacing number that stays local is `COL_PITCH = 18.0` in `stats_dock`: it is the Stats
dock's **column pitch** (the gutter between the dock's auto-laid columns and the divisor in its
`floor((width + pitch) / 300)` column arithmetic), not element spacing. Changing it to 16 would
change how many columns a dock of a given width gets, which is a layout change this lane may not
make. It is named and commented so it is obviously deliberate. Shape constants (the graph's 92 pt
height, its 64 pt value gutter, hairline widths, the 3 px dot, the plate's 200 alpha) stay
literals because they are geometry of a drawing, not spacing between elements.

Type sizes are integers now: the Stats body had 11.5 / 10.5 / 10.0 / 11.0 mixed in one dock. It is
`TYPE_BODY` for labels and values, `TYPE_MICRO` for units, captions, chips, notes and section
labels.

## 2. Stats dock

| Change | Before | After |
| --- | --- | --- |
| Row rule | `border()` hairline | `line_soft()` hairline, the same one every dock surface uses |
| Label | 11.5 | `TYPE_BODY` muted, truncating |
| Value | 11.5, unit in the same run | `TYPE_BODY`, trailing **unit at `TYPE_MICRO` in `faint`**, tabular figures for numbers |
| Note / caption | mono 10.0 muted | mono `TYPE_MICRO` `faint` |
| Group heading | 10.0 | `TYPE_MICRO`, uppercase, muted |
| Section rhythm | 10 / 4 / 6 | `SPACE_M` above a group, `SPACE_XS` under its heading, `SPACE_S` after the health pill |
| Outputs / Links tables | `striped(true)`, 10.0 headers, 11.5 / 10.5 cells | no stripes (one separator per surface: the row spacing), `TYPE_MICRO` headers, `TYPE_BODY` names, mono `TYPE_MICRO` figures |
| Audio buffer rows | mono 11.5 / 11.5 | `TYPE_BODY` through the shared value widget |

**Shared grid.** A `Sides` row lays its right-hand block out right-to-left, so the first widget
added sits on the right edge. The value is added first, therefore every value in a group ends on the
same edge; the note sits to its left and cannot push it. The value is split into two runs (number,
unit) inside **one** `LayoutJob`, so it is still one label, one right-aligned run and one
accessibility node — the string is never rewritten, only measured in two sizes.

`split_unit` only splits a whitelisted trailing unit (` ms`, ` fps`, ` Mbps`, ` kbps`, ` MB`, ` GB`,
` KB`, ` min`, ` s`, `%`). A value that ends in an ordinary word (`n/a on this system`) stays one
body-size run instead of turning its last word into a caption.

**No row wraps.** Every label and value is a truncating `Label`; a long value ellipsises and keeps
its hover text, and the label gives up width first (`Sides::shrink_left`).

## 3. Link section (inside Stats)

The gate and every string are **exactly** as they were (`!s.links.is_empty() || !s.receivers.is_empty()`,
`health.compact`, the hover rules, `link_state_chip`, `link_health`, `link_receiver_rows`): the
strings were argued over and this lane changed none of them.

- **Chip.** One `pill()` for the whole shell: `TYPE_MICRO`, `radius_control()`, padding
  `SPACE_S` × `SPACE_XS` (8 × 4), so it is 24 pt tall — the compact control height it sits on. The
  Multiview chip used to be a second copy with 7 × 2 padding and a hard-coded 10 pt face; it now
  calls the same function.
- **Separator dots.** The health line's ` · ` separators are drawn as 3 px `faint` dots with the
  compound-unit gap (`SPACE_XS`) to their neighbours, instead of the interpunct in the tone colour.
  `dot_separated` splits `health.text` for painting only: the words, their order and the accessible
  sentence are the live string's, unchanged.
- **Alignment.** The chip, the retry countdown and the numbers sit on one `SPACE_XS` rhythm inside
  the row's right-hand block; the sender/receiver header rows use `SPACE_S` between name, sender,
  chip and countdown, and their metadata is `TYPE_MICRO` `faint`.
- **Receiver-disconnected note** keeps its wording, now a `section_hint` (centred, `faint`, micro)
  instead of a bare muted paragraph.

## 4. Empty states

Three hints were added; they are the only new strings in this change, and they are quiet one-liners
in `faint` with no control next to them.

| Surface | When | Hint |
| --- | --- | --- |
| Stats body | every readout switched off under "Choose stats" (the group columns **and** the Outputs / Audio / Link / Remote sections) | `Nothing selected. Pick what to show in Choose stats.` |
| Link section | the section is on and this PC has no Link output or receiver | `No Ferrous Link outputs or receivers on this PC.` |
| Multiview | no tiles (no scenes) | `No tiles yet: each scene becomes one tile.` |

`empty_state` centres the line on both axes in the body that is left, is a real `Label` (so it is in
the accessibility tree), wraps instead of clipping, and draws nothing at all when the dock is
shorter than one control (a squeezed dock has no void to fill). `section_hint` is the same treatment
for one section of a dock that has content above or below it, so the rest of the dock does not move.

The Multiview case used to draw a single 1×1 schematic cell, which read as a broken grid; it now
shows the hint in the picture area.

## 5. Performance Monitor, Multiview, scroll bars

**Performance Monitor.** Legend, graph axis labels and end-of-line values are mono `TYPE_MICRO`; the
legend and axis gained the 4 pt gutter they need at that size (the plot's right gutter is 64 pt so
`CPU 100%` cannot clip). Card captions (`kind · scene`, `output · FFmpeg`, helper line, graph
captions) are `TYPE_MICRO` `faint`; the three figures are `TYPE_BODY` with tabular figures for
numbers and the UI face for words (`CPU path`). Cards use `radius_card()` and a `SPACE_M` ×
`SPACE_S` body margin (`set_width` follows, so the text width is unchanged in effect). The
sparkline and graph wells use `radius_control()`.

**Multiview.** The picture area is filled with `bg()` at `radius_card()` instead of hard black, so
the letterbox matches the cards in every shell. Every cell — live sheet, programme fallback and
schematic — gets the one hairline (`line_soft()`) a card has; schematic cells are inset 1 pt so the
hairlines read as a gutter instead of an overlap, and use `surface()` + `radius_control()`. The
fallback/waiting note is `TYPE_MICRO` `faint` (the engine's failure reason stays `warn`). Tile tags
are `TYPE_MICRO` in the UI face, on a 200-alpha plate at `radius_control()`, and appear in tiles
from 64 × 32 — the smallest tile that holds a 4 pt plate around one micro line — so small tiles keep
their label at the micro size.

**Scroll bars and separators.** `dock_scroll()` gives the Stats and Performance scroll areas one
width (`SPACE_S` = 8, handle at least one compact row), one colour, floating bars, and dormant
opacity 0: the bar is invisible until the pointer is over the dock, appears when it is, and never
takes a column (so nothing reflows while scrolling). Row separators are `line_soft()` everywhere in
this file; grid `striped()` fill was removed from both Stats tables so a surface has exactly one
separator style.

## 6. The shared chrome: `widgets.rs` and `layout.rs`

These two files were unowned when the first pass ran; this lane has since taken them, layered on the
design-spine lane's hunks rather than rewriting them (their toolbar/chip/action-label tokens are
kept, and `Tone`'s `#[allow(dead_code)]` stays: `Tone::Record`/`Ghost` are still never constructed,
and nothing here re-uses them).

### 6.1 `widgets.rs` — done

| Item | State |
| --- | --- |
| Toolbar hit areas | **Done** (spine hunk, kept): `control_height_compact()` high, `SPACE_XS` gaps, width clamped 24…34, `TOOLBAR_HEIGHT` = `ROW_GAP + CONTROL_HEIGHT_COMPACT + SPACE_XS` |
| Toolbar states | **Done** (spine hunk, kept): `hover_fill()` / `pressed_fill()` / `theme::disabled(...)`, `radius_control()`, 1.7 icon stroke |
| Toolbar accessible names | **Done (this lane):** the slot's tip is now its name — `WidgetInfo::labeled(Role::Button, enabled, label)`, so every toolbar icon, including a disabled one, is named in the tree |
| Toolbar glyphs | **Done (this lane):** the emoji/✏ glyph is `TYPE_TITLE`, not a 13.0 literal |
| Focus ring | **Done (this lane):** `focus_stroke()` now returns `theme::focus_ring()` — one 2 pt / 60 % ring for every hand-painted control in the shell (`app.rs`, `docks.rs`) |
| Control fill | **Done (this lane):** the private duplicate of the raised fill was deleted; `theme::control_fill()` is the one definition |
| Chips | **Done** (spine hunk, kept): `TYPE_MICRO`, `radius_control()`, 8 × 4 inset, so the chrome and dock chips match |
| Section titles | **Done (this lane):** 2 pt → `SPACE_XS` above and below |
| Action button | **Done (this lane):** hover 6 % / pressed 2 % (was 10 % / 18 %), `theme::shadow()` (transparent in high contrast, as before), radius `radius_control()`, `SPACE_S` gaps, and its `WidgetInfo` reports the real enabled state instead of a hard `true` |

### 6.2 `layout.rs` — the tab strip

**Done, live now (style only, no caller change):**

- One height (`theme::tab_height()`, 34) and one control radius on the bar's and the tab's top
  corners.
- **Equal-share tabs** (`tab_bar.fill_tab_bar`), so a dock whose title changes length (`Properties ·
  Screen`, `Vertical Canvas · 1080x1920`, the studio-mode Preview title) does not move its
  neighbours while the title fits its share. A title longer than its share still widens its tab —
  the crate keeps `max(share, measured)` and there is no per-tab width override that would not also
  collapse the drag ghost's tabs — but the painter clips it before the action column instead of
  letting it run under the ✕. `tab.minimum_width` = `2 × SPACE_M + icon_column()` (44) keeps a floor
  for narrow bars.
- `tab.padding = SPACE_M` (12) so a title always has the language's inset.
- Active tab: the body's own fill (`panel_fill()`) under the accent underline; hover:
  `theme::hover_fill()`; inactive: `muted()` ink; focused: `text()`.
- The close / add / group-grip actions: `muted()` → `text()` on `hover_fill()` (the close ✕ was
  `live()` red, which reads as an alarm, not a control).
- The crate's own hairline under the active tab is off, so the surface has **one** separator: the
  accent underline under the active tab, the `line_soft()` hairline under the others.

**Done, one caller line from live:** `layout::TabPainter` / `TAB_PAINTER`. `egui_stack` centres a
tab's title and paints no accent underline, so this `DockPainter` override (only `tab()`; the bar,
body, drag ghosts, splitters, sections and tool rows keep the crate's default) draws:

- the title on the **12 pt inset**, one line, clipped before the action column;
- the close action in a **20 pt column** (`theme::icon_column()`) inside the crate's 24 pt hit square
  — 4 pt from the title, so the icon lines up down a bar and the hit area does not shrink;
- the selected tab's **2 pt accent underline** (`theme::SELECTED_RAIL`) instead of the hairline;
- the keyboard focus ring (`theme::focus_ring()`), and the rounded bottom corners of a folded or
  dragged tab.

Until it is installed, the style half above is live but the title stays centred (the crate's painter)
and there is no underline.

**Owed to `app.rs` (spine lane) — one line, in `FerrousApp::dock_area`** (the `DockArea` builder,
`app/src/app/mod.rs:3986` today — `.style(style)` in `fn dock_area(&mut self, ui: &mut egui::Ui)`; the line drifts):

```rust
egui_stack::DockArea::new(&mut tree)
    .id(egui::Id::new("ember_docks"))
    .style(style)
    .painter(&crate::layout::TAB_PAINTER)   // <- add this line
    .hidable_tab_bars(false)
    …
```

`#[allow(dead_code)]` on `TabPainter`/`TAB_PAINTER` is what keeps `-D warnings` green until then; it
comes off with the line.

### 6.3 Still owed to `app.rs` (rows)

| Item | Where | Change |
| --- | --- | --- |
| Scene row height | `scenes_dock`, `add_sized([w, 26.0], Button::selectable(..))` | 26 → `theme::control_height()` (28); the button's 12 pt padding is the text inset, the language asks for 8 — a hand-drawn row (like the Sources row) is the cheapest way to get both |
| Scene selected state | same row | `Button::selectable` gets the accent tint from `visuals.selection` but no rail; draw `theme::selection_rail(painter, row, radius_control(), accent())` when selected |
| Source selected state | `sources_dock`, `accent().linear_multiply(0.22)` | `theme::selected_fill()` + `theme::selection_rail(..)`; this is the "reads at a glance" row |
| Source hover | `sources_dock`, `theme::surface()` (row and icon) | `theme::hover_fill()` (surface is invisible on the panel) |
| Source icon off-state | `sources_dock`, `muted().linear_multiply(0.55)` | `theme::disabled(theme::muted())` (40 % alpha, one token) |
| Controls dock | `controls_dock` | already rewritten by the spine lane against §6.3 of the language; not this lane's |
| Sources empty state | `empty_sources` | deliberately **not** a one-line hint: it is the six-tile "What do you want to show?" chooser, and replacing it would remove the add-source affordance (behaviour). Left as is; only its hover fills want the same `hover_fill()` treatment |

Line numbers drift as `app.rs` is edited; the function names are stable.

## 7. Verification, and what needs a screenshot

Local (the rules: no app launch — four lanes share the single-instance lock):

```powershell
cargo test -p ferrous
cargo check -p ferrous
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings
cargo fmt --all -- --check
```

As run on 2026-12-08, on the merged tree (all four lanes' hunks in place):

- `cargo test -p ferrous` — **341 passed, 0 failed** (including the 45 `docks` cases and the new
  `layout::tests::the_tab_strip_keeps_its_one_geometry`, which pins the tab height, equal shares,
  the 12 pt padding, the 44 pt floor, the single separator and the control radius).
- `cargo check -p ferrous` — clean.
- `cargo clippy -p ferrous --no-deps --all-targets -- -D warnings` — clean for `docks.rs`,
  `widgets.rs` and `layout.rs` (the mixer's never-read fields were fixed by that lane).
- `cargo fmt --all -- --check` — clean.

Screenshots to confirm (the things a compiler cannot):

1. **Stats, two columns, all groups on** — row hairlines, the value column's shared right edge, units
   one size down, notes quieter than values.
2. **Stats, narrow (~360 px)** — nothing wraps; long values ellipsise with their hover text; the
   label gives up width first.
3. **Stats, every stat switched off** — the centred hint, not a blank body.
4. **Link health row** — live (green chip) and reconnecting (amber chip + `attempt N, retry in N ms`)
   side by side: chip padding, the 3 px dots, and that the words read in the same order as before.
5. **Link section with nothing configured** — the one-line faint hint; and the receiver-disconnected
   note inside an expanded block.
6. **Performance Monitor** — card radius/margins, legend and axis at micro, no clipped `CPU 100%`,
   sparkline wells.
7. **Multiview** — schematic (no picture), programme fallback (with its `faint` note), and (if wired)
   a live sheet: cell hairlines, letterbox fill against the cards, tile tags at the smallest tile
   that still shows one.
8. **Multiview with no scenes** — the empty hint instead of a 1×1 cell.
9. **Hover a scrolling Stats dock** — the bar appears at 8 pt while hovered, disappears when the
   pointer leaves, and the content does not shift.
10. **All three shells** — Graphite / Studio Glass / Broadcast: chips, hairlines, card radius and the
    `faint` hints. Glass is the one to look at hardest, because `tint()` changes the chip fill.
11. **Dock tab strip, one tab and two tabs** — the title at the 12 pt inset, the close ✕ right-aligned
    in its 20 pt column, the 2 pt accent underline under the active tab and the hairline under the
    others (exactly one, never both), no double line where the header meets the body, and a folded
    leaf's rounded bottom corners.
12. **A tab bar whose title changes** — open `Properties` and select a different source, and switch
    the vertical canvas between sizes: the tab next to it must not move (equal shares), and a title
    that no longer fits must cut off rather than run under the ✕.
13. **Toolbar, enabled and disabled** — the Scenes toolbar with one scene (trash/up/down disabled):
    24 pt squares, 4 pt gaps, the disabled icons at 40 % with no hover plate, the focus ring on Tab.
14. **Accessibility tree** — inspect the toolbar: each icon is a `Button` named by its tip ("New
    scene", "Remove scene", "Move scene up"…), and a disabled one reports itself as disabled.
