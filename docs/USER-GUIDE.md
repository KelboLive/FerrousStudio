# Ferrous Studio user guide: Qt shell (beta)

This guide is for the **Qt shell**, `ferrous_qt.exe` — the preview build of the new interface.
The shipping build is still the egui app (`Ferrous Studio.exe`, 1.1.x); its guide is
[GUIDE.md](GUIDE.md). Install, do a first recording, go live, edit scenes and filters, read the
mixer and docks, run the setup dialogs, and fix the common failures.

The beta is deliberately partial. It is a real shell over the real engine, but several panels and
the whole settings/scene persistence path are still missing. Read the next section before you plan
a stream around it.

## What this beta does and does not do

Working: engine lifecycle, the program preview, Scenes/Sources/Properties, Controls (record,
stream, replay, virtual camera), Mixer, Stats, Performance, the Filters tab, the VST3 tab, the
Browser dock, the Soundboard dock (no audio yet), the TikTok LIVE docks, Setup & Benchmark,
Pre-flight, Import from OBS, Save diagnostics and Settings.

Not in this build — plainly:

| Missing | What happens today |
|---|---|
| Settings and scene persistence | Engine settings and scenes are not saved between runs. The engine starts from defaults every launch; applied settings last until you exit (save a Settings **preset** to keep them); scenes and sources are gone after a restart. The dock layout, TikTok settings, VST3 state and presets do persist. |
| Migration from the egui profile | Opt-in: the first launch offers **Migrate from the classic app…** (settings + scene collection); the dock layout is reported but not applied. |
| Window / game / camera / media / text / browser sources | Add Source offers Color, Test Pattern, Display Capture and Application Audio only. |
| Canvas editing | The preview is output only. Move and scale a source from Properties, not by dragging in the preview. |
| Templates, scene doctor, loudness meter, watchdog incidents, stream-key validation, bitrate ladder, update check | The Rust libraries exist; none of them has a panel in this shell. |
| Per-source cost in Performance | The engine does not publish it; the dock says so instead of guessing. |
| Multiview / projector output | The Multiview dock edits and previews the configuration only. The renderer that draws it is not built (P1-6). |
| HDR / 10-bit | Out of scope. Everything is SDR 8-bit; a `RGBA16F` preview request is refused by the engine. |
| GPU device-loss recovery (M2) | Not implemented. A GPU reset means restarting the app. |

## 1. Install and first run

### Installer or portable

| | Installer | Portable zip |
|---|---|---|
| File | `FerrousStudio-Qt-<version>-Setup.exe` | `FerrousStudio-Qt-<version>-win64.zip` |
| Installs to | `C:\Program Files\Ferrous Studio Qt Preview` | wherever you extract it |
| Start menu / Add or Remove | `Ferrous Studio Qt Preview … (Preview Build)` | none |
| Uninstall | own uninstaller; asks whether to remove user data | delete the folder |
| Runs beside the egui app | yes, separate files and registration | yes |

Both payloads are built by `tools/package-qt.ps1`; neither is signed or published yet. The
installer is x64 only and needs Windows 10 version 1809 (build 17763) or newer. It does not add a
firewall rule, a service, a file association, or a machine-wide Qt runtime.

1. Run the installer (or extract the zip to any folder, for example `D:\Apps\FerrousQt`).
2. Keep the folder together. Qt DLLs, the KDDockWidgets runtime (`kddockwidgets-qt62.dll` and
   `com\kdab\dockwidgets\`), the FFI DLLs and `WebView2Loader.dll` all live next to
   `ferrous_qt.exe`. Copying only the exe gives `module "com.kdab.dockwidgets" is not installed`.
3. Start `ferrous_qt.exe`. The window is 1440 × 860 (minimum 1100 × 700).

The installer can install **Visual C++ 2015–2022 x64 runtime** if it is missing (interactive
installs only, and it is a visible task). Silent installs never run the redistributable; install it
yourself first.

Uninstall either shell without touching the other, with one exception: the **egui** uninstaller's
"remove user data" step deletes all of `%APPDATA%\Ferrous`, which includes this shell's
`Ferrous Studio Qt Shell` folder (dock layout, TikTok settings, VST3 state, browser profile).
Uninstalling the Qt preview removes only its own folders and leaves egui data alone, and it never
deletes anything under your Videos folder.

### FFmpeg is not bundled

Every recording and every stream uses FFmpeg: for software encoding, and for muxing the encoded
stream into the container. The preview payload has no `ffmpeg.exe`, so record and stream fail until
FFmpeg is found. Put a full build (one with `libx264`, `aac` and, for GPU encoding, `h264_nvenc`)
in one of these places, checked in this order:

1. the **FFmpeg path** setting (`Settings → Advanced → FFmpeg path`);
2. `ffmpeg.exe` next to `ferrous_qt.exe`;
3. `ffmpeg\bin\ffmpeg.exe` next to `ferrous_qt.exe`;
4. `PATH`.

`View → Pre-flight checks…` tells you which one it found and which version it is.

### First run, step by step

1. **Check the engine chip** at the top right. It should settle on
   `engine: GPU · v<version> · 1 scene`. `engine: not built` means `ferrous_ffi.dll` is missing or
   was not found next to the exe. See §8.
2. **Supply FFmpeg**, then run `View → Pre-flight checks…`. Fix what is red before recording.
3. **Set the recording folder and stream key** in `View → Settings…` (Ctrl+,). Sections 2 and 3
   list the fields.
4. **Pick a theme** with the toolbar buttons or the `1`, `2`, `3` keys: Graphite, Studio Glass,
   Broadcast. Studio Glass also has `S`, `L`, `F` buttons for glass level (solid, frosted, full).
5. **Save the layout** (`LAYOUT → Save`) once the docks are where you want them.

### Migration from the egui profile

The first launch offers a one-time **Migrate from the classic app…** dialog (also in `View → Settings…`): it reads the egui profile, imports the settings and/or the scene collection you tick, lists the fields it drops, the unsupported sources and the dock layout it found (the layout is reported only — the dock-arrangement mapping is not implemented yet), and never changes anything until you press Import.

The only files the two shells share are the preset stores in `%APPDATA%\Ferrous Studio`:
`settings-presets.json` and `filter-presets.json`. A preset saved in one shell appears in the
other. Nothing else crosses over.

Because scenes are not saved, treat the beta as a scratch workspace: keep the
egui app for work you need to keep, and a Settings preset plus a saved dock layout for anything you
want to reproduce here.

### Where settings, scenes and logs live

See §9 for the full table. In short: the dock layout, TikTok settings, VST3 state and the browser
profile are under `%APPDATA%\Ferrous\Ferrous Studio Qt Shell`; the engine log is under
`%LOCALAPPDATA%\Ferrous\logs`; the live settings document is dumped to `%TEMP%`; recordings go to
your Videos folder by default. Scenes exist only in memory.

## 2. Recording

### Before the first recording

`View → Settings… → Recording`:

| Field | Default | Notes |
|---|---|---|
| Folder | your Videos folder | A folder picker (**Browse…**) is offered. Pre-flight creates it if it is missing and checks that it is writable. |
| File name | `%Y-%m-%d %H-%M-%S` | A `strftime` pattern. `%Y-%m-%d %H-%M-%S` gives `2026-12-03 19-07-05`. Characters Windows forbids become `-`. |
| Format | Matroska (`.mkv`), crash-safe | Also MPEG-4 (`.mp4`), Fragmented MP4 (`.mp4`, crash-safe), QuickTime (`.mov`), MPEG-TS (`.ts`), FLV (`.flv`). |
| Use the streaming encoder settings | off | On makes recording reuse the stream encoder. |
| Encoder | `libx264` (software) | This is a text field, not a picker, because the config service cannot enumerate encoders yet. Type the FFmpeg encoder name, e.g. `h264_nvenc`, `hevc_nvenc`, `libx264`. |
| Rate control | Constant quality (CRF/CQ) | `CBR`, `VBR`, `Constant quality (CRF/CQ)` or `CQP`. Bitrate shows for CBR/VBR; Quality shows for the constant-quality and CQP modes. |
| Quality | 20 | Lower is better and bigger. 18–23 is typical for H.264. |
| Audio codec / bitrate / tracks | AAC / 192 kbps / track 1 | Tracks you enable here are the tracks the file can contain (up to 6). |

The full filename is `<pattern>.<extension>`, with the pattern formatted in local time. A name that
already exists becomes `<pattern> (2).<extension>`, then `(3)`, and so on — nothing is overwritten.

### Record

1. Press **● Record** in the toolbar, or `Start` on the **RECORD** card in the Controls dock.
2. Watch the card chip: `STARTING` means the request is queued, not that the file is open yet.
3. The card shows elapsed time, frames, kbit/s and encoder speed (`1.00×` or better means it is
   keeping up). The file path is printed under the counters.
4. Press **■ Stop record** (or `Stop`). The stop is queued: the chip reads `STOPPING` until the
   engine confirms. The file is not finalised until the chip returns to `IDLE`.

Output state chips mean the same thing on all four cards:

| Chip | Meaning |
|---|---|
| `IDLE` | not running (never started, or stopped) |
| `STARTING` | the start was accepted and is still opening the encoder/file. The button is disabled while it settles. |
| `RUNNING` | the engine reports the output open |
| `STOPPING` | a stop is queued; wait for `IDLE` before opening the file |
| `FAILED` | the start or the output failed; the summary line carries the reason |

### Where the file appears

- The **RECORD** card shows the absolute path (`…\Videos\2026-12-03 19-07-05.mkv`).
- `View → Pre-flight checks…` has an **Open folder** button on the **Recording folder** row if you
  need Explorer.
- The file is not complete until the chip is `IDLE`; a player may refuse it or show a short
  duration before that. MKV and fragmented MP4 survive a crash; plain MP4 and MOV may not.

### Replay buffer

1. `Settings → Recording → Replay buffer`: **Keep the last** N seconds (5–600, default 30) and
   **Replay format** (default MP4). **Also save a vertical (9:16) clip** needs the vertical canvas
   and does nothing without it.
2. Press `Start` on the **REPLAY** card. The buffer then holds the last N seconds in memory.
3. Press **Save** while the card is `RUNNING`. The clip is written to the recording folder as
   `Replay <timestamp>.<ext>` (and `Replay <timestamp> (vertical).<ext>` when the vertical option is
   on). The card prints `saved <path>` under the counters. `Save` is disabled when the buffer is not
   running; the bridge reports `replay_save: the replay buffer is not running` if it is pressed
   anyway.

The replay buffer captures, so it costs GPU/CPU the same way a recording does. Stop it when you do
not need it.

## 3. Streaming

### Pick a destination

`View → Settings… → Stream → Destination`:

| Field | What it does |
|---|---|
| Service | Fills in the server for **Twitch**, **YouTube (RTMPS)**, **YouTube (RTMP)**, **Facebook Live**, **TikTok LIVE** (no server; the TikTok dock issues one) and **Custom**. |
| Server | `rtmp://`, `rtmps://`, `srt://` or a WHIP URL. Picking a service overwrites it. |
| Stream key | Masked in the field and never logged, echoed or included in diagnostics. |

There is no Kick preset in this build. For Kick, pick **Custom** and paste the per-channel server
Kick gives you.

The key lives in engine memory only. The shell saves no settings document, and a Settings preset
deliberately stores no secrets, so after a restart you type the key again.

### Start the stream

1. `Settings → Stream → Streaming encoder`: **Encoder** (text field; `h264_nvenc` for GPU),
   **Rate control**, **Bitrate**, **Quality**, and under the advanced toggle the preset, keyframe
   interval, B-frames and **Custom FFmpeg options**. The default is `libx264` CBR 6000 kbps.
2. In **Controls**, press **Session** to open the session editor. It has two choices:
   - **Saved stream settings** — sends no credentials; the engine uses the Settings document.
   - **Custom server + key** — a server field and a masked key field. The key is passed straight to
     the engine, zeroed afterwards, never stored in QML and never logged.
3. Press `Start` on the **STREAM** card, or **Stream** in the toolbar. The toolbar button always
   uses the saved settings; use the card when you want the custom credentials.
4. The card shows `STARTING`, then `RUNNING` with elapsed time, kbit/s, speed and `reconnecting`
   when the engine is retrying.
5. **End stream** (toolbar) or `Stop` on the card. The engine ends every destination; expect
   `STOPPING` until it confirms.

The `target` line under the counters is the main server URL, or `saved stream settings`. The key is
never shown there.

### Multi-destination

`Settings → Stream → Multistream destinations` is a list; each record has **Enabled**, **Name**,
**Server**, **Stream key**, **Ask for server and key each time I go live**, a canvas choice, output
size and its own encoder block. Destinations start with the stream.

A partial start is reported as `RUNNING` with a warning: the summary names each destination that
failed (for example `Vertical: no server URL`), and the engine also logs one error per failed
destination. A start where nothing came up is `FAILED` and names every destination and reason.

Custom credentials from the Controls editor replace only the **main** server/key; the destinations
from Settings still start.

### TikTok LIVE (managed hand-off)

TikTok is not a manual key. The server and key are issued per LIVE session.

1. `View → TikTok LIVE dock` to open the dock (it is a closed tab in the Controls group).
2. **Sign in** opens the Streamlabs page in your browser; the session token is kept in Windows
   Credential Manager.
3. Set **Enabled**, the **Title**, search for a **Category** and set **Mature content** if needed.
4. **Go Live** creates the room, then hands the server and key to the stream output. The key is
   wiped immediately and is never a QML property, never in `tiktok.json` and never logged.
5. **End Live** stops the stream, which ends the room. **Cancel** abandons a room that is still
   being created.
6. `View → TikTok LIVE Chat dock` shows the room feed and the live counters. It needs a public
   `@handle` and an account that is actually live.

If the loaded `ferrous_ffi.dll` has no stream entry points, the dock shows
`output FFI not wired: credentials discarded` and ends the room it just created. Nothing is kept.

### Bitrate, keyframing and what is missing

Set the bitrate as a number; the Settings field is the only guidance the beta gives. A few
reference points: Twitch 1080p60 H.264 recommends up to 6000 kbps with a 2 s keyframe; Kick caps
H.264 at 8000 kbps, 1080p60; Facebook caps at 9000 kbps. Keep the bitrate under about 80 % of your
upload speed.

Not wired in this build: the stream-services library (platform catalog, key-shape checks such as
"a URL was pasted into the key", and the resolution/fps bitrate ladder) and the watchdog. The
shell does not validate a key before starting; the engine's FFmpeg error is what you get.

### Watchdog incidents

The watchdog library defines six incidents with hysteresis and plain-language advice. **No dock in
this build shows them**, and nothing acts on them. When it is wired, a sample is pushed once per
second and an incident appears after 3 bad samples (5 good samples clear it):

| Incident | Fires when | What to do |
|---|---|---|
| `low_fps` | fps below 90 % of the target for 3 s | Lower the frame rate or output size, switch to a hardware encoder, remove filter passes, close GPU-heavy overlays |
| `low_bitrate` | bitrate below 60 % of the configured value for 3 s | Check upload headroom, lower the bitrate, try a closer ingest |
| `reconnecting` | the stream's reconnect flag is set | Wait for the engine; check the network if it repeats |
| `encoder_drops` | dropped frames over 5 per minute | Lower quality/bitrate, check VRAM, close other encoders |
| `gpu_stalls` | any new GPU stall in a sample | Reduce GPU work in the scene; check drivers |
| `render_overrun` | render time above the frame budget for 2 s | Reduce canvas/filters; the compositor cannot hold the frame rate |

Advice only: the library cannot start, stop or reconfigure anything. Until the dock lands, read
the same numbers in **Stats** and **Performance**.

## 4. Scenes and sources

### Scenes

The **Scenes** dock lists the engine collection and marks the live scene `LIVE`.

1. `+ Add Scene` (or `+`) adds a scene and selects it.
2. Click a row to switch the program to that scene.
3. `✎` (or F2 with the list focused, or double-click) renames it; `−` (or Delete) removes it. The
   last scene cannot be removed.
4. Drag the row grip to reorder.

Scenes are not written to disk in this build. See §1.

### Sources

The **Sources** dock shows the active scene only. The eye toggles visibility, the badge shows the
kind, `✎` / F2 renames, `−` / Delete removes, and the grip reorders within the scene.

`+ Add Source` offers four kinds:

| Kind | What it creates |
|---|---|
| Color | A 1280 × 720 solid colour source. The colour is fixed in this shell (no picker). |
| Test Pattern | A 1280 × 720 test pattern. |
| Display Capture | Monitor 1 (`monitor_index 0`) with the cursor, via the Windows Graphics Capture path. There is no monitor picker. |
| Application Audio | An application-audio source with an empty process name. There is no process picker. |

There is no Window Capture, Game Capture, Camera, Media, Image, Text, Browser source or Source
Clone in this shell. For those, use the egui build, or import an OBS collection that already
contains them (§7) and accept that only mapped kinds survive.

### Move, scale, fade

Select a source and use **Properties**: X, Y, Scale and Opacity, each a slider plus a scrub chip
(drag the chip; 1 px = one step). Edits are committed 140 ms after you stop moving, or immediately
with **Apply**. **Reset** sets `x=0 y=0 scale=1 opacity=1`. Only the transform is written, so crop,
rotation and filters on the same source are left alone.

The panel also shows the source's native size from the engine (`native 1920 × 1080`) or
`source error: …` when the source cannot report one.

Not in this shell: dragging or resizing on the preview, rotation, crop, fit/fill, snapping and
Studio Mode.

### Filters

The **Filters** tab is in the Properties group, next to Properties and VST3. **Properties →
Filters…** switches to it; **View → Filters dock** closes or reopens it.

A chain is applied in list order, top to bottom. Each media has its own chain:

1. Select a source. The panel copies its `video_filters` and `audio_filters` into a local chain.
   The switch at the top chooses **Video** or **Audio**.
2. `Add filter` opens the menu built from the filter schema: video has chroma key, colour
   correction, scroll, LUT, background removal and plugin; audio has gain, noise suppression, noise
   gate, compressor, limiter, plugin and VST3. Only implemented kinds are offered.
3. Each row can be enabled/disabled, moved with the arrows, removed with `x`, and edited inline.
   Parameters come from the schema: check boxes, number fields with units and ranges, text, path
   with **Browse…**, colour, enum and RGB. `More` reveals the advanced parameters of a row.
4. **Apply** validates both chains once more and writes **one** source update with
   `video_filters` and `audio_filters` together. It never writes one filter at a time.
5. **Revert** discards the local edits and reloads the chain from the scene item.

Behaviour worth knowing:

- The picture follows **Apply**, not the slider. A parameter drag commits on release and rebuilds
  the row, so there is no live preview while dragging.
- `unsaved` in the header means the local chain differs from the engine's. Editing a chain back to
  the engine value clears it; `dirty` is a comparison, not a flag.
- A refused edit keeps the old chain and shows the crate's path and message, for example
  `[0].speed_x: Horizontal must be from -500 to 500 px/s`.
- Apply is disabled while the chain is invalid or incomplete (`incomplete: choose the missing value
  before Apply`).
- Apply confirms by re-reading the collection. If the engine kept the previous chains the panel
  says `not saved: the collection kept the previous filter chains` and keeps the local chain — it
  does not pretend the write worked.
- The preset bar (**Load**, **Delete**, name + **Save as**, **Import…**, **Export…**) uses
  `%APPDATA%\Ferrous Studio\filter-presets.json`, which the egui app also reads. Loading a preset
  only fills the local chain; **Apply** still decides when the engine sees it.
- Plugin and VST3 filter kinds can be edited but not added: there is no plugin picker yet.

### Templates

Not in this build. The template library can save a scene (sources, transforms, filters, nested
scenes) to `ferrous.template/1`, apply it with fresh ids, and merge a whole collection; the shell
has no panel for any of it. **Import from OBS** (§7) is the only way to bring a collection in.

### Scene doctor

Not in this build. The collection doctor validates a collection and offers opt-in, id-preserving
repairs. When it lands it will report findings with a path and a stable code, and repair only what
you name:

| Finding | Severity | Repair |
|---|---|---|
| `scene_name_duplicate` | error | rename the later scene to `"A (2)"` (or the next free number) |
| `source_id_duplicate` | error | none: ids are never changed |
| `source_name_empty` | warn | fill the name from the source kind |
| `nested_scene_missing` | error | remove the item (destructive) |
| `scene_cycle` | error | none |
| `transform_non_finite`, `transform_scale_zero` | error | reset the transform value |
| `audio_tracks_out_of_range`, `audio_monitor_out_of_range` | warn | clamp the value |
| `current_out_of_range` | warn | clamp the active scene index |
| `scene_empty`, `keep_running_hidden` | info | none |

## 5. Audio

### The mixer

The **Mixer** dock shows the engine's real channels (for example `DESKTOP`, `MIC`, `SOUNDBOARD`),
with a stereo peak meter, an RMS fill and the engine's decaying peak-hold mark.

1. Drag a fader: −60 dB to +6 dB. The value under the fader reads in dB, or `muted`.
2. `M` mutes the channel. `MON` cycles monitoring: `OFF → ONLY → MON+OUT` (the tooltip spells it
   `Off → monitor only → monitor + output`).
3. Right-click a strip for **Mute channel**, **Mix tracks → Track 1…6**, **Delay −10 ms / +10 ms /
   Reset delay**. Delay is 0–5000 ms.
4. The **MASTER** strip (labelled `track 1`) is meter-only in this shell: the mixer bridge has no
   master fader control, so the strip shows peak, RMS, the selected device names and no fader. (The
   audio ABI does have a master gain; the panel does not call it yet.)
5. **Devices** opens a read-only list of `OUTPUTS (LOOPBACK / MONITOR)` and
   `INPUTS (MIC / EXTRA CHANNELS)`. The list only enumerates: the bridge does not call the ABI's
   device setter, so you cannot select a device here. Use `Settings → Audio` instead.

There is **no solo** button in this shell. The strip's right-click menu still says
`Solo is not implemented in the audio engine`, which is out of date: the engine has a global,
per-channel solo and the ABI exposes `ferrous_audio_set_solo`, but the mixer bridge does not call
it. Mute is the only per-channel switch here.

The meter timer runs at 30 Hz while the window is focused and 10 Hz when it is not, so a background
window meters at a lower rate instead of drawing at full speed.

### Tracks

There are six tracks. Which track a channel feeds is set in the strip's right-click menu
(`T1`…`T6`); which tracks a *recording* contains is set in `Settings → Recording → Audio tracks`.
A channel with no track shows `no tracks`. For a stream, `Settings → Stream → Audio track` picks
the one track that is streamed.

### Devices

`Settings → Audio → Devices` has **Desktop audio** and **Microphone** enable switches, plus
**Desktop audio device**, **Microphone device** and **Monitoring device**. The three devices are
editable text fields, not pickers, because the config service cannot enumerate devices yet; the
engine matches the name. This is the only place to change a device in this shell.

### VST3

The **VST3** tab is the second tab of the Properties group. It scans the standard VST3 folders plus
`<exe>\vst3-plugins` and `FERROUS_VST3_PATHS` on a worker thread, loads one plugin, shows its
parameters and programs, saves/restores its state and embeds the plugin's own editor in a native
child window.

What it is not yet: an insert. The plugin is loaded and editable, but no audio is routed through it
and there is no picker to add a VST3 filter to a source chain. Treat the tab as a plugin test bench.

State is saved to `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\vst3-state.json`. Loading state reloads
the plugin (the ABI has no separate set-state call).

### Loudness

Not in this build. The loudness library measures EBU R 128 / BS.1770-4 integrated loudness, LRA and
true peak, and returns gain advice against a target and a ceiling (−14 LUFS for streaming, −16 for
podcasts, −23 for broadcast; −1 dBTP ceiling). It never applies the gain: reaching the target can
need a limiter, which the library does not provide. Nothing in this shell calls it yet.

## 6. Preview and docks

### The dock set

Fifteen docks. Everything except the last five is in the default layout:

| Dock | Default position | Closed by default |
|---|---|---|
| Scenes | left, 250 px | |
| Sources | left, below Scenes, 300 px | |
| Preview | centre | |
| Controls | right, 340 px | |
| Properties | right, below Controls, 300 px | |
| VST3 | tab in the Properties group | |
| Filters | tab in the Properties group | |
| Mixer | bottom, 195 px | |
| Stats | bottom-right, tabbed with Performance, 300 px | |
| Performance | bottom-right, tabbed with Stats | |
| Browser | tab in the Controls group | yes |
| Soundboard | tab in the bottom-right group | yes |
| TikTok LIVE | tab in the Controls group | yes |
| TikTok LIVE Chat | tab in the bottom-right group | yes |
| Multiview | tab in the bottom-right group | yes |

Open a closed dock with **View** (the toolbar menu): `Browser dock`, `Soundboard dock`,
`TikTok LIVE dock`, `TikTok LIVE Chat dock`, `VST3 plugin dock`, `Filters dock`,
`Multiview / projectors dock`.

### Move, float, tab, re-dock

Drag a dock by its title bar. Drop it on another dock to tab them, on an edge to split, or away
from the window to float it into a real native window. Drag a tab back to re-dock it. The tab
close button closes the dock.

**View** lists the five closed docks and the VST3 and Filters tabs. The other eight docks in the
default layout (Scenes, Sources, Preview, Controls, Properties, Mixer, Stats, Performance) have no
menu entry: if you close one, press **Reset**, or **Restore** a saved layout that still has it.

### Layout: Save, Restore, Reset

- **Save** writes `dock-layout.json` now.
- **Restore** loads it. If the file is missing, from an older schema, names an unknown dock, or
  fails the post-restore check, the shell keeps or rolls back to the previous layout and says so in
  the status bar (`dock: restore refused`, `dock: restore failed; previous layout restored`,
  `dock: default layout (no saved layout)`).
- **Reset** re-applies the default layout captured at startup.
- The layout is also saved automatically when the app exits, so a session you like survives a
  restart even without pressing Save.

### Preview

The Preview dock shows the engine's composited program picture. The header chip and the status bar
name the active path:

| Text | What it means |
|---|---|
| `preview: engine shared texture · 60 fps` | production path: the engine's D3D12 ring imported into Qt |
| `preview: local gradient (engine shared starting)` | the engine has not published a frame yet; a local gradient is drawn so the window is never black |
| `preview: native child` | the diagnostic child-window path, selected by the toolbar's **Child HWND fallback** button |

The shared texture is the only path that follows the Preview dock when you float it. The child
window is parented to the main window, so it hides itself when the Preview floats. Leave
**Child HWND fallback** off unless you are diagnosing a preview problem: when it is on, the native
child paints above every QML element inside the preview area, so popups and hover effects over the
picture are hidden behind it.

The picture is output only. There is no drag-to-move, no handles and no context menu on it.

### Known KDDockWidgets limits

These are upstream limits in the 2.5.1 Qt Quick frontend, not bugs in the shell:

- **No tab reordering.** Drag a tab to another group, but the visual order inside a group cannot be
  changed. The saved layout stores tab order but cannot restore it; group membership is verified
  instead.
- **No side bars / auto-hide.** The feature crashes at QML load, so it is not offered.
- **Programmatic tab activation can leave the old tab highlighted** until you click the new one.
  The content and the layout model are correct.
- **Every floating window has its own scene graph.** QML effects cannot span a docked and a
  floating panel, and a floating window has no shared glass backdrop — it uses the solid panel
  colour.

Expect one visual difference from the egui build: title bars and tabs are KDDW's stock Qt Quick
chrome, darkened through the palette. Custom chrome is not implemented.

### Native child windows and airspace

The Browser page and the VST3 editor are native child windows. Win32 composites them **above all
QML in the same window**, whatever the z-order. The shell hides them while a root overlay (toast,
collection card, dialog) or the View menu is open, and returns focus to Qt. In-scene popups cannot
be drawn over the page or the editor. Clicks inside them go to the page or the plugin, not to QML.

## 7. Setup, pre-flight, diagnostics

### Setup & Benchmark (Auto-tune this PC)

`View → Setup & Benchmark…` runs a bounded sweep and recommends one encoder configuration. It is
not a dock and it is not saved in the layout.

1. Open the dialog. It shows the renderer, engine version, auto-tune version and the DLL in use.
2. **Advanced** exposes resolution, frame rate, clip length, headroom, time budget, rate control
   and quality. Defaults are 1920 × 1080 at 60 fps, 2 s clip, 1.2× headroom, 75 s budget.
3. **Start sweep** probes FFmpeg and the encoders, builds a lossless reference clip, encodes and
   measures each candidate, then verifies the finalists at real time. Progress is shown by phase;
   the whole run is bounded by the time budget.
4. The result card gives the chosen encoder, resolution, fps, bitrate, quality (VMAF or SSIM),
   speed, headroom and rationale, with the candidate table below.
5. **Apply** writes `stream.encoder`, `record.encoder`, `record.same_as_stream = false` and the
   output size/fps into the engine's current settings document and applies it. **Discard** closes
   without applying.

Apply is refused while a sweep is running, without a result, or when the engine is not running
(`Refused: the engine is not running`). The sweep needs FFmpeg, so run pre-flight first. Closing the
dialog cancels a run in flight but keeps the last result readable.

There is no benchmark tab, no first-run wizard and no platform-selection step in this build.

### Pre-flight checks

`View → Pre-flight checks…` runs five checks in parallel and reports each as it finishes.

| Row | What it checks |
|---|---|
| FFmpeg | Where FFmpeg was found (setting, exe dir, `ffmpeg\bin`, PATH), its version and first stderr line |
| Video and audio encoders | `libx264`, `aac` and the NVENC list; warns when only CPU encoding will work |
| Streaming server | Scheme, host and port only, then a TCP connect (SRT resolves the name only) |
| Recording folder | Exists or is created, writable, free space and estimated hours at the bitrate |
| OBS plugin host | Whether `ferrous-obs-host.exe` is next to the exe (optional) |

The header gives the verdict: `READY`, `READY WITH WARNINGS` or `BLOCKED`. Each row has a status
(`PENDING`, `OK`, `WARN`, `FAIL`), a one-line detail and a fix.

The run only reads — with one exception: a missing recording folder is created, and a temporary
file is written and deleted to prove the folder is writable. **Fix** buttons never change a system:
they open Settings on the right tab and focus the field, or open the recording folder in Explorer.
They cannot install FFmpeg, change the network, free disk space or start the OBS host.

The server is reduced to `scheme://host:port` before display, so a key inside the URL cannot appear
in the dialog or in a log line.

### Import from OBS

`View → Import from OBS…` previews an OBS scene collection and changes the workspace only when you
confirm.

1. **Detect.** The dialog lists collections and profiles found in `%APPDATA%\obs-studio`. If OBS is
   not installed it says so and offers **Scan folder…** (a portable install) and **Browse file…**
   (one collection `.json`).
2. **Pick.** Clicking a collection imports it as a preview. The counts (`scenes`, `items`, `mapped`,
   `unsupported`, `skipped`, `warnings`) and the per-source mapping table appear.
3. **Review.** Every unsupported item keeps a reason. `Runs in OBS` means the item is kept as an
   `obs_plugin` source and needs OBS Studio plus the plugin installed; without that label the item
   is not in the collection. Warnings are listed below.
4. **Confirm.** **Import collection** is the only action that changes the live workspace: it hands
   the document to `ferrous_engine_set_collection` and Scenes/Sources refresh. Detection and
   preview do not touch your current collection.
5. **Profile (separate).** The profile picker and **Apply profile (separate)** are a distinct
   choice. They merge the OBS profile onto the engine's current settings and queue the result
   through the normal apply path. The profile reader never reads OBS's stream key.

Nothing is written to the OBS folders, and the collection is kept in memory until Confirm. Only one
collection is imported per pass. Because the collection is not persisted in this build, an import
lasts until you exit.

### Save diagnostics

`View → Save diagnostics…` writes one local `.zip`. It never uploads, mails or attaches anything.
Opening the dialog **previews** exactly what would be included and creates nothing, not even the
folder:

1. Read the file list with sizes, the destination, the **hidden** field names and the warnings.
2. Add **Your notes** if you want; editing them marks the preview stale, so press **Refresh
   preview**.
3. **Save bundle** writes the archive to `Documents\Ferrous Studio\Diagnostics` as
   `diagnostics-YYYYMMDD-HHMMSS.zip` (UTC). **Show in folder** opens Explorer on the file.
4. Attach the file to your report yourself.

Members: `manifest.json`, `README.txt`, `settings.redacted.json`, `state.redacted.json`,
`env.json`, `notes.txt` (when given) and `logs\…tail.txt` (when a log was given).

What is **never** in the bundle:

- stream keys, destination keys, PINs, passwords, tokens and passphrases — any field named `key`,
  `pin`, `password`, `token`, `secret` or `passphrase` becomes `<redacted>`, a `server` URL loses
  its credentials and query;
- a secret that also appears in free text: known values are scrubbed from the notes, log tails,
  GPU and version strings, and RTMP URLs keep only `host/app/<redacted>`;
- anything that fails the final scan: if a known secret is still found in a member, the write is
  refused (`E_UNSAFE`) and no file is created.

Two limits: values shorter than 6 characters are not searched for in free text (a 4-digit PIN stays
hidden in the settings but could survive in a log line), and paths, device names and log lines can
contain your Windows user name. Open the `.zip` before sharing it.

**No log tail in this beta.** The shell does not pass a log path, so the bundle carries the warning
`no log file was given, so there is no log tail in this bundle` instead of inventing one. The
engine's own log (§9) is not included yet.

## 8. Troubleshooting

Exact messages, what they mean, what to do. Messages in `code` are printed by the shell; anything
else is the engine's or FFmpeg's own text, which the shell shows verbatim.

| Message / symptom | Cause | Fix |
|---|---|---|
| `engine: not built` | `ferrous_ffi.dll` is not next to the exe (and `FERROUS_FFI_DLL` is not set) | Reinstall, or copy `ferrous_ffi.dll` beside `ferrous_qt.exe`. The rest of the shell still works. |
| `engine: ABI invalid` / `ABI mismatch` / `ABI incomplete` | Wrong or older DLL (`invalid`: the version call returned 0; `mismatch`: not `0x00010000`; `incomplete`: an entry point is missing) | Replace it with the one built for this shell. Reinstall the same preview build. |
| `engine: create failed` / `engine: start failed` | The engine could not start; the reason is in the tooltip and `last error:` | Check the status bar tooltip and the engine log. A start failure after a GPU driver change usually needs a restart. |
| `Engine not running` in Scenes or Sources | The engine handle is absent or failed | Fix the chip first; this is a symptom, not a separate fault. |
| `Refused: the engine is not running` (Settings or Setup Apply) | Apply needs a live engine | Restart, confirm `engine: GPU · …`, then apply. |
| Your scenes and sources are gone after a restart | Nothing is persisted in this build; the engine comes back with its one default scene and a default Display Capture | Expected. Re-add them, or import the OBS collection again. Use the egui build for work you need to keep. |
| `NO OUTPUT FFI` chip; `The loaded ferrous_ffi.dll has no output entry points.` | The DLL predates the output ABI | Reinstall the current preview build. |
| `NO AUDIO FFI` chip; `Audio mixer ABI unavailable` | The DLL predates the mixer ABI | Same: replace the DLL. |
| `FFmpeg was not found: not in Settings, next to Ferrous Studio, or on PATH.` | FFmpeg is not bundled | Install FFmpeg and add it to PATH, or put `ffmpeg.exe` beside `ferrous_qt.exe`, or set `Settings → Advanced → FFmpeg path`. The fix text is `Install FFmpeg or set its path in Settings.` |
| Recording or stream goes `FAILED` straight away, pre-flight's encoders row is a warning | FFmpeg is present but has no NVENC, or the encoder name is wrong | Use `libx264`, or install a build with NVENC and type the name exactly (`h264_nvenc`, `hevc_nvenc`). |
| Preview shows the local gradient, never the engine picture | The engine has not published a frame; the status shows `engine shared starting`. If it stays that way, the LUID differed or the ring is unsupported | Check the chip and the engine log. `Child HWND fallback` is a diagnostic path only. |
| Preview is black, a game is in **exclusive fullscreen** | The Windows Graphics Capture path can show a short black frame when it switches to an exclusive-fullscreen game, and the picture may stay black | Run the game in **borderless windowed**. Display Capture here is the WGC path; the egui build's DXGI capture is the documented fallback and is not in this shell's Add Source menu. |
| Display Capture shows the wrong monitor | The shell always adds `monitor_index 0` | Capture monitor 1, or import a collection that already names the monitor. |
| `OBS plugin <kind>: host failed 5 times (<error>) - retry the source when the plugin is fixed` | The OBS plugin host died or failed to start five times in a row (0.5/1/2/4/8 s backoff, budget reset after 30 s healthy) | The last frame is held for 5 s, then a slate. Fix or remove the plugin; `ferrous_source_retry` is the manual retry in the ABI, but this shell has no retry button — remove and re-import the source. |
| Stream card `FAILED` with an FFmpeg/RTMP message | Bad server, bad key, blocked network or no upload headroom | There is no fixed message: the text is FFmpeg's. The key is never echoed. Re-copy the key, confirm the server, and test with a private ingest. The stream-services checks (pasted URL, key in the server field) are not wired in this build. |
| Stream is `RUNNING` but a destination is dead | Partial start | Read the summary/`error` text: it names each failed destination. Fix that record in Settings → Stream → Multistream destinations. |
| fps below target, frames missed climbing | No watchdog incident is shown in this build | Read **Stats** (frame rate, worst frame, frames missed) and **Performance** (graphs, stage cost per frame). Lower the frame rate or output size in Settings → Video, use a hardware encoder, remove filter passes. |
| Preview freezes, outputs fail, `last error:` shows the engine's device-lost message, after a driver update or GPU reset | GPU device loss | **M2 is not implemented: a GPU reset means restarting the app.** There is no automatic rebuild. Save diagnostics, restart, and record what happened (freeze, slate, dialog) so the M2 baseline exists. |
| `TikTok bridge unavailable` | `ferrous_tiktok_ffi.dll` is missing | Reinstall. The rest of the shell is unaffected. |
| `The stored sign-in was rejected. Sign in again.` | The Streamlabs token expired (401) | **Sign out**, then **Sign in**. |
| `output FFI not wired: credentials discarded` | The loaded DLL has no `ferrous_stream_start` | Replace the DLL; the room the dock created is ended again. |
| `VST3 bridge unavailable` | `ferrous_vst3_ffi.dll` is missing | Reinstall. The rest of the shell works. |
| `Open editor` fails with `-4` (`editor_open returned -4: the plugin has no editor`) | The plugin has an edit controller but its `createView` returned null | Nothing is leaked; the plugin stays loaded and its parameters still work. |
| `module "com.kdab.dockwidgets" is not installed` at start | The KDDW QML module was not copied with the exe | Restore the folder as shipped: `com\kdab\dockwidgets\` and `kddockwidgets-qt62.dll` beside `ferrous_qt.exe`. |
| `WebView2 Runtime not found (Evergreen)` in the Browser dock | Microsoft Edge WebView2 runtime is not installed | Install the Evergreen runtime. The rest of the shell works without it. |
| `dock: restore refused` / `dock: restore failed; previous layout restored` | The saved layout is from an older schema or names a dock this build does not have | Expected. Use **Reset**, then **Save**. |
| Filters Apply says `not saved: the collection kept the previous filter chains` | The engine refused the write, or the loaded DLL predates filter persistence | Update the DLL. The local chain is kept, so nothing is lost. |
| `schema defaults (engine not running)` in Settings | Settings opened without a live engine document | Restart the engine; the window is showing schema defaults, not your values. |
| Settings changes vanish after a restart | No settings persistence in this build | Save a **preset** (footer) and load it next time. |
| `Refused: fix 1 error first` (or more) in Settings | The document is invalid | Click the error chip to jump to the field, fix it, then Apply. |
| Something is broken and you want help | — | `View → Save diagnostics…`, add a note and attach the zip. |

## 9. Where things live

| What | Path |
|---|---|
| Dock layout (schema v9) | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json` |
| TikTok settings / session file | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\tiktok.json`, `tiktok.session` |
| TikTok token | Windows Credential Manager (not a file) |
| VST3 plugin state | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\vst3-state.json` |
| Browser profile (WebView2) | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile` |
| Stats hidden rows | Registry, `HKEY_CURRENT_USER\Software\Ferrous\Ferrous Studio Qt Shell` |
| Engine log (rotating) | `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`, `.1.log` … `.3.log` (8 MiB each) |
| Live settings document (read-only dump) | `%TEMP%\ferrous-qt-shell-settings.json` |
| Soundboard pads | `%TEMP%\ferrous-qt-soundboard.json` |
| Settings presets (shared with the egui app) | `%APPDATA%\Ferrous Studio\settings-presets.json` |
| Filter presets (shared with the egui app) | `%APPDATA%\Ferrous Studio\filter-presets.json` |
| Scene templates | none in this build (the template ABI's store is not used by the shell) |
| Recordings | `record.folder`, default `%USERPROFILE%\Videos`; `<pattern>.<ext>` |
| Replay clips | same folder; `Replay <timestamp>.<ext>`, vertical clip `Replay <timestamp> (vertical).<ext>` |
| Diagnostics bundles | `%USERPROFILE%\Documents\Ferrous Studio\Diagnostics` |
| Scenes, sources, settings | **in memory only** in this build |

The engine log is written by the Rust engine through `ferrous_ffi.dll`, so it appears even though
the Qt shell has no logger of its own. The shell's own lines (`[engine]`, `[layout]`, `[vst3]`,
`[browser]`, and every `qml:` line) go to **stderr**. The exe is a GUI-subsystem program, so to see
them:

```bat
set QT_ASSUME_STDERR_HAS_CONSOLE=1
ferrous_qt.exe 2> stderr.log
```

Run it from the folder that holds `ferrous_qt.exe` (add the full path if you prefer).

### Environment flags

Set them before starting the app. All are read at startup.

| Variable | Effect |
|---|---|
| `FERROUS_PERF_LOG=1` | Per-frame timing and a `pipe/frame` counter line every 5 s: frame rate, where frame time went, GPU wait, per-pass GPU time, passes/copies/readbacks. |
| `FERROUS_GPU_STATS=1` | Force GPU pass timestamps from process start. The Stats/Performance docks turn timestamps on while either is visible anyway; this keeps them on regardless. |
| `FERROUS_CAPTURE_STATS=1` | Capture path and rate, for example `capture: WxH delivered …/s, accepted …/s, tone-mapped …/s avg … ms, path gpu\|cpu`. |
| `FERROUS_STARTUP_LOG=1` | Startup timeline: window shown, `ENGINE_STARTED`, first frame, all in ms from process start. |
| `FERROUS_LOG_DIR=<folder>` | Move the rotating engine log out of `%LOCALAPPDATA%\Ferrous\logs`. |
| `FERROUS_CONFIG_DIR=<folder>` | Move the config service's folder (presets). Useful for a portable copy. |
| `FERROUS_FFI_DLL=<file or folder>` | Load `ferrous_ffi.dll` from an explicit path. |
| `FERROUS_*_DLL` (`TIKTOK`, `VST3`, `FILTERS`, `MULTIVIEW`, `AUTOTUNE`, `CONFIG`, `OBSIMPORT`, `PREFLIGHT`, `DIAGNOSTICS`) | Per-bridge DLL override, same shape. |
| `QT_ASSUME_STDERR_HAS_CONSOLE=1` | Print Qt/QML diagnostics from the GUI-subsystem exe to stderr. |
| `QT_SCALE_FACTOR=<n>` | Force a device-pixel ratio (for example `1.25`). Useful when testing docking, the browser and the VST3 editor at 125 %. |

`FERROUS_GPU_STATS`, `FERROUS_PERF_LOG`, `FERROUS_CAPTURE_STATS` and `FERROUS_STARTUP_LOG` are the
only variables the diagnostics bundle reads (plus anything added through `env_allow`). It records
whether they were set, never their contents.

### Keyboard

| Key | Action |
|---|---|
| `1` `2` `3` | Graphite, Studio Glass, Broadcast |
| `Ctrl+,` | Settings |
| `F2` | Rename the selected scene or source (list has focus) |
| `Delete` | Remove the selected scene or source (list has focus) |
| `Space` | Hold the selected Soundboard pad (dock has focus) |
| `Esc` | Close the open dialog |

## Appendix: features described elsewhere that are not in this shell

Useful when a document, a commit message or the egui guide mentions something you cannot find.
Each row names the library that exists and the panel that does not.

| Area | State |
|---|---|
| Profile/collection persistence, profiles, named layouts | Not implemented. Layout only. |
| First-run migration (`ferrous-migrate-ffi`) | Opt-in first-run wizard (settings + scene collection); the dock layout is reported only. |
| OBS import extras | One collection per pass; no encoder choice from the profile; no multi-collection pass. |
| Scene templates and collection merge (`ferrous-templates-ffi`) | Library only. |
| Scene doctor (`ferrous-scenecheck-ffi`) | Library only. |
| Loudness meter and gain advice (`ferrous-loudness-ffi`) | Library only. |
| Chat rules, commands, gift triggers (`ferrous-chatrules-ffi`) | Library only; no chat moderation UI. |
| Stream services catalog, key validation, bitrate ladder (`ferrous-streamservices-ffi`) | Library only. Settings has a six-entry Service list that fills the server. |
| Watchdog incidents (`ferrous-watchdog-ffi`) | Library only; §3 lists the incidents the ABI defines. |
| Signed update check (`ferrous-update-ffi`) | Library only. `Settings → General → Check for updates at startup` has no effect here, and there is no update check at all. |
| Settings `ui.preflight` ("Check for problems before recording or streaming") | Has no effect: pre-flight is manual only. |
| Settings `ui.theme`, `ui.glass`, `ui.ui_scale`, `ui.high_contrast`, `ui.meter_patterns`, `ui.max_fps` | Cosmetic settings for the egui shell. The Qt shell has its own theme buttons, OS scaling and dock timers; applying these changes nothing here. |
| Vertical canvas editor | `Settings → Video → Vertical canvas` sets the size, but there is no Vertical dock or per-scene vertical placement editor. |
| Studio Mode, transitions, projector, multiview output | Not implemented. The Multiview dock is configuration only. |
| Remote control (obs-websocket) | Settings fields exist; the server is not started by this shell. |
| Hotkeys | The Hotkeys tab records chords (Record/Clear/Add binding), validates and conflict-checks them, and registers them with Windows; Hold-pad release still needs a low-level hook. |
| Soundboard audio | Pads log and persist but play nothing; no file picker, no global hotkeys. |
| VST3 as an insert | Plugin hosting and editing only; no audio routing, no filter picker. |
| Audio solo | The engine has a global solo and the ABI exposes it; the mixer bridge and strip do not call it (the strip menu text is stale). |
| Audio device pickers | The ABI can switch devices; the Settings fields are free text and the Devices list is read-only. |
| Per-source cost, GPU engine breakdown | Not exposed by the stats ABI. |
| Projector/multiview window, browser page→host JS bridge, browser downloads/context menus/new windows | Not implemented. |
| HDR / 10-bit | Out of scope; SDR 8-bit only. |
| GPU device-loss recovery | Not implemented; restart. |
