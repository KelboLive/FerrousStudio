# GPU stress — raw per-scenario report

Generated 2026-12-08 11:58:32 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72976384 bytes, SHA-256 `4BC79303D5873025A986544C3E97E3AB3AE5EB9B3A505564F0DDB5C41C40CE44`, built 2026-12-08T11:55:48.2393557-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (PASS)

preview_enabled=false (profile field), no outputs, no input

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 0.14 / 0.43 / 0.41 | GPU Engine Max3D |
| 3D (all engines, app %) | 0.14 / 0.43 / 0.41 | GPU Engine Max |
| Card GPU % | 10 / 32 / 19 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 2 / 1 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1267 / 1725 / 1440 | nvidia-smi memory.used |
| Process VRAM MB | 195.7 / 195.7 / 195.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 22.0 / 22.0 / 22.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 22 | pipe/frame split |
| CPU (machine %) | 0.3 / 0.5 / 0.4 | Get-Process delta |
| Working set MB | 338 / 338 / 338 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| App GPU busy ms/s | 0.05 / 0.07 / 0.07 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 0.0 / 0.0 / 0.0 | app perf gpu busy split |
| Timestamp pairs (ui) | 5.60 / 8.00 / 8.00 (5.60 / 8.00 / 8.00) | app perf ts pairs |
| Frame ms (UI gap) | 847.0 / 1004.0 / 1004.0 | UI redraws line |
| UI redraws/s | 1.4 / 2.3 / 2.3 | UI redraws line |
| Compose passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: Security (29), VideoEncode (29), 3D (29), OFA_0 (29), VideoDecode (29), Copy (29), Security_1 (29), VR (29), LegacyOverlay (29).

## Scenario 2 — idle, preview open, static scene (PASS)

static colour source at base size; preview paints it

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 8.05 / 14.05 / 13.54 | GPU Engine Max3D |
| 3D (all engines, app %) | 8.05 / 14.05 / 13.54 | GPU Engine Max |
| Card GPU % | 13 / 14 / 14 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1526 / 1727 / 1519 | nvidia-smi memory.used |
| Process VRAM MB | 708.0 / 708.0 / 708.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.8 / 1.0 / 1.0 | Get-Process delta |
| Working set MB | 650 / 678 / 668 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| App GPU busy ms/s | 1.71 / 1.72 / 1.72 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 1.5 / 0.0 / 0.2 | app perf gpu busy split |
| Timestamp pairs (ui) | 306.00 / 308.00 / 308.00 (5.20 / 6.00 / 6.00) | app perf ts pairs |
| Frame ms (UI gap) | 1001.3 / 1003.9 / 1003.9 | UI redraws line |
| UI redraws/s | 1.3 / 3.5 / 3.5 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: Security (29), VideoEncode (29), 3D (29), OFA_0 (29), VideoDecode (29), Copy (29), Security_1 (29), VR (29), LegacyOverlay (29).

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-f\raw\app-B.log`
