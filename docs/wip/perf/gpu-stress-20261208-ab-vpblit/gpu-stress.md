# GPU stress — raw per-scenario report

Generated 2026-12-08 10:23:16 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72941568 bytes, SHA-256 `DCEB5DD1C2BC49552A4FC1B79672870B9D79E00AB206BE882DBBA095A393C647`, built 2026-12-08T10:22:22.0989455-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 5 — record only 1080p60 NVENC (FAIL)

**Exception calling "GetResult" with "0" argument(s): "The remote party closed the WebSocket connection without completing the close handshake."**

HEVC NVENC, record.output_size 1920x1080 at 60 fps

Samples: 12 (+1 warm-up discarded), pipe lines: 2, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 21.31 / 26.65 / 26.65 | GPU Engine Max3D |
| 3D (all engines, app %) | 21.31 / 26.65 / 26.65 | GPU Engine Max |
| Card GPU % | 23 / 25 / 25 | nvidia-smi utilization.gpu |
| Encoder % | 7 / 7 / 7 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1144 / 1174 / 1174 | nvidia-smi memory.used |
| Process VRAM MB | 388.9 / 403.2 / 403.2 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 133.0 / 133.0 / 133.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 23 | pipe/frame split |
| CPU (machine %) | 1.3 / 1.5 / 1.5 | Get-Process delta |
| Working set MB | 678 / 697 / 697 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.9 / 34.1 / 34.1 | UI redraws line |
| UI redraws/s | 32.4 / 37.2 / 37.2 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Sessions | 1 / 1 / 1 | pipe/frame |

App GPU engine instances seen: VR (12), VideoEncode (12), OFA_0 (12), 3D (12), Security (12), Security_1 (12), LegacyOverlay (12), VideoDecode (12), Copy (12).
Verification: record=active.

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-vpblit\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-vpblit\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-vpblit\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-vpblit\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-ab-vpblit\raw\app-B.log`
