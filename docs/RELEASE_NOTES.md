# Ferrous Studio 1.0.3

A security and polish release. Ferrous Link's PIN handshake is now a password-authenticated key
exchange, the Advanced layout is calmer, and the app is easier to drive with a keyboard.

Download **FerrousStudio-1.0.3-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

Upgrading from 1.0.2: install over it; settings, profiles, scenes and plugins are kept.

> [!IMPORTANT]
> **Ferrous Link changed its protocol.** Install 1.0.3 on **both** PCs. A 1.0.2 peer gets the
> existing "different version" message and will not connect. There is no fallback to the old PIN
> handshake, because falling back would bring its offline-guessing weakness back.

## Security

- **Ferrous Link protocol v4: SPAKE2 instead of the PIN verifier.** The old handshake sent a value
  that let anyone who captured one connection try every PIN offline; a 4-digit PIN was 10,000
  SHA-256 operations. v4 runs SPAKE2 (the ristretto255 suite of `pakery-spake2`) with the PIN and
  the whole `Hello` as associated data. No offline-verifiable value is sent, a guess needs a live
  handshake, and fresh ephemeral secrets per connection give forward secrecy. The confirmation MACs
  are verified both ways before any video or audio, so a changed `Hello` or mismatched peer fails.
- **Downgrade refusal.** A receiver with a PIN refuses an unencrypted sender.
- **Bounded handshakes.** Messages are capped at 64 KB; a failed OS random generator stops the link
  instead of reusing a key; one source IP is limited to 12 handshake attempts per 10 seconds.
- **Short PINs are flagged**, and the Pairing PIN field can generate a random 12-character code.
- The new [`docs/LINK_THREAT_MODEL.md`](https://github.com/KelboLive/FerrousStudio/blob/main/docs/LINK_THREAT_MODEL.md)
  and [`docs/LINK_PROTOCOL_V4.md`](https://github.com/KelboLive/FerrousStudio/blob/main/docs/LINK_PROTOCOL_V4.md)
  describe the threats, the wire flow and the tests.

## A calmer Advanced layout

- **One Project menu** for profiles and scene collections. The **Edit** menu is gone: Transform
  lives in a source's right-click menu, and Settings is in **File**, the ⚙ button and **Ctrl+,**.
- **Controls** shows Record and Stream first, then Settings/Recordings. Replay, the virtual camera
  and Studio Mode sit in a collapsed **More** row that opens itself while one of them is running.
- **Settings** shows the five everyday tabs (General, Stream, Recording, Video, Audio); Hotkeys,
  Ferrous Link and Advanced are under **More**. Search still finds every setting.
- **View → Focus mode** closes every other panel so the picture and the record/stream buttons have
  the window.
- **Source rows** show the eye always, and the lock and vertical-canvas toggles on the selected or
  hovered row. Scenes and Sources use words (Add, Remove, Rename) instead of lone symbols.
- The GPU switches moved under **Settings → Video → Advanced rendering**, and the replay-buffer
  options are collapsed, so both tabs open on the settings most people change.

## Accessibility

- **Visible keyboard focus** on buttons, checkboxes, drop-downs and the hand-painted Record/Stream
  buttons, source rows, Add Source tiles, theme cards and mixer faders. Tab and Shift+Tab move
  through them.
- **Source rows** open Properties with Enter, toggle visibility with Space, and move with the arrow
  keys. A focused mixer fader changes by 0.5 dB per arrow press; Home returns to 0 dB.
- **Settings** focuses its search box when it opens, Enter jumps to the first match, and Esc closes
  without applying.
- Screen readers get a name, role and state for source rows, Add Source tiles, theme cards and
  faders through AccessKit.

## Ferrous Link and performance

- The receiver no longer copies the received payload a second time before decoding, and skips
  pointless queue work when its encoder queue is full.
- An uncapped **preview is limited to 30 fps while recording or streaming** by default, halving the
  preview readback without touching the recorded or streamed picture. Turn it off under
  View → Preview.
- The **Performance Monitor** forgets removed sources instead of keeping their histories.
- The receiver stops cleanly when the Link is removed or the app closes.

## Added

- **Save diagnostics**: Help → Save diagnostics writes a zip with the log, settings (passwords,
  stream keys and PINs removed), monitors, encoder results and recent crash reports, ready to
  attach to a bug report.

## Under the hood

- `tools/release.py winget-pr` opens the winget-pkgs pull request from the prepared manifest, and
  GitHub issue forms make bug reports easier to act on.
- The Link end-to-end suite runs one process per test and is much faster in CI.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.0.3-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.0.3-Setup.exe --repo KelboLive/FerrousStudio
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
