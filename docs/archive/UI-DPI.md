# UI-DPI — what breaks at 125 % and 150 % (egui shell)

**Status:** audit, code reading only, 2026-12-08. No build, no test run, no app launch (remote
session). Every *visual* conclusion below is marked **`[needs screen]`**; nothing here claims the app
looks right. Line numbers are the tree as audited (`ui/modern-shell`, working tree).

**Question this answers:** at Windows display scaling 125 % and 150 % (with the app's own UI zoom
left at 100 %, and separately with it raised), what clips, what reflows, what silently changes, and
what is already correct.

> **Fix lanes, 2026-12-08:** every defect this audit proved is fixed — the status bar's
> dropping/overlap, the point floor exceeding a 150 % screen, the zoom not re-sending the floor, the
> fixed-size secondary windows, Settings' floor/non-scrolling rail, and the layout itself at 150 %
> (853 × 501 pt), plus the two stale hovers (GPU frames, GPU priority) and two `UI-POLISH.md` drifts.
> What changed, and the headless tests that pin it, is **§8**. Sections 1–7 keep the evidence as
> found; where a finding is fixed, the section says so. The `[needs screen]` items that remain are
> listed in §8.8.

**Vocabulary**

- **Proved by reading** — the arithmetic/behaviour follows from the cited code; no screen needed.
- **Assertable headlessly** — a real `egui::Context` pass can decide it (the app already has these;
  §5 names the pattern).
- **`[needs screen]`** — only pixels can decide it. The canonical list is §5.3, revised by §8.3.

### Calibration note: the "1280 × 800" rule is not written down

I could not find the claimed 1280×800-at-100/125/150 % rule in `CLAUDE.md`, `docs/archive/UI-POLISH.md`,
`docs/UI-POLISH-{DOCKS,SETTINGS,MIXER}.md` or `docs/archive/STARTUP-UI-BUDGET.md` (searched: `1280`, `DPI`,
`125`, `150`). What *is* in the tree:

| rule | where | scope |
|---|---|---|
| Main window default **1440 × 860**, minimum **960 × 600** (points) | `app/src/main.rs:86-87` (now clamped to the work area, §8) | egui shell |
| The same 960×600 check, once, for a window squeezed by remote desktop | `app/src/app/mod.rs:1482` (now per-frame against the floor, §8) | egui shell |
| 125 % → 1024 × 640 points on a 1280×800 display (150 % → 853 × 533 by the same arithmetic) | stated in `app/src/settings_ui.rs:2151-2152`; the Settings dialog clamps to it | egui shell |
| 125 % = 1092×614, 150 % = 911×512 on **1366×768**, with the Qt caveats | `docs/VALIDATION.md:418-419`, `docs/RELEASE-CHECKLIST.md:744-745` | **Qt** shell only |
| 125 % geometry "unverified"; U-12 partial | `docs/archive/PARITY-MATRIX.md:318` | egui shell |

So this audit checks 1280×800 as instructed, and reports the *enforced* floor (960×600) beside it.
`docs/archive/STARTUP-UI-BUDGET.md` is about launch/idle cost, not geometry; its only DPI claim is that the
Qt backdrop is "DPI-scaled and clamped to half the smaller side" (`:397`), which does not apply here.

---

## 1. What is scaled and what is not

egui works in **points**. `pixels_per_point` (ppp) = `zoom_factor × native_pixels_per_point`
(`vendor/egui/src/context.rs:496`; `vendor/egui-winit/src/lib.rs:62-64`), where `native` is the
window's DPI scale from winit and `zoom` is the app's own interface zoom. Everything laid out with
`Vec2`/`Rect`/`FontId` is points and therefore scales; anything that multiplies points by ppp is
physical and does not.

| what | where | unit | scales with DPI? | verdict |
|---|---|---|---|---|
| The UI-scale setting ↔ egui zoom | `app/src/app/mod.rs:4152-4162` (`ctx.zoom_factor()`/`set_zoom_factor`), setting `crates/ferrous-core/src/settings.rs:1208`, default `1.0` `:1282`, clamped `0.8..=2.0` `:1636-1637` | ratio | **is** the zoom | correct, but not part of the window floor (§4) |
| Ctrl + / Ctrl − zoom | egui default `zoom_with_keyboard: true` (`vendor/egui/src/memory/mod.rs:335-336`), applied `vendor/egui/src/context.rs:2931-2932`; never disabled by the app (no `options_mut` in `app/src`) | ratio | yes | intended; a second way past 100 % that the window floor ignores |
| Native DPI, per window | `vendor/egui-winit/src/lib.rs:439` (each viewport reads its own `scale_factor`), DPI change `:493-499` | ratio | yes | correct; mixed-DPI across the projector window is **`[needs screen]`** (#10) |
| `InnerSize` / `MinInnerSize` commands | `vendor/egui-winit/src/lib.rs:2133-2141`, `2184-2189` (points × ppp → `PhysicalSize`) | points → px | yes | correct per command; see §4 for the min size being sent only once |
| Window default + minimum | `app/src/main.rs:86-87`; eframe clamps the **requested size** to the largest monitor's *points* at creation (`eframe 0.37.0 …/src/native/epi_integration.rs:28,52-60,100-121`); the **minimum** is passed through unclamped (`vendor/egui-winit/src/lib.rs:2501-2516`) | points → px | **yes, as physical size** | the default fits the screen (it is clamped to the full monitor, taskbar included); at 150 % the **minimum** (960×600 pt = 1440×900 px) is larger than a 1280×800 screen — §4.2, risk 1 |
| Restored window geometry | `persist_window: true` `app/src/main.rs:92` | points | yes | correct (same logical size on another monitor) |
| All dock/card/row geometry, fonts, radii, strokes | `app/src/theme.rs:305-450`, `:908-941` | points | yes | correct |
| Preview texture request (engine compose size) | `app/src/app/preview.rs:597-603`: `(rect.width() * ppp).round()` | **physical px** | yes | correct 1:1; cost grows with DPI² (expected, not a defect) |
| Preview size quantum + clamp | `app/src/app/preview.rs:652-654`: `div_ceil(64) * 64`, clamp to canvas px | physical px | yes | correct |
| Registered GPU preview texture | `app/src/app/preview.rs:340-366` (`register_native_texture`) | px by construction, no ppp math | – | correct; drawn to a point rect via 0..1 uv (`:410-415`) |
| WebView2 child HWND bounds | `app/src/webdock.rs:151-165`: `(r.x * ppp).round()` | **physical px** | yes | correct; WebView2 bounds are device px. Alignment across a DPI change **`[needs screen]`** (#9) |
| 1 px tab-bar hairline | `app/src/layout.rs:838-842`: `ppp.recip()` | **physical px** | deliberately not | correct — a real 1-px line at every DPI |
| Every other hairline | e.g. `app/src/layout.rs:568` `Stroke::new(1.0, …)`, `app/src/docks.rs:504` | 1 **point** | yes | not wrong, but 1.5 px at 150 %: two hairline weights coexist. **`[needs screen]`** (#2) |
| Tray icon | `app/src/tray.rs:337-368` (`GetSystemMetricsForDpi(SM_CXSMICON)`, 16/20/24/32 fallback), tests `:1152-1160` | **physical px** | yes, from the taskbar's DPI | correct |
| VST3 editor window | `crates/ferrous-vst3/src/editor.rs:87-98` (`AdjustWindowRect` on the plugin's `ViewRect`, no DPI scale), opened `:114-180` | **physical px, unscaled** | no | opens 1×-sized on a 150 % monitor unless the plugin scales itself. **`[needs screen]`** (#11) |
| Tooltip ids | `app/src/layout.rs:786-792` (`rect.left().round() as i32` in an `Id`) | points → ints | irrelevant | identity only; not layout |
| Backdrop blobs | `app/src/theme.rs:955-967` (fractions of `content_rect`) | points | yes | correct; one static paint (`:948-950`) |
| Window size log | `app/src/app/mod.rs:1522-1530` prints `window WxH points at Nx` | points + ppp | – | this is the on-machine measurement for §4 |

**Consequence that drives §2:** a *hard-coded point column does not get tighter at 125/150 %*. Text
advance widths in this epaint are computed in physical px and divided back by ppp
(`epaint 0.37.0 …/src/text/text_layout.rs:191-192`; width queries `…/text/fonts.rs:694-704`), so a
12 pt string is the same number of points at every ppp. What shrinks is the **window's point budget**
(1280×800 is 1024×640 at 125 % and 853×533 at 150 %). Hard-coded point columns matter only through
that budget — and through the paint-time snap to whole physical pixels (`text_layout.rs:49`), which
moves glyphs by <1 px but never changes widths or fit.

---

## 2. Where a fixed point value could break

| value | where | what decides it | at 1.25 | at 1.5 | verdict |
|---|---|---|---|---|---|
| **168** `LABEL_W` | `app/src/theme.rs:352`; used `app/src/settings_ui.rs:44,130,150,176,194,1865-1873,2597` | point column + truncating label (`settings_ui.rs:127-145`, `.truncate()` with the full text as the tip) | identical fit to 100 % | identical fit | **fits.** Longest real strings: `"Output (scaled) resolution"` (`:3669`), `"Base (canvas) resolution"` (`:3599`), `"CPU placement (X3D)"` (`:3732`). Fit is font-metric dependent, so assert it (§5 H3) rather than trust this line; a label that does outgrow it ellipsises and shows the full text on hover — no clip |
| **184** `CONTROL_X` | `settings_ui.rs:47` = `LABEL_W + SPACE_L` | derived | same | same | **fits**; the control column is `dialog_width − rail 240 − 24 − 32 − 184`, i.e. 325 pt at 150 % on 1280×800 — hotkey keycap 196 + rebind 80 + 16 gaps = 292 fits (`:63-64`) |
| **240** `RAIL_W` | `settings_ui.rs:49`; row `:783-793`; label at `RAIL_LABEL_X = 12 + 20 + 8 = 40` (`:53-60`) | fixed point width; label painted at 12 pt, badge pill reserved at the right (`:854-868`) | same | same | **fits.** Longest label `"Ferrous Link"` (`:1221`); usable text ≈ `240 − 40 − 12 − badge(≈34) = 154` pt. Font-metric dependent → assert (§5 H4). The rail does **not scroll** (`:2471-2476`), which is the real risk at 150 %, see §4 |
| **24** eye/lock slot | `theme::control_height_compact()` `theme.rs:320,332`; `app/src/app/sources.rs:349-387,577-581`; icon `min(slot, 14)` `:597` | points; laid out from the right edge | 24 pt = 30 px | 24 pt = 36 px | **holds a 14 pt icon with 10 pt spare at every DPI** — both are points, so the ratio cannot change. The stroke is 1.7 pt (`:610`), 2.1/2.6 px: weight is **`[needs screen]`** (#3), fit is not |
| **20** `icon_column` | `theme.rs:343-345`; control rows (`widgets.rs:281,300`), source error gutter `sources.rs:368` | points | same | same | **fits** (the icon is 14 pt centred in 20). Used as a layout constant, never as a pixel count |
| **20** `strip_key` / mixer keys | `theme.rs:369-371`; `mixer.rs:1814,1824`; strip header row `mixer.rs:1925-1930` | points | 25 px | 30 px | **fits**; the hit area grows physically, which is the point of DPI scaling |
| **18** `line_height_micro` | `theme.rs:359-361`; `LINE_H` `settings_ui.rs:40`; rail rows, hint rows, badge pills | one 11 pt line box | same | same | **fits** (`row_height` of 11 pt is ~13.2 pt, rounded to the UI grid: `styled_metrics.rs` `row_height` uses `round_ui`) |
| **18** stats `COL_PITCH` | `app/src/docks.rs:1887-1892` | column gutter; `cols = ((w + 18) / 300).floor().clamp(1,4)` | a 1024 pt dock → 3 cols | a 853 pt dock → 2 cols | **reflows, does not clip** — and fewer columns is the better layout at a narrower point width. Correct |
| **520** outputs/link table switch | `docks.rs:1919,1961,2027,2043` | `< 520 pt` switches to wrapped lines; a 6-column `Grid` (no horizontal scroll) above it | same rule, less room | same rule, less room | the 520-580 pt band is where the 6-column grid is tight (`"SKIPPED (ENCODER)"` + live figures). **`[needs screen]`** (#4); assertable by measuring the grid's width (§5 H9) |
| **34** tab bar | `theme.rs:420-422` (`palette.tab`), painter `layout.rs:536-641` | title elides via `fit_tab_title` (`layout.rs:671-687`), `tab.minimum_width = 24 + 20 = 44` (`:592`) | same decision | same decision | **correct by construction**; the elision decision is ppp-invariant (advance widths are points) — assert it (§5 H6) |
| **28 / 24** control heights | `theme.rs:317,320` | rows, buttons | 35/30 px | 42/36 px | correct; hit targets grow |
| **85** `STRIP_MIN_W`, 20 pt keys, 108 pt min height | `mixer.rs:1802-1810,1814,1824,1826,1938`; card height `app/src/app/mod.rs:46,2804` | the floor's arithmetic is points (8 + 20 + 4 + 20 + 4 + 20 + 8 = 84; fader rack 85) | same | same | **the floor itself is DPI-safe**; what changes at 150 % is that the mixer *pane* holds fewer strips → horizontal scroll (`mod.rs:2797`) and, below 108 pt of body, a clipped strip bottom (`mod.rs:2804`), see §4 |
| **150** studio-mode middle column | `app/src/app/preview.rs:496-509` (`mid_w = 150`, `half = (full.width() − 150)/2`) | no floor on `half` | fine in the default layout | fine in the default layout | only breaks if the Preview dock is dragged under ~150 pt wide; easier to reach at 150 % because the same physical dock is fewer points. **`[needs screen]`** (#5) |
| **520** for `Both` side by side | `preview.rs:157-164`, used `:228-231` | `2 × MIN_CANVAS_PANE_W (260)` in points | narrow pane 548 → side by side | narrow pane **454 → stacks** | **behaviour change, not a clip**: at 150 % on 1280×800 the narrow preset gives the canvas 454 pt (853 − 24 dock padding; 26 % left, 26 % of the remainder for the right), under 520, so `Both` stacks. Correct by design; surprising, and worth a sentence in the release notes. **`[needs screen]`** (#6) |
| **200 / 430** status-bar collapse | `app/src/app/status.rs:36-38,51-61`, decision `:340-349` | point thresholds on the *measured* head width | bar 1024 pt | bar 853 pt | **the head is never truncated or collapsed** — see §4, risk 3. The thresholds themselves are DPI-neutral |
| **760 × 420** Settings floor | `settings_ui.rs:settings_floor`, `show` | design floor clamped to the work area (points) | 976×592 wanted, floor 760×420 | 805×485 wanted, floor 760×420 | fits at 125/150 %; at `ui_scale = 2.0` (640×400 pt) the floor and the default both become the work area, so it fits and scrolls — **fixed, §8.5** |
| **44 / 196 / 80 / 360** search + hotkey columns | `settings_ui.rs:63-68`; search is clamped to available `:2445-2451` | points, clamped to the row | same | same | correct: the search field shrinks to 160 pt minimum, then the header row keeps its title |

**One doc/code drift found:** `docs/archive/UI-POLISH.md:250` says the source row has "three 24 pt slots
(vertical, eye, lock)"; the code lays out **two** (`sources.rs:359-366`, eye + lock, with the lock
reserved). DPI-neutral, but the polish doc's table is stale.

---

## 3. Integer font sizes (the Qt `font.pixelSize` gotcha, in egui)

**Answer: not a real risk in egui, but the ramp has holes.**

| question | answer | evidence |
|---|---|---|
| Does the tree state a rule? | Yes: "Integers only: a fractional size silently renders nothing on some backends", with an 11/12/13/15 ramp applied to every `TextStyle` | `app/src/theme.rs:408-417`, `:927-940` |
| Is that failure mode real in egui? | **No.** epaint rasterises at `size × ppp`; no branch drops a fractional size, and advance widths stay exact in points. A 9.5 pt label renders at 9.5 / 11.875 / 14.25 px depending on ppp | `epaint 0.37.0 …/src/text/styled_metrics.rs` (`scale`), `…/src/text/font_face.rs:87-91`, `…/src/text/fonts.rs:694-704` |
| Does anything compute a fractional size? | Yes, six sites and one formula — see the table below | |
| Verdict | **No silent-invisibility risk at any DPI.** The ramp has holes (a consistency/polish question), and the one computed size is DPI-invariant because both operands are points | `app/src/widgets.rs:279-285` |

Fractional sizes that bypass the ramp (all render, none is a DPI defect):

| size | where | what it is |
|---|---|---|
| 9.5 | `app/src/app/preview.rs:383` | the canvas HUD badge ("PROGRAM", "59.9 fps") |
| 9.5 | `app/src/app/mod.rs:3187` (line number may move; `FontId::proportional(9.5)`) | a source-tile caption |
| 10.5 | `app/src/app/controls.rs:490`; `app/src/app/mod.rs:5270` | compact control labels |
| 12.5 | `app/src/app/mod.rs:3179` | a tile label |
| 13.5 | `app/src/add_source.rs:464` | the add-source tile name |
| computed | `app/src/widgets.rs:279-285`: `font = (font * room / galley.width).max(TYPE_MICRO)` | the one *computed* fractional size; both operands are points, so the shrink ratio is DPI-invariant |

- A separate, non-DPI consistency issue in the same area: many sites use egui's default proportional
  family (`egui::FontId::proportional`) instead of `theme::font_ui` — `app/src/app/preview.rs:482,489,
  515,522,620,853,1230,1252`; `app/src/layout.rs:890`; `app/src/app/mod.rs:2953,3179,3187,5250,5258,
  5270`; `app/src/app/multiview.rs:171`; `app/src/filters_ui.rs:632`; `app/src/add_source.rs:400,407,
  456,464,468`. If the installed UI family differs from egui's built-in proportional face those
  strings are the wrong face at **every** DPI (the app installs its own under `FontFamily::Name(UI)`,
  `app/src/fonts.rs:45-110`). Not a DPI gate item; worth a lint.

**`[needs screen]`:** whether 9.5 pt at 150 % (14.25 px) is still legible on the HUD badge (#7).

---

## 4. The 1280 × 800 minimum, worked out from the layout code

### 4.1 The point budget

`1280×800` physical ÷ DPI scale (native_pixels_per_point, zoom 1.0). "Panes" are the dock area's
columns after its 2 × 12 pt padding; the preset is the width-appropriate one since §8.7 (narrow below
~1077 pt, the normal one above):

| scale | content (points) | dock tree height¹ | preset | left / right pane | preview pane |
|---|---|---:|---|---|---|
| 100 % | 1280 × 800 | 700 | Ferrous | 239 / 264 | **753** |
| 125 % | 1024 × 640 | 540 | Narrow | 260 / 192 | 548 |
| 150 % | 853 × 533 | 433 | Narrow | 215 / 159 | **454** |

¹ `height − 46 (top bar) − 30 (status bar) − 2×12 (dock padding)`: `theme.rs:374-381`,
`app/src/app/mod.rs:3895`.

The columns are the preset's ratios (`app/src/layout.rs`: left 19 % normal / 26 % narrow, then 74 % of
the remainder for the centre, Controls 30 % / Mixer 70 % of the right column) over the 24 pt-reduced
width. Per-dock minimums at that height (tab 34 + body): Scenes/Sources need the list's 30 pt floor +
`TOOLBAR_HEIGHT` 34 (`app/src/app/sources.rs:435`, `app/src/app/scenes.rs:73`, `widgets.rs:46`) =
**98 pt including the tab**, and their *toolbars* are the width driver (§8.7); the Mixer needs
**108 pt** of body (`mod.rs:46,2804`); the Controls dock scrolls (`scroll_bars` `[false, true]`,
`mod.rs:5131-5143`) and switches to `controls_compact` (`controls.rs:178-185`). The height is not the
constraint at 501 pt (401 pt of dock tree); the width was, and §8.7 is the fix.

### 4.2 The window itself (risk 1) — **fixed, §8**

`with_inner_size([1440, 860])` and `with_min_inner_size([960, 600])` were **points** (`main.rs:86-87`),
turned into physical px by the DPI scale at creation (`vendor/egui-winit/src/lib.rs:2501-2516`).
eframe then clamps the **requested size** to the largest monitor's size *in points*
(`eframe 0.37.0 …/src/native/epi_integration.rs:28,52-60,100-121`, where the monitor's physical size
is divided by `zoom × scale`). The **minimum** was not part of that clamp — the defect this section
found, now closed by clamping both to the **work area** (`main.rs`, §8.1).

| scale | window at first launch, as audited | minimum (pt → px) | fits 1280×800? |
|---|---|---|---|
| 100 % | request 1440×860 pt → clamped to the monitor: **1280×800 pt = 1280×800 px** | 960 × 600 | size fits, but it is the *full* monitor, so the taskbar covers the bottom ~40 px — the status bar |
| 125 % | request 1440×860 pt → clamped to **1024×640 pt = 1280×800 px** | 1200 × 750 | size fits (same taskbar caveat); the minimum fits with 80×50 px spare |
| 150 % | request 1440×860 pt → clamped to **853×533 pt = 1280×800 px** | **1440 × 900** | **the minimum was larger than the screen** — winit set `set_min_inner_size(1440×900)`, so the window was forced past the screen edge |

Two caveats made this worse in practice: the clamp is against the **largest** monitor, so a window
created on a smaller monitor could still be oversized for it; and the clamp uses the monitor's full
size, not the work area, so the bottom strip of the app started under the taskbar until the window
was maximised. Both are addressed in §8.1; what is still **`[needs screen]`** (#8): where Windows
actually places the window on a 150 % 1280×800 display and how the clipped point budget (§4.1)
reads when the work area is the whole window.

### 4.3 The app's own zoom is not part of the floor (risk 2) — **fixed, §8.2**

- `ui_scale` may be 0.8…2.0 (`settings.rs:1636-1637`) and is applied with `ctx.set_zoom_factor`
  (`mod.rs:4154-4162`).
- egui never re-sends the minimum when the zoom changes: `Context::begin_pass` only rescales
  `screen_rect` (`vendor/egui/src/context.rs:479-496`); `MinInnerSize` is emitted only by
  `ViewportBuilder::patch` when the *builder* value changes (`vendor/egui/src/viewport.rs:778-782`),
  which the app never did. So after a zoom change the OS minimum was still the old physical size,
  and the point floor became `960/zoom × 600/zoom` (at zoom 1.5: **640 × 400 points**).
- `fix_tiny_window` (`mod.rs:1469-1497`) checked `inner_rect` **in points** against 960×600 once
  (`window_checked`), on frame 1, **before** `helpers()` applied the saved zoom (`mod.rs:4540`). A
  window that still measured 1000×650 pt on that frame passed; once the saved 150 % zoom landed the
  same window was 667×433 pt.
- Its "restore" sent `InnerSize(1440, 860)` — **points** — i.e. 2160×1290 px at zoom 1.5, larger
  than the screen it was trying to rescue.

All four points are closed in §8.2: the floor is re-sent whenever the applied zoom changes (one
comparison per frame, a command only on the change), the guard runs every frame against the floor,
and the restore is clamped to the work area in the same points the floor uses.

### 4.4 The status bar (risk 3) — **fixed, §8.3**

`status_bar` built the head cells from the engine state with no width guard
(`app/src/app/status.rs:255-336`), measured only that head (`:340-348`), used the leftover room to
choose `Minimal | Session | Full` (`:51-61`), and painted the head from the left edge with no
ellipsis (`:451`). Consequences:

1. At 853 pt with a live output, the head alone was ~10 tokens (`GPU <adapter> · fps · output ·
   render · lagged · stream kb/s · skipped · speed · rec …`); the measured head with a live stream and
   recording is **985 pt** with the app's own 11 pt face, so it exceeded the bar and was **clipped
   mid-word by the panel rect**. Dropping `health`/`tail` did not help: the head was never shortened.
2. `status_detail(bar.width() − head_w)` ignored the **tail's** width, and the tail was right-aligned
   over the health run (`:463-473`). In the band where `Full` was chosen but `head + health + tail`
   did not fit (measured: the boundary sits between 1280 and 1600 pt with the live fixture, so the
   reachable cases are a 1280-wide window at 125 % and similar), the encoder/network tail overlapped
   the loudness/dropped cells.

Both are closed in §8.3: the head drops whole units in a stated order, the allocation is a pure
function, and the three runs are guaranteed disjoint. The exact pixel reading of the result is
**`[needs screen]`** (#1, reworded in §8.3).

### 4.5 Settings at 150 % — **fixed, §8.5**

- Dialog size: `want = content − 2×24`, clamped to 760…1400 × 480…860 **points**, floor
  `min_size([760, max(want_h − 120, 420)])` (`settings_ui.rs:2153-2167`). At 853×533 → 805×485:
  fits; body 365 pt (`:2214`). At 1024×640 → 976×592: fits. At `ui_scale 2.0` on a 100 % display the
  content was 640×400 pt while the floor was still 760×420, so the close button and the footer sat
  off-screen (#12). Now the default and the floor are clamped to the work area: `size = want.min(work)`
  and `floor = settings_floor(work_area) = 760×420 clamped to the work area`.
- The rail: 8 rows × 28 + 7×4 gaps + 3 group headers (18 + 4) + 3×12 group gaps ≈ 354 pt
  (`settings_ui.rs:rail`, `rail_item`), and it had **no** `ScrollArea`. At 150 % the body is 365 pt →
  ~10 pt of slack; at 720p-height screens the last row (`Advanced`) was the first thing to go. The
  rail now has a vertical `ScrollArea`, so the row is reachable at any height.

What remains `[needs screen]` (#12): how the floating rail scroll bar reads over the rail's right
edge, and the dialog at `ui_scale 2.0` (640×400 pt: usable, but cramped — the page body is 280 pt).

### 4.6 Other windows — **projector and Add Source fixed, §8.4**

| window | size (points) | physical at 150 % | fits 1280×800? |
|---|---:|---:|---|
| Program projector | 960 × 540 (`app/src/app/dialogs.rs:130-135`) | 1440 × 810 | **no** (wider than the screen) — now scaled to the work area, §8.4 |
| Source projector | 800 × 450 (`dialogs.rs:224-225`) | 1200 × 675 | yes, with 40 px to spare |
| Add Source | 780 × 470, `.fixed_size` (`app/src/add_source.rs:247`) | 1170 × 705 | yes at 150 %; **no with zoom ≥ 1.25 on top** — now scaled, §8.4 |
| Setup & Benchmark | 640 × 560 default (`app/src/setup.rs:261`) | 960 × 840 | yes |
| Palette | 520 wide (`app/src/palette.rs:104`) | 780 | yes |

---

## 5. Test plan

### 5.1 The headless pattern (already in the tree)

`egui::Context::run_ui` (or `run_pass` for a window) with a `RawInput` whose `screen_rect` is in
**points**, and the DPI scale supplied as `viewport.native_pixels_per_point` — this is the same
mechanism winit uses (`vendor/egui-winit/src/lib.rs:439`), so a "150 % test" is a 1.5 multiplier on
every point size, not a different layout path.

```rust
// The shape of every test below; the fixtures already exist.
let ctx = egui::Context::default();
let input = egui::RawInput {
    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(853.0, 533.0))),
    viewport: {
        let mut v = egui::ViewportInfo::default();
        v.native_pixels_per_point = Some(1.5);          // 125 % = 1.25, 100 % = 1.0
        v
    },
    ..Default::default()
};
let _ = ctx.run_ui(input.clone(), |ui| { /* same widget */ });   // first pass applies ppp
let out = ctx.run_ui(input, |ui| { /* same widget */ });         // assert on this one
```

Existing precedents to copy: `app/src/settings_ui.rs:7553-7581` (`screen()` + `raw_input()` +
`run_ui`/`run_settings`), `app/src/app/mod.rs` `switch_surface_tests` (`painted()` walks the shapes and
returns `(text, rect)` / selected-fill rects, `:5946-6077`), `app/src/layout.rs:883-901` (a galley
laid out inside `ctx.run_ui`), `app/src/app/sources.rs:1529-1570` (rect arithmetic on the row
fixture). Assertion style: painted text rects, `ui.min_rect()`/`allocate_*` results, pure functions —
never a GPU or an engine.

### 5.2 Assertions that belong headlessly

| # | assertion | setup | what to assert |
|---|---|---|---|
| H1 | the ppp wrapper itself is inert | the same widget at ppp 1.0 / 1.25 / 1.5 | every point rect is identical (sanity check for the rest) |
| H2 | the window floor fits the screen (risk 1) | pure constants + `native` | encode the rule "the minimum must fit the smallest supported display at 150 %": `960 × native ≤ screen_w` and `600 × native ≤ screen_h`. Today it **fails** for 1280×800 (960 × 1.5 = 1440 > 1280). This is the acceptance test for the fix (choose the floor in physical px, or divide by the native scale) — **done in §8.1** (`tests::the_window_floor_never_exceeds_the_work_area`) |
| H3 | the 168 pt label column fits its real strings | `ctx.run_ui`, layout each of `"Output (scaled) resolution"`, `"Base (canvas) resolution"`, `"CPU placement (X3D)"` at 12 pt | width ≤ `LABEL_W` and **equal** (±0.01 pt) at 1.0/1.25/1.5; and `HOTKEY_KEY_W + HOTKEY_REBIND_W + 2×SPACE_S (292)` ≤ the page column (509 pt at 150 %) |
| H4 | the 240 pt rail fits `"Ferrous Link"` + a 2-digit badge | `ctx.run_ui` at 12 pt | `RAIL_LABEL_X + label_w + badge(≈34) + RAIL_INSET ≤ RAIL_W`, at all three ppp |
| H5 | eye/lock slots do not move with DPI | reuse the `source_row_layout` fixture (`sources.rs:1538`) with ppp set | the four rects are identical in points at 1.0/1.25/1.5; `eye.width() == slot` and `name.right() == eye.left() − SPACE_S` |
| H6 | the tab title's elision decision is ppp-invariant | extend `a_tab_title_that_does_not_fit_is_elided_not_clipped` (`layout.rs:883`) | `elided` is the same at 1.0/1.25/1.5 for the same point width |
| H7 | the status bar's collapse is a *width* decision (risk 3) | build the head/health/tail cell runs from a fixture (`StatusCell` is private but the test module is inside `status.rs`), measure with `StatusLine::width` at bar widths 829/1024/1093/1280 | `head_w ≤ bar_w` for a live-stream fixture at 829 — **implemented in §8.3** (`the_head_gives_up_whole_units_in_the_stated_order`, `the_detail_and_tail_runs_never_overlap`, `a_painted_head_never_ends_mid_word_or_without_a_value`) |
| H8 | `Both` stacks only below two usable panes | pure `both_side_by_side` (`preview.rs:162`, tests `:1353-1354`) + the preset-derived pane widths 753/548/454 | side by side at 100/125 %, stacked at 150 % on 1280×800 — pins the documented behaviour change |
| H9 | the 6-column outputs grid's measured width | draw the grid's header cells in a 520 pt `ui` | `ui.min_rect().width() ≤ 520` with a live-output fixture; today this is the band that can overrun (`docks.rs:1957-1995` has no horizontal scroll) |
| H10 | Settings fits its screen | `SettingsWindow::show` at 853×533 and 1024×640, ppp 1.5/1.25 | the painted window rect ⊆ `screen_rect`; `want_w ≤ screen.x`, `want_h ≤ screen.y`; and the 640×400 case fits too — **implemented in §8.5** (`the_settings_floor_never_exceeds_the_work_area`, `a_long_page_reaches_its_last_row_with_the_rail_at_the_top`) |
| H11 | the built-in layout keeps each pane at its dock's minimum | real `DockArea` + a plain `TabViewer` at 853×501, 1024×600, 1280×800 with the width-appropriate preset | from the laid-out pane rects: Sources body ≥ 164 (6-button toolbar), Scenes ≥ 136, Controls ≥ 120, Mixer ≥ 85, canvas ≥ 300 — **implemented in §8.7** (`the_builtin_layout_keeps_each_pane_at_its_docks_minimum`) |
| H12 | the layout paints nothing outside its envelope | the same three sizes | every painted shape ⊆ the dock area the app gives it (and that area ⊆ the screen) — **implemented in §8.7** (`the_builtin_layout_paints_inside_its_envelope_at_the_gate_sizes`) |

Proved by reading only (no headless seam without a `FerrousApp`): the preview texture request
(`preview.rs:597`), the WebView child bounds (`webdock.rs:151-165`), the VST3 editor (`editor.rs:87`),
and the projector viewports (`dialogs.rs:130`). Their arithmetic is above; a future refactor could
extract `preview_px_for(rect, ppp)` if these need tests. The projector's and Add Source's size clamp
is now a pure function and **is** asserted (§8.4, `tests::fixed_secondary_windows_shrink_to_the_work_area`).

### 5.3 What genuinely needs a screen (12 items)

Each is marked with the section that predicts the outcome, so the capture can confirm or refute a
specific claim rather than "look at it".

| # | item | predicted by |
|---|---|---|
| 1 | Status bar at 853 pt with a live stream: the units drop in the stated order (render, lagged, GPU adapter) and the remaining line still reads as the bar (no dangling label, no mid-word cut) | §4.4, §8.3 |
| 2 | Two hairline weights side by side (1 px tab underline vs 1 pt row rules) at 125/150 % | §1 |
| 3 | Icon/stroke weight at 150 %: 20 pt keys, the 14 pt eye, the 1.7 pt icon strokes, the `!` marker | §2 |
| 4 | Stats "Outputs": the 6-column grid at a 520-580 pt dock width with a live output | §2 |
| 5 | Studio mode with the Preview dock dragged under ~150 pt wide (negative `half`) | §2 |
| 6 | `Both` at 150 % on 1280×800: the canvases stack; does the vertical canvas's header/echo still read correctly | §2 |
| 7 | The 9.5 pt PROGRAM/fps HUD badge at 150 % (14.25 px) | §3 |
| 8 | First launch at 125/150 %: the work-area clamp keeps the status bar above the taskbar and the built-in layout reflows to the narrow preset below ~1077 pt, so nothing is cut — what the reflow (wider side columns, 454 pt canvas, `Both` stacked) looks like on a 1280×800 display at 150 % | §4.2, §8.1, §8.7 |
| 9 | WebView2 child alignment one frame after a DPI change (drag the window between monitors) | §1 |
| 10 | The projector window on a mixed-DPI monitor pair: content scaling and the screen it lands on | §1, §4.6 |
| 11 | A VST3 editor's own window at 150 % (plugin-scaled editor vs 1× physical window) | §1 |
| 12 | Settings at 150 % (805×485): the floating rail scroll bar over the rail's right edge, and the same at `ui_scale 2.0` (640×400 pt: fits and scrolls, but a 280 pt page body is cramped) | §4.5, §8.5 |

---

## 6. Top five risks — status after the fix lane

1. **The window minimum in points exceeded a 150 % screen — fixed (§8.1), and the layout now fits
   that envelope (§8.7).** `main.rs` clamps the default *and* the minimum to the primary work area, so
   the window opens inside the work area (status bar above the taskbar) with a floor of
   `min(960×600 pt, work area)`. At 853 pt wide the built-in layout reflows to the narrow preset
   (side columns 215/159, canvas 454) instead of cutting the Sources toolbar. #8 is the screen check
   for how the reflow reads.
2. **`ui_scale` was outside the floor — fixed (§8.2).** The floor is re-sent whenever the applied zoom
   changes (a comparison each frame, a command only on the change); the guard runs every frame against
   the floor; the restore is clamped to the work area in points. §4.3.
3. **The status bar could overrun and overlap — fixed (§8.3).** The head drops whole units in a
   stated order and never ends mid-word; `status_layout` guarantees the head, the health run and the
   right-aligned tail are disjoint. §4.4.
4. **Settings' 760 pt floor and non-scrolling rail — fixed (§8.5).** The floor is
   `settings_floor(work_area)` (760×420 clamped to the work area) and the default is clamped the same
   way, so `ui_scale 2.0` on 1280×800 opens a 640×400 dialog; the rail scrolls vertically when its
   eight rows do not fit. §4.5, H10.
5. **Fixed-size secondary windows in points — fixed for the two named (§8.4).** The projector and Add
   Source scale to the work area preserving aspect. The source projector (800×450) and Setup
   (640×560) fit the gate displays and were left as designed. §4.6.

---

## 7. What is already correct (do not "fix" these)

| area | evidence |
|---|---|
| Preview request is 1:1 physical pixels at the drawn size | `preview.rs:597-603`; quantised to 64 px `:652-654`; the cost rising with DPI is the expected price of a sharp preview |
| A true one-physical-pixel tab hairline | `layout.rs:838-842` (`ppp.recip()`) |
| Text layout is ppp-independent, so fixed point columns keep their fit and only the window budget shrinks | `epaint 0.37.0 …/text/text_layout.rs:191-192`, `…/text/fonts.rs:694-704` |
| Ink centring measures real glyph boxes at the current ppp | `theme::ink_baseline_in` `theme.rs:569-592`, used by the status bar `status.rs:250` and the top bar `mod.rs:1626` |
| Source row's fixed 24 pt slots are laid out from the right edge in points | `sources.rs:349-387`, test `:1538` |
| Tab title elides instead of clipping, and the compact mode switch's width is measured, not hard-coded | `layout.rs:671-687`, `mod.rs:3902-3911` |
| Settings dialog is sized from `content_rect` and clamped | `settings_ui.rs:2153-2167` (fits 125/150 %) |
| The window's requested size is clamped to the monitor before creation | `eframe 0.37.0 …/src/native/epi_integration.rs:28,52-60` — correct in kind; the full monitor vs work area and the unclamped minimum are risk 1 |
| Everything that can be long truncates with a tip rather than clipping: field labels, stat rows, headers, search | `settings_ui.rs:127-145`; `docks.rs:462-498`; `settings_ui.rs:2445-2451` |
| Stats columns and the mixer strip row are responsive in points | `docks.rs:1887-1892`; `mod.rs:67-86,2795-2797` |
| `Both`'s side-by-side rule is a measured threshold, not a DPI assumption | `preview.rs:155-164,228-231` |
| Tray icon size is asked from the taskbar's DPI | `tray.rs:337-368`, tests `:1152-1160` |
| Window geometry persists in points, so a move to another monitor keeps the same logical size | `persist_window: true` `main.rs:92` (eframe stores the window settings in points) |
| No per-frame cost from DPI: one reflow on the change, no timer | `docs/archive/STARTUP-UI-BUDGET.md:26` (idle ≤ 1 repaint/s); the window size/ppp are logged by `log_ui_rate` (`mod.rs:1522-1530`) for evidence runs |

---

## 8. Fix lane, 2026-12-08: what changed, and the tests that pin it

Rules followed: no colour, size or string changes; every existing string kept; no behaviour change
beyond fitting the screen and not cutting words. Gates: `cargo test -p ferrous` (418 passed at the
time of writing),
`cargo clippy -p ferrous --no-deps --all-targets -- -D warnings` (clean),
`cargo fmt -p ferrous -- --check` (clean). No release build, no app launch.

### 8.1 The work area, the window default and the floor (`app/src/main.rs`)

**Where the work area comes from:** `MonitorFromPoint(POINT { 0, 0 }, MONITOR_DEFAULTTOPRIMARY)` — the
primary monitor before a window exists — then `GetMonitorInfoW(...).rcWork`, which is the work area in
physical pixels (`rcMonitor` would include the taskbar). `GetDpiForSystem()` divides it back to
points (`× 96 / dpi`), the same scale winit uses for the window at creation. One call, once, before
`run_native`; nothing per frame. The `windows` features were already in the workspace's dependency
(`Win32_Graphics_Gdi`, `Win32_UI_HiDpi`), so no manifest change.

```text
work_area = work_area_points()                      // Option<Vec2>, points
floor     = clamp_size(960 × 600, work_area)        // never larger than the work area
inner     = clamp_size(1440 × 860, work_area).max(floor)
```

`with_inner_size(inner)` and `with_min_inner_size(floor)` are what eframe receives; eframe's own
clamp-to-monitor then has nothing to shrink. At 150 % on 1280×800 the work area is ≈ 853×501 pt, so
both the window and its minimum become the work area — the status bar is no longer under the taskbar
and the minimum is no longer 1440×900 px.

Tests (`app/src/main.rs` `mod tests`): `the_window_floor_never_exceeds_the_work_area` (the 150 %
case, a normal area, `None`, and per-axis clamping), `the_default_window_fits_the_work_area_and_keeps_the_floor`
(never larger than the area, never below the floor, still 1440×860 on a wide display).

### 8.2 Re-applying the floor on a zoom change (`app/src/app/{main,mod}.rs`)

`sync_min_inner_size(ctx, zoom, sent_for, floor)` sends `ViewportCommand::MinInnerSize(floor)` (the
same point value) when the zoom the window is drawn at differs from the one it was last sent for. It
is called from `helpers()` after the existing zoom sync: **one float comparison per frame, a command
only on the change** (plus once at startup). That is the "cheap per-frame comparison, not a command
every frame" the brief asked for.

`fix_tiny_window` no longer checks once on frame 1: it compares `inner_rect` (points) against the
floor every frame and sends the restore only while below it, at most once every two seconds
(`restored_at`). The restore is `clamp_size(1440×860, work_area).max(floor)` — the same units as the
floor, never 2160×1290 px at zoom 1.5.

Tests: `window_floor_tests::a_zoom_change_re_sends_the_point_floor` drives a real `egui::Context` and
reads `FullOutput.viewport_output[..].commands`: startup sends once, an unchanged zoom sends nothing,
1.0 → 1.5 and 1.5 → 1.0 each send exactly one `MinInnerSize` with the unchanged point floor.

### 8.3 The status bar's allocation (`app/src/app/status.rs`)

The `Minimal | Session | Full` thresholds are gone. `status_bar` now measures every head cell and
calls `status_layout(bar_w, head, widths, health_w, tail_w)` — a pure function, the `SourceRowLayout`
pattern — which returns which cells paint, the head's width, and whether each right-hand run paints.

**Drop order** (whole units; every cell of a unit carries the same tag and goes together):

| order | unit | what it is | why it goes at this point |
|---:|---|---|---|
| 1 | `DROP_RENDER` | `render` label + `x.x ms` | a diagnostic the Stats dock also carries |
| 2 | `DROP_LAGGED` | `lagged` label + count | the same |
| 3 | `DROP_ADAPTER` | `GPU` label + the adapter string | the widest cell (~200 pt), also in Settings → Advanced |
| 4 | `DROP_SPEED` | an output's `1.00x` | the finest detail of a live group |
| 5 | `DROP_SKIPPED` | an output's `· skipped n (x%)` | the same |
| 6 | `DROP_OUTPUT_MODE` | `output` label + mode/sessions | not live data; kept while any live figure fits |
| — | never | `fps`, `stream`/`rec` labels and bitrates | the bar's purpose |

A unit only goes once every unit before it is gone, so the collapse is reproducible from the tags.
If even the mandatory set cannot fit, the last resort stops before the cell that would overrun — a
word is never cut — and a group label is never painted without its value.

**No overlap:** the health run is kept when `head + health ≤ bar`, the tail when
`head + (health if kept) + tail ≤ bar`; the tail is right-aligned, so that inequality is exactly
"the three painted runs are disjoint". The head is painted with the returned mask and the selected
gaps are recomputed for the painted sequence (`run_gap`), so dropping a cell closes its gap.

Measured with the app's own 11 pt face and a live stream + recording: the head is 985 pt. At 1280 pt
(100 %) nothing drops; at 1024 pt (125 %) `render` goes; at 853 pt (150 %) `render` and `lagged` go
and the live figures stay; at 700 pt the adapter goes too. The head no longer exceeds any of them.

Tests (`app/src/app/status.rs` `mod tests`, all through the real builder and real font metrics):
`the_head_gives_up_whole_units_in_the_stated_order` (whole units, prefix-closed by level, live data
never dropped, fits at 1280/1024/853/700), `the_detail_and_tail_runs_never_overlap` (nine widths
including the old 1050-1160 pt band; the three runs never sum past the bar), and
`a_painted_head_never_ends_mid_word_or_without_a_value` (synthetic widths, 0…900 pt: painted width
≤ the bar, no label without its value, nothing dropped when it fits, an infinite bar paints all and
shows neither extra run).

Test-harness note: `crate::fonts::install` is once per process, so a second test `Context` would
measure egui's bundled face instead of the app's. `measured_widths` sets
`crate::fonts::definitions()` on its own context, which also makes the numbers above the shipping
ones.

### 8.4 Secondary windows (`app/src/app/dialogs.rs`, `app/src/add_source.rs`)

`fit_to_area(size, area)` scales **down** (never up) to fit, preserving aspect, and ignores a
degenerate area. The projector passes 960×540 through it; Add Source passes its 780×470 frame,
with `State::max_size` set from the app's work area when the dialog opens (`open_add_source`). At
150 % on 1280×800 the projector becomes 853×480 (16:9 preserved); Add Source is unchanged at 150 %
and shrinks only when the UI zoom is on top.

Test: `tests::fixed_secondary_windows_shrink_to_the_work_area` (projector keeps 16:9 and shrinks,
Add Source stays at 150 % and shrinks under zoom, neither is enlarged, a zero area is ignored).

### 8.5 The Settings dialog: floor from the work area, and a scrolling rail (§4.5, risk 4)

- **Floor.** `settings_floor(work_area)` is the 760 × 420 design minimum clamped to the work area
  (per axis); the window's default is `want.min(work_area)` as well, so at `ui_scale 2.0` on a
  100 % 1280 × 800 display it opens 640 × 400 pt instead of 760 pt wide, and its `min_size` is the
  same clamp. On a normal display the design size is unchanged (1400×860 screen → 1352×852 wanted,
  floor 760×420). The app feeds `work_area` on the existing per-frame path it already uses for
  `hotkey_status` (`app/src/app/mod.rs`, `if self.settings_win.open { … }`); with nothing reported the
  dialog falls back to its own content rect, which is never larger than the screen either.
- **Rail.** The rail's eight rows are wrapped in a vertical `egui::ScrollArea` with
  `auto_shrink([false, false])`. The style's scroll bar is the floating one (`ScrollStyle::default`),
  which allocates **zero** width, so the rows keep their 240 pt and nothing is restyled; the bar
  floats over the right edge only while scrolling. `rail()` returns the `ScrollAreaOutput` so a test
  can assert whether it had to scroll.

Tests (`settings_ui::egui_surface_tests`):
`the_settings_floor_never_exceeds_the_work_area` (150 % → 760×420; `ui_scale 2.0` → 640×400; per axis;
`None`; equals `clamp(design, area)` for four areas), `the_rail_scrolls_only_when_its_rows_do_not_fit`
(a 600 pt band does not scroll; a 300 pt band does, at offset 0, with the last row inside the
content), and `a_long_page_reaches_its_last_row_with_the_rail_at_the_top` (the Hotkeys form at
853 × 533: wheel over the body until "+ Add hotkey" and its hint are painted inside the viewport,
with `Home` still visible — the rail did not steal the page's height or scroll).

### 8.6 Copy and doc fixes

- `app/src/settings_ui.rs`: the GPU-frames hover no longer promises a reconnect/restart. It is now
  named once (`GPU_LINK_FRAMES_TIP`) and ends *"Applies to the next picture: the compositor
  re-evaluates it when the setting changes, so no reconnect is needed."* — matching
  `video_actions().link_frames` → `*self.gpu_link = …` in `apply_settings`
  (`crates/ferrous-engine/src/lib.rs:6312-6338,6479-6488`). Test:
  `the_link_gpu_hover_says_the_setting_applies_to_the_next_picture` asserts the new sentence is
  present, the old one absent, and that the tooltip the checkbox *shows* (hovered headlessly past
  `tooltip_delay`) contains "no reconnect is needed".
- The **GPU priority** hover had the same kind of wrong sentence ("Takes effect on restart"). It is
  now `GPU_PRIORITY_TIP`: *"Applies immediately: turning it on raises the process's GPU scheduling
  priority when you press OK. Windows has no call that lowers it again, so turning it off takes
  effect on restart."* — matching `video_actions().gpu_priority` → `raise_gpu_priority()`
  (`crates/ferrous-engine/src/lib.rs:6315,6342,6475-6478`) and the engine's own "no call that lowers
  it" note. Test: `the_gpu_priority_hover_says_it_applies_immediately` (string and rendered tooltip).
- `docs/archive/UI-POLISH.md` §6.4 now describes the cell-drop allocation instead of `status_detail`; §6.7
  says two 24 pt toggle slots (eye, lock) instead of three. Both now match the code.

### 8.7 The layout fits the 150 % envelope (853 × 501 pt)

**What forced 960 × 600.** It was the design minimum, and the *width* is what the content actually
forces; the height has slack:

| constraint | arithmetic | needs |
|---|---|---|
| Sources toolbar (the widest fixed row) | 6 × 24 pt buttons + 5 × 4 pt gaps = 164 pt, + the dock body's 2 × 12 pt padding | **188 pt** of pane |
| Scenes toolbar | 5 × 24 + 4 × 4 = 136 pt, + 24 | 160 pt |
| Controls column | widest action label at the 11 pt shrink floor with its 20 pt icon gutter ≈ 120 pt, + 24; the footer stacks itself below 220 | 144 pt |
| Mixer column | `STRIP_MIN_W` 85, + 24 | 109 pt |
| `Both` side by side (canvas) | `2 × MIN_CANVAS_PANE_W` = 2 × 260 | 520 pt |
| Two canvases + both side columns + dock padding + splitter slack | 520 + 188 + 144 + 24 + ~64 | ≈ 940 → the 960 pt floor |
| Height | top bar 46 + status bar 30 + dock padding 24 + tab 34 + the tallest non-scrolling body (Scenes toolbar 34 + list floor 30) | ≈ 200; the 600 pt floor has ~400 pt of slack |

At 853 pt the Ferrous preset gave the left column `0.19 × 829 = 157` — **below the Sources
toolbar's 188** — and the right column 175, below the Controls' 144 only by luck. That is the clipping
the audit found. The *canvas* has no fixed minimum (it is a picture), so the fix is to take width from
the canvas, not to lower the toolbars'.

**The reductions, in the order they apply:**

1. **The status bar's drop order** (built in §8.3) — no width budget needed beyond the bar itself; it
   drops whole cells in its stated order instead of clipping. Already in place at 829 pt (the bar's
   content width at 853).
2. **The narrow preset** (`layout::Preset::Narrow`, `SimpleNarrow`; `layout::NARROW_LAYOUT_BELOW_W =
   (SIDE_COLUMN_MIN_W + 12) / 0.19 + 24 ≈ 1077`): the left column takes 26 % instead of 19 %, the right
   keeps its 26 %, the canvas gives up the rest. At 853: 215 / 159 / **454**; at 1024: 260 / 192 / 548;
   at 1280 and above the normal preset is unchanged. The breakpoint is where the normal left column
   reaches 188 with a 12 pt margin for sub-pixel rounding (`0.19 × (1077 − 24) = 200.1`).
3. **The canvas**: 454 pt is a picture and can take it. `Both` stacks there (its own threshold is
   2 × 260), which is the design's own rule, not a clip.
4. **Nothing else is lowered.** The mixer strip (85), the source slots (24), the tab strip (44), the
   rail (240) and the Settings floor (760/420, §8.5) are untouched. A dock the user drags below its
   content minimum still scrolls (Scenes/Sources own lists, the Controls column, the mixer's
   horizontal strip row, the stats dock) or is a canvas; the tab strip elides its title.

**Who is reflowed:** only a built-in layout. Simple mode is locked to the preset and always adapts;
in Advanced the first frame adapts a profile that never saved its layout, and an existing arrangement
only while it still has the built-in shape (one dock per pane, none floating, `Layout::is_builtin_shape`).
A custom arrangement is the user's; `View → Layouts` resets it. The reflow keeps the mode's canvas
docks (`set_canvas_layout` re-applies them).

Tests (`app/src/layout.rs`):
- `the_builtin_layout_keeps_each_pane_at_its_docks_minimum` — runs the real `egui_stack::DockArea` at
  853×501, 1024×600 and 1280×800 with the width-appropriate preset and asserts, from the **laid-out
  pane rects**, that the Sources body holds its 6-button toolbar, the Scenes body its 5-button one,
  the Controls body its labels, the Mixer body its 85 pt strip, and the canvas is not a sliver.
- `the_builtin_layout_paints_inside_its_envelope_at_the_gate_sizes` — every painted shape (tab strips,
  bodies, splitter grips) is inside the dock area the app gives it at each size, and that area is
  inside the screen.
- `the_narrow_preset_is_where_the_normal_one_stops_fitting` and
  `the_narrow_preset_is_the_same_arrangement_as_ferrous` — the breakpoint arithmetic and that the
  reflow cannot lose a dock.
- `app::status`: the drop tests now run at **829 pt** (the bar's content width at 853) with a live
  stream and recording; the head drops `render`/`lagged` (and the adapter where needed) and keeps
  every live figure.

The top bar is outside this envelope: at 853 pt its content (logo 26, title block ≈ 146, five menu
buttons ≈ 276 and the Simple|Advanced switch 180) is ≈ 700 pt, inside 853; the exact face metrics are
**`[needs screen]`** if a longer translation or a wider face ever changes that.

### 8.8 What remains

- **Nothing in the app's own layout needs code for the gate.** The default (and Simple) layout fits
  853×501; an Advanced layout the user arranged themselves is theirs.
- **12 `[needs screen]` items remain** (§5.3, with #1, #8 and #12 reworded to the fixed behaviour):
  status bar drop order at 150 %, hairline weights, icon stroke weight, the outputs grid, studio
  mode's `half`, `Both` stacking at 150 %, the 9.5 pt badge, first launch at 150 %, WebView2 after a
  DPI change, the projector on a mixed-DPI pair, the VST3 editor, and Settings' rail scroll
  bar/cramped 2.0 layout. Plus the top bar's exact metrics at 853 (above).
- Mixed-DPI remains unvalidated (#9, #10) and is still listed as KI-21/KI-26 territory.

---

## Appendix — method and limits

- Read in full or in the cited ranges: `app/src/theme.rs`, `app/src/layout.rs`,
  `app/src/app/preview.rs`, `app/src/app/status.rs`, `app/src/app/mod.rs` (zoom, tiny window, dock
  area, top/status bar wiring, mixer rows), `app/src/app/sources.rs` (row layout), `app/src/docks.rs`
  (stats/row grid), `app/src/settings_ui.rs` (metrics, dialog frame, rail, header), `app/src/mixer.rs`
  (strip metrics), `app/src/main.rs`, `app/src/tray.rs`, `app/src/webdock.rs`,
  `crates/ferrous-vst3/src/editor.rs`, plus the vendored `egui`/`egui-winit` paths that implement
  ppp/zoom and the registry `epaint 0.37.0` text layout.
- Not attempted: building, running the headless tests, launching the app, or capturing pixels. The
  numbers in §4.1/§4.6 are arithmetic over the cited constants; the widths in §4.4 are estimates
  from ~5.5 pt/char at 11 pt and are marked as such. Every `[needs screen]` item is a prediction to
  confirm, not a finding; there are **12** of them (§5.3).
- Read for the rule, not the wording: `docs/archive/UI-POLISH.md` (§6.2 top bar, §6.4 status bar, §6.6 tab
  strip, §6.7 rows, §8 "needs a screenshot"), `docs/UI-POLISH-{DOCKS,SETTINGS,MIXER}.md`,
  `docs/archive/STARTUP-UI-BUDGET.md` §1 and §3, `docs/archive/A11Y-AUDIT.md` §7 (native-child DPI, Qt only).
- If a sibling lane changes `theme.rs`, `status.rs`, `docks.rs`, `dialogs.rs`, `controls.rs` or
  `scenes.rs` (the colour-only sweep owns them this round), re-check the line numbers; the
  *structure* (points everywhere except the physical-pixel seams listed in §1) is what this audit
  relies on.

