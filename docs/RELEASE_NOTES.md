# Ferrous Studio 1.2.0

A new look, a much lighter preview, and a lot of small things that were in the way.

## What's new

- **Redesigned from top to bottom.** Every panel, menu and settings page shares one look, with colored icons and plain
  words. If you know OBS, you'll know your way around.
- **One top bar** with the menus, search, how long you've been live, and your microphone. Prefer the normal Windows bar?
  Turn off **Settings → General → One top bar**.
- **See a source before you add it,** live and with its settings.
- **Undo covers more,** including volumes and panels you closed, and it tells you what it took back.
- **Eric,** the helper, checks your setup before you go live and takes you straight to what needs fixing.
- **TikTok LIVE** has calmer panels with your profile picture, and chat shows the real gift pictures.
- **Three stingers to use right away,** with sound.

## Easier on your PC

With the preview on, Ferrous Studio now uses **under 1 % of the graphics card** in Task Manager, measured on an RTX 4070 Ti
SUPER. Studio Mode, Multiview and transitions stay on the graphics card, and the preview stops when another window covers
it. Your stream and recordings don't change.

Browser sources are lighter too: a dozen of them need less than half the memory.

When a game takes the whole graphics card and your video starts skipping pictures, Ferrous Studio now tells you and says
what helps.

## Fixed

- H.264 on NVIDIA cards could stop after two pictures and leave a Ferrous Link black. A Link whose encoder stops now starts
  again by itself.
- Game Capture kept starting over with games that show their frame rate in the window title.
- Browser sources could use up your PC's memory.
- Sound from a scene you were only preparing in Studio Mode could be heard on stream.
- Desktop sound could go silent with Voicemeeter and similar devices.
- Some file types could record without sound, or not start at all.
- Replay clips couldn't be saved with an AV1 encoder.

[Everything that changed](https://github.com/KelboLive/FerrousStudio/blob/v1.2.0/CHANGELOG.md)

## Download

| File | What it is |
|---|---|
| `FerrousStudio-1.2.0-Setup.exe` | The installer. Pick this if you're not sure |
| `FerrousStudio-1.2.0-portable-win64.zip` | No installer: unzip it and run `Ferrous Studio.exe` |

The app isn't signed, so Windows may warn you the first time: choose **More info**, then **Run anyway**. `SHA256SUMS` lets
you check your download.

**Updating:** install it over the old version, or replace the files of the portable version. Settings, scenes and plugins
stay. If you use Ferrous Link, update both PCs.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.

## Good to know

It is tested on NVIDIA RTX cards with Windows 11. AMD and Intel cards and Windows 10 should work, but nobody has tried them
yet. See the [known issues](https://github.com/KelboLive/FerrousStudio/blob/v1.2.0/docs/KNOWN-ISSUES.md).
