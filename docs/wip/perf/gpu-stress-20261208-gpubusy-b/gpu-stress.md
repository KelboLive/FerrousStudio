# GPU stress — raw per-scenario report

Generated 2026-12-08 11:24:39 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72966656 bytes, SHA-256 `C3BD9CFEA190D8900CED4BBF74BE10BA6852E441C581D610FA948B53364CB4C3`, built 2026-12-08T11:19:42.8018322-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (PASS)

preview_enabled=false (profile field), no outputs, no input

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 0.33 / 3.78 / 0.42 | GPU Engine Max3D |
| 3D (all engines, app %) | 0.33 / 3.78 / 0.42 | GPU Engine Max |
| Card GPU % | 5 / 7 / 6 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 991 / 991 / 991 | nvidia-smi memory.used |
| Process VRAM MB | 195.7 / 195.7 / 195.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 22.0 / 22.0 / 22.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 22 | pipe/frame split |
| CPU (machine %) | 0.0 / 0.2 / 0.1 | Get-Process delta |
| Working set MB | 337 / 337 / 337 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| App GPU busy ms/s | 0.04 / 0.05 / 0.05 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.0 / 0.0 / 0.0 / 0.0 | app perf gpu busy split |
| Timestamp pairs (ui) | 5.20 / 6.00 / 6.00 (5.20 / 6.00 / 6.00) | app perf ts pairs |
| Frame ms (UI gap) | 969.0 / 1003.5 / 1003.5 | UI redraws line |
| UI redraws/s | 1.7 / 6.2 / 3.7 | UI redraws line |
| Compose passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: Copy (29), VR (29), OFA_0 (29), LegacyOverlay (29), Security_1 (29), 3D (29), VideoEncode (29), Security (29), VideoDecode (29).

## Scenario 2 — idle, preview open, static scene (PASS)

static colour source at base size; preview paints it

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 7.98 / 14.42 / 12.60 | GPU Engine Max3D |
| 3D (all engines, app %) | 7.98 / 14.42 / 12.60 | GPU Engine Max |
| Card GPU % | 13 / 15 / 14 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1760 / 1760 / 1760 | nvidia-smi memory.used |
| Process VRAM MB | 964.0 / 964.0 / 964.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.5 / 0.7 / 0.6 | Get-Process delta |
| Working set MB | 649 / 673 / 648 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| App GPU busy ms/s | 1.72 / 1.74 / 1.74 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 1.5 / 0.0 / 0.2 | app perf gpu busy split |
| Timestamp pairs (ui) | 306.00 / 308.00 / 308.00 (5.20 / 6.00 / 6.00) | app perf ts pairs |
| Frame ms (UI gap) | 1000.0 / 1003.6 / 1003.6 | UI redraws line |
| UI redraws/s | 1.2 / 2.2 / 2.2 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: Copy (29), VR (29), OFA_0 (29), LegacyOverlay (29), Security_1 (29), 3D (29), VideoEncode (29), Security (29), VideoDecode (29).

## Scenario 3 — idle, preview open, live display capture (PASS)

display capture monitor 0, no input

Samples: 30 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 12.36 / 16.47 / 15.35 | GPU Engine Max3D |
| 3D (all engines, app %) | 12.36 / 16.47 / 15.35 | GPU Engine Max |
| Card GPU % | 14 / 15 / 14 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1503 / 1503 / 1503 | nvidia-smi memory.used |
| Process VRAM MB | 708.0 / 708.0 / 708.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.7 / 0.8 / 0.7 | Get-Process delta |
| Working set MB | 650 / 672 / 649 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| App GPU busy ms/s | 3.07 / 3.09 / 3.09 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 1.4 / 1.5 / 0.0 / 0.2 | app perf gpu busy split |
| Timestamp pairs (ui) | 451.20 / 453.00 / 453.00 (150.40 / 151.00 / 151.00) | app perf ts pairs |
| Frame ms (UI gap) | 33.5 / 33.9 / 33.9 | UI redraws line |
| UI redraws/s | 29.9 / 30.0 / 30.0 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: Copy (30), VR (30), OFA_0 (30), LegacyOverlay (30), Security_1 (30), 3D (30), VideoEncode (30), Security (30), VideoDecode (30).

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-b\raw\app-B.log`
