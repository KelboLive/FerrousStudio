# COUNTER — trying to falsify "no reproducible state reads 50–95 % 3D"

**Mode:** read-only adversarial review. No `cargo`, `cmake`, `git`, no `ferrous_qt.exe` (a soak owns
the instance). One live `Get-Counter` read of the running pid (read-only) is included and labelled.
Branch `ui/modern-shell`, 2026-12-05.

**Question put to this review:** can a state we have *not* measured reach 50–95 % 3D in this process,
and does the evidence actually support the conclusion's central sentence?

---

## 0. Verdict, before the evidence

The conclusion is **not** established as written. Three independent things are wrong or unproven:

1. **The 95.8 % screenshot's run is not the run the retraction tested.** The 30-minute soak whose
   counters match `docs/archive/wip/gpu/DIAGNOSIS.md` (`readbacks 1.00 (bgra 1.00)`, empty dock, `Stop` in
   the toolbar) is `ferrous-soak-config-20261205-015136` — **1800 s, 108 044/108 044 frames, PASS** —
   on binary `9,086,976 B / SHA-256 120056A0…`. The preserved `ferrous-old` build is
   `9,092,096 B / CC97B427…`, i.e. the **07:29** build, and the matrix's "old build" rows run *that*
   binary with the preview **painting at 60 fps** (`frames` rising 12→27→42→…). So the sentence "that
   build reads 5.5 % idle / 12.1 % encoding today" compares a different binary **and** a different
   state against the screenshot.
2. **The row that reproduces the number was withdrawn on an invalid argument.** `MATRIX.md` withdraws
   `3d 79.6 % avg / 105.1 % max` because "105.1 % is impossible for one engine". But the matrix
   sampler (`gpu-matrix.ps1:19-25`) reported the **sum per engtype**, so 105.1 % was the *sum's* max,
   not an instance's. Verified live today: this pid has **exactly one** 3D instance
   (`pid_…_eng_0_engtype_3d`, 15.6 %), so the sum **is** the instance value and 79.6 % is a genuine
   per-process reading. The two re-runs that "withdrew" it (4.0 %/8.5 %, 1.1 %/2.9 %) have **no
   preserved artifact** on disk (only one probe dir exists: `ferrous-probe-panevisibleidle-090354`).
3. **The engine gate that would make the conclusion true was never shipped.** `slot_write_due`,
   `frames_unheld`, `writes_skipped`, `reclaims`, `ring_request_counts_as_consumer`,
   `RING_UNHELD_GRACE_FRAMES`, `target_ring_due` — none exist in `crates/` today. `shared_on` still
   has no "is anybody holding it" term; `begin_shared_frame` is still called whenever the ring is
   live. The fix is **shell-side only** (withdraw on `previewPanel.visible`), exactly the layer
   `docs/archive/wip/ring-gate/AUDIT.md` §5.4 warns about: "any state where the pane is visible per KDDW but
   no item leases the ring (QML component not instantiated, … LUID mismatch, a 0-size pane)".

So the honest form of the claim is narrower: *the closed-dock path no longer reproduces it.* The class
of state it belongs to is still reachable, and it was measured at 79.6 % on this machine.

> **Caveat that cuts the other way (stated up front).** In the 79.6 % matrix run the engine's
> timestamp counters read `ts resolves 1.00, ts reads 1.00` for the whole window, so the GPU was
> *completing* frames; a fully parked D3D12 queue would read `ts reads 0.00` (`stall/AUDIT.md` §11.7).
> That means the 79.6 % is either real work outside the timed pass or an instrument artifact — and
> that is precisely what no experiment has separated. It does **not** prove the number false; it
> proves the withdrawal was made without the one measurement that could have.

---

## 1. Provenance: which run is the 95.8 %?

| Artifact | Duration | Layout | `readbacks` | Binary |
|---|---|---|---|---|
| `015136` (**the 30-min soak**) | 1800 s, PASS, 0 missing | restored **v19**, `frames=6` frozen (screenshot: empty dock area) | **`1.00 (bgra 1.00)`** | `9,086,976` `120056A0…` |
| `072931` (called "the 95.8 % run") | ~460 s (07:29:40–07:37:15) | restored **v24**, `frames=6` frozen | `0.00 (bgra 0.00)` | `9,092,096` `CC97B427…` |
| `ferrous-old` (matrix "old build") | 2 min soak | fresh config, `frames` rising 60/s | `0.07` | `9,092,096` `CC97B427…` |

`DIAGNOSIS.md` §1 quotes `readbacks 1.00 (bgra 1.00)`, `damage ~80 % of 2040 tiles`,
`kept on by: main preview or projector window 100 %` — the `015136` signature, not `072931`'s. The
"30-minute soak that the owner screenshotted" is `015136`.

Two consequences:

- The `072931` build is **not** the screenshot's build (different SHA), and the `ferrous-old` matrix
  runs are the `072931` build. "It does not reproduce on the build that produced it" was never tested
  on the build that produced it.
- The `ferrous-old` runs did not reproduce the *state* either: their `[shared-preview-stats]` shows
  `frames` rising (`12 → 27 → 42 → … → 60 fps`) — the preview was painting. In both the screenshot
  run and `072931`, `frames` froze at **6** and `fps=0.00`. A painting preview leases the ring; a
  frozen one does not. Those are opposite states for the mechanism under test.

Incidental, but it removes a load-bearing inference elsewhere: **`fps=0.00` does not mean stalled.**
In `ferrous-probe-panevisibleidle-090354` (healthy, pane up) the shell prints
`fps=0.00 frames=16 → 30 → 45 → 61` — `frames` climbs at ~60/s with `fps=0.00`. The old "the preview
was stalled (`fps=0.00`)" argument only holds because `frames` was *also* frozen at 6; `fps=0.00`
alone proves nothing.

---

## 2. The engine state that is still unguarded

```rust
// crates/ferrous-engine/src/lib.rs:4572-4576
let program_ring_due = target_due(CanvasTarget::Program);
let shared_on = program_ring_due
    && applied_shared[CanvasTarget::Program.index()].is_some()
    && shared.shared_preview_support.lock().supported;   // no `held` term

// crates/ferrous-render/src/gpu.rs:4776-4780
let shared_slot = if self.shared_live == Some(CanvasTarget::Program) {
    self.begin_shared_frame(CanvasTarget::Program)        // no liveness test
} else { None };
```

So "requested" = "compose and write a ring slot at 60 fps", whether or not anything leases it. The
`Preview` target does have the correct stateless rule (`preview_target_due = ring_ready && due &&
(held || !published)`, `lib.rs:3791`); Program does not.

The *measured* cost of that state on this disk:

| Run | Ring | Consumer | 3D |
|---|---|---|---|
| `newidlepanehidden` (08:35 matrix) | requested (`program ring request 100 %`) | **none** (`frames=6` frozen, `layout open=9`) | **79.6 % avg** |
| `084042` (08:40, same state + NVENC) | requested | none (`frames=6` frozen) | **12.6 %** |
| `newidlepaneup` / `083858` | requested | leasing at 60 fps | 6.1 % / 13.0 % |

Same frozen-lease topology, 79.6 % idle vs 12.6 % recording. A 6× collapse when the encoder starts is
consistent with wall-clock cost (low GPU clocks at idle vs boosted during encode) or with the queue
join the encoder adds (`stall/AUDIT.md` §11.5) — it is **not** consistent with a sampler that sums
extra instances, because instance count would not change.

### 2.1 How a lease strands (three live holes)

1. `TextureNode::releasePendingLease()` (`ui-qt/textureitem.cpp:519-536`):
   ```cpp
   if (m_context4
       && m_enginePendingFence->GetCompletedValue() < m_enginePendingFree) {
       m_context4->Signal(...); m_context4->Flush();
   }
   ```
   If the shell's D3D11 device/context is gone (device loss, node torn down before the engine context
   exists), **the fence is never signalled** but the CPU lease *is* released below. The slot stays
   `holds()` forever (`shared.rs:513-516`: `acquired >= signal && completed < free`).
2. `finishEngineFrame()` is called from the `afterFrameEnd` hook only (`textureitem.cpp:941`).
   `enginepreviewsource.cpp:107-110` **assumes** it ran ("The render thread released its per-frame
   lease in afterFrameEnd") — nothing checks it.
3. `beginEngineFrame()`'s safety net (`:416-417`) only closes the *previous* lease when a new frame
   begins; if the pane stops painting, no new frame begins.

All three slots stranded → `choose_slot` returns `wait: true` → `prepare` stages
`ID3D12CommandQueue::Wait(free)` **ahead of its own `Signal` on the same fence**
(`shared.rs:655-695`, wgpu-hal `dx12/mod.rs:1786-1798`) → permanently unsolvable. `stall/AUDIT.md`
§11.3 puts it exactly: "The queue only parks when all three slots are orphaned at the same time …
the deadlock is self-sustaining … `disable_shared_target` is the only recovery today."

**Reachable now?** Yes, engine-side: the liveness gate is absent, and a device loss while the pane is
visible is an ordinary supported event (`EnginePreviewSource::noteGpuState` / `tryReopenGeneration`,
`enginepreviewsource.cpp:97-207`). No matrix row and no verify case forces a device loss with the
preview leased. (`soak-av.ps1 -DeviceLoss` exists but is **egui + debug only**,
`tools/soak-av.ps1:1361`, so the Qt shell has never been measured through one.)

---

## 3. Ranked list of unmeasured states

Cost model used throughout: the only trustworthy constant is the measured composite pass,
`GPU per pass: main canvas 0.02 ms` for 1920×1080 (2.074 Mpx) ⇒ **≈104 Gpx/s** for full-surface work
(`present/AUDIT.md` §3). One full pass:

| Surface | Mpx | ms/pass | % of a 60 Hz frame |
|---|---|---|---|
| 1080p | 2.07 | 0.020 | 0.12 |
| 1440p | 3.69 | 0.036 | 0.21 |
| 4K | 8.29 | 0.080 | 0.48 |

### A. Ring requested, nothing leasing — **measured 79.6 %**, rank 1

- **State:** preview pane not painting while `sharedPreview.enabled` stays true. Routes: pane hidden
  by a signal the binding misses; window fully occluded / session locked / other virtual desktop / RDP
  disconnect; zero-size pane; LUID mismatch (`textureitem.cpp:996-999` refuses the slot, so no lease
  while the ring stays requested); a stalled render thread while the pane is *visible* (the `072931`
  `uiMaxGap=101–116 ms` shape); a device loss (`§2.1`).
- **Cost:** 13.3 ms/frame at idle clocks (79.6 %); 2.1 ms/frame with NVENC (12.6 %). The compose is
  0.02 ms, so ~all of it is the ring slot write / shared-allocation synchronisation / the park —
  none of it is inside `GPU per pass` (`gpu.rs:2578` — timestamps wrap **the compositing pass only**;
  the ring blit and the encoder VP blit are outside).
- **Reachable now:** **yes** via occlusion/lock/device-loss; **no** via the closed preview dock (that
  binding is fixed).
- **Test:** `§6`.

### B. Visible-but-not-painting (the stall half of A) — rank 1b

- **State:** pane visible → ring requested; the Qt render thread stops leasing. Already observed once
  (`072931`: `frames=6`, `uiMaxGap=101.5/115.9 ms`, CPU 0.2 %, `Stop` in the toolbar — the screenshot
  combination). The one unbounded wait in the shell is `ID3D11DeviceContext4::Wait` with no timeout
  (`textureitem.cpp:449-450`), and the GUI thread rendezvouses with the render thread every frame.
- **Feedback loop:** a stalled lease → unheld ring → engine 3D saturates → the fence the render thread
  waits on is later → longer stalls. Once entered it sustains itself; the run may look "blocked, not
  busy" on CPU while the GPU is at 80–95 %.
- **Reachable now:** yes (any render-thread stall: device loss, driver hiccup, a modal/slow event, the
  keyed-mutex timeout window).
- **Estimate:** same 13 ms/frame as A.
- **Test:** add the `waitEngineFrame` timing diagnostic from `stall/AUDIT.md` §8.2 (not implemented),
  then hold the engine fence for 120 s with the pane visible and sample the pid 3D.

### C. 1440p/4K canvas + simultaneous outputs + filters — rank 2 (plausible, unmeasured)

All matrix rows are **1080p, one output**. Nothing measured a 1440p/4K canvas, and nothing measured
`record + stream` together (two encoder groups), a vertical canvas, or a filter chain.

- **Engine path:** `force_base` pins the compose size to the canvas (`lib.rs:4447-4458`), so every
  base-size consumer composes at the canvas; `feed_encoders` adds one `slot copy` + one `vp blit` per
  group per frame (`gpu.rs:1600-1640`); a vertical canvas is a second `Compositor`
  (`lib.rs:3962`, `5295`) and its own encoder.
- **Unknown that dominates:** the encoding 3D is **12.6 % = 2.1 ms/frame** against a 0.02 ms compose —
  ~100× the timed pass, unattributed. If that ~0.9–2 ms/frame per encoder group is pixel-bound, the
  following is the arithmetic:
  - 4K compose 0.08 ms + 2 groups × (0.08 copy + 0.08 blit + 0.9–2 ms encoder sync) ≈ **2–4.4 ms/frame
    = 12–26 %**;
  - + vertical canvas (0.08) and a second NVENC session (≈12 pp on `videoencode`, plus its 3D share);
  - + 20 filters at 4K = 20 × 0.08 = **1.6 ms/frame = 9.6 %**; 40 filters = 19 %;
  - + 5 nested levels = 5 × 0.08 = 0.4 ms.
  Realistic ceiling ≈ **30–50 %**; 50–95 % needs 8–16 ms/frame, i.e. 4 encoder groups + 4K + a heavy
  filter chain, or a per-group cost larger than 2 ms. **Not proven; not excluded.**
- **Title/scale note:** 2040 tiles is 60×34 of `DAMAGE_TILE = 32` (`gpu.rs:1997`, `:4439-4440`);
  1440p is 80×45 = 3600, 4K is 120×68 = **8160**. Compose cost scales with pixels/overdraw, not with
  tile count; the tile cache only helps when damage is partial, and a moving desktop source damages
  everything (`damage … 50–94 % of 2040 tiles` in `015136`).
- **Reachable now:** yes (settings only).
- **Test:** 1440p and 4K canvas, `record + stream` to two NVENC sessions, 20-filter chain, 60 s each,
  per-pid single 3D instance.

### D. Extra surfaces — rank 3 (real, but small)

| Surface | Adds a full-surface pass? | Code | 1080p / 1440p / 4K |
|---|---|---|---|
| Studio preview | **yes, per frame while held**, at the Preview target (default 1280 wide) | `lib.rs:5027-5058` (`compose_to_target(Preview, …)`, `preview_target_due`) | 0.009 / 0.012 / 0.02 ms |
| Vertical canvas | **yes, per frame** when an output/preview needs it — its own compositor | `lib.rs:4773-4791`, `3962`, `5295` | 0.020 / 0.036 / 0.080 ms |
| Multiview | no — one scene, **10/s**, at base then downscaled to 360 px | `lib.rs:5086-5116` | 0.20 ms/s (0.02 pp); 4K 0.8 ms/s |
| Source projector | no — one item alone, **30/s**, base size then cropped | `lib.rs:5121-5150` | 0.60 ms/s (0.06 pp); 4K 2.4 ms/s |
| Native child-HWND fallback | no engine compose; own D3D11 swapchain `Present(1,0)` + CPU preview readback | `d3drenderer.cpp:235-329`, `~405-412` | child-sized present + 3.7 MB/frame readback (Copy engine) |
| Floating preview | no engine compose; an **extra window present** per frame | `textureitem.cpp:899-903`, `:841` | +0.085 ms/present at 1456×899 ≈ 0.5 pp |
| Projector output | **not implemented in the engine** (only a comment, `gpu.rs:21-22`); two monitors = two window presents | — | ≈ +0.5 pp per extra window |

Rule of thumb: **no extra surface is a 50 % candidate on its own**; together at 4K they add ≈ 1–3 pp
of 3D plus one extra NVENC session (~12 pp on `videoencode`).

### E. The soak scene / capture / HDR — rank 4, and the counter is misleading

- `tools/soak-av.ps1` captures the whole desktop, 2560×1440 WGC, HDR on this machine
  (`015136`: "display is in HDR … tone-mapping captures to SDR").
- **The `tone-mapped 59/s avg 0.1 ms` figure is CPU submit time, not GPU time.** It is
  `Instant::now()` around the `run_into` draw call and read immediately after it returns — no fence
  (`crates/ferrous-capture/src/wgc.rs:534-543`, print at `:253-259`). It *is* a per-frame average
  (`tonemap_us / tone_mapped`), so content cannot change it; resolution and HDR format can. But it
  says nothing about the GPU cost of the tone-map, which is unmeasured.
- Arithmetic: 2560×1440 BGRA = 14.7 MB/frame ⇒ 0.36 GB/s read+write at 60 fps ≈ 0.05 % of 672 GB/s;
  even a 4K HDR tone-map is ≈ 0.4 ms/frame = 2.4 %. **Cannot reach 50 %** by bandwidth; a pathological
  shader could, and nothing measures it.
- `delivered 80/s, accepted 60/s`: dropped frames pay nothing (`wgc.rs` drops before tone-map). A
  busier desktop only raises `delivered`/`dropped`, not the per-frame cost.
- **Reachable now:** yes; **not a candidate** for the number.

### F. A process burning engine time without submitting work — rank 5, not found

- **Timestamp queries:** gated on the stats dock (`statsbridge.cpp:1388-1391` → `gpu.rs:2587-2590`);
  `015136` and `072931` both show `ts resolves 0.00` for the screenshot window — **off**.
- **Debug layer:** none (`D3D11_CREATE_DEVICE_DEBUG` / `ID3D12Debug` absent from the tree).
- **Second D3D device spin:** `VideoProducer` paces with `sleep_until(16667 µs)` and sleeps 15 ms when
  paused (`videoproducer.cpp:516-523`, `:636-641`); it is paused when the pane is hidden.
- **NVENC poll:** the live worker waits on a fence (blocked = 0 % on this counter); the only spin loop
  (`ferrous-nvenc/src/session.rs:418-425`) is test/probe code.
- **statsBridge:** 1 Hz PDH read, 250 ms visibility poll — no GPU work.
- **Reachable now:** no such state found. This is the strongest part of the existing conclusion.

---

## 4. What the screenshot's combination implies

`Stop` in the toolbar + empty dock area + CPU 0.2 % + `uiMaxGap` 101–116 ms + `frames=6` frozen +
`readbacks 1.00 (bgra 1.00)` (`015136`/`072931`):

1. **Recording was active** → the canvas stays on for the output regardless of the preview.
2. **The preview was not painting** (`frames` frozen at 6) but the ring was **requested**
   (`kept on by: main preview or projector window 100 %`, `shared program target enabled … 23 MB`).
   That is exactly candidate **A/B**, not "the shell presenting".
3. **CPU 0.2 %** (≈64 ms/s on 32 threads) is enough to submit far more GPU work than 0.2 % suggests —
   it does **not** acquit the process, and it does not prove a block either.
4. **`readbacks 1.00 (bgra 1.00)`** means the CPU preview path was the source (a full 1080p BGRA
   read-back per frame, 0.5 GB/s) — a sustained cost the `072931` run did **not** have. The docs treat
   the two runs as interchangeable; they are not.
5. **It lasted 30 minutes with 0 missing frames** (`015136`: 108 044/108 044, `missed 0`, `work avg
   0.57 ms`). So it is not a spike and not a stalled engine; it is a sustained GPU cost invisible to
   every engine counter, which is exactly what "ring write / read-back outside `GPU per pass`" looks
   like.
6. **Another process cannot be charged to this pid** (`attribution/ANALYSIS.md` §1, §3), so the
   "someone else's Chrome headless" explanation requires that the 95.8 % was read from the
   **Performance** tab (card-wide), not the process row. Nothing in `015136` can decide that. It
   remains a live alternative, but it is not *evidence for* the retraction.

---

## 5. Reachability, explicitly

| # | State | Reachable in the current build? | Why |
|---|---|---|---|
| A | Ring requested, no lease (closed dock) | **No** | `Main.qml:494-506` binds `paneVisible` to `previewPanel.visible` and withdraws |
| A | Ring requested, no lease (device loss / stranded lease) | **Yes** | `shared_on` has no held term; `releasePendingLease` drops the Signal without `m_context4`; no liveness gate shipped |
| B | Pane visible, render thread stalled (no lease) | **Yes** | the withdraw key is *visibility*, not *painting*; `waitEngineFrame` has no timeout |
| A/B | Window fully occluded, session locked, other virtual desktop, zero-size pane, LUID mismatch | **Yes** | none of these changes `previewPanel.visible && root.visible && !Minimized` |
| C | 1440p/4K + record+stream + vertical + filters | **Yes** | settings only; never measured |
| D | Studio / multiview / source projector / floating / native fallback | **Yes** | each small (<0.1 ms/frame); no 50 % candidate |
| E | HDR capture / tone-map | **Yes** | real but ≤ ~2 % by bandwidth |
| F | Debug layer / timestamps / device spin | **No** | not present |

---

## 6. The single strongest candidate, and the one test

**Strongest candidate that would overturn the conclusion:** **the program ring requested with no live
lease** (candidate A, including the strand in §2.1). It is the only state in this codebase that has
both (a) a preserved per-pid measurement in the 50–95 % band (79.6 % avg, `newidlepanehidden`) and
(b) a code path that is *still unguarded in the current tree* (`shared_on`, `begin_shared_frame`,
`prepare`'s `Wait` with no liveness test). The retraction of that row rests on a max-of-sum misread
and on two runs with no preserved artifact.

**The one test that settles it** — isolate the engine, no shell fix can mask it:

> **Unheld-ring bench, 60 s.** Start the engine with the default scene (WGC desktop source), call the
> shared-preview enable for Program (the FFI `ferrous_preview_shared_enable`, 1920×1080 BGRA8), and
> **never acquire**. No recording, no preview pane.
> - Sample every second: `Get-Counter '\GPU Engine(pid_<pid>_luid_*_eng_0_engtype_3d)\Utilization
>   Percentage'` **as one instance** plus `Running Time` delta, and the card-wide 3D sum for context
>   (`docs/wip/attribution/probe-pid3d.ps1`).
> - Same seconds, engine log with `FERROUS_PERF_LOG=1 FERROUS_GPU_STATS=1` (stats dock open, or the
>   timestamps are off): `main canvas rendered`, `kept on by`, `GPU per pass`, **`ts resolves` vs
>   `ts reads`**, `canvas copies`.
> - **Verdict:** `Running Time` delta ≈ 9.6 s/s (≈96 %) and `ts reads 0.00` ⇒ **parked queue, real:
>   the conclusion is overturned** and the fix is the engine liveness gate. `Running Time` high with
>   `ts reads 1.00` ⇒ real per-frame slot work, also overturning "costs about an idle preview" but
>   pointing at the shared-allocation write. `Running Time` ≈ 0 with the counter high ⇒ the number is
>   stale/instrumental and the retraction stands.

**Reachability proof for the shell (second run, same day):** launch normally, pane open, no recording,
wait until `frames` is rising, then **fully cover the window** with an opaque maximised window (or
lock the workstation) and sample for 60 s. If Qt stops painting while `previewPanel.visible` stays
true, the ring stays requested with no lease and the same counters apply. This is the state no matrix
row covers, and it is one window-drag away.

---

## 7. What would *not* change my mind

- Reproducing 95.8 % with `ts reads 1.00` and a real `Running Time` delta settles that it is this
  process, but not which pass; `ring writes skipped`/`ring reclaims` must be promoted from `#[cfg(test)]`
  (`shared.rs:609-612`, `stall/AUDIT.md` §11.6) before the next run, or the next investigation will be
  as blind as this one.
- A clean 60 s run of candidate A at ≤10 % would be the first *sound* withdrawal of the 79.6 % row —
  and it still would not explain the 30-minute `015136` state, which is a different binary, a
  different preview path (`bgra 1.00`) and a different dock lifecycle from everything in `MATRIX.md`.
