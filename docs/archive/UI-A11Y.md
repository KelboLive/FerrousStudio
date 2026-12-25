# Accessibility pass: colour is never the only cue

Binding rule, for every surface in `app/`:

> **Colour is never the only cue.** Every colour state (green/amber/red, selected tint, warn ink)
> has a word, a glyph, or both, **and** the state is in the accessible name (`WidgetInfo`).
> A colour that duplicates a word or a number the row already shows is emphasis, not a state.

The scan was done on the shared tree on 2026-12-08 over the files this lane owns
(`theme.rs`, `app/status.rs`, `app/dialogs.rs`, `docks.rs`, `app/scenes.rs`, `app/controls.rs`).
`app/settings_ui.rs`, `app/mod.rs`, `app/preview.rs` and `app/sources.rs` are other lanes; the Sources
row was the pattern this pass copies (a marker in a fixed gutter, the state word in the name, the
neighbouring slots unchanged).

Verdicts: **fixed** = a word/glyph + accessible name were added; **fine (word)** = the text already
changes with the state; **fine (value)** = the number itself is the cue and the colour only
emphasises it; **fine (shape)** = a non-colour shape changes too; **residual** = a known gap, stated
rather than hidden.

Line numbers are from the scan; each row names the function or row so it can be re-found after edits.

## Audit

| # | cue | where | verdict | fix / why not |
|---|---|---|---|---|
| 1 | Status bar `output` mode turns warn while a live output defers the change; the value text was identical in both states | `app/status.rs:258-274` | **fixed** | deferred appends `· next start`; healthy text unchanged |
| 2 | Status bar `lagged` count | `app/status.rs:281-296` | fine (value) | `0` vs `3` is the reading; hover names "lagged frames" |
| 3 | Status bar encoder `0.94x` speed turns warn below 1.0x | `app/status.rs:301-319` | fine (value) | the figure is the cue; its hover says "below 1.0x means the encoder is overloaded" |
| 4 | Status bar `dropped` count | `app/status.rs:371-393` | fine (value) | `0` vs `N`; the hover splits recording/stream |
| 5 | Status bar loudness verdict | `app/status.rs:350-370` | fine (word) | "on target" / "N LU under target" / "N LU over target" |
| 6 | Status bar link `reconnecting` / `offline` | `app/status.rs:399-422` | fine (word) | the value is the word |
| 7 | Stats `Missed frames` red/green (pill above zero) | `docks.rs:602-614` | fine (shape) | `0` vs `N` plus a pill vs a plain label; the row is named "Missed frames" |
| 8 | Stats bars: CPU, Frame time, GPU, System CPU, System memory cross hidden thresholds (50/80, 70/100, 80/95, 70/90, 80/92) | `docks.rs:622-631, 1659-1722` | **fixed** | caption gains `· high` / `· very high`; the accessible name carries the word |
| 9 | Stats `GPU priority` | `docks.rs:1694-1696` | fine (word) | "limited (not administrator)" |
| 10 | Stats `Other encoders` red list of program names | `docks.rs:1697-1699` | **fixed** | value gains `· sharing the encoder` |
| 11 | Stats `GPU clock` red when low for the load | `docks.rs:1700-1709` | **fixed** | value gains `· low clock` |
| 12 | Stats `Recording time left` red under 30 min | `docks.rs:1733-1740` | **fixed** | value gains `· low` |
| 13 | Stats overall health pill | `docks.rs:1744-1754` | fine (word) | "Struggling" / "Under strain" / "All smooth" |
| 14 | Outputs table: status cell | `docks.rs:1809, 1849` | fine (word) | "Reconnecting" / "Live" / "Off" / "Down" |
| 15 | Outputs table: `Skipped (encoder)` and `Speed` tinted by threshold | `docks.rs:1816, 1818, 1855, 1856` | fine (value) | the number and its percentage/below-1.0x are the readings; the column heads name them |
| 16 | Audio buffers row turns warn above 50 ms | `docks.rs:1884-1892` | **fixed** | value gains `· high` |
| 17 | Link `Send queue` tone (red over budget, amber after a cut) | `docks.rs:1143-1227` | fine (value) | "N of M KB" plus "peak N KB/client · N budget cuts" states the comparison |
| 18 | Link `Hand-off latency` amber/red | `docks.rs:1314-1330` | fine (word) | the note changes to "over target (p95 < 150 ms)" |
| 19 | Link `Decode failures` red | `docks.rs:1348-1362` | fine (word) | the note changes to "the decoder returned no picture" |
| 20 | Link `Decode backlog` amber | `docks.rs:1363-1373` | fine (value) | `0` vs `N`; the note says "decoder busy · not an error" |
| 21 | Link `Ring memory` amber past the bound | `docks.rs:1374-1380` | fine (value) | "N pictures · M MB" + "bound: <= 33 pictures" |
| 22 | Link `Orderer stalls` amber | `docks.rs:1381-1391` | fine (value) | `0` vs `N` ("skipped sequence(s)") |
| 23 | Link `Audio drops` red | `docks.rs:1387-1405` (receiver rows) | fine (value) | "N chunks · N ms", 0 vs N |
| 24 | Link `Unexpected disconnects` amber | `docks.rs:1449-1459` | fine (value) | `0` vs `N` |
| 25 | Sender `Skipped · newest wins` / `queue full` | `docks.rs:1242-1257` | fine (word) | the values are numbers and the hovers say which event; no colour |
| 26 | Performance card total cost tinted by level | `docks.rs:2380-2385` | **fixed** | total gains `· high` / `· very high` |
| 27 | Performance card stage figures (Capture, Compositing) tinted | `docks.rs:2339-2354, 2392-2404` | **fixed** | label gains ` !` (tight 3-column cell), the word on hover and in the accessible name |
| 28 | Performance history sparklines | `docks.rs:2435-2450` | fine (word) | each graph has its own "CPU…" / "GPU…" caption |
| 29 | Multiview status chips | `docks.rs:3023-3047` | fine (word) | "live tile sheet" / "programme" / "schematic" |
| 30 | Multiview waiting reason warn | `docks.rs:3092-3100` | fine (word) | the reason text itself |
| 31 | Preflight severity `⛔` / `⚠` glyph, red/amber, icon announced as the glyph only | `app/dialogs.rs:975-981` | **fixed** | the icon's accessible name is "error" / "warning"; the glyph stays |
| 32 | Import report "Everything was imported." green | `app/dialogs.rs:443-454` | fine (word) | the sentence is the state |
| 33 | Toast success/error rail | `app/dialogs.rs:842-879` | fine (word) | the toast text differs (an error says what failed) |
| 34 | Audio properties echo warning | `app/dialogs.rs:698-703` | fine (word) | "…will echo." |
| 35 | Controls lifecycle line warn | `app/controls.rs:485-499` | fine (word) | the text says "stopped with error" |
| 36 | Controls LIVE/REC pills, Start/Stop labels | `app/controls.rs:207-220, 223-268, 344-351` | fine (word) | the label changes with the state |
| 37 | Scene row live `●` / transition `⇄` | `app/scenes.rs:98-102` | fine (glyph) | the glyphs are the cue; named in the accessible name |
| 38 | Preview rate / vertical detail selection | `docks.rs:55-93` | fine (shape) | the selected widget reports its selected state and egui draws the selection, not only an ink change |
| 39 | `theme.rs` | — | no cue | tokens only |

## Added words and glyphs (exact strings)

| surface | healthy (unchanged) | state |
|---|---|---|
| status bar `output` | `Landscape · 1 session` | `Landscape · 1 session · next start` |
| stats bar caption (CPU, frame time, GPU, system CPU/memory) | `40% of one core` | `40% of one core · high` / `· very high` |
| stats `Other encoders` | `OBS, NVIDIA Share` | `OBS, NVIDIA Share · sharing the encoder` |
| stats `GPU clock` | `210 of 2100 MHz` | `210 of 2100 MHz · low clock` |
| stats `Recording time left` | `~2 h 00 min` | `~0 h 10 min · low` |
| audio buffers | `12 ms queued` | `62 ms queued · high` |
| performance card total | `5.50 ms total` | `8.00 ms total · high` / `20.00 ms total · very high` |
| performance card stage (tight cell) | `Capture` | `Capture !`, hover "high: past this stage's time threshold.", announced "Capture, high" |
| preflight severity | — | `⛔` announced "error", `⚠` announced "warning" |

Every one of these carries its word in the accessible name as well: `stat_row`/`stat_bar_row` announce
`"{label}: {value}, {note}"`, the status bar gives every painted token a hover node named by its own
text, the preflight icon is named by its word, and the performance stage is named `"{label}, {word}"`.

**Geometry.** None of these fixes adds a column or a fixed slot. Each word/glyph is a suffix inside a
value, caption or label that already existed (or, for the preflight row and the performance stage, only
in the accessible name and hover). The healthy strings are byte-identical, so a healthy row's text and
width are unchanged; the fixed neighbours (a stat row's label and bottom hairline, the performance
card's three equal columns, the status bar's right-anchored encoder group) do not move. The Sources
row's reserved-gutter pattern was not needed here.

## Residuals

* **Stat rows with a value that is itself the state** (audit 2, 4, 15, 20-24): the number changes and
  the colour emphasises it. The hover names the unit, the budget or the threshold. Adding a word per
  row would duplicate the number and widen every row; this pass leaves them and states the rule here.
* **Performance stage tints** are a per-card breakdown; the glyph marks a stage past its own
  threshold, but the glyph's position (after the stage name) is not a legend. Reading "Capture !"
  as "high" needs the hover or the screen-reader name. `[needs NVDA]`
* **Charts and sparklines** encode magnitude as height; colour only separates CPU from GPU, and each
  graph is labelled.

## What still needs a screen reader `[needs NVDA]`

These are implemented and unit-tested for the strings, but only a real screen reader can confirm the
announcement order and that no state is read twice or dropped:

* The status bar is painted, not widget-per-token: each token is now a hover node named by its own
  text (the state words included). Confirm the bar's tokens are read in visual order and that "next
  start" is heard. `[needs NVDA]`
* Stat rows: the row's `WidgetInfo` names the label, and the value/caption are separate labels.
  Confirm a screen reader reads "Audio buffers, 62 ms queued high" as one item rather than skipping
  the value. `[needs NVDA]`
* The preflight icon is a label with the accessible name "error"/"warning"; confirm it is not read as
  a punctuation glyph. `[needs NVDA]`
* Performance stage glyph `!`: confirm the announced name ("Capture, high") is used rather than the
  literal punctuation. `[needs NVDA]`

## Verification (no app launch)

```powershell
cargo test -p ferrous
cargo clippy -p ferrous --all-targets --no-deps -- -D warnings
cargo fmt --all -- --check
```

The tests assert the visible strings (and the accessible-name strings), not colours:
`the_status_bar_says_when_a_mode_change_is_deferred`, `bar_thresholds_have_words`,
`audio_buffer_says_high`, `the_gpu_rows_say_what_is_wrong`, `performance_cards_say_high`,
`preflight_cues_carry_a_word`.
