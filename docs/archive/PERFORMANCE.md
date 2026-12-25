# Performance notes

Ferrous Studio runs a 60 fps compositor next to a game, so the budget is tight: at 60 fps a frame
is 16.7 ms, and everything the UI does competes with the encoder and the game. This page records
what was measured, what was changed, and where to look next. It is a working document, not a claim
that the program has been exhaustively profiled.

## What a frame does

1. Capture sources produce frames (WGC, DirectShow, FFmpeg, browser, Link, plugins).
2. The GPU compositor draws the scene and its filters; the CPU compositor is the fallback.
3. The composed canvas goes to the preview, the encoders (NVENC in-process or FFmpeg), the virtual
   camera, the projector/multiview and any Ferrous Link senders.
4. The UI thread draws docks, meters and the preview; it is capped separately by
   *Settings → General → Window frame rate*.

Only the picture, not the UI, has to hit 16.7 ms. The UI is allowed to run at a lower rate, which is
why the window frame-rate cap and the preview cap exist.

## What was measured

| Measurement | Result | Verdict |
|---|---|---|
| `SceneCollection` deep compare, 400 items | 2.79 µs | Not a bottleneck; the engine can keep its change check. |
| `SceneCollection` clone, 400 items | 18.7 µs | Only paid when the scene changes; fine. |
| `render_bench`, GPU, 1080p60 light | 2.25 ms work/frame, 0 lagged | Plenty of headroom. |
| `render_bench`, GPU, 1080p60 + vertical + Link | 5.07 ms work/frame, 0 lagged | Vertical canvas is 2.10 ms of it. |
| `render_bench`, CPU, 1080p60 light | 2.01 ms work/frame | Test-pattern sources; a real capture adds more. |
| `ferrous-link` e2e suite (13 tests, serial) | 36 s | Was 11 minutes with one test at 482 s, then hung; fixed. |
| Empty scene + preview, pointer still (240 Hz display) | 1.0 % 3D | The preview floor with no input. |
| Same scene, pointer moving over the window | 20.1 % 3D | Not capture; egui repainted once per pointer event. |
| Same scene, forced 240 Hz redraw, no pointer | 18.6 % 3D | Confirms the redraw rate, not the mouse, was the cost. |

The engine numbers are from `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light`
on an RTX 4070 Ti SUPER. The sources are test patterns, so they measure the engine and preview, not a
real game capture or encoder. Use the same example with `heavy` and `cpu` to compare a change.

The measurements were taken in a release build on the development PC with a small temporary
benchmark. The scene-compare benchmark was deleted after the number was recorded; do the same for
one-off measurements so they do not slow CI.

## Fixed in this pass

- **Pointer moves no longer repaint at the pointer rate.** eframe 0.37's `egui-winit` returned
  `repaint: true` for every `WindowEvent::CursorMoved`, so a 240 Hz pointer forced ~240 full-window
  passes/s regardless of the `FramePace`/`max_fps` cap. `egui-winit` 0.37.0 is now vendored at
  `vendor/egui-winit/` and selected with `[patch.crates-io]`; pointer moves coalesce onto the app's
  frame clock and a held button still repaints immediately. `egui` 0.37.0 is vendored too so a
  pointer-only pass skips egui's extra settle pass.
- **One repaint clock.** Preview frames, pointer motion and the mixer meters used to schedule
  independent timers. Half a frame apart, they interleaved into two passes per frame, so a 30 fps
  cap still redrew at 60 Hz whenever any meter or pointer moved. All three now ask `FramePace` for
  the next frame, anchored to the start of the current one. Meters run at 30 fps focused and 10 fps
  when the window is not focused.
- **High-polling-rate mice no longer repaint per event.** A gaming mouse sends raw motion
  (`DeviceEvent::MouseMotion`, ~1000 Hz). eframe repainted for every packet and egui treated the
  raw event as non-pointer input, so moving over the window ran at 199–224 redraws/s and ~40 % 3D
  on a 30 fps cap (measured with `tools/gpu-probe.ps1`; DWM stayed at 1 %). `SetCursorPos` does not
  produce raw motion, which is why synthetic tests missed it. Raw deltas are now accumulated per
  frame and delivered on the app clock, and `MouseMoved` counts as pointer motion for the settle
  check; real relative input measured ~30 redraws/s and 4.5 % during a drag.
- Measured on the real profile (30 fps cap, DXGI capture, Studio Glass): idle **1.6 % 3D** at
  10 redraws/s, pointer jiggle **4.9 %** at ~30 redraws/s, and 1.6 % again after it stops. A
  click-and-drag measured **17.0 %** at ~60 redraws/s because drags bypassed the gate; they now
  use the same clock and land on the cap as well. A full-window repaint costs about 1.6 ms of GPU;
  Graphite measured the same, so the glass backdrop is not the cost.
  The patches are marked `Ferrous patch`, documented in each vendor folder's `FERROUS-PATCH.md`,
  and the gate is tested by `cargo test -p egui-winit`; re-vendoring either crate means re-applying
  its patch.
- **DXGI capture holds the display awake while it runs.** A DXGI Desktop Duplication source requests
  `ES_DISPLAY_REQUIRED`, so it cannot enter the sleep state where DXGI stops delivering frames while
  WGC keeps composing off-screen. This prevents a new sleep; it does not wake an already-off panel,
  so that still needs a wake, a dummy plug or a WGC fallback.
- **An idle Link no longer keeps the compositor awake.** A Program Link with no connected receiver
  used to force a full 60 fps composite, and a zero-copy Hardware Link created its GPU encoder at
  startup, which the engine counted as "encoding" even before anyone connected. The engine now treats
  a program Link as a consumer only while `has_clients()` is true, and feeds/tick a GPU encoder only
  while an output or a receiver is active. With the preview hidden, the idle cost drops to capture.
  A connected Hardware Link also holds an unchanged picture instead of re-encoding it: while the
  scene is still it sends a keyframe about once a second and otherwise costs almost no GPU work.
- **Link: no needless queue work when the encoder is busy.** The sender's frame queue holds one
  frame. It used to build the queued value before `try_send` even when the queue was full; it now
  checks `is_full()` first. This is a micro-optimization: `VideoFrame` pixel data is `Arc`-shared,
  so queueing a frame was already an Arc bump, not a pixel copy.
- **Link: no second copy of the received payload, and no per-frame buffer for it.** The record body
  read off the socket is the buffer that moves to the decoder (the decoder skips the one-byte message
  type), so the payload is never copied into a new `Vec`; a 4K lossless frame is tens of megabytes.
  The buffer then comes back to the reader and is read into again, instead of a fresh allocation per
  message. Both were real: they happened once per frame, and the pool keeps the largest record size
  it has seen so the reuse does not shrink back.
- **Bounded discovery memory.** Unauthenticated beacons can no longer grow the remembered-name map
  without bound (128 names) or the live-sender map (64 senders).
- **A live preview is capped at 30 fps.** While recording or streaming, an uncapped preview is
  throttled to 30 fps (a user-chosen 15/30 is kept, and 60 is capped to 30). This halves the preview
  readback while the output picture stays exactly the same. Turn it off under View → Preview.
- **Link receiver registry is pruned** when a receiver starts, so old entries do not accumulate.
- **Performance Monitor forgets removed sources.** Per-source histories and the smoothing values
  (`s<id>`, `c<id>`, `g<id>`) are pruned every few seconds, so adding and removing sources for hours
  does not keep every old source's data.
- **Link receivers stop cleanly.** The read timeout is set before the stream is cloned, so a blocked
  read notices `stop`; previously a receiver could hang for minutes when dropped (and the test suite
  inherited that).

## Quality guardrail

Speed must not come at the cost of the picture. Removing copies, allocations, locks, redundant work
or unbounded caches is lossless and needs no quality measurement. Changing **scaling, filtering,
colour conversion, encoder settings, frame timing or the policy for dropping frames** does: run the
procedure in [`BENCHMARKS.md`](../BENCHMARKS.md), compare quality (SSIM/VMAF, or PSNR when VMAF is not
available) as well as speed, and record the result before merging. A faster setting that looks worse
is not a win.

The release build is what users run; a test-only profile does not ship, but it still has to pass the
quality tests. The built-in benchmark and the exact-pixel Link tests are the first line of defence.

## Known remaining costs

| Candidate | Why it is still there | How to decide |
|---|---|---|
| Link encoding on the CPU | JPEG and lossless Links encode on worker threads; JPEG uses up to 14 workers (two fewer than the CPUs Ferrous may use, capped at 16), and on a Ryzen X3D with Auto or Always CPU placement those are the frequency CCD's cores, running below normal priority. It can still compete with a game. Hardware Links encode on NVENC and hold an unchanged picture instead of re-encoding it. **A JPEG Link is zero-copy when the compositor can give it YCbCr at the Link's own size and chroma**: the GPU pass writes the link's size, and 4:2:0 or full-chroma 4:4:4, so a Program link scaled to 720p — or a 4:4:4 link — no longer pays a BGRA read-back (L3, `AUDIT-LINK-FULL.md` §14.16: `frames_from_bgra` 0, `frames_from_gpu_yuv` 600/600, sender CPU ~36 → ~4.7 ms/frame at 1080p→720p q85). The read-back and CPU box filter remain for: a non-Program link target (Scene/Source), a frame whose single NV12 pass a video consumer took, two JPEG links at different sizes, the 4:4:4 side of a mixed 4:2:0/4:4:4 set, and `FERROUS_LINK_GPU_YUV=0` — `frames_from_gpu_yuv` vs `frames_from_bgra` in the sender stats/`ferrous_link_stats` JSON says which path a running Link is on. | Look at the encoding PC's CPU while a Link is live; switch that Link to a Hardware codec if it is visible. Read the two counters rather than guessing the path from the Link's size — the scaled and 4:4:4 cases are no longer a read-back. |
| `Engine::perf()` and `Engine::status()` snapshots | They clone small maps/strings once or twice per frame for the docks. | The 400-item comparison suggests this is far below 1 ms; measure before changing the API. |
| GPU read-back and format conversion | The compositor reads back only the form needed that frame (NV12, JPEG's YCbCr, BGRA for preview/vcam), but 4K read-back is still the dominant cost. | Performance Monitor GPU time and frame budget; WPR/WPA trace. |
| Browser sources and the OBS host | WebView2 and `libobs` own most of their memory, and their cost depends on the page/plugin. | Watch the helper PIDs in the Performance Monitor; the diagnostics zip records their PIDs. |
| Per-frame UI formatting | Docks build labels with `format!` each frame. These are small allocations in a UI that is already capped. | Only if a profile shows the UI thread missing its frame budget. |

## GPU usage and diagnostics

> **Read with [`GPU-BUDGET.md`](../GPU-BUDGET.md) §6/§6.1 (2026-12-09).** The `GPU Engine` percentages
> in this section are *scheduled* time, not utilisation: measured at ~5x the driver's figure on this
> box, unstable between runs, and able to exceed 100 % for one instance. They are a lead ("that
> engine was occupied"), never the app's share of the card; the real figures are the Stats dock's
> `GPU` row, `gpu busy` in `FERROUS_PERF_LOG`, and `nvidia-smi`. The 19–23 % reading at the end of
> this section is one such reading and is kept as recorded.

The **Stats** dock's **GPU engines** row breaks down Ferrous Studio's own GPU use by engine, from
the same Windows "GPU Engine" counters Task Manager reads. Task Manager's single **GPU** figure is
the busiest engine, not a sum across engines, and it covers every process on the card. This row
splits only Ferrous's share:

- **3D** — drawing the scene, filters and preview, and compositing the picture.
- **Copy** — texture copies and read-backs, such as moving a frame from the GPU to the preview,
  capture or an encoder.
- **Video Encode** / **Video Decode** — the graphics card's hardware H.264/HEVC codec engines.

These are separate hardware queues, so one can be busy while another is idle. A high number is a
lead, not a verdict: use it to choose the next test rather than assuming that engine is the cause.

| Change one thing | What to compare |
|---|---|
| Empty scene + static Hardware Link | GPU engines should fall near zero and the encoder log's `held` count should rise. |
| HDR on vs off | Capture `tone-mapped …/s avg … ms` and the GPU engine split; HDR adds a tone-map pass. |
| Preview on vs off | GPU engines and `main canvas rendered` in the perf log; the preview adds render work, and a read-back only on the CPU fallback (GPU preview off, or a device that cannot be shared). |
| Static vs moving game | Capture `delivered`/`accepted`, encoder work and frame time; only a changing picture should raise them. |
| Hardware Link vs JPEG | GPU `Video Encode` versus CPU encoding cost, plus the copies each path needs. |

### Watch GPU usage

`tools/gpu-watch.ps1` samples only Ferrous Studio's own `GPU Engine` counters, keeps the engines
apart and writes a time series you can inspect afterwards:

```powershell
pwsh -File tools/gpu-watch.ps1 -ProcessName "Ferrous Studio" -Seconds 180 -Warn3D 30
```

It logs to `%TEMP%\ferrous-gpu-watch-<pid>.csv` and prints a min/avg/max summary per engine. The
four columns match the Stats dock: **3D** is drawing, compositing and the HDR tone-map; **Copy** is
texture copies and read-backs; **Video Encode** and **Video Decode** are the hardware codec engines.
Read them together: a high **Copy** figure means copies/read-backs, a high **3D** figure means
render/composite/tone-map. A still or idle scene should sit near zero; a moving scene raises **3D**
first, with **Copy** following only if frames are copied or read back. `-Warn3D 30` makes the
script exit with code 2 if 3D goes above 30 % (average or maximum), so it can be used as a
regression check.

The sampler caches the process's `GPU Engine` instance paths and reads each with its own
`PerformanceCounter`, re-enumerating the paths every few seconds so a newly engaged engine is
picked up. Windows still needs two samples before it reports a rate, and each counter is primed
at startup. A stale or invalid instance path now only drops that engine: a wildcard
`Get-Counter` query could fail the whole run with "The data in one of the performance counter
samples is not valid" on machines with many stale GPU Engine instances.

An early reading from 1.1.6, as measurement guidance rather than a diagnosis: a 2560×1440 Display
Capture on a 240 Hz HDR display measured about 19–23 % **3D** with **Copy**, **Video Encode** and
**Video Decode** at 0, and lowering the source or canvas cap did not reduce it. Treat that as a
baseline and compare a change against it rather than assuming it identifies a cause. The sampled
rows, the capture paths still to measure and the reproduction steps are in
[`CAPTURE-GPU-MATRIX.md`](CAPTURE-GPU-MATRIX.md).

A raw `IDXGIOutputDuplication` path now publishes cleanly on the full-screen reproducer
(`dxgi capture: … acquired 60/s, published 60/s, … timeouts 0/s … path gpu`), but its 3D cost is not
yet sampled. DXGI stops delivering when the display sleeps; WGC does not. Treat the 6.9 %/7.2 % early
rows as low-damage content, not API constants, and compare game frame time with capture off vs on
rather than trusting the per-process 3D share.

For logs, set the environment variables before starting the app:

- `FERROUS_PERF_LOG=1` writes a 5-second summary with frame rate, where frame time went (including
  sources/compose, outputs and previews), GPU wait, per-pass GPU time, and what kept the main canvas
  rendering.
- `FERROUS_CAPTURE_STATS=1` writes
  `capture: WxH delivered …/s, accepted …/s, tone-mapped …/s avg … ms, path gpu|cpu`; the tone-mapped
  clause appears only on an HDR capture. On a DXGI source it writes
  `dxgi capture: WxH acquired …/s, published …/s, dropped …/s, timeouts …/s, lost …/s, … max gap … ms, path …`.
- The GPU encoder summary now includes `held`, for ticks where a static Hardware Link reused its
  last picture instead of encoding again.
- `tools/dxgi-capture-check.ps1` is the DXGI regression check: pass is average `published` ≥ 55/s
  with no three consecutive zero samples, and `-WithFFplay` runs the full-screen reproducer. It wakes
  the display first because DXGI delivers nothing while the panel is off.

The log is `%APPDATA%\Ferrous Studio\ferrous-studio.log`.

On a Ryzen X3D with a cache/frequency CCD split, **Settings → Video → Advanced rendering → CPU
placement (X3D)** offers **Auto**, **Always** and **Off**. Auto detects the split and, while a
fullscreen game is focused, confines Ferrous and its children to the frequency CCD; all cores are
restored when the game loses focus. Always keeps that placement permanently, and Off leaves affinity
alone. Verify the mask while a game is focused:

```powershell
Get-Process ferrous | Select-Object ProcessorAffinity
```

`0xFFFF0000` means CPUs 16–31, the frequency CCD on a 7950X3D. The user-facing description is in the
[guide](../GUIDE.md#gpu-usage-and-diagnostics).

### Pointer motion is not capture

An empty scene with the preview on, measured on the 2560×1440 240 Hz display, was **1.0 % 3D**
with the pointer still and **20.1 %** while it moved over the Ferrous window. Forcing the window
to redraw at 240 Hz with no mouse at all measured **18.6 % 3D**, so the pointer event stream was
the cause, not capture. eframe 0.37's `egui-winit` asked for a full-window repaint on every
`CursorMoved`; the vendored `egui-winit` patch now hands pointer motion to the app's frame clock
(drags still repaint immediately), and the vendored `egui` patch skips the extra settle pass for
pointer-only input.

A second doubling hid behind that: preview frames, pointer motion and the mixer meters each ran
their own timer. Even at a 30 fps cap the window repainted at 60 Hz because two 33 ms timers were
half a frame apart. `FramePace` is now the only clock and every source asks it for the next frame.

To reproduce pure UI cost, run a config-isolated instance so no collection or capture source is
loaded:

```powershell
# copy %APPDATA%\Ferrous Studio to a temp folder and empty its collection first
$env:FERROUS_CONFIG_DIR = "$env:TEMP\ferrous-ui-only"
pwsh -File tools/gpu-watch.ps1 -ProcessId <pid> -Seconds 60 -Interval 1 -Csv out.csv
```

Sample once with the pointer still and once moving it over the window. `gpu-watch.ps1` keeps the
per-engine 3D/Copy/Encode/Decode series; compare the `3D` average. On the real profile (30 fps
cap, DXGI capture, Studio Glass) the jiggle measured **4.9 % 3D** at ~30 redraws/s, against
**9.9 %** at ~60 before the single clock; idle was 1.6 % either way. A full-window repaint costs
about 1.6 ms of GPU, so the remaining figure is the cap itself. The patch details and the
re-vendor caveat are in [`vendor/egui-winit/FERROUS-PATCH.md`](../../vendor/egui-winit/FERROUS-PATCH.md)
and [`vendor/egui/FERROUS-PATCH.md`](../../vendor/egui/FERROUS-PATCH.md); the sampled diagnosis is in
[`RUN-HANDOFF.md`](RUN-HANDOFF.md#pointer-move-repaint-cost-2026-12-02).

### Probe a live session

[`tools/gpu-probe.ps1`](../../tools/gpu-probe.ps1) samples the per-engine GPU counters once a second
while you mark phases from its console, then prints a per-phase summary and the hottest seconds.
Use it when a spike reproduces but `gpu-watch.ps1` cannot say which action caused it. The header and
the summary print the probed executable's path, file version, size, SHA-256 and start time, so an
old copy is visible in the output rather than guessed from the window title. It uses the same
cached per-path sampler as `gpu-watch.ps1`, so a stale GPU engine instance cannot stop the
background job; if the process exits, later rows read 0 and the summary says so.

```powershell
# attach to the running app (reads %APPDATA%\Ferrous Studio\ferrous-studio.log)
pwsh -File tools/gpu-probe.ps1

# start dist\Ferrous Studio.exe with logging on, then attach
pwsh -File tools/gpu-probe.ps1 -Launch

# fixed pid and isolated config, explicit CSV
pwsh -File tools/gpu-probe.ps1 -ProcessId 1234 -ConfigDir "$env:TEMP\ferrous-probe" -Csv out.csv
```

Press **I** idle, **H** hover (button up), **D** click-and-drag, **C** click then move, **O** pointer
outside the window, **M** mark one event without changing the phase, **Q** stop. The keys are read
from the probe's console, so press one there and switch back to Ferrous. Samples before the first
key are reported as `start`. `-NoKeys` samples until `-MaxSeconds` (default 600), which is useful
for a scripted run.

`ferrous3d` is the busiest 3D engine of the Ferrous process and `dwm3d` the same for DWM; compare
them to separate app rendering from desktop composition. `ferrousAnyMax` is the busiest engine of
any type, so a non-zero value with 3D at zero is Copy or a codec. `allProc3dSum` adds every 3D
engine of every process and can exceed 100; it is card-wide context, not Ferrous cost. `redraws`
and `causes` come from the app's `UI redraws:` log line and stay empty unless it was started with
`FERROUS_PERF_LOG=1` and the window is drawing: the line is written every 5 s, while without the
variable it is only written every 5 minutes, too slow to match a sample. Release builds write that
log; debug builds only write it to stderr. The hottest-seconds rows carry that rate whenever a
log line falls in the window, including a `-NoKeys` run. Use a separate `-ConfigDir` per instance:
the log line has no pid, so two instances sharing a config directory mix their redraw lines.

Rows are appended to the CSV as they arrive, so Q or a stopped sampler keeps what was collected.
The default is `%TEMP%\ferrous-probe-<yyyyMMdd-HHmmss>.csv`; the path is printed at the end.
`-Launch` sets `FERROUS_PERF_LOG=1` and `FERROUS_CONFIG_DIR` for the app it starts, but if a Ferrous
instance is already running it attaches to it instead and cannot turn logging on after the fact.

## How to measure

- **In the app:** the **Performance Monitor** dock shows per-source capture/compositing times,
  helper-process CPU/GPU and graphs; the **Stats** dock shows frame time, missed frames, encoder
  and memory figures. Use the *Current scene only* switch to isolate a scene.
- **Outside:** sample the process working set and private bytes over a long session:
  ```powershell
  while ($true) {
    Get-Process "Ferrous Studio" | Select-Object @{n='time';e={Get-Date}}, WorkingSet64, PrivateMemorySize64, CPU
    Start-Sleep -Seconds 10
  }
  ```
  A slow, steady rise with no new sources or scene changes is a leak candidate.
- **CPU/GPU traces:** Windows Performance Recorder is included with Windows:
  ```
  wpr -start CPU -filemode
  # reproduce for a minute
  wpr -stop ferrous.etl
  ```
  Open the `.etl` in Windows Performance Analyzer (part of the Windows ADK) and look at the
  `Ferrous Studio` process, GPU engine and `memcpy`/allocation stacks.
- **Microbenchmarks:** a `#[test]` in release mode with `Instant` is enough for a function-level
  question. Delete one-off benchmarks before committing.

## Checklist for new code

- Prefer `Arc`/move over `clone()` for frames, audio buffers and decoded pictures.
- Bounded channels for anything a consumer can fall behind on; count and skip rather than queue
  without bound.
- Any `HashMap` keyed by a source, scene, sender, plugin or connection needs a prune path when the
  object goes away (or a hard cap if the keys come from the network).
- Threads and child processes need a stop flag and a `Drop` that joins/kills them; a socket
  `shutdown` is not guaranteed to wake a blocked read on Windows, so set a short read timeout and
  check the stop flag.
- GPU textures/buffers belong to the compositor and are dropped with it; do not keep a raw handle
  in a longer-lived cache.
