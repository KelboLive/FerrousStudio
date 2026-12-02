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

The engine numbers are from `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light`
on an RTX 4070 Ti SUPER. The sources are test patterns, so they measure the engine and preview, not a
real game capture or encoder. Use the same example with `heavy` and `cpu` to compare a change.

The measurements were taken in a release build on the development PC with a small temporary
benchmark. The scene-compare benchmark was deleted after the number was recorded; do the same for
one-off measurements so they do not slow CI.

## Fixed in this pass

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
- **Link: no second copy of the received payload.** The decrypted message body is moved to the
  decoder (the decoder skips the one-byte message type) instead of copying the payload into a new
  `Vec`; a 4K lossless frame is tens of megabytes. This one is real: the payload copy was per frame.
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
procedure in [`BENCHMARKS.md`](BENCHMARKS.md), compare quality (SSIM/VMAF, or PSNR when VMAF is not
available) as well as speed, and record the result before merging. A faster setting that looks worse
is not a win.

The release build is what users run; a test-only profile does not ship, but it still has to pass the
quality tests. The built-in benchmark and the exact-pixel Link tests are the first line of defence.

## Known remaining costs

| Candidate | Why it is still there | How to decide |
|---|---|---|
| Link encoding on the CPU | JPEG and lossless Links encode on worker threads; JPEG uses up to 14 workers (two fewer than the CPUs Ferrous may use, capped at 16), and on a Ryzen X3D with Auto or Always CPU placement those are the frequency CCD's cores, running below normal priority. It can still compete with a game. Hardware Links encode on NVENC and hold an unchanged picture instead of re-encoding it. | Look at the encoding PC's CPU while a Link is live; switch that Link to a Hardware codec if it is visible. |
| `Engine::perf()` and `Engine::status()` snapshots | They clone small maps/strings once or twice per frame for the docks. | The 400-item comparison suggests this is far below 1 ms; measure before changing the API. |
| GPU read-back and format conversion | The compositor reads back only the form needed that frame (NV12, JPEG's YCbCr, BGRA for preview/vcam), but 4K read-back is still the dominant cost. | Performance Monitor GPU time and frame budget; WPR/WPA trace. |
| Browser sources and the OBS host | WebView2 and `libobs` own most of their memory, and their cost depends on the page/plugin. | Watch the helper PIDs in the Performance Monitor; the diagnostics zip records their PIDs. |
| Per-frame UI formatting | Docks build labels with `format!` each frame. These are small allocations in a UI that is already capped. | Only if a profile shows the UI thread missing its frame budget. |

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
