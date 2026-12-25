# L4 — dock polish (filters, multiview, link, performance, TikTok, soundboard)

Lane owner: ui-polish agent. Source of truth for the deltas: `PIXEL-AUDIT.md`
open items #5 (Link), #6 (Multiview), #7 (Filters), #8 (TikTok), #9 (Performance),
plus the mockups they cite — `docs/mockups/ui-editing-docks.html` §1 and §3,
`docs/mockups/ui-data-docks.html` §1–3, `docs/mockups/ui-tiktok.html` §2.

Files in this lane: `ui-qt/FiltersPanel.qml`, `FiltersDialog.qml`,
`FilterParamRow.qml`, `MultiviewPanel.qml`, `LinkPanel.qml`,
`PerformancePanel.qml`, `TikTokDock.qml`, `TikTokChatDock.qml`,
`SoundboardPanel.qml`, `SoundboardPad.qml`, `SoundboardPreview.qml`.
The Soundboard playback follow-up also touches `ui-qt/soundboardstore.h/.cpp`
and `ui-qt/main.cpp` (the store now takes the `EngineBridge`), plus
`crates/ferrous-ffi/src/soundboard.rs` and its export table — see
`SOUNDBOARD-PLAYBACK.md`. No shared kit file and no CMake.

## Filters — one chain surface, the dialog's design

`FiltersPanel.qml` was a 3×-taller card surface with the old full-width spin row
and no A/B block (audit #7). It is now the same design as `FiltersDialog.qml`,
not a second one: same 27 px chain row metrics, same power key, same A/B block,
same `FilterParamRow`, same staged-diff language.

| Was | Now |
|---|---|
| per-row card, `implicitHeight + 10`, 1 px border, 8 px radius | 27 px row (`grip 12 / key 24×20 / name / kind / 10 chevron`), radius 6, 2 px accent edge + 14 % wash when selected (mockup `.frow`) |
| every row's parameters inline, all rows open | one expanded block under the selected row; the chevron says which (`.frow .chev`) |
| enable was an "On/Off" button | 24 × 20 power key with the power glyph (`.fkey`); no switch |
| ↑ / ↓ / × buttons per row | grip is the only reorder affordance; drag + Alt+↑↓ |
| parameter = label over a full-width spin | `62 px name / rail / 52 px value` (`FilterParamRow`, `.param`) |
| no A/B | A/B split (A · ORIGINAL / B · FILTERED, 16:9, accent divider) with the dialog's honest "no preview frame" line |
| source name + id row, count row, add row, divider | one source bar (media, name, `n / max`, `+ Filter`), one hairline |
| presets in three stacked rows | one row (`Presets ▸`, combo, Load) + a disclosure for name/Save as/Delete/Import/Export |
| no empty state | hairline empty block: "No filters" + what a filter does + Add filter / Presets |

`FilterParamRow.qml` is rebuilt, so the dialog inherits the same grid: every kind
keeps the 62 px name column, int/float get a `FerrousSlider` rail plus a 52 px
right-aligned mono value cell (the mockup's `.v`: type-to-set kept, the unit
suffix flush against the number), bool/enum/text/path/color/rgb put their editor
in the rail cell. Writes stay staged and per-gesture (rail release, a settled
keyboard/wheel change, or the value cell's accept), so a drag never rebuilds
`filtersBridge.rows` under itself. The per-parameter `↺` reset moved into the
name cell (a glyph, not a 24 px button) so the 62 px column holds its width.
`FiltersDialog.rowHeight` is 27 px too, so the two surfaces cannot drift.

## Multiview — one header, presets, one-line tiles

| Was | Now |
|---|---|
| body title "MULTIVIEW" + status chip row + tiles/projectors row + rule (≈ 55 px of second title) | one 30 px header: `preview only`, config verdict, the four presets, tile/projector count (folded, hidden below 560 px), hairline. No body title. |
| no grid presets | `2×2`, `3×2`, `3×3`, `1+5` chips (`.dh .chip.ghost`), folded into a `Grid ▾` menu below 420 px |
| tile cards, `radius 0`, 2-line body with `P1-6 renders here` | `radius 3`, 2 px tally border and PGM badge in the mockup's `#ff4d6d`, label line only (`fit`); the dev copy is gone |
| 64 px tile cards with scene combo + fit combo + Mute + Remove + a LABEL row | 27 px one-line rows: number, editable scene combo, fit combo (68 px, 9 px mono), `MUTED` flag, row menu (`⋯`) |
| Mute / label / remove as inline controls | one shared popup per row: label overlay field, Mute/Unmute, Remove. The scene and fit stay on the row (they are what a tile is). |

`1+5` is present and **disabled**: `ferrous-multiview` plans a uniform
columns × rows grid (`grid.rs::plan`), so 1+5 has no honest implementation yet.
The chip says so on its tooltip instead of silently producing a 3×2. The panel
still computes no geometry itself — every rect is the bridge's.

## Link — row pitch, sparkline, one legend

| Was | Now |
|---|---|
| SENDER header 4 px right of the name column (`Item 10` + 4 px spacing) | lead cell is the row's 6 px dot; header x matches the name x |
| 27 px receiver rows (2-line name cell in a 22 px table row) | 38 px pitch (`Theme.scaled(38)`) |
| no bitrate history | `LAST 60 S` column, 54 × 13, 20 bars; the panel keeps its own 60-sample ring (1 Hz while visible) and draws no bar without a sample |
| five prose paragraphs in the footer | one 9 px legend row (healthy / degraded / failing / ‰ not % / 0 samples = no data / reset scope); the bridge's full threshold sentence is the legend's tooltip, so no threshold is re-typed |
| reset result in the footer prose | inline under the receiver list, amber only when it failed |

## Performance

* Frame chart: **5 gridlines** (was 3) at `max / ¾ / ½ / ¼ / 0`.
* **Peak callout**: a `peak N.N ms` chip with a 13 px leader over the tallest
  bar, drawn only when ≥ 10 frames were measured (the empty state still wins).
* **Counter targets**: each counter now reads `value  target N` (compose 1,
  copies 0, read-backs 0, skipped 0) and turns amber only above its target.
* The empty **"Per-source cost"** row is removed (the ABI has no per-source
  timing, so the row could never hold a number).
* The 186 px compact preset is untouched: same 152 px chart, same 104 px load
  graphs, same `visible: width >= 260` legend summary. Nothing added changes a
  minimum width.

## TikTok

* `TikTokDock`: the credential footnote moved out of the `Flickable` into a
  22 px dock footer, so a short dock scrolls the form and never clips the line.
  The form keeps its vertical scroll; `contentWidth` is the viewport width, so
  there is no horizontal axis at all.
* `TikTokChatDock`: a `gifts only` toggle in the handle row (the mockup's
  `.searchrow` chip). It filters the local feed (`kind === "gift"`), never the
  room; a `gifts only` pill in the feed header says the filter is on, and the
  row `visible`/`height` pair keeps the 60 px pitch with no holes.
* Still open by design (audit #8 first half): the signed-in model is browser
  OAuth, not the mockup's six-dash code — that is a crate capability, not a
  panel change.

## Soundboard

* Master meter 56 px → **92 px** (mockup `.meter{width:92px}`), scale and marks
  unchanged, still unlit with a `—` readout (the board's level is the Mixer's
  SNDBRD strip, not a second tap here).
* Empty slot: one **"+" / "drop a sound"** cell after the last pad, the mockup's
  `.pad.empty` affordance. Square pads unchanged (`aspect-ratio: 1`). The kit
  has no dashed stroke primitive, so the frame is the 1 px hairline.
* **Playback is real** (follow-up, `SOUNDBOARD-PLAYBACK.md`): a press calls
  `ferrous_soundboard_play` through `soundboardStore`; a momentary release calls
  `_release`; a toggle/latch stop re-issues the play with the stop-if-playing
  rule (the engine has no per-pad stop); **Stop all** calls `_stop_all`. The
  pad's green lamp is driven by `ferrous_soundboard_playing_json` polled at
  4 Hz by one timer in the store — not by a local timer and not one timer per
  pad. The panel's previous 1.4 s preview timer is gone: the editor's **Test**
  plays once and the poll clears the lamp when the clip ends.
* When playback can't happen (DLL predates the ABI, engine not running, file not
  resolved) the master row's hint line becomes the store's amber reason instead
  of the click hint, the Stop-all button carries the reason in its tooltip, and
  each pad repeats it in its tooltip/accessible description. Layout is
  unchanged: the 92 px meter, the empty slot and the pad grid are untouched.

## Soundboard playback wiring

| Piece | Behaviour |
|---|---|
| `SoundboardStore` | Persists the pad model exactly as before (same schema, same roles, `QSaveFile`), and resolves `ferrous_soundboard_*` from the already-loaded DLL with `QLibrary` (`PreventUnloadHint`, same as `MixerBridge`). A DLL without them leaves the pointers null and every action reports a reason. |
| Pad press | `holdMode` maps to the engine mode (momentary → Hold, toggle → Loop, latch → OneShot); `retrigger` maps to restart/overlap/stop-if-playing. |
| Pad release | Hold stops with `_release`. Toggle and latch-stop use the stop rule, deferred until the poll confirms the voice if the press is still starting (never "starts" a stopped pad). |
| Playback lamp | One 4 Hz `_playing_json` poll in the store while something plays; the timer stops when the list empties, so an idle board makes no calls. |
| File resolution | `soundPath`/`file`/`soundName` as an absolute path, else `sounds` / `assets/sounds` beside the exe, `%APPDATA%\Ferrous Studio\sounds` (or `FERROUS_CONFIG_DIR`), the repo's `assets/sounds`, then the engine's own `settings.soundboard.pads` by id/file name/display name. A miss is a named reason, not silence. |
| Ducking | `setDucking(db, channels)` calls `ferrous_soundboard_set_ducking`; live-only, persistence stays `settings.soundboard.duck_db/duck_channels`. No control is added to the dock yet. |

## Verify cases to run

| Case (Main.qml `verifyStep`) | Asserts |
|---|---|
| 353–356 (component migration 2/8, multiview) | no stock control; shared controls present; fit combo model `contain/cover/stretch`; editable scene combo keeps `editText` |
| 377–380 (component migration 8/8, filters) | no stock control; shared controls present; `Preset name` field found and holds a set; `filtersPresetCombo` enabled iff a preset exists, placeholder hint iff none |
| 381 (whole-shell audit) | no stock control in any dock, now including the filter rail (`FerrousSlider`) and the multiview row popup |
| Filters evidence block | `filtersPanel.addMenuModel()` is still the flat category/kind projection |
| 88* multiview evidence | geometry/config JSON and float/dock cycles |
| 271–276 Link | fixture rows, per-mille columns, reset + inline result, empty state |
| 71–75 Performance | the three themes at the 720×860 float (`graph` line, stage report, encoder summary) |
| 40–42, 44 TikTok | settings round-trip, chat rows, restore |
| 35–39 Soundboard | pads, press, editor, restore (the press now queues real playback; the capture is unchanged because the fixture names resolve to `assets/sounds` only when the shell runs from the repo root — otherwise the pad shows the reason and the lamp stays off) |
| a11y soundboard case | the grid keeps exactly one Tab stop (the new empty slot is a TapHandler, not a focus stop) |

Smoke that covers the whole lane: `--verify-smoke --verify-from 353 --verify-to 380`
plus the 88/271/71/40/35 blocks in the full run.

### How this lane checked its own work

No build, no `ferrous_qt`, no git (lane rules). What did run, against the real
component files:

* `qmlcachegen` (Qt 6.8.3, `-I ui-qt/build` for the `FerrousShell` qmldir) on all
  nine files: 0 warnings, 0 errors each — property names and types resolve
  against the real `Ferrous*` components and `Theme`.
* `qmllint`: no syntax errors (only the expected unresolved-singleton noise).
* A standalone `qml.exe` harness in a temp directory (the real `ui-qt/*.qml` +
  `ui-qt/icons` copied out, stub bridges, Basic style, software backend) that
  instantiated the panels and grabbed PNGs. That caught one real defect the
  compiler cannot: `ScrollBar.horizontal.policy` on a bare `Flickable` is a null
  object (`TikTokDock`), fixed by dropping the line. The captures confirm the
  27 px chain rows, the 62/rail/52 parameter rows (values `1.05` / `1.12` / `0°`
  readable), the single multiview header with its presets, the 27 px tile rows
  (`contain` / `cover` fully readable), the 38 px receiver rows with the one-row
  legend, the 5-line frame chart, the gifts-only filter, and the 92 px meter
  with the empty pad slot.
* Soundboard playback follow-up: `qmlformat.exe` (Qt 6.8.3) parsed
  `SoundboardPanel.qml`, `SoundboardPad.qml` and `SoundboardPreview.qml` with
  exit 0. No build, no `ferrous_qt`, no cargo (lane rules); the Rust and store
  compile paths are covered by the steps in `SOUNDBOARD-PLAYBACK.md`.

## Risks

* **Soundboard file resolution is a search, not a picker.** The pad document
  keeps its `soundName` format; the store resolves it against the starter-sound
  directories and the engine's own pad list. A pad whose name matches nothing
  shows an amber reason and does not play. A future browse/pick action should
  write an absolute `soundPath`, which `resolvePadFile` already prefers.
* **Soundboard stop is a play with the stop rule.** The engine has release
  (Hold) and stop-all but no per-pad stop, so a toggle/latch stop re-issues the
  play with `STOP_IF_PLAYING`. That call *starts* a pad that is not playing, so
  the store only sends it for a pad the poll (or the 2 s grace) believes is
  sounding, and defers it to the next confirm when the first press is still
  decoding. It is bounded, not racy-free against a sub-250 ms double press.
* **Soundboard decode failures are engine logs.** `ferrous_soundboard_play`
  returns "queued", not "decoded"; Media Foundation has no Ogg Vorbis decoder.
  The store reports a missing/unresolved file, but a corrupt WAV shows only the
  engine's warning and no lamp.
* **Filter rail commit timing.** The rail writes on release (or 140 ms after a
  settled keyboard/wheel change) and `FilterParamRow.lastCommitted` suppresses
  the reload echo, so a `rows` rebuild cannot stage an edit nobody made. The
  52 px value cell parses and clamps what is typed before staging; a rejected
  entry snaps back to the schema's current value.
* **Multiview drag-reorder is not implemented** for tiles (the mockup's grip
  column is the number + menu); ordering still comes from the bridge's indices.
* **1+5** is disabled with the reason, not faked.
* **A/B frames** in the dock are structural only: `FiltersBridge` exposes no
  before/after frames, so the block says "No preview frame for this chain yet."
  (same line the dialog shows).
* **Link sparkline** is a panel-local 60 s ring, not an engine history: it is
  empty in a still capture and fills at 1 Hz while the dock is visible. It never
  draws a bar for a sample it did not see.
* **TikTok gifts-only** filters the local list only; the room, counters and
  moderation are untouched.
* Rows with long parameter labels still elide inside the 62 px column (the
  schema's own labels are short); the value cell shows ~5 mono characters at
  52 px, which is the mockup's own budget.
