# Performance batch results — 2026-12-07

Host: RTX 4070 Ti SUPER, Windows, dev release builds. Single machine; loopback for Link. The render
table is from the tree with A3/A2 (render), C1–C5 (Link) and the preview consumer path still at
`bf54d86` (pre-C1/C2, post-C3); the studio A1/B4 and preview C1/C2 passes landed afterwards and are
recorded in their own notes below and in `PREVIEW-CADENCE-ATTEMPT.md`. Raw logs under
`ui-qt/build/verify/`.

## Render / encode (`render_bench 10 gpu <scene>`)

| scene | work mean ms | compose GPU ms | passes/frame | copies/read-backs | notes |
|---|---|---|---|---|---|
| light | 2.12 | 0.02 | 1.00 | 1 read-back | unchanged |
| static | 0.72 | 0.00 | 1.00 | 1 read-back | prefix 1.00, 3.91 % damage tiles |
| filters | 0.79 | 0.01 | 1.00 filter | 1 read-back | fused chain |
| heavy | 4.54 | 0.02 | 2.00 | 3 read-backs (1 bgra) | 680 damage tiles/frame |
| 4k | 6.39 | 0.07 | 1.00 | 2 read-backs (1 bgra) | 33 MB spare |
| encode | 0.83 | 0.01 | 1.00 | 1 canvas + 1 slot copy, 1 submit | 1 session, 60 MB |
| studio | 4.91 | 0.02 | 1.50 | 2 read-backs (1 bgra) | preview GPU **0.0184 ms** (plan: 0.025–0.031) |

Studio after A1 (program BGRA read-back only when something consumes it) and B4 (preview memo),
same command, 1920x1080 preview at 30 fps, one consumer: **`readbacks 1.00 (bgra 0.00)`**,
work mean **3.03 ms** (p95 4.06), `compose passes 1.50` — the bench's staging scene is the moving
test pattern, so 1.50 is the correct number there and shows the memo does not freeze the pane;
`preview_serial 391` advancing, preview GPU 0.0246 ms. The static-scene 1.00 is proven by
`a_static_preview_scene_is_reused_and_any_change_recomposes_it`, not by this row.

Reference baseline (2026-12-04): static 0.98, filters 1.07, encode 1.02, 4k 6.96–7.08, heavy
4.83–5.43. Every scene is at or below; the authoritative gate is below.

## `pipeline-budget.ps1` (six scenes)

**PASS: no regressions in 6 scene(s); ran in 281.1 s.** Pass/copy/read-back counters identical to
baseline; `encode` work mean **1.02 → 0.78 ms**; damage 3.61 → 3.63 % (limit +5.0 pp); compose GPU
0.01 ms unchanged. Log: `ui-qt/build/verify/pipeline-budget-perf.log`.

## Ferrous Link (2 min, jpeg85, loopback)

| metric | value |
|---|---|
| hand-off latency | p50 **29 ms**, worst-window p95 **50 ms**, max 50 ms over **3,580** pictures |
| scheduled latency (old metric) | p50 25 ms / p95 32 ms — under-reads the hand-off by ~4 ms |
| send-queue depth | p95 0 KB, max/client 0 KB, video 0 of 3 frames, 0 budget cuts |
| audio | **0.999×** nominal over **117.68 s connected** (4.80 s down excluded from 122.48 s wall, 2 sessions) |
| connect / reconnect | 1.00 s / 1.87 s; 0 unexpected disconnects; stale-frame polls 0 |
| static / animated encode | 2.00/s REPEAT / 60.00/s |
| receiver memory | UNMEASURED at 2 min (harness needs ≥2 min of 1 s samples) |

`RESULT=PASS`, `report.json` written. The old 0.96× audio figure was mostly the harness denominator;
the corrected gate is 0.99 and this run is 0.999.

## Ferrous Link — C4/C5 evidence (2026-12-07)

C5 idle (two-process `link-idle-check -Mode idle`): **PASS**. 252 pictures skipped while idle
(25.2/s), **0 decoded** in the last 8 s of the pause while the receiver still received 191,
a picture within **1 s of resume**, 0 stale polls, 0 disconnects. Working set UNMEASURED (the
process grew; the ring/decode release is evidenced by the counters and the unit test), never
claimed as a pass.

C4 stale-job drop (4K120 JPEG, **24 busy CPU processes** deliberately starving the workers, so the
source outran the encoder): **PASS** — **327 frames skipped by the sender's newest-wins path**
(624 dropped), hand-off p95 **195 ms** (advisory 150, hard 250) / max **274 ms**, queue budget PASS
(video max 2 of 3), **0 unexpected disconnects**. The 150 ms advisory is not met under that
starvation, but latency stayed bounded instead of the pre-fix ~0.5–1 s. On the idle host (even with
14 busy cores) the queue never overflowed (0 skips), so the earlier "not exercised" results were
honest; this run is the one that exercised the drop. Real two-machine numbers remain owed on the
3900X/2070S pair.

*(L13, 2026-12-08: those 327 are now the `frames_encode_shed` half — a queued picture displaced at the
2-picture cap. `frames_skipped` is the sum of that and `frames_skipped_in_flight` (the one-frame
hand-over slot), so a raw `frames_skipped` in a later run cannot be split retroactively.)*

## Still not measured

- Receiver memory and A/V offset at a longer duration; two-machine latency/clock offset.
- The soundboard audible pass, GPU four-state probe (including C3's per-phase number), hardware
  matrix — release checklist items.
- Preview C1/C2: the first two attempts are recorded in `PREVIEW-CADENCE-ATTEMPT.md`; the current
  attempt uses two ring consumers (one painting, one prefetched) and is measured with `--bench`
  when it lands. C3 (no offscreen mask) landed: compositor ~95–98 → 64–65 fps at the same content.
