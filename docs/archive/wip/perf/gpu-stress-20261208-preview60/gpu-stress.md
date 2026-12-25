# GPU stress — raw per-scenario report

Generated 2026-12-08 10:24:37 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72941568 bytes, SHA-256 `DCEB5DD1C2BC49552A4FC1B79672870B9D79E00AB206BE882DBBA095A393C647`, built 2026-12-08T10:22:22.0989455-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 4 — pointer sweep over live preview (PASS)

SetCursorPos as fast as the host allows inside the preview pane

Samples: 22 (+1 warm-up discarded), pipe lines: 4, window: 1424x841, foreground: True, maximised: False.
Pointer sweep: 29,994 moves in 30.0 s = 1,000 Hz.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 13.97 / 16.37 / 15.84 | GPU Engine Max3D |
| 3D (all engines, app %) | 13.97 / 16.37 / 15.84 | GPU Engine Max |
| Card GPU % | 14 / 14 / 14 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 990 / 1008 / 989 | nvidia-smi memory.used |
| Process VRAM MB | 195.9 / 195.9 / 195.9 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 43.0 / 43.0 / 43.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 11 | pipe/frame split |
| CPU (machine %) | 0.7 / 0.8 / 0.8 | Get-Process delta |
| Working set MB | 567 / 597 / 565 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| Frame ms (UI gap) | 33.2 / 33.3 / 33.3 | UI redraws line |
| UI redraws/s | 30.4 / 32.2 / 32.2 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: 3D (22), Copy (22), VideoDecode (22), LegacyOverlay (22), VideoEncode (22), Security_1 (22), VR (22), OFA_0 (22), Security (22).

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-preview60\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-preview60\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-preview60\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-preview60\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-preview60\raw\app-B.log`
