# Features

Everything Ferrous Studio includes, by area. The [user guide](GUIDE.md) explains how to use it.

## Sources

- Display, window and game capture. Game capture follows your game and injects nothing into it.
- A second display capture method (DXGI), for when the normal one doesn't suit a game or screen.
- Sound from one application.
- Webcams and capture cards.
- Pictures, colors, media files and web addresses, and text (typed or from a file).
- A clock, countdown or stopwatch.
- Pause, restart and seek for media files.
- Web pages, for alerts and overlays, with transparency.
- A browser source can capture at the size the canvas shows it, so a small overlay doesn't cost as much as a big page.
  An experimental switch draws the page straight from the graphics card, as OBS does.
- Ferrous Link from another PC.
- Clones of a live source, with their own crop and filters and no second capture.
- Plugin sources, including OBS plugin sources that run on your installed OBS.
- HDR screens are converted to normal colors as they are captured.

## Scenes and editing

- Move, resize, crop and rotate on the preview, as in OBS. A new source is shown live before you add it.
- Groups, nested scenes, and undo and redo that also cover volumes and closed panels.
- Studio mode, with a transition for each scene.
- Cut, fade, fade to color, swipe, slide, stinger (with track matte), 27 wipes and your own wipe pictures.
- Three starter stingers with sound (Molten, Burn, Forge), so a scene change has a look and a sound from the first run.
- Multiview and full-screen projector windows.
- Profiles and scene collections, and import of OBS scene collections.

## Vertical canvas

- A second 9:16 canvas with its own layout for every scene.
- Stream or record the landscape picture, the vertical one, or both.
- A detail setting for the landscape preview beside the vertical one, so the small preview stays readable.
- Vertical replay clips, and a replay buffer that can start with your stream.

## Filters

- Picture: chroma key, background removal, color correction, sharpen, invert, scroll and LUT.
- Sound: noise suppression, gate, compressor, limiter, gain and VST3 effects.
- Filters from plugins.

## Audio

- Desktop audio, microphone and a channel for each source, on 6 tracks.
- Vertical or horizontal mixer, with peak hold and clip lights.
- Headphone monitoring, delay for each source, and a limiter on the whole mix.
- A stream volume check that says when you are too quiet or too loud, going by the last 30 seconds.
- Soundboard with hotkeys, starter sounds and automatic lowering of other sound.
- GoXLR and GoXLR Mini channels.

## Recording

- MKV, MP4, fragmented MP4, MOV, TS and FLV, with several audio tracks.
- A recording size of its own.
- Markers while you record, saved as a list of times for YouTube chapters.
- A recording that is interrupted goes on in a new file, and the pieces are joined when you stop.
- Replay buffer.
- Presets, and a test that compares speed and quality on your PC.

## Streaming

- RTMP, RTMPS, SRT and WHIP, with automatic reconnect.
- Several destinations at once.
- Rehearse: 30 seconds as if you were live, played back the way viewers would get it. It finds a voice the game drowns
  out, a quiet stream, a muted microphone, a dark webcam, a black picture and stutter, and fixes what it can. Nothing goes
  online.
- A check for common problems before you go live, with a button that fixes or shows each one.
- TikTok LIVE: sign in, start and end the room, and see chat, gifts and follows. Questions, pins and a gift thank-you list.

## Encoders

- NVIDIA NVENC, AMD AMF and Intel Quick Sync (H.264, HEVC and AV1).
- DirectX 12 Video, Vulkan Video and Media Foundation.
- Software: x264, x265, SVT-AV1 and AOM.
- On NVIDIA, the picture goes to the encoder without leaving the graphics card. Other encoders run through FFmpeg.
- Each encoder is tried on your PC before it is offered.

What has and hasn't run on real hardware is in [HARDWARE.md](HARDWARE.md).

## Ferrous Link

- Sends picture and sound between PCs on your network.
- Finds the other PC by name.
- JPEG, lossless with transparency, or hardware H.264/HEVC.
- An optional PIN that encrypts the connection. Use the same version on both PCs.

## Control

- Hotkeys for every scene, source, channel and sound, with push to talk. They work in a game, and the game gets the keys
  too.
- The obs-websocket 5 protocol, for Stream Deck, Touch Portal, Streamer.bot and TikFinity: [what works](REMOTE.md).
- Virtual camera (Windows 11).
- Search for any command, scene, source or setting with Ctrl+K.

## Look and layout

- One top bar with the menus, search, and what is live. The normal Windows title bar is one switch away.
- Simple mode for the essentials, Advanced mode for everything.
- Panels that can be moved, resized, floated and closed, with saved layouts and a layout lock.
- Your own web page panels for chat, alerts and activity feeds.
- Stats and performance panels.
- Interface styles, interface size, high contrast, color-blind meters and a switch for animations.

## Performance

- Scenes and picture filters are drawn on the graphics card, with a processor fallback.
- Under 1% of an RTX 4070 Ti SUPER in Task Manager with the preview on.
- The preview slows down behind a game and stops when it is fully covered.
- The window's frame rate can be capped without changing your video.
- On Ryzen X3D processors, Ferrous Studio can move to the other cores while you play.

## Plugins

- A native plugin format: [PLUGINS.md](PLUGINS.md).
- OBS plugin sources: [OBS_PLUGIN_BRIDGE.md](OBS_PLUGIN_BRIDGE.md).

## Updates

- Tells you about a new version, and installs it when you click **Update now**. Every download is checked against a signed list first.

## Files

Settings, scenes and plugins are in `%APPDATA%\Ferrous Studio`. Recordings go to your Videos folder unless you
choose another.
