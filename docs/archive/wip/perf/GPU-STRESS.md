# GPU stress: 3D vs encoder vs decoder, memory and VRAM, per scenario

**Status:** measurement report. **Written:** 2026-12-08.
**Instrument:** [`tools/gpu-stress.ps1`](../../../../tools/gpu-stress.ps1) (new; nothing under `app/` or `crates/**` was changed for the 11-scenario run below — the follow-up section at the end adds the app's own UI-pass timestamps).
**Raw evidence:** `docs/wip/perf/gpu-stress-20261208/` (CSV, JSON, raw per-run samples, app logs, listener log).

This is the stress run the owner asked for: the shipping egui shell driven the way a user drives it (global hotkeys and obs-websocket scene changes), sampled every second, with the card's 3D, encoder and decoder engines separated and the app's own pipeline counters beside them. Every number below is a sample mean/max/p95 from the run; `UNMEASURED` is written where no sample exists.

> **How to read the 3D column.** The `3D %` figures are Windows' per-engine `GPU Engine(*)\Utilization
> Percentage`, which is a *scheduling* counter on D3D12 and reads several times higher than the card's
> actual utilisation - 41.66 % against 2.10 % whole-GPU for the same app, same second, with zero samples
> discarded. Treat those numbers as **relative** (this scenario vs that one, same instrument). The
> absolute cost of the app is the `gpu busy ms/s` line added afterwards and measured on the final build:
> **0.05 ms/s preview closed, 1.71 static preview, 3.12 live preview (0.31 %)**, split ui 1.38 /
> compose 1.55 / other 0.19. The encoder and decoder columns come from dedicated engines and are real.
>
> The run also happened on a desktop with four visible windows and none capturable, and in a remote
> session, so the capture scenarios describe compositing an almost empty desktop. Re-run with a game or
> a video on screen and at the machine for representative capture numbers.

## Environment

| | |
|---|---|
| Host | KELBOSGAMINGPC, Windows, NVIDIA RTX 4070 Ti SUPER 16 GB, driver 621.01 |
| App | `target\release\ferrous.exe`, 72,888,320 bytes, SHA-256 `B07FD3E473678B66D16A7D108FCDC03A8C0346B25639989C76D20A2A035DBCED`, built 2026-12-08 09:41, HEAD `107d011` |
| Profile | cloned from `%APPDATA%\Ferrous Studio\profiles\Default.json` into a temp `FERROUS_CONFIG_DIR`; changed fields listed below |
| Display | 2560x1440. Scenarios 1-9: forced 1440x880 outer / 1424x841 client. Scenarios 10-11: maximised, 2560x1369 client |
| Other GPU users | DWM, Edge WebView2 and the browser/terminal; whole-card numbers include them, the app 3D number does not |
| Run | 09:58:44-10:15:09 (16 min 25 s); 11/11 scenarios PASS |

### Profile fields changed in the clone

- `hotkeys`: F9 = toggle streaming, Ctrl+Alt+Shift+F12 = toggle recording, F11 = toggle replay, F10 = save replay. The shipping profile had no hotkeys, so no output could be driven without adding them.
- `remote.enabled=true`, `remote.port=4455`, `allow_network=false`: obs-websocket on loopback for scene changes.
- `ui.preview_enabled` (false only for scenario 1), `ui.preview_max_fps=30`, `ui.layout=null` (default layout: Preview surrounded by Scenes/Sources/Controls/Mixer), `ui.preflight=false`.
- `video.base` 2560x1440 (runs A/B) or 3840x2160 (run C), `video.output` 1920x1080, `video.fps=60`.
- `record.output_size` 1920x1080 (A/B) or 3840x2160 (C), `record.encoder=hevc_nvenc`, quality 22, p5, 2 s keyframes, B-frames 2: the profile's own encoder settings.
- `record.folder` and replay to a temp folder (kept). `stream.server=rtmp://127.0.0.1:1935/live/stress`, `stream.key=stress` (the shell refuses an RTMP stream with an empty key; the destination is a local listener).
- The eframe window-state file `%APPDATA%\Ferrous\data\app.ron` is not redirected by `FERROUS_CONFIG_DIR`; it was backed up and restored.

## Method

**One row per second**, written by a sampler job so the phase driver and the 1000 Hz pointer sweep never pause it:

- whole-GPU `nvidia-smi`: `utilization.gpu`, `utilization.memory`, `utilization.encoder`, `utilization.decoder`, `memory.used`, `memory.total`.
- `nvidia-smi --query-compute-apps=pid,used_memory` (requested; Windows reports `[N/A]` for D3D apps). The validated `GPU Process Memory(*)\Dedicated Usage` counter supplies the real per-process dedicated VRAM.
- the app's `GPU Engine(*)\Utilization Percentage` instances through [`tools/lib/gpu.ps1`](../../../../tools/lib/gpu.ps1), with its validation (provider rejection, short delta window, out-of-range values are discarded and counted). **3D is the busiest 3D instance** (`Max3D`), as `gpu-probe.ps1` reads it.
- process CPU (machine %, from `TotalProcessorTime`) and working set; at the end of a phase the app's `perf:`/`pipe/frame:` lines (one per 5 s with `FERROUS_PERF_LOG=1` and `FERROUS_GPU_STATS=1`) and its `UI redraws:` line, merged onto each sample by timestamp.

**Phases** start after every required output reports active and a 2 s settle; the first second of each phase is discarded. The next phase does not start until the previous outputs read inactive **and** the app's `ffmpeg.exe` children have exited: the engine flips its flags before FFmpeg has written the trailer, and without that wait scenario 8 measured scenario 7's still-running sessions.

**Pointer sweep** is `SetCursorPos` paced at 1 ms (`timeBeginPeriod(1)`), measured at 1,000 Hz over the preview rectangle. **Scene changes** for scenario 9 alternate two live scenes every 4 s over obs-websocket; the collection's 300 ms fade runs on each switch. **Stream destination** is exactly `rtmp://127.0.0.1:1935/live/stress`, received by `ffmpeg -listen 1 ... -f null -`; the receiver log proves the stream (2008 frames, 1920x1080 60 fps).

**A scenario that cannot be driven is BLOCKED with the reason**, never substituted. A phase with too few samples or no app-log window is UNMEASURED.

## Summary (mean per phase; 3D is mean/max)

| # | scenario | 3D % | card % | encoder % | decoder % | GPU mem MB | process VRAM MB | app VRAM MB (enc/nv12/canvas) | CPU % | fps | frame gap ms | sessions |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | idle, preview closed | 0.2 / 0.4 | 5 | 0 | 0 | 986 | 196 | 22 (0/0/22) | 0.05 | 60.0 | 975.2 | 0 |
| 2 | idle, preview open, static scene | 7.8 / 12.4 | 14 | 0 | 0 | 1755 | 964 | 106 (0/0/43) | 0.57 | 60.0 | 1001.4 | 0 |
| 3 | idle, preview open, live display capture | 13.3 / 15.5 | 14 | 0 | 0 | 1760 | 964 | 106 (0/0/43) | 0.71 | 60.0 | 33.4 | 0 |
| 4 | pointer sweep over live preview | 13.5 / 15.5 | 14 | 0 | 0 | 1756 | 964 | 106 (0/0/43) | 0.71 | 60.0 | 33.5 | 0 |
| 5 | record only 1080p60 NVENC | 23.9 / 31.4 | 24 | 7 | 0 | 1673 | 918 | 196 (42/36/55) | 1.36 | 60.0 | 33.5 | 1 |
| 6 | record only 4K60 NVENC | 24.7 / 34.1 | 25 | 27 | 0 | 1948 | 1304 | 408 (95/142/108) | 1.37 | 60.0 | 33.5 | 1 |
| 7 | record + replay buffer | 23.9 / 33.6 | 25 | 14 | 0 | 1743 | 1061 | 196 (42/36/55) | 1.41 | 60.0 | 33.6 | 2 |
| 8 | record + replay + stream | 23.8 / 30.8 | 26 | 23 | 0 | 1816 | 1241 | 196 (42/36/55) | 1.58 | 60.0 | 33.2 | 3 |
| 9 | filters + transition on a live source | 16.6 / 27.6 | 19 | 0 | 0 | 1876 | 1304 | 166 (0/0/45) | 1.53 | 54.6 | 44.4 | 0 |
| 10 | maximised, record + replay + live preview + sweep | 26.2 / 36.8 | 25 | 13 | 0 | 2054 | 1524 | 263 (42/36/59) | 1.51 | 60.0 | 33.5 | 2 |
| 11 | soak: scenario 10 | 26.1 / 38.0 | 24 | 14 | 0 | 2051 | 1596 | 263 (42/36/59) | 1.47 | 60.0 | 33.4 | 2 |

`frame gap` is the UI frame gap the app logs, not the cost of a frame: 975-1001 ms means the window is not repainting (idle/static), 33.4 ms means 30 redraws/s. `app VRAM` is the engine's own counter; it excludes the egui/wgpu swapchain and is smaller than the OS process counter.

The validated per-engine counter discarded **0** samples in every phase: 1,440 engine reads per 30 s phase and 28,800 in the 10-minute soak, all accepted. The 3D column is not built from counter churn.

## Per-scenario detail

### Scenario 1: idle, preview closed

Status **PASS**; 29 samples (+1 warm-up discarded), 5 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 0.2 | 0.4 | 0.4 |
| Card GPU % | 5 | 6 | 6 |
| Encoder % | 0 | 0 | 0 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 986 | 1003 | 996 |
| Process VRAM MB | 196 | 196 | 196 |
| App VRAM split MB (enc/nv12/canvas) | 0/0/22 | 0/0/22 | 0/0/22 |
| CPU (machine %) | 0.05 | 0.20 | 0.20 |
| Working set MB | 337 | 337 | 337 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 975.2 | 1003.8 | 1003.8 |
| UI redraws/s | 1.6 | 5.9 | 3.2 |
| Sessions | 0 | 0 | 0 |
| Compose passes / read-backs / NV12 / VP / encode submits | 0.0 / 0.0 / 0.0 / 0.0 / 0.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

The app is genuinely idle: the main canvas is never rendered (0%), compose is 0.00/frame and the window redraws 1.6 times a second. The 0.2% 3D is the shell's idle tick; the card's 5% is the desktop, not Ferrous. 196 MB process VRAM is the empty shell (22 MB app canvas).

### Scenario 2: idle, preview open, static scene

Status **PASS**; 29 samples (+1 warm-up discarded), 5 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 7.8 | 12.4 | 11.8 |
| Card GPU % | 14 | 14 | 14 |
| Encoder % | 0 | 0 | 0 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1755 | 1755 | 1755 |
| Process VRAM MB | 964 | 964 | 964 |
| App VRAM split MB (enc/nv12/canvas) | 0/0/43 | 0/0/43 | 0/0/43 |
| CPU (machine %) | 0.57 | 0.70 | 0.70 |
| Working set MB | 647 | 669 | 667 |
| Engine fps | 60.0 | 60.1 | 60.1 |
| UI frame gap ms | 1001.4 | 1003.7 | 1003.7 |
| UI redraws/s | 1.1 | 1.6 | 1.6 |
| Sessions | 0 | 0 | 0 |
| Compose passes / read-backs / NV12 / VP / encode submits | 0.5 / 0.0 / 0.0 / 0.0 / 0.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

Opening the preview is the expensive step, not the static image: 3D rises 0.2 -> 7.8% and process VRAM 196 -> 964 MB (+768 MB), while the window still redraws only 1.1/s because nothing moves. The engine composes 0.50 passes/frame at a 832x468 preview target. No encoder.

### Scenario 3: idle, preview open, live display capture

Status **PASS**; 30 samples (+1 warm-up discarded), 5 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 13.3 | 15.5 | 15.3 |
| Card GPU % | 14 | 16 | 16 |
| Encoder % | 0 | 0 | 0 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1760 | 1767 | 1767 |
| Process VRAM MB | 964 | 964 | 964 |
| App VRAM split MB (enc/nv12/canvas) | 0/0/43 | 0/0/43 | 0/0/43 |
| CPU (machine %) | 0.71 | 0.90 | 0.90 |
| Working set MB | 650 | 650 | 650 |
| Engine fps | 60.0 | 60.1 | 60.1 |
| UI frame gap ms | 33.4 | 33.8 | 33.8 |
| UI redraws/s | 29.0 | 30.0 | 30.0 |
| Sessions | 0 | 0 | 0 |
| Compose passes / read-backs / NV12 / VP / encode submits | 0.5 / 0.0 / 0.0 / 0.0 / 0.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

A live WGC display capture adds 5.5 pp over the static scene (7.8 -> 13.3%) and makes the window redraw 29/s (33.4 ms gap). Process VRAM stays at 964 MB: the preview path, not the capture, is what allocated the 770 MB. Encoder 0%.

### Scenario 4: pointer sweep over live preview

Status **PASS**; 29 samples (+1 warm-up discarded), 6 pipe lines, window 1424x841, foreground True, maximised False.
Pointer sweep: 29,996 moves in 30.0 s = 1,000 Hz.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 13.5 | 15.5 | 15.1 |
| Card GPU % | 14 | 15 | 15 |
| Encoder % | 0 | 0 | 0 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1756 | 1756 | 1756 |
| Process VRAM MB | 964 | 964 | 964 |
| App VRAM split MB (enc/nv12/canvas) | 0/0/43 | 0/0/43 | 0/0/43 |
| CPU (machine %) | 0.71 | 0.90 | 0.90 |
| Working set MB | 650 | 650 | 650 |
| Engine fps | 60.0 | 60.1 | 60.1 |
| UI frame gap ms | 33.5 | 33.7 | 33.7 |
| UI redraws/s | 30.1 | 31.4 | 31.4 |
| Sessions | 0 | 0 | 0 |
| Compose passes / read-backs / NV12 / VP / encode submits | 0.5 / 0.0 / 0.0 / 0.0 / 0.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

The 1,000 Hz sweep (29,996 moves in 30 s) adds 0.2 pp 3D and 0.00 pp CPU over scenario 3: the preview is the cost, the input rate is not. 30.1 redraws/s, 33.5 ms gap.

### Scenario 5: record only 1080p60 NVENC

Status **PASS**; 29 samples (+1 warm-up discarded), 6 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 23.9 | 31.4 | 31.4 |
| Card GPU % | 24 | 25 | 24 |
| Encoder % | 7 | 7 | 7 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1673 | 1673 | 1673 |
| Process VRAM MB | 918 | 918 | 918 |
| App VRAM split MB (enc/nv12/canvas) | 42/36/55 | 42/36/55 | 42/36/55 |
| CPU (machine %) | 1.36 | 1.70 | 1.60 |
| Working set MB | 781 | 807 | 785 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.5 | 34.0 | 34.0 |
| UI redraws/s | 30.7 | 36.4 | 36.4 |
| Sessions | 1 | 1 | 1 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 1.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

Recording composes the full 2560x1440 canvas at 100% of frames because the preview is open (output-res 1080p compose is not taken), then adds one slot copy, one VP blit and one NVENC submit. 3D 13.3 -> 23.9% (+10.6 pp), encoder 0 -> 7%, one session. App pipe VRAM 196 MB, process 918 MB, 30.7 redraws/s.

### Scenario 6: record only 4K60 NVENC

Status **PASS**; 29 samples (+1 warm-up discarded), 5 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 24.7 | 34.1 | 33.6 |
| Card GPU % | 25 | 26 | 26 |
| Encoder % | 27 | 35 | 32 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1948 | 1967 | 1947 |
| Process VRAM MB | 1304 | 1304 | 1304 |
| App VRAM split MB (enc/nv12/canvas) | 95/142/108 | 95/142/108 | 95/142/108 |
| CPU (machine %) | 1.37 | 1.70 | 1.60 |
| Working set MB | 1102 | 1110 | 1103 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.5 | 33.8 | 33.8 |
| UI redraws/s | 30.4 | 33.1 | 33.1 |
| Sessions | 1 | 1 | 1 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 1.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

4K60 works: 3840x2160 compose at 100%, one HEVC session, encoder 27% (max 35) against 7% at 1080p, while 3D stays at 24.7%. App VRAM 408 MB (encoder 95 / NV12 142 / canvas 108), process 1304 MB (+386 MB). The source is an animated 4K test pattern because this display is 2560x1440: a true 4K encode, not a real 4K capture.

### Scenario 7: record + replay buffer

Status **PASS**; 29 samples (+1 warm-up discarded), 6 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 23.9 | 33.6 | 31.8 |
| Card GPU % | 25 | 26 | 26 |
| Encoder % | 14 | 14 | 14 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1743 | 1743 | 1743 |
| Process VRAM MB | 1061 | 1061 | 1061 |
| App VRAM split MB (enc/nv12/canvas) | 42/36/55 | 42/36/55 | 42/36/55 |
| CPU (machine %) | 1.41 | 1.70 | 1.60 |
| Working set MB | 859 | 888 | 881 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.6 | 34.6 | 34.6 |
| UI redraws/s | 31.3 | 42.8 | 42.8 |
| Sessions | 2 | 2 | 2 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 2.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

Replay is grouped with record: two sessions on one shared NV12 ring (slot copies stay 1/frame, not 2), so 3D does not move (23.9%) while encoder doubles 7 -> 14% (+6.6 pp) and process VRAM rises +144 MB. F10 saved a 0.4 MB clip after the sampled window.

### Scenario 8: record + replay + stream

Status **PASS**; 29 samples (+1 warm-up discarded), 5 pipe lines, window 1424x841, foreground True, maximised False.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 23.8 | 30.8 | 30.3 |
| Card GPU % | 26 | 27 | 27 |
| Encoder % | 23 | 23 | 23 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1816 | 1816 | 1816 |
| Process VRAM MB | 1241 | 1241 | 1241 |
| App VRAM split MB (enc/nv12/canvas) | 42/36/55 | 42/36/55 | 42/36/55 |
| CPU (machine %) | 1.58 | 1.80 | 1.80 |
| Working set MB | 931 | 961 | 954 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.2 | 33.4 | 33.4 |
| UI redraws/s | 30.5 | 45.7 | 30.0 |
| Sessions | 3 | 3 | 3 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 3.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

The stream is a third, h264 session: encoder 14 -> 23% (+9.5 pp), process VRAM +179 MB, 3D flat at 23.8%. The local RTMP receiver logged 2008 frames at 1920x1080 60 fps; no public service was contacted. Three sessions is the only scenario with three.

### Scenario 9: filters + transition on a live source

Status **PASS**; 29 samples (+1 warm-up discarded), 6 pipe lines, window 1424x841, foreground True, maximised False.
Transitions: 7 (all ok: True).

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 16.6 | 27.6 | 26.6 |
| Card GPU % | 19 | 47 | 44 |
| Encoder % | 0 | 0 | 0 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 1876 | 2264 | 2008 |
| Process VRAM MB | 1304 | 1692 | 1436 |
| App VRAM split MB (enc/nv12/canvas) | 0/0/45 | 0/0/54 | 0/0/54 |
| CPU (machine %) | 1.53 | 7.70 | 6.00 |
| Working set MB | 829 | 1908 | 1592 |
| Engine fps | 54.6 | 55.5 | 55.5 |
| UI frame gap ms | 44.4 | 98.0 | 98.0 |
| UI redraws/s | 28.6 | 37.2 | 29.8 |
| Sessions | 0 | 0 | 0 |
| Compose passes / read-backs / NV12 / VP / encode submits | 0.9 / 0.2 / 0.0 / 0.0 / 0.0 | | |
| Filter passes/frame | 0.8 | 0.9 | 0.9 |

Filters plus seven 300 ms fades: mean 3D 16.6%, but max 27.6% and card max 47%, a 98 ms frame gap, CPU max 7.7%, working set max 1.9 GB and process VRAM max 1.69 GB. The two live captures held across each cut are the spike. Filter passes 0.8/frame; no encoder.

### Scenario 10: maximised, record + replay + live preview + sweep

Status **PASS**; 29 samples (+1 warm-up discarded), 6 pipe lines, window 2560x1369, foreground True, maximised True.
Pointer sweep: 29,995 moves in 30.0 s = 1,000 Hz.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 26.2 | 36.8 | 36.5 |
| Card GPU % | 25 | 27 | 27 |
| Encoder % | 13 | 14 | 14 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 2054 | 2070 | 2070 |
| Process VRAM MB | 1524 | 1524 | 1524 |
| App VRAM split MB (enc/nv12/canvas) | 42/36/59 | 42/36/59 | 42/36/59 |
| CPU (machine %) | 1.51 | 1.90 | 1.80 |
| Working set MB | 895 | 921 | 921 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.5 | 33.8 | 33.8 |
| UI redraws/s | 30.1 | 30.4 | 30.4 |
| Sessions | 2 | 2 | 2 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 2.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

Maximised with record + replay + sweep: 3D 26.2% against 23.9% for the same two outputs in a 1424x841 window (+2.3 pp), encoder 13% (two sessions, not three), process VRAM 1524 MB (+463 MB over scenario 7). The larger window and preview cost 3D and VRAM, not encoder.

### Scenario 11: soak: scenario 10

Status **PASS**; 599 samples (+1 warm-up discarded), 119 pipe lines, window 2560x1369, foreground True, maximised True.
Pointer sweep: 600,001 moves in 600.0 s = 1,000 Hz.

| metric | mean | max | p95 |
|---|---|---|---|
| 3D (app, busiest 3D engine %) | 26.1 | 38.0 | 36.5 |
| Card GPU % | 24 | 42 | 25 |
| Encoder % | 14 | 17 | 15 |
| Decoder % | 0 | 0 | 0 |
| GPU memory used MB | 2051 | 2098 | 2051 |
| Process VRAM MB | 1596 | 1596 | 1596 |
| App VRAM split MB (enc/nv12/canvas) | 42/36/59 | 42/36/59 | 42/36/59 |
| CPU (machine %) | 1.47 | 3.20 | 1.80 |
| Working set MB | 912 | 951 | 936 |
| Engine fps | 60.0 | 60.0 | 60.0 |
| UI frame gap ms | 33.4 | 34.5 | 34.0 |
| UI redraws/s | 30.0 | 30.8 | 30.0 |
| Sessions | 2 | 2 | 2 |
| Compose passes / read-backs / NV12 / VP / encode submits | 1.0 / 0.0 / 0.0 / 1.0 / 2.0 | | |
| Filter passes/frame | 0.0 | 0.0 | 0.0 |

Ten minutes of scenario 10: 599 samples, 60 fps, 3D 26.1%, encoder 14%, sessions 2 throughout. Working set 917.9 -> 932 MB (range 901-951; least-squares slope -2.04 MB/min, a hump not growth), process VRAM flat at 1596.1 MB, app VRAM flat at 263 MB, 0 orphaned ffmpeg. The brief's 'three sessions' is not this scenario: 10/11 run record + replay, which group to two; scenario 8 is the three-session case.

## Encoder and decoder, called out

The encoder engine is the part that scales with outputs; 3D does not:

| state | sessions | encoder mean/max | 3D mean/max | process VRAM | app NV12 VRAM |
|---|---|---|---|---|---|
| record only 1080p60 NVENC | 1 | 7/7 % | 23.9/31.4 % | 918 MB | 36 MB |
| record + replay buffer | 2 | 14/14 % | 23.9/33.6 % | 1061 MB | 36 MB |
| record + replay + stream | 3 | 23/23 % | 23.8/30.8 % | 1241 MB | 36 MB |
| record only 4K60 NVENC | 1 | 27/35 % | 24.7/34.1 % | 1304 MB | 142 MB |

- **1080p60 HEVC record: 7%** encoder; **+replay: 14%**; **+stream: 23%**; **4K60 HEVC: 27%** (max 35). The three-session case is scenario 8. Record + replay group to two sessions on one conversion ring, which is why 3D stays flat at 23.9% while the encoder engine doubles.
- The record step adds **+10.6 pp 3D** over idle live preview (13.3 -> 23.9), the same order as the 10-12% NVENC hand-off attributed in [`ATTRIBUTION.md`](../gpu/ATTRIBUTION.md). The rest of the 3D is preview + capture + a 60 fps compose, not NVENC.
- The app is the only NVENC user during the run (the guard refuses when another encoder or bench holds the card), so the whole-card encoder figure is attributable. It is an integer, card-wide engine utilisation, not a per-session percentage.
- The 1080p record scene is a static desktop: its file is 0.4 MB per 30 s (~110 kbit/s), so 7% is the cost of 60 fps x one session on an easy picture, not a worst-case content load. The 4K test pattern is animated (4.2 MB / 33 s, ~1 Mbit/s) and is the dynamic encoder row.
- **Decoder is 0% in all 11 scenarios.** No scenario contains a media/video source, so no hardware decoder was engaged. The counter is a measured 0, but the decoder leg is effectively **UNMEASURED**: a media-file (or video capture-card) scenario is the missing test. The app's playback path should be added to this instrument before a decoder claim is made.

## Memory and VRAM

- **Opening the preview costs ~770 MB of VRAM**: process dedicated 196 -> 964 MB and whole-card 986 -> 1755 MB between scenario 1 and scenario 2, while the engine's own counter only rises 22 -> 106 MB. The remainder is the shell/swapchain and the preview/compositor resources outside `pipe/frame`. This is the largest single memory step in the run.
- **Record + replay + stream grows process VRAM in steps**: 918 MB (record) -> 1061 MB (+replay) -> 1241 MB (+stream) -> 1524 MB (maximised, +replay) -> 1596 MB (soak). The engine's `vram` counter stays at 196 MB for all three 1080p outputs because it counts the shared canvas/ring, not each session's private pool. The OS counter is the total to budget.
- **4K**: 1304 MB process, 408 MB app (encoder 95 / NV12 142 / canvas 108). The app-counter increase over 1080p is mostly the NV12 ring (+106 MB) and the canvas (+53 MB); the process counter rises +386 MB.
- **Filters + transitions spike both readings**: working set reaches 1908 MB (mean 829 MB), process VRAM 1692 MB (mean 1304 MB) at the cuts, with two live captures held across the fade. Steady state is ~650 MB / 1.0-1.3 GB.
- The 10-minute soak is flat: process VRAM 1596.1 MB for all 599 samples, app VRAM 263 MB for all 599, working set 901-951 MB (start 917.9, end 932). No upward slope.

## Soak (10 minutes of scenario 10)

- **9.97 min, 599 samples, 60 fps, 3D 26.1% mean, encoder 14% mean, sessions 2 throughout** (last pipe line at 12/8/2026 10:14:17 AM).
- Working set: start 917.9 MB, end 932 MB, range 901-951 MB, least-squares slope -2.041 MB/min. The slope is negative because the series humps early and settles; there is no monotonic growth.
- Process VRAM: 1596.1 MB start, 1596.1 MB end, slope 0 MB/min (the counter read the same 1596.1 MB for every sample). App VRAM 263 MB for every sample.
- Encoder sessions still **2**, not 3: scenario 10/11 is record + replay, which the encoder fabric groups (one shared conversion ring, two sessions). To soak three sessions, soak scenario 8.
- Leaked `ffmpeg.exe` after stop: **0** (the app's children were reaped; an earlier pilot left one replay muxer, which is why the instrument measures and clears them).
- The 10-minute recording is 7.8 MB (static desktop); it proves the sessions ran but is not a bitrate stress.

## What would make this better (measured cost of each)

| change | measured cost today | evidence / caveat |
|---|---|---|
| Close the preview when it is not being watched | **+7.6 pp 3D and +768 MB process VRAM** for the preview alone (scenario 1 vs 2); the live capture on top of it adds +5.5 pp (2 vs 3). The preview is 832x468 at 30 fps, so its per-frame compose is small but its allocation is not | clean 1 -> 2 -> 3 deltas. A preview-off record probe was attempted; it is not used (see Limitations) |
| Do not run a third encoder session for the stream | **+9.5 pp encoder and +179 MB process VRAM** from replay to stream (2 -> 3 sessions); record+replay already costs +6.6 pp and +144 MB | scenarios 7 vs 8. The stream is h264 and the record hevc, so today they cannot share a bitstream; this prices the platform requirement. Same-codec/size outputs already group (record+replay) |
| Keep 4K as an explicit choice | **+20.5 pp encoder and +386 MB process VRAM** vs the 1080p row (but the 4K source is an animated test pattern, so this is not a pure resolution A/B and 27% is not a ceiling for detailed content) | scenarios 5 vs 6. 4K60 HEVC works on this card (27%, max 35) |
| Cheapen scene transitions | **+3.3 pp mean 3D, 47% card-GPU max, 98 ms frame gap, +340 MB mean VRAM, 1.9 GB working-set max** for seven 300 ms fades in 30 s | scenario 9. The existing transitions design measured 3 vs 2 compose passes and 1 vs 2-3 read-backs; a cut or a cheaper mix removes the spike |
| Turn NVENC look-ahead off only for VRAM | **0.0 pp 3D and 0.0 pp encoder** at 1080p60; the app's NV12 ring fell 36 -> 12 MB (pipe) | A/B `gpu-stress-20261208-ab-lookahead`; the process-VRAM comparison is not like-for-like (fresh run) so do not quote it as a saving |
| Do not raise the preview to 60 fps | **+0.5 pp 3D**, UI 30.4 vs 30.1 redraws/s and compose still 0.50/frame | A/B `gpu-stress-20261208-preview60`; requesting 60 did not produce 60 in this window, so 30 remains the right default |
| Leave the 1,000 Hz pointer path alone | **+0.2 pp 3D and 0.00 pp CPU** over the idle live preview | scenario 3 vs 4, 29,996 moves at 1,000 Hz. The pointer path is not a cost |
| Add a decoder scenario before optimizing decode | **UNMEASURED** | decoder is 0 in every scenario because no media source exists; add a media-file source to this instrument |
| Measure a real 4K capture (not a test pattern) | **UNMEASURED** | scenario 6 proves the 4K encoder; the 4K capture/compose path from a live 4K source is not measured on this 1440p display |

## Limitations and blocked probes

- **The captured desktop is nearly static.** 1080p recordings are ~0.4 MB / 30 s and the 10-minute soak is 7.8 MB. Encoder utilisation is therefore a session/frame-rate floor, not a worst-case content stress. A game or video source would raise it; the 4K test pattern is the only dynamic encoder row.
- **The 3D column is a scheduling counter**, not a card percentage. It is the right instrument for comparing scenarios of the same app and it tracks the card closely here (23.9 vs 24 during record), but do not add it to the encoder/decoder percentages.
- **Process VRAM is stateful across the sequential run.** Scenario 2/3/4 read 964 MB because the preview allocated it; scenario 5 reads 918 MB; a fresh single-scenario run reads lower. The app's pipe counter is per-pipeline and under-reports the shell/swapchain/session pools.
- **Settings 10/11 have two encoder sessions, not three.** The brief expected three; scenario 10 is record + replay, which the fabric groups. Scenario 8 is the three-session case.
- **Two A/B probes ended in device loss while an unrelated Rust build (LARP) was compiling** on the same machine: `gpu-stress-20261208-ab-vpblit` (12 clean samples: 3D 21.3%, encoder 7%, then `device serial 0 ... lost` and app shutdown at 15 s) and `gpu-stress-20261208-record-previewoff` (11 clean samples: 3D 22.2%, encoder 7.1%, canvas 22 MB, then the same loss at 15 s). Both are marked FAIL and are **not** used for conclusions. The main 11-scenario run had no build lane and no device loss across 16 minutes.
- **A/B evidence is kept separately**: `gpu-stress-20261208-ab-lookahead` (PASS), `gpu-stress-20261208-preview60` (PASS), the two failed probes above.
- Single machine, single driver, one run per scenario (30 s each, 599 samples for the soak). Run-to-run variance is visible in the 3D max column (31-38% during record); the means are stable enough for the comparisons above.

## Raw files

- `docs/wip/perf/gpu-stress-20261208/gpu-stress.csv` (one row per second, all columns)
- `docs/wip/perf/gpu-stress-20261208/gpu-stress.json` (metadata, per-scenario stats, soak slopes)
- `docs/archive/wip/perf/gpu-stress-20261208/gpu-stress.md` (instrument-generated mean/max/p95 table per scenario)
- `docs/wip/perf/gpu-stress-20261208/run.log`
- `docs/wip/perf/gpu-stress-20261208/raw/samples-A.csv`, `samples-B.csv`, `samples-C.csv`
- `docs/wip/perf/gpu-stress-20261208/raw/app-A.log`, `app-B.log`, `app-C.log`, `rtmp-listener.log`
- `docs/wip/perf/gpu-stress-20261208/config-A|B|C/` (the cloned profiles and collections actually used)
- Kept recordings (temp, measured and then left in place): `%TEMP%\ferrous-gpu-stress-record-A|B|C-*`; run B totals 9.9 MB (including the 7.8 MB soak file), run C 4.0 MB (4K, 33.5 s).
- A/B: `docs/wip/perf/gpu-stress-20261208-ab-lookahead/`, `...-preview60/`, `...-ab-vpblit/`, `...-record-previewoff/`

## Reproduce

```powershell
# the full 11-scenario run (16 min)
pwsh -File tools/gpu-stress.ps1 -StopExisting -Seconds 30 -SoakMinutes 10 -KeepRecordings

# one scenario, same driver/clock
pwsh -File tools/gpu-stress.ps1 -StopExisting -Scenarios 5 -Seconds 30 -SoakMinutes 0

# the two A/B probes that are safe to repeat
$env:FERROUS_NVENC_LOOKAHEAD = "0"
pwsh -File tools/gpu-stress.ps1 -StopExisting -Scenarios 5 -Seconds 30 -SoakMinutes 0 -OutDir docs\wip\perf\gpu-stress-ab-lookahead
Remove-Item Env:FERROUS_NVENC_LOOKAHEAD
pwsh -File tools/gpu-stress.ps1 -StopExisting -Scenarios 4 -Seconds 30 -SoakMinutes 0 -PreviewFps 60 -OutDir docs\wip\perf\gpu-stress-preview60
```

## Follow-up: the app's own GPU cost, `gpu busy`, beside the OS counters

**Added 2026-12-08 after the 11-scenario run.** The run above quotes the OS per-process counters.
This follow-up settles the discrepancy with the app's *own* timestamps, and adds the one GPU pass
the compositor never timed: the egui UI pass.

### What changed (instrumentation only)

The engine's perf line (`FERROUS_PERF_LOG=1`, also emitted when the Stats dock has collection on)
now carries one GPU-cost line built from timestamp deltas over the same 5 s interval:

```
| gpu busy 3.07 ms/s (ui 1.37, compose 1.51, encode 0.00, other 0.19), ts pairs 451 (ui 150)
```

| term | what it is | how it is measured |
|---|---|---|
| `ui` | the shell's egui render pass (all panels, docks, overlays, the preview quad) | two timestamps around the pass on the window device: the start written on egui's own command encoder in a paint callback's `prepare`, the end inside the pass from `paint` on the last layer (`app/src/gpu_probe.rs`). No fork of eframe or egui-wgpu |
| `compose` | the main and vertical canvas render passes | the existing per-pass pairs (`main canvas` + `vertical canvas` from `GPU per pass:`) |
| `encode` | the BGRA→NV12 conversion passes that feed FFmpeg/encoders/Link | the existing NV12 pass pairs; it is the conversion, not the NVENC session |
| `other` | the rest of the compositor's submission: copies, restore passes, blits, the encoder feed | a new pair written on the encoder before the first command and after the last (`TIMESTAMP_QUERY_INSIDE_ENCODERS`, asked for only when the adapter advertises it). When it is absent, `other` is 0 and `busy` is the sum of the timed passes |
| `ts pairs (ui)` | timestamp pairs read in the interval, and how many were the UI probe's | a pair is read only when its mapping completed; a number below the frame count is a dropped read (an instrument fault, not GPU work) |

`busy = ui + compose-total` when the submission total exists (the total already contains `compose`
and `encode`; `other` is the remainder). Everything is gated on a stats consumer
(`set_gpu_timestamps`, i.e. `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` or an open Stats/Performance
dock): with collection off no timestamp is written, resolved or read (pinned by
`timestamp_collection_is_off_by_default_and_counts_nothing`), so an idle app still does no query
work.

`tools/gpu-stress.ps1` now parses this line into its samples (`gpu_busy_ms_s`, `ui_ms_s`,
`compose_gpu_ms_s`, `encode_gpu_ms_s`, `other_gpu_ms_s`, `ts_pairs`, `ui_ts_pairs`), so the CSV,
JSON and per-phase markdown carry it.

### Method

```powershell
pwsh -File tools/gpu-stress.ps1 -Scenarios 1,2 -Seconds 30 -SoakMinutes 0 `
  -OutDir docs\wip\perf\gpu-stress-20261208-gpubusy-f
pwsh -File tools/gpu-stress.ps1 -Scenarios 3 -Seconds 30 -SoakMinutes 0 `
  -OutDir docs\wip\perf\gpu-stress-20261208-gpubusy-e
```

`target\release\ferrous.exe`, built 11:47:59 from this tree, same cloned profile and geometry as run A
above. Both phases have 29 samples and 5 perf lines, first second discarded. Scenario 3 gets its own
app run because a build lane was starving the 1 Hz sampler on the combined pass; the two evidence
dirs are named here. Evidence: `...-gpubusy-f/` (`raw/app-A.log`, `raw/app-B.log`) and
`...-gpubusy-e/` (`raw/app-B.log`).

Four earlier passes are **not used**: `...-gpubusy` ran while the release build held every core and
delivered one sample per phase; `...-gpubusy-c` had 7 samples in scenario 3; `...-gpubusy-d` lost the
sampler and the app at the scenario 3 boundary; `...-gpubusy-b` is a complete earlier pass on the
build before the submission marker was moved ahead of the probe's own resolve commands. Its app
numbers agree with the final runs to within 0.05 ms/s (0.04/1.72/3.07 against 0.05/1.71/3.12) and its
OS columns agree within run-to-run noise (7.98/12.36 % against 8.05/13.51 %), which is the
stability check for the table below.

### Result: app-reported cost per phase

All app columns are the mean of the five 5 s perf lines in the phase; `ui pairs` / `ts pairs` are
counts **per 5 s interval** (so `ui pairs / 5` is the UI frame rate the probe measured). OS columns
are the per-second samples of the same phases.

| # | scenario | `gpu busy` ms/s | ui | compose | encode | other | = % of 1 s | ui pairs | ts pairs | OS 3D mean/max % | card % |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | idle, preview closed | **0.05** | 0.05 | 0.00 | 0.00 | 0.00 | 0.005 | 5.6 | 5.6 | 0.14 / 0.43 | 9.72 |
| 2 | idle, preview open, static scene | **1.71** | 0.05 | 1.48 | 0.00 | 0.18 | 0.17 | 5.2 | 306.0 | 8.05 / 14.05 | 13.24 |
| 3 | idle, preview open, live display capture | **3.12** | 1.38 | 1.55 | 0.00 | 0.19 | 0.31 | 150.4 | 451.2 | 13.51 / 15.42 | 14.31 |

The card column is the whole GPU (desktop/DWM and other users included); its 9.72 % in scenario 1
against 0.14 % for the app is the clearest sign that the card is not measuring the app.

### Hand cross-check (preview closed vs live)

- **Preview closed:** `busy` is 0.05 ms/s, and it is *all* UI; compose and conversion never run
  (the `GPU per pass:` field reads `not measured`, compose passes 0.00/frame). Near zero, as it
  should be; the window redraws ~1/s and the probe reads one UI pair per redraw.
- **Live preview:** `busy` 3.12 = 1.38 ui + 1.55 compose + 0.19 other. The terms reconcile two
  independent instruments: `GPU per pass` reports main canvas ~0.05 ms per pass and the pipe counter
  0.50 compose passes/frame at 60 engine fps = 30 passes/s, i.e. 30 x 0.05 = ~1.5 ms/s, which is the
  compose term. The UI term is 1.38 ms/s at 30.2 UI frames/s = **46 µs per UI pass** (the static
  preview measures 48 µs per pass at ~1 redraw/s), so the probe is measuring the pass, not a
  constant.
- `ui pairs` equals the UI frame count (150/5 s = 30/s at 30.2 redraws/s), so **no UI read was
  dropped**. `ts pairs` 451/5 s = 90/s = 60 compose submissions + 30 UI frames, again as expected.
- The `frame 33.4 ms` in the UI line is the 30 fps redraw pacing (the gap between frames), not 33 ms
  of GPU work; a 46 µs UI pass inside it is consistent with that and with `UI redraws/s`, and the
  app's `work avg` (CPU ms per engine frame) is a different quantity again. No mismatch between the
  three instruments.

### The discrepancy, stated plainly

**The app says 3.12 ms/s (0.31 % of one second) in the live-preview scenario, while the OS
per-process `GPU Engine(*)\Utilization Percentage` counter says 13.51 % (whole card 14.31 %).** In
the static-preview scenario the app says 1.71 ms/s (0.17 %) and the OS says 8.05 %; closed preview:
0.05 ms/s (0.005 %) against 0.14 % mean, 0.43 % max.

The marginal deltas are the fair comparison (same scene, one variable):

| step | app delta | OS 3D delta | ratio |
|---|---|---|---|
| closed -> static preview | +1.66 ms/s | +7.91 pp | 4.8x |
| static -> live capture | +1.41 ms/s | +5.46 pp | 3.9x |

So the OS counter is **4-5x the app's measured GPU time for the same step**, with an idle floor of
0.14-0.33 % when the app's own line says 0.05 ms/s. It is a scheduling/occupancy counter (it moves
in 0.2 % steps), not busy milliseconds, and it must not be used as the app's GPU cost. This also
explains the original 41.66 % reading: it is not 400 ms/s of app work.

Two legs are **not** inside the app's number and could be part of the remaining gap (stated, not
measured): the WGC/D3D11 display-capture path (`ferrous-capture` has its own device/immediate
context) and the OS presentation of the window, which is DWM's work. Timing the capture leg is the
next step if the gap must be closed completely; the compositor + conversions + UI are now fully
accounted for and agree with each other.

The probe's own cost is two timestamp writes, one resolve and a 16-byte copy per UI frame while a
stats consumer is watching (`ts pairs` above: +1 per UI frame, and +1 pair per compose submission
for `other`); with collection off it is exactly zero (no resolve/read in the counters). No extra GPU
pass, texture or pass-through work was added.
