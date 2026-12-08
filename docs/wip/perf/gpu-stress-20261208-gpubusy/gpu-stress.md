# GPU stress — raw per-scenario report

Generated 2026-12-08 11:20:49 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72966656 bytes, SHA-256 `C3BD9CFEA190D8900CED4BBF74BE10BA6852E441C581D610FA948B53364CB4C3`, built 2026-12-08T11:19:42.8018322-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (UNMEASURED)

**only 0 samples in the phase**

preview_enabled=false (profile field), no outputs, no input

Samples: 0 (+1 warm-up discarded), pipe lines: 0, window: 1424x841, foreground: True, maximised: False.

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

## Scenario 2 — idle, preview open, static scene (BLOCKED)

**Cannot convert argument "hWnd", with value: "", for "GetClientRect" to type "System.IntPtr": "Cannot convert null to type "System.IntPtr"."**

static colour source at base size; preview paints it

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

## Scenario 3 — idle, preview open, live display capture (BLOCKED)

**Exception calling "GetResult" with "0" argument(s): "The WebSocket is in an invalid state ('Aborted') for this operation. Valid states are: 'Open, CloseReceived'"**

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

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208-gpubusy\raw\app-B.log`
