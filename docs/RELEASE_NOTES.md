# Ferrous Studio 1.3.2

Practice a stream before you go live, smoother video, and updates you can install from inside the app.

## New

- **Rehearse.** Pretend to be live for 30 seconds, then watch it the way your viewers would. Nothing goes online. Eric
  points out what is wrong, like a game that drowns out your voice or a dark webcam, and fixes what he can in one click.
- **Update now.** From this version on, Ferrous Studio can download and install the next one for you. Nothing happens
  until you click, and never while you are live or recording.
- **No more recording the wrong picture.** If only your vertical picture is on screen but the landscape one would go out,
  Ferrous Studio shows you both and asks.
- **Clock source:** the time, a countdown or a stopwatch.
- **Hotkeys for everything:** every scene, source, channel and sound is listed, with push to talk. Your game gets the keys
  too.
- **Recording markers:** press **Add Marker** while you record, name them, and get chapters for YouTube.
- **Pause, restart and move through** your media sources.
- **Invert and Sharpen** filters.
- **Bigger TikTok gift moments,** with the time left and how many gifts are waiting.

## Better

- **Smoother motion on fast monitors.** If yours runs above 120 Hz, captured motion stuttered slightly. At 180, 240,
  360 and 480 Hz it is now even, and at 144 and 165 Hz it is closer.
- **A busy TikTok LIVE chat uses much less of your graphics card.**
- **The stream volume advice keeps up with you.** It follows the last 30 seconds, so you can see what a change did.
- **Cleaner sound** from 44.1 kHz devices, and about a fifth less network for new **Lowest delay** links.

## Fixed

- **Recordings keep their last moments.** On NVIDIA cards the picture ended about a fifth of a second early, and stopping
  took a second too long.
- **Picture and sound line up, from start to end.** On NVIDIA cards they could start slightly apart and slip further when
  the graphics card was busy.
- **Display, window and game capture no longer freeze** on a still picture, which could happen on screens without HDR,
  and no longer skip a picture when two changes come close together.
- **Ferrous Link no longer stutters for a few seconds now and then.** The receiving PC skipped pictures whenever the two
  PCs' clocks drifted past each other, and in vertical recordings when both canvases were drawn.
- **Short recordings keep their sound.** One stopped in its first five seconds or so could be silent.
- **Interrupted recordings are joined again reliably,** vertical ones too.
- **TikTok LIVE chat no longer bounces** when a room is busy, and nothing is missed while the app is minimized.
- **Browser sources no longer get stuck on an old page** after you change something.

[Everything that changed](https://github.com/KelboLive/FerrousStudio/blob/v1.3.2/CHANGELOG.md)

## Download

| File | What it is |
|---|---|
| `FerrousStudio-1.3.2-Setup.exe` | The installer. Pick this if you're not sure |
| `FerrousStudio-1.3.2-portable-win64.zip` | No installer: unzip it and run `Ferrous Studio.exe` |

The app isn't signed, so Windows may warn you the first time: choose **More info**, then **Run anyway**. `SHA256SUMS` lets
you check your download.

**Updating:** install it over the old version, or replace the files of the portable version. There is no need to uninstall
first. Settings, scenes and plugins stay. If you use Ferrous Link, update both PCs.

**On 1.3.0 or older?** Those versions can't read the new update feed and say its signature is wrong. Download this one by
hand once.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.

## Good to know

It is tested on NVIDIA RTX cards with Windows 11. AMD and Intel cards and Windows 10 should work, but nobody has tried them
yet. See the [known issues](https://github.com/KelboLive/FerrousStudio/blob/v1.3.2/docs/KNOWN-ISSUES.md).
