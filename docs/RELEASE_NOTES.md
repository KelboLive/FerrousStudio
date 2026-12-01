# Ferrous Studio 1.1.1

Ferrous Studio 1.1.1 is a follow-up to 1.1.0. It is a performance and field-fix release: the
compositor, the captures and the audio engine stop doing work that nothing can see, a live Ferrous
Link allocates less per frame, and the window stays responsive when idle. There are no new features
and no protocol changes.

Download **FerrousStudio-1.1.1-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

## Performance

- **An idle preview costs less.** The main canvas is composed only when the preview is actually due.
  With nothing recording, streaming, linked or in a transition, an unchanged scene is not recomposed
  at the canvas rate, and a memoised frame is reused while a GPU preview is showing. The same
  applies to the virtual camera, which is fed at 30 fps instead of on every composed frame.
- **The preview is capped at the window's redraw rate.** An "unlimited" preview no longer asks the
  engine for frames faster than the window can display; the extra frames were never visible.
- **Captures run at the canvas rate.** Display, window and game capture, FFmpeg and Media Foundation
  media, and browser screencasts no longer produce frames faster than the canvas. A 120 fps file on
  a 60 fps canvas is not decoded and converted twice over, and Windows versions that ignore the
  capture API's minimum interval are held to the same rate. HDR tone-mapping reuses its source view
  instead of creating one per frame.
- **Browser sources idle when unwatched.** A browser source that nothing polls stops its screencast
  and skips image decode after a second; the next poll restarts it and grabs one fresh frame.
- **Audio work drops when it is muted or idle.** Muted channels skip the VST3/RNNoise filter chain,
  mix and monitor buffers are reused instead of allocated every 10 ms, and no silence is pushed for
  monitoring when no channel is monitored. The Soundboard keeps a bounded number of overlapping
  voices and decoded audio.
- **Ferrous Link reuses its buffers.** The lossless and JPEG encoders keep their scratch buffers
  instead of allocating per frame, and JPEG decode no longer writes a per-pixel alpha. The encoded
  bytes are unchanged, which the tests check.
- **The interface stays responsive.** The window frame cap no longer sleeps the UI thread, the dock
  layout is saved only when it changes, GoXLR detection backs off while no device is present, and
  the TikTok stack is created only when it is used. Shutdown no longer waits on a fixed timeout, an
  idle profile is not rewritten and backed up every few seconds, and the effect-panel bookkeeping no
  longer grows for the life of the session.
- **The system monitor samples only when asked.** It starts paused and samples only while the Stats
  or Performance dock is open.

## Fixes

- **Properties shows the real version.** The Windows version resource was generated from a fixed
  1.0.0; it now comes from the build, so the file's version and Properties → Details read 1.1.1.
- **Scene collections keep a backup.** Saving now keeps the previous copy alongside as a `.bak`, so
  a bad save cannot be the only copy of a scene.
- **Crash reports are pruned.** The newest five are kept at startup, so the folder no longer grows
  without bound over a long session.
- **The preview follows the program picture.** Changing the program scene or ending a transition
  forces a fresh composition, so the preview no longer keeps the last blended frame. Resizing the
  preview dock also redraws it at the new size.
- **TikTok and Link memory stay bounded.** The LIVE event queue, gift-image textures, remembered
  failed image URLs and concurrent image downloads are capped, and Link discovery remembers a
  bounded set of names instead of every name it has heard.
- **Dependencies are current.** The Rust dependency set was updated (random-number,
  system-information and Windows bindings among them), with the Windows crates kept on one
  generation. The media, multitrack and transition tests now wait for the engine instead of sleeping
  a fixed time, so a loaded build machine no longer reports a product failure.

## Upgrading

Install 1.1.1 over 1.1.0; settings, profiles, scenes and plugins are kept. Ferrous Link is still
protocol v4, so a 1.1.0 PC and a 1.1.1 PC can connect without re-pairing. Both PCs should run the
same build to have the same fixes and behaviour.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.1.1-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.1.1-Setup.exe --repo KelboLive/FerrousStudio
```

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the
  virtual camera source, the OBS plugin host and the example plugin.
- The same two-PC setup is used daily (an RTX 4070 Ti SUPER sending over Ferrous Link to an
  RTX 2070 SUPER): GPU compositing, game capture, zero-copy NVENC recording, the replay buffer, the
  vertical canvas and Ferrous Link.
- Hardware-dependent paths still need real testing: 4K Links, AMD and Intel Links, GoXLR and TikTok
  hardware, and VST3 plugin editors. The detailed work log is in `docs/PROGRESS.md`.

Ferrous Studio is licensed under GPL-3.0-or-later. The TikTok LIVE dock is derived from the GPL-3.0
StreamLabsTikTokStreamKeyGenerator; the bundled FFmpeg GPL build is GPL-licensed; its exact source is
listed in [`docs/FFMPEG_SOURCE.md`](FFMPEG_SOURCE.md) and in the repository.
