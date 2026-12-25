# AUDIT — what repaints the classic (egui) app, and which repaints are unnecessary

**Scope:** the shipping egui shell (`app/src/**`, chiefly `app.rs`), the vendored egui/egui-winit
patches that decide *when* a frame happens (`vendor/egui`, `vendor/egui-winit`), and the engine
requests the shell makes per frame (`crates/ferrous-engine`). This is the plan the next lane
executes; **nothing here has been edited, built or launched by this audit.**

**Method:** read-only static audit of branch `ui/modern-shell` (working tree 2026-12-07 22:0x).
Every number quoted from a probe is marked **measured**; every saving is marked **expected** and
carries the scenario that would produce it. Line numbers are against the working tree as it stands.

**The problem, restated from the measurement** (`tools/idle-probe.ps1`, `docs/archive/wip/perf/IDLE-PROBE.md`):

| phase | GPU mean | GPU max | UI redraws/s | engine `compose passes` | `readbacks` |
|---|---|---|---|---|---|
| idle, live preview **off** | **4.84 %** | 23 % | **~15** | **0.19**/frame | **0.19**/frame |
| idle, live preview on | 10.5 % | — | 30 | ~0.5/frame | 0.5/frame |
| idle + 1000 Hz cursor sweep | 10.5 % (no delta) | — | 30 | — | — |

Three facts follow directly and drive the whole ranking:

1. **The pointer is not the cost.** A 1000 Hz sweep adds nothing measurable; the background loop is
   already running at its maximum achievable rate, so extra input cannot raise it. **Superseded
   2026-12-08:** that sweep was taken against a 0x0 helper window and never crossed the UI. With the
   real 1440x860 window the same sweep adds **+13.11 pp and 51.2 redraws/s**; the cause is the app's
   own unconditional pointer wake, not egui's hover logic. A 20 Hz sampled wake costs **~2.3 pp**
   (measured full-window floor), so the pointer is worth the rule but not the per-move wake. See §10.
2. **Every redraw costs the same ~3.2 ms of GPU.** 4.84 % of a 20 s window = 0.97 GPU-seconds; at
   15 redraws/s that is 300 frames, i.e. **≈3.2 ms GPU per present**, or **≈0.3 pp of mean GPU per
   redraw/s** (derived from the probe, ±50 %). The lever is therefore *the number of redraws*, not
   the cost of a redraw: 15/s → 0 is the whole 4.84 pp.
3. `0.19 compose passes/frame` **and** `0.19 readbacks/frame` at the same rate is the signature of
   **one compose that reads back its own canvas**, roughly once per 100 ms of engine frames
   (`PipelineCounters::summary` divides by engine frames — `crates/ferrous-render/src/gpu.rs:401-434`,
   frame counter `crates/ferrous-engine/src/lib.rs:6677`). With the preview switched off the shell
   asks for *no* programme picture — so one of the two 100 ms consumers in §3 is still running.

---

## 0. How a repaint happens (one page, so the rest reads)

- **eframe 0.37 splits the app in two** (`App::logic` then `App::ui`; `eframe/src/epi.rs:150-166`).
  While the window is **hidden**, eframe runs **no egui pass at all**, only `logic()`
  (`eframe/src/native/wgpu_integration.rs:702-726`). `FerrousApp` implements only `ui()`
  (`app/src/app.rs:7482-7714`), so every timer in this app is expressed as "repaint the window" —
  the state machine cannot tick without painting. That single design choice is why the idle cost is
  a repaint cost.
- **`FramePace` is the one frame clock** (`app/src/app.rs:33-100`). Preview frames
  (`app.rs:454`), pointer motion (`app.rs:461`) and the mixer (`app.rs:4380`) all ask through
  `wake_in(interval)`, which computes `due = last_frame_start + interval` and then
  `request_repaint_after(due - now).max(1 ms)` (`app.rs:84-88`).
  **If the last frame took longer than `interval`, `due - now` saturates to 0 and the wait becomes
  1 ms** — the request degrades from "30 Hz" into "as fast as this machine can present". The
  measured 15/s is the frame *time* (~66 ms), not the requested 33 ms.
- **An immediate `request_repaint()` costs two passes** — egui sets `outstanding = 1` and draws a
  settle pass (`vendor/egui/src/context.rs:141-144`). Everything on the idle path uses
  `request_repaint_after`, which costs one. Never add an immediate request to a per-frame path.
- **A repaint is a full window**: `ui()` redraws the top bar, status bar, every dock and the
  backdrop, then wgpu submits and presents. There is no partial/invalidation path in egui. So
  "one 33 ms meter tick" == "one full window present".

---

## 1. Findings, ordered by value

Legend — **trigger** = what keeps it on; **should be** = the demand condition to implement;
**saving** = expected, derived from ≈0.3 pp GPU per redraw/s (§above), to be confirmed with
`idle-probe`.

| # | Finding (function) | file:line | Trigger (what keeps it running) | Should be | Expected saving | Confidence |
|---|---|---|---|---|---|---|
| **F1** | **Mixer meter ballistics keep the 33 ms wake armed whenever any level is above the −60 dBFS display floor** (`mixer_dock`, `Strip::animating`, `Strip::step`) | `app.rs:4347-4381`; `mixer.rs:158-166`; floor `mixer.rs:31-35`; advance `mixer.rs:103-143` | Any channel whose peak is above `MIN_DB + 0.01` — a real microphone's self-noise (−50…−58 dBFS) is *always* above it, and `hold` decays for another 1.5 s + 20.5 dB/s. → `Some(33)` / `Some(100)` while unfocused → 30 asks/s → the present rate (15/s) | Advance the strips only while a **painted** value moves: `needs_frame()` = a bar moved ≥0.5 dB, a hold is decaying, `clipping()`, or the fader is easing. When settled: no timer at all; the audio thread asks for **one** repaint on a silence→sound crossing (edge, not poll). Fallback without an engine change: 250 ms probe after a 200 ms settle. See §2.1 for the exact code shape | **−14 redraws/s ≈ −4.5 pp GPU**; ~−40-60 ms CPU/s. This is the entire 4.84 % minus the residue | **high** — the only always-on timer in the default layout, and its 33 ms is *shorter* than the measured frame time, so the clock degenerates into a spin (F5) |
| **F2** | **`filters_ui` A/B ring keeps composing (and reading back) the selected item at 30 fps with the live preview switched off** (`preview_frame`, `AB_RING`) | request `filters_ui.rs:377-399`; config `filters_ui.rs:331-339`; engine coalesce `lib.rs:4567`; compose `lib.rs:6286-6327` | The Filters dock open with "Compare…" on. It never consults `ui.preview_enabled`, so it survives the switch that turns the programme preview off. Compose cadence is `FILTER_AB_COALESCE = 100 ms` → **0.17 compose + 0.17 read-back per 60 Hz frame** | Withdraw the request when `!settings.ui.preview_enabled` (the pane is drawing the programme texture and cannot present the ring anyway — see the module note `filters_ui.rs:22-24`), i.e. `let live = … && preview_enabled && settings.ui.filters_visible` | removes the measured **0.19 compose + 0.19 read-back/frame** (≈11 composes/s, each with one BGRA read-back): ≈1-3 pp GPU while the toggle is on; 0 in the default layout | **medium-high** — cadence matches the measurement exactly; needs the `kept on by:` line to confirm (§3) |
| **F3** | **The multiview carousel composes + CPU-reads back one scene every 100 ms and wakes the UI each time** (`shared.multiview`, `Multiview` window) | `app.rs:1036-1062`; engine `lib.rs:6452-6483`; `frame_notify` `lib.rs:6478` | `self.multiview_open` (the View menu checkbox, `app.rs:1350`). While open: 10 composes/s + 10 RGBA read-backs/s + **10 extra full-window redraws/s** | It is already demand-gated (closed = `compose 0.00`); the fix is the *rate*: 4 Hz for a scene grid, and no `frame_notify` for a thumbnail the user is not looking at (publish on the next UI frame instead) | −10 redraws/s **while the multiview window is open** + 0.17 read-backs/frame → ~3 pp GPU | **medium** — the other 0.17-0.19/frame candidate; not open by default |
| **F4** | **A minimised window is still painted at ≥10 Hz, and an occluded one is not slowed at all** (eframe invisible-window path; app's minimised/inactive branches) | `eframe/src/native/run.rs:21-27, 243-263, 376-382`; `is_invisible_or_minimized` `eframe/src/native/winit_integration.rs`; app: `app.rs:4356-4377`, `app.rs:5933-5964` | Minimised: eframe force-paints `PassMode::Full` every 100 ms (its own floor) and the app still walks every dock. Occluded behind a game: `WindowEvent::Occluded` is a **one-frame** repaint (`vendor/egui-winit/src/lib.rs:714`) and never reaches `ViewportInfo`, so the app cannot know and keeps its normal rate and presents offscreen | Minimised: keep eframe's floor but make the frame cheap — skip `tick()` + docks, paint the chrome only. Occluded: add `occluded` to the vendored `ViewportInfo` (same shape as `minimized`, one patch line in `vendor/egui-winit` + `vendor/egui`), then treat it as `minimised` in `sync_preview_config` and in the mixer gate | minimised: −10 redraws/s attributable to the app; occluded: −15 redraws/s (the "behind a game" case the meter comment at `app.rs:4356` is trying to solve) | **high** for the mechanism, **expected** for the saving |
| **F5** | **`wake_in` cannot slow down after a slow frame** (`FramePace::wake_in`) | `app.rs:79-89` | Any frame longer than the requested interval. `due.saturating_sub(now)` = 0 → `.max(1 ms)` → next frame immediately after this one. The 33 ms gate is a *floor on the rate*, never a rate | Schedule the next frame at `now + interval` (from frame **end/start-of-next**, not from `last`), and add a quiet rung: after N frames with `needs_frame() == false`, take the timer branch instead of the immediate one | none on its own; it is what makes F1/F4 measurable (15/s → 30/s max → 0) | **high** — code is unambiguous |
| **F6** | **Stats and Performance ask for 4 Hz while the data they show is 1 Hz** (`stats_dock`, `perf_dock`, sysmon) | `app.rs:3403`, `app.rs:3439`; sampling `docks.rs:1340-1345`; sysmon period `crates/ferrous-sysmon/src/lib.rs:243` (1000 ms) | The dock being open. The sparkline history samples at 250 ms but the system/GPU numbers only change once a second, and the per-source perf is a smoothed CPU figure | Stats: `want_tick(1000)`; Performance: 500 ms only while a row's graph is actually changing, else 1000 ms. Sample the history on the same tick as the data | −6 redraws/s per open dock (**−1.9 pp**); 0 in the default layout | **high** |
| **F7** | **The A/B, vcam and link-receiver panes use `ctx.request_repaint_after` directly instead of `want_tick`** | `app.rs:4267-4269` (vcam, 500 ms), `app.rs:5378` (contributor link stats, 500 ms), `filters_ui.rs` (none — good) | Those panes being open. Functionally correct, but they bypass the one place that coalesces wakes, so they add their own off-grid frame | route them through `want_tick(500)` so the idle tick takes the minimum and one frame serves all | ~0.3-0.6 pp while those panes are open | high |
| **F8** | **Per-frame work in `tick()` that only exists because every tick is a repaint** (`set_scenes`, `save_scenes_if_changed`, `filters_ui::preview_frame`, `register_window_preview`, `engine.preview()`, `status()`, `system()`, `mixer()`) | `app.rs:852-1097`, `app.rs:979-991`; `lib.rs:2441-2456`; `app.rs:776-788` | One full `SceneCollection` deep-compare under the engine mutex **per repaint** (`**s != *scenes`, `lib.rs:2443`), a second deep compare for the save (`app.rs:777`), 6+ mutex locks for pictures/status | not perf-critical once F1 lands; but it is why a redraw costs ~2-6 ms CPU. Move the compares behind a dirty flag (`layout.mark_dirty` already exists, `app.rs:5576`) | proportional: −CPU equal to the redraws removed | high (mechanism), low (value) |
| **F9** | **`theme::paint_backdrop` re-tessellates and alpha-blends a full-window 3-blob mesh on every redraw** (Glass theme only) | `app.rs:7552`; `theme.rs:505-564` | `theme == "glass"` (default is `graphite` → early return, `settings.rs:877`, `theme.rs:513-515`) | Cache it into a `TextureHandle` keyed `(theme, size, pixels_per_point)` and blit one quad; rebuild only on change | ≤0.1 pp GPU (fill-rate is not the bottleneck on a modern GPU); ~0.1 ms CPU/frame | low — listed for completeness, measure before doing |
| **F10** | **Hover tooltips ask egui for 60 Hz while the pointer moves over any labelled widget** | `vendor/egui/src/containers/tooltip.rs:416-430` | Pointer motion over a widget with `.on_hover_text` (the app uses these everywhere). Already patched down from "immediate" to 1/60 s | nothing — leave it; it is the *input* path and the probe shows the pointer is not the cost | 0 on idle; it is why the sweep cannot be used to tell the two paths apart | — |

**Residue after F1+F2+F3+F4:** the app's own idle wake list is then only the GoXLR probe
(`app.rs:1217-1222`, 3 s then 30 s), the update check (`app.rs:861`, network), the hotkeys/remote
threads (`hotkeys.rs:32-35`, `remote.rs:86`) and the 10 s autosave (`app.rs:7496`). That is 0
`UI redraws:` lines in a 5 s window — the acceptance signal `IDLE-PROBE.md:58` defines.

---

## 2. The fixes, concretely

### 2.1 F1 — make the meter strip demand-driven

The gate today (`app.rs:4347-4381`) has exactly one boolean:

```rust
// app.rs:4349-4352
for ch in &channels {
    let st = self.strips.entry(ch.id.clone()).or_default();
    st.tick(ch.levels.take(), ch.volume());      // advances EVERY channel, EVERY repaint
    animating |= st.animating(ch.volume());      // app.rs:158-166
}
// app.rs:4368-4377
let live = channels.iter().any(|c| c.active() && c.id != "soundboard");
let every = if minimised { Some(500) }
    else if animating { Some(if inactive { 100 } else { 33 }) }
    else if live { Some(1000) } else { None };
```

`Strip::animating` (`mixer.rs:158-166`) is `peak > MIN_DB + 0.01 || hold > MIN_DB + 0.01 || clipping`.
`peak` is `lin_to_db(level).max(MIN_DB)` (`mixer.rs:106-112`), so **anything above −59.99 dBFS is
"animating"** — and a real mic never drops below that, so `Some(33)` is armed for the life of the
process. The "audio arrives" case is fine; the "audio is a constant noise floor" case is not.

Shape to implement:

```rust
// Strip: fields next to peak/rms/hold/fader (mixer.rs:73-83)
last_painted: [f32; 2],          // dB as actually drawn last frame
gain: f32,                        // the target the fader is easing toward

/// The pixels will differ next frame.
pub fn needs_frame(&self) -> bool {
    (0..2).any(|s| (self.peak[s] - self.last_painted[s]).abs() >= 0.5)   // a bar moved ≥ ~1 px
        || (0..2).any(|s| self.hold[s] > self.peak[s] + 0.01)             // a hold is falling
        || self.clipping()                                                // the 2 s clip pulse
        || (self.fader - gain_to_pos(self.gain)).abs() > 1e-4             // fader easing
}
// `last_painted` is written where the bar is drawn (mixer.rs `bar` / `gradient_meter`),
// so the comparison is against the pixels the user actually sees, not the model.
```

and in `mixer_dock`:

```rust
let moving = channels.iter().any(|c| {
    self.strips.get(&c.id).is_some_and(Strip::needs_frame)
});
let every = if minimised { Some(500) }
    else if moving { Some(33) }      // 30 Hz while a bar is genuinely moving
    else { None };                   // settled: no timer (see the edge wake below)
```

**Reaching 0 instead of 1 Hz is not optional**: at the derived ≈0.3 pp per redraw/s, a 1 Hz floor
still eats ~0.3 pp and the gate is 0.25 pp. The clean route is the **edge wake from the audio
side**: `LevelTap::take` (`crates/ferrous-audio/src/lib.rs:258-271`) already knows a chunk arrived;
the per-channel writer can raise a "level above the floor" atomic, and the app's audio thread (or
the mixer's existing notifier) calls `ctx.request_repaint()` when that atomic crosses from false to
true. The UI then wakes **exactly when a sound starts** and never polls silence. A 250 ms probe is
the acceptable fallback (≈1.2 pp) if touching the audio crate is out of lane.

Do **not** leave `st.tick()` running for every channel while the mixer dock is closed (`app.rs:4349`):
the strips are only observable through the dock, so the ballistics can advance inside `mixer_dock`
(or at the tick rate, not the frame rate).

### 2.2 F5 — the clock must be able to go quiet

The problem is only the `due = last + interval; max(1 ms)` arithmetic (`app.rs:84-88`): it anchors
the deadline to a frame that has *already* overrun, so the wait saturates to zero and the next frame
runs immediately. Ask from *now* instead and let egui do the coalescing it already does (it keeps
the **minimum** delay of every request, `context.rs:164-173`):

```rust
fn wake_in(&self, ctx: &egui::Context, interval: Duration) {
    // A rate, not a deadline anchored to an expired frame: a slow frame must not pull the
    // next one forward. Same-pass callers still coalesce because egui keeps the minimum.
    ctx.request_repaint_after(interval.max(Duration::from_millis(1)));
}
```

The comment at `app.rs:74-78` explains why the deadline was anchored to the frame start (two 30 Hz
sources half a frame apart). That concern is satisfied by egui's min-of-all-delays on the *receiving*
side; what must not be reintroduced is a per-source timer that drifts against the cap. Keep
`pace.present()` (`app.rs:7512`) for diagnostics even if `last` is no longer used for the wait.

### 2.3 F2 — withdraw the A/B ring when the preview is off

`preview_frame`'s `live` (`filters_ui.rs:375-376`) should also require
`settings.ui.preview_enabled`, but the function does not receive settings today. Two options, in
order of preference:

1. pass one more bool from `app.rs:979` (`self.settings.ui.preview_enabled`), and in the `else`
   branch of `filters_ui.rs:386-392` withdraw the ring as it already does when the dock stops
   drawing;
2. or in `app.rs:979`, call `filters_ui::preview_frame` only when the preview is enabled (then
   `live` is false → the existing withdraw branch runs). This is the one-line version and is
   enough.

The A/B pane keeps working with the preview on; with it off the pane already paints the programme
texture and says the ring is not shown (`filters_ui.rs:22-24`).

---

## 3. The read-backs with the preview off (the 0.19)

First, what the shell asks the engine for **every frame** (`tick`, `app.rs:849-1063`) and what each
request can cost:

| request | file:line | with the preview off | cost |
|---|---|---|---|
| `set_preview_config(enabled:false, …)` | `app.rs:5932-5982` | one call, then unchanged | **no compose, no read-back** (`lib.rs:4932-4938`: `main_due = pcfg.enabled && …`) |
| `set_studio_scene(None)` | `app.rs:1034-1035` | studio off (`studio.rs:188-200` → `index_in` → `None`) | none |
| `set_multiview(false)` | `app.rs:1036` | off | none |
| `watch_source(None)` | `app.rs:2550-2553` (`tick_source_view`) | nothing watched | none |
| `filters_ui::preview_frame` → `set_shared_target(CanvasTarget::Preview, Some(AB_RING))` | `app.rs:979`; `filters_ui.rs:377-399` | **still requests while the compare toggle is on** | compose + BGRA read-back, 100 ms coalesce |
| `multiview_thumbs()` | `app.rs:1038-1042` | only while `self.multiview_open`; the engine composes one scene / 100 ms and reads it back (`lib.rs:6452-6480`) | compose + RGBA read-back, 10/s |
| `window_preview()` / `window_vertical_preview()` | `app.rs:984-991` | **polled every frame**, registration gated on `generation` (`app.rs:8721-8723`) | 2 mutex locks + 2 wgpu texture clones; no compose |
| `preview()` (CPU fallback frame) | `app.rs:992-1010`, again `filters_ui.rs:372` | polled every frame, upload gated on `serial` (`app.rs:993`) | lock + `Arc` clone; **no upload** |
| `status()` / `system()` / `perf()` / `mixer()` / `link_stats()` | `app.rs:1469`, `3376-3400`, etc. | reads of atomics/mutexes | no compose, no read-back |

So with the preview **off** and the default layout (`Preset::Ferrous`, `layout.rs:140-156`: Preview,
Scenes, Sources, Controls, Mixer) the engine *should* log `main canvas rendered 0 %; nothing needs
it` and `compose passes 0.00`. **The 0.19 means one of two things is asking:**

- **most likely F2** — the Filters dock's A/B ring is the only request that does not consult
  `preview_enabled`. Its 100 ms coalesce gives 0.167 compose/frame at 60 Hz and every compose reads
  the canvas back (BGRA), so passes and read-backs are 1:1 — exactly the measured 1:1;
- **or F3** — the multiview carousel: same 100 ms cadence, same 1:1 compose+read-back, plus a
  `frame_notify` that would also explain 10 of the ~15 redraws/s.

(Both land in the right class: one compose per ~100 ms = 0.17/frame at a 60 Hz engine clock, against
0.19 measured — within a 30 Hz phase or the probe window's arithmetic. The exact counters below say
which one it is; do not tune the estimate, read the log.)

**How the next lane proves which, in one run** (no code change):

```powershell
$env:FERROUS_PERF_LOG = "1"
# phase log, then look for:
#   perf: ... | main canvas rendered N% of frames; kept on by: <reason> <pct> | pipe/frame: compose passes X, readbacks Y (bgra Z)
#   UI redraws: N/s ... causes: <file:line> | <file:line>      (app.rs:1147-1157, RepaintCause)
```

- `kept on by:` names the term (`main_due`, `shared_wanted`, `studio mode`, `multiview`, `link`,
  …) — `lib.rs:5281-5299`, printed at `lib.rs:784-795`.
- `bgra 0.19` means a CPU picture read-back (compose or studio/multiview), not a shared-ring publish.
- `causes:` names the exact `request_repaint` call site (`RepaintCause`, `context.rs:283-332`), so
  the 15/s is attributed without guessing.

If both F2 and F3 are off and `compose` is still non-zero, the remaining candidates are: the
vertical wedge (only with `pcfg.enabled && pcfg.vertical` — off with the preview off,
`lib.rs:5884-5888`), the source projector (`self.source_projector`, `app.rs:2550`), the vcam
(`lib.rs:5288`), replay (`lib.rs:5287`), or a live Link with a receiver (`lib.rs:5228-5234`). The
`kept on by:` line says which.

**Not** read-back consumers, checked and cleared: the **Stats panel** (`docks.rs:946-1050` reads
`status/system/destination_status/mixer/link_stats` — numbers, no picture), the **Performance
panel** (`docks.rs:1330+` reads `engine.perf()` — CPU ms, no picture), the status bar
(`app.rs:1468-1607`), and the dock layout (it draws from settings).

---

## 4. Window not visible / minimised / unfocused / occluded

| state | does the loop stop? | where |
|---|---|---|
| **Hidden** (`ViewportCommand::Visible(false)`) | **Yes** — eframe runs no egui pass, only `App::logic`, and this app does not implement `logic` (`epi.rs:150-166`; `wgpu_integration.rs:702-726`). A repaint request still wakes `logic` only. | `eframe/src/native/run.rs:243-263` |
| **Minimised** | **No** — eframe paints it `PassMode::Full` and throttles the *scheduling* to ≥100 ms (`INVISIBLE_WINDOW_REPAINT_INTERVAL`, `run.rs:21-27, 246-263, 376-382`). The app further slows the mixer to 500 ms (`app.rs:4369-4370`) and switches the engine preview off (`app.rs:5946-5948`), but still walks every dock. | as cited |
| **Unfocused** | **No** — `preview_slow_when_inactive` caps the engine compose at 30 fps (`app.rs:5956-5964`) and the mixer at 100 ms (`app.rs:4371-4372`); the window itself keeps its rate. Note this is a *focused* check (`i.viewport().focused == Some(false)`), not a visibility check. | `app.rs:4358-4363`, `5933-5938` |
| **Occluded** (behind a game) | **No, and it is invisible to the app** — `WindowEvent::Occluded` produces one repaint and is otherwise dropped (`vendor/egui-winit/src/lib.rs:714`); `ViewportInfo` carries `minimized`/`focused` but not `occluded`, so `sync_preview_config` and the mixer cannot tell. The window keeps its full rate and still submits/presents every frame. | `vendor/egui-winit/src/lib.rs:714`, `app.rs:5933-5938` |

This is the case the code *intends* to handle ("Behind a game the preview is rarely looked at",
`app.rs:5953-5955`) and cannot, because it uses focus as the proxy. F4 fixes it.

---

## 5. Item 2 (texture per frame): audited — the uploads are already gated

Every picture path in this tree is serial- or generation-gated; **there is no ungated upload to
fix**:

| picture | upload site | gate |
|---|---|---|
| programme (CPU fallback) | `app.rs:997-1009` | `p.serial != self.preview_serial` (`app.rs:993`) ✔ |
| vertical | `app.rs:1019-1031` | `p.serial != self.vertical_serial` (`app.rs:1017`) ✔ |
| studio | `app.rs:1067-1079` | `p.serial != self.studio_serial` (`app.rs:1065`) ✔ |
| multiview thumbs | `app.rs:1049-1062` | per-slot `serial` (`app.rs:1046`) ✔ |
| source projector | `app.rs:2599-2612` | `serial` (`app.rs:2597`) ✔ |
| programme (GPU shared texture) | `app.rs:8724-8740` (`register_window_preview`) | `wp.generation` (`app.rs:8721`) ✔ |
| vertical (GPU shared texture) | same fn via `app.rs:986-990` | `generation` ✔ |

What *is* per frame and worth tightening (CPU only, no GPU): the two `engine.window_*_preview()`
polls at `app.rs:984-991` and `engine.preview()` at `app.rs:992` run even when no pane drew a
picture this frame. `self.preview_px` is reset every frame (`app.rs:5939`) and set only by
`note_preview_drawn` (`app.rs:5898-5911`), so the poll can be gated on
`preview_px != (0,0) || projector_open` for the main and `preview_px.1 > 0` for the vertical — but
this is a lock, not an upload; do it only if F8 is being done anyway.

---

## 6. Complete inventory of repaint requests (item 1)

Everything that can schedule a frame, with its trigger and verdict. "Edge" = fires on a state
change / a thread wake, safe; "rate" = fires on a timer, audited above.

| site | request | trigger | verdict |
|---|---|---|---|
| `app.rs:88` (`FramePace::wake_in`) | `after` | preview frame, pointer, mixer — the one clock | **keep**, fix the floor (F5) |
| `app.rs:454` (`set_frame_notify` → `pace.wake`) | `after` | **each published preview frame** — the pane's legitimate animation | keep |
| `app.rs:461` (`set_pointer_wake`) | `after` ≤60 Hz | pointer motion, coalesced | replaced by `pointer_need` (§10): drag/tooltip immediate, tracker 20 Hz, poll 20 Hz, nothing while the window already draws faster than 25 Hz |
| `app.rs:1087-1089` | `want_tick(250)` | a toast or a background output start pending | keep (visible only) |
| `app.rs:1090-1091` | `want_tick(500)` | recording/streaming status counts up (bitrate, speed, time) | keep |
| `app.rs:1198-1223` (`schedule_idle_tick`) | `after` | first pass `app.rs:1212` (edge); then GoXLR due (`3 s`, then `30 s`) with a 50 ms floor `app.rs:1217-1222` | keep |
| `app.rs:3403` Stats | `want_tick(250)` | Stats dock **open** | → 1000 (F6) |
| `app.rs:3439` Performance | `want_tick(250)` | Performance dock **open** | → 500/1000 (F6) |
| `app.rs:4267-4269` vcam | `after(500)` | vcam running | → `want_tick` (F7) |
| `app.rs:5378` link receiver | `after(500)` | Properties pane of a `LinkReceiver` | → `want_tick` (F7) |
| `app.rs:4378-4381` mixer | `wake_in(33/100/500/1000)` | **meter ballistics** | **F1** |
| `app.rs:5908-5910` (`note_preview_drawn`) | immediate | preview just re-enabled (once) | keep |
| `app.rs:979` (`filters_ui::preview_frame`) | (engine request) | compare toggle on | **F2** |
| `app.rs:1036-1042` multiview | (engine request + notify) | multiview window open | **F3** |
| `theme.rs:162` (`sync_access`) | immediate | high-contrast / calm changed (edge) | keep |
| `theme.rs:775` (`sync`) | immediate | theme/glass changed (edge) | keep |
| `settings_ui.rs:39` | immediate | FFmpeg probe thread finished (edge) | keep |
| `update.rs:161` | immediate | update-check thread finished (edge) | keep |
| `remote.rs:86` | immediate | remote client command (edge) | keep |
| `hotkeys.rs:34` | immediate | global hotkey (edge) | keep |
| `startup.rs:82` | immediate | first frame, only with `FERROUS_STARTUP_LOG=1` | keep |
| `presets_ui.rs:303` | `after(250)` | benchmark running (modal) | keep |
| `presets_ui.rs:523/531` | immediate | benchmark progress/finish (edge) | keep |
| `add_source.rs:273` | `after(300)` | Add-source dialog scanning for OBS | keep (modal; note: polls forever if the scan never returns) |
| `obs_ui.rs:107` | `after(500)` | OBS plugin host starting | keep |
| `obs_ui.rs:120` | `after(200)` | OBS plugin form not fetched yet | keep |
| `obs_ui.rs:148` | `after(1000)` | **any** OBS-plugin source's properties pane open | keep, but route via `want_tick(1000)` |
| `vst3_ui.rs:355/360` | `after(350/100)` | VST3 state save settling | keep |
| `vst3_ui.rs:365` | `after(500)` | a VST3 editor exists while its panel is open | keep (only that panel) |
| `setup.rs:326` | `after(200)` | first-run wizard running its benchmark | keep (modal) |
| `crates/ferrous-tiktok/src/dock.rs:197,364`, `panel.rs:927,1032,1041` | `after` | TikTok dock open (search debounce, room state, giveaway countdown) | keep; dock is not in the default layout |
| `vendor/egui/src/containers/tooltip.rs:428` | `after(1/60)` | pointer moving over a tooltipped widget | keep (F10) |
| `vendor/egui/src/widgets/spinner.rs:40`, `progress_bar.rs:132` | immediate | a spinner / animate progress bar **is drawn** | keep (both only inside modal windows here: `presets_ui.rs:296`, `setup.rs:313`, `obs_ui.rs:104/119`, `app.rs:3116`) |
| `vendor/egui/src/grid.rs:294`, `scroll_area.rs:995/1022/1268/1662`, `collapsing_header.rs:70`, `menu.rs:286/771`, `resize.rs:217`, `area.rs:611/708/752`, `theme/mod.rs:37`, `text_edit/builder.rs:924`, `text_selection/visuals.rs:313` | immediate/after | egui's own first-frame/scroll/animation bookkeeping | edge or interaction; no idle source found (`grid.rs:294` is `is_first_frame` only) |
| `egui_stack` (dock layout) | immediate | a **floating** window is moved (`floats.rs:1334`) | edge |

**`ctx.input(|i| i.time)`**: only two uses in the app — `mixer.rs:410` and `mixer.rs:1667`, the
clip-indicator pulse, gated by `clipping()` (`clip_age < 2 s`) and driven by the mixer's 33 ms wake.
There is **no** blinking recording dot, no scrolling text, no `Instant`-based UI animation in the
shell. Nothing in the app is on an unconditional 60 Hz path; the 60 Hz ceiling only appears when
`ui.max_fps == 0` (then `frame_interval()` is **1 ms** — `app.rs:55-62` — and the preview notifier
becomes an unthrottled loop), or through F5.

---

## 7. What must NOT change

These animate legitimately; gating them would be a product regression, not a saving.

1. **The preview pane's repaint per published frame** (`app.rs:454`, `app.rs:992-1010`). A live
   picture at the preview's rate is the feature. The only rate lever is `ui.preview_max_fps`
   (default = the UI cap, `app.rs:5956-5964`) and the existing 30 fps when unfocused — do not
   lower either without a product decision.
2. **Pointer motion** (`app.rs:461`, `vendor/egui-winit/src/lib.rs:520-548`). Dragging, resizing,
   hover feedback and the tooltip re-check (F10) must stay immediate-ish. **Updated 2026-12-08:** the
   old "costs nothing" reading was the 0x0 window; the real sweep cost +13.11 pp at 30–60 Hz. The
   gate in §10 keeps a drag immediate, a tooltip immediate, Eric at 20 Hz and everything else on a
   20 Hz sample — so hover still appears on the next sampled frame (≤50 ms), but a moving pointer no
   longer repaints at the frame cap.
3. **Recording/streaming status** (`app.rs:1090-1091`) and the toasts' countdown/expiry
   (`app.rs:1082-1089`). A running encoder's bitrate/speed/timecode must tick, and a toast must
   appear and disappear on time.
4. **The clip pulse and meter hold decay while they run** (`mixer.rs:103-143`, `409-413`,
   `1662-1670`) and the mixer's hover/mute crossfades (`mixer.rs:631, 1093, 1343, 1436`).
   `needs_frame()` in F1 is written to keep exactly these.
5. **Stats/Performance history while those docks are open** — moving graphs are the point; F6 only
   aligns the sample rate with the data (1 Hz), it does not freeze them.
6. **Scroll-area smooth scrolling, menus, collapsibles, resize handles, floating dock windows**
   (vendor/egui, `egui_stack`), and the first-frame `request_repaint` bookkeeping.
7. **The engine's idle gating and memoised compose** (`main canvas rendered 0 %`,
   `compose passes 0.00`). Do not "fix" the 0.19 by forcing composes or by adding a keep-alive.
8. **The A/B comparison while the preview is on and the pane can present it** (`filters_ui.rs`).
   Withdraw only when `preview_enabled == false` or the dock stops drawing (the existing
   `DOCK_STALE` rule, `filters_ui.rs:329`).
9. **The GoXLR probe cadence** (3 s while present/Settings open, 30 s after a minute of misses) and
   the 10 s autosave — both are already backed off; leave the floors alone.

---

## 8. Verification the lane must run (no launch in this audit)

1. **Attribute before changing** — one 20 s run with `FERROUS_PERF_LOG=1`; copy the `causes:` list
   from `UI redraws:` (`app.rs:1147-1157`) and `kept on by:` + `pipe/frame` from `perf:`
   (`lib.rs:784-795`). F1 is confirmed if `app.rs:4380` is in `causes:`; F2/F3 by which engine term
   is in `kept on by:`.
2. **After each fix**, `pwsh -File tools/idle-probe.ps1 -Keep` and compare with the 4.84 % baseline.
   Gate: idle-closed **mean ≤ 0.25 %** and **0 `UI redraws:` lines** in the sample window
   (`IDLE-PROBE.md:58-68`). Report mean, max and the per-second `samples.csv`, not just the mean.
3. **Pixels**: F1 in 33→settled mode changes only meter edges — no programme pixel changes, so
   SSIM/VMAF parity must be exactly 1.0 for the programme (`PIPELINE-REBUILD-BRIEF.md` §6). F2/F3
   change only an off-screen ring; verify with `pipeline-budget` that `readbacks` goes to 0.
4. **Responsiveness guard**: after F1/F5, drag a fader, resize a dock and move the pointer across
   the window (the `mouse-sweep` phase) and confirm the sweep still costs what it did (it must not
   have become the thing that wakes the app).

---

## 9. One-line summary for the ledger

> Idle GPU is 4.84 % because the *mixer meter* arms a 33 ms repaint for the life of the process
> (any mic noise is above the −60 dBFS display floor), `FramePace` cannot slow down after a frame
> that overran, and the engine still composes+reads back one picture every 100 ms with the preview
> off (A/B ring and/or multiview carousel). Make the meter advance only while a bar moves (plus an
> edge wake from the audio thread), fix the clock to schedule from *now*, withdraw the A/B ring when
> `preview_enabled` is false, and slow the Stats/Performance docks to the 1 s their data actually
> changes at.

---

## 10. The pointer path (measured 2026-12-08, supersedes the "pointer is not the cost" reading)

### 10.1 The measurement that changed the conclusion

The earlier sweep used `Process.MainWindowHandle`, which the tray wrapper resolves to a 0x0 helper
window: the cursor was parked at (0,0) and never crossed the UI. `tools/lib/window.ps1` now finds the
real 1440x860 `Ferrous Studio` top-level window and the probe fails (exit 2) on a 0x0 client.

| run | idle-open | sweep | delta | sweep `UI redraws/s` |
|---|---|---|---|---|
| real window, unconditional wake | 0.14 % | 13.25 % | **+13.11 pp** | **51.2** |
| same build, pointer wake stretched to 1 s (diagnostic) | 0.18 % | 0.26 % | **+0.08 pp** | ~1–2 |
| 10 Hz full-window floor (forced, see 10.4) | 1.09 % | 1.25 % | +0.16 pp | 10.0 |
| 20 Hz full-window floor — the shipped poll cadence (forced; every phase sampled, so the sweep cannot add) | 2.53 % | 2.36 % | −0.17 pp (noise) | 19.6 |

The 1 s diagnostic is the attribution: with the app's wake effectively gone, egui's hover,
tooltips and animations add **nothing** to the sweep. The cost is `FramePace::pointer_wake`, called
by `vendor/egui-winit` on **every** `CursorMoved` (the vendor gate coalesces to the frame cap, it
does not gate on need). 51 redraws/s is that hook at the UI cap.

### 10.2 Why a per-move hover hit test is not available here

egui only sees the new pointer position in the **next frame** (`egui-winit` buffers
`pending_pointer_pos`; `Context::begin_pass` hit-tests the last pass's `WidgetRects`). The app's
wake hook runs before that, with no position and no public widget-rect accessor, so it cannot compare
the hover id set per move without a vendor API change. The decision therefore has to be a **bounded
sample**, not a per-move id test. The `InteractionSnapshot.hovered` set is still compared once per
pass (`hover_ids` in `FerrousApp`) and passed to the decision; a change is drawn by the next sampled
frame and deliberately does **not** escalate the rate — chasing every widget crossing would recreate
the 30–60 Hz repaint.

### 10.3 The rule (`pointer_need`)

Inputs: last pass's hover change, any button down, a visible cursor-tracking widget (Eric), the
measured frame gap, and time left to the next poll.

| state | need |
|---|---|
| dragging | **Now** (window cap; a drag is never throttled) |
| Eric's card visible and nothing else drawing | **After 50 ms** (20 Hz; his pupils are decorative, and his own animation already asks 16 ms) |
| the window already draws faster than 25 Hz (`frame_gap < 40 ms`, e.g. a live preview at 33 ms) | **None** — those frames sample the pointer anyway |
| otherwise | **After the remainder of the 50 ms poll** (20 Hz) |
| poll already due | **Now** |

A tooltip is not an input to this decision: egui schedules the tooltip frame itself at the delay
(`vendor/egui/src/containers/tooltip.rs:436-441`, `request_repaint_after_secs(time_til_tooltip)`),
and `request_repaint_after` keeps the earliest request, so the poll can never delay it. (An earlier
draft carried a `pointer_tooltip` flag for this; nothing ever set it — egui's own deadline is the
real mechanism, and the flag was removed rather than left asserting a branch that could not fire.)

The 40 ms suppression is the key: a live preview (30 fps), a hover animation, a drag or Eric's 60 fps
frames already deliver the pointer; adding pointer frames on top only duplicates them. A drag
bypasses it. It sits just below the poll (40 ms = 25 Hz) so the poll's own 50 ms frames do not
suppress the next poll. The 20 Hz poll is the floor for a still window, so hover entry is never more
than 50 ms late (one poll interval); hover/tooltip deadlines then request their own follow-up frames
from egui. 20 Hz rather than 10 Hz is a product call: on a 240 Hz display with a 1000 Hz mouse a
100 ms sample reads as laggy, and the measured slope (~0.12 pp per redraw/s) prices the extra
10 frames/s at ~1.2 pp — still a ~5.7x cut against 13.11 pp.

### 10.4 The floor, measured

A static preview was forced to repaint at exactly the poll cadence (`schedule_idle_tick`'s preview
floor set to the interval for the measurement, then restored). Values are the **idle-closed** phase
(preview off, so the number is the full-window frame itself, not the preview upload):

```
static preview,  50 ms full-window repaint (20 Hz): 2.28 % GPU mean, 19.6 UI redraws/s   <- shipped cadence
static preview, 100 ms full-window repaint (10 Hz): 1.11 % GPU mean, 10.0 UI redraws/s
static preview, 1 s floor (shipped):                0.13 % GPU mean,  1.0 UI redraws/s
```

(2.28 − 1.11) / 10 = **0.117 pp per redraw/s**, consistent with the earlier ~0.107 estimate. Every
phase of a forced-floor run sampled at the forced cadence, including `idle-closed`, which is why
those baselines sit above the 0.13 % shipped figure; the 10 Hz → 20 Hz difference is the clean lever.

So the 20 Hz poll's frames cost **~2.3 pp** and the 10 Hz poll's cost **~1.1 pp**. 20 Hz was chosen:
on a 240 Hz display with a 1000 Hz mouse, a 100 ms hover sample reads as laggy, and the extra
~1.2 pp still leaves the sweep at roughly **+2.3 pp / 20 redraws/s** against **+13.11 pp / 51.2**
today — a **5.7x** cut. Going to zero needs a per-move hit test (a vendor/egui-winit API change) or
partial repaint; both are outside this lane.

The expected sweep after the rule is therefore idle-open plus ~2.3 pp at ~20 redraws/s (or less when
anything else is drawing: a live preview at 30 fps, a hover animation or Eric suppresses the poll
entirely).

### 10.5 Measurement status

The real-sweep run of the new build is blocked by the desktop: a `PickerHost` "Windows Security"
window (pid 31056, started 03:02) holds the foreground. `Set-AppForeground` cannot raise the app, the
probe reports `window focused = False`, and the cursor moves land on the dialog, not the app — a run
of the shipped build on 2026-12-08 measured `idle-closed 0.11 %`, `idle-open 0.12 %`, but the sweep
phase still drew **1.0 redraws/s**, i.e. no pointer events were delivered, so its +0.03 pp is not
evidence. The floor measurement above does not need focus and is valid; the sweep delta with the rule
is owed. Finish it after the dialog is dismissed:

```powershell
pwsh -File tools/idle-probe.ps1 -Minutes 1 -ConfigDir <static-profile>
```

Expect `mouse-sweep - idle-open` around **+2.3 pp** and `UI redraws/s` around **20**, versus +13.11 pp /
51.2 before. The `window client` gate must read 1440x860 for the sweep to count, and the sweep
`UI redraws/s` must rise above 1 — if it does not, the pointer never reached the app and the run is
invalid. The manual hover check rides the same session: park over a Controls button, a dock header
and a source row (highlight within one poll, ≤50 ms), park for the tooltip delay, and drag a source
(immediate — never polled). Any case that reads as laggier than the old immediate wake goes back to
`PointerNeed::Now`; the rule makes that a one-line change per case.
