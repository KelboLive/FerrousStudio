# Known issues

What doesn't work yet, or hasn't been proven, in Ferrous Studio 1.3. If you hit something that isn't here, please
[report it](https://github.com/KelboLive/FerrousStudio/issues).

## Installing

- **Windows may warn you the first time.** The app isn't signed with a paid certificate. Choose **More info**, then
  **Run anyway**. [SECURITY.md](../SECURITY.md) shows how to check that your download is the real one.
- **Older than Windows 10 version 1903 won't work.** Screen capture needs a Windows feature that arrived with it.
- **Version 1.3.0 and older can't update from inside the app.** They say the update's signature is wrong, because the key
  for it was replaced in 1.3.1. Download the new version by hand once. 1.3.1 tells you about a new version, but you install
  it yourself.

## Not tried yet

Ferrous Studio is developed on Windows 11 with NVIDIA RTX cards. These should work, but nobody has confirmed it:

- AMD and Intel graphics cards, for drawing and for encoding.
- Windows 10.
- Laptops with two graphics chips. If a game shows up black, set Ferrous Studio to use the same chip as the game in
  Windows' **Graphics settings**.
- Recording or streaming in 4K at 60 fps.
- The virtual camera in other apps.
- The new hotkeys in a real game. They are built to work in a game and while Ferrous Studio is hidden in the tray.
- **Rehearse** with a real microphone and webcam. What counts as too quiet or too dark is an estimate, so Eric may speak up
  too early or too late.
- Hours of streaming over Ferrous Link with the newest timing fixes. They were checked with recordings of about two minutes.
- **Update now** on a real release. 1.3.2 is the first version that has it, so the first real update with it is the next one.
  If it fails, the old version opens again; download the installer and run it over the old version.

If you use one of these, a note on how it went really helps. [HARDWARE.md](HARDWARE.md) has the full list.

## Limits

| Area | What to know |
|---|---|
| HDR | HDR screens are converted to normal colors as they are captured. You can't record or stream in HDR. |
| Virtual camera | Windows 11 only. Install it once from **Tools → Install Virtual Camera…**. Older apps that only look for DirectShow cameras won't see it. |
| OBS plugins | Plugin **sources** can run if OBS 30, 31 or 32 is installed. Plugin filters and panels don't work. |
| Browser sources | All pages together may use half of your PC's memory, 8 GB at most. A page that needs more crashes and is started again, so it can't take the PC down with it. |
| Browser GPU handoff | An experimental switch, off by default. It takes work off the processor while you record: about half a core less on the PC it was measured on, with the same picture and hardly more work for the graphics card. It hasn't been measured with a game running or with scenes imported from OBS. If it can't start, the source goes back to the normal way by itself. Turning it on for the whole collection skips sources that match their size to the canvas. |
| Other encoders than NVIDIA's | They work through FFmpeg, so each picture is copied through memory. That costs more than on NVIDIA. |
| AV1 | Recording in AV1 needs MKV, MP4 or fragmented MP4. Replay clips use HEVC or H.264 instead. |
| Twitch | Only takes H.264. Ferrous Studio warns you before you go live with something else. |
| Ferrous Link | Use the same version on both PCs. Without a PIN, anyone on your network can watch. Only **Your whole picture** is encoded straight on an NVIDIA card; a single source or scene goes through FFmpeg. The sound can be a few hundredths of a second behind the picture. |
| Ferrous Link and the mouse pointer | On **Lowest delay**, moving the mouse over a still screen sends a whole new picture each time. The receiving PC works harder while you move it: 15 to 20 % of an RTX 2070 SUPER, against 1 to 2 % when nothing moves. |
| Fast screens | 60 pictures a second only fit evenly into 120, 180, 240, 360 and 480 Hz. At 144 or 165 Hz the steps still differ a little. |
| Hotkeys | They don't work in a game that runs as administrator unless Ferrous Studio does too. Mouse buttons can't be hotkeys. |
| Rehearse | It tests your PC, not your internet connection. A site may compress your picture once more. |
| Stream Deck and similar | The common requests work: scenes, sources, mute, volume, recording, streaming, replay and Studio Mode. [The full list](REMOTE.md). |
| TikTok LIVE | Broadcasting needs a Streamlabs account linked to your TikTok and LIVE access. Chat can watch any username. Replies are copied and opened on TikTok; the dock does not send or moderate messages. Pins and question status are local. Earnings are estimates. |

## Things that look wrong but aren't

- **The preview slows down behind a game.** It drops to 30 fps when another window is in front, and stops when the window
  is completely covered, to leave the graphics card to your game. Your stream and recording don't change. You can turn the
  first one off under **View → Preview**.
- **Your video skips pictures while you play.** A game that uses all of the graphics card leaves nothing for anyone else.
  Turn on **Settings → Video → Let Ferrous Studio go first on the graphics card**, and limit the game's frame rate a
  little.
- **Some games can't be captured as a window or a game.** Use **Display Capture** instead.
- **The microphone in the top bar only shows while you are live or recording.**
- **A soundboard pad can lag on its first press.** The first time a pad plays a sound file, the file is
  decoded before it can play, so a long file delays the sound for a moment. After that it's cached and
  plays at once.
