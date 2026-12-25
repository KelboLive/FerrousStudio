# AUDIT — the program-ring "unheld grace" gate in `render_loop`

**Scope:** the gate at `crates/ferrous-engine/src/lib.rs` (`RING_UNHELD_GRACE_FRAMES`,
`ring_request_counts_as_consumer`, `program_unheld_frames`, `main_reasons[1]`, `shared_on`).
**Mode:** read-only, code reading only. No `cargo`, `cmake`, `git`, no `ferrous_qt.exe` (per the task).
**Branch:** `ui/modern-shell`. **Written:** 2026-12-05.
**Invariant it serves:** `PIPELINE-REBUILD-BRIEF.md:645` (§7.5 "Idle canvas stays idle") and
`gpu.rs:1083-1084` ("a target nobody displays must not compose").

---

## 0. Verdict

**The latch is real, deterministic, and reachable in ordinary use — the gate must not ship as written.**
The counter has the wrong zero point: `program_unheld_frames` counts *frames since a window last held
the Program ring*, which is true by definition for every frame of the process in which no ring exists
(dock closed at startup, ring withdrawn, device being rebuilt). It is only ever reset by `held`
(`lib.rs:4416-4417`), and `held` can only become true from a lease taken on a **published** frame
(`shared.rs:641-643`, `lib.rs:2233-2239`). Once the counter is past 60 while no publication of the
current generation exists, the engine will never publish the frame that would make `held` true:
a closed loop with no entry point.

Non-latching bugs in the same change: none found. The `main_reasons` split is correct (the array is
still `MAIN_REASONS.len()` = 10 entries, `lib.rs:264-277`, `4425-4436`) and `main_idle` /
`perf_log` are unaffected apart from the intended semantics.

Recommendation: **(b) fix with the generation rule** — the `preview_target_due` rule, reused, not
extended. Diff: `generation-rule.diff`. If a held pane is then measured to
stutter (see §5.3), fall back to **(c)**: withdraw-only + the reason-label split, which the shell
already implements (`Main.qml:494-498`).

---

## 1. Is the latch real?

### 1.1 The sequence (most common case: the Preview dock is closed at launch)

Line numbers are the current tree.

1. **Launch with the Preview dock closed.** The `paneVisible` binding (`Main.qml:494-498`) evaluates
   to `false`, so `SharedPreviewController::setPaneVisible(false)` runs
   (`sharedpreviewcontroller.cpp:147-156`), which calls
   `EnginePreviewSource::setEnabled(m_enabled && false)`. Its `setEnabled(false)` branch
   (`enginepreviewsource.cpp:61-95`) clears `m_enableRequested` and — because nothing was requested
   yet — never calls the FFI. `TextureItem::onTick` returns before `update()` for a hidden item
   (`textureitem.cpp:804-812`), and the engine path is skipped while `!enabled()`
   (`textureitem.cpp:953-956`): **no lease is ever taken, and no ring is ever requested.**
2. **The render loop counts anyway.** `program_unheld_frames` starts at 0 (`lib.rs:3962-3963`) and the
   block at `lib.rs:4416-4420` increments it on every tick where `shared_target_held(Program)` is
   false. There is no ring, so it is false. At 60 fps the counter passes 60 one second in; at 240 fps
   (an `fps` setting up to 240, `lib.rs:3823`) in 250 ms.
3. **The user opens the Preview dock, minutes later.** `setPaneVisible(true)` → engine source
   enabled → `poll()` → `probeAndEnable()` → `previewSharedEnable(0, 0, BGRA8)`
   (`enginepreviewsource.cpp:223-265`, FFI call at `:253-254`). The request is now real.
4. **The render tick** reads `requested_shared[Program] = Some`, so `shared_wanted = true`
   (`lib.rs:4131-4132`); it enables the ring in the apply loop (`lib.rs:4539`), and computes
   `program_ring_wanted = ring_request_counts_as_consumer(true, 3000) = false`
   (`lib.rs:288`, `4421-4422`) → `shared_on = false` (`lib.rs:4594-4597`) →
   `set_shared_preview_live(false)` (`:4598`) → the `if shared_on` publish block at
   `lib.rs:4761-4768` never runs → `shared.shared_preview[Program]` stays `None`.
5. **The consumer cannot hold.** `TextureItem::updatePaintNode` calls `previewSharedAcquire`
   (`textureitem.cpp:974`); `Engine::acquire_shared_target` returns `None` because
   `published[Program]` is `None` (`lib.rs:2233-2235`); the FFI maps that to `FERROUS_E_AGAIN`
   (`crates/ferrous-ffi/src/preview.rs:495-500`). Nothing to lease ⇒ `consumers() == 0` ⇒
   `shared_target_held(Program) == false` (`gpu.rs:1085-1091`) ⇒ the counter keeps rising.
   `onTick` retries every 16 ms (`textureitem.cpp:798-831`), so this is a hot, permanent retry.
6. **The shell's own recovery cannot break it.** At 4 s the stall detector disables and re-enables
   the ring (`enginepreviewsource.cpp:364-384`), at most twice (`m_reenableAttempts < 2`). The
   disable *destroys the only artefact that could have saved the gate*: it clears the publication
   (`lib.rs:2190-2192`) and retires the ring (`gpu.rs:984-996`, `shared_last = None` at `:992`).
   The re-enable builds a fresh generation with no publication, and step 4 repeats because the
   counter is still past 60. After two attempts the status is `engine shared stalled`
   (`enginepreviewsource.cpp:432-444`) for the rest of the process.

### 1.2 Why the assumed escape hatch does not exist

The user's hypothesis says "the preview can never come back without the shell toggling its request
(`setPaneVisible`)". **The toggle is the trap, not the escape.** The toggle's `false` half is exactly
`previewSharedDisable()` → `set_shared_target(Program, None)` → `shared.shared_preview[Program] = None`
(`lib.rs:2190-2192`). The `true` half then lands with the counter already past grace. Closing and
re-opening the dock therefore reproduces the latch by construction.

The only two things that break it today:

| Escape | Why it works | When it is *not* available |
|---|---|---|
| A publication of the **current** generation still exists (`shared.shared_preview[Program].is_some()`, `publish_shared_preview` `lib.rs:3774-3797`) | `acquire_shared_target` succeeds on the stale frame, `consumer_acquire` bumps `consumers` (`shared.rs:99-102`), one engine tick sees `held`, the counter resets and publishing resumes. One stale frame is shown. | Whenever the publication was cleared: withdraw (`lib.rs:2191`), a failed (re-)enable (`lib.rs:4567`), or a device rebuild (`lib.rs:5482`). Also impossible if the generation never published at all (step 4 of §1.1). A *successful* reshape (`gpu.rs:956-970`, a format/consumer-count change) leaves the **old** generation's publication behind: acquiring it bumps the *retired* ring's counter, which `shared_target_held` does not read (§3), so that does not rescue either. |
| Render-loop restart (`Engine::start` → new `render_loop`, `lib.rs:3455-3456`) | the local counter is re-zeroed | Requires a settings apply / engine restart. |

So: **a fresh generation created while the counter is > 60 is a permanent dead end.** The three
reachable ways to get there:

- **S1 (dock opened after launch)** — §1.1. Guaranteed if the dock is closed for ≥1 s after the
  shell starts and the ring was never requested before. Note the DIAGNOSIS scenario
  (`docs/archive/wip/gpu/DIAGNOSIS.md`, 30-minute soak with **no docks open**) is exactly this state.
- **S2 (withdraw → re-request on the same render loop)** — hide the dock / minimize for >1 s, then
  restore. `lib.rs:2191` clears the publication, `lib.rs:4574-4575` destroys the ring, the counter
  climbs, the re-request lands past grace.
- **S3 (device loss)** — `rebuild_compositors` clears the publication (`lib.rs:5482`) and resets
  `applied_shared` (`lib.rs:3987`) but not the counter; the next frame re-creates the rings. If the
  rebuild is longer than the grace (`enginepreviewsource.cpp:152-200` already expects re-acquire to
  take up to 120 ticks = 30 s), the new generation is born dead. The same thing happens on any late
  first enable at startup (a slow FFI `ready`, `E_BUSY` retries at `enginepreviewsource.cpp:268-272`,
  a re-probe after `FERROUS_E_UNSUPPORTED` at `:347-358`).

### 1.3 Numeric statement of the loop

```
unheld > 60  ──►  program_ring_wanted = false  ──►  shared_on = false
     ▲                                                    │
     │                                                    ▼
held = false  ◄──  consumers = 0  ◄──  acquire fails  ◄──  no publication  (lib.rs:4761)
```

There is no edge back into `unheld = 0` other than `held = true`, which requires a publication,
which requires `program_ring_wanted`. This is a latch, not a slow path.

---

## 2. Does `consumers()` count the engine's own publication hold?

**No.** Two counters on one shared struct, `crates/ferrous-render/src/shared.rs:79-90`:

- `users` — "pins the generation (the engine's publication hold plus every consumer)".
  `acquire()` (`shared.rs:94-96`) moves **only** `users`.
- `consumers` — "counts only the external leases".
  `consumer_acquire()` (`shared.rs:99-102`) moves both; `consumers()` (`:125-127`) reads only it.

The engine's publication hold is `preview.lifetime.acquire()` in `publish_shared_preview`
(`lib.rs:3786`, released by `PublishedGeneration` at `:3787`/`:3790-3795`), i.e. `users`.
`is_held()` reads `lifetime.consumers() > 0` (`shared.rs:641-643`). The lifetime is **per ring /
per generation**: it is constructed with `SharedPreviewLifetime::default()` for each new ring
(`shared.rs:595`) and cloned into each `SharedPreview` metadata (`shared.rs:718`). The only other
`consumer_acquire` in the tree is the FFI lease path (`lib.rs:2239`); the others are tests.

So `is_held()` is exactly "some FFI client holds a lease *right now*". Two consequences that matter
for the audit:

1. **It is a per-frame transient, not "is displayed".** The Qt consumer leases for the span
   `updatePaintNode` → `afterFrameEnd` only (`textureitem.cpp:974`, `:412-425`; released in
   `finishEngineFrame`, `textureitem.cpp:460-505`, called from the `afterFrameEnd` hook at
   `:927-933`), once per rendered Qt frame. That is the flicker the grace was written for
   (`lib.rs:279-282`). It is inherent: a 3-slot ring *requires* a release per frame to signal
   `free_value` (`shared.rs:655-695`), so there is no such thing as a persistent lease.
2. **The only workload that exercises the existing Preview precedent holds one lease for the whole
   run** (`crates/ferrous-engine/examples/render_bench.rs:478-532`, comment at `:479` "one consumer
   held for the whole run"). The bench's `FERROUS_BENCH_STUDIO_HOLD=0` row (`:520-528`) is the
   documented "configured but unheld" shape: *one* frame published, then nothing. The precedent has
   therefore never been run against a per-frame transient lease — do not over-read it as proof that
   per-tick lease sampling is a good rate signal for the 60 fps Program pane.

---

## 3. Is `shared_target_held(Program)` safe to call on every tick?

**Memory-safe and race-free: yes. Semantically it reads the wrong generation: yes — and that is the
field that "tears".**

- `Renderer::shared_rings` (`gpu.rs:2640-2646`) is owned by the render thread. Enabling,
  disabling and reshaping all happen in `render_loop`'s apply loop (`lib.rs:4521-4579` →
  `gpu.rs:946-996`). The FFI thread only writes `shared.shared_preview_cfg` under its mutex
  (`lib.rs:2183-2193`); it never touches `shared_rings`. So the call is not racing the FFI.
- The counter read is `Arc<AtomicUsize>` with `Ordering::Acquire` (`shared.rs:88-89`, `:126`), so
  even a concurrent lease from the Qt render thread is well defined.
- `shared_target_held` returns `false` when the ring is absent (`gpu.rs:1088-1090`), never
  dereferences a null.

What can be observed inconsistently is **`SharedCanvasRing::lifetime` — the `consumers` counter
belongs to the generation currently in `shared_rings[target]`, not to the generation a window is
holding.** `enable_shared_target_for` swaps the ring and pushes the old one into `shared_retired`
(`gpu.rs:956-970`); a consumer that is still leasing the old generation keeps `consumers > 0` on the
**retired** ring, while `shared_target_held` reads the **new** ring's fresh `0`. Same on
`disable_shared_target` (`gpu.rs:984-996`). With a stateless rule this costs one skipped compose;
with the sticky counter it is a latch trigger (S2/S3 above), because the counter is not keyed to the
generation.

Secondary, harmless: the gate at `lib.rs:4416` runs *before* the apply loop (`:4521`), so on the tick
that enables a ring it reads the previous tick's `shared_rings` (i.e. `None`). That is exactly the
case the generation exception must cover, and the counter treats it as "unheld".

---

## 4. The Preview rule, and the minimal correct Program gate

`preview_target_due` is called with `published = compositor.shared_target(target).is_some()`
(`lib.rs:5056-5061`), which is `shared_last[target]` (`gpu.rs:1038-1040`) — the ring's own "did this
generation ever publish" flag, cleared on every enable (`gpu.rs:970`) and disable (`gpu.rs:992`),
i.e. once per generation.

```
fn preview_target_due(ring_ready, held, published, due) -> bool { ring_ready && due && (held || !published) }
```

The rule is `held || !published`: **one frame per unpublished generation, then held only.** It is
*stateless* — a missed sample costs one tick, never the future — and it is the exact rule the
`render_bench` "unheld ring" row relies on (`render_bench.rs:521-527`: "The ring still publishes its
first frame of the generation (so a pane could acquire it); nothing else is composed because nobody
holds it").

The Program gate as written cannot use this rule because `program_ring_wanted` has to be known
*before* `applied_shared` is computed (`lib.rs:4421` vs `:4521`). It does not need it: the ready and
rate parts are already in `shared_on` (`lib.rs:4594-4597` ANDs `program_ring_due`,
`applied_shared[Program].is_some()` and `supported`). So `program_ring_wanted` only has to carry the
held/published decision, and it can be evaluated with `compositor.shared_target(Program)` —
render-thread-owned, cleared per generation, and the same "published" signal the Preview target uses.

Minimal correct version (same rule, one new name so both targets literally share it):

```
fn target_ring_due(held: bool, published: bool) -> bool { held || !published }
```

No counter, no `RING_UNHELD_GRACE_FRAMES`, no `main_reasons` shape change. The diff is in
`generation-rule.diff` (6 hunks: two pure deletions, four replacements; 27 added, 39 removed, net
−12 lines).

Why it satisfies the invariant:

- Request withdrawn (`shared_wanted == false`) → no compose, regardless of `held`. This is the S2/S1
  fix, and it is engine-side, so it does not depend on the QML binding.
- Request on, ring never published → **exactly one** Program composition (the one frame a consumer
  needs to take a lease). `main_reasons[1]` is true for exactly that tick, which is also what makes
  the pane show its first picture instantly on open.
- Request on, published, nobody holds → no compose. That is the 95.8 %-3D case in
  `docs/archive/wip/gpu/DIAGNOSIS.md`, still fixed.
- The counter cannot latch because there is no state to latch.

---

## 5. Recommendation

**Option (b): fix with the generation rule.** Not (a); (c) only as a fallback if §5.3 is measured bad.

### 5.1 Option (a), keep as-is — rejected

The latch in §1 is deterministic and hits the ordinary "open the Preview dock after launch" flow.
A preview that never comes back is worse than a composed frame nobody looks at. Also: the counter's
zero point is wrong on its face — it measures "no window held the Program ring", which is vacuously
true for every frame before the ring exists, so the gate can refuse the very first frame of a
generation. Nothing in the tree resets it except `held`.

### 5.2 Option (b), the generation rule — recommended

`generation-rule.diff` against the current tree. Shape:

1. delete `RING_UNHELD_GRACE_FRAMES` + `ring_request_counts_as_consumer` (`lib.rs:279-289`);
2. `preview_target_due` delegates to a new `target_ring_due(held, published)` (`lib.rs:3805-3807`);
3. delete `let mut program_unheld_frames = 0u64;` (`lib.rs:3962-3963`);
4. replace the counter block + reason with the stateless `program_ring_wanted` (five lines, no
   state) (`lib.rs:4412-4422`);
5. replace the two unit tests with two on `target_ring_due` (`lib.rs:7549-7570`);
6. (optional, text only) `MAIN_REASONS[1]`: `"program ring request (held)"` →
   `"program ring (held)"` (`lib.rs:268`), since the reason is now also true for the one
   unpublished-generation frame.

Keeps: the `main_reasons[0]` / `[1]` split, `shared_on`'s extra term, and the invariant.

### 5.3 The one risk to measure before believing (b) is enough

With (b), "publish this tick" now depends on `held` being true *at that tick*. The Qt lease spans
`updatePaintNode` → `afterFrameEnd` (`textureitem.cpp:974`, `:927-933`) once per rendered Qt frame,
so samples that fall in the gap cost one unpublished tick each. If the engine's frame clock and the
Qt render loop phase-lock, the Program pane could publish at a fraction of the engine rate — a
stutter the sticky counter was implicitly avoiding (at the price of the latch).

Measure, do not assume:

- `FERROUS_PERF_LOG=1`: with the pane up, `kept on by: program ring (held) X%` must be ~100 %, not
  40-60 %;
- the shell's `[engine-preview] engine shared texture · BGRA8 · WxH · N fps` line
  (`enginepreviewsource.cpp:435-438`) versus the engine `fps`;
- the verify suite's preview cases (frames must keep arriving; a smoke that opens the Preview dock
  is the regression test for this audit).

If (b) measurably halves the pane's publish rate, the conclusion is that a per-frame lease is the
wrong knob for a rate decision (it is a slot-reuse protocol, not a subscription) and option (c)
becomes the right answer — not a bigger grace.

### 5.4 Option (c), revert the gating and keep only the label split

Defensible, because the shell now withdraws the request by itself: `Main.qml:494-498`
(`previewDw.visible && root.visible && visibility !== Window.Minimized`) →
`sharedpreviewcontroller.cpp:147-156` → `enginepreviewsource.cpp:61-95` →
`previewSharedDisable()` (`:67-71`). With that binding in place, "nobody displays it" is already
"no request", so `main_reasons[1] = shared_wanted` (the request, with the honest label) is enough for
the hidden/minimized/non-current-tab cases, and keeping the `[0]`/`[1]` split keeps the observability
the DIAGNOSIS asked for.

Weakness, judged on code: the invariant would then depend entirely on a QML binding the engine cannot
enforce. The DIAGNOSIS failure existed precisely because that binding was missing, and (c)
re-introduces the same class of bug for any state where the pane is "visible" per KDDW but no item
leases the ring (QML component not instantiated, `previewSharedResolved()` false, LUID mismatch, a
0-size pane). (b) costs nothing for those states and does not depend on the shell.

So: **(b)**. Keep `Main.qml:494-498` in either case — it is what makes the request cheap to withdraw,
and it is what makes the withdraw-side test pass.

---

## Appendix — index of every line cited

Engine / compositor

| Claim | Location |
|---|---|
| engine publication hold moves `users`, not `consumers` | `ferrous-render/src/shared.rs:79-102`, `:125-127` |
| `is_held()` = `lifetime.consumers() > 0` | `ferrous-render/src/shared.rs:639-643` |
| lifetime is per generation (fresh per ring, cloned into metadata) | `ferrous-render/src/shared.rs:595`, `:718` |
| `publish_shared_preview` takes the hold, keeps the previous generation alive while replaced | `ferrous-engine/src/lib.rs:3772-3797` |
| acquire leases the published generation only (`None` ⇒ `E_AGAIN`) | `ferrous-engine/src/lib.rs:2230-2253`, `ferrous-ffi/src/preview.rs:486-500` |
| release / lease bookkeeping | `ferrous-engine/src/lib.rs:2257-2275` |
| `shared_target_held` / `shared_target` / `shared_target_consumers` | `ferrous-render/src/gpu.rs:1067-1097`, `:1037-1040` |
| ring swap keeps the old generation in `shared_retired` | `ferrous-render/src/gpu.rs:956-970`, `:984-996` |
| `shared_last` cleared per generation | `ferrous-render/src/gpu.rs:970`, `:992`, `:1120` |
| publish writes `shared_last` | `ferrous-render/src/gpu.rs:5036-5040`, `:5121-5126` |
| `reconfigure` refuses while a ring is attached (rings never move on resize) | `ferrous-render/src/gpu.rs:3307-3310` |
| `preview_target_due` + call site | `ferrous-engine/src/lib.rs:3799-3807`, `:5050-5084` |
| the gate in question | `ferrous-engine/src/lib.rs:279-289`, `:3962-3963`, `:4412-4422` |
| `shared_wanted` | `ferrous-engine/src/lib.rs:4128-4135` |
| apply loop / enable / disable / reshape | `ferrous-engine/src/lib.rs:4521-4579` |
| `shared_on` | `ferrous-engine/src/lib.rs:4593-4597` |
| publish only when `shared_on` | `ferrous-engine/src/lib.rs:4761-4768` |
| the `main_reasons` array shape and its perf print | `ferrous-engine/src/lib.rs:263-277`, `:4423-4441`, `:505-526` |
| withdraw clears the publication (FFI thread) | `ferrous-engine/src/lib.rs:2183-2193` |
| apply-`None` clears publication + disables the ring (render thread) | `ferrous-engine/src/lib.rs:4571-4576` |
| device rebuild clears the publication, resets `applied_shared`, keeps the counter | `ferrous-engine/src/lib.rs:3985-3990`, `:5472-5485` |
| the ring's unheld precedent depends on the one-frame rule | `ferrous-engine/examples/render_bench.rs:478-532`, `:572-590` |
| `render_loop` lifetime (counter is per render thread) | `ferrous-engine/src/lib.rs:3817`, `:3455-3456` |
| `fps` clamp (grace in seconds scales with fps) | `ferrous-engine/src/lib.rs:3823` |

Shell

| Claim | Location |
|---|---|
| withdraw on dock hidden / window minimised | `ui-qt/Main.qml:491-498` |
| enable at completion | `ui-qt/Main.qml:1773-1775` |
| `setPaneVisible` → engine source enable/disable | `ui-qt/sharedpreviewcontroller.cpp:147-189` |
| `setEnabled(false)` ⇒ `previewSharedDisable()` | `ui-qt/enginepreviewsource.cpp:61-95` (`:67-71`) |
| enable path / probe | `ui-qt/enginepreviewsource.cpp:223-280` |
| stall → disable+enable, at most twice | `ui-qt/enginepreviewsource.cpp:364-384` |
| GPU-reset re-open (bounded, 240 ticks) | `ui-qt/enginepreviewsource.cpp:97-207` |
| per-frame lease: acquire in the node update, release in `afterFrameEnd` | `ui-qt/textureitem.cpp:412-425`, `:460-505`, `:919-934`, `:952-1022` |
| retry cadence while the pane is visible / no acquire while hidden | `ui-qt/textureitem.cpp:798-834`, `:804-812` |
| consumer status text (`stalled`) | `ui-qt/enginepreviewsource.cpp:403-460` |

Binding documents

| Claim | Location |
|---|---|
| idle canvas stays idle | `docs/archive/PIPELINE-REBUILD-BRIEF.md:637-650` (§7.5) |
| "a target nobody displays must not compose" | `ferrous-render/src/gpu.rs:1083-1084` |
| a configured-but-unheld consumer must stay flat (`projector-idle`) | `docs/GPU-BUDGET.md:126-131` |
| the 95.8 %-3D empty-layout report this gate answers | `docs/archive/wip/gpu/DIAGNOSIS.md` §0, §4 |
