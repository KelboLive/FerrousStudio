# GPU stress — raw per-scenario report

Generated 2026-12-08 10:19:44 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72888320 bytes, SHA-256 `B07FD3E473678B66D16A7D108FCDC03A8C0346B25639989C76D20A2A035DBCED`, built 2026-12-08T09:41:10.9104629-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 5 — record only 1080p60 NVENC (PASS)

HEVC NVENC, record.output_size 1920x1080 at 60 fps

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 23.85 / 31.85 / 31.44 | GPU Engine Max3D |
| 3D (all engines, app %) | 23.85 / 31.85 / 31.44 | GPU Engine Max |
| Card GPU % | 24 / 25 / 25 | nvidia-smi utilization.gpu |
| Encoder % | 7 / 7 / 7 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1131 / 1149 / 1130 | nvidia-smi memory.used |
| Process VRAM MB | 355.3 / 355.3 / 355.3 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 98.0 / 109.0 / 109.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 35 / 10 / 21 | pipe/frame split |
| CPU (machine %) | 1.2 / 1.6 / 1.4 | Get-Process delta |
| Working set MB | 660 / 686 / 686 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.2 / 33.6 / 33.6 | UI redraws line |
| UI redraws/s | 30.9 / 36.4 / 36.4 | UI redraws line |
| Compose passes/frame | 0.99 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.98 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 0.98 / 1.00 / 1.00 | pipe/frame |
| Sessions | 1 / 1 / 1 | pipe/frame |

App GPU engine instances seen: Security_1 (29), LegacyOverlay (29), VR (29), Security (29), OFA_0 (29), VideoEncode (29), 3D (29), Copy (29), VideoDecode (29).
Verification: record=active; record-stopped=ok.

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-lookahead\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-lookahead\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-lookahead\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-lookahead\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-lookahead\raw\app-B.log`
