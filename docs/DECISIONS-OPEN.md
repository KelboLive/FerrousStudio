# Open decisions

**Date:** 2026-12-08. **Status:** open — every item below needs an owner answer; none of them is
implemented or implied. Once answered, the answer goes into
[`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) (the binding record), not here.

These are the decisions the evidence does not make for us. Each row below is one answer:
**reply with the number and the option letter** (`4 → A`, `7 → defer`). The "recommendation" is
what the measurements point at; where they do not point anywhere, the row says **taste**.

Source documents are named per item so the numbers can be re-checked without re-measuring.

## Answer sheet

| # | Decision | One-line evidence | Recommendation | Type |
|---|----------|-------------------|----------------|------|
| 1 | JPEG Link quality default | q92 costs **+56.2 % bytes** (294.8 vs 188.7 KB/pic) for **+3.09 dB / +0.0026 SSIM** on photos | **q85 default**, q92 as an option | taste (bytes vs dB) |
| 2 | Matte / background removal in the exe | **28.26 MiB of 69.91 (38.6 %)**; model alone **5.88 MiB** | model sidecar now; optional component before beta | data for the sidecar, taste for the component |
| 3 | 4:4:4 Link option | **+60.9 % bytes** on coloured text for **+16.49/+16.85 dB Cb/Cr** | **offer as an option**, keep 4:2:0 default | data → one way |
| 4 | C13 PCM → Opus | **1.54 Mbps constant**; > the video on a static link | **declined** (unless Wi-Fi/tight links) | decided tonight |
| 5 | `PreviewPass` clear | **0.52 MB dead fill** per 480×270 preview frame, now `Load` | **delete the switch and the clear path** | data → one way |
| 6 | Quit bound (17.5 s) | healthy stop **sub-second**; bound only bites a wedged muxer; before: **up to 51 s** | **keep 17.5 s** | taste (ghost vs truncation) |
| 7 | Undo byte cap | COW → **0.7 MB** at 499 heavy; a 1 MB VST3 state still adds **~100 MB** | **COW first, defer the cap** | taste (backstop vs depth) |
| 8 | `panic_message` de-dup | 24 identical copies, **no shared dep** (only `log` is common) | **new leaf crate**, or leave | taste (tree shape) |
| 9 | 4K pool budgets | spare **265 → 66.4 MB**, fx **398 → 132 MB**, 1080p unchanged | **ratify 64 / 160 MiB** | data → one way |
| 10 | Ring depth | 4 vs 6: 48 vs 23 busy/1000, CPU inside noise, **+16.9 MiB/link** | **keep 4 + the clamp** | data → one way |
| E1 | L17 decode priority | default is below-normal; the pair owes the confirm/revert run | **run, then confirm** | needs the pair run |
| E2 | VST3 latency change | `latency_changed` is written and never read | **implement or delete** | product |
| E3 | Scaffold crates | `ferrous-ffgpu`, `ferrous-mf-encode`: no dependents | **keep until scope freeze** | product |

---

## 1. JPEG Link quality: q92 or q85?

**Decision.** The product default for the Link's JPEG quality (today **q92**).

**Evidence** (`REBUILD-PROGRESS.md` §"Link quality", `LINK-QUALITY-MEASURED.md` Addendum 1;
photographic row, 30 s ×2, adaptation on, no step):

| metric | q92 | q85 | q75 | q92 vs q85 |
|---|---:|---:|---:|---:|
| bytes/picture | 294.8 KB | 188.7 KB | 134.6 KB | **+56.2 %** |
| wire rate at 60 fps | 144.5 Mbps | 92.7 Mbps | 66.1 Mbps | +55.9 % |
| PSNR (luma) | 44.96 dB | 41.87 dB | 39.43 dB | **+3.09 dB** |
| SSIM | 0.9817 | 0.9791 | 0.9776 | **+0.0026** |
| CPU (contended) | 67.5 % | 52.5 % | 46.5 % | +28.6 % |
| hand-off p95 (contended) | 50.3 ms | 25.4 ms | 33.8 ms | +24.9 ms |

The 0.5 dB / 0.002 SSIM visibility lines are stated in the doc as a **judgement call, not a
measurement**. On the noise row q92 is only +28.9 % bytes (the "29 %" quoted earlier) — that row
understates the cost on real content. q75 gives back all of q92's SSIM gain but loses 2.44 dB
against q85.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **q85 as the default** | 36 % fewer bytes than q92, ~1.55× headroom on a saturated link; quality at the visibility knee | 3.09 dB below q92 on photos |
| B | q92 stays the default (status quo) | the best picture | +56 % bytes, +29 % CPU, +25 ms hand-off p95 on photos |
| C | q75 | 28.7 % fewer bytes than q85 | a visible 2.44 dB step down |

**Recommendation: A** — q85 is the knee; q92 stays selectable per link for quality-first users.
If the owner wants q92 as the default, it needs the 1 GbE pair run first (`LINK-PAIR-MATRIX.md`
row 2): every measured run is loopback, and the harness can now express q92 (`--quality 92,85,75`).

---

## 2. Matte / background removal in the binary

**Decision.** Whether background removal ships in the base `ferrous.exe`, as a sidecar/component,
or not at all.

**Evidence** (`HUNT-BINARY-STARTUP.md` §0, §1.3, §1.6): the exe is **69.91 MiB** (73,308,672 B);
the ML stack is **28.26 MiB (38.6 %)** = `tract_*` 22.27 + `ferrous_matte` 6.00, of which the
**ONNX model is 5.88 MiB** (`assets/models/pphumanseg_2023mar.onnx`, 6,163,938 B) in `.rdata`.
The Windows bindings are 0.03 MiB; FFmpeg is already a 165 MiB sidecar, not in the exe.

**Options.**

| | Option | Saves | Costs |
|---|--------|------:|-------|
| A | Ship as-is | 0 | 69.9 MiB installer payload; every user carries ML for a filter they may never use |
| B | **ONNX model as a sidecar file** | **5.88 MiB** | one file read on first Matte use; a missing file must become a clear filter error; packaging stages one more file |
| C | Feature-gate `ferrous-matte` + `tract-*` | **28.26 MiB** | the filter disappears from the base build unless it is shipped separately; `ferrous-render` depends on it today with no gate |
| D | Optional component (separate DLL/installer component) | 28.26 MiB from the base | a second artifact, a loader path and a "component not installed" UI |

The doc's "safe quick wins" bundle is B + starter WAVs (0.87) + dropping `ureq` (~0.5) +
`ferrous-bench` behind a feature (0.22) = **~7.5 MiB with no feature loss**.

**Recommendation:** **B now** (safe, no feature loss, and the model is the single biggest object
after `tract_core`); **D as the beta packaging question** if install size matters; A is acceptable
if it does not. The estimates for C/D are mechanisms, not measurements — a release build is needed
to confirm.

---

## 3. 4:4:4 Links

**Decision.** Whether a full-chroma (4:4:4) Link is offered at all, and how.

**Evidence** (`LINK-QUALITY-MEASURED.md` Addendum 2, q85, 4:2:0 vs 4:4:4, 2 runs):

| content | bytes | luma | SSIM | Cb / Cr PSNR | CPU |
|---|---:|---:|---:|---:|---:|
| photo | **+19.7 %** | −0.01 dB | +0.0001 | **+3.93 / +2.99 dB** | +72 % |
| text | **+60.9 %** | +1.37 dB | +0.0098 | **+16.49 / +16.85 dB** | +87 % |

On photographic content it buys chroma the eye mostly cannot see and no luma gain; on coloured
text/HUD it is a large chroma win. The audit's older "+3.57 dB / +32 %" is **not** this comparison
(it was the GPU full-chroma pass vs the old CPU BGRA path).

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | 4:2:0 only | simplest; best bytes on photos | coloured text keeps 28–30 dB chroma |
| B | **Offer 4:4:4 as an explicit option, 4:2:0 default** | +16.5 dB chroma on text where it matters | a schema/UI toggle, a warning that it costs ~60 % bytes and ~2× CPU on that content; the mixed 4:2:0/4:4:4 set falls back to the CPU path (measured, `PERFORMANCE.md`) |
| C | 4:4:4 default | best text | every photo pays +20 % bytes and +72 % CPU for nothing |

**Recommendation: B.** The data points one way; no product default change beyond adding the toggle.

---

## 4. C13 — PCM audio on the Link (Opus)

**Decision.** Whether the Link's uncompressed PCM audio (1.54 Mbps) is replaced by Opus.

**Evidence** (`AUDIT-LINK-FULL.md` C13, `docs/archive/wip/link-protocol/AUDIT.md` §13): **1.54 Mbps
constant** (192,000 B/s, 48 kHz stereo 16-bit), whether or not the track is silent. On a static
1080p JPEG link that is *more than the video* (one JPEG/s, ~1 Mbps) and about half the total the
Link panel reports. Opus at 96–128 kbps would remove ~1.4 Mbps. It needs **protocol 5** (a wire
version break).

Arithmetic note: 1.54 Mbps is **0.15 % of a 1 GbE wire** (the 1.5 % quoted when this was cancelled
is the share of a 100 Mbps link). The case for Opus is a tight or wireless link, not gigabit.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **Decline for now (cancelled tonight)** | nothing to build; the wire is not the constraint on 1 GbE | 1.54 Mbps still dominates a static link and a Wi-Fi/4G link |
| B | Skip silent chunks + coalesce to 20 ms (the audit's interim fix) | most of the static-link waste, no protocol change | sender-side logic + a "silence" signal from the mixer; jitter buffer tuning |
| C | Opus in protocol 5 | ~1.4 Mbps back on every link | codec dep, a jitter/latency path, a wire break, receiver support |

**Recommendation: A**, recorded as **declined unless the product targets Wi-Fi or tight links**;
B is the cheap follow-up if that changes. C stays post-beta.

---

## 5. `PreviewPass` clear — keep the old path or delete it?

**Decision.** Whether `PREVIEW_CLEAR = false` stays as an A/B escape hatch.

**Evidence** (`AUDIT-RENDER-PIPELINE.md` §R2 status, `gpu.rs:8476-8488`): the preview pass is one
full-screen quad with no scissor/discard, so its `Clear` was dead fill — **~0.52 MB per published
480×270 preview frame** (scales as `w × h × 4` with the dock size). It now uses `LoadOp::Load`.
`the_preview_quad_covers_every_pixel_centre_at_every_size` pins that every pixel centre maps inside
the strip at every dock size, so nothing can keep an old texel; output bytes are unchanged;
GPU-BUDGET no-increase.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **Delete `PREVIEW_CLEAR` and the clear branch** | removes a const that can only be one value plus an unreachable branch, and the `preview clears` counter's reason to exist | loses the one-line A/B and the guard against a future non-covering preview quad |
| B | Keep the const (status quo) | the A/B | two paths, one of which is unreachable; a reader must prove it is dead |

The geometry test is the real guard, not the const: if the quad ever stops covering, the test fails.
(The same call was already made for the NV12 encode pass — it uses `Load`; the other four passes
cannot, because they do not fully overwrite, as the audit's withdrawn "Load is always safe" claim
shows.)

**Recommendation: A** (delete), keeping the geometry test.

---

## 6. The quit bound: 17.5 s

**Decision.** What quit does when a muxer is slow: wait, or truncate.

**Evidence** (`AUDIT-ENCODE-OUTPUT.md` E7/E8, `BETA-NOTES.md`): the bound is
`QUIT_BOUND = STOP_BOUND + 500 ms` = **17.5 s** in release (2.5 s under `cfg(test)`), one deadline
for every output, finalising concurrently. A healthy stop returns **sub-second**; the bound only
bites a **wedged muxer**. Before: up to **51 s** (68 s with the vertical companion and a stream),
serialised. On expiry the muxer is terminated **by pid**, the file ends at the last packet written
(**truncated, never deleted**), a replay ring keeps its generation directory, and the log prints
`engine shutdown: N output(s) finalised, M terminated after the 17500 ms quit bound`.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **Keep 17.5 s + terminate** (landed) | no hang; a truncated file is explicit in the log | up to 17.5 s after the window is gone ("taskbar ghost"), and a truncated file in the wedged case |
| B | Shorten (e.g. 5 s) | faster exit | more truncations on a slow disk or an AV scan |
| C | Lengthen (30–60 s) | fewer truncations | a longer ghost, which is what users notice |
| D | Close the window immediately, finish detached | no ghost | a process still writing after the app "closed"; unsafe on shutdown/unplug, and it is another process to supervise |

**Recommendation: A.** The window is gone in sub-second in every healthy case; the bound is a
ceiling, not a wait. Choosing B vs A is **taste** (how much truncation is acceptable to shave the
rare 17 s); C and D should be rejected.

---

## 7. The undo byte cap

**Decision.** Whether to add a 32 MB byte cap on top of the 100-step cap, once copy-on-write lands.

**Evidence** (`HUNT-UNDO.md` §2–§4): today each entry is a full clone. At the audit's 499-item
profile the 100-step peak is **50.8 MB heavy / 29.1 MB light**; 1000 items is **102 / 57 MB**.
Per-scene COW takes that to **~0.7 MB / 0.48 MB** (98 %), 1000 items to ~0.8/0.57 MB. A **1 MB
VST3 state on one item adds ~100 MB at 100 steps regardless of COW** — every step that changes
that scene clones it. A 32 MB cap would bind at **63 steps** (499 heavy, lose 37) and **31 steps**
(1000 heavy, lose 69), and never on the measured light profiles or 100-item sizes. The byte
measure costs a deep walk or `serde_json::to_vec(...).len()` per step (~845 µs at 500 items).

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **COW only, no byte cap** | 98 % of the memory gone; no per-step measurement; full 100-step depth always | a pathological plugin-state workflow is unbounded (~100 MB) |
| B | COW + 32 MB backstop | bounds the pathological case | the byte measure per step, and 37–69 fewer undo steps in heavy projects |

**Recommendation: A for the beta, revisit with B** if a plugin-state editing session shows up in
dogfooding. The doc's own recommendation is COW + 32 MB "only as a backstop"; the backstop never
binds on any measured profile, so it is a **taste call** between guaranteed depth and a bound on a
case nobody has produced yet.

---

## 8. `panic_message` de-duplication

**Decision.** 24 identical helpers in 23 crates: share them or leave them.

**Evidence** (`HUNT-DEAD-CODE.md` §9A): 24 byte-identical copies (23 `panic_message`, one
`panic_text`), 48 call sites, ~110 lines. The only dependency common to all 23 crates is `log`;
**`ferrous-core` is used by 9 of 23**, and four crates (`automation-ffi`, `chatrules-ffi`,
`multiview-ffi`, `update-ffi`) document "no ferrous-core" as a portability property. None is
exported (`#[no_mangle]`/`extern "C"`/re-export all absent), so the ABI is not a constraint.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | Leave 24 copies | zero risk, zero review | 24 places to fix the same bug; a reviewer cannot see the duplication |
| B | **New zero-dependency leaf crate** (e.g. `ferrous-ffi-error`) | one implementation, 24 deletions | one workspace member and 23 path edges (zero transitive deps) |
| C | `ferrous-core` as the home | no new crate | adds `ferrous-core` (→ `rayon`, `windows`, `dirs`) to 14 crates that deliberately avoid it; splits the helper across two homes |

**Recommendation: B**, if one more workspace member is acceptable; otherwise **A**. **Taste** (tree
shape), not evidence — C should be rejected.

---

## 9. 4K pool budgets

**Decision.** The byte budgets for the spare and fx texture pools (the caps are landed; ratify or
change the numbers).

**Evidence** (`AUDIT-VRAM.md` V2/V3, §6.2): the spare pool was count-only (8 textures) → **265 MB**
at 4K; the fx pool (12) → **398 MB**. Now byte-capped **64 MiB** (spare) and **160 MiB** (fx):

| pool | before (4K) | after | fits |
|---|---:|---:|---|
| spare BGRA/NV12 | 265 MB | **66.4 MB** | 8 × 1080p, or 2 × 4K; largest-first eviction |
| fx intermediates | 398 MB | **132 MB** | 12 × 1080p, or 4 × 4K |

1080p behaviour is unchanged by design (both budgets fit the 1080p counts); resize churn stayed
0.0 KiB/cycle. A texture larger than a whole budget is not kept.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **Ratify 64 / 160 MiB** | 4K bounded at 66/132 MB; 1080p identical | 4K scenes keep fewer spare textures (2 and 4) |
| B | Raise spare to ~132 MiB (4 × 4K) | fewer reallocs on 4K | +66 MB VRAM; no measured win (resize churn is already 0) |
| C | Lower to 32 / 96 MiB | less VRAM | 8 × 1080p no longer fits → thrash on a 1080p scene |
| D | Count-only (revert) | simplest code | 265 / 398 MB at 4K — rejected by GPU-BUDGET |

**Recommendation: A** (ratify). The numbers point one way; the only open part is whether a 4K
workflow wants 4 spares (B), and nothing measured asks for it.

---

## 10. Ring depth

**Decision.** Keep the 4-slot GPU Link ring (with the `ring − 2` clamp), or buy 6 slots.

**Evidence** (`AUDIT-LINK-FULL.md` §14.20, `link_gpu_bench`, 1920×1080):

| arm | `slot_busy`/1000 | CPU ms/picture | VRAM |
|---|---:|---:|---:|
| `gpu@4` | 48 | 2.35 | 68.6 MiB |
| `gpu@6` | 23 | 2.06 | 85.5 MiB |
| `gpu@8` | 17 | 2.01 | 102.4 MiB |

Long 40 s sessions at `gpu@4` gave 17, 208 and 15 busy/1000 — **bimodal** (1.5–2 % when the queue
sits at 2–3, 21 % at the timeline floor); `gpu@6` stayed under 1 % in every run. The CPU difference
between depths is **inside the run-to-run spread**; 6 slots buy at most ~0.4 ms/picture in the bad
state (0.2–2.5 % of a core at 60 fps). A slot costs **+8.44 MiB measured**, so 4 → 6 is
**+16.9 MiB per 1080p link, +63 MiB per 4K link**. The zero-VRAM lever — clamp the timeline cap to
`ring − 2` — **landed**: fallback went **13 → 0 per 1000** and drops fell.

**Options.**

| | Option | Buys | Costs |
|---|--------|------|-------|
| A | **Keep 4 + the clamp** | fallback tail gone for 0 VRAM | nothing measured |
| B | 6 slots | 21 % → 0.4 % busy, ≤0.4 ms/picture | +16.9 MiB/link (1080p), +63 MiB (4K) permanently |
| C | 8 slots | 17/1000 | +33.8 MiB/link for 6 → 17 busy, no measurable CPU gain |

**Recommendation: A.** Data points one way; the clamp already removed the tail.

---

## Extras found in the documents

### E1. L17 decode priority — confirm or revert

The default is **below-normal** for decode workers (owner decision 2026-12-08); `=normal`/`0`/`off`
is the escape. The 3900X pair still owes the confirmation run; revert only if the normal round beats
the default by **≥ 1.0 ms p99** with p50 within ±0.5 ms, hand-off p95 ≤ +2 ms, drops not up and the
encoder/game kept (`LINK-PAIR-MATRIX.md` §2, corrected 2026-12-08). **No action until the run;
the answer is "accept the run's verdict".**

### E2. VST3 `restartComponent(kLatencyChanged)`

`Shared::latency_changed` (`crates/ferrous-vst3/src/lib.rs:732`) is **written and never read**: a
plugin asking for a latency re-query is recorded and ignored. Options: **implement** (re-read the
plugin's latency and re-sync the audio delay) or **delete** the field and the branch. Product call;
deleting hides a real gap, implementing is a small host-side feature.

### E3. The two scaffold crates

`ferrous-ffgpu` (protocol/ring/backoff for the future ffdecode helper) and `ferrous-mf-encode` (MF
encoder, every method returns `Unimplemented`) have **no dependents** and are self-documented as
"not wired into anything". Options: keep (they are the settled API for planned work), archive to a
branch, or delete. Keeping costs two workspace members in CI; deleting loses the settled shapes.
**Recommendation: keep until the beta scope is frozen**, then decide with the B7 / MF plans.

---

## What is deliberately *not* on this page

- Anything already decided in [`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) (signing, publishing,
  version, TikTok, services, GPU-budget rule, installer, updates, telemetry, minimum target,
  two-machine plan, real-service proof).
- Mechanical cleanups the owner does not need to arbitrate: the dead items in routed files, the
  remaining `#[allow(dead_code)]` sites, the engine's always-true `STUDIO_PREVIEW_PUBLISHED` — all
  listed in [`HUNT-DEAD-CODE.md`](archive/HUNT-DEAD-CODE.md) §9 and owned by their lanes.
- Measurement gates that already have a pass/fail rule (the two-machine Link matrix, the 30 min
  soak, the GPU budget) — they are runs, not decisions.
