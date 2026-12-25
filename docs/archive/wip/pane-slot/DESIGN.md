# DESIGN — the preview pane leases the encoder's BGRA slot

**Status:** read-only design of `ui/modern-shell`, 2026-12-05. No `cargo`, `cmake`, `git` or
`ferrous_qt.exe` was run. Every file:line is from the tree as it is now. Numbers marked *estimate*
are calibrated from the two measured rows in `docs/archive/wip/copies/ANALYSIS.md` §5.1 and are labelled so;
everything else is arithmetic or a code fact.

**Builds on:** `docs/archive/wip/copies/ANALYSIS.md` (the two per-frame hand-offs and the ranked removals),
`docs/archive/wip/present/AUDIT.md:13-18` (the measured cost of a pane that stops painting), the binding
budget in `docs/GPU-BUDGET.md` §2–§3.

---

## 0. Verdict

Feasible, and **cheaper on the shell side than the analysis assumed**: the pane's engine path is
already generic over "a shared BGRA texture + a shared fence + an odd/even free signal", and the
encoder's BGRA slots are D3D11 NT-shared textures on the same adapter — the same thing
`TextureItem` already imports every frame (`textureitem.cpp:348-410`). **`ui-qt/textureitem.cpp`
needs no change at all**, and `enginepreviewsource.cpp` needs none either if the "which surface"
policy lives in `EngineBridge::previewSharedAcquire` (`enginebridge.cpp:4908-4918`). The design is
therefore: *one new engine-side publisher that speaks `FerrousSharedPreview` over the group's BGRA
slots, plus the per-slot pane fences the ring protocol already has, plus D1-B as the default when
the picture is encoder-bound.*

What it buys (estimate, calibrated in §5): with the pane visible and a 1080p60 NVENC recording,
`canvas copies 2.00 → 0.00`, `slot copies 1.00 → 0.00`, `encoder_direct_composes 0.00 → 1.00`, and
**3D 13.0 % → ~1–3.5 %** (`≈ −9.5…−12 pp`; the range is the 0.8–1.1 ms spread of one hand-off).
Against the *current* tree — which already ships the 30 fps program ring
(`enginebridge.cpp:4867-4877`) — the remaining saving is **≈ −7…−10 pp**.

One thing is not free, and it is the reason this document exists rather than a diff: **the encoder's
BGRA ring is depth 3 and would gain a second reader whose liveness is a UI thread.** A pane that
stops signalling free must not be able to starve the encoder, and a slot must never be overwritten
while the video processor is reading it. §2.4 and §6.2 define the rule; §6.3 says how to prove it.

---

## 1. Q1 — can the encoder slot be exposed with the *same* lease/fence/generation protocol?

**Short answer: the protocol fits unchanged; the mechanics that differ are four, and none of them
needs a new import path in Qt.**

### 1.1 What the pane actually requires of a source

`TextureNode`'s engine path (`textureitem.cpp:348-517`) needs exactly six things per frame:

| what | call | `FerrousSharedPreview` field |
|---|---|---|
| a size and a BGRA8 import | `OpenSharedResource1` + `makeRhiTexture(BGRA8)` (`:371-394`) | `texture_handle`, `width`, `height`, `format` |
| an adapter check | LUID compare (`:996-999`, `qtLuid()`) | `adapter_luid` |
| a fence to wait on | `OpenSharedFence` (`:380-387`), `context4->Wait(fence, signal)` (`:442-458`) | `fence_handle`, `signal_value` |
| a value to signal free | `context4->Signal(fence, free)` from `afterFrameEnd` (`:460-496`) | `free_value` |
| a cache key | one opened texture/fence per `(generation, slot)` (`:96-102`, `:357-410`) | `generation`, `slot`, `ring_size` |
| a CPU lease | `previewSharedAcquire`/`Release` (`:984`, `:501`) | `generation` (the release key) |

The encoder's slots can supply all six:

* **texture**: `fabric.rs:415-448` creates them as `DXGI_FORMAT_B8G8R8A8_UNORM`, `SHARED |
  SHARED_NTHANDLE`, on the compositor's LUID (`Conversions::luid`, `fabric.rs:560-562`), and each
  already has an NT handle the D3D12 device opens (`OpenSharedHandle`, `fabric.rs:442-446`). The
  same `IDXGIResource1::CreateSharedHandle` value is what the pane opens with
  `OpenSharedResource1` — **the identical call the D3D12 ring handle goes through today**
  (`textureitem.cpp:371`). D3D11-created vs D3D12-created makes no difference to that call.
* **fence**: `Conversions::new` already creates shared D3D12 fences on the D3D12 device
  (`fabric.rs:405-411`) and converts them to `ID3D11Fence` (`open_fence`, `fabric.rs:963-981`). A
  per-slot (*not* per-frame) fence is the same object one level down.
* **lease/generation**: reuse `SharedPreviewLifetime` + the engine's lease map
  (`engine lib.rs:2228-2273`) unchanged; the generation id comes from the same
  `SHARED_PREVIEW_GENERATION` counter (`gpu.rs:956`) so `release_shared_preview(generation)` stays
  unambiguous across both sources.

### 1.2 The four real differences

| | program ring today | encoder BGRA slot |
|---|---|---|
| **keyed mutex** | none — D3D12 fences | none — the slots are created **without** `D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX` (`fabric.rs:428-429`). The pane's *local* `VideoProducer` path uses a keyed mutex (`textureitem.cpp:182-281`); that path is not involved. A keyed mutex here would be *wrong*: the compositor writes from D3D12 and would have to `AcquireSync` on the render thread — a CPU block, against brief §7. |
| **handle family** | `ID3D12Device::CreateSharedHandle` (`shared.rs:422-425`) | `IDXGIResource1::CreateSharedHandle` (`fabric.rs:437-441`). Both NT, both opened by `OpenSharedResource1`. No change for the consumer. |
| **rotation** | a publish list: `prepare()` picks a slot, `publish()` returns its metadata; the newest published slot is what `acquire` hands out (`shared.rs:655-722`, `engine lib.rs:2228-2251`) | `BgRing::begin()` picks the next slot whose conversion has finished (`fabric.rs:606-621`), `convert()` records `last_use` (`fabric.rs:627-646`). There is **no published record**; one must be created (§2.1), and `begin()` must learn to skip a slot the pane is holding (§2.2). |
| **who signals free** | the compositor signals `signal` and the *consumer* signals `free = signal + 1`, both on the consumer's own fence (`shared.rs:684-688`, `:313-326`) | the *converter thread* signals `free` (`fabric.rs:824-829`) — a single fence for all slots and all frames, with per-frame values. It cannot be shared with the pane (two writers ⇒ the producer would unblock at whichever arrives first). The pane needs its own fence per slot. |

Two consequences worth stating plainly:

1. **The pane's wait and its free signal must live on the same fence object** —
   `beginEngineFrame` stores one `m_enginePendingFence` and `finishEngineFrame` signals *that*
   (`textureitem.cpp:419-423`, `:488-495`). So the encoder publication cannot use the group's
   `ready` fence for the wait and a different fence for free. It must use **one per-slot shared
   fence** which the compositor signals at `2k+1` in the same submit as the copy/compose and the
   pane signals at `2k+2` — byte-for-byte the ring's protocol (`shared.rs:13-20`, `:684-688`).
   That is one extra `add_signal_fence` per frame (`fabric.rs:597-599` already uses the same
   mechanism for `ready`).
2. **No new import path, no new Qt type, no new thread rule.** The only consumer-side work is
   *choosing* the source, which `EngineBridge` can do inside the existing four entry points.
3. **Choosing is not enough: the ring request must be withdrawn while the encoder source serves.**
   `shared_on` is `program_ring_wanted && …` (`engine lib.rs:4432-4433`, `:4604-4609`), so a ring
   that stays requested keeps the 1080p write *and* keeps `shared_live` set, which keeps D1-B off
   (`gpu.rs:4731`). The bridge policy is therefore three-state: encoder source available → call
   `previewSharedDisable()` (the ring) and lease the slot; encoder source `E_AGAIN` for >1 s →
   `previewSharedEnable()` again and lease the ring. This is also why stage 1 must be measured with
   `canvas copies` (it must be 1.00, not 2.00/1.50) and not just with the 3D column.

### 1.3 Where the new publication lives

`gpu.rs` knows, at `feed_encoders`, everything the struct needs (`feed_encoders`, `gpu.rs:1585-1647`):
`group`, `pending.slot`, `pending.value`, and after the submit `slot_acquired`/`serial`. Add a
per-group record built after `queue.submit` (`gpu.rs:5021-5035`) and an accessor next to
`shared_target` (`gpu.rs:1037-1045`); the `Renderer` wrapper (`lib.rs:488-521`) forwards it; the
engine copies it into a new `Shared::encoder_preview` (`Mutex<Option<PublishedSharedPreview>>`) once
per fed frame, next to `publish_shared_preview` (`engine lib.rs:3772-3795`), and the FFI exposes it
as `ferrous_preview_shared_acquire_encoder` (`preview.rs`, beside `:456-504`).

The publication must **not** hold an `Arc<Conversions>`: that would keep the conversion thread alive
after the last session detached (`fabric.rs:717-726` joins it on drop). Hold a small
`Arc<EncoderSlotSet>` instead — the three `ID3D11Texture2D` slots, their NT handles and the pane
fences — so a lease that outlives its group keeps the resources valid (the analogue of
`shared_retired`, `gpu.rs:964-968`) and closes their handles when the last lease ends.

---

## 2. Q2 — who owns "the slot is free"?

### 2.1 Today

* `SharedCanvasRing::prepare` is the arbiter for the preview ring: it picks a slot, stages a wait
  only if some consumer that acquired it has not signalled `free`, then advances
  `signal = max(signal, free) + 1`, `free = signal + 1` (`shared.rs:655-695`).
* `Conversions::begin` is the arbiter for the BGRA ring: it only asks "has the converter finished
  with this slot" (`last_use[s] <= free.GetCompletedValue()`, `fabric.rs:607-621`).
* `SharedSlot::holds` describes "held": `acquired[k] >= signal && fences[k].completed() < free`
  (`shared.rs:511-521`) — i.e. we only wait for a consumer that actually took the frame.

### 2.2 Two consumers, one arbiter

Two consumers *can* share the accounting, but **not one fence**:

* The converter is already consumer 0 of every write (it reads the slot in `VideoProcessorBlt`,
  `fabric.rs:817`). Its `free` fence stays exactly as it is.
* The pane becomes consumer 1 and gets **its own fence per slot** (`pane_free[3]`, created
  `D3D12_FENCE_FLAG_SHARED` on the compositor device in `Conversions::new`, published through
  `OpenSharedFence` like `ready`/`free` are today, `fabric.rs:405-411`). Values are per slot,
  odd from the compositor and even from the pane, so a fence never moves backwards.
* The **arbiter stays `Conversions::begin`** — it is the one place that decides a slot may be
  overwritten, and it must now ask both questions:

```
slot s is claimable when
    bg.last_use[s] <= free.GetCompletedValue()                  // converter done (today)
 && !pane_holds(s)                                            // NEW

pane_holds(s) = pane_signal[s] != 0
             && pane_acquired[s] >= pane_signal[s]            // the pane actually took this frame
             && pane_free[s].GetCompletedValue() < pane_signal[s] + 1
             && frame - pane_published_at[s] <= PANE_RECLAIM_FRAMES   // §2.4
```

(pseudo-code; the deadline is part of `pane_holds`, not a second term, so the rule has one owner.)

`pane_acquired[s]` is an `Arc<AtomicU64>` that the engine's acquire bumps with
`fetch_max(signal_value)` — the exact field the struct already carries (`shared.rs:194`, `:193-197`,
`engine lib.rs:2238-2240`). A slot the pane never acquired is never waited on, so a hidden pane and
a 30 fps pane cost the encoder nothing.

**No CPU block anywhere**: the compositor stages `add_signal_fence(pane_free[s], signal)` in the
same submit (`fabric.rs:597-599` shape), and `begin()` only polls `GetCompletedValue()`. That keeps
brief §7 ("fences not sleeps") and the render thread's no-block rule.

### 2.3 Code shape (one protocol, not two)

`shared.rs`'s `SharedSlot`/`SharedFence` (`:290-340`, `:498-521`) is exactly the bookkeeping the BGRA
ring needs. Extract it as `SlotLeases { fences: Vec<SharedFence>, signal, free, acquired }` and use
one per BGRA slot (3 slots × 1 pane consumer; 4 if the dock is ever shown twice, `MAX_CONSUMERS` is
already 4 in `shared.rs:76-77`). Then the odd/even rule, the `holds` predicate and the "never wait
for a consumer that did not acquire" rule live in one file, and `SharedCanvasRing` and
`Conversions` differ only in *who* acquires and *what* the writer does.

### 2.4 The stale-lease case, and why it is mandatory here

`docs/archive/wip/present/AUDIT.md:15-18` measured the failure mode on today's ring: **pane up 6.1 % 3D;
pane hidden but the ring still requested and the last lease never released 79.6 %**. A consumer that
stops signalling free does not degrade — it multiplies the cost, because the producer stages a GPU
wait every frame on a fence that will never advance.

If the encoder's ring inherited that, a wedged pane would *stop the recording* (no slot ⇒
`stalled` ⇒ skipped frames, `fabric.rs:615`, `gpu.rs:1662`) or freeze the queue. Therefore:

1. **Never GPU-wait on the pane in `begin()`.** When every slot is pane-held, the encoder's policy
   is to reclaim, never to block (the ring's `prepare` may wait; the encoder's `begin` may not).
2. **Reclaim deadline.** `pane_holds(s)` is valid only for `PANE_RECLAIM_FRAMES` (suggest 15 ≈
   250 ms — 4× the longest legitimate hold, one Qt frame). After that the slot is claimable, the
   publication for that slot is dropped (the pane's next acquire gets a newer one), and
   `encoder_slot_reclaims` increments.
3. **Why a live pane never trips it**: the pane holds from `updatePaintNode` to `afterFrameEnd`
   of the same Qt frame (`textureitem.cpp:926-944`) — one frame, ~16 ms. 250 ms means the Qt render
   thread is already gone or wedged; in that state today's ring already burns the GPU 13×
   (`AUDIT.md:16`) and the local producer path already accepts one torn frame over a stall
   (`textureitem.cpp:258-263`).
4. **A reclaimed slot cannot confuse the pane**: it caches `(generation, slot)` and only ever draws
   what it acquired; if the producer rewrote the slot it may draw one torn frame, then the next
   acquire hands it a slot with a newer `signal_value`, whose `Wait` returns immediately. Self-healing,
   no deadlock.
5. **The pane's CPU lease (`generation`) is not what protects the surface** — the fence is. This
   stays true, so a crashed shell cannot pin engine memory (the ring already relies on this:
   `engine lib.rs:2255-2273`, `gpu.rs:964-968`).

---

## 3. Q3 — the states that must keep working

Legend: **pane path** = which surface the pane reads.

| state | encoder group? | pane path | what happens / what to watch |
|---|---|---|---|
| **preview visible, recording** (the target) | 1 | **encoder slot** | D1-B eligible ⇒ `canvas copies 0`, `slot copies 0`, ring not requested. The only state whose path changes. |
| **preview hidden, recording** | 1 | none (no acquire) | `pane_acquired` never advances ⇒ no fence wait, no cost. Bonus: D1-B is now legal in this state too (today it needs `FERROUS_ENCODER_SLOT_SHARED` and a *withdrawn* ring, `gpu.rs:4730-4749`), so hiding the pane no longer changes the encode path. Must be parity-tested (SSIM) because it is a new default. |
| **preview visible, not recording** | 0 | program ring | Unchanged: `shared_on` (`engine lib.rs:4604-4609`), `blit_canvas_to` (`gpu.rs:4856-4869`), one 1080p write at 30 fps. The ring stays the fallback and is *required* here. |
| **replay buffer only** | 1 (replay is an NVENC output) | encoder slot | Same as recording. `hold_static`/`idle_holds` repeats are unaffected: the repeat path re-reads the NV12 slot (`fabric.rs:179-220`), not BGRA. |
| **stream + record, same profile** | 1 group, 2 sessions | encoder slot | D1-B eligible (`encoders.len() == 1`, `gpu.rs:4736`); one conversion feeds both, as today (`gpu.rs:1641-1644`). |
| **stream + record, different profiles** (P2-1 split) | 2 groups | slot of **group 0** | D1-B refuses (`gpu.rs:4736`) ⇒ compose to canvas + 2 copies, exactly as today; the pane still costs **zero extra** copies. Policy: always group 0 (stable), not "the biggest"; group 0 dying changes the generation ⇒ pane re-acquires. |
| **vcam** | 1 + `want_bgra` | encoder slot | `want_bgra` makes D1-B refuse (`gpu.rs:4733`) and the canvas is read back (`engine lib.rs:4356-4361`); the encoder slot is still filled by the copy, so the pane reads it unchanged. |
| **Link (hardware)** | 1 group with Link sessions (`gpu.rs:1548-1557`) | encoder slot | Same as any other session in the group; `hold_static` keyframes unaffected. Link receivers see no change (they read NV12 packets). |
| **multiview / source projector** | 0 or 1 | unchanged | Multiview is `compose_side`/`compose_to_target` side renders (`gpu.rs:5102-5133`, `engine lib.rs:5062-5096`), never the program ring; projectors are item renders (`engine lib.rs:2299`). Neither touches the BGRA slots. The only interaction is `force_base` (`engine lib.rs:4479-4490`), unchanged. |
| **device loss / recovery** | groups die | ring → encoder slot | `rebuild_compositors` drops both compositors, which drops every group and closes its handles; the publication is cleared (`engine lib.rs:5493-5497` shape). The new epoch's first frames have no group ⇒ `acquire(encoder)` = `E_AGAIN` ⇒ the pane's existing reopen path (`enginepreviewsource.cpp:141-207`) picks up whichever generation appears first. Any slot the pane already opened keeps the texture alive by COM refcount, so nothing dangles; the *content* is stale, same as today. |
| **a consumer disappears** (crash/kill) | 1 | — | §2.4: CPU lease is a counter, not a pin (`shared.rs:104-122`); the fence wait expires by reclaim. Without reclaim this state stops the recording — it is the reason reclaim is not optional. |
| **recording, no preview ever** | 1 | none | D1-B now eligible ⇒ `canvas copies 0`. Must be proven with SSIM/VMAF (§6.3) and with the existing counters (`gpu.rs:9050-9055`). |
| **static scene, recording + pane** | 1 | encoder slot | `shared_live` is now false, so `compose_timed`'s memo hit returns before the compose (`lib.rs:597-615`): the pane re-acquires the same published slot (its duplicate free signal is suppressed, `textureitem.cpp:488`), and the encoder repeats the last NV12 picture (`frame_repeats`). Check that `encode_pts` left set on a memo hit does not leak into the next real frame (it is `take()`n in `feed_encoders`, `gpu.rs:1589-1591`) — add a counter assertion, not a guess. |

Also worth keeping in mind: `begin_slot_compose` already refuses the D1-B path for `want_bgra`,
`want_nv12`, `preview_size`, `encoders.len() != 1` and no consumers (`gpu.rs:4730-4743`), and the
tile-plan pre-clear at `gpu.rs:4040-4051` repeats the same conditions **minus `shared_live`** — the
latent bug the analysis flagged. With the pane off the program ring, both sites must agree, so fix
the pre-clear to use the same predicate (or, better, compute the D1-B decision once in `prepare` and
pass it to `record`).

---

## 4. Q4 — is there a smaller intermediate step?

Ranked by "hand-offs removed per unit of risk".

| # | change | removes | cost / blocker |
|---|---|---|---|
| **I1** | `blit_canvas_to` → `copy_texture_to_texture` (`gpu.rs:5220-5254`) | nothing, structurally — it tests whether the ~0.8 ms is the *blit pass* or the *hand-off* | 15 lines, no protocol. The comment at `:5216-5219` is stale: the ring texture is `COPY_DST` (`shared.rs:442-445`). Diagnostic, not a product decision — and it decides whether I5 is worth doing at all. |
| **I2** | 30 fps program ring (R1) | half of one hand-off | **Already shipped** (`enginebridge.cpp:4867-4877`, `FERROUS_PREVIEW_RING_FPS`). This is the baseline for everything below, not a candidate. |
| **I3** | pane-sized **Preview** ring fed by a side compose at 30 fps (ANALYSIS §4) | the 1080p program-ring write, and (because `shared_live` goes false) it also makes D1-B eligible | needs: size honoured in `enable_shared_target_for` (today it hard-codes the canvas, `gpu.rs:957-963`); the shell to speak the Preview target (`enginebridge.h:351-354`, `enginepreviewsource.cpp:253-254` passes `(0,0)`); a decision on studio mode, which owns that target (`engine lib.rs:5062-5096`). Extra per-frame work: a second compose at pane size, `prepare_side` re-uploading the layers (`gpu.rs:3977-3985`) unless the `self.shared` upload cache hits (`gpu.rs:3998`). **Not smaller** — more plumbing than this design, and it adds a pass. |
| **I4** | on a full-compose ring frame, copy *ring slot → encoder slot* and skip the copy-back (`gpu.rs:4875-4911`) | one **uncounted** transfer (the copy-back), not one of the two counted hand-offs | ~20 lines, only helps full-compose frames, and it is made redundant by this design. |
| **I5** | this design | both counted hand-offs | §1–§2; the only real new machinery is the pane fence + reclaim. |

The cost of I3 versus I5: I3 keeps the encoder completely untouched (strong safety argument) at the
price of a second compose and a second target; I5 touches the encoder's slot ring (the
exact surface that must never be corrupted) at the price of one fence per slot and a reclaim rule.
**Recommendation: I1 as the 15-line measurement first (it validates the cost model), then I5.** If
I1 shows the blit pass itself was the 0.8 ms, the case for touching the encoder weakens and I3
becomes the better trade.

---

## 5. Q5 — the 3D saving, and the counters that must move

### 5.1 Calibration (from the measured rows, 60 Hz ⇒ 16.667 ms/frame)

| term | ms/frame | pp | source |
|---|---|---|---|
| compose pass | 0.02 | 0.12 | measured (`GPU per pass: main canvas 0.02 ms`) |
| shell presents (~2.2 × 0.085 ms) | 0.19 | 1.1 | `AUDIT.md` model, not engine 3D |
| **one 1080p shared-surface hand-off** | **0.8–1.1** | **4.8–6.6** | `ANALYSIS.md` §5.1: 6.1 % idle-pane row − compose − presents; and the encode residual |
| `ts resolves/reads 1.00` (stats on only) | ≤ 0.2 | ≤ 1.2 | present in the 13.0 % row, absent when `FERROUS_PERF_LOG` is unset |

13.0 % = 2.17 ms = compose 0.02 + ring 0.8–1.1 + encoder copy 0.8–1.1 + presents + instrumentation.

### 5.2 Expected result

Both hand-offs leave the frame; what remains is the compose (now drawn into the slot) and the shell's
own presents.

| state | 3D | Δ |
|---|---|---|
| today (pane up, ring at 60 fps, `canvas copies 2.00`) | 13.0 % | — |
| after R1 only (shipped: ring at 30 fps, `canvas copies ~1.5`) | ~10.0–10.6 % *(estimate)* | −2.4…−3.0 |
| **after stage 1** (pane leases the slot, D1-B still off, `canvas copies 1.00`) | ~6.4–8.2 % | **−4.8…−6.6** vs today; −2.4…−3.3 vs R1 |
| **after stage 2** (D1-B default, `canvas copies 0.00`) | **~1–3.5 %** | **≈ −9.5…−12** vs today; **−7…−10** vs R1 |

Caveats stated as such: Task Manager's `3D` is a whole-GPU percentage including other processes, so
pp are "of one engine pid's 60 Hz frame" (the same convention the two source rows use); the stage-2
number is the ANALYSIS's R3+R4 ceiling row and is *uncertain* until the second hand-off is proven to
cost what the residual says. The two runs in §6.3 settle it (ring withdrawn vs not).

### 5.3 Counters that must move

From `PipelineCounters::summary` (`gpu.rs:302-362`), 60 s, same scene, `FERROUS_PERF_LOG=1`:

| counter | today (13.0 % row) | R1 (shipped) | stage 1 | stage 2 |
|---|---|---|---|---|
| `canvas copies` | **2.00** | ~1.50 | **1.00** | **0.00** |
| `slot copies` | 1.00 | 1.00 | 1.00 | **0.00** |
| `encoder_direct_composes` ("direct") | 0.00 | 0.00 | 0.00 | **1.00** |
| `vp blits` | 1.00 | 1.00 | 1.00 | 1.00 (must not move) |
| `encode submits` | 1.00 | 1.00 | 1.00 | 1.00 |
| `compose passes` | 1.00 | 1.00 | 1.00 | 1.00 |
| `layer draws` | 0.66 | 0.66 | 0.66 | **≈1.00** (D1-B drops B3 tiling: `gpu.rs:4745-4747`) |
| `readbacks (bgra)` | 0.00 | 0.00 | 0.00 | 0.00 |
| `skipped` / `repeats` / `idle` | 0 | 0 | **must stay 0** | **must stay 0** |
| `sessions`, `vram` | 1, encoder X | same | same | same, **minus 24.9 MB** (the 3-slot program ring is no longer allocated while recording: `shared.rs:272`, 3 × 8.29 MB) |
| new: `preview leases` | — | — | = pane fps | = pane fps |
| new: `preview slot reclaims` | — | — | **0 in every normal run** | 0 |
| new: `encoder slot stalls` | — | — | 0 | 0 (non-zero ⇒ §2.4 is being exercised) |

New labels go at the end of `summary`; `tools/pipeline-budget.ps1` parses by regex and tolerates
optional fields (`pipeline-budget.ps1:345-456`), but the baseline file must be re-recorded in the
same commit as the label change.

---

## 6. Q6 — staged plan, risks, measurement

### 6.1 Stages

**Stage 0 — settle the cost model (no product change, ~1 day).**
I1 (`blit_canvas_to` → `copy_texture_to_texture`) behind `FERROUS_RING_TEXEL_COPY`, and the A/B runs
in §6.3. Output: is the ~1 ms per hand-off the blit pass or the transaction? If it is the pass, stop
and keep I1.

**Stage 1 — the pane leases the encoder slot (no D1-B).**
`fabric.rs`: `SlotLeases` per BGRA slot + `pane_*` state in `BgRing`; `begin()` exclusion + reclaim.
`gpu.rs`: publish `(group, slot, signal, generation)` after the submit; accessor; counters.
`engine lib.rs`: `Shared::encoder_preview`, publish per fed frame, `acquire_encoder_slot`; clear on
rebuild. `preview.rs` + `ferrous.h`: `ferrous_preview_shared_acquire_encoder`.
`enginebridge.cpp`: `previewSharedAcquire` tries the encoder source, then the program ring; add
hysteresis (2 good frames to switch to it, >1 s of `E_AGAIN` to switch back) so a recording
start/stop does not flap the pane. **Recording parity is bit-exact while no slot stalls** — the
encoder path is not touched (`feed_encoders` still copies, `fabric.rs:817` still reads the same slot),
so no pixel can change; but a pane that holds a slot past the reclaim deadline can change *pacing*
(`stalled` ⇒ a skipped frame), which changes the clip. Gate on the `certutil` hashes **and**
`encoder slot stalls == 0`, and treat a hash mismatch as a stall to be found, not as encoder noise.
Saves ~2.4–3.3 pp vs R1.

**Stage 2 — D1-B as the default.**
Drop the `shared_live` term (`gpu.rs:4731`), repeat the same predicate in the tile pre-clear
(`gpu.rs:4040-4051`), make `slot_shared` the default (keep `FERROUS_ENCODER_SLOT_SHARED=0` to
restore the copy path for A/B), and require the `encoders.len() == 1` / `want_bgra` / `preview_size`
refusals to stay (`gpu.rs:4730-4743`). Saves the second ~4.8–6.6 pp. **Needs pixel parity**, not
counting parity: extend `read_group_slot` (`gpu.rs:8995-9071`, today only a solid colour) with a
moving gradient composed on both paths and compared exactly.

**Stage 3 — hardening (can ship with Stage 2 or after).**
Reclaim deadline + counters; device-loss reopen; two groups; vcam; a verify case
(`--verify-smoke` block) that records with the pane up, asserts `canvas copies 0.00`,
`encoder_direct_composes 1.00`, `preview slot reclaims 0`, and that the pane keeps drawing.

**Stage 4 — optional measurements.**
BGRA ring depth 4 (VRAM +8.3 MB) **only if** stage 2 shows `encoder slot stalls > 0` with the pane
live. A pane-rate publication gate (skip the fence signal while no pane is visible) **only if** the
extra signal shows up in 3D.

### 6.2 Risks, in order

1. **The encoder inherits the UI's liveness** *(the big one)*. Depth 3, two readers, one of them a Qt
   render thread. A pane that holds a slot too long converts a preview stall into an encoder stall
   (`stalled` → `skipped`, `fabric.rs:615`, `gpu.rs:1662`) or, with a GPU wait, a frozen recording.
   Measured precedent: `AUDIT.md:16` (79.6 %). Mitigations: never GPU-wait on the pane in `begin()`;
   250 ms reclaim; depth 4 if measured; `encoder slot stalls` counter; the bench consumer must
   signal free like the real pane (§6.3) or it will measure the pathology, not the product.
2. **A mis-accounted reuse corrupts the *recording*, not just the preview.** The video processor
   would read a half-overwritten BGRA slot. That is why the pane's fence is per slot and monotonic,
   why the converter's `free` stays authoritative for its own read, and why stage 1 (which changes
   no encoder input) ships separately from stage 2.
3. **D1-B + the copy path on the same slots.** `slot_views` only exists when `slot_shared`
   (`gpu.rs:1391-1398`) and `hal_usage` is `COLOR_TARGET` (`gpu.rs:1364-1369`); mixed direct/copy
   frames (vcam on, a second group attaching, a 4K resize) must be a test, not an assumption.
4. **Losing B3 tiling on every encoded frame.** `layer draws 0.66 → ≈1.00`. The compose is 0.02 ms in
   the measured scene; prove it stays small in a 20-layer scene (`GPU per pass: main canvas`, and
   `render_bench ... heavy` with `FERROUS_ENCODER_SLOT_SHARED=1`).
5. **A generation race**: acquire publishes a handle, the group is dropped before the pane opens it.
   Fix in `EncoderSlotSet` (§1.3); until then it is one failed import, but it will happen on
   recording stop and must not be a dialog.
6. **Memo hits return when the ring is withdrawn** (`lib.rs:595-615`): a static scene + encoder now
   takes the memo path. Check `encode_pts` does not carry over and that `frame_repeats` still matches.

### 6.3 Measurement plan

**Deterministic scene.** Media file (not desktop capture), looped, same start, 1920×1080p60, NVENC
H.264 CQP 20, P6, keyframe 2 s, B-frames 2, one audio source muted. 10 s settle, then 60 s.

**Harness gap to close first.** `render_bench`'s `encode` scene runs NVENC with `gpu_preview: false`
and no ring (`render_bench.rs:218-220`), and its `studio` scene holds a Preview-target lease
*without ever signalling a fence free* (`render_bench.rs:488-519`). Neither is the owner's state, and
the second would measure risk #1. Add one bench row — `pane` (or `FERROUS_BENCH_PANE_RING=1`) — that
(a) requests the **program** ring with `max_fps = 30`, (b) acquires + **opens the fence** + signals
`free_value` + releases every frame from a worker thread at 60 Hz (a `D3d11Readback`-shaped consumer
already exists to copy from: `gpu.rs:9149-9218`), and (c) runs the in-process encoder. That row is the
13.0 % state made repeatable, and the same row after stage 1/2 is the after-picture.

**Runs** (each 60 s, counters and Task Manager in the same window):

| run | state | settles |
|---|---|---|
| A | pane up, recording, **no `FERROUS_PERF_LOG`** | the production 3D % (no ts instrumentation) |
| B | as A, **ring/slot withdrawn** (`SharedPreviewController::setPaneVisible(false)`, or no preview) | the true total cost of the pane's surface (A−B); also the stage-2 "pane hidden, recording" parity state |
| C | A with the change (stage 1) | one hand-off removed |
| D | A with the change (stage 2) | both removed; the target number |
| E | heavy scene (20 layers), A vs D | risk #4 |

Stop conditions: `canvas copies` must be 1.00 at C and 0.00 at D; `encoder_direct_composes` 0.00→1.00
at D; `skipped`/`repeats` must not rise; 3D at D must be ≤ 3.5 % or the cost model in §5.1 is wrong —
in which case re-read `AUDIT.md:33-37` before touching anything else.

**Recording parity.**
1. Stage 1: `certutil -hashfile before.mkv SHA256` == `after.mkv` — the ring is not in the encode
   path (`gpu.rs:1599-1647` reads only `self.target` and the group slots), so this must be exact.
2. Stage 2: expect exact too (same shaders, same inputs, different render target) but compare rather
   than trust: `ffmpeg -i before.mkv -i after.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -`
   → SSIM 1.000000, PSNR inf; VMAF ≥ 99.9 if this FFmpeg has libvmaf (`docs/BENCHMARKS.md:38-41`).
   If they are not exact, the difference is the tile path (B3 on/off), which is a *correctness* bug,
   not noise — investigate, do not accept SSIM 0.99.
3. **Preview-vs-recording consistency** (the check that proves "one surface, two readers"): put a
   frame counter on screen that advances every composed frame (a `Text` layer driven by
   `frame_no`, or the existing test pattern plus an overlay). Capture the pane (a window screenshot
   at a known wall-clock) and the recording frame at the same instant; assert the pane's counter is
   the recording's counter or the one before it, and **never ahead** — ahead would mean the pane is
   reading a slot the encoder has not consumed, i.e. the `signal`/`free` ordering is inverted.
4. Pane liveness: no `[texture] consumer AcquireSync` timeouts, no `[engine-preview] shared ring
   stalled`, pane fps ≈ its configured rate, and after killing the shell mid-recording the recording
   continues (risk #1) with `preview slot reclaims` > 0 and `skipped` unchanged.

**VRAM**: expect −24.9 MB (three 1080p BGRA ring slots) while recording; assert with the `vram`
gauge (`gpu.rs:302-362`) and Task Manager.

---

## 7. Files, roughly

| file | change | size |
|---|---|---|
| `crates/ferrous-render/src/shared.rs` | extract `SlotLeases` from `SharedSlot` (no behaviour change) | ~60 lines moved |
| `crates/ferrous-nvenc/src/fabric.rs` | pane fences, `pane_*` state, `begin()` exclusion + reclaim, publish record, `Pending` → publication | ~150 |
| `crates/ferrous-render/src/gpu.rs` | publish after submit, accessor, `Renderer` forward, counters, D1-B default + predicate unification | ~120 |
| `crates/ferrous-render/src/lib.rs` | one forward + one doc line | ~10 |
| `crates/ferrous-engine/src/lib.rs` | `Shared::encoder_preview`, publish, `acquire_encoder_slot`, clear on rebuild | ~80 |
| `crates/ferrous-ffi/src/preview.rs` + `include/ferrous.h` | `ferrous_preview_shared_acquire_encoder` | ~50 |
| `ui-qt/enginebridge.{h,cpp}` | source preference + hysteresis in the four existing entry points | ~40 |
| `crates/ferrous-engine/examples/render_bench.rs` | the `pane` row (§6.3) | ~120 |
| `crates/ferrous-render/src/gpu.rs` tests | moving-gradient D1-B parity, pane-reclaim unit test, two-group/vcam alternation | ~200 |

`ui-qt/textureitem.cpp`, `enginepreviewsource.cpp`, `sharedpreviewcontroller.cpp`: **unchanged**
(the controller's `setPaneVisible` already expresses "withdraw the ring"; the encoder source needs no
enable call because it exists exactly while an encoder does).

---

## 8. What would falsify this

1. Stage 0 shows the ~1 ms is the blit *pass*, not the hand-off ⇒ do I1 only; the structural change
   buys less than 2 pp and the encoder should not be touched.
2. Stage 1's `encoder slot stalls` is non-zero with a *correctly signalling* pane at 60 Hz ⇒ depth 3
   is insufficient; measure depth 4 before stage 2 (and if depth 4 still stalls, the design is wrong:
   a UI thread must not be a shareholder of the encoder's input ring).
3. Stage 2's recording is not SSIM 1.000000 ⇒ D1-B writes different pixels than the copy path (state
   tracking, colour space, or the `ALLOW_SIMULTANEOUS_ACCESS`-less D3D11 slot), and the whole direct
   path must stay off.
4. `AUDIT.md`'s 79.6 % reproduces with a pane that merely stops painting (not a crash) inside the
   250 ms window ⇒ the reclaim deadline is too long; shorten it and re-check tearing.
