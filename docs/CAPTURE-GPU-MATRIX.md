# Capture GPU matrix

A Display Capture on a 240 Hz display costs about **20.6 % 3D** in Ferrous Studio even though the
picture is only composited at 60 fps. This page records the tests that constrain that number, the
capture paths that have not been measured yet, and the target for a fix. It is a working matrix, not
a diagnosis: a row is only a result once it has been sampled with the procedure below.

## Test conditions

| Item | Setting |
|---|---|
| Display | 2560×1440, 240 Hz, HDR enabled |
| Canvas | 60 fps |
| Preview | On |
| Outputs | No Link sender or receiver, no recording, no streaming |
| Sample length | 60 s per row |
| GPU sampling | [`tools/gpu-watch.ps1`](../tools/gpu-watch.ps1), per-process 3D / Copy / Video Encode / Video Decode |
| Capture logging | `FERROUS_CAPTURE_STATS=1` |
| Frame logging | `FERROUS_PERF_LOG=1` |

`gpu-watch.ps1` reads only the Ferrous Studio process, so the percentages are Ferrous's own share of
each engine, not the whole card. `dwm.exe` was sampled separately where noted.

## Measured

| Test | Result | Reading |
|---|---|---|
| Empty scene + preview | ~0.1 % 3D | The preview and compositor floor is effectively zero, so the 20.6 % comes from capture. |
| Display Capture (WGC) | **20.6 % 3D avg**, max ~28 %; Copy, Video Encode and Video Decode all 0 | The cost is on the 3D engine, not on copies, read-backs or the codec engines. `dwm.exe` was 1.3 %, so the desktop compositor is not carrying it either. The perf log reported the main canvas at 0.02 ms. |
| Source `max_fps` / canvas caps | No meaningful change | Lowering the capture or canvas rate did not reduce 3D, so the cost is not simply per composited frame. |
| OS WGC minimum update interval | `delivered` fell from 240/s to ~60/s, 3D unchanged | Throttling WGC delivery did not lower 3D. At this granularity the cost does not track the delivered frame rate. |
| SDR vs HDR | −0.86 percentage points | The HDR tone-map is not the cause; the difference is too small to explain the baseline. |
| Window Capture (WGC) | **10.7 %** on a partly occluded 2560×1392 terminal at ~60 fps; **31.9 %** on a full-screen 60 fps `ffplay` window (two runs) | Window cost tracks what the window actually presents. The terminal was mostly static behind the app; the full-screen 60 fps window is not cheap. |
| DXGI Display Capture (prototype) | **6.9 %** on a mostly static desktop (60/s published); **17.6 %** on a full-screen animated stand-in (60/s published) | The 6.9 % row was a low-damage desktop. At full-screen 60 fps content DXGI is in the same range as WGC, not three times cheaper. |
| DXGI with full-screen `ffplay` | **0 frames acquired**, 61 timeouts/s, yet 3D showed 24–30 % | The `windows_capture` wrapper holds the duplicated surface until the next acquire; with a full-screen DirectFlip-style presenter the next frame never arrives. This is a starvation/robustness bug, not a cost measurement. |
| Game Capture (WGC window + auto-follow) | **7.2 %** at ~30 fps damage; **19.6 %** at 40/s delivered; **31.9 %** at 60 fps `ffplay` | Cost scales with the captured content. The early 7.2 % was a low-rate stand-in, not evidence that Game Capture is cheap at 60. |

All 3D figures above are for the Ferrous process. `Copy`/`Encode`/`Decode` at 0 means the work is
not a GPU copy or a hardware codec queue.

## Content-rate dependence

The first rows are easy to misread as API constants. They are not. Every capture path costs more when
the captured content changes more often, and the early low numbers came from low-rate or low-damage
content:

| Path | Low-content measurement | Full-screen 60 fps measurement |
|---|---|---|
| WGC Game/Window | 7.2 % (~30 fps stand-in) | **31.9 %** (`ffplay` testsrc 60 fps) |
| DXGI Display | 6.9 % (static desktop) | **17.6 %** (animated stand-in, 60/s published) |
| WGC Display | 20.6 % (60/s delivered) | not remeasured |

So the honest statement is: at 60 fps full-screen content, both APIs are in the **high-teens to
low-thirties** percent 3D range in this environment, and DXGI's early advantage was low damage, not a
different API cost. Absolute numbers also varied run to run, so treat them as ranges until a game
frame-time A/B confirms the in-game cost.

What remains firm:
- Empty scene is ~0.1–0.2 %, so the counter is not inventing the capture cost.
- Copy/Encode/Decode stay at 0; the work is on the 3D engine.
- The HDR tone-map is not the driver (−0.86 pp).
- DXGI starves when a full-screen app presents through the DirectFlip path, because the wrapper holds
  the surface for a whole interval. Immediate `ReleaseFrame` (OBS's design) is required.

## Pending

Do not fill these in from expectation or from another application's numbers. Each row needs its own
60 s sample under the conditions above.

| Path | What it would separate |
|---|---|
| OBS Display Capture (DXGI and WGC) | A third-party reference for the same two monitor paths; run both variants. |
| OBS Window Capture (WGC) | The same window path as Ferrous Game Capture, from another implementation. |
| OBS Game Capture | A graphics-hook path, not WGC, so it answers a different question. |

One attempted WGC stand-in run captured nothing because the scene still targeted `ffplay.exe`; its
3D figure is excluded. The valid rows above are the ones where the log shows the source capturing.

## Why the OBS rows are not one-to-one

Ferrous **Game Capture** is a WGC window capture with auto-follow: it captures the game's window
through Windows Graphics Capture and follows it as the window moves or changes. OBS **Game Capture**
uses a graphics hook inside the game's rendering API. The two do different work, so a low OBS Game
Capture number would not prove that Ferrous can reach it without changing mechanism, and a high one
would not prove that WGC is the cause. Treat OBS Game Capture as a reference for the hook path only.

Likewise, OBS Display Capture ships both DXGI and WGC variants; record which one produced a number.

### OBS reference setup

OBS Studio **33.0.1** is installed at `C:\Program Files\obs-studio`. It exposes Display Capture
with **DXGI** and **WGC**, Window Capture with BitBlt and **WGC**, and Game Capture as a
**graphics-hook injection** (`graphics-hook64.dll`). Only Window Capture (WGC) is the same path as
Ferrous game capture; Game Capture is the hook reference only.

Run it as a disposable portable copy so the real profile and scenes are untouched:

```powershell
$src = 'C:\Program Files\obs-studio'
$dst = Join-Path $env:TEMP 'obs-ref-33.0.1'
robocopy $src $dst /E /NFL /NDL /NJH /NJS /NP
Start-Process (Join-Path $dst 'bin\64bit\obs64.exe') `
  -WorkingDirectory (Join-Path $dst 'bin\64bit') `
  -ArgumentList '--portable','--safe-mode','--disable-updater'
```

- `--safe-mode` skips the installed third-party plugins (`obs-teleport`, `gpu_monitor`) so the
  baseline is stock OBS.
- Do not create `portable_mode.txt` in the real install, and do not apply the first-run wizard: it
  can change resolution or refresh.
- Preview must stay on; OBS stops Display Capture when it has no preview or output. Measure an empty
  scene with preview on and subtract it.
- This install cannot emit 10-bit/HDR (`P010 texture support not available`). It is a valid
  **HDR source → SDR canvas** reference, not an HDR-output comparison.
- Game Capture is unproven here; the existing logs show failed hooks. Validate the log says the hook
  loaded before trusting a number, and prefer 3DMark over an anti-cheat-protected game.
- The hook's cost is partly inside the game process, so sample the game PID and `dwm.exe` too, not
  just `obs64`.

## Metrics and how to reproduce

Record, for every row:

- `gpu-watch.ps1`: 3D average and maximum, plus Copy, Video Encode and Video Decode. The CSV is
  written to `%TEMP%\ferrous-gpu-watch-<pid>.csv`.
- `FERROUS_CAPTURE_STATS=1`: `delivered` and `accepted` per second, and on HDR the
  `tone-mapped …/s avg … ms` clause.
- `FERROUS_PERF_LOG=1`: `main canvas rendered` time, preview and output work, and what kept the main
  canvas rendering.
- Optionally, `dwm.exe` with `gpu-watch.ps1 -ProcessName dwm`.

Procedure:

1. Confirm the display is at 2560×1440 and 240 Hz with HDR on. [`tools/display-refresh.ps1`](../tools/display-refresh.ps1)
   `-List` is read-only and prints the current mode.
2. Start Ferrous Studio with the two environment variables set:
   ```powershell
   $env:FERROUS_CAPTURE_STATS = "1"
   $env:FERROUS_PERF_LOG = "1"
   ```
3. Build a scene with only the source under test, set the canvas to 60 fps and leave the preview on.
   Do not connect Link, record or stream.
4. Sample for 60 s while the scene is representative and moving if the source is a game:
   ```powershell
   pwsh -File tools/gpu-watch.ps1 -ProcessName "Ferrous Studio" -Seconds 60
   ```
5. Copy the 3D/Copy/Encode/Decode summary and the matching capture/perf log lines into the row.

The log is `%APPDATA%\Ferrous Studio\ferrous-studio.log`, or `ferrous-studio.log` inside
`FERROUS_CONFIG_DIR` when a test instance overrides the config folder. The engine-side GPU metrics are described
in [PERFORMANCE.md](PERFORMANCE.md#gpu-usage-and-diagnostics), and the quality guardrail for any
change that alters timing or filtering is in [BENCHMARKS.md](BENCHMARKS.md).

## Target

Find a capture path that is safe at 240 Hz and lowers the 60 fps full-screen cost without reducing
delivered frames under load or changing the picture. A candidate counts only if it:

- lowers 3D materially against the **same content and frame rate**, with Copy/Encode/Decode still
  accounted for; comparing a static desktop to a 60 fps game is not a result;
- keeps `delivered`/`accepted` at 60/s or the rate the source can supply, with no added frame drops;
- passes the quality procedure if it changes scaling, filtering, colour conversion or frame timing;
- is confirmed by in-game frame time with capture off vs on, because the per-process GPU counter
  varies too much to be the only evidence.

A 60 Hz workaround is not a fix. `display-refresh.ps1` exists only to A/B a mode while measuring, is
session-only, and restores the previous mode; the product target stays 240 Hz.
