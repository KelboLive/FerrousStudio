# Output mode - UI half

**Status:** implemented; evidence below. **Files:** `app/src/settings_ui.rs`, `app/src/settings_diff.rs`,
`app/src/app.rs`, `app/src/layout.rs` (the tab painter's centred reserve only).
Engine/model are the sibling lane's commit `dcb3abe` (`Settings.output`).

One value, four views: `Settings.output` is the only stored choice. The canvas header's switch,
Settings -> Stream, the Recording summary and the status bar all read it (no cached copy), and the
Sources dock's editing switch reads the same profile to decide which canvas it may show.

## 1. The switch

One component (`settings_ui::segmented`), used by the canvas header, Settings -> Stream, the Sources
`Editing` switch and the title bar's `Simple | Advanced` switch, so they cannot drift apart.

* Equal segments: `max(label widths) + 2 x 16 pt` each, so the control never changes width and the
  selection never moves anything. 28 pt height; container radius 6, inner segment corners 4.
* Selected: `selected_fill()` plus the 2 pt `selection_rail()` on the segment's left, label `TEXT` at
  `TYPE_BODY`. Inactive: `MUTED`. Hover on an inactive segment: `hover_fill()` and the label lifts to
  `TEXT`, no movement. Disabled: 40 % alpha, no hover.
* Focus: a 2 pt `focus_ring()` around the whole control. Arrow keys move to the previous/next
  enabled segment (wrapping, skipping disabled); Enter/Space applies. Accessible name:
  `Output mode: Vertical, 1 session` (the real count: `Both` without a vertical canvas reports
  `1 session`).
* Nothing is painted clipped: the header reserves the control's width in the tab title, so the title
  ellipsises first.

## 2. Canvas header (the mode switch lives here)

Centred in the canvas dock's header row, on the tab title's row, between the title (left) and the
close/grip affordances (right); same labels `Landscape` / `Vertical` / `Both`, no ratio labels.
Sizes and the session count are on hover only:

* `1920 x 1080 - 1 session`
* `1080 x 1920 - 1 session`
* `1920 x 1080 + 1080 x 1920 - 2 sessions`

The tab title keeps the left; the painter reserves the centred control's width, so a long title
ellipsises to what is left (`Vertical Canv...`). The title begins to ellipsise as soon as its natural
width exceeds `header_width / 2 - control_width / 2 - 20 pt`; for the real labels (control about
250 pt at `TYPE_BODY`) that is headers narrower than roughly 550 pt. The control itself is omitted
only if the header is narrower than the control (about 250 pt), where even a centred control would be
clipped; the status bar still reads the mode.

The control is in **every** canvas dock header: in `Both`, the second canvas's copy is the same
component, centred the same way, and reads/writes the same value. It travels with the dock (there is
no separate window copy).

## 3. Controls dock

Actions only: Start Streaming, Start Recording, Start Replay Buffer, Save Replay, Start Virtual
Camera, More (and the Settings/Recordings footer). The switch was removed from both the normal and
Simple layouts; the dock's height budget no longer reserves a row for it.

## 4. Status bar

Read-only `output` cell: `output Vertical - 1 session`, always visible in the head group. Muted
normally; **warn** while a running output still keeps the canvas it started on and the mode waits for
the next start, with the hover `The running output keeps the canvas it started on; this mode starts
on the next start.` Clears when the outputs stop or the mode changes back.

## 5. Docks follow the mode

On an explicit mode change only (the header switch or Apply in Settings):

* `Landscape` -> the Preview dock; `Vertical` -> the Vertical Canvas dock; `Both` -> both.
* The disappearing dock's **pane is reused** (same leaf, same node, same share): the new dock is
  appended to the leaf, activated, the old tab removed. The rest of the layout and the split ratio
  are untouched, so the window does not jump and nothing resets to 0.5.
* `Both` splits the preview pane: side by side only when the pane is at least `2 x 260 pt`
  (two usable canvases), otherwise the preview keeps the top half and the vertical canvas the
  bottom. The pane width comes from the last laid-out frame; before the pane exists, the window
  width is the fallback.
* A load never applies it; an Apply that did not move the mode is a no-op. The switch never enforces
  the layout every frame - a dock the user opens or closes afterwards stays that way.
* The Sources switch follows the change (Vertical -> editing Vertical, Landscape -> Landscape, Both
  -> the user's last choice).
* No focus is taken by the layout helper: it takes only `&mut Layout` (no `Context`) and issues no
  `request_focus`. A focused search box, stream key or rename keeps focus; the canvas docks have no
  text fields.
* Closing the Preview dock in `Vertical` is what stops its composition (`sync_preview_config`
  already derives `main` from the panes drawn).

## 6. Settings -> Stream

The three-way control is the first field on the page (so it is visible without scrolling at 125 %),
in the 168 pt label column, with the consequence inline and a pending row when changed:

| Element | Exact string |
|---|---|
| Row label | `Mode` |
| Consequence, Landscape | `1920 x 1080 - 1 session` |
| Consequence, Vertical | `1080 x 1920 - 1 session` |
| Consequence, Both | `1920 x 1080 + 1080 x 1920 - 2 sessions` |
| Consequence, missing vertical canvas | `No vertical canvas - 1 session` (warn) |
| Sentence, Landscape | `Landscape records and streams the 16:9 canvas; a vertical destination still uses the 9:16 one.` |
| Sentence, Vertical | `Vertical records and streams the 9:16 canvas only; the horizontal canvas is not composed.` |
| Sentence, Both | `Both writes the 16:9 picture and its 9:16 companion, in two encoder sessions.` |
| Fix line | `Vertical output needs the vertical canvas.` / `Both needs the vertical canvas for its second canvas.` + `Turn on the vertical canvas` |

The fix stages `video.vertical = 1080 x 1920` and opens Video -> Canvas with the row ringed. The
pending row is `Output mode` (`Landscape (16:9)` -> `Vertical (9:16)` / `Both (one of each)`) under
**Stream**, with the `recreates the encoder on the next start` chip.

**Per-destination canvas selector.** Hidden in `Vertical` (every destination follows the mode) and
when no vertical canvas exists (there is one canvas). Kept in `Landscape`/`Both` when the vertical
canvas exists, because the engine honours a destination's declared canvas there (a TikTok
destination beside a landscape stream). A caption replaces it when hidden.

## 7. Recording

Read-only row on every Recording sub-page: `Recording follows` | `Landscape` / `Vertical` / `Both` |
`Change in Stream`, then a micro sentence (`One 16:9 file, from the same canvas the stream uses.` /
`One 9:16 file; the horizontal canvas is not recorded.` / `Two files: the 16:9 recording and its
9:16 companion, in two encoder sessions.`). No second control.

## 8. Sources dock

`Editing` + `Landscape | Vertical` at the top of the list (the Scenes list is not canvas-specific).
Rules: Vertical disabled in Vertical-with-no-canvas and when the canvas is off; Landscape disabled in
Vertical; in Landscape with a vertical canvas both are selectable (a vertical destination uses it).

The eye reads the canvas being edited and toggles that canvas's visibility (`vertical_layout` /
`vertical_placement_mut`). The other canvas is the eye's dimming + tooltip, not a second icon:
`Visible here - hidden on Vertical`, `Hidden here - visible on Vertical`, `Hidden on both canvases`,
`Show / hide`. The name's `(hidden)` follows the edited canvas. The lock is item-wide
(`Lock position (both canvases)`), because the model has one lock per source. Space and the source
menu's Transform commands use the editing canvas. The Preview follows the switch (`Preview -
Vertical`). The separate Vertical Canvas dock still shows 9:16.

## 9. Toasts (mode change)

Idle: `Output: Vertical - 1080 x 1920 - 1 session`.
Live (streaming, recording, or a start in flight): `Output: Vertical - takes effect on the next
start`; the status bar readout turns warn until the outputs stop.

## 10. Verification

```
cargo test -p ferrous            368 passed
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings   clean
cargo fmt --all -- --check       clean
cargo build --release -p ferrous  finished
```

New tests: `settings_diff::the_output_mode_is_one_stream_row_with_the_encoder_cost`;
`settings_ui::output_mode_tests::{the_consequence_names_each_canvas_and_the_session_count,
the_sentence_explains_the_selected_mode, changing_the_mode_is_one_stream_row_that_recreates_the_encoder}`;
`settings_ui::output_switch_tests::{the_toast_is_honest_about_a_live_output,
the_accessible_detail_counts_the_sessions_the_start_would_open, the_hover_previews_each_mode}`;
`app::tests::{a_mode_change_opens_its_canvas_docks_and_a_load_does_not,
applying_a_mode_replaces_the_preview_dock_in_place_and_keeps_the_rest,
both_is_side_by_side_only_with_room_for_two_canvases}`; Home's Canvas row in
`home_cards_read_the_live_settings`.

## 11. Screenshots

| File | State |
|---|---|
| `output-mode-header-landscape-100.png` / `-125.png` | Preview header, Landscape |
| `output-mode-header-vertical-100.png` / `-125.png` | Vertical dock header, Vertical |
| `output-mode-header-both-100.png` / `-125.png` | Both, Preview + Vertical headers |
| `output-mode-header-narrow-100.png` / `-125.png` | narrow header: title ellipsised, control centred |
| `output-mode-switch-hover-100.png` / `-125.png` | hover on an inactive segment |
| `output-mode-switch-focus-100.png` / `-125.png` | focus ring, arrow-key selection |
| `output-mode-switch-disabled-100.png` / `-125.png` | Vertical/Both disabled without a vertical canvas |
| `output-mode-controls-actions-100.png` | Controls dock with actions only |
| `output-mode-status-landscape.png` / `-vertical.png` / `-both.png` | status readout in each mode |
| `output-mode-layout-before-vertical.png` / `after-vertical.png` | same docks/sizes, canvas replaced in place |
| `output-mode-layout-both-narrow.png` | Both in a narrow window: stacked |
| `output-mode-settings-pending-100.png` | Settings control + pending row |
| `output-mode-sources-landscape.png` / `-vertical.png` | per-canvas eye, hidden on one canvas |

## 12. Notes

* The switch is drawn as a `Middle`-order overlay on the tab row; the tab painter reserves its width
  so the title ellipsises. The control itself is a real widget (focus, keys, accessible name); the
  painter only reserves space and cannot steal clicks.
* `ferrous-config-ffi`'s `output` schema is in `dcb3abe`.
* The egui shell is in soft maintenance; this is the owner-requested output-mode parity work.
