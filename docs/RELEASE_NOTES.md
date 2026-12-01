# Ferrous Studio 1.1.2

Ferrous Studio 1.1.2 is the latency and robustness follow-up to 1.1.1. It shortens the path from a
source to the screen and the speakers, keeps a live Ferrous Link session alive when the network or
the GPU ring stutters, and moves slow work — plugin editors, scene saves, imports and diagnostics —
off the window. There are no new features and no protocol changes.

Download **FerrousStudio-1.1.2-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

## Performance and latency

- **Plugin editors no longer pause the sound.** The VST3 panel draws from a snapshot taken under a
  short lock instead of holding the audio chain while it paints, so keeping an editor open no longer
  adds audio dropouts. Editor creation is bounded, so a plugin that never answers cannot hang the
  window, and the per-block bookkeeping is reused rather than allocated every 10 ms.
- **Audio stays in step with the clock.** Each channel is drift-corrected toward a 25 ms queue, and
  a gentle correction is applied only when the depth leaves a 5 ms deadband, so a sound card that
  runs slightly fast or slow no longer accumulates delay or starves. Subscriber queues hold about
  80 ms, and every drop is counted instead of hidden.
- **Audio output is cheaper and timed to the picture.** Every track is resampled asynchronously, a
  10 ms chunk is handed to FFmpeg in one write, and a track ends instead of pinning a thread if the
  loopback stops consuming. In Ferrous Link, received audio is scheduled on the same clock as the
  video rather than played on arrival, so it no longer leads the picture by the jitter delay; delay
  changes ramp slowly, the queue is bounded, and the sink runs on its own thread.
- **The Soundboard stops feeding silence.** The board still ticks and services commands, but pushes
  a chunk only while a voice is playing or ducking is engaged, releasing its mixer channel when
  idle.
- **Ferrous Link budgets its queues.** Audio and the hardware stream get separate per-client
  budgets with drop-oldest and a one-second stall timeout, while the overall memory cap stays as a
  backstop. Jitter delay recovers about four times faster and snaps back after five clean seconds,
  and a session that has gone quiet ends and reconnects instead of lingering.
- **Link stalls no longer fall off the fast path.** A full GPU ring skips one frame instead of
  disabling zero-copy for the rest of the session, decoder pools are smaller, frames are copied
  once rather than three times, the JPEG reorderer skips a missing sequence after one frame period,
  and worker and client counts are capped.
- **A nested scene only costs what it shows.** A single picture-in-picture nested scene composes at
  its visible size instead of the full canvas, and a nested scene that fills its parent is passed
  through untouched; multi-item and rotated nested scenes keep the exact full-canvas path. A
  measured 3.7-5.1x faster on the single-item case at PSNR 53 dB or better.
- **The preview stops draining the pipeline.** Vertical and Studio Mode previews compose only when
  due and actually shown, and a memoised frame is no longer re-published. Projector, multiview,
  Studio Mode, Link-scene and source views compose into an auxiliary slot, so opening one does not
  discard the program's in-flight frame; the source projector caches its frame and converts it in
  chunks. Transitions reuse their scratch frames and luma maps, and the stinger source is created
  and reaped off the render thread.
- **Live output has smaller queues, files keep theirs.** A live stream uses a shallow input queue
  and a bounded mux queue, while recordings and the replay buffer keep the deep queues they need.
  A stalled encoder's owed frames are capped, so video jumps to the live edge instead of replaying
  a long burst of stale pictures, and a replay save is given a deadline rather than waiting
  forever.
- **Hardware encoding repeats without copying.** A repeated picture re-encodes the last registered
  frame instead of copying it into a new slot, free slots are scanned, and pending pictures are
  flushed at the end. Headless hardware tests found and fixed a B-frame bookkeeping bug that could
  release a texture still in use; repeats now decode pixel-identical and real frames advance.
- **Link keeps its encoder only while someone is watching.** A hardware Link starts listening
  without an encoder and asks for one when the first viewer connects; disabling or removing the
  Link releases its encoder and NVENC session instead of holding them for the session.
- **Slow work leaves the window.** Setup and preset benchmarks cancel on close and refuse a second
  run; OBS import, the diagnostics ZIP and screenshots run on workers with progress and cancel;
  scene collections are compared at a throttled rate and written by one coalescing worker (explicit
  saves still wait for disk); and the GoXLR probe runs in the background.
- **Docks draw less.** Stats, Performance, Mixer and Properties cache their snapshots at the sample
  rate, pad hotkeys and the source-projector title are cached until they change, and the Petals
  background is baked into one repeating texture instead of drawing thousands of circles a frame.
  Failed OBS plugin property reads are retried after five seconds instead of spawning a thread
  every frame, and Link discovery starts when Add Source or a sender picker opens rather than on
  every launch.
- **The runtime is quieter.** The process asks Windows for a 1 ms timer, the encoder probe is cached
  by FFmpeg build and GPU and refreshed only by Re-scan, background FFmpeg helpers run below normal
  priority, and the active log rotates at 10 MB instead of growing without bound.

## Fixes

- **Vertical GPU output gets its planes.** Vertical outputs that take GPU NV12 now receive them,
  where the vertical renderer had never been asked to produce them; vertical recording and output
  no longer depend on a silent fallback.
- **A lost audio device is reported.** A device stream that dies now clears its channel and shows
  the error, instead of leaving a channel that looks alive but produces nothing.
- **Monitoring works on more devices.** Monitor output converts every sample format the endpoint
  reports instead of requiring 32-bit float, and a mono device consumes one frame per output frame
  instead of running at double speed. Capture and monitor callbacks get the same audio thread
  priority as the mixer.
- **Hidden windows stop working.** A browser dock hidden for 45 seconds releases its page and
  rebuilds it when shown (the profile and sign-in are kept), and projectors and multiview stop
  asking for pictures and uploading them while their window is hidden.
- **Bad media URLs fail fast.** Network media probes carry protocol timeouts, and a looping media
  source reuses its existing concat list and removes it when the last source using it closes.
- **Frame pools are bounded.** The pool has a 64 MB byte cap and an uninitialised take path for
  readbacks that overwrite every byte, so a burst of large frames no longer grows memory without
  limit. Text sources reload their file from a watcher thread instead of checking on the render
  loop.
- **The virtual camera starts and stops evenly.** Media Foundation is shut down on every path, so
  repeated starts no longer leak or fail.
- **Stalled downloads and crash handling are bounded.** Gift-image downloads time out instead of
  hanging, and the crash handler has a re-entry guard and does no logging inside itself.
- **Child processes cannot outlive Ferrous.** The app runs in a kill-on-close job object, so FFmpeg,
  the OBS host and other helpers end with it, including after a crash; if the assignment fails it
  is logged and the app continues.

## Upgrading

Install 1.1.2 over 1.1.1; settings, profiles, scenes and plugins are kept. Ferrous Link is still
protocol v4, so a 1.1.1 PC and a 1.1.2 PC can connect without re-pairing. Both PCs should run the
same build to have the same fixes and behaviour.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.1.2-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.1.2-Setup.exe --repo KelboLive/FerrousStudio
```

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the
  virtual camera source, the OBS plugin host and the example plugin.
- The same two-PC setup is used daily (an RTX 4070 Ti SUPER sending over Ferrous Link to an
  RTX 2070 SUPER): GPU compositing, zero-copy NVENC recording, the replay buffer, the vertical
  canvas and Ferrous Link.
- Hardware-dependent paths still need real testing: 4K Links, AMD and Intel Links, GoXLR and TikTok
  hardware, and VST3 plugin editors. The new queue, drift and recovery behaviour also needs a long
  run on real hardware and real networks to confirm. The detailed work log is in
  `docs/PROGRESS.md`.

Ferrous Studio is licensed under GPL-3.0-or-later. The TikTok LIVE dock is derived from the GPL-3.0
StreamLabsTikTokStreamKeyGenerator; the bundled FFmpeg GPL build is GPL-licensed; its exact source is
listed in [`docs/FFMPEG_SOURCE.md`](FFMPEG_SOURCE.md) and in the repository.
