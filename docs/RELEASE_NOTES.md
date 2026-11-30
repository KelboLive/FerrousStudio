# Ferrous Studio 1.0.2

A small update on top of [1.0.1](https://github.com/KelboLive/FerrousStudio/releases/tag/v1.0.1):
Ferrous Studio can now tell you when a newer release exists, and reinstalling no longer leaves
duplicate Windows Firewall rules behind.

Download **FerrousStudio-1.0.2-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

Upgrading from 1.0.1: install over it; settings, profiles, scenes and plugins are kept.

## New

- **Update check.** Ferrous Studio asks GitHub for the latest release shortly after it starts and
  shows a small notice with a button that opens the new release when one exists. Nothing about you
  or this PC is sent. Turn it off with **Settings → General → Check for updates at startup**;
  **Help → Check for updates…** runs it on demand.

## Fixed

- **Reinstalling or upgrading no longer adds another firewall rule.** The installer replaces its
  Ferrous Link rule instead of adding a copy each time.

## Under the hood

- A weekly `cargo deny check advisories` run watches for RustSec advisories between releases.
- `tools/release.py` automates the version bump, the winget manifest update and the release tag.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.0.2-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.0.2-Setup.exe --repo KelboLive/FerrousStudio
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
