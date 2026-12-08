# GPU stress — raw per-scenario report

Generated 2026-12-08 11:52:26 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72976896 bytes, SHA-256 `B2D14AFE7FE12F6E99AC3888A0C8D708A8BBD44F6B3FC1B832A8D2FC8C426497`, built 2026-12-08T11:50:49.2401698-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (UNMEASURED)

**only 2 samples in the phase**

preview_enabled=false (profile field), no outputs, no input

Samples: 2 (+1 warm-up discarded), pipe lines: 0, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 0.15 / 0.26 / 0.26 | GPU Engine Max3D |
| 3D (all engines, app %) | 0.15 / 0.26 / 0.26 | GPU Engine Max |
| Card GPU % | 8 / 9 / 9 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1140 / 1290 / 1290 | nvidia-smi memory.used |
| Process VRAM MB | 195.7 / 195.7 / 195.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | UNMEASURED | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | UNMEASURED / UNMEASURED / UNMEASURED | pipe/frame split |
| CPU (machine %) | 0.3 / 0.3 / 0.3 | Get-Process delta |
| Working set MB | 342 / 342 / 342 | Get-Process |
| Engine fps | UNMEASURED | app perf line |
| App GPU busy ms/s | UNMEASURED | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | UNMEASURED / UNMEASURED / UNMEASURED / UNMEASURED | app perf gpu busy split |
| Timestamp pairs (ui) | UNMEASURED (UNMEASURED) | app perf ts pairs |
| Frame ms (UI gap) | 1001.0 / 1001.0 / 1001.0 | UI redraws line |
| UI redraws/s | 3.6 / 3.6 / 3.6 | UI redraws line |
| Compose passes/frame | UNMEASURED | pipe/frame |
| Read-backs/frame (bgra) | UNMEASURED (UNMEASURED) | pipe/frame |
| NV12 passes/frame | UNMEASURED | pipe/frame |
| VP blits/frame | UNMEASURED | pipe/frame |
| Encode submits/frame | UNMEASURED | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: OFA_0 (2), Copy (2), LegacyOverlay (2), 3D (2), Security (2), VideoDecode (2), Security_1 (2), VideoEncode (2), VR (2).

## Scenario 2 — idle, preview open, static scene (PASS)

static colour source at base size; preview paints it

Samples: 10 (+1 warm-up discarded), pipe lines: 1, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 4.06 / 8.03 / 8.03 | GPU Engine Max3D |
| 3D (all engines, app %) | 4.06 / 8.03 / 8.03 | GPU Engine Max |
| Card GPU % | 21 / 32 / 32 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 1 / 1 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 2090 / 2166 / 2166 | nvidia-smi memory.used |
| Process VRAM MB | 964.0 / 964.0 / 964.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.8 / 1.0 / 1.0 | Get-Process delta |
| Working set MB | 651 / 652 / 652 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| App GPU busy ms/s | 1.80 / 1.80 / 1.80 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 1.5 / 0.0 / 0.2 | app perf gpu busy split |
| Timestamp pairs (ui) | 308.00 / 308.00 / 308.00 (8.00 / 8.00 / 8.00) | app perf ts pairs |
| Frame ms (UI gap) | 692.7 / 1003.8 / 1003.8 | UI redraws line |
| UI redraws/s | 2.7 / 4.3 / 4.3 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: OFA_0 (10), Copy (10), LegacyOverlay (10), 3D (10), Security (10), VideoDecode (10), Security_1 (10), VideoEncode (10), VR (10).

## Scenario 3 — idle, preview open, live display capture (BLOCKED)

**Exception calling "GetResult" with "0" argument(s): "The remote party closed the WebSocket connection without completing the close handshake."**

display capture monitor 0, no input

Samples: 0 (+0 warm-up discarded), pipe lines: 0, window: ?x?, foreground: ?, maximised: ?.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | UNMEASURED | GPU Engine Max3D |
| 3D (all engines, app %) | UNMEASURED | GPU Engine Max |
| Card GPU % | UNMEASURED | nvidia-smi utilization.gpu |
| Encoder % | UNMEASURED | nvidia-smi utilization.encoder |
| Decoder % | UNMEASURED | nvidia-smi utilization.decoder |
| GPU memory used MB | UNMEASURED | nvidia-smi memory.used |
| Process VRAM MB | UNMEASURED | GPU Process Memory dedicated |
| App VRAM (pipe) MB | UNMEASURED | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | UNMEASURED / UNMEASURED / UNMEASURED | pipe/frame split |
| CPU (machine %) | UNMEASURED | Get-Process delta |
| Working set MB | UNMEASURED | Get-Process |
| Engine fps | UNMEASURED | app perf line |
| App GPU busy ms/s | UNMEASURED | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | UNMEASURED / UNMEASURED / UNMEASURED / UNMEASURED | app perf gpu busy split |
| Timestamp pairs (ui) | UNMEASURED (UNMEASURED) | app perf ts pairs |
| Frame ms (UI gap) | UNMEASURED | UI redraws line |
| UI redraws/s | UNMEASURED | UI redraws line |
| Compose passes/frame | UNMEASURED | pipe/frame |
| Read-backs/frame (bgra) | UNMEASURED (UNMEASURED) | pipe/frame |
| NV12 passes/frame | UNMEASURED | pipe/frame |
| VP blits/frame | UNMEASURED | pipe/frame |
| Encode submits/frame | UNMEASURED | pipe/frame |
| Sessions | UNMEASURED | pipe/frame |

App GPU engine instances seen: none.

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-d\raw\app-B.log`
