# HUNT - who requests a shared-preview ring, and does the classic app read one?

**Scope:** the shared-preview wiring (`CanvasTarget` rings) in `crates/ferrous-engine`,
`crates/ferrous-render`, `crates/ferrous-ffi` and the two shells (`app/`, `ui-qt/`).
**Question:** `compose_size` keeps the full base canvas when `force_base` is set, and one of its
terms is `any_shared_wanted` - a shared-preview **request**. If the classic egui app asks for a ring
it never reads, P0-6/E ("compose at the consumer's size") is silently defeated in exactly the case
it was built for.
**Tree:** `ui/modern-shell`, 2026-12-08. Twelve lanes were active while this was written: by the end
`crates/ferrous-engine/src/lib.rs`, `crates/ferrous-render/src/gpu.rs`, `app/src/app/preview.rs` and
many other files were dirty from other lanes, so the line numbers below are as-read and will drift.
**Mode:** code reading + `render_bench` runs of an already-built binary. **No cargo/rustc/clippy/fmt,
no app launch** (owner's instruction from this point on). Every code change in section 6 is
**UNVERIFIED**.

---

## 0. Verdict

**The request was spurious in the classic app.** The egui shell has exactly one writer of a
canvas-target ring request: the FILTERS-AB pane (`app/src/filters_ui.rs`). The pane's own module doc
says it cannot sample the ring (`filters_ui.rs:22-24`, and the `Live` caption), and the only thing it
reads is the **metadata** (`engine.shared_target(CanvasTarget::Preview)`, `filters_ui.rs:432`) -
never a pixel, never a lease. So while the comparison toggle was on it

* put `CanvasTarget::Preview` into `any_shared_wanted` (`lib.rs:7104-7114`), which sets `force_base`
  (`lib.rs:7572`), so every program compose while the toggle was on ran at the **base canvas**
  instead of the preview's size (measured 1920x1080 vs 1280x720 = 2.25x the pixels; 9x on a 4K base);
* allocated the target's 3-slot ring at that size (**23.7 MB** at 1080p, 94.9 MB at 4K) and pinned
  the canvas to it (a live ring refuses a canvas resize, `gpu.rs` `reconfigure`);
* kept the A/B item's source running (`shown_items_for`) and paid one 1080p side compose into a
  picture nobody can draw;

for a picture this shell has no path to display - and it did that **without ever holding a lease**,
so even the engine's own "nobody holds the ring" gates saw no consumer.

The classic app **does** read one shared ring: the **multiview sheet** (`app/src/app/mod.rs:918` ->
`app/multiview.rs:30`). That ring is deliberately *not* a canvas target, never appears in
`shared_preview_cfg`, and never sets `force_base` - so it is a legitimate reader and not part of this
question. No canvas-target ring (program / preview / vertical) is ever sampled by the egui shell.

Fix (section 6): the shell now declares that it cannot draw the ring and therefore sends **no
request** (`SHELL_DRAWS_THE_PREVIEW_RING = false`). Reversible with one const. **Unverified** (no
build/test was allowed after the change was made).

---

## 1. The wiring: every writer, consumer and publication

### 1.1 Requests (the demand signal)

| Site | Target | Who calls it | Notes |
|---|---|---|---|
| `Engine::set_shared_target` `lib.rs:3544` | any | the app and the FFI | the single writer of `shared_preview_cfg[target]`; `None` withdraws |
| `Engine::set_shared_preview` `lib.rs:3533` | Program | legacy alias | same as `set_shared_target(Program, ..)` |
| `FERROUS_SHARED_CANVAS=1` `lib.rs:6834` | Program | the render loop itself, at startup | dev/env switch; a packaged launch does not set it |
| `ferrous_preview_shared_enable_target` `ffi/preview.rs:282` -> `set_shared_target` | any | the **Qt** shell (`SharedPreviewController` / `FiltersBridge`) | `consumers` is configurable (1..=4) |
| `app/src/filters_ui.rs` (`preview_frame`) | **Preview** | the **egui** shell | before the fix: `set_shared_target(Preview, Some(AB_RING))` when the A/B toggle was live; now behind `SHELL_DRAWS_THE_PREVIEW_RING` (false) |

No other request site exists in the workspace: the program and vertical targets are never requested
by the classic app, and the multiview sheet uses its own `set_multiview_grid` slot (not
`shared_preview_cfg`).

### 1.2 Consumers (leases)

| Registration | Site | Release |
|---|---|---|
| A ring generation for one consumer | `Engine::acquire_shared_target` `lib.rs:3591` / `lease_generation_locked` `lib.rs:3606` | `release_shared_preview(generation)` `lib.rs:3630` (also `prune_retired_shared_rings`) |
| The multiview sheet generation | `Engine::acquire_multiview_sheet` `lib.rs:3723` | same release |
| The engine's own publication hold | `publish_into_slot` `lib.rs:6055` takes one lifetime lease per published generation | replaced on the next publication; dropped with the compositor |
| A shell that samples without leasing | `Engine::set_multiview_sheet_displayed` `lib.rs:3769` (the egui sheet) | the shell sets it false |

`shared_target_held` (`gpu.rs:1558`) answers "does a window hold this ring" from the ring's lease
state; `shared_target_consumers` (`gpu.rs:1541`) is the *configured* consumer count, not the live
lease count. The egui app calls **none** of the registration calls for a canvas target.

### 1.3 Ring publication and retirement

* `preview_ring_due` (`lib.rs:8573`) = `preview_target_due` (`lib.rs:6089`):
  `ready && due && (held || !published)` - a generation's **first** frame is published so a consumer
  can acquire it; after that, a ring **nobody holds** composes nothing.
* Program/vertical rings publish through `blit_canvas_to` (`gpu.rs`, `publication_copies += 1`);
  a side target (preview/studio/A-B) draws directly into its slot (`compose_side_serial`,
  `gpu.rs:7658`), so it has no publication copy at all.
* Turning a request off disables the ring (`lib.rs:7676`), which retires it; a retired ring is kept
  only while a lease is in flight and pruned on release (`prune_retired_shared_rings`).

---

## 2. Request lifecycle

| Trigger | Request? | Consumer? | Withdrawn when |
|---|---|---|---|
| App launch | **no** - `Compare::default()` has `on: false`; the hook sends nothing | - | - |
| Preview dock opened/closed | no ring (`PreviewConfig` is the private read-back path, not `shared_preview_cfg`) | - | - |
| Properties > Filters section draws, A/B toggle **on**, item selected, preview on | **yes**: `set_shared_target(Preview, Some(AB_RING))` | **no** - the app never acquires/leases and never samples | toggle off, preview off, item deselected, or the section stops drawing for `DOCK_STALE` = 400 ms (`filters_ui.rs:336`) |
| The same, with the window **minimised** | **yes** (the hook is not gated on `window_hidden`; only Qt's `filterAbOnScreen` has that rule) | **no** | as above - a minimised app with the dock drawn keeps the demand (bounded by the dock, not by visibility) |
| Dock closed / another tab current | no (the section no longer draws) | - | 400 ms after the last draw |
| Qt shell opens its preview / A-B / studio pane | yes, via the FFI | **yes**, per-frame leases (`acquire_shared_target`) | the Qt controller withdraws on `paneVisible` false (§10.7 of `FILTERS-AB.md`) |
| Qt disconnects / exits | - | leases dropped with the process | retired ring pruned |

So there is no *unbounded* leak of demand: the worst case is "the A/B toggle stays on while the
filters section stays on screen (including minimised)", which is exactly the state in which the ring
is held every frame. It is a **leak of demand**, not of memory, only for as long as the pane is on
screen - but that is the steady state a user leaves it in.

---

## 3. Readers in the classic app (`app/`)

| Reader | Site | What it reads | Ring? |
|---|---|---|---|
| `engine.window_preview()` | `app/src/app/mod.rs:910` | the compositor's **private preview pass** texture (RGBA8, drawn on the window's device) | **no** (not a shared ring) |
| `engine.window_vertical_preview()` | `app/src/app/mod.rs:913` | the vertical renderer's private preview texture | **no** |
| `engine.window_multiview_sheet()` | `app/src/app/mod.rs:918`, drawn via `register_window_preview`, `set_multiview_sheet_displayed` at `app/src/app/multiview.rs:30` | the **multiview sheet ring** slot, sampled as an egui texture | **yes** - but the sheet is not a `CanvasTarget`, is not in `any_shared_wanted`, and never forces base |
| `engine.preview()` | `app/src/app/mod.rs:922` | the CPU/uploaded `PreviewFrame` | **no** |
| `engine.shared_target(CanvasTarget::Preview)` | `app/src/filters_ui.rs:432` | **metadata only** (size, generation) for the pane's caption | a consumer holds pixels; the app does not |
| `engine.multiview_thumbs()` | carousel | CPU thumbnails | no |

**Answer:** the classic app reads *a* shared ring only for the multiview sheet. It has **no live
consumer of any canvas-target ring**, and the A/B pane's request was the one spurious demand.

---

## 4. Why the A/B request is spurious (and not a window-preview reader in disguise)

* `filters_ui.rs:22-24` (module docs) and the `Live` caption both state the ring cannot be sampled by
  egui: it is a shared D3D12 texture opened under a consumer lease, and the pane draws the *program
  preview* instead, labelled "not the comparison".
* `app/src/app/mod.rs:899` calls `preview_frame`; inside it the only engine calls are
  `shared_preview_config_for`, `set_shared_target`, `set_filter_preview`, `filter_preview_status` and
  `shared_target` - **no `acquire_shared_target`, no `SharedPreview` pixels**. Nobody in `app/` calls
  `acquire_shared_target`/`acquire_multiview_sheet`.
* Because `preview_target_due` needs an actual hold, the A/B picture was not even kept current after
  the first frame (measured `filter passes 0.00/frame`, section 5): the pane's "live" caption could
  describe a picture that stopped updating, and the GPU cost was the base-size pin plus the ring.

The `window_preview()`/`preview()` readers above are a *different* path
(`PreviewConfig`/`preview_width`), not the shared ring; they keep working with the request withdrawn.

---

## 5. Measured cost of a request with no consumer

Prebuilt `target/release/examples/render_bench.exe` (built 15:22; the current tree also carries
another lane's encoder change to `force_base` and a VRAM-gauge change - neither touches these rows:
no output is attached and the scene is the light layout). RTX 4070 Ti SUPER, Dx12,
`FERROUS_GPU_STATS=1`, 6 s + 2 s warmup, one run each (counter noise on this PC is small for these
rows; the light scene's GPU compose is ~0.02 ms, so the **cpu-time** deltas are near noise - the
structural numbers are not).

| Row (scene / env) | Ring requested? | Consumer held? | **composed size** | **compose passes/frame** | filter passes/frame | publication copies | ring VRAM | canvas VRAM | work mean |
|---|---|---|---|---|---|---|---|---|---|
| `light` (classic app with no ring) | no | no | **1280x720** | **1.00** | 0.00 | 0 | 0 | 7 MB | 2.40 ms |
| `filters-ab`, `FERROUS_BENCH_AB_HOLD=0` (**the app's shape**: request, no lease) | yes (Preview) | **no** | **1920x1080** | **1.00** | 0.00 | 0 (side target, no copy) | **23.7 MB** | **11 MB** | 2.40 ms |
| `filters-ab` (a real consumer, the Qt shape) | yes (Preview) | yes | **1920x1080** | **1.50** | 0.50 | 0 | 23.7 MB | 11 MB | 2.61 ms |
| `light` + `FERROUS_SHARED_CANVAS=1` (program ring, no lease) | yes (Program) | no | **1920x1080** | 1.00 | 0.00 | **1.00/frame** (363 in the run) | 23.7 MB* | 11 MB | 2.44 ms |

\* the `light` row does not print the ring's VRAM; the ring is the same 3 x 1920x1080 BGRA.

**What the spurious request costs, per frame:**

1. **Full-size compose instead of the consumer size.** 2.25x the pixels at 1080p (9x on a 4K base;
   the app's preview width is the Preview dock's own width, `FerrousApp::sync_preview_config`'s
   `PreviewConfig::width`, `app/src/app/preview.rs` ~:703 at the time of reading, so a 640-wide dock
   is a 9x defeat at 1080p). This is the E invariant: it applied to every program compose while the
   toggle was on (when the Preview dock is closed there is no program compose at all, but the base
   canvas is still allocated and pinned).
2. **The ring and the pin.** 23.7 MB of ring (94.9 MB at 4K) plus the base canvas/read-back slots
   (11 MB vs 7 MB at 1080p). A live ring refuses a canvas resize, so the size cannot shrink until
   the request is withdrawn.
3. **A side compose nobody sees** (only while a consumer holds it; the app never did):
   +0.50 compose passes/frame, 0.003 ms GPU mean per compose at 1080p. For the app this was one
   compose per generation, not a stream (`filter passes 0.00/frame`).
4. **For the program target the same shape also copies the canvas every frame**: 1 publication copy
   (8.3 MB) per frame at 1080p, 33 MB at 4K. The app never requested the program target, so this is
   the upper bound of "request with no reader", not the app's cost.

Honest limit of the measurement: on the *light* layout the extra 2.25x area costs ~0.00-0.02 ms of
GPU compose time, because three draws of a scaled texture are not area-bound. The cost that matters
is the **composed resolution** (E) and the VRAM/pin, and it grows with the scene's fill cost (the
`4k`/`encode` rows are where 2.25x-9x area turns into milliseconds).

---

## 6. The fix (UNVERIFIED - no build, test, clippy or fmt was run after it)

**File:** `app/src/filters_ui.rs` (the file was clean in `git status`; the app lane's dirty file was
`app/src/docks.rs`). It is deliberately confined to the shell's own demand answer:
`crates/ferrous-engine`'s ring protocol is **unchanged**, because the engine cannot tell a
request-with-no-consumer from the enable -> acquire window the Qt shell needs (a ring is allocated
at the canvas size and pins it, so a lease-gated `force_base` would either shrink the Qt ring or
deadlock the resize).

What changed:

1. `const SHELL_DRAWS_THE_PREVIEW_RING: bool = false;` (`filters_ui.rs:362`, with the cost written
   down). This shell cannot sample a shared D3D12 ring; a request would be demand for a picture it
   cannot draw.
2. `live` in `preview_frame` is gated on that const (`filters_ui.rs:406`), so with `false` the app
   sends **no** `set_shared_target` and **no** `set_filter_preview`, and withdraws any it had
   (`ring_owned`).
3. New `PaneState::CannotDraw` + `pane_state_for(drawable, ..)` + a status line
   ("live comparison unavailable: this window cannot draw the shared preview ring"), so the pane
   does not promise a picture that is not coming; the program preview is still drawn as context.
   One new unit test pins the wording, the const, and that a drawable shell keeps the old states.
4. Module/hook docs now say the request is engine demand (`any_shared_wanted` -> `force_base`) and
   that this shell is not a consumer.

Why not the engine: `set_shared_target` is the only writer, and the engine has no signal for "this
requesting shell can read the ring" other than a lease - which arrives *after* the ring must exist
(the provider publishes a first frame at base so a consumer can acquire it). A dormant-request
protocol (ignore demand until an acquire attempt wakes it, then grow and re-create the ring) is
possible but is a protocol change to a frozen Qt consumer; it is recorded here as the alternative,
not done.

**Revert:** flip the const to `true`; nothing else in the engine changed.

---

## 7. Left unverified, and next steps

* **Every code change in section 6 is UNVERIFIED**: `cargo test -p ferrous` (and the render/engine
  tests), clippy and fmt were **not run** (owner's order). The new test
  `a_shell_that_cannot_draw_the_ring_says_so` is believed correct by reading only.
* The "after" proof for E is the `light` / `filters-ab FERROUS_BENCH_AB_HOLD=0` pair above: the
  app's shape after the fix is "no request", which composes **1280x720 at 1.00 pass/frame**, and the
  request-with-no-consumer shape composes **1920x1080 at 1.00** and holds 23.7 MB. Re-run both on
  the same binary as the app change to make it a same-binary pair.
* A real app-level measurement needs a launch (not allowed here): Properties > Filters with the A/B
  toggle on should show `pipe/frame: compose 1280x720 ... publication copies 0` and no
  `shared preview target enabled` log line.
* The Qt A/B has its own open gap (`FILTERS-AB.md` §10.8: the pane does not open the texture yet),
  so Qt's preview ring is honest but not yet visible; it leases, so its `force_base` is legitimate.
* Follow-up worth taking (not done): the egui A/B toggle now honestly says "unavailable", but the
  feature would need either the ring sampled through the window device (like the multiview sheet) or
  a CPU-preview A/B path (like studio's CPU fallback) to be parity with Qt.
* Line numbers in `crates/ferrous-engine/src/lib.rs`, `crates/ferrous-render/src/gpu.rs` and
  `app/src/app/preview.rs` were moving under other lanes during this read; re-grep the symbols before
  quoting lines.
* `app/src/filters_ui.rs` was clean when edited and is the only file this hunt changed. Several app
  files changed under it during the same hour (`app/src/docks.rs`, `app/src/app/preview.rs`,
  `app/src/main.rs`, ...) - review the filter-pane edit against whatever lands in the app lane.

---

## 8. Verification of the §6 change (2026-12-09, worktree `D:\fs-opt-ring`, `opt/ab-ring` @ `641f0a0`)

**Verdict: verified.** On this tree the egui shell sends no canvas-target ring request, a 1920x1080
session composes at the preview pane's own width, and no shared ring is allocated. No code changed
in this pass; the §6 fix was already at HEAD and only its screen claim was owed.

### 8.1 The rule in the code today (re-read, not assumed)

| Step | Site | What it does |
|---|---|---|
| The request | `Engine::set_shared_target` `lib.rs:3744`; FFI `preview.rs:282` | the only writer of `shared_preview_cfg[target]`; the egui shell's one call site is `filters_ui.rs:417`, inside `if live` |
| The gate | `filters_ui.rs:406` | `live = SHELL_DRAWS_THE_PREVIEW_RING && c.on && preview_enabled && selected && dock drawn`; the const is **false** (`:362`), so `live` is false for every toggle state |
| The size rule | `lib.rs:7304-7314`, `7788`, `compose_size` `718-752` | `any_shared_wanted` (a program or preview request, and the adapter supports a ring) is one term of `force_base`, and `force_base` returns the **base** canvas from `compose_size` before any consumer size is considered |
| The ring size | `gpu.rs:1418-1435` (`enable_shared_target_for`) | `SharedCanvasRing::new(&device, (self.width, self.height), ..)` - the ring is the **canvas**, at whatever size the compose step chose. `SharedPreviewConfig.width/height` are still "hints for future scaled canvases" (`lib.rs:365-369`), i.e. **ignored**: a request cannot ask for a smaller ring |
| Who wins | `lib.rs:7788` | any canvas-target request wins outright: base beats preview width, output size, everything. Among requests (program, preview) there is no competition - all of them mean base |

Consequence, before §6: the A/B pane's request (0x0, i.e. "canvas") put the preview target into
`any_shared_wanted`, so every program compose ran at the 1920x1080 base and the ring was 3 x
1920x1080 BGRA = **23.7 MiB** - for a picture the egui window never sampled (`filters_ui.rs:22-24`;
the pane reads `shared_target(Preview)` for its caption only).

### 8.2 Engine pair, same binary, dev profile, 6 s + 2 s warm-up, RTX 4070 Ti SUPER / Dx12

`target\debug\examples\render_bench.exe 6 gpu <scene> --warmup 2`, sequential, serialised on
`D:\fs-bench.lock`. The second pass is quoted for both rows; they ran back to back at ~59-60 fps (a
first pass, taken while another lane was building, showed the same structure at 38 fps).

| Row | Ring requested | Compose | compose passes/frame | `compose` ms/s (perf line) | compose GPU mean | canvas VRAM | ring VRAM | `vram` in pipe line |
|---|---|---|---|---|---|---|---|---|
| `filters-ab`, `FERROUS_BENCH_AB=off` (the app's shape: pane open, no request) | no | **1280x720** | 1.00 | **1.19** | 0.019 ms | 7 MB | **0** | 16 MB |
| `filters-ab`, request, no consumer (the pre-fix shape) | yes | **1920x1080** | 1.00 | **1.14** | 0.019 ms | 11 MB | **23.7 MiB** | 21 MB |

* **Pixels:** 921,600 -> 2,073,600 per compose = **2.25x**; a 4K base is 8,294,400 = **9x**. (The
  app's own pane width is smaller than the bench's 1280: P0-6 uses the drawn preview width rounded up
  to 64 px, so the session in 8.3 composed 512x288.)
* **`compose` ms/s does not move** (1.19 vs 1.14 = noise on this layout), exactly as §5 warned: three
  draws of a scaled texture are not area-bound on the light scene. The cost is the resolution (the E
  invariant) and the bytes, and it grows with fill.
* **Bytes:** +23.7 MiB of ring + 4 MB more canvas = **+27.7 MiB** of VRAM for the request. The ring is
  allocated at 1920x1080 because the size in `SharedPreviewConfig` is a hint, so nothing can ask for
  less - the fix has to be "do not request", which is what §6 does.

### 8.3 Live app session (the screen claim)

`target\debug\ferrous.exe` on a throw-away `FERROUS_CONFIG_DIR`: **1920x1080 @ 30 fps**, one 1920x1080
test-pattern item, Preview dock open and composing, `FERROUS_PERF_LOG=1 FERROUS_GPU_STATS=1`, 2.5 min.
The engine log (`stderr`, captured from the debug build) shows:

* `engine starting: 1920x1080 @ 30 fps, encoder hevc_nvenc`, then `GPU compositor reconfigured to
  1920x1080` - the canvas really is 1080p;
* `perf: 30.0 fps ... gpu busy 1.88 ms/s (ui 0.51, compose 1.25, encode 0.00, copy 0.00, readback
  0.00, nv12 0.00, preview 0.10, feed 0.00, other 0.02) ... kept on by: preview readback 100% |
  pipe/frame: compose 512x288, compose passes 1.00`;
* `GPU stats: ... shared 0, fences 0, ... preview gen 6` in all 15 samples (4500 frames);
* **no** `shared preview target enabled` line, and `program ring 0 published`.

So: 512x288 is the Preview dock's drawn width (505 px -> `fit()` rounds up to 512) - the compose is the
pane's size, not the canvas's. **The pin is gone.** The one state that could not be driven on this
desktop was the A/B toggle itself: another lane's file picker (`PickerHost.exe`, `Shell_SystemDialog`)
held a system-modal input shield, so clicks never reached the window. That state is unreachable code:
`live` is `false` whatever `c.on` is (8.1), so the toggle cannot change any engine call; the only
visible difference is the pane's status line.

### 8.4 Why no pixel can change

The pane has never drawn the ring. `compare_block` draws `program_texture()` - the compositor's window
preview or the uploaded CPU preview (`preview.rs:477-481`, `filters_ui.rs:645-653`) - dimmed and
captioned "Program preview - not the comparison"; the ring was only read as metadata for a caption
(`filters_ui.rs:432`). Withdrawing the request therefore changes **no pixel the window shows**; it
changes the pane's status line from a stale "live" claim to "live comparison unavailable: this window
cannot draw the shared preview ring" (`filters_ui.rs:580-583`), which is the honest state. A consumer
that does sample the ring (a shell that leases it) still requests it with 0x0 and still gets the base
ring and its `force_base` - §6 touched only `app/`, and the engine protocol is unchanged.

### 8.5 Still owed

* The A/B toggle with a *real* consumer (a shell that can sample the ring and therefore legitimately
  requests it) on a 1080p canvas: that is the Qt A/B path, not this shell, and its own open gap is
  `FILTERS-AB.md` §10.8.
* `compose_size` still has no way to express "this consumer only needs 1280x720": a ring request is
  still base-or-nothing. Making the request size real (`enable_shared_target_for` grows a size, the
  side compose's transforms scale into it - `FILTERS-AB.md` §3) would let the preview ring itself be
  smaller; it is a protocol change to a frozen consumer and was not done.

