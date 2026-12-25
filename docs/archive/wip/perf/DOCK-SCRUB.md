# Dock scrub: one dock at a time

**Status:** measurement report; no fixes. **Written:** 2026-12-08.
**Harness:** [`tools/dock-scrub.ps1`](../../../../tools/dock-scrub.ps1); test-only hook `FERROUS_DOCK_SCRUB` in
`app/src/app.rs` (off by default, env-gated, logs what it applied, and does not write the layout back).
**Raw evidence:** `docs/wip/perf/dock-scrub-20261208/` (`dock-scrub.csv`, `dock-scrub.json`, `run.log`,
`raw/`, `shots/`).

## How the layout is stored, and why a hook

The dock tree is **`ui.layout` in the profile** (`%APPDATA%\Ferrous Studio\profiles\Default.json`): a
serialized `egui_stack` tree. Eframe's `%APPDATA%\Ferrous\data\app.ron` holds the window geometry,
zoom and scroll state, not the dock tree. Hand-editing the serialized tree to select one dock is not
practical, so the harness uses the env hook instead:

- `FERROUS_DOCK_SCRUB=scenes` opens only Scenes, `none` an empty tree, `all` every content dock,
  `all-except:stats,performance` the rest, `multiview` the separate multiview window, `link` is
  logged as not a dock.
- The hook replaces the tree at startup, logs `dock scrub: applied [...] preview_enabled=...`, skips
  `ensure_preview` and skips `Layout::store`, so the measurement layout is not persisted. Off by
  default; no user-facing path calls it.
- The harness records the exe SHA-256 at the start and refuses to launch if the build changes under
  it; a build/test lane (`cargo`/`rustc`) is waited out, and a running `ferrous.exe` is closed
  gracefully. One instance only.

## Method

- One fresh app launch per dock, fixed **1440x880 outer / 1424x841 client** window, preview disabled
  (enabled only for `vertical` and `all`). 20 s phase after a 3-6 s settle; the first second is
  discarded.
- Fixed 9-scene collection: Scene 1 is a live display capture; Scenes 2-9 are animated 1280x720 test
  patterns (so Scenes has rows and the multiview sheet has moving tiles).
- Per 1 s sample: the app's validated per-engine 3D (`tools/lib/gpu.ps1`, busiest 3D instance, with
  the discarded count), whole-card `nvidia-smi utilization.gpu`, per-engine 3D of **WebView2** and
  **DWM**, WebView2 process count and VRAM, process dedicated VRAM, working set, CPU, UI redraws/s,
  frame gap, and the app's own **`gpu busy ms/s (ui/compose/encode/other)`** plus `GPU per pass` lines.
- Screenshots at ~3 s and ~13 s. The two PNG hashes say whether anything changed while idle.
- In-app instrumentation status: the `gpu busy` line **has landed** and is used for every row except
  `multiview`, where the main window emits no `perf:` line (its cost is the per-engine 3D/card plus
  the multiview-sheet log; `gpu busy` is UNMEASURED there).

## Dock inventory (the brief's names vs this shell)

| brief name | this egui shell |
|---|---|
| `scenes`, `sources`, `controls`, `mixer`, `stats`, `performance` | real docks (`Dock::Scenes` …) |
| `tiktok-live-chat` | `Dock::TikTokChat`; **native egui, not WebView2** |
| `tiktok-live` | `Dock::TikTok` |
| `vertical-canvas` | `Dock::Vertical` |
| `multiview` | **not a dock**: a separate `Ferrous Studio Multiview` viewport |
| `link` | **not a dock**: Link rows live inside Stats/Performance |
| (extra) `browser` | `Dock::Custom(1)`, the actual WebView2 dock |
| (extra) `properties`, `soundboard` | real docks, included for completeness |

This matters for the suspect: the **TikTok chat panel in this shell is egui**, so it cannot explain a
WebView2 process. The actual WebView2 dock is the custom browser dock, measured separately.

## Results (one dock per launch; mean/max over the 1 s samples)

`gpu busy` is the app's own timestamp measurement per second (UI + compose + encode). `card` is the
whole card and includes DWM and every other process. The floor is the empty dock tree.

| dock | app 3D % | card % | WebView2 3D % / VRAM | DWM 3D % | process VRAM MB | working set MB | UI redraws/s | gpu busy ms/s | notes |
|---|---|---|---|---|---|---|---|---|---|
| **none (floor)** | 0.1 / 0.4 | 4 / 6 | 0 / — | 0.4 | 247 | 348 | 0.7 | **0.02 / 0.03** | empty tree; stable |
| preview (empty) | 0.2 / 0.6 | 4 / 6 | 0 / — | 0.4 | 253 | 351 | 1.3 | 0.05 / 0.07 | black preview canvas, “Preview disabled” |
| scenes | 0.1 / 0.4 | 4 / 4 | 0 / — | 0.4 | 226 | 347 | 0.6 | 0.02 / 0.03 | 9 rows; large empty fill |
| sources | 0.1 / 0.5 | 4 / 6 | 0 / — | 0.4 | 253 | 350 | 0.7 | 0.03 / 0.04 | 1 row; large empty fill |
| controls | 0.1 / 0.3 | 4 / 6 | 0 / — | 0.4 | 242 | 349 | 0.7 | 0.03 / 0.04 | empty header bar; wide buttons |
| mixer | 0.1 / 0.4 | 4 / 6 | 0 / — | 0.4 | 247 | 350 | 0.7 | 0.03 / 0.04 | loudness chip at far edge; strips centred |
| properties | 0.1 / 0.4 | 5 / 6 | 0 / — | 0.4 | 247 | 349 | 0.7 | 0.02 / 0.04 | one line; large empty fill |
| stats | 0.8 / 1.4 | 4 / 6 | 0 / — | 0.4 | 247 | 355 | 4.4 | 0.16 / 0.19 | system monitor poll starts |
| performance | 0.8 / 1.2 | 5 / 6 | 0 / — | 0.4 | 247 | 355 | 4.4 | 0.19 / 0.21 | **grid clipped at bottom** |
| tiktok-chat | 0.1 / 0.4 | 5 / 6 | **0 (native egui)** | 0.4 | 236 | 350 | 0.7 | 0.02 / 0.06 | not WebView2 |
| tiktok-live | 0.1 / 0.7 | 4 / 6 | 0 / — | 0.4 | 236 | 352 | 4.3 | 0.08 / **1.13** | startup/runtime spike |
| soundboard | 0.1 / 0.4 | 4 / 6 | 0 / — | 0.4 | 247 | 350 | 0.7 | 0.03 / 0.04 | pads in one top row |
| **vertical-canvas** | **10.9 / 17.8** | 7 / 8 | 0 / — | 0.7 | 386 | 366 | 30.2 | **2.79 / 2.82** | vertical canvas 0.02 ms/pass |
| browser (WebView2) | 0.0 / 0.2 | **8 / 10** | **0.9 / 0.9 — 36 MB** | 0.5 | 231 | 353 | 0.6 | 0.02 / 0.04 | 6 WebView2 processes; page animates |
| multiview (window) | 0.1 / 0.7 | 4 / 5 | 0 / — | 0.4 | 241 | 388 | 1.2 | **UNMEASURED** | 1x9 sheet, 0.0091 ms/tile; no perf line |
| **all (ceiling)** | **14.2 / 18.2** | 8 / 8 | 0 / — | 0.7 | 386 | 375 | 32.9 | **4.00 / 4.37** | 11 docks; vertical dominates |
| link | **BLOCKED** | — | — | — | — | — | — | — | no standalone Link dock; rows live in Stats |

**The WebView2 is not a large share.** The app's own 6 `msedgewebview2` processes read **0.9% 3D**
(max and mean) and **36 MB** dedicated VRAM; the app's `gpu busy` is **0.02 ms/s** and the app's UI
redraws **0.6/s** while the page animates in its own process. The card is 8-10% against a 4-6% floor,
but the named others are DWM (0.5%), ShellHost, explorer, StartMenuExperienceHost, SearchHost and the
pre-existing Edge WebView2 (pid 15216); the app's WebView2 is a small part of that. A per-sample row
from `dock-scrub.csv` (`browser`, 2.63 s): app3d 0.02, card 10, webview2_count 6, webview2_3d_max
0.92, webview2_vram 36.1, dwm 0.64, busy 0.03. The suspected TikTok chat is native egui (its row has
no WebView2 process and reads 0.02 ms/s, 0.1% 3D); the actual WebView2 dock is the custom browser
dock. If the owner's TikTok chat is the Qt shell's WebView2, that is a different lane and a different
harness; this report measures the egui shell.

**What dominates the app's own GPU cost:** the **vertical canvas** (2.79 ms/s, 2.77 above the floor,
10.9% 3D, 30.2 redraws/s, +139 MB process VRAM) and the **all-docks ceiling** (4.00 ms/s, +3.98,
14.2% 3D, 32.9 redraws/s). The other docks are 0.02-0.21 ms/s; the static empty fills are within
0.01 ms/s of the floor and are visual defects, not GPU ones.

## Visual pass: defects found (no fixes in this lane)

Screenshots are under `docs/wip/perf/dock-scrub-20261208/shots/<dock>-a.png` and `-b.png`. The
single-dock layout is full-window (1424x841 physical), so some spacing issues are full-width
artifacts; they are reported as seen.

- **Multiview (biggest defect):** the live tile sheet is **1x9**, a ~107 px-wide vertical strip
  centred in a 1000x640 window, leaving ~90% of the window black. Each tile is ~107x65 and the
  "Scene 2"…"Scene 9" labels cover more than half of the tile width; Scene 1 is a black tile. The
  sheet label says `1x9 · 9 tiles · 30 fps 0.0091 ms/tile`; the two screenshots are identical, so the
  sheet did not visibly animate in 10 s. It is not the 3x3 grid the window shape implies.
- **Performance Monitor:** the **third row of source cards is clipped** by the dock bottom; the
  ninth card is a sliver behind the status bar. There is no visible scrollbar. The 60 s graph is a
  large black block with a thin line at the bottom.
- **Vertical Canvas:** the 9:16 canvas is centred with large empty side gutters, and the 16:9
  display capture is letterboxed inside it with large black areas above and below; most of the
  canvas is black. The `60.0 fps` badge sits bottom-right.
- **Controls:** an **empty full-width bordered header** sits above “Start Streaming” with only
  gear/folder icons and no label. The primary “Start Streaming” CTA is centre-aligned while every
  secondary row (Start Recording, Replay, Save, Virtual Camera, More) is left-aligned. The lower half
  is empty.
- **Audio Mixer:** the “Loudness: no reading yet” label and the “Streaming -14” chip are at opposite
  edges (~1,300 px apart at this width). The three channel strips are centred with large empty side
  gutters; the static meters show no “no audio” placeholder.
- **Scenes / Sources / Properties / Soundboard:** content occupies only the top (Scenes 9 rows,
  Sources one row, Properties one line, Soundboard one row of pads); the rest is a full-surface
  gradient fill. No scrollbars needed; the fill is visually wasteful but costs ~0.00-0.01 ms/s.
- **Stats:** content ends around y=680 and the lower ~160 px is empty gradient. The GPU/System row
  separators are visually inconsistent (the GPU label has a rule; the System rows do too, the other
  GPU rows do not).
- **TikTok LIVE Chat:** the “Watching now” card and the gold “Diamonds” card have different widths
  and heights; the chat area is empty; the tab row (All/Chat/Gifts/Activity) is fine. Native egui, no
  WebView2.
- **TikTok LIVE:** the “Use TikTok for next stream” and “Mature content” labels and their toggles are
  at opposite edges (~1,300 px apart); the disabled “Go LIVE on TikTok” bar is painted in the red
  error colour, which reads as an error rather than a disabled primary action. The lower half is empty.
- **browser (WebView2):** the page fills the dock; the dock paints a full-surface `theme::bg()`
  rectangle behind the opaque WebView2 page (a redundant fill). The title bar is the only app-drawn
  part; the app does not repaint while the page animates.
- **All docks:** the synthetic all-open tree is unusable at 1424x841: tab labels clip to “Ce”,
  “Audio Mix”, “Properties”; Stats/Performance and both TikTok docks are squeezed and clipped with
  no scrollbars; the Vertical Canvas takes the bottom half. This is the harness's all-open split, not
  a user preset; the number is the ceiling, not a recommendation.
- **None (floor):** blank window with the app chrome; intended. **Preview (empty):** the black
  program canvas with “Preview disabled”/“Enable preview” and a `60.0 fps` badge; the black canvas is
  painted even when the preview is off. **Link:** no dock, no shot.

## What to fix, ranked (measured cost of each item)

1. **Multiview sheet layout (1x9 -> a fitted 3x3/full-window grid, labels outside tiles).** GPU cost
   is low (0.1% 3D; 0.0091 ms/tile, 9 tiles; app `gpu busy` UNMEASURED), so this is a usability fix,
   not a GPU budget item. It is ranked first because the feature is currently unusable at 1000x640.
2. **Performance grid clipping.** Add a scroll area or fit the source cards; the dock costs
   **0.19 ms/s** (0.17 over the floor) and 4.4 redraws/s; the fix is layout, no new GPU pass.
3. **Vertical canvas idle cost.** **2.79 ms/s, 2.77 above the floor; 10.9% app 3D; 30.2 UI
   redraws/s; +139 MB process VRAM.** Gate the vertical preview when the pane is not visible/active,
   or use the existing vertical-preview rate gate; this is the largest single dock saving.
4. **All docks open.** **4.00 ms/s, 3.98 above the floor; 14.2% 3D; 32.9 redraws/s; +139 MB;**
   vertical contributes 2.79, the other ten docks/chrome about 1.21. Use a preset and keep unused
   docks closed; the measured cost of the ceiling is 200x the empty floor.
5. **Stats and Performance polling.** **0.16 and 0.19 ms/s** (0.14/0.17 over the floor), 4.4
   redraws/s each; the system monitor poll is the added cost. Keep them closed unless watched, or
   pause the monitor when the dock is hidden (the app already has demand-driven system monitoring).
6. **TikTok LIVE startup spike.** Mean 0.08 ms/s but **max 1.13 ms/s** and 4.3 redraws/s; audit the
   runtime/network wake at dock open for a one-frame hitch. The mean is harmless.
7. **WebView2.** **0.9% 3D, 36 MB VRAM, 0.02 ms/s app, 0.6 redraws/s.** Not a large share; the
   suspected TikTok chat is native egui. No GPU fix needed for this budget; if desired, the browser
   dock's page can be paused when hidden (the WebView2 already has a covered/visibility path).
8. **Full-surface fills in empty docks (Scenes/Sources/Properties/Soundboard/Stats lower half,
   Controls/Mixer/TikTok lower half).** **0.00-0.01 ms/s** over the floor each; visual only, cheap in
   GPU. Size cards to content or stop painting the full-surface background if polishing.
9. **Wide-layout spacing in Controls/Mixer/TikTok.** **0.02-0.03 ms/s** each; visual only. Align
   primary/secondary rows, cap content width or use a grid so labels and toggles do not sit 1,300 px
   apart.
10. **Empty Preview when disabled.** **0.05 ms/s (0.03 over the floor)**, 1.3 redraws/s; the black
    program canvas and disabled button are painted anyway. Minor.

## Limits

- One run per row, 20 s, 1424x841 full-window single-dock layout; spacing defects at this width are
  not necessarily defects at the user's normal dock width.
- The whole-card `utilization.gpu` is an integer and includes DWM/ShellHost/explorer/other apps; the
  app's 3D is a scheduling counter and can read above the card (10.9/14.2 vs 7/8). The **`gpu busy`
  ms/s** is the app's own measured cost and the right column for dock deltas.
- The app's WebView2 processes are identified by this run's config/webview user-data folder; the
  pre-existing Edge WebView2 (pid 15216) is a separate process in the card and in the named list.
- The multiview row has no `gpu busy` line (the main window emits no `perf:` line in that state); its
  cost is the per-engine 3D/card and the sheet log. The multiview window's own UI redraws are not in
  the app log; the 1.2/s is the empty main window.
- `link` is not a dock in this shell; Link rows are inside Stats/Performance and are covered by the
  Stats row. A standalone Link dock, if one is added, needs its own row.
- The 9-scene collection uses animated test patterns; a real game/video source would raise the
  compositor and encoder costs, but no output is running in this scrub.

## Raw files

- `docs/wip/perf/dock-scrub-20261208/dock-scrub.csv` — one row per second, all columns.
- `docs/wip/perf/dock-scrub-20261208/dock-scrub.json` — per-dock stats, meta, window state.
- `docs/archive/wip/perf/dock-scrub-20261208/dock-scrub.md` — instrument-generated table.
- `docs/wip/perf/dock-scrub-20261208/run.log` — phase log, build-lane waits, exe hash.
- `docs/wip/perf/dock-scrub-20261208/raw/` — per-dock samples, app logs, dock status JSON.
- `docs/wip/perf/dock-scrub-20261208/shots/` — two screenshots per measured dock.

## Fix pass (visual defects 1-8)

**Written:** 2026-12-08, the polish lane. Re-captured with the same harness at
**`docs/wip/perf/dock-scrub-20261208-fix/`** (same 10 s phase, same single-dock layout; the app was
rebuilt from this change). The single-dock numbers are unchanged within noise (performance 0.21 vs
0.19 ms/s). The **all-docks** row is now **3.74 ms/s** (3.78 max) and **4.6 %** app 3D, down from
4.00 and 14.8 % — not a render change: the synthetic all-open tree no longer overlaps its leaves, so
the vertical canvas gets a smaller share of the window. It remains the only dock that costs anything.

**The multiview grid rule.** The live sheet fits the **cells' aspect** to the **window's aspect**.
For `count` tiles of aspect `cell_aspect` (the canvas's width / height) in an `area_aspect` window,
every `cols` in 1..=6 is tried with `rows = ceil(count / cols)`; the winner minimises

```
|ln((cell_aspect * cols / rows) / area_aspect)| + 0.12 * empty_cells
```

(letterboxing left by the grid, plus a charge for unused cells; ties keep more columns). On a 16:9
canvas in the 984x601 multiview window this is **3 x 3**; on a 9:16 canvas it is **5 x 2**, because
the cells themselves stay 9:16 rather than the grid pretending the canvas is landscape. The dock's
initial 1-column shape was a second bug: it was computed before any scene existed and never
recomputed when `set_tiles` arrived.

| # | defect | fix | file |
|---|---|---|---|
| 1 | multiview 1x9 strip, labels dominate tiles | aspect-fit grid rule (`MultiviewDock::fit_columns`); `set_tiles` recomputes the default shape on a count change; tile plates capped to 55 % width / 25 % height and elided with `…` | `app/src/docks.rs` (multiview), `app/src/app.rs` (`multiview_window`) |
| 2 | Performance cards clipped, no scrollbar | the card area already scrolls; egui's floating scroll bars were invisible at rest (`dormant_*_opacity` 0). The thumb now stays visible while content overflows (still `VisibleWhenNeeded`) | `app/src/theme.rs`, `app/src/docks.rs` (`dock_scroll`) |
| 3 | tab labels clip mid-glyph | the synthetic all-open tree put every narrow dock in overlapping leaves, so the next leaf's plate covered the title (that is what read as `Ce`). `Layout::replace_with` now keeps narrow docks in **one** tab strip and stacks wide docks below it; `TabPainter::tab_width` returns the style's equal-share floor so a long title is elided by the painter (max rows 1, `…`) inside the 20 pt close column, with the full name on hover | `app/src/layout.rs` (docks chrome lane, idle; taken here) |
| 4 | Controls empty bordered header | inside a dock the header row now carries a `CONTROLS` section label beside the gear/folder actions; the card sheen that drew the box is gone | `app/src/app.rs`, `app/src/theme.rs` |
| 5 | Mixer loudness label and chip 1,300 px apart | the target chip moved onto the verdict row, a `SPACE_M` gap after the sentence, with the sentence width measured against the chip | `app/src/mixer.rs` |
| 6 | TikTok labels and toggles at opposite edges | each toggle is grouped a 12 pt gap after its label instead of right-aligned across the card | `crates/ferrous-tiktok/src/dock.rs` |
| 7 | disabled `Go LIVE` painted red | disabled `big_button` uses the neutral control fill and weak ink; egui's 40 % disabled alpha carries the state, no accent | `crates/ferrous-tiktok/src/dock.rs` |
| 8 | empty docks painted a card surface | in-dock `theme::card()` no longer adds the glass sheen; the dock body's own film is the one surface (floating cards keep both) | `app/src/theme.rs` |

Screenshots: `docs/wip/perf/dock-scrub-20261208-fix/shots/` — `multiview-a.png` (3x3, small
labels), `performance-a.png` (visible thumb), `all-a.png` (one tab strip, full labels, separate
close columns), `controls-a.png`, `mixer-a.png`, `tiktok-a.png`, `scenes-a.png`, `sources-a.png`,
`properties-a.png`, `soundboard-a.png`.

Limits of this pass: the all-open strip at 1424 px is wide enough for every title, so the capture
shows full names rather than `…`; the elision is exercised by the `a_tab_title_that_does_not_fit_is_
elided_not_clipped` test at a 60 pt share. The 10 s capture has no pointer over a tab, so the
hover text (the tab's full title, from `TabPaint::title`) is not in a screenshot. There is still a
partial card row at the bottom of the Performance viewport while it scrolls, which is normal for a
scroll region and is now indicated by the thumb. The all-open capture has a Windows Firewall prompt
from the TikTok network helper over its lower-right; it is an OS dialog, not part of the dock
chrome.


