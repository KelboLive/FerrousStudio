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
