# Performance batch results — 2026-12-07

Host: RTX 4070 Ti SUPER, Windows, dev release builds. Single machine; loopback for Link. Numbers
are from the tree with A3/A2 (render), C1–C5 (Link) and the preview consumer path **reverted** to
`bf54d86` (see PREVIEW-CADENCE-ATTEMPT.md). Raw logs under `ui-qt/build/verify/`.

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

## What is not measured yet

- Link overload (C4 drop path) needs a 120 fps or 4K run; the queue/hand-off counters are ready.
- C5 idle release needs the two-process `--pause-poll-at` run; the unit test proves the ring/decode
  accounting, the working set is not measured.
- Receiver memory and A/V offset at a longer duration; two-machine latency/clock offset.
- The soundboard audible pass, GPU four-state probe, hardware matrix — release checklist items.
- Preview C1/C2 is parked: baseline compositor 95–98 fps vs 30 fps ring; both attempts regressed or
  stalled (see PREVIEW-CADENCE-ATTEMPT.md).
