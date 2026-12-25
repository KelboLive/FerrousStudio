# Ferrous Studio user guide

This is the practical guide: what to click to get a picture, sound, a recording or a stream, and
how to set up the two-PC Ferrous Link. The [README](../README.md) lists every feature; the
[troubleshooting page](#12-troubleshooting) at the end covers the common problems.

Ferrous Studio starts in **Simple mode**: scenes, sources, the preview, the mixer and two big
buttons. Switch to **Advanced** at the top right when you need studio mode, transitions, filters,
stats or the Link sender controls. Your settings and scenes are the same in both modes.

## 1. First run

1. **Put something on screen.** In the Sources panel (left), pick one of the tiles: *My screen*,
   *A window*, *A game*, *Camera*, *Text* or *Picture*. The picture appears in the preview.
   *More kinds…* opens the full Add Source list.
2. **Check the sound.** Say something: the microphone bar in the Audio Mixer (right) should move.
   The desktop bar moves with the sound your PC is playing. Drag a fader to change a volume, or
   click the speaker to mute.
3. **Record.** Press **Start Recording**. The file is saved to your Videos folder; **Recordings**
   opens it. To go live instead, press **Go Live** and paste your stream key once.

The first-run tour points at these three steps. **Ctrl+K** searches every command, scene, source
and setting if you cannot find something.

## 2. Simple and Advanced

- **Simple** is the short version: the essentials and the big Record/Go Live buttons.
- **Advanced** adds the rest: studio mode, transitions, filters, the remaining docks, Ferrous Link
  sender controls, stats and performance graphs.

Useful Advanced entries:

- **Project** has profiles and scene collections.
- **View → Focus mode: preview + controls** closes every other panel; reopen them from **View →
  Docks** when you are done.
- **View → Monitoring windows** opens the program projector and the multiview.
- **File** has Settings, the recordings folder, the config folder and Exit.
- **Tools** installs the virtual camera and runs the setup benchmark or the quick wizard.
- **Help** has Troubleshooting, Save diagnostics, the command palette and the update check.

**Settings** opens with **Ctrl+,**, the ⚙ button in Controls, or **File → Settings…**. It has five
everyday tabs — General, Stream, Recording, Video and Audio — and **More** for Hotkeys, Ferrous Link
and Advanced. The search box finds every setting, **Enter** jumps to the first match, and **Esc**
closes without applying.

## 3. Sources

**Add Source** offers screen, window, game, camera, application audio, media, image, colour, text,
browser, Ferrous Link, test pattern and plugin sources.

- **Display Capture** records a whole monitor. Use it when a program blocks window capture.
  **Display Capture (DXGI)** is the other Add Source option: it composes the cursor itself,
  tone-maps an HDR monitor and caps at 60 fps, and it keeps the display awake because DXGI cannot
  capture a monitor that is already off (use the default WGC path if the monitor may sleep).
- **Window Capture** records one program's window.
- **Game Capture** follows a running game without injecting into it; it is usually the best
  quality and the lowest overhead for games.
- **Camera** is a webcam or a capture card. **Application Audio** captures one program's sound.

With a source selected:

- Drag it in the preview to move it; drag the corner handles to resize; use the round handle above
  it to rotate.
- Right-click for **Properties**, **Filters**, **Transform** (fit, stretch, centre, rotate),
  **Order**, **Lock** and **Remove**.
- Double-click a row in Sources to open Properties. **F2** renames it.
- **Filters** include chroma key, colour correction, scroll, LUT, RNNoise noise suppression, gate,
  compressor, limiter, gain and VST3 effects.
- **Source Clone** reuses a live source with its own crop and filters, without capturing it twice.

Rows show the eye always; the lock and vertical-canvas toggles appear when the row is selected or
under the pointer. All three are also in the right-click menu.

## 4. Scenes and studio mode

**+ Scene** creates a scene; the menu also has templates (screen, chatting, gameplay) that add the
usual sources and layout. Drag scene rows to reorder them, right-click for rename, duplicate,
transition and delete.

- **Studio Mode** (Controls → **More**) gives you a second preview: arrange the next scene there and
  press **Transition** to put it live.
- Transitions are set per scene or globally: cut, fade, fade to colour, swipe, slide, stinger, luma
  wipes, or your own wipe image.
- **View → Monitoring windows** also opens the program projector (drag it to another monitor;
  double-click for full screen) and the multiview.

## 5. Audio

The **Audio Mixer** has a strip for desktop audio, the microphone and every source that produces
sound.

- Drag a fader; double-click it for 0 dB. Ctrl-drag for fine movement, or use the arrow keys when
  the fader has keyboard focus (0.5 dB per press; **Home** returns to 0 dB).
- The speaker button mutes. The headphones button monitors the channel through your monitoring
  device. The gear opens filters, tracks and monitoring.
- Choose the desktop and microphone devices in **Settings → Audio**. Set the monitoring device
  there too.
- **Settings → Recording → Audio tracks** chooses which tracks a recording contains. Each source's
  gear menu chooses which of those tracks it feeds, so game, voice and music can be separate.
- The master's headphone key cycles **Off → Headphones only → Headphones + stream**. It changes only
  what your headphones hear, never what the stream or recording gets, and a channel's own headphone
  key is a different control.

### Loudness, peaks and the master limiter

The master block answers the two questions that matter without making you read an engineer's meter:
**is the mix the right average level, and are the peaks safe?**

- **LUFS is the perceived average level** of the whole mix. **dBFS and dBTP are peaks.** Platforms and
  broadcasters care about both: a mix can be quiet on average and still have peaks that clip.
- Pick what the mix is for with the target chip: **Streaming (-14 LUFS)**, **Broadcast (-23 LUFS)**,
  or **Custom** with your own number. The meter draws the target as a notch and a ±1 LU band.
- The verdict under the meter says **On target**, **12 too quiet** or **5 too loud**. The state chip
  carries the same message in words; colour is only a second cue. A reading that is silent or older
  than five seconds shows **No reading**, never a made-up number.
- **Peaks clipping** appears only when the true peak goes above **-1 dBTP**. Turn the master gain or
  the loudest source down. The LIMITER row is the second clue: its bar shows how much the limiter is
  pulling down (its ceiling is **-0.8 dB**), and a bar that moves constantly means the mix is too
  loud rather than too dynamic.
- **Streaming services normalize playback around -14 LUFS.** Pushing a streaming mix louder mostly
  costs peaks without sounding louder to viewers; a broadcast mix is measured against -23 LUFS.
- The details popup behind the loudness state keeps the numbers for anyone who wants them: **average
  loudness**, **highest peaks** and **volume variation** (the engineer's INT, TP and LRA). Hover the
  meter or use the state chip to open it.

### Soundboard and GoXLR

- Open the **Soundboard** dock (View → Docks). Pads can use your own files, play OneShot, Loop or Hold,
  have their own volume/colour and global hotkey, and can duck the microphone while they play.
  Ferrous Studio adds a few synthesized starter sounds the first time the dock opens.
- A **GoXLR / GoXLR Mini** is detected by its Windows device names. **Settings → Audio → Set up my
  GoXLR** adds System/Game/Chat/Music/Sample and the Chat Mic as permanent mixer channels; unplugging
  it greys them out instead of losing their settings.

## 6. Recording

**Settings → Recording** is the main page:

- **Folder**, **File name** pattern and **Format**. MKV is the safe default: it survives a crash.
  MP4 is the most compatible, but a crash can leave it unreadable; fragmented MP4 is safer.
- **Quality profile** sets the encoder and bitrate/quality together. *Light*, *Balanced* and
  *Small files* are the everyday choices; the full encoder settings are under **Advanced options**.
- Hardware encoders (NVENC, AMF, Quick Sync) use the graphics card. Software (x264) uses the CPU and
  gets more quality per bit but competes with your game.
- **Replay buffer** keeps the last N seconds in memory. Start it from Controls → **More**, then
  **Save Replay** writes the clip. A vertical clip can be saved at the same time.
- **Recording presets and benchmark** compares settings by speed and quality (SSIM/VMAF) on your PC.

The status bar shows the encoder speed; below 1.0x means it cannot keep up. **Start Recording** and
**Stop Recording** are in Controls, and every action has a configurable hotkey in **Settings →
More → Hotkeys**.

## 7. Streaming

**Settings → Stream**:

- Pick a **Service** to fill in its server, or paste an RTMP/RTMPS, SRT or WHIP address.
- Paste the **Stream key** from the service's dashboard. It is a secret; use **Show** only when
  needed.
- Choose the video encoder and bitrate. Keep the bitrate under about 80% of your upload speed; the
  hint under Bitrate estimates the requirement.
- **Additional destinations** stream to more than one place at once.

The stream reconnects automatically after a short network drop. The status bar shows bitrate,
dropped frames and encoder speed.

## 8. Video, vertical canvas and TikTok/Shorts

Enable **Settings → Video → Vertical canvas**. It adds a second 9:16 canvas with its own per-scene
layout, alongside the main canvas.

- Add the source to the scene once; position it separately on the vertical canvas.
- The **Vertical Canvas** dock (View → Docks) shows the 9:16 layout while you edit.
- Stream or record it alongside the main canvas; the vertical replay option saves a ready-to-post
  clip.
- TikTok is not a preset in **Settings → Stream**: the **TikTok LIVE** dock (below) fills the
  per-session server and key, or you can paste TikTok's server and your own key there.

### Video and advanced rendering

**Settings → Video** sets the canvas and output size, the compositor (GPU with a CPU fallback),
the vertical canvas and, under **Advanced rendering**, GPU priority, zero-copy encoding, GPU
preview and **CPU placement (X3D)**.

On a Ryzen X3D with two L3 cache groups, leave **CPU placement (X3D)** on **Auto**: while a
fullscreen game is focused, Ferrous and its child processes run on the CCD without the extra 3D
V-Cache, leaving the cache CCD to the game; all cores are restored when the game loses focus.
**Always** keeps Ferrous on the frequency CCD; **Off** leaves affinity alone. The split is detected
from the L3 cache topology, so the setting does nothing on a CPU without it. It applies to the
whole app, not only Ferrous Link.

### GPU usage and diagnostics

The **Stats** dock (View → Docks in Advanced mode) has two GPU rows. **GPU** is the single
card-wide number Task Manager shows: the busiest engine on the graphics card. **GPU engines**
splits Ferrous Studio's own share of that same counter by engine, so you can see which kind of work
is costing the most:

- **3D** — drawing the scene, filters and preview, and compositing the picture.
- **Copy** — texture copies and read-backs, such as sending a frame from the GPU to the preview,
  capture or an encoder.
- **Video Encode** / **Video Decode** — the graphics card's hardware H.264/HEVC codec engines, used
  by recording, streaming and a Hardware Ferrous Link.

A single GPU percentage cannot show this split: a high **Copy** figure means copies and read-backs,
not 3D rendering. Treat the breakdown as evidence, not a diagnosis — the busiest engine is not
automatically the one to blame.

To isolate a cost, change one thing at a time and watch **GPU engines**, frame time and the encoder
log:

| Test | What it shows |
|---|---|
| Empty scene + static Hardware Link | Near-zero GPU; the encoder log should count the unchanged frames as `held`. |
| HDR on vs off | The extra tone-map pass on an HDR display. |
| Preview on vs off | The preview's render work. It only costs a read-back on the CPU fallback (GPU preview off, or the device cannot be shared); with GPU preview on it samples the compositor's texture. |
| Static vs moving game | Capture, compositing and encoding work that only appears when the picture changes. |
| Hardware Link vs JPEG | GPU video encoding versus CPU JPEG encoding, and the copies each path needs. |

For a repeatable sample outside the app, `tools/gpu-watch.ps1` samples Ferrous's own engines and
writes `%TEMP%\ferrous-gpu-watch-<pid>.csv` with a per-engine summary; run it with
`pwsh -File tools/gpu-watch.ps1 -ProcessName "Ferrous Studio" -Seconds 180`. See
[Watch GPU usage](archive/PERFORMANCE.md#watch-gpu-usage) for how to read the four engines.

For a written trace, set these environment variables before starting Ferrous Studio:

- `FERROUS_PERF_LOG=1` writes a summary every 5 seconds: frame rate, where frame time went
  (sources/compose, outputs and previews), GPU wait, per-pass GPU time and what kept the main canvas
  rendering.
- `FERROUS_CAPTURE_STATS=1` writes the capture path and accepted rate, for example
  `capture: WxH delivered …/s, accepted …/s, tone-mapped …/s avg … ms, path gpu|cpu`.
- The encoder summary now includes `held`: frames a static Hardware Link kept from its last picture
  instead of encoding again.

The log is `%APPDATA%\Ferrous Studio\ferrous-studio.log`. In PowerShell:

```powershell
$env:FERROUS_PERF_LOG=1
$env:FERROUS_CAPTURE_STATS=1
& "C:\Path\To\Ferrous Studio.exe"
```

On a Ryzen X3D, **Settings → Video → Advanced rendering → CPU placement (X3D)** offers **Auto**,
**Always** and **Off**. Auto confines Ferrous and its child processes to the frequency CCD while a
fullscreen game is focused; Always keeps that placement, and Off leaves affinity alone. While a game
is focused, check the mask with:

```powershell
Get-Process ferrous | Select-Object ProcessorAffinity
```

`0xFFFF0000` means CPUs 16–31, the frequency CCD on a 7950X3D. See
[Video and advanced rendering](#video-and-advanced-rendering) for the setting itself.

### TikTok LIVE dock

Open the **TikTok LIVE** dock from View → Docks. It signs in to Streamlabs, creates the room for
this session (title, category, mature flag), hands its server and key to Start Streaming, and ends
the room when the stream stops. The **TikTok LIVE Chat** dock shows chat, gifts, follows and the live
numbers. The stream key is per session, so let the dock fill it rather than pasting an old one.

**What is available, and what is provider-limited.** The account is linked through Streamlabs in your
browser (you need a Streamlabs account); the room is created and ended through Streamlabs' TikTok
integration. What you get from the dock is the title, category, mature flag, Go Live, Cancel and End
Live, plus the read-only chat feed.

There is **no in-app 6-digit sign-in code** in this build. TikTok's "enter this code at this link" flow
needs a device-authorisation grant on a registered TikTok developer application, which Ferrous does
not have, so no code can be issued from our side. Design mockups that show a code field describe a
screen this build does not implement; that is a provider limit, not a bug. If you already have a
stream key from a TikTok LIVE or Streamlabs dashboard, paste TikTok's server and that key under
**Settings → Stream** and go live without the dock.

A room ends durably: the room id is kept until Streamlabs confirms the end (404 means done), with
retries and backoff, and an unfinished end is retried on the next launch. A room that is still being
created can be cancelled, and ending the room on exit takes at most 1.5 s. If sign-in has expired
(401), sign in again instead of retrying; chat disconnects when the room ends.

## 9. Ferrous Link: two PCs

Ferrous Link sends the picture and sound from one PC to another on the same network, for example
gaming PC → streaming PC. It is the successor to obs-teleport and works like a capture source on the
receiving PC.

**On the sending PC**

1. Open **Settings → More → Ferrous Link** and add an output.
2. Choose what to send: the program output, a scene, or a single source.
3. Pick a codec:
   - **JPEG** is the low-latency default, with a quality preset and optional full colour detail.
     The whole frame is encoded on the CPU, like obs-teleport.
   - **Lossless** keeps every pixel and alpha, for overlays; it needs much more bandwidth.
   - **Hardware** uses a hardware encoder (H.264/HEVC) and needs the least bandwidth. An unchanged
     picture is **held**, not re-encoded, so a static scene costs almost no GPU. **Gaming** sets
     **P5** and **40,000 kbps** (40 Mbps); 20,000–50,000 kbps is the range that still looks
     near-lossless at 1080p60.
4. Set the resolution and frame rate (0 = the canvas values) and which audio track to send.
5. Set a **PIN** or press **Generate**. Traffic is encrypted whenever a PIN is set.
6. On a Ryzen X3D, leave **Settings → Video → Advanced rendering → CPU placement (X3D)** on
   **Auto**; see [Video and advanced rendering](#video-and-advanced-rendering).

Pushes are paced by frame count, so a slow tick cannot skip a 16.7 ms send slot and create a 33 ms
gap.

**On the receiving PC**

1. **Add Source → Ferrous Link**.
2. Pick the sender from the list, or type its computer name or address.
3. Enter the same PIN if the sender has one.

**Important: protocol v4.** Both PCs must run the same build. A 1.0.2 PC will show the "different
version" message instead of connecting; install the current release on both. There is no fallback
to the old PIN handshake.

**PINs.** **Generate** makes a random 12-character code (48 bits). Eight or more characters is
reasonable; a 4-digit PIN is only a speed bump. A short PIN is flagged in the field. A link with no
PIN is open: anyone on the network can watch it.

**If the sender is not in the list**, the PCs may be on different networks or the firewall may be
blocking discovery. Allow Ferrous Studio through Windows Firewall (the installer can add the rule),
check that both are on the same LAN, or connect by address. The sender's TCP port defaults to 47778
and stays put across setting changes. Discovery uses UDP multicast; a VPN or a "guest" Wi-Fi network
often blocks it.

**Stats.** Both ends show bandwidth, latency, dropped frames and the negotiated codec, so you can
tell a network problem from an encoder problem.

## 10. Profiles, collections and OBS import

- **Project → Profile** saves a complete settings profile (encoders, outputs, audio devices and so
  on). **Project → Scene collection** saves the scenes and sources.
- Use New, Duplicate, Rename and Remove in either menu. Profiles and collections are separate: a
  profile does not change your scenes.
- **Project → Scene collection → Import from OBS Studio…** reads an OBS scene-collection JSON. It
  reports anything it could not translate (usually a plugin or a filter that has no equivalent).

## 11. Keyboard and accessibility

- **Tab / Shift+Tab** move between controls; **Enter** or **Space** presses the focused one. A thick
  accent ring shows where the focus is.
- In **Sources**, the arrow keys move between sources, **Enter** opens Properties and **Space**
  shows or hides the selected source.
- In the **mixer**, arrow keys change a focused fader by 0.5 dB; **Home** returns it to 0 dB.
- **Ctrl+K** opens the command palette. **Ctrl+,** opens Settings. **Ctrl+Z / Ctrl+Shift+Z** undo and
  redo. **F2** renames a scene or source.
- **Settings → General** has the three interface styles (**Graphite**, **Studio Glass** and
  **Broadcast**), the panel style for Studio Glass, interface zoom, high-contrast colours, the
  animation setting and colour-blind-friendly meters. Screen readers get names, roles and states
  through Windows accessibility.

## 12. Troubleshooting

| Symptom | What to try |
|---|---|
| The capture is black | Use Display Capture for programs that block window capture. For a game, add Game Capture and pick the game while it is running. On a laptop with two graphics chips, set Ferrous Studio to the same GPU as the game in Windows Graphics settings. |
| No microphone or game sound | Check the Audio Mixer bars; click a crossed-out speaker to unmute. Choose the right devices in Settings → Audio. |
| Stuttering or dropped frames | Use the Light quality profile, lower the frame rate in Settings → Video, or choose a hardware encoder instead of x264. Check the encoder speed in the status bar. On a Ryzen X3D, leave **Settings → Video → Advanced rendering → CPU placement (X3D)** on **Auto** so Ferrous and its helpers stay off the cache CCD while a fullscreen game is focused. |
| Recordings are huge | Use Balanced or Small files, a lower resolution or 30 fps. The bitrate hint shows the approximate size per hour. |
| A recording will not play | Record to MKV (the default) and remux to MP4 afterwards. If one player is silent, try VLC or use AAC audio. |
| The stream key is rejected | Copy it again from the service's dashboard; it is long and easy to truncate. Check the server and your upload speed. |
| Ferrous Link cannot find the other PC | Same LAN? Firewall allowing Ferrous Studio? Try the computer name or address. Both PCs on the same build (protocol v4)? |
| Ferrous Link connects but there is no picture | Check the sender's target, codec and whether its preview is moving. Hardware codec needs a working encoder on the sender. |
| Everything is too small | Ctrl and + zooms; Settings → General has Interface size, interface styles and High-contrast colours. |
| Something is broken and I want help | **Help → Save diagnostics…** writes a zip with the log, settings (passwords, keys and PINs removed), monitors and encoder results. Attach it to an issue. |

## 13. Files, privacy and updates

- Settings, scenes, profiles and logs live in `%APPDATA%\Ferrous Studio`. **File → Open config
  folder** opens it.
- Recordings and replay clips go to the folder in Settings → Recording (Videos by default).
- Ferrous Studio has no telemetry. The Qt shell's update check is user-initiated from About (it is
  not run at startup and has no Settings toggle); when used it asks GitHub for the latest public
  release and sends only the standard request headers plus the app version as the user agent.
  The diagnostics zip is created only when you ask for it, and secrets are removed.
- Updates are installed by running the newer installer over the current one; settings, profiles,
  scenes and plugins are kept. In the beta, **Check for updates** only reports that a newer release
  exists and links to its page: it never downloads or installs anything. Automatic download stays off
  until the update manifest is signed with a key separate from the code-signing certificate and its
  public key ships inside the app (see [`UPDATE-CHANNEL.md`](UPDATE-CHANNEL.md)).

For the security model of Ferrous Link, see [`LINK_THREAT_MODEL.md`](LINK_THREAT_MODEL.md) and
[`LINK_PROTOCOL_V4.md`](LINK_PROTOCOL_V4.md). For the measured performance and profiling procedure,
see [`PERFORMANCE.md`](archive/PERFORMANCE.md).
