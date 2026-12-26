<div align="center">

<img src="docs/icon.png" width="96" alt="">

# Ferrous Studio

**Record your screen and go live on Windows. Free and open source.**

Familiar if you know OBS, with vertical video, TikTok LIVE, a soundboard and two-PC streaming built in.
No account needed. No ads. No tracking.

[**Download**](https://github.com/KelboLive/FerrousStudio/releases/latest) &nbsp;|&nbsp; [User guide](docs/GUIDE.md) &nbsp;|&nbsp; [All features](docs/FEATURES.md) &nbsp;|&nbsp; [Report a problem](https://github.com/KelboLive/FerrousStudio/issues)

![Ferrous Studio's main window: the preview, scenes, sources, audio mixer and controls](docs/screenshot.png)

</div>

> The picture shows the new design, which is still being tested. The current release, 1.1.6, looks different.

## What it does

- **Record and stream.** MKV or MP4 recordings, a replay buffer, and streaming to one or several places at once.
- **Make vertical video.** A second 9:16 canvas with its own layout for TikTok, Shorts and Reels, next to your normal one.
- **Run a TikTok LIVE.** Chat, gifts and follows sit in their own panels.
- **Mix your sound.** Separate levels for each source, 6 tracks, noise removal, VST3 effects and a soundboard.
- **Capture games safely.** Nothing is injected into the game.
- **Use two PCs.** Ferrous Link sends picture and sound from your gaming PC to your streaming PC over your home network.
- **Arrange it your way.** Drag, resize or float the panels, and save your layouts.

## Your privacy

**What you capture stays on your PC until you choose to send it somewhere.**

- **Nothing is collected.** No account, no ads, no usage tracking, and crash reports are never sent for you.
- **Your files are yours.** Recordings, scenes and settings are saved on your PC and never uploaded.
- **Your camera, mic and screen are only shared when you share them:** by going live, or by sending them to your other PC.
- **It does go online for a few things.** It asks GitHub whether there is a new version, which you can turn off, and it
  connects to the services you use, such as Twitch or TikTok.

The [privacy page](PRIVACY.md) lists every connection the app makes, and the code is here for anyone to check.

## Coming from OBS

- Import your OBS scene collections.
- Stream Deck, Touch Portal and Streamer.bot connect the way they do to OBS.
- Some OBS plugin sources work, using your installed copy of OBS. OBS plugin filters don't yet.

## Install

1. Download the **portable zip** from the [latest release](https://github.com/KelboLive/FerrousStudio/releases/latest).
2. Extract it to a folder of its own.
3. Run `ferrous.exe` in that folder.

FFmpeg is included. The app isn't signed, so Windows may warn you the first time: choose **More info**, then **Run anyway**.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.
The virtual camera needs Windows 11.

New here? The [user guide](docs/GUIDE.md) starts with your first recording.

## What has been tested

Ferrous Studio is developed and tested on NVIDIA RTX cards, where it encodes video directly on the graphics card.
AMD and Intel encoders are included but have not been tested on real hardware yet. The
[known issues](docs/KNOWN-ISSUES.md) and [tested hardware](docs/HARDWARE.md) lists have the details.

Uses about as much of your graphics card as OBS: under 1% in Task Manager with the preview on, tested on an
RTX 4070 Ti SUPER. This is in the newest test builds, and not in 1.1.6 yet.

## Build it yourself

You need [Rust](https://rustup.rs) with the Visual Studio C++ Build Tools, and
[FFmpeg](https://github.com/BtbN/FFmpeg-Builds/releases) on your `PATH`.

```powershell
git clone https://github.com/KelboLive/FerrousStudio.git
cd FerrousStudio
cargo run --release -p ferrous
```

[CONTRIBUTING.md](CONTRIBUTING.md) covers tests and pull requests, [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) how
the code fits together, and [docs/](docs/README.md) everything else. To try the newest test build instead, sign in to
GitHub, open **Actions**, then **Windows build**, and download `FerrousStudio-windows-x64` from a recent run.

## License

[GPL-3.0-or-later](LICENSE). The TikTok LIVE panel is derived from
[StreamLabsTikTokStreamKeyGenerator](https://github.com/Loukious/StreamLabsTikTokStreamKeyGenerator). Ferrous Studio
contains no OBS code and is not affiliated with the OBS Project or TikTok.
