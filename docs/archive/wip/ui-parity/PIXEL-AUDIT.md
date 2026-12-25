# 1:1 pixel audit — measured record

Reference renders are the mockups in `docs/mockups/*.html` (CSS is the spec) and the rendered
`ui-qt/build/verify/mockup-frame.png` (1440x727, 1 px presentation frame). Build captures are the
verify set in `ui-qt/build/verify/`; `13-docked-default.png` is 1456x899 including the native frame,
so its client content is the (8,31,1448,891) crop. `parity-1440x725-<theme>.png` is the same client
size as the mockup, captured with `--window-size 1440x725 --theme <name>`.

The mockup PNG has a browser colour-profile shift (`#1b2133` renders `#1e222b`), so colours are
compared to the CSS tokens and geometry to the PNG. Content/state differences (scene names, live REC,
populated mixer, live PVW) are separated from chrome.

## Fixed in the Step 1 batch

| Surface | Was (measured) | Now |
|---|---|---|
| Dock cell | 1 px group content margin: header 31 px incl rule, guest 1 px inset L/R/B, rule 2 px short | `FerrousGroup.contentsMargin/titleBarContentsMargin = 0`; header 30 + rule, guest fills the column |
| Scenes grid | 69-71 px tiles, ~27 px empty right gutter, add tile always a new row, card pinned to dock bottom | 73-76 px tiles, 7 px gutter, add tile is the last grid cell, grid is content-height so the TRANSITION card follows |
| Scenes grip | 3-line reorder grip on every tile at 45 % | visible on hover only; drag still works |
| Sources rows | depth-0 icon at x=28 (the mockup's depth-1 position) | 12 px lead inset; icon x=12, name x=33 |
| Preview header | Studio/Program/Vertical switch hugging the kicker at x~465 | trailing action group before the 1080p chip, intrinsic segment widths |
| Preview PVW | wedge/pane bottom aligned to the stage | bottom margin mirrors the 16:9 screen's centring slack |
| Stats column | Performance tab visible by default -> 28 px KDDW tab strip pushed the body down | Performance closed by default; body starts under the header |
| Mixer master | INT/TP/LRA hidden: `shortPanel: height < 178` compared the 152 px guest to the whole band | threshold `Theme.scaled(143)`; boxes show at the default 182 px band |
| Kit radius | 8 px on buttons/fields/combos/menu rows/keys | 6 px (`Theme.radius6`), checkbox 3 |
| Kit ink | resting button/menu label `--muted` | `--text` (`#f4f7ff`) |
| Kit wells | inputs `Theme.surface #10131d` | `Theme.mockWell #05070d` |
| Kit hairline | `lineSoft #10141f` | `#141926` (the mockup `--line-soft`) |
| Menu plate | `#10131d` | `#0c0f18`; hover accent-soft; 32 px check column |
| Status bar | `bg #04050a`, `lineSoft` rule, muted fps, `ok` dot | shell `#070912`, `--line` rule, cyan fps, `#37e0a0` dot, 20 px r3 key |
| Tab strip | 28 px, accent underline, DemiBold selected | 26 px, `#0b0e18` plate, 1 px line, selected `--panel` + 1 px ring, Normal |
| Performance at 186 px | 330 px content min -> half the dock cut, no horizontal scroll | legend summary hidden below 260 px, section labels elide |
| Stats wide | `/ frame` elided to `/ fra` | 40 px unit column |
| Link receiver | SAMPLES header/value 13 px apart; no WINDOW column | Reset pinned to 56, WINDOW column added |
| Soundboard | 147x64 pads (~0.44 aspect), 167 px dead space | square pads at the dock width; 0 rows = fit |
| Pre-flight | 4 rows when the crate omitted ingest; fix sentence on the button | five seeded rows, omitted checks stay `SKIPPED`; `.todo` line + fixed `Open Settings` |
| Dialogs | `dim:false` made the custom modal scrim dead code | scrim painted |
| View menu | no keyboard model | Up/Down/Home/End, Enter, Right/Left disclosures, active-row highlight |

Full gate on this batch: **656 ticks / 0 failures / 817.2 s**, composition 176/226/186/182
(`verify-parity2.err.log`). The intermediate gate before the final Scenes cell-width correction was
657 / 0 / 816.0 s (`verify-parity1.err.log`).

## Open — visible parity items

| # | Surface | Delta | Severity | Fix |
|---|---|---|---|---|
| 1 | Settings | 820x640 three-strip vs mockup 1180x640 three-column (210 rail, 250 staged rail); 48 px search band; staged old->new diff absent because the bridge exposes only `dirty`/all-or-nothing revert | P1 | widen + move search into the 54 px header + add the right rail; needs a baseline/per-path revert (Step 2) |
| 2 | Dialogs | 52/52 header/footer and radius 12 vs ui-recovery 56/56/radius 12 and ui-chrome 52/radius 14; footer Cancel 24 vs primary 28 top-aligned | **Resolved by choice** — the studio frame (52/52, `radiusPanel` 12) is the shipping variant; every dialog already centres its footer buttons vertically. The recovery mockup's 56 px header is a variant, not retrofitted. |
| 3 | Tooltip | stock Basic: radius 0, padding 6, wrong fill/border, no notch | **Fixed** — `FerrousToolTip.qml`, all 135 sites; see `TOOLTIPS.md` |
| 4 | Source editor | identity/visibility row exists only on the Transform tab; tabs 24 px but no 30 px identity header | **Fixed** — `PropertiesPanel`'s 30 px identity row is hoisted above both tabs with the mockup's eye key (same binding/action/a11y) |
| 5 | Link | sender header 4 px off; 27 px row pitch vs 38; no sparkline; footer is prose; reset error in footer | P2 | per-row metrics |
| 6 | Multiview | +55 px chrome/second title, no 2x2/3x2/3x3/1+5 preset chips, radius 0 tiles vs 3, dev copy "P1-6 renders here", 64 px tile cards vs 27 px rows | P2 | fold status into the header, add presets, one row list |
| 7 | Filters | dock is a 3x taller card surface without A/B; `FilterParamRow` uses a full-width spin instead of 62/rail/52 | P1 (dock vs dialog decision) | port `FiltersDialog`'s chain into the dock; rebuild the param row |
| 8 | TikTok | signed-out model is browser OAuth, not the mockup's 6-dash code; no "gifts only" chat filter; footnote can clip | P2/P1 | crate capability question + local filter + scrollbar |
| 9 | Performance | target lines under counters, 5 gridlines + peak callout, empty "Per-source cost" row, budget-gate dock absent | P2 | chart/counters; budget dock needs the bench JSON |
| 10 | Empty state / banner | empty block has no dashed frame (now a solid 1 px frame when >=220x120); banner action is a full button below, not inline | **Fixed** — dashed frame at every size (solid opt-in for the mockup's "Not connected" cell); banner is one row with the action inline |
| 11 | Menu resize | at a 1280-wide window the View menu can extend past the right edge | P2 | clamp x on `Window.widthChanged` |
| 12 | Type ramp | no leading token; 131/191 wrapped texts use Qt's ~1.33 line height vs the mockups' 1.45-1.6; small buttons 11 vs 10; TikTok 13/16 vs 14/17 | **Fixed for prose** — `Theme.leadingMeta/Table/Body` (14/16/18) on 101 wrapped prose texts; 9 px mono notes keep their 13 px leading; single-line labels/chips/metrics untouched. Small-button type and TikTok 13/16 remain a font-ramp decision. |

## Inherent differences (not defects)

- Native title bar/OS frame and file pickers are out of scope; the mockup frame is client-only.
- The status bar is a product surface; `ui-studio-v4.html` has no status bar, so the studio area is
  24 px shorter at the same window height.
- `--faint` is `#7b8798` (AA 5.35:1) instead of `#6b7691` (4.29:1, below the 4.5 floor).
- No glow/blur shadows: the mockup shadows are solid colours (GPU budget).
- D1 disabled Transition, D2 PVW empty state, D3 no LIMITER, D4 width gates, D5 idle Record.
- The Performance mockup's **Budget gate** table is a `tools/pipeline-budget.ps1` bench artifact (six
  scenes vs baseline), not runtime data; the dock ships the live counters, targets and chart. Wiring a
  bench file into the product would add a settings/source surface the budget does not fund.
- H|V canvas switch, 24 px dock keys and the 14 px source-kind glyphs are sanctioned additions.

## Step 2 — feature completion

> **PVW note (2026-12-07).** The 9:16 wedge is the mockup placeholder/tag, not a second vertical-ring
> consumer. The live vertical picture is the Vertical dock / vertical canvas; the live 16:9 preview
> is Studio Mode's pane. The shared `verticalPreview` controller could not safely serve the dock and
> the wedge at once (crash on the floating Vertical panel; post-GPU-epoch stall), which is why the
> wedge was withdrawn from the ring.

These are engine/ABI work, not QML geometry. The studio mode render half **already exists** in
`crates/ferrous-engine/src/studio.rs` (`STUDIO_PREVIEW_PUBLISHED = true`, target-aware preview ring,
`ferrous_studio_set_enabled`, `ferrous_scene_set_preview`, `ferrous_studio_trigger`); the shell has
not loaded those entry points yet. That makes live PVW + Fade the first Step 2 item.

1. Studio mode: load the FFI entry points in `EngineBridge`, point the Preview dock at the preview
   ring, enable the Fade key, and show the preview scene change.
2. Stats ENCODE: thread an encode-time measurement from the NVENC submission into the stats JSON.
3. Snapshot: add a program-frame readback (measure the GPU cost first).
4. Master monitor and LIMITER: add the audio ABI fields/DSP or keep them absent with the stated
   reason.
5. Settings staged diff: baseline document + per-path revert in the config bridge.
6. Settings 1180 three-column frame with the staged rail, search in the header.
7. Filters: one surface (dialog chain in the dock) and the 62/rail/52 param row.
8. Multiview budget-gate dock and presets; Performance budget dock needs the bench JSON.
