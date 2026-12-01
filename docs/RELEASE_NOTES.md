# Ferrous Studio 1.1.0

The full Ferrous Studio source is back in one piece. This release combines the newer, faster feature
set — GoXLR, Soundboard, the TikTok LIVE dock and chat, Bloodmoon, native Link decoding, HDR capture
— with the security, accessibility and release work from the 1.0.2–1.0.3 line.

Download **FerrousStudio-1.1.0-Setup.exe** and run it (Windows 10 1809 or later, 64-bit).
Everything it needs is included: FFmpeg, the virtual camera, the OBS plugin host and the example
plugin. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

Upgrading from 1.0.x: install over it; settings, profiles, scenes and plugins are kept.

> [!IMPORTANT]
> **Ferrous Link changed its protocol.** Install 1.1.0 on **both** PCs. A 1.0.x peer gets the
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
- A weekly cargo-fuzz job runs the framing, `Hello`, discovery, AEAD, codec-header and PAKE parsers
  under libFuzzer. The threat model and wire flow are in `docs/LINK_THREAT_MODEL.md` and
  `docs/LINK_PROTOCOL_V4.md`.

## Back in this build

- **TikTok LIVE dock and chat.** Sign in, create this stream's room with its title, category and
  mature flag, hand the room's server and key to Start Streaming, then show chat, gifts, follows and
  live numbers in a dock.
- **Soundboard.** Pads with your own audio files, OneShot/Loop/Hold playback, per-pad volume and
  colour, global hotkeys, ducking, and original starter sounds synthesized for Ferrous Studio.
- **GoXLR / GoXLR Mini.** Detected by its Windows device names; System/Game/Chat/Music/Sample and
  the Chat Mic become their own mixer channels with faders, mute, filters, tracks and monitoring.
- **Bloodmoon** theme effects, **HDR capture**, native Link decoding, GPU ring buffers, TS demux and
  the later camera/media/output optimizations.

## A calmer Advanced layout

- **One Project menu** for profiles and scene collections. The **Edit** menu is gone: Transform
  lives in a source's right-click menu, and Settings is in **File**, the ⚙ button and **Ctrl+,**.
- **Controls** shows Record and Stream first, then Settings/Recordings. Replay, the virtual camera
  and Studio Mode sit in a collapsed **More** row that opens itself while one of them is running.
- **Settings** shows the five everyday tabs (General, Stream, Recording, Video, Audio); Hotkeys,
  Ferrous Link and Advanced are under **More**. Search focuses on open, Enter jumps to the first
  match, and Esc closes without applying.
- **View → Focus mode** closes every other panel so the picture and the record/stream buttons have
  the window.
- The GPU switches moved under **Settings → Video → Advanced rendering**, and the replay-buffer
  options are collapsed.

## Accessibility

- **Visible keyboard focus** on buttons, checkboxes, drop-downs, the hand-painted Record/Stream
  buttons, source rows, Add Source tiles, theme cards and mixer faders. Tab and Shift+Tab move
  through them.
- **Source rows** open Properties with Enter, toggle visibility with Space, and move with the arrow
  keys. A focused mixer fader changes by 0.5 dB per arrow press; Home returns to 0 dB.
- Screen readers get a name, role and state for source rows, Add Source tiles, theme cards and
  faders through AccessKit.

## Also new since 1.0.0

- **Save diagnostics**: Help → Save diagnostics writes a zip with the log, settings (passwords,
  stream keys and PINs removed), monitors, encoder results and recent crash reports.
- **Update check**: Ferrous Studio asks GitHub for the latest release at startup and shows a notice
  with a **Get x.y.z** button; Help → Check for updates runs it on demand.
- **Idle Links no longer keep the compositor awake.** A Program Link with no receiver and a
  zero-copy Hardware Link's GPU encoder are only fed while something is actually watching, so an
  idle Ferrous with the preview hidden drops to capture-only GPU use.

## Verifying the download

```powershell
Get-FileHash -Algorithm SHA256 .\FerrousStudio-1.1.0-Setup.exe
Get-Content .\SHA256SUMS
gh attestation verify .\FerrousStudio-1.1.0-Setup.exe --repo KelboLive/FerrousStudio
```

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the
  virtual camera source, the OBS plugin host and the example plugin.
- Tested daily on a two-PC setup (RTX 4070 Ti SUPER sending over Ferrous Link to an RTX 2070 SUPER):
  GPU compositing, game capture, zero-copy NVENC recording, the replay buffer, the vertical canvas
  and Ferrous Link.
- Not yet run on real hardware in this build environment: VST3 editors, the D3D12/Vulkan Video
  encoders, AMD/Intel zero-copy encoding, GoXLR device control and the TikTok LIVE flow.

Ferrous Studio is licensed under GPL-3.0-or-later. The TikTok LIVE dock is derived from the GPL-3.0
StreamLabsTikTokStreamKeyGenerator; the bundled FFmpeg GPL build is GPL-licensed; its exact source is
listed in `ffmpeg/SOURCE.md` and in the repository.
