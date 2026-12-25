# UI polish: the mixer (`app/src/mixer.rs`)

Lane report for the mixer only. The language is `docs/archive/UI-POLISH.md`; this file records what the
mixer did with it, the arithmetic that had to hold, and the parts that are somebody else's file.

Files: `app/src/mixer.rs` (drawing/layout only) and this note. `theme.rs`, `app.rs`, `docks.rs`,
`settings_ui.rs`, `crates/**` and `ui-qt` were read, never edited.

**No behaviour change.** The ballistics (`DECAY_DB_PER_S`, `HOLD_S`, `CLIP_S`, `RMS_TAU_S`,
`FADER_TAU_S`), the cubic fader curve, the -60..0 dBFS mapping, the traffic-light ramp and its six
stops, the clip latch, `needs_frame`/`MeterWake`, the loudness verdict rules and the limiter's
demand-driven repaint are untouched. Their tests are unchanged and still pass.

---

## 1. The strip is one grid now

Before, the header height was the measured height of the wrapped name (one or two lines), so a long
channel name pushed that strip's mute/solo row and fader down while its neighbours stayed put, and the
fader wrap was split with ad-hoc `min/max` guards. The strip is now a pure layout function,
`strip_layout(rect) -> Option<StripLayout>`, and the drawing consumes **only** that.

Rows (fixed, top to bottom):

| Row | Height | Notes |
|---|---|---|
| name | 20 | one line, semibold: the whole name at `TYPE_BODY` (12); if it does not fit, the whole name at `TYPE_MICRO` (11); only if even micro does not fit, a micro line with `…` (trailing space trimmed). Never two lines, never a half-word at body. |
| gap | 4 | `theme::SPACE_XS` |
| controls | 20 | mute `M`, solo `S`, monitor in three 20 pt keys, 4 pt apart |
| gap | 8 | `theme::SPACE_S` |
| rack | elastic | fader + dB scale + meter (below) |
| gap | 8 | `theme::SPACE_S` |
| readout | 16 | `0.0 dB` in mono `TYPE_MICRO`, right-aligned |

Columns in the rack, left to right — **fader, scale, meter**:

| Column | Width | Notes |
|---|---|---|
| fader | 20 (`FADER_COL_W`) | a 20 pt hit area with the 14 pt thumb centred, never elastic |
| gap | 8 (`FADER_SCALE_GAP`) | the thumb's right edge is 11 pt from a scale label |
| scale labels | 20 (`SCALE_COL_W`) | right-aligned labels, `0` … `-60` |
| gap | 4 (`SCALE_GAP`) | the ticks live in these 4 points, so the labels are exactly 4 pt from the meter |
| meter | 17 (`METER_COL_W`) | two 7 pt bars and a 3 pt gutter, never elastic |

The order is deliberate: the scale describes the **meter**, so it sits between the fader and the
meter with its labels hard against the meter (4 pt) and a full 8 pt of air from the fader's column.
The thumb is 14 pt inside a 20 pt column, so the nearest label is 11 pt away — the scale cannot read
as the fader's ruler, and the fader's readout lives under the rack, not in the scale column.

The rack block is centred in the card, so every strip of the same width has identical internal
spacing. Because every row above and below the rack is fixed, two strips of **different heights** put
their fader top, meter top and control row on the same pixels (`faders_line_up_whatever_the_strip_height`).

**Minimum strip width is now 85 pt** (`STRIP_MIN_W`, was 56) and that is arithmetic, not taste. The
header's three 20 pt keys with two 4 pt gaps need `8 + 20 + 4 + 20 + 4 + 20 + 8 = 84`; the rack needs
`8 + 20 + 8 + 20 + 4 + 17 + 8 = 85`. The wider one is the floor; both are asserted at compile time
(`const { assert!(…) }`). `strip_width()` still clamps, and the app's call `strip_width(86.0)` is
unchanged.

## 2. dB scale

The scale used to be six labels placed on the **fader's cubic gain taper**, beside the fader and
before the meter, in 8 pt type on an 18 pt column. It now describes the **meter**, which is what the
numbers mean:

- labels `0, -10, -20, -30, -40, -60`, mono `TYPE_MICRO`, right-aligned in the fixed 20 pt column;
- a consistent `SPACE_XS` (4 pt) gap from the label's right edge to the meter column, with 3 pt ticks
  drawn in that gap;
- positioned by `db_to_meter`, so `0` is at the top of the bars and `-60` at the bottom;
- a function of the meter column's rect alone: **a moving bar cannot reflow it**, and the horizontal
  meter's numeric readout no longer decides which scale labels are drawn (it used to;
  `the_horizontal_meter_reserves_a_fixed_peak_column`);
- `0` is always `0`, never `-0` (`format!("{:.0}", -0.0)` prints the latter), and the floor is spelled
  `-inf` (`scale_label`, tested).

On very short cards (< 96 pt of bar) labels drop to every 20 dB so two numbers cannot collide.

## 3. Meter and tick

The measured parts are untouched: the blended stop table (`RAMP`), `meter_colour`, the 2 pt
near-black peak-hold tick (`theme::peak_hold_tick()`), the hold/decay/ballistics and the clip latch.
Polished only:

- the well: `theme::radius_control()` capped at half the bar, one 1 pt `line_soft()` inner edge
  (`bar_radius`, `gradient_meter`, `bar`);
- the spacing between fader and meter is now the scale column: 8 pt of air, then the 20 pt labels,
  then the 4 pt tick gap (above);
- the clip lamp is part of the meter's hit area (`clip.min .. bars.max`), so its tooltip/context
  target is the same as the meter's, and it is the full meter-column width above both bars. In
  `theme::patterns()` mode a lit lamp is also hatched, so "clipping" is not colour alone. Its
  accessible sentence still says `clipping` / `not clipping` (`meter_sentence`).

## 4. Fader

- Thumb is one fixed size in every strip (14 × 10 vertical, 10 × 14 horizontal); it no longer grows
  12 % under the pointer, so neighbouring faders never look like different controls.
- States from the tokens: rest → `theme::hover_fill()` on hover (6 %), `theme::pressed_fill()` while
  held, `theme::focus_ring()` (2 pt accent) when focused, `theme::disabled()` (40 %) when the UI is
  disabled. Track, unity notch, fill colour and the 14 pt travel mapping are unchanged.
- The value readout under the fader is mono `TYPE_MICRO`, tabular, and right-aligned to the meter
  column's right edge, so `-inf dB`, `0.0 dB` and `+6.0 dB` all grow leftwards and nothing under the
  fader moves while dragging. The old shrink-to-`0.0`-without-unit fallback is gone: at 85 pt the
  full string fits.

## 5. Master / loudness block

- The verdict owns a fixed 16 pt row. `Loudness: no reading yet` and
  `Loudness: 12 LU under target  (reading -12.3 LU)` share one baseline, and the first reading cannot
  push the limiter row down. The sentence carries one unit — `N LU under target` / `N LU over target`
  — and the parenthetical is the signed reading in LU; `on target` and `no reading yet` are unchanged.
  When the dock is too narrow for the parenthetical (226 pt at the narrowest dock: the full line is
  252 pt, the sentence 153 pt at 12 pt), the parenthetical is dropped rather than cut, so a number is
  never shown in half; the hover and Details still carry it.
- The peaks chip is right-aligned to the block edge, the same edge as the target chip (it used to sit
  at the left end of its own row).
- The `LIMITER` row is 20 pt tall (the same key height as the strip controls) with `LIMITER` and the
  `-3.2 dB` value together at the **left** in mono `TYPE_MICRO`, 8 pt apart, the 4 pt well with its
  warn→live fill and 1 pt `line_soft()` edge below, and `SPACE_S` (8 pt) above it — the same rhythm as
  the verdict, chips and Details. The value is the *current* reduction, so it sits where the bar
  starts filling; right-aligning it to the dock edge (the previous placement) made it read as the
  gauge's 12 dB end and, on a wide dock, left it hundreds of points from its label. Fraction, ramp,
  ceiling text and the demand-driven 33 ms repaint are unchanged.
- Loudness meter, target band and notch: geometry untouched apart from the token radius on its well.

## 6. Channel header

One 20 pt control row: `M`, `S`, monitor. Each is a 20 × 20 hit area (was 22 × 22 for M/S and a
16 pt icon at the bottom of the strip). Active state is a fill **plus** ink (`theme::on(colour)`), not
colour alone, and in `theme::patterns()` mode the active fill is hatched as well. Hover is
`theme::hover_fill()`, focus is the 2 pt `theme::focus_ring()`, disabled is 40 % and shows no hover.
The accessible names (`… mute`, `… solo`, `… monitoring`) are unchanged.

## 7. Groups / collapse — owed to `app.rs`

The collapsed-group header is drawn in `app.rs` (`group_header_horizontal`, `group_header_vertical`),
which this lane must not edit. `mixer.rs` now exports the numbers the shell needs:
`STRIP_NAME_H` (20), `STRIP_CONTROL_H` (20), `TOGGLE` (20). The one-line adoption for the shell lane:

- horizontal group row: wrap the row in `ui.spacing_mut().item_spacing.x = theme::SPACE_XS;` and give
  the chevron its own 20 × 20 slot (not `small_button`, whose height follows the text style), then
  the M key from `mixer::mute_button` at `mixer::TOGGLE`;
- vertical (expanded) group tile: draw the chevron at `rect.top() + mixer::STRIP_NAME_H / 2` and the
  name after it, so it sits on the same line as a strip header.

Until that lands the group header is the only row in the mixer that does not follow the strip grid.

## 8. Narrow dock and height

The app's vertical layout allocates `mixer::strip_width(86.0)` = 86 × h at h ≥ 240, two per row inside
the horizontal `ScrollArea`. Modelled at the narrowest dock this file has evidence for (~250 pt, the
comment the old code carried; no minimum is *enforced* anywhere in `mixer.rs`):

- dock body = 250 - 2 × `theme::pad()` (12) = 226; two strips + one 4 pt gap = 176, so 50 pt spare;
- each strip keeps its 8 pt card padding: inner = 70 pt;
- the control row needs 68 of those 70 pt; the rack needs 69 of 70 (centred, 0.5 pt each side);
- at the strip floor (85 pt) the inner is 69 and the rack is exactly 69; the control row is 68 of 69;
- the readout's right edge is the meter column's right edge, 0.5–2.5 pt inside the inner edge.

**Height.** `app.rs` allocates each strip `max(dock body height, 240)`, so the smallest strip the app
draws is **240 pt tall**. Inside it: 8 pt padding, 20 name + 4 + 20 controls + 8 = 52 pt above the
rack, the 8 pt gap and the 16 pt readout below it, leaving a **148 pt rack** (144 pt of bar). The
`0.0 dB` line therefore sits at y 216–232, fully inside the 240 pt card. `strip_layout` still returns
a complete grid for any card ≥ 108 pt tall (the rack shrinks; the fixed rows do not), so a caller that
passes less than 240 keeps every row inside the card too. If the *dock body* is shorter than 240, the
app's `.max(240.0)` makes the card taller than the viewport and the dock clips its bottom — the
readout is the first thing lost. That is a one-line shell-lane change (`max` → the available height,
letting the rack shrink), not a mixer one.

If someone hands `strip()` a card under `STRIP_MIN_W`, `strip_layout` returns `None`, `strip()` draws
only the card and returns no controls — it never draws through itself.

The horizontal (list) layout gets the width the dock gives it (~236 pt at the narrowest). Its meter
row is 26 pt tall in `app.rs`; to put 11 pt labels at a 4 pt gap inside it the two bars are now 4 pt
thick instead of 6, which is the only visual trade in this change. If the owner prefers 6 pt bars,
`app.rs` must allocate 32 pt for that row.

## Tokens

Used, all existing in `theme.rs`:

`theme::SPACE_XS`, `theme::SPACE_S` (spacing); `theme::radius_control()`, `theme::radius_card()`;
`theme::TYPE_MICRO`, `TYPE_BODY`; `theme::hover_fill()`, `theme::pressed_fill()`,
`theme::focus_ring()`, `theme::disabled()`; `theme::patterns()`, `theme::line_soft()`,
`theme::border()`, `theme::muted()`, `theme::faint()`, `theme::on()`, the meter colours and
`theme::peak_hold_tick()`.

Local fixed metrics deliberately not on the spacing scale (they are component sizes, not gaps):
`METER_W` 7, `METER_GAP` 3, `METER_COL_W` 17, `FADER_COL_W` 20, `SCALE_COL_W` 20,
`FADER_SCALE_GAP` 8, `STRIP_NAME_H`/`STRIP_CONTROL_H` 20, `STRIP_DB_H` 16, `METER_READOUT_W` 32, the
3 pt clip lamp and the 4 pt limiter well. The 20 pt M/S/monitor key is **`theme::strip_key()`**
(`mixer::TOGGLE` aliases it, so the header row and `STRIP_MIN_W` cannot drift). `meter_bar()` is still
the mixer's own; the mixer does not ask for a new colour.

## Verification

Run on the shared tree on 2026-12-08 once the sibling lanes' files compiled again (they were being
edited while this lane worked; every failure seen in between was in `app.rs`/`settings_ui.rs`, never
here):

```powershell
cargo check -p ferrous                                       # ok, no warnings from mixer.rs
cargo test -p ferrous mixer                                  # 37 passed, 0 failed (302 filtered)
cargo clippy -p ferrous --no-deps --all-targets -- -D warnings   # clean
cargo fmt --all -- --check                                   # clean
```

While those files were mid-edit the same three commands were also run in a detached worktree at
`HEAD` with only this `mixer.rs` and the sibling's `theme.rs` copied in: `cargo test -p ferrous`
there was 334 passed / 0 failed, which is the evidence that nothing outside the mixer changed
behaviour.

New tests (all pure geometry, no UI): `one_grid_is_shared_by_every_strip_width`,
`the_control_row_holds_three_keys_without_overlap`, `faders_line_up_whatever_the_strip_height`,
`two_strips_fit_the_narrowest_mixer_dock`, `the_scale_labels_every_ten_db_and_handles_zero_and_silence`,
`the_horizontal_meter_reserves_a_fixed_peak_column`.

## What needs a screenshot

Nothing here launches the app (four lanes share the single-instance lock). Read these on screen:

1. **Narrow dock (the one that matters).** Drag the Audio Mixer dock to its narrowest: two strips at
   86 pt, 8 pt card padding visible on all four sides, the scale labels 4 pt from the meter, the
   `0.0 dB` readout inside the card, nothing clipped mid-glyph or overlapping. Then a single-strip
   dock and the horizontal (list) layout at the same width — its 11 pt scale labels must not be cut by
   the 26 pt row.
2. **Fader alignment.** Four channels, one with a long name: whole name at body, whole name at micro
   for the long one, and every mute row, fader top and meter top on the same line.
3. **States.** Mute on/off, solo on/off, monitor on/off: does the fill + ink read as on without
   relying on hue? In `patterns` mode, does the hatch read on the active key and on a lit clip lamp?
   Fader rest/hover/pressed/focus (2 pt accent).
4. **No layout jump.** Loudness block with no reading, then with a reading: the limiter row must not
   move; peaks chip right edge flush with the target chip.
5. **Readout stability.** Drag a fader from +6 to -inf: the number's right edge must not move.
6. **Three shells.** Graphite / Studio Glass / Broadcast: same geometry (6 pt controls, 10 pt card),
   only colour differs; the meter ramp is unchanged in all three.
