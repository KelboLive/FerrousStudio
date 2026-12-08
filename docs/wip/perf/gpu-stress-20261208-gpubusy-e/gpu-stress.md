# GPU stress — raw per-scenario report

Generated 2026-12-08 11:56:38 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72976384 bytes, SHA-256 `4BC79303D5873025A986544C3E97E3AB3AE5EB9B3A505564F0DDB5C41C40CE44`, built 2026-12-08T11:55:48.2393557-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 3 — idle, preview open, live display capture (PASS)

display capture monitor 0, no input

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 13.51 / 15.42 / 15.36 | GPU Engine Max3D |
| 3D (all engines, app %) | 13.51 / 15.42 / 15.36 | GPU Engine Max |
| Card GPU % | 14 / 15 / 15 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 995 / 995 / 995 | nvidia-smi memory.used |
| Process VRAM MB | 196.0 / 196.0 / 196.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 43.0 / 43.0 / 43.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 11 | pipe/frame split |
| CPU (machine %) | 0.6 / 0.8 / 0.7 | Get-Process delta |
| Working set MB | 566 / 566 / 566 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| App GPU busy ms/s | 3.12 / 3.14 / 3.14 | app perf gpu busy (timestamp deltas) |
|   ui / compose / encode / other ms/s | 1.4 / 1.6 / 0.0 / 0.2 | app perf gpu busy split |
| Timestamp pairs (ui) | 451.20 / 453.00 / 453.00 (150.40 / 151.00 / 151.00) | app perf ts pairs |
| Frame ms (UI gap) | 33.2 / 33.7 / 33.7 | UI redraws line |
| UI redraws/s | 30.2 / 31.6 / 31.6 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: VideoEncode (29), Copy (29), VR (29), Security (29), Security_1 (29), OFA_0 (29), 3D (29), LegacyOverlay (29), VideoDecode (29).

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-e\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-e\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-e\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-e\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy-e\raw\app-B.log`
