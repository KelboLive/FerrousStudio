<div align="center">

<img src="docs/icon.png" width="96" alt="">

# Ferrous Studio

**Record your screen and go live on Windows. Free and open source.**

Familiar if you know OBS, with vertical video, TikTok LIVE, a soundboard and two-PC streaming built in.
No account needed. No ads. No tracking.

[**Download**](https://github.com/KelboLive/FerrousStudio/releases/latest) &nbsp;|&nbsp; [User guide](docs/GUIDE.md) &nbsp;|&nbsp; [All features](docs/FEATURES.md) &nbsp;|&nbsp; [Report a problem](https://github.com/KelboLive/FerrousStudio/issues)

![Ferrous Studio while live and recording: the preview, scenes, sources, audio mixer and controls](docs/screenshot.png)

</div>

## What it does

- **Record and stream.** MKV or MP4 recordings, chapter markers, a replay buffer, and streaming to one or several places at once.
- **Make vertical video.** A second 9:16 canvas with its own layout for TikTok, Shorts and Reels, next to your normal one.
- **Run a TikTok LIVE.** Chat, gifts and follows sit in their own panels. Watch any LIVE by username, pause to read, and manage questions and gift thank-yous from the chat dock.
- **Practice before you go live.** Rehearse records 30 seconds that never leave your PC, plays them back the way viewers
  would see them, and points out what is wrong.
- **Mix your sound.** Separate levels for each source, 6 tracks, noise removal, VST3 effects and a soundboard.
- **Capture games safely.** Nothing is injected into the game.
- **Use two PCs.** Ferrous Link sends picture and sound from your gaming PC to your streaming PC over your home network.
- **Arrange it your way.** Drag, resize or float the panels, and save your layouts.
- **Stay out of your game's way.** Under 1% of the graphics card with the preview on, measured in Task Manager on an
  RTX 4070 Ti SUPER.

## Your privacy

**What you capture stays on your PC until you choose to send it somewhere.**

- **Nothing is collected.** No account, no ads, no usage tracking, and crash reports are never sent for you.
- **Your files are yours.** Recordings, scenes and settings are saved on your PC and never uploaded.
- **Your camera, mic and screen are only shared when you share them:** by going live, or by sending them to your other PC.
- **It does go online for a few things.** It asks GitHub whether there is a new version, which you can turn off, and
  installs one only when you click **Update now**. It also connects to the services you use, such as Twitch or TikTok.

The [privacy page](PRIVACY.md) lists every connection the app makes, and the code is here for anyone to check.

## Coming from OBS

- Import your OBS scene collections and settings.
- Stream Deck, Touch Portal and Streamer.bot connect the way they do to OBS. [What works](docs/REMOTE.md).
- Some OBS plugin sources work, using your installed copy of OBS. OBS plugin filters don't yet.

## Install

1. Download **`FerrousStudio-…-Setup.exe`** from the [latest release](https://github.com/KelboLive/FerrousStudio/releases/latest)
   and run it.
2. Windows may warn you, because the app isn't signed: choose **More info**, then **Run anyway**.

FFmpeg is included. Rather not install anything? Download the **portable zip**, extract it to a folder of its own and run
`Ferrous Studio.exe`.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.
The virtual camera needs Windows 11.

Updating? Click **Update now** when the app offers a new version, or run the new installer over the old one. Your settings
and scenes stay.

New here? The [user guide](docs/GUIDE.md) starts with your first recording.

## What has been tested

Ferrous Studio is developed on Windows 11 with NVIDIA RTX cards, where it encodes video directly on the graphics card.
AMD and Intel cards and Windows 10 should work, but nobody has tried them yet. If you do, please
[tell us how it went](https://github.com/KelboLive/FerrousStudio/issues). The lists of [known issues](docs/KNOWN-ISSUES.md)
and [tested hardware](docs/HARDWARE.md) have the details.

## Build it yourself

You need [Rust](https://rustup.rs) with the Visual Studio C++ Build Tools, and
[FFmpeg](https://github.com/BtbN/FFmpeg-Builds/releases) on your `PATH`.

```powershell
git clone https://github.com/KelboLive/FerrousStudio.git
cd FerrousStudio
cargo run --release -p ferrous
```

[Contributing](CONTRIBUTING.md) covers the checks and pull requests, [Architecture](docs/ARCHITECTURE.md) how the code
fits together, and [docs/](docs/README.md) everything else.

To try the newest test build, sign in to GitHub, open **Actions**, then **Windows build**, and download
`FerrousStudio-windows-x64` from a recent run.

## License

[GPL-3.0-or-later](LICENSE). The TikTok LIVE panel is derived from
[StreamLabsTikTokStreamKeyGenerator](https://github.com/Loukious/StreamLabsTikTokStreamKeyGenerator). One small part, which draws
the mouse pointer in the second display capture method, is adapted from [OBS Studio](https://github.com/obsproject/obs-studio).
[Third-party notices](THIRD-PARTY-NOTICES.md) list everything. Ferrous Studio is not affiliated with the OBS Project,
Streamlabs or TikTok.
