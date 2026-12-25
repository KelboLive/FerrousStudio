# GPU stress — raw per-scenario report

Generated 2026-12-08 10:30:22 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72943616 bytes, SHA-256 `3CFDB5EDAED941F6108DB0EA812F5A783B29BC6FAF4BCE80509A9D7111CF3401`, built 2026-12-08T10:29:24.0512816-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 5 — record only 1080p60 NVENC (FAIL)

**Exception calling "GetResult" with "0" argument(s): "The remote party closed the WebSocket connection without completing the close handshake."**

HEVC NVENC, record.output_size 1920x1080 at 60 fps

Samples: 11 (+1 warm-up discarded), pipe lines: 2, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 22.21 / 27.79 / 27.79 | GPU Engine Max3D |
| 3D (all engines, app %) | 22.21 / 27.79 / 27.79 | GPU Engine Max |
| Card GPU % | 23 / 24 / 24 | nvidia-smi utilization.gpu |
| Encoder % | 7 / 8 / 8 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1164 / 1164 / 1164 | nvidia-smi memory.used |
| Process VRAM MB | 405.7 / 405.7 / 405.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 131.0 / 131.0 / 131.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 22 | pipe/frame split |
| CPU (machine %) | 1.5 / 1.8 / 1.8 | Get-Process delta |
| Working set MB | 704 / 723 / 723 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 389.7 / 506.3 / 506.3 | UI redraws line |
| UI redraws/s | 6.6 / 11.6 / 11.6 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Sessions | 1 / 1 / 1 | pipe/frame |

App GPU engine instances seen: VideoDecode (11), OFA_0 (11), VR (11), VideoEncode (11), Copy (11), LegacyOverlay (11), Security_1 (11), Security (11), 3D (11).
Verification: record=active.

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-record-previewoff\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-record-previewoff\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-record-previewoff\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-record-previewoff\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-record-previewoff\raw\app-A.log`
