# REVIEW — performance batch (A2/A3, preview C1/C2, Link C1-C5/C9)

Read-only review of the uncommitted work, 2026-12-07. Nothing was built, run, cargo'd or committed.

**Status note (2026-12-08).** This is a snapshot of the code as it stood on 2026-12-07. Three of its
findings have since been fixed in `AUDIT-LINK-FULL.md` Phase 1, so the code quoted below is the
pre-fix state: **P1-2** (idle-trim makes the first picture after a resume read as seconds late) and
its `age > DISPLAY_LATE_US` line — L5 replaced the rule with "missed its own slot"
(`age_us > frame_period + 5 ms`, `receiver.rs:682`, §14.3); **P2-3** (`frames_skipped` means two
things) — split into `frames_skipped_in_flight` / `frames_encode_shed`, with the sum kept (§14.17);
and the "no `SenderStats` gauge" notes — C2's queue gauge and L8's ring gauge are published. Read the
audit for current behaviour, not this file.

**What was reviewed** (diffs captured at ~11:07):

- `crates/ferrous-render/src/gpu.rs` — A3 (hoisted Lanczos/bicubic weights) + the A2/A3 tests.
- `crates/ferrous-engine/src/lib.rs` — A2 (vertical target takes the fused NV12 pass) + `plan_nv12` tests.
- `crates/ferrous-link/src/{sender,receiver,timing,lib}.rs`, `examples/link_soak.rs`,
  `crates/ferrous-ffi/src/outputs.rs`, `tools/soak-link.ps1` — C4 (JPEG job trim), C5 (idle
  release + decode skip), C3 (hand-off latency), C9 (audio drop counter), C2 (queue gauge).
- `ui-qt/{textureitem,studiobridge,verticalpreviewcontroller,enginebridge}.{cpp,h}` — C1/C2 prefetch
  at `afterFrameEnd`, the cadence gate, the lease watchdog, `m_engineDestroying`.

Intent taken from `docs/archive/wip/perf/AUDIT-PREVIEW.md` (C1/C2/C6) and `AUDIT-LINK.md` (C2-C5, C9).

---

## 0. The tree moved while this was being reviewed — read this first

`git status` at the start listed all six preview files as modified (474 lines in `textureitem.cpp`
alone). At **11:13:44** `ui-qt/textureitem.cpp/.h`, `studiobridge.cpp/.h` and
`verticalpreviewcontroller.cpp/.h` were **reverted to `HEAD`** — `git status` now reports only
`enginebridge.cpp/.h` (the `m_engineDestroying` guard). Nothing was committed (`HEAD` is still
`bf54d86`), nothing is stashed.

That revert is **deliberate and measured**: `docs/archive/wip/perf/PREVIEW-CADENCE-ATTEMPT.md` (written after
my capture) parks the candidate at 78 → 8 → 7 compositor fps with the ring publishing into a window
that stopped presenting, and records the post-revert 95-98 fps as identical to baseline. The patch
itself is kept outside the tree. So the C1/C2 findings below are "what must change before a third
attempt", not "fix the patch in the tree", and the important parts are §P1-1 (why a lease across a
frame boundary is the wrong shape) and §P1-6 (what the design costs if it does work).

Consequences, all of them findings in their own right:

1. The C1/C2 work and the lease watchdog are **not in the tree**. Line numbers for those files below
   are the ones from the captured diff (`+`-side numbering); re-check them if the patch is
   re-applied.
2. `enginebridge.cpp:598-622` keeps a state machine (`m_engineDestroying` + two early returns) whose
   remaining consumers are the *committed* program-ring call sites
   (`enginepreviewsource.cpp:154`, `projectorwindow.cpp:1143/1164`). The guard changes the return
   code of `previewSharedRelease` during a reset from "released/unknown generation" to
   `FERROUS_E_NOT_RUNNING`, and both callers ignore the return value — harmless, but it means the
   guard currently protects one of the three panes (see P0-1).
3. `tools/soak-link.ps1` also grew after I captured its diff (170 → 350 insertions; it is being
   edited concurrently). I cite its checks by name where the line numbers have moved.
4. Before a third preview attempt: the C1 acceptance number (compositor fps ≤ 1.15 × ring fps) has
   never been produced by any attempt, and the reverted patch's own canaries were rate-based — see
   §"What the agents' own tests do not catch".

The Rust side (`gpu.rs`, `ferrous-engine`, `ferrous-link`, `ferrous-ffi`) was byte-identical
between the capture and now (hash-checked), so those findings stand as written.

---

## P0

### P0-1 — the `m_engineDestroying` guard does not cover the two paths that actually run on the render thread, and the guard itself is check-then-lock

**Where.** `ui-qt/enginebridge.cpp:5247-5268` (guarded), `:5320-5333` (**not** guarded),
`:598-622` (where the flag is raised).

**The mechanism.** `reset()` sets `m_engineDestroying` and then holds `m_engineMutex` across
`m_destroy(m_engine)` (up to the 5 s the comment admits at `:613-615`). The guard is:

```cpp
if (m_engineDestroying.load(acquire)) return FERROUS_E_NOT_RUNNING;
QMutexLocker lock(&m_engineMutex);          // <- can block for the whole destroy
```

Two problems:

1. **Not atomic with the decision.** A render-thread call that loads the flag one instruction
   before the GUI thread stores it still blocks on the mutex for the length of the join. The guard
   narrows the window; it does not close it. If the hang the comment describes is real, it is
   still reachable — just rarer, which makes it *harder* to reproduce rather than fixed.
2. **The panes that click most often do not use the guarded entry point.** `StudioBridge::acquire`
   (`studiobridge.cpp:615`) and `VerticalPreviewController::acquire`
   (`verticalpreviewcontroller.cpp:540`) both call `previewSharedAcquireTarget`, which takes
   `m_engineMutex` at `enginebridge.cpp:5324` with no guard. This is reachable **in the tree as it
   stands today**, without the reverted preview patch: at `HEAD` both panes call `acquire()` from
   `updatePaintNode`, i.e. on the scene-graph render thread, on every paint. The prefetch (when it
   returns) only moves the same call to `afterFrameEnd` — same thread, same mutex, no guard. Only
   `previewSharedRelease` (shared by all three panes) got the guard.

**Failure scenario.** Studio mode active (or the Vertical dock open), engine restarted — a settings
apply, a device switch, the GPU-reset path that `--verify` cases 250-259 drive. The GUI thread is
inside `reset()` → `m_destroy` joins the engine thread. The scene-graph render thread is inside
`previewSharedAcquireTarget` → blocks on `m_engineMutex`. Either the render thread stalls for the
whole join (visible as a frozen picture + a 1-5 s `[engine] destroy/join returned in …` line) or, if
the destroy path needs a Qt-side completion, the app deadlocks and the `--verify` watchdog aborts
the run.

**Also.** `m_engineDestroying` is cleared at `:622` *before* the second block (`:624-631`) nulls
`m_engine`; a render-thread acquire in that window takes the mutex, sees `m_engine == nullptr`, and
returns `FERROUS_E_UNSUPPORTED` instead of `FERROUS_E_NOT_RUNNING`. The pane counts that as an
acquire failure (`noteAcquireFailure`), which feeds the "recovering/reenable" state for a whole
frame during a normal reset.

**Fix direction.** Either (a) guard *all* render-thread entry points and make the check
`tryLock`-based (`if (!m_engineMutex.tryLock(0)) return FERROUS_E_NOT_RUNNING;`) so the decision and
the lock are one operation, or (b) stop holding `m_engineMutex` across `m_destroy` (`swap` the
handle and function pointer out under the lock, destroy outside it). (b) removes the class of bug;
(a) only narrows it.

---

## P1

### P1-1 — the lease watchdog releases the engine lease but leaves the node's single-lease latch closed, so the acquire loop it is supposed to "reopen" stays shut and the slot's `free` signal is deferred to a present that may never come

**Where.** `textureitem.cpp:1089-1107`, `studiobridge.cpp:1243-1258`,
`verticalpreviewcontroller.cpp:1172-1190` (the watchdog), against
`textureitem.cpp:616-622` (`acquireEngineFrame`: `if (m_engineLeaseHeld) return false;`) and
`:706-784` (`finishEngineFrame` / `releasePendingLease`, the only places that signal `free`).

**Why it is wrong.** The watchdog does:

```cpp
bridge->previewSharedRelease(generation);   // engine-side lease count -> 0
noteLeaseClosed();                          // item-side mirror -> 0
```

but the **node's** `m_engineLeaseHeld` and `m_enginePendingFence` are untouched, and the node is the
only thing that can call `Signal(free_value)`. So:

- `acquireEngineFrame()` still returns `false` (`m_engineLeaseHeld`), i.e. the comment "release the
  CPU lease here so the acquire loop reopens" is not what happens — the pane stays blind until a
  later `afterFrameEnd` runs `finishEngineFrame()` and clears the latch. That is precisely the
  event the watchdog fired *because* it was not happening.
- `crates/ferrous-render/src/shared.rs:513-520` keeps the slot `held()` while
  `acquired >= signal && fence < free`. Releasing the lease does not lower the per-slot acquire
  counter, so the slot stays held until the delayed `Signal`. The comment "the three-slot ring
  absorbs the delay" is true for one lost slot; it is an argument that the ring survives, not that
  the slot comes back.
- For the studio/vertical targets, the lease count reaching 0 also flips `ring.is_held()` false,
  which is the gate `preview_target_due()` uses — so the ring stops composing for exactly the period
  in which the pane cannot acquire, and the "4 Hz floor that re-opens a generation" has nothing new
  to acquire.

**Failure scenario.** Minimise the app for >1 s with a preview pane visible (Windows stops
presenting a hidden window, so `afterFrameEnd` stops). The watchdog fires, the slot is held with its
`free` unsignalled, the item's mirror says "closed" while the node says "held". Restore: the first
present signals `free` and unlatches, so the picture comes back — but one slot was unavailable for
the whole minimised period, and the *second* such pane (or a projector window, which has no
watchdog of its own) that loses a lease the same way leaves one slot for the whole ring, where
`choose_slot` (`shared.rs:234-247`) eventually stages a `stage_wait` on a fence that never advances
and the D3D12 queue stops. That is a hang, not a glitch.

**This is not theoretical.** `docs/archive/wip/perf/PREVIEW-CADENCE-ATTEMPT.md` records the same family of
failure measured: attempt 2 added exactly this watchdog plus the one-lease guard, and the run went
to `[texture] cadence | asks 30 paints 0 | ring frames 195 (advancing)` with the compositor at
8-7 fps — the ring publishing into a pane that could not acquire. Before blaming the cadence gate
for that number, note that the watchdog cannot reopen the acquire loop by design (the latch is on
the other object), so a single stranded lease is unrecoverable without a present.

**Fix direction.** One owner of the lease. Give the node a `releaseLeaseNow()` that signals `free`
and releases (that is `releasePendingLease`, which already exists and is correct), and have the
watchdog call it **on the render thread** at the next sync (`updatePaintNode`, before anything
else) instead of calling the bridge from the GUI tick. Keep the mirror purely as "how long has the
render thread been unable to close it", and assert (log) when the two disagree.

### P1-2 — C5's idle trim leaves `current` carrying a `due_us` from before the idle window, so the first picture after a resume is recorded as seconds late

**Where.** `crates/ferrous-link/src/receiver.rs:456-480` (`trim_idle` keeps the newest picture and
its original `FrameStamp`), `:526-557` (`take_due` → `record_displayed`), `:276-290`
(`age_us = displayed_us - due_us` → `handoff_age`, `handoff`, `frames_late`).

**Mechanism.** While idle the JPEG path skips the decode (`:1932-1940`) and REPEATs push
`frame: None`, so after the first idle trim there are no new pictures and `current` keeps the stamp
it had when the idle window began. The first `take_due` after the resume hands that picture out
with `displayed_us = now` and `due_us` seconds in the past:

```
age_us            = idle_duration
handoff_age.max   += idle_duration
handoff.max       += idle_duration      (via sched_lat_us + age)
frames_late       += 1                  (age > DISPLAY_LATE_US, timing.rs:66 = 5 ms)
```

**Failure scenario 1 (their own harness).** The capability they added *for this feature*:

```powershell
link_soak.exe --role receiver --pause-poll-at 20 --pause-poll-for 10 …
```

pauses polling for 10 s, so the resumed picture is recorded with `handoff_ms_max ≈ 10 000`, and the
new gate in `tools/soak-link.ps1` ("picture hand-off latency", `handoff_ms_max ≤ MaxLatencyMs`,
default 500) **FAILs** — and keeps failing until that sample rolls out of the 512-picture window
(~8.5 s at 60 fps). The C5 evidence command, run as documented, red-lights C3's criterion. The 3 s
`$settling` filter only excludes time after `connected` events, not after `poll_resumed`.

**Failure scenario 2 (product).** A Link source in scene A, the operator cuts to scene B for 20 s
(the compositor stops polling it, so it goes idle), then back to A. The first picture is reported to
the Link card and the perf log as ~20 s of latency and as a late frame. Every scene switch back to a
Link source does this.

**Fix direction.** In `trim_idle`, when the retained picture's `due_us` is already in the past,
re-base it (`stamp.due_us = now`, and drop the `sched_lat_us` for that picture) — or skip the
hand-off sample for the first `take_due` after an idle gap, which is the same exclusion the pacer's
3 s settle filter already encodes.

### P1-3 — A2 ships with no GPU-cost measurement, and GPU-BUDGET is binding

**Where.** `crates/ferrous-engine/src/lib.rs:5231-5266`, `:5313-5325`;
`crates/ferrous-render/src/gpu.rs:7514-7575` (the test).

The wiring is *shaped* correctly: `plan_nv12` for the vertical uses the program rule, `served` is the
size the pass writes, `needs_bgra_at(served)` suppresses the BGRA read-back only when the pass can
actually serve every non-encoded output, `Nv12Plan::Off` during a transition keeps the CPU blend on
BGRA (`set_bgra(v_bgra || transition.is_some())`), and the `-1`-rounded `nv12_size` vs the
`encoder_input_size` evenness means `same_aspect`'s exact cross-product can never hand a pass a size
`ready_made` would reject. I could not construct a case where the vertical output gets neither BGRA
nor NV12.

What is missing is the number. The common configuration (`RecordSettings::vertical_too` — `vcfg` at
`:2936-2939` and `:3351-3355` always asks for the vertical canvas size) plans `Nv12Plan::Canvas`:
**two full-canvas conversion passes replace one BGRA read-back**. For the program that trade was
measured (P1-1); for the vertical it has not been, on a canvas that is 1080x1920 and often shares an
iGPU with the program compose. `docs/GPU-BUDGET.md` classifies an unmeasured GPU-busier change as
`needs-proof`, and CLAUDE.md says "any speed change needs before/after numbers from `render_bench`,
the pipeline budget, or `gpu-probe`". There is no `render_bench` scenario, no `gpu-probe` phase and
no `pipeline-budget` line for the vertical target in this batch.

Secondary, same block: `outs` and `sizes` are two heap allocations made **per frame** while
`shared.outputs.lock()` is held on the render thread (`:5233-5249`). The old code did three
`is_some`/`any` checks and allocated nothing. This is the mutex the GUI thread takes to start/stop
outputs; the critical section just got longer for a plan that changes once in a session.

**Falsifier / acceptance.** `gpu-probe` and `pipeline-budget` with a vertical *record* running
(`vertical_too` on, 1080x1920 canvas, one FFmpeg vertical output) before/after; accept only if the
vertical phases do not rise and `readbacks` (BGRA) go to zero in the perf log, with
`--verify`'s vertical cases and the vertical-record report unchanged.

### P1-4 — A3 has no cost measurement, and its own test cannot support the "bit-identical" claim it is written around

**Where.** `gpu.rs:481-510` (`kernel_sample`), `:6756-6786` (`kernel_rgb`), `:8460-8515` (the test).

The hoist is an identity as far as I can check it: `wx[k+2]` holds exactly the expression the inner
loop evaluated, `w = wy * wx[k+2]` keeps the multiply order, `wsum` accumulates in the same order,
`r ∈ {1,2}` writes indices `1..4` / `0..5` of a 6-element array so every read is in range, and
`kernel_rgb` is only ever called with `radius` 1 or 2 (`:6790-6793`), so the dynamic index cannot
leave the array. `texel_at(ib, di)` is the old `texel` with the dimensions read once — same clamp.

Two things it does not establish:

1. **Cost.** The shader comment claims 6 kernel evaluations instead of 36. `wx` is indexed by
   `k + 2` where `k` depends on `r`/`radius`, which are function parameters — a dynamic index into a
   function-scope array. On some compilers that is *not* unrolled into registers and the array goes
   to local (scratch) memory, which can cost more than the 36 `sin`/`cos` it removes. Nothing here
   measures it, and the brief's GPU-budget rule applies to shader changes too.
2. **"Bit-identical".** The test compares the shader against a CPU reference with `worst <= 2`
   (1/255) and `mean <= 0.25`. A hoist that paired `wy` with the wrong column by one tap, or
   reordered a sum, would still land inside ±2/255 on a 4× enlargement in most pixels. The test is
   much better than nothing (it is independent code, so a systematic index swap is caught), but the
   comment overstates what is proven. If bit-identity matters, compare pre/post GPU output on a real
   scene (SSIM is not enough — use an exact diff), not against a fresh reference.

**Falsifier.** `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light` with a
Lanczos-scaled layer before/after: the GPU pass times must fall, and the output bytes must be
identical to the pre-change build.

### P1-5 — the three new soak gates have never been run, and one of them is a running max with an 8.5 s memory

**Where.** `tools/soak-link.ps1` — "picture hand-off latency" (~966-990), "send-queue depth"
(~1010-1055), `$MinAudioRatio = 0.99` (~118, used ~1106-1122).

The `latency_ms` bound is retained (good, not weakened), and the audio gate is *tightened* 0.3 →
0.99. But:

- the hand-off gate enforces `max` over each line's 512-picture window and takes the worst line, so a
  single 600 ms outlier (or the P1-2 resume sample) fails the run for ~8.5 s of pictures;
- `MinAudioRatio = 0.99` is the audit's *predicted* value (0.995-1.000); it has not been observed.
  The denominator now looks right (`sample()` runs before the `disconnected` line is written —
  `link_soak.rs:750` — so each session's `Samples1` is fresh), but the numerator cannot include the
  session's playout tail: `AudioDelay`'s queue (up to 400 ms of span) is discarded at teardown, so
  every session costs ~400 ms of the ratio. Two sessions in a 122 s run is ~0.7 %, i.e. the gate sits
  within ~0.3 points of the predicted floor with no measurement of the tail loss; a third session or
  a shorter run pushes it under 0.99 for a reason that is not a defect;
- the queue gate compares against a budget the script re-derives (`2 s PCM`, or
  `2 s × kbps/8 + 1 s PCM` for Hardware) rather than reading `queue_cuts`; if `audio` is off the
  sender's real budget is 64 KB and the script's is 384 KB, so the gate can pass while the app is
  ten times tighter (over-permissive, not a false alarm).

**What to run before this is a gate:** `-Minutes 2` (jpeg85, no kill) and `-Minutes 2 -KillAtSec 60`,
then the C5 command with `--pause-poll-at 20 --pause-poll-for 10`; record the hand-off max and the
audio ratio in `docs/archive/wip/link-soak/REPORT.md`.

### P1-6 — the cadence gate plus the `afterFrameEnd` prefetch move the displayed picture back by up to one ring period, and no counter in the patch can see it

**Where.** `textureitem.cpp:1398-1440` and `studiobridge.cpp`/`verticalpreviewcontroller.cpp`
equivalent (prefetch + `acquireEngineFrame`), against the tick's `gap` logic
(`textureitem.cpp:1114-1180`).

Before: the paint of frame N acquired the newest publication and drew it in N. Now: the end of frame
N acquires and binds it, and the *next* paint draws it — but the next paint is now gated to the
pane's cadence (`previewRingGapMs(cadence)` ≈ 29 ms at 30 fps) rather than the next 16 ms tick. So a
published picture reaches the screen up to one cadence period later than before: ~16 ms on the
program pane, ~33 ms on the studio/vertical panes. The C1/C2 evidence (`asks`, `paints`, `ring
frames`, compositor fps) is all rate-based and cannot see it; the audit's metric list includes
latency, and the whole point of C2 was to *not* present more, not to present later.

**Falsifier.** Measure the preview's glass-to-glass or publish-to-paint latency before/after (the
`[shared-preview-stats] … fps` line plus a `ferrous_qt` screen capture at 240 fps of a
millisecond counter in the scene), or simply compare the ring serial visible in a screenshot against
`[shared-preview-stats] seq` at the same instant. If the delta grows by one cadence period, either
prefetch one frame *earlier* consistently (bind at `beforeRendering` of the next frame, not the end
of this one) or keep the paint immediately after the prefetch.

---

## P2

1. **`push_jpeg_job` can exceed its own cap and drop the newest picture while keeping older
   protected ones** (`sender.rs:185-192`). `[A(must), B(must)]` + C → length 3, `position(!must)`
   is `None`, the `?` returns `None` *after* the push; the next push then drops C (newer) and keeps
   A/B. Bounded in practice (only a join sets `must_send`), but the invariant asserted in the test
   (`queue.len() <= JPEG_JOB_QUEUE`, `sender.rs:1520`) only holds for the test's inputs. Either
   refuse the push when nothing is droppable, or cap at `JPEG_JOB_QUEUE + joins_pending`.
2. **The wake-token comment's reasoning is wrong, even though the code is safe**
   (`sender.rs:762-764`). "If this fails the channel is full, i.e. there are already more pending
   tokens than queued jobs, so a worker will take this one" — a worker holding a token that finds an
   empty queue does `continue` (`:660-662`), so more tokens than jobs is the *bad* direction. The
   code is safe for a different reason: the job is pushed *before* `try_send`, so every receive after
   that point pops it, and `try_send` only fails when ≥ `2 × workers` tokens are queued. Write that
   invariant down (tokens ≤ jobs + workers) or the next edit will break it silently.
3. **`frames_skipped` now has two meanings** (`sender.rs:760` dispatcher drop, plus `push_frame`'s
   one-slot skip at `:1156`). The audit's C4 acceptance reads that counter; a run that shows skips
   can no longer say whether the dispatcher shed a stale job or the 1-slot channel was full.
4. **`LatencyWindow::summary` reads `count` twice** (`timing.rs:178-200`): `percentiles()` then the
   max loop. A sample recorded between the two reads makes `n` one larger than what the percentiles
   saw, so `max` can describe a picture the p50/p95 do not. Harmless in direction; either sample the
   count once or document it.
5. **Mixed samples in the hand-off window** (`receiver.rs:1839`): `sched_lat_us == 0` (no PONG yet,
   or the FFmpeg stream path) is recorded alongside full samples, so a link that switches codec
   mid-run, or a run that starts before the first PONG, has a bimodal p50 that means nothing.
   `d.ts == 0` as the "no timestamp" sentinel is also a guess (`d.ts` is a wall-clock µs value; 0 is
   a legal value in principle).
6. **`av_proxy_ms_*` changed unit by 1000×** (`link_soak.rs:720-723`, µs → ms). Correct fix, but any
   doc or saved report that quotes the old numbers now disagrees by three orders of magnitude
   (`docs/archive/wip/link-soak/REPORT.md`). Note it in the commit message.
7. **Two allocations per frame under `outputs.lock()`** on the render thread (`lib.rs:5233-5249`) —
   see P1-3. Reuse a buffer or compute the plan from the three iterators without collecting.
8. **`setHasFrame(node->fresh())` on every paint** (`studiobridge.cpp`/`verticalpreviewcontroller.cpp`
   updatePaintNode): `fresh()` is a 1.5 s acquire-age test, so a ring that is up but idle for >1.5 s
   makes the pane draw its last texture *and* report "no picture" at the same time — while
   `StudioBridge::statsChanged` (2 Hz) sets the same property back from `live()`, i.e. a 2 Hz flip.
   Before the change the paint set `true` on every acquire.
9. **`m_wantFrame` is one flag for two jobs** (asked-for-this-frame vs prefetch-armed) and
   `afterFrameEnd` *consumes* it. A second present for the same ask (another item's animation, a
   QML effect) sees `false` and skips the prefetch, so the next paint redraws the same texture and
   the pane drops a publication for an unrelated reason.
10. **`setTexture()` from `afterFrameEnd` is outside Qt's documented node-mutation window.** The
    whole C1 fix rests on the mark being honoured at the next sync. The audit says the same
    ("verify by the same counter, not by reasoning") — but the patch should carry that number, not
    just the argument.
11. **Renderer-state churn on plan flips** (`lib.rs:5318-5322` → `gpu.rs:873-885`): every change of
    `Nv12Plan` between `Canvas` and `Scaled` clears the NV12 textures and the spare pool. If an extra
    vertical output starts/stops, this reallocates 1080x1920 NV12 planes; harmless once, but it is a
    VRAM spike on a settings change, not a steady state.

---

## What the agents' own tests do not catch

- **A2**: `the_vertical_target_can_take_the_fused_nv12_pass` drives `GpuCompositor` directly
  (`set_want_bgra`/`set_nv12_size`), and `the_vertical_target_uses_the_program_rule` tests two pure
  functions. Nothing exercises the *engine loop*: a real `ferrous_output::Output` on the vertical
  target, the transition frame where `transition` is cleared at `lib.rs:4969` while `in_transition`
  is still true (both program and vertical then flip to fused on that frame — correct, because
  `p == 1.0` means the blend equals `to`, but untested), or the `served`/`needs_bgra_at` agreement
  with an output whose `frame_size` the pass cannot write.
- **A3**: the reference kernel is new code written in the same batch. A misreading shared by both
  (e.g. an off-by-one in `base`) passes. It also cannot see the GPU cost, the register spill, or the
  picture on a real scene.
- **C4**: the tests cover `push_jpeg_job` (pure) and `sample_queues` (pure). The worker/token race,
  the orderer under an actual overload, and the dispatcher's `last`/REPEAT interaction with dropped
  jobs are not covered — and the overloaded case is precisely what C4 exists for.
- **C5**: `an_un_drawn_source_releases_the_ring_and_resumes_on_the_next_poll` polls *immediately*
  after the trim, so it never produces the resume sample P1-2 is about; it also sets
  `last_take_us = None` by hand, a state no production path enters after the first poll.
- **Preview**: there is no test at all for the lease/watchdog/prefetch state machine. `--verify`
  proves pixels and the GPU-reset cases prove recovery, but nothing asserts "a lease taken at
  `afterFrameEnd` is closed exactly once", "the watchdog can always be followed by an acquire", or
  "no slot is left `held()` after a float/undock/minimise cycle". The patch adds a *self-check log
  line*, not an assertion — a stalled ring prints a warning and keeps stalling.
- **Nothing in the patch compares presents to paints automatically.** C1's acceptance is a manual
  `--bench` grep (`docs/archive/wip/perf/AUDIT-PREVIEW.md` §C1). Since the preview files were reverted, the
  next person to re-apply them gets no signal from CI that the counter moved the wrong way.

---

## Must fix before commit

1. **P0-1**: guard `previewSharedAcquireTarget` too, and make the check/lock one operation
   (`tryLock` or swap-then-destroy). As written, the highest-frequency render-thread caller of the
   engine mutex is the one path the guard does not cover.
2. **P1-1**: one owner for the lease. The watchdog must not release the engine lease behind the
   node's back; route it through `releasePendingLease()` at the next sync (render thread), which is
   the only place that both signals `free` and clears the latch.
3. **P1-2**: do not record a hand-off sample (or `frames_late`) for the first picture after an idle
   gap; re-base `due_us` in `trim_idle`. Otherwise the C5 evidence command fails the C3 gate.
4. **P1-3 / P1-4**: attach the numbers — vertical fused pass (`gpu-probe` + `pipeline-budget` with a
   vertical record running) and the A3 shader (`render_bench`, plus a byte-identical/SSIM guard on a
   real scene).
5. **P1-5**: run the soak (`-Minutes 2`, `-KillAtSec 60`, and `--pause-poll-at/for`) so the three new
   gates have a baseline, and record the hand-off max and audio ratio in
   `docs/archive/wip/link-soak/REPORT.md`.
6. **§0 / preview**: the six `ui-qt` preview files are parked, not shipped, and
   `PREVIEW-CADENCE-ATTEMPT.md`'s own numbers say the accepted design (a lease held across a frame
   boundary on a `consumers = 1` ring) starves the ring. Do not re-apply that patch as-is; if a
   third attempt is made, it must clear P1-1 and P1-6 first, and its acceptance is
   `--bench` compositor fps ≤ 1.15 × ring fps with `asks ≈ paints ≈ ring fps` over a 60 s run,
   plus `--verify-smoke` (preview block, GPU-reset 250-259) and one float/undock cycle.
   `m_engineDestroying` stays (P0-1 is a live bug in the committed tree), but guard the
   target-named acquire too.

## Measurements that would falsify each P0/P1

| # | Run | Falsified if |
|---|---|---|
| P0-1 | Settings apply / device switch with Studio mode on and the Vertical dock open, 20×, `FERROUS_PERF_LOG=1`; also `--verify` 250-259 | no `[engine] destroy/join returned in … ms` is ever followed (or preceded) by a stalled frame > 1 present, and no run wedges the render thread. If already true today, the guard is unnecessary — but then remove it rather than half-apply it |
| P1-1 | Minimise for 2 s, restore, 20×, with a projector window open; log the ring's reuse waits (temporarily expose `SharedCanvasRing::wait_count`) | no slot is ever left `held()` across the minimise, the first present after restore acquires within one present, and `wait_count` stays 0 |
| P1-2 | `link_soak --role receiver … --pause-poll-at 20 --pause-poll-for 10` + `soak-link.ps1` | `handoff_ms_max` after the resume stays ≈ the pre-pause p95 (± 1 frame) and `frames_late` does not move on the resumed picture |
| P1-3 | `gpu-probe` + `pipeline-budget`, vertical record on, before/after | the vertical phases fall and `bgra_readbacks` goes to 0 for the vertical target; if the phases rise, the fused vertical pass is rejected by GPU-BUDGET |
| P1-4 | `render_bench 10 gpu light` with a Lanczos layer, before/after | the scaler pass time falls and the pixels are byte-identical to the pre-change build |
| P1-5 | `soak-link -Minutes 2` and `-KillAtSec 60`, `-MinAudioRatio` at its default | audio ratio ≥ 0.995 both runs, hand-off p95 ≤ 60 ms / max ≤ 120 ms, no queue sample above the per-client budget, `queue_cuts = 0` |
| P1-6 | publish-to-screen latency of the preview (240 fps capture of a ms counter) before/after | the delta is < 1 frame at 60 fps on the program pane and < 1 cadence period on the 30 fps panes |
