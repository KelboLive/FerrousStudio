# Ferrous Studio 1.1.6

Ferrous Studio 1.1.6 finishes the interface-style move, keeps a still Ferrous Link nearly idle,
adds X3D-aware CPU placement and lets the uninstaller clean up your data.

## Interface styles and shell

- **Graphite**, **Studio Glass** and **Broadcast** are the only styles; the old ten themes are
  gone. Thunderhead, Vapor, Synthwave, Aurora, Nebula, Sakura, Rainfall and Neon Noir migrate to
  **Studio Glass**; AMOLED and Bloodmoon go to **Broadcast**; Ember goes to **Graphite**. A
  migrated glass profile with glass effects off becomes **Full**, so the style actually shows.
- The shell now has visible tab bars on every dock, a glass film with lavender hairlines, tinted
  top and status bars, a rounded preview with PROGRAM/fps badges, the concepts' controls order and
  vertical mixer strips with M/S tags, a dB scale and gradient meters. Fresh profiles start with
  the vertical strips; existing profiles keep their choice.

## Ferrous Link

- A hardware Link holds an unchanged picture instead of re-encoding it, so a static scene costs
  almost no GPU. A keyframe is still sent about once a second while the scene is still (and when a
  receiver connects), so late joiners get the picture.
- JPEG and Lossless Links run their encoding workers on the frequency CCD on a Ryzen X3D. The
  hardware **Gaming** preset sets P5 and 40 Mbps in one click.

## X3D CPU placement

- **Settings → Video → Advanced rendering → CPU placement (X3D)** has **Auto**, **Always** and
  **Off**. Auto confines Ferrous and its child processes to the frequency CCD while a fullscreen
  game is focused, then restores all cores; Always keeps it there; Off leaves affinity alone. The
  split is detected from the L3 cache topology.

## Uninstaller

- The uninstaller offers to remove settings, scenes, profiles, sounds, WebView2 data, caches,
  logs, old Ferrous/Ember folders and temp scratch. Recordings are never removed. A silent
  uninstall keeps data unless `/CLEAN=1` is passed.

## Upgrading

Install the new build over the current one; settings, profiles, scenes and plugins are kept, and
old theme ids are rewritten to the current style in the saved profile.

# Ferrous Studio 1.1.5

Ferrous Studio 1.1.5 is the interface-styles release. The old theme list is gone; the three design
concepts are now the only styles, and each one is a complete look.

- **Graphite** — the neutral, pro-grade dark.
- **Studio Glass** — translucent panels over static glows.
- **Broadcast** — the high-contrast console look.

Settings → General previews the style as you click and keeps it when you press OK. The previous theme
ids migrate to the closest new style, so saved settings keep working. Studio Glass offers Solid, Frosted
and Full glass over the static backdrop; the backdrop no longer drifts, rains or twinkles, and the
system typography (Segoe UI / Semibold / Consolas with an egui fallback) and monochrome vector icons are
in.

Download **FerrousStudio-1.1.5-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

## UI

- **Three interface styles**: Graphite, Studio Glass and Broadcast, replacing the old ten themes.
- **Studio Glass** panel styles: Solid, Frosted and Full glass; Full adds the light sheen and bright
  edge over the static backdrop.
- **Static backdrops**: Studio Glass paints its glows once and holds; the animated backgrounds are
  gone, so an idle window stops repainting for the backdrop.
- **System typography**: Segoe UI / Semibold / Consolas from the OS with an egui fallback, one type
  scale for the whole app.
- **Vector icons**: monochrome shapes drawn with the egui shape tessellator; no icon font, no texture.
- Buttons, toolbars and source menus use the vector icons; the source context menu leads with Raise /
  Lower.

## Performance

- **No animated backdrop**: an idle window no longer schedules backdrop animation repaints, and the
  weather, gore and moving-background effects are gone with the old themes.

## Upgrading

Install 1.1.5 over 1.1.4; settings, profiles, scenes and plugins are kept. Saved theme ids migrate to
the closest of the three new styles.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.1.5-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.1.5-Setup.exe --repo KelboLive/FerrousStudio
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
