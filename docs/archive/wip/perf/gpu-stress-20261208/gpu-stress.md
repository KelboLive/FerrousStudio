# GPU stress — raw per-scenario report

Generated 2026-12-08 10:15:09 on KELBOSGAMINGPC; exe `D:\Kelbo AI Dashboard Projects\FerrousStudio\target\release\ferrous.exe` (72888320 bytes, SHA-256 `B07FD3E473678B66D16A7D108FCDC03A8C0346B25639989C76D20A2A035DBCED`, built 2026-12-08T09:41:10.9104629-05:00); HEAD `107d011`.

Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).

## Scenario 1 — idle, preview closed (PASS)

preview_enabled=false (profile field), no outputs, no input

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 0.21 / 0.44 / 0.42 | GPU Engine Max3D |
| 3D (all engines, app %) | 0.21 / 0.44 / 0.42 | GPU Engine Max |
| Card GPU % | 5 / 6 / 6 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 986 / 1003 / 996 | nvidia-smi memory.used |
| Process VRAM MB | 195.7 / 195.7 / 195.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 22.0 / 22.0 / 22.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 22 | pipe/frame split |
| CPU (machine %) | 0.1 / 0.2 / 0.2 | Get-Process delta |
| Working set MB | 337 / 337 / 337 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 975.2 / 1003.8 / 1003.8 | UI redraws line |
| UI redraws/s | 1.6 / 5.9 / 3.2 | UI redraws line |
| Compose passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).

## Scenario 2 — idle, preview open, static scene (PASS)

static colour source at base size; preview paints it

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 7.80 / 12.42 / 11.76 | GPU Engine Max3D |
| 3D (all engines, app %) | 7.80 / 12.42 / 11.76 | GPU Engine Max |
| Card GPU % | 14 / 14 / 14 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1755 / 1755 / 1755 | nvidia-smi memory.used |
| Process VRAM MB | 964.0 / 964.0 / 964.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.6 / 0.7 / 0.7 | Get-Process delta |
| Working set MB | 647 / 669 / 667 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| Frame ms (UI gap) | 1001.4 / 1003.7 / 1003.7 | UI redraws line |
| UI redraws/s | 1.1 / 1.6 / 1.6 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).

## Scenario 3 — idle, preview open, live display capture (PASS)

display capture monitor 0, no input

Samples: 30 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 13.33 / 15.49 / 15.34 | GPU Engine Max3D |
| 3D (all engines, app %) | 13.33 / 15.49 / 15.34 | GPU Engine Max |
| Card GPU % | 14 / 16 / 16 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1760 / 1767 / 1767 | nvidia-smi memory.used |
| Process VRAM MB | 964.0 / 964.0 / 964.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.7 / 0.9 / 0.9 | Get-Process delta |
| Working set MB | 650 / 650 / 650 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| Frame ms (UI gap) | 33.4 / 33.8 / 33.8 | UI redraws line |
| UI redraws/s | 29.0 / 30.0 / 30.0 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (30), Copy (30), Security (30), 3D (30), VR (30), VideoEncode (30), Security_1 (30), VideoDecode (30), OFA_0 (30).

## Scenario 4 — pointer sweep over live preview (PASS)

SetCursorPos as fast as the host allows inside the preview pane

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 1424x841, foreground: True, maximised: False.
Pointer sweep: 29,996 moves in 30.0 s = 1,000 Hz.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 13.54 / 15.49 / 15.13 | GPU Engine Max3D |
| 3D (all engines, app %) | 13.54 / 15.49 / 15.13 | GPU Engine Max |
| Card GPU % | 14 / 15 / 15 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1756 / 1756 / 1756 | nvidia-smi memory.used |
| Process VRAM MB | 964.0 / 964.0 / 964.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 106.0 / 106.0 / 106.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 43 | pipe/frame split |
| CPU (machine %) | 0.7 / 0.9 / 0.9 | Get-Process delta |
| Working set MB | 650 / 650 / 650 | Get-Process |
| Engine fps | 60.0 / 60.1 / 60.1 | app perf line |
| Frame ms (UI gap) | 33.5 / 33.7 / 33.7 | UI redraws line |
| UI redraws/s | 30.1 / 31.4 / 31.4 | UI redraws line |
| Compose passes/frame | 0.50 / 0.50 / 0.50 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).

## Scenario 5 — record only 1080p60 NVENC (PASS)

HEVC NVENC, record.output_size 1920x1080 at 60 fps

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 23.92 / 31.43 / 31.38 | GPU Engine Max3D |
| 3D (all engines, app %) | 23.92 / 31.43 / 31.38 | GPU Engine Max |
| Card GPU % | 24 / 25 / 24 | nvidia-smi utilization.gpu |
| Encoder % | 7 / 7 / 7 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1673 / 1673 / 1673 | nvidia-smi memory.used |
| Process VRAM MB | 917.7 / 917.7 / 917.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 196.0 / 196.0 / 196.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 55 | pipe/frame split |
| CPU (machine %) | 1.4 / 1.7 / 1.6 | Get-Process delta |
| Working set MB | 781 / 807 / 785 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.5 / 34.0 / 34.0 | UI redraws line |
| UI redraws/s | 30.7 / 36.4 / 36.4 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Sessions | 1 / 1 / 1 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).
Verification: record=active; record-stopped=ok.

## Scenario 7 — record + replay buffer (PASS)

F10 save exercised after the sampled window

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 23.88 / 33.57 / 31.79 | GPU Engine Max3D |
| 3D (all engines, app %) | 23.88 / 33.57 / 31.79 | GPU Engine Max |
| Card GPU % | 25 / 26 / 26 | nvidia-smi utilization.gpu |
| Encoder % | 14 / 14 / 14 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1743 / 1743 / 1743 | nvidia-smi memory.used |
| Process VRAM MB | 1061.4 / 1061.4 / 1061.4 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 196.0 / 196.0 / 196.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 55 | pipe/frame split |
| CPU (machine %) | 1.4 / 1.7 / 1.6 | Get-Process delta |
| Working set MB | 859 / 888 / 881 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.6 / 34.6 / 34.6 | UI redraws line |
| UI redraws/s | 31.3 / 42.8 / 42.8 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 2.00 / 2.00 / 2.00 | pipe/frame |
| Sessions | 2 / 2 / 2 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).
Verification: record=active; replay=active; save-replay=ok: C:\Users\Administrator\AppData\Local\Temp\ferrous-gpu-stress-record-B-095930\Replay 1796742148.mp4 (0 MB); replay-stopped=ok; record-stopped=ok.

## Scenario 8 — record + replay + stream (PASS)

stream to a local ffmpeg RTMP listener on 127.0.0.1:1935

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 23.78 / 30.75 / 30.27 | GPU Engine Max3D |
| 3D (all engines, app %) | 26.07 / 30.75 / 30.27 | GPU Engine Max |
| Card GPU % | 26 / 27 / 27 | nvidia-smi utilization.gpu |
| Encoder % | 23 / 23 / 23 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1816 / 1816 / 1816 | nvidia-smi memory.used |
| Process VRAM MB | 1240.7 / 1240.7 / 1240.7 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 196.0 / 196.0 / 196.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 55 | pipe/frame split |
| CPU (machine %) | 1.6 / 1.8 / 1.8 | Get-Process delta |
| Working set MB | 931 / 961 / 954 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.2 / 33.4 / 33.4 | UI redraws line |
| UI redraws/s | 30.5 / 45.7 / 30.0 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 3.00 / 3.00 / 3.00 | pipe/frame |
| Sessions | 3 / 3 / 3 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).
Verification: record=active; replay=active; stream=active; stream-stopped=ok; replay-stopped=ok; record-stopped=ok.

## Scenario 9 — filters + transition on a live source (PASS)

colour-correction on two live scenes, program cut every 4 s through the 300 ms fade

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 1424x841, foreground: True, maximised: False.
Transitions: 7 (7 ok).

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 16.61 / 27.55 / 26.61 | GPU Engine Max3D |
| 3D (all engines, app %) | 16.61 / 27.55 / 26.61 | GPU Engine Max |
| Card GPU % | 19 / 47 / 44 | nvidia-smi utilization.gpu |
| Encoder % | 0 / 0 / 0 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1876 / 2264 / 2008 | nvidia-smi memory.used |
| Process VRAM MB | 1303.6 / 1692.0 / 1436.0 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 165.7 / 169.0 / 169.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 0 / 0 / 45 | pipe/frame split |
| CPU (machine %) | 1.5 / 7.7 / 6.0 | Get-Process delta |
| Working set MB | 829 / 1908 / 1592 | Get-Process |
| Engine fps | 54.6 / 55.5 / 55.5 | app perf line |
| Frame ms (UI gap) | 44.4 / 98.0 / 98.0 | UI redraws line |
| UI redraws/s | 28.6 / 37.2 / 29.8 | UI redraws line |
| Compose passes/frame | 0.87 / 0.99 / 0.99 | pipe/frame |
| Read-backs/frame (bgra) | 0.24 / 0.32 / 0.32 (0.24 / 0.32 / 0.32) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Encode submits/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| Sessions | 0 / 0 / 0 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).

## Scenario 10 — maximised, record + replay + live preview + sweep (PASS)

worst interactive case at 1080p60 record

Samples: 29 (+1 warm-up discarded), pipe lines: 6, window: 2560x1369, foreground: True, maximised: True.
Pointer sweep: 29,995 moves in 30.0 s = 1,000 Hz.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 26.21 / 36.84 / 36.55 | GPU Engine Max3D |
| 3D (all engines, app %) | 26.21 / 36.84 / 36.55 | GPU Engine Max |
| Card GPU % | 25 / 27 / 27 | nvidia-smi utilization.gpu |
| Encoder % | 13 / 14 / 14 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 2054 / 2070 / 2070 | nvidia-smi memory.used |
| Process VRAM MB | 1524.1 / 1524.1 / 1524.1 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 263.0 / 263.0 / 263.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 59 | pipe/frame split |
| CPU (machine %) | 1.5 / 1.9 / 1.8 | Get-Process delta |
| Working set MB | 895 / 921 / 921 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.5 / 33.8 / 33.8 | UI redraws line |
| UI redraws/s | 30.1 / 30.4 / 30.4 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 2.00 / 2.00 / 2.00 | pipe/frame |
| Sessions | 2 / 2 / 2 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).
Verification: record=active; replay=active; replay-stopped=ok; record-stopped=ok.

## Scenario 11 — soak: scenario 10 (PASS)

10 min of scenario 10; memory/VRAM slope and session/ffmpeg leak check

Samples: 599 (+1 warm-up discarded), pipe lines: 119, window: 2560x1369, foreground: True, maximised: True.
Pointer sweep: 600,001 moves in 600.0 s = 1,000 Hz.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 26.15 / 38.01 / 36.48 | GPU Engine Max3D |
| 3D (all engines, app %) | 26.15 / 38.01 / 36.48 | GPU Engine Max |
| Card GPU % | 24 / 42 / 25 | nvidia-smi utilization.gpu |
| Encoder % | 14 / 17 / 15 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 2051 / 2098 / 2051 | nvidia-smi memory.used |
| Process VRAM MB | 1596.1 / 1596.1 / 1596.1 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 263.0 / 263.0 / 263.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 42 / 36 / 59 | pipe/frame split |
| CPU (machine %) | 1.5 / 3.2 / 1.8 | Get-Process delta |
| Working set MB | 912 / 951 / 936 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.4 / 34.5 / 34.0 | UI redraws line |
| UI redraws/s | 30.0 / 30.8 / 30.0 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 2.00 / 2.00 / 2.00 | pipe/frame |
| Sessions | 2 / 2 / 2 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (599), Copy (599), Security (599), 3D (599), VR (599), VideoEncode (599), Security_1 (599), VideoDecode (599), OFA_0 (599).
Verification: record=active; replay=active; replay-stopped=ok; record-stopped=ok.

## Scenario 6 — record only 4K60 NVENC (PASS)

HEVC NVENC, 3840x2160 canvas and output from a true 4K test-pattern source

Samples: 29 (+1 warm-up discarded), pipe lines: 5, window: 1424x841, foreground: True, maximised: False.

| metric | mean / max / p95 | source |
|---|---|---|
| 3D (app, busiest engine %) | 24.71 / 34.15 / 33.61 | GPU Engine Max3D |
| 3D (all engines, app %) | 29.16 / 34.15 / 33.61 | GPU Engine Max |
| Card GPU % | 25 / 26 / 26 | nvidia-smi utilization.gpu |
| Encoder % | 27 / 35 / 32 | nvidia-smi utilization.encoder |
| Decoder % | 0 / 0 / 0 | nvidia-smi utilization.decoder |
| GPU memory used MB | 1948 / 1967 / 1947 | nvidia-smi memory.used |
| Process VRAM MB | 1303.9 / 1303.9 / 1303.9 | GPU Process Memory dedicated |
| App VRAM (pipe) MB | 408.0 / 408.0 / 408.0 | pipe/frame vram |
|   encoder / nv12 / canvas MB (mean) | 95 / 142 / 108 | pipe/frame split |
| CPU (machine %) | 1.4 / 1.7 / 1.6 | Get-Process delta |
| Working set MB | 1102 / 1110 / 1103 | Get-Process |
| Engine fps | 60.0 / 60.0 / 60.0 | app perf line |
| Frame ms (UI gap) | 33.5 / 33.8 / 33.8 | UI redraws line |
| UI redraws/s | 30.4 / 33.1 / 33.1 | UI redraws line |
| Compose passes/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Read-backs/frame (bgra) | 0.00 / 0.00 / 0.00 (0.00 / 0.00 / 0.00) | pipe/frame |
| NV12 passes/frame | 0.00 / 0.00 / 0.00 | pipe/frame |
| VP blits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Encode submits/frame | 1.00 / 1.00 / 1.00 | pipe/frame |
| Sessions | 1 / 1 / 1 | pipe/frame |

App GPU engine instances seen: LegacyOverlay (29), Copy (29), Security (29), 3D (29), VR (29), VideoEncode (29), Security_1 (29), VideoDecode (29), OFA_0 (29).
Verification: record=active; record-stopped=ok.

## Soak check

10.0 min, 599 samples. Working set 918 → 932 MB (-2.041 MB/min). Process VRAM 1596.1 → 1596.1 MB (0 MB/min). Encoder sessions at the end: 2. ffmpeg.exe after stop: 0.

## Raw files

- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\gpu-stress.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\gpu-stress.json`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\run.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\samples-A.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\samples-B.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\samples-C.csv`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\app-A.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\app-B.log`
- `D:\Kelbo AI Dashboard Projects\FerrousStudio\docs\wip\perf\gpu-stress-20261208\raw\app-C.log`
