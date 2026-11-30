# Ferrous Studio 1.0.1

A patch release on top of [1.0.0](https://github.com/KelboLive/FerrousStudio/releases/tag/v1.0.0),
with two user-visible fixes and a refreshed, reproducible build.

Download **FerrousStudio-1.0.1-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

Upgrading from 1.0.0: install over it; settings, profiles, scenes and plugins are kept.

## Fixed

- **Free disk space in the Performance Monitor**: on Windows the watched path resolved to a
  `\\?\C:\...` verbatim form that never matched a drive, so the figure was always missing. It now
  shows the space on the recorded folder's disk.
- **Ferrous Link discovery with several instances**: the discovery listener is shared by every
  process on the PC (SO_REUSEADDR + loopback multicast), so a second instance no longer loses the
  sender list. Connecting to an explicit address no longer starts the listener at all.

## Under the hood

- Dependencies updated to current releases (sysinfo 0.40, sha2 0.11, base64 0.23, wry 0.58,
  parking_lot 0.13, getrandom 0.4, …); `windows-core` stays on 0.62 to match the `windows` crate.
- Every release now publishes `SHA256SUMS` and GitHub build provenance; CI pins Rust, FFmpeg and
  every action, and runs formatting, clippy, `cargo deny`, rustdoc, actionlint and a Markdown link
  check alongside the tests.
- Internal structure was split into focused modules (no behaviour change).

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.0.1-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.0.1-Setup.exe --repo KelboLive/FerrousStudio
```

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the
  virtual camera source, the OBS plugin host and the example plugin.
- Tested daily on a two-PC setup (RTX 4070 Ti SUPER sending over Ferrous Link to an RTX 2070 SUPER):
  GPU compositing, game capture, zero-copy NVENC recording, the replay buffer, the vertical canvas
  and Ferrous Link.
- Not yet run on real hardware in this build environment: VST3 editors, the D3D12/Vulkan Video
  encoders and AMD/Intel zero-copy encoding.

The full feature list and screenshots are in the
[1.0.0 release notes](https://github.com/KelboLive/FerrousStudio/releases/tag/v1.0.0).

Ferrous Studio is licensed under GPL-2.0-or-later. The bundled FFmpeg GPL build is GPL-licensed;
its exact source is listed in `ffmpeg/SOURCE.md` and in the repository.
