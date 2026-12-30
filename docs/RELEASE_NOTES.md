# Ferrous Studio 1.3.0

A rebuilt TikTok LIVE chat dock, browser sources that can draw straight from the graphics card, and sharper pictures on NVIDIA cards.

## What's new

- **TikTok LIVE chat, rebuilt.** Grouped dark menus on every message, a username and recent-account switcher, reading
  anchors and Resume live. Questions can be answered, dismissed or restored. Gift spotlights are illustrated, with
  adjustable durations and Thanked, Later and Skip actions, and the receipt stays in chat when you skip one. Composer
  shortcuts open gifts and chat options, including the repost reminder. Counters keep steady widths, and earnings are
  labeled as estimates. The dock defaults to a compact three-counter header; the expanded graph and supporters stay
  available from Chat options.
- **Large gifts get a card of their own.** The sender, the real gift art, the diamond value, and Thanked/Later buttons,
  easing into the chat receipt when it leaves. The viewer, diamond and earnings counters stay above it.
- **Chat arrives smoothly.** Messages and gift cards expand and fade into the feed, join summaries ease in, and the dock
  follows Ferrous's Animations switch even when Windows effects are off. Timestamps use 12-hour time.
- **Browser sources can draw straight from the graphics card.** A new experimental GPU handoff (off by default) renders
  the page inside Ferrous Studio and hands the picture straight from the card, like OBS, instead of copying it through
  memory every frame. It falls back to the normal path on its own when the session can't host it. A collection-wide
  switch turns it on for all fixed-size browser sources at once. It needs a restart to take effect.
- **Smaller browser capture.** A **Match capture size to canvas** switch captures fewer pixels when an overlay is shown
  small, which is easier on the processor and memory while the page layout stays the same. Browser sources imported from
  OBS turn it on by default.
- **Sharper pictures on NVIDIA cards.** H.264 recordings and streams now always use the High profile, and AV1 uses 10-bit
  internal precision when the card supports it — less banding in gradients, at the same settings.

## Easier on your PC

Mixer meters keep moving while levels change instead of freezing, and stay smooth whenever the window is visible. The
picture no longer waits for the graphics card to finish the one before it when nothing needs it back, so Ferrous Studio
holds 60 fps instead of dropping to 50 while another window is in front. Screen-sharing browser pages use less processor.
The preview follows its selected frame rate more closely when the canvas runs at a different rate, and in Studio Mode the
live picture keeps updating while you edit a still scene. The GPU preview draws only on the ticks the window can use: a
hidden preview no longer draws frames, and a single-source Ferrous Link send no longer pins the main canvas at full size.

## Fixed

- The TikTok chat dock could sit forever on "Connecting": two encryption libraries compiled into the app at once
  silently crashed the connection task. It connects now, and it finds an account whatever case the handle is typed in.
- A looping animated WebP played a moment and then froze; it keeps playing now, and the same fix covers PNG, JPEG and BMP
  pictures. GIF and video clips are unchanged.
- When another app keeps your sound device to itself, Ferrous Studio says so once in plain words, instead of a Windows
  error number three times and again every few seconds.
- GoXLR channels that couldn't be opened are tried again until they work, even after the GoXLR was unplugged, and you are
  told. **Set up my GoXLR** also picks its Chat Mic as your microphone, as it always said it did.
- No more warnings about the headphone buttons' sound device while none of them is on.
- Hardware capability warnings (Settings → Video, and the presets) now quote the current render measurements instead of
  the older first-capture numbers.
- Recordings keep sound locked to the picture from the first frame, so sound can't start late against the picture when a
  recording opens under load.
- Packaging a release no longer rejects a version that ends in `.0` (like 1.2.0).

[Everything that changed](https://github.com/KelboLive/FerrousStudio/blob/v1.3.0/CHANGELOG.md)

## Download

| File | What it is |
|---|---|
| `FerrousStudio-1.3.0-Setup.exe` | The installer. Pick this if you're not sure |
| `FerrousStudio-1.3.0-portable-win64.zip` | No installer: unzip it and run `Ferrous Studio.exe` |

The app isn't signed, so Windows may warn you the first time: choose **More info**, then **Run anyway**. `SHA256SUMS` lets
you check your download.

**Updating:** install it over the old version, or replace the files of the portable version. Settings, scenes and plugins
stay. If you use Ferrous Link, update both PCs.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.

## Good to know

It is tested on NVIDIA RTX cards with Windows 11. AMD and Intel cards and Windows 10 should work, but nobody has tried them
yet. See the [known issues](https://github.com/KelboLive/FerrousStudio/blob/v1.3.0/docs/KNOWN-ISSUES.md).