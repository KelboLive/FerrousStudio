# UI polish: the Settings dialog

Lane record for `app/src/settings_ui.rs` against `docs/UI-POLISH.md` (binding) and the task brief of
2026-12-08. **No behaviour change**: no rule, wording, diff semantic, hotkey rule or Apply gate was
touched. `app/src/settings_diff.rs` is unchanged: it is the pure model behind the panel, the panel's
wording and pills were reviewed, and the brief says to keep them exactly. Everything visual here
comes from `app/src/theme.rs` or from the dialog metrics named in §1.

Status: **implemented, not launched** (four lanes share the single-instance lock). Verification in §8;
the screenshot list is §9.

---

## 1. Tokens used, and the dialog metrics

Taken directly from `theme.rs` (no local copies):

| Use | Token |
|---|---|
| 4 / 8 / 12 / 16 spacing | `theme::SPACE_XS/S/M/L` |
| control, card, panel radius | `theme::radius_control()`, `theme::card()` (radius 10), `theme::radius_panel()` |
| 11 / 12 / 13 / 15 type | `theme::TYPE_MICRO/BODY/TITLE/DIALOG` |
| row height / compact row | `theme::control_height()`, `theme::control_height_compact()` |
| icon column | `theme::icon_column()` |
| hover / pressed / selected / focus / disabled | `theme::hover_fill()`, `theme::pressed_fill()`, `theme::selected_fill()`, `theme::selection_rail()`, `theme::focus_ring()`, `theme::disabled()` |
| selected rail width | `theme::SELECTED_RAIL` |
| card surface, hairlines, ink | `theme::card()`, `theme::line_soft()`, `theme::text()/muted()/faint()/warn()/accent()` |

Settings-local geometry the token set does not carry (named once at the top of `settings_ui.rs`):

| Name | Value | Why |
|---|---|---|
| `LABEL_W` | 168 | the one form-label column width every tab's grid shares. **Hoisting candidate**: a form-grid widget in `theme`/`widgets` would make this a token, not a Settings constant. |
| `LINE_H` | 18 | one 11 pt line box for a reserved hint/reason/warning line. **Hoisting candidate**: `theme::line_height_micro()`. |
| `HOTKEY_KEY_W` / `HOTKEY_REBIND_W` | 196 / 80 | keycap column and Rebind slot, so keycaps and conflict warnings line up down the Hotkeys tab. |
| `SHORTCUT_W` | 44 | the reserved `Ctrl+F` slot, so typing never resizes the search field. |
| `MORE_W` | 132 | the "More" tab's fixed slot (wide enough for "Ferrous Link"). |
| `BODY_MAX_H` | 440 | the dialog body's scroll cap. |
| `DIFF_VISIBLE_ROWS` | 6 | rows before "Show all"; the scroll height is derived from it and `control_height()`. |

## 2. Dialog frame, title and footer

- The window is now `Frame::window` with a `radius_panel` (14) corner and a uniform `SPACE_L` (16)
  inner margin: one 16 px grid for the title row, the search box, the tab strip, the body and the
  footer.
- `title_bar(false)` with `drag_area(Anywhere)` replaces egui's stock title bar. The title is
  `TYPE_DIALOG` (15) Display; the close affordance is a 20 px `icon_column` button at the same right
  inset as a dock header's icons, with hover fill, `focus_ring()` and the same `✖` glyph used for
  remove/clear. The window is still draggable — now by its body, not only a title strip — and Esc /
  Cancel / OK still close it. `Window::open` still governs visibility, so nothing about the close
  contract changed.
- One separator style: `rule()`, a 1 px `line_soft()` hairline. It appears under the tab strip and
  above the footer; the pending list adds the same rule between its header and its rows. No
  `ui.separator()` remains in the dialog body.
- The search box starts on the same content edge as the first tab, at the same 28 px row height; the
  clear `✖` sits in the 20 px icon column and `Ctrl+F` in a reserved 44 px slot.
- Scrolling: the tab body and the search results are the only `ScrollArea`s; both use the same
  defaults as the docks (`id_salt` + `max_height`), and the footer is drawn outside them.

## 3. Tabs

- Custom `tab_button`: equal 12 px horizontal padding, 28 px high, hover fill, `focus_ring()`,
  muted inactive labels and text-ink active label.
- **Selected = accent tint + 2 px underline** (not the row's left rail). Reason: `docs/UI-POLISH.md`
  §6.6 makes the underline the dock-tab convention, and an underline drawn inside the row adds no
  height, so switching tabs cannot change the strip's height. (Rows use the left rail; tabs use the
  underline — the two are different components and the guide defines both.)
- **No jump:** the five fixed tabs never change label, and "More" now occupies a fixed `MORE_W` slot
  whose label is `More ▾` or the active tab's name plus the caret; the slot width cannot move. The
  strip is a single `horizontal`, not `horizontal_wrapped`, so a narrow window cannot reflow it onto
  two lines.
- The "More" popup is `Popup::menu` on the custom tab, so keyboard activation opens it too.

## 4. Field rows and sections

- One grid convention in every tab: column 1 is `label_cell` — `LABEL_W` wide, **left-aligned**,
  `TYPE_BODY`, vertically centred in a `control_height()` row; column 2 is the control; an optional
  `hint_row` puts `TYPE_MICRO` muted text under the control, aligned to the control column.
  Left-aligned is the choice: section titles, checkbox rows and labels then share one vertical text
  edge; right-aligned labels would create a second edge and a ragged column of label starts.
- Because the label cell is allocated at `LABEL_W` in every grid, rows line up across General, Stream,
  Recording, Video, Audio, Hotkeys, Link and Advanced, including the encoder sub-grids and the
  destination/Link cards.
- Full-width variant: the stream **Server URL** and the encoder **custom FFmpeg options** now ask
  for the rest of the control column (`full_width_text` / `available_width`), instead of a 340–420 px
  field that could wrap next to a trailing button.
- `section()` replaces `widgets::section_title` inside Settings: **13 px semibold title, 8 px of air
  below**, 12 px above. Cards stay `theme::card()` (radius 10, 12 px padding, one hairline); no card
  is nested inside another card (a destination/Link card may contain a `CollapsingHeader`, which is
  not a surface).

## 5. Pending-changes panel

Wording and pills are untouched (`settings_diff` is the source of the sentence and the values).

- Header row: 28 px rhythm, summary in `TYPE_BODY` semibold, `· N with side effects` in
  `TYPE_MICRO` warn, then the ghost controls `Show list` / `Revert all` right-aligned with 8 px gaps
  and 24 px height. The subtitle line is `TYPE_MICRO`.
- A `rule` separates the header from the rows; the section labels are `TYPE_MICRO` uppercase faint.
- Each row is `control_height()` high with an 8 px inset; the row's content is
  label (150) · before pill · → · after pill · hint · cost chip, and the revert `↺` lives in the
  20 px icon column on the right, revealed on hover/focus as before. It now has a hover fill, a
  `focus_ring()` and a pointer cursor instead of egui's frameless button.
- `Show all N changes` is a ghost control, right-aligned under the list. The expanded list's scroll
  box is capped at the collapsed list's measured height (`pending_list_height`): the only change on
  expanding is that the Show-all control disappears, i.e. **one row**, so the dialog cannot jump a
  block. Rows themselves are a fixed height, so adding or reverting one change moves the panel by one
  row.

## 6. Search results

- Rows use `control_height()`, the same left inset, label/value split and selected treatment as the
  pending rows: `theme::selected_fill()` + a 2 px `theme::selection_rail()` on the selected row,
  `hover_fill()` on hover, `focus_ring()` on keyboard focus.
- The value is `TYPE_MICRO` mono in `muted()` (it was 10.5 mono); the `Section · Label` is
  `TYPE_BODY` semibold; the result count is `TYPE_MICRO` faint.
- The results pane and the tab body share the same scroll cap and scrollbar styling.

## 7. Stream presets, Hotkeys and the other tabs

**Presets (Stream).** The chooser, the one-line reason and the hardware warning are one grid row:
`Presets` in the label column, then a vertical in the control column with the ComboBox + ghost
`Preview changes`, the reason line and the warning. The reason line is **always reserved** at one
`LINE_H`, and the warning block at **two** `LINE_H` (the 1440p warning wraps at the control-column
width) — both exist when empty, so choosing a preset or the probe arriving cannot reflow the tab.
The reason truncates with the full platform/fields/source on hover, as before.

**Hotkeys.** Each row starts with a fixed `HOTKEY_KEY_W` keycap column, so keycaps line up down the
tab, then a fixed Rebind slot, the action combo, action-specific controls, the registration pill and
the remove `✖` in the icon column. The capture state is a 28 px box spanning keycaps + Rebind with a
2 px accent `focus_ring`-weight stroke and `selected_fill()`: it is the focused control while
capturing, always visible (never hover-only), and it does not grow the row. Conflict and capture
warnings are drawn under their own row, indented to the Rebind column, instead of a list at the
bottom. `Rebind`, `Cancel` and `+ Add hotkey` use the shared ghost/secondary buttons; `Rebind` keeps
its per-action accessible name (`Rebind Start/Stop Recording`).

**General.** Appearance/Accessibility/Helpers rows moved into the same `LABEL_W` grid with their
explanations as `hint_row`s; the palette previews are unchanged miniature drawings.

**Recording.** Folder + Browse, format, codec, bitrate and the audio-track bitfield use the shared
grid; the MP4/MOV warning and the replay buffer keep their wording and order.

**Video.** Canvas/output/vertical/compositor and the advanced rendering switches use the shared
grid; the capability warning and the "Recommended for this machine" card are unchanged in content.

**Audio.** Device rows use the shared grid; the GoXLR section is now a `section()` (13 px) rather
than a separator + micro row.

**Link.** Each output card's grid uses the shared label column and spacing; the JPEG/Hardware
paragraphs are `hint_row_wrapped` under the control column. `+ Add Ferrous Link output` is a
secondary button; the remove glyph is the 20 px icon column.

**Advanced.** FFmpeg path, the remote port/password rows, Plugins and Encoders all use the shared
grid/section rhythm; `Re-scan` is a ghost control under its section title.

## 8. Verification (this lane)

```
cargo test -p ferrous settings       60 passed, 0 failed
cargo check -p ferrous              clean for settings_ui.rs
rustfmt --check --edition 2021 app/src/settings_ui.rs   clean
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings -A dead_code
                                    clean on settings_ui.rs at the time of writing
```

The full clippy command (`-D warnings`, no `-A`) is **not green on this shared tree**, and none of the
failures is this lane's file. Observed while this lane was verifying, in this order:

- `app/src/mixer.rs` — `fields inner and rack are never read` (`StripLayout`, the mixer lane's
  in-flight change);
- `app/src/layout.rs` — `unused imports: PartState and TabPaint`, `unused import: DockPainter`
  (the docks lane's in-flight change, appearing after the mixer edit).

`app.rs`, `docks.rs`, `layout.rs`, `mixer.rs`, `theme.rs` and `widgets.rs` are dirty in this shared
checkout from the sibling lanes and are not this lane's files. The lint was also re-run with
`-A dead_code -A unused_imports` and reported nothing in `settings_ui.rs`; once the sibling lanes
finish, the plain command is the merge gate. `cargo fmt --all -- --check` likewise reports only
sibling files (`app.rs` at the last run); `rustfmt --check app/src/settings_ui.rs` is clean.

No app launch (four lanes share the single-instance lock and one global hotkey).

## 9. What needs a screenshot to confirm

These are the claims static checks cannot make. Take them in Graphite, Studio Glass and Broadcast,
at 100 % and 125 % UI scale:

1. **Title row**: 15 px "Settings" and the `✖` on the 20 px column, vertically centred against the
   16 px inset; then the search box aligned to the tab strip's left edge.
2. **Tab strip**: five tabs at equal padding; the 2 px underline on the active tab sits inside the
   row (no height change when switching); "More" → "Ferrous Link" does not move anything.
3. **Field grid across tabs**: open General, Stream, Recording, Video, Audio and Link and compare
   the label column's right edge — it must be identical in all six (the left edge and the control
   column start).
4. **Full-width variants**: Stream → Server and encoder → Advanced options → custom arguments fill
   the control column and do not wrap the label.
5. **Pending panel**: set three changes from different tabs, expand the list, hover a row (revert
   arrow appears without the row shifting), press Show all → the dialog changes by at most one row
   (the Show-all control disappears); keyboard-tab to the arrow and confirm the 2 px focus ring.
6. **Search**: type `nvenc`; the first row is selected with the accent tint + left rail, the value is
   smaller/muted, rows are the same height as pending rows; arrow up/down moves the rail.
7. **Presets**: choose 1440p60 with a software encoder so the hardware warning appears; the tab must
   not move (the warning's two lines were reserved before it appeared).
8. **Hotkeys**: keycap pills start on one x; click Rebind (the capture box's 2 px accent ring); make
   two actions share a chord and confirm both warnings sit under their own rows; Escape cancels.
9. **Footer**: Apply (ghost), OK (filled accent), Cancel (outlined) right-aligned, same height, 8 px
   gaps; disable OK by creating a hotkey conflict and confirm it reads at 40 %; the hotspot on OK is
   unchanged.
10. **Glass**: repeat 1, 2 and 5 — selected_fill + rail must stay legible through the glass film, and
    the dialog's shadow must be the only separator (no border).

If any of these fails, the fix stays inside `settings_ui.rs` except the two hoisting candidates in
§1 (`LABEL_W`, `LINE_H`), which belong in `theme.rs`.
