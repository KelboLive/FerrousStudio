# GPU stress — raw per-scenario report

Generated 2026-12-08 11:41:31 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72977408 bytes, SHA-256 `205AD7C4FB3E4589A74045BCC2028D0D315080A4632F4C0EFCC9D222D7699AE3`, built 2026-12-08T11:39:18.9474168-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (PASS)

preview_enabled=false (profile field), no outputs, no input

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 0.23 / 0.42 / 0.39 | GPU Engine Max3D |
| 3D (all engines, app %) | 0.23 / 0.42 / 0.39 | GPU Engine Max |
| Card GPU % | 7 / 19 / 12 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 1 / 1 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1101 / 1551 / 1327 | nvidia-smi memory.used |
| Process VRAM MB | 195.7 / 195.7 / 195.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 22.0 / 22.0 / 22.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 22 | pipe/frame split |
| CPU (machine %) | 0.0 / 0.1 / 0.0 | Get-Process delta |
| Working set MB | 337 / 337 / 337 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| App GPU busy ms/s | 0.05 / 0.05 / 0.05 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 0.0 / 0.0 / 0.0 | app perf gpu busy split |
| Timestamp pairs (ui) | 5.20 / 6.00 / 6.00 (5.20 / 6.00 / 6.00) | app perf ts pairs |
| Frame ms (UI gap) | 976.0 / 1004.3 / 1004.3 | UI redraws line |
| UI redraws/s | 1.6 / 5.8 / 3.7 | UI redraws line |
| Compose passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: VR (29), VideoEncode (29), Security (29), OFA_0 (29), 3D (29), Security_1 (29), Copy (29), LegacyOverlay (29), VideoDecode (29).

## Scenario 2 — idle, preview open, static scene (PASS)

static colour source at base size; preview paints it

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 7.23 / 11.94 / 11.39 | GPU Engine Max3D |
| 3D (all engines, app %) | 7.23 / 11.94 / 11.39 | GPU Engine Max |
| Card GPU % | 15 / 37 / 19 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 1 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1664 / 2289 / 2209 | nvidia-smi memory.used |
| Process VRAM MB | 708.0 / 708.0 / 708.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.5 / 0.7 / 0.7 | Get-Process delta |
| Working set MB | 660 / 681 / 681 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| App GPU busy ms/s | 1.86 / 1.90 / 1.90 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 0.1 / 1.5 / 0.0 / 0.3 | app perf gpu busy split |
| Timestamp pairs (ui) | 306.00 / 308.00 / 308.00 (5.20 / 6.00 / 6.00) | app perf ts pairs |
| Frame ms (UI gap) | 1001.0 / 1003.5 / 1003.5 | UI redraws line |
| UI redraws/s | 1.1 / 1.4 / 1.4 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: VR (29), VideoEncode (29), Security (29), OFA_0 (29), 3D (29), Security_1 (29), Copy (29), LegacyOverlay (29), VideoDecode (29).

## Scenario 3 — idle, preview open, live display capture (PASS)

display capture monitor 0, no input

Samples: 7 (+1 warm-up discarded), pipe lines: 2, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 14.33 / 16.33 / 16.33 | GPU Engine Max3D |
| 3D (all engines, app %) | 14.33 / 16.33 / 16.33 | GPU Engine Max |
| Card GPU % | 14 / 15 / 15 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1503 / 1503 / 1503 | nvidia-smi memory.used |
| Process VRAM MB | 708.0 / 708.0 / 708.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.7 / 0.8 / 0.8 | Get-Process delta |
| Working set MB | 650 / 650 / 650 | Get-Process |
| Engine fps | 60.3 / 60.5 / 60.5 | app perf line |
| App GPU busy ms/s | 3.29 / 3.34 / 3.34 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 1.4 / 1.5 / 0.0 / 0.4 | app perf gpu busy split |
| Timestamp pairs (ui) | 451.00 / 452.00 / 452.00 (149.00 / 150.00 / 150.00) | app perf ts pairs |
| Frame ms (UI gap) | 33.6 / 33.8 / 33.8 | UI redraws line |
| UI redraws/s | 26.4 / 30.0 / 30.0 | UI redraws line |
| Compose passes/frame | 0.51 / 0.51 / 0.51 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: VR (7), VideoEncode (7), Security (7), OFA_0 (7), 3D (7), Security_1 (7), Copy (7), LegacyOverlay (7), VideoDecode (7).

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-c\raw\app-B.log`
