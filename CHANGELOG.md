# Changelog

Newest first. What changed for people using the app. Older entries link to work logs that are now in
[`docs/archive`](docs/archive/README.md).

## v1.3.2 - 2027-01-01

### New

- **Rehearse.** A button under the picture lets you pretend to be live for 30 seconds. Nothing goes online. Then you watch
  it the way your viewers would have, with your stream's own picture, quality and sound. Eric tells you when the game
  drowns you out, nobody can hear you, the stream is quiet, the webcam is dark, the picture is black or it stuttered, and
  jumps to where it happened. What can be fixed is one click, with a Before and After, and can be undone. **Phone size**
  shows whether people on a phone can still read it. It works for landscape and vertical. It tests your PC, not your
  internet.
- **Update now.** When there is a new version, Ferrous Studio can download it, check it, install it and open again. It
  only does that when you click **Update now**, and not while you are live or recording.
- **Ferrous Studio asks when it is about to record a picture you aren't looking at.** With only the vertical picture on
  screen and the switch on Landscape, Record and Go Live show both pictures live and ask which one you mean: vertical,
  landscape or both. A hotkey never asks. It starts, and a note says which picture goes out.
- **Clock source.** The time, a countdown or a stopwatch, with the same font, color and outline choices as Text.
- **Hotkeys for everything.** Settings → Hotkeys now lists every action, with your own scenes, sources, channels, media and
  sounds, and you press **Set** next to the one you want. New ones: push to talk, push to mute, volume up and down, next
  and previous scene, play, pause and restart media, Studio Mode, cut and fade, the virtual camera, the preview and the
  recordings folder. You can search by word or key, and one key may do two things.
- **Your game gets the keys too.** A hotkey used to be taken away from every other program, so push to talk on V would
  have left V dead in the game. A hotkey also works while you hold Shift or Ctrl for something else.
- **Recording markers.** Press **Add Marker** in Controls while you record, or give it a hotkey. The new **Markers** panel
  (Docks menu) is where you name them or take them out. When you stop, they are saved beside the recording in a
  `.chapters.txt` file, and **Copy for YouTube** copies them for your video's description.
- **Pause, restart and move through media.** A media source's properties show where it is, with Pause, Restart and a
  position slider.
- **Invert and Sharpen** filters.
- **Bigger TikTok gift moments.** Large gifts unfold glowing wings around the gift. The card shows the time left and how
  many gifts are waiting. **Later** moves it behind the next one, **Skip** keeps it on your thank-you list, and
  **Thanked** takes it off.
- A **Buy me a coffee** link at the bottom of the Help menu.

### Better

- **Smoother motion when capturing a fast display.** On screens above 120 Hz, display, window and game capture took their
  60 pictures a second at uneven moments, so motion stuttered slightly. On 180, 240, 360 and 480 Hz the steps are now equal,
  and on 144 and 165 Hz they are closer.
- **A busy TikTok LIVE chat uses much less of the graphics card.** **Settings → Appearance → Window frame rate** now
  covers everything that moves in the window. Animations used to skip it, and could redraw the whole window more than
  600 times a second.
- **The advice on stream volume follows what you do.** It goes by the last 30 seconds of sound instead of the average
  since the stream or the app started, which hardly moved after you turned something up. It also no longer asks you to
  turn up a source whose slider is already at the top.
- **Cleaner sound** from devices that run at 44.1 kHz. High notes keep their level.
- **Ferrous Link's Lowest delay uses about a fifth less network** for new links, with a picture quality of 88 instead of
  92. Links you already made keep theirs. A link's details also show how many pictures were sent and how they were made.
- The TikTok LIVE counters fade softly from one number to the next. The digits used to be cut off while they changed.
- The line after a recording no longer shows a "drift" number. It mentions picture and sound only when they end a tenth of
  a second or more apart.
- Dialogs, buttons and text sizes match across the app.

### Fixed

- **Ferrous Link shows every picture.** Two PCs never run at exactly the same speed. Each time their clocks drifted past
  each other, the receiving PC skipped every second or third picture for about five seconds: a stutter that came and went.
  Now each picture gets its turn. In a ten-minute test of two such PCs, between 880 and 8,799 of 36,000 pictures were
  lost before, and at most 3 now. A picture may wait up to half a frame (8 ms at 60 fps) longer for it.
- **Ferrous Link shows the same picture on both canvases.** The landscape and the vertical picture each asked for the
  newest one, a moment apart, so the vertical one could miss a picture the landscape one had already moved past. A
  recording lost 15 in two minutes. One like it now lost 1. A Link that shows a still picture also lets the app
  rest.
- **Display, window and game capture no longer skip a picture when two changes come close together.** The second one was
  thrown away or came too late, so a 30 fps video could stutter for seconds at a time whenever something else on the
  screen moved as well, even Ferrous Studio's own window. This went into recordings, streams and Ferrous Link alike. In a
  test with ten such changes a second, 66 to 121 of 1,800 video pictures were lost before and at most 2 now. A real
  recording from a 240 Hz screen went from 51 lost in 75 seconds to none in over two minutes.
- **Adding a DXGI display capture no longer shows an error for a second.** The small preview in the source picker had not
  let go of the screen yet.
- **Display, window and game capture no longer stand still after the first moment.** On a screen without HDR, Ferrous
  Studio kept every picture Windows had room for, so on some PCs no new one could arrive and the capture stayed a still
  picture. Switching the source to DXGI worked around it.
- **Recordings and streams keep their last moments, and stop about a second sooner.** With NVIDIA encoding, Stop was not
  noticed while pictures were still coming in. Ferrous Studio gave up waiting after a second, and the newest pictures
  (about a fifth of a second) never reached the file, so the picture ended before the sound.
- **Picture and sound line up, from the first moment to the last.** Recordings and streams now place both by the moment
  they happened. With NVIDIA encoding they could start up to a few tenths of a second apart, and every time the graphics
  card was late or the app hitched they could slip a little further. In a test with a busy card, a flash and a beep that
  happened together were 150 to 500 ms apart in the file before, and less than 1 ms now. The sound also ends with the
  picture.
- **Sound no longer stays late after a hitch.** When the PC was held up for a moment, a microphone or the desktop sound
  could end up as much as 60 ms behind the picture and stay there until Ferrous Studio was closed. It now catches up by
  itself within a few seconds, without a click.
- **Short recordings keep their sound.** One that was stopped in its first five seconds or so could be silent.
- **A recording starts even when the PC is very busy.** If FFmpeg needed more than 15 seconds to start, the recording was
  given up and restarted over and over.
- **A recording is finished even when the PC is very busy.** FFmpeg had 15 seconds to write the last of it after Stop and was
  then ended, which cost the last moments of the file. It now has a minute, in the background.
- **A recording that was interrupted is joined again reliably,** including its vertical one, and one that was interrupted
  in its first seconds.
- **TikTok LIVE chat no longer bounces in a busy room.** Once a chat held 2,000 messages, every new one snapped the whole
  list up by a row and let it slide back down. It also stays put while you resize its panel.
- **TikTok LIVE counts everything while Ferrous Studio is minimized.** A busy room filled the chat's waiting line in about
  a quarter of an hour, and later messages, gifts and diamonds were lost.
- **Browser sources no longer get stuck on an old picture after a change.** On a busy PC, a new address, size or CSS could
  leave the old page showing for 30 seconds. The first picture of a page, or the news that it crashed, could also be missed.
- **The corner handles stay within reach** when a source hangs off the canvas.

## v1.3.1 - 2026-12-31

- **Update checks now work.** The update-signing key was lost, so a new key was generated and this build trusts both the old and the new key. The first signed `update-stable` feed will be published with this release, so Help → Check for updates can find newer versions instead of reporting that the feed is not published yet.
- **Rendering fixes from a pipeline bug sweep.** A Studio take now swaps preview and program (the old program becomes the preview); cutting mid-transition ends the blend at once instead of blending into the new scene. A full-canvas opaque layer with a blend mode (Multiply, Screen, …) is blended correctly instead of passing through raw, the shared preview can no longer be overwritten while a consumer is still sampling the previous frame, and held GPU capture frames keep their fence alive after a capture resize instead of dropping the shared GPU path. Empty scene collections no longer crash the render loop, and several invalid-input paths (odd NV12 sizes, zero-size frames, zero-scale groups) are now guarded instead of panicking.
- **GPU capture stays safe when the graphics card stalls or a window resizes.** A decoded picture whose conversion never finishes is now kept held instead of being released back to the decoder mid-conversion, and HDR tone-mapping no longer reuses a shader view for a recycled texture of a different size. Hand-edited scene files with non-finite or non-positive transforms are repaired on load instead of producing a broken placement.

## v1.3.0 - 2026-12-30

- TikTok LIVE chat has grouped dark context menus, message actions, a username/recent-account switcher, reading anchors and Resume live. Questions can be answered, dismissed or restored. Gift spotlights have adjustable durations, visible actions and reliable receipts when skipped; counters keep stable digit widths and earnings are labeled as estimates.

- The compact TikTok LIVE dock has an illustrated gift spotlight and activity strip. Select the gift to thank or defer it. Composer shortcuts open gifts and chat options, including the repost reminder.
- In the compact TikTok LIVE dock, large gifts use a horizontal card with the sender, real gift art, diamond value, and Thanked/Later actions. The card eases into the chat receipt when it leaves.
- TikTok LIVE defaults to a compact three-counter header and starts a short chat at the top of its feed. The expanded graph and supporters remain available from Chat options.
- TikTok LIVE places recent room activity above chat, uses underlined tabs, and keeps rolling viewer, diamond and earnings counters above a large gift. The existing graph and controls remain available.
- The TikTok gift receipt rearranges its text at narrow dock widths, and chat headers reserve timestamp space only when it fits.
- Large TikTok gifts now hold their chat receipt until the top celebration finishes, then the receipt grows and fades into the feed. Gift surfaces use a deeper violet palette, and wheel scrolling takes control of the chat immediately.
- **TikTok LIVE chat arrives smoothly.** New messages and gift cards expand and fade into the feed; join summaries ease in; the large gift takeover fades and settles into place. The dock follows Ferrous's Animations switch even when Windows effects are off, and chat timestamps use 12-hour time.
- **Browser GPU handoff handles edits and host failures.** Custom CSS applies, copies follow the source frame rate, and settled page or capture-size edits restart the host. If a running host fails, the normal browser path takes over on retry. Browser properties can enable the experimental path for all fixed-size browser sources in the collection in one step.
- **Browser sources recover when the GPU handoff cannot start.** The WebView2 host now confirms
  capture is ready before taking over. If initialization fails or times out, the source starts
  through the normal browser path instead of showing no picture and repeatedly restarting.
- **Recordings and streams keep their picture quality on NVIDIA cards.** H.264 output now always uses the High
  profile (previously left to the driver's default, which varies), and AV1 output uses 10-bit internal precision
  when the graphics card supports it — less banding in gradients, same settings. Measured: on an 8-bit source the
  10-bit path costs about 0.6 % more bytes for about 0.15 dB more PSNR; the real gain is headroom, not size.
- **Recordings keep sound locked to the picture from the first frame.** The audio track now begins exactly where the
  first picture does, so sound can't start late against the picture when a recording opens under load.
- The hardware capability warnings (Settings → Video, and the presets) quote the current render measurements —
  1.13 ms of work per frame at 1080p60, 2.91 ms at 4K60 — instead of the older first-capture numbers. The
  warnings themselves are unchanged, and the "measure it yourself" hint now names a tool that still exists.
- **Mixer meters** keep moving while levels change instead of freezing, and stay smooth whenever the window is
  visible, even if another window has focus. They still settle when levels are steady and stop while minimised or
  covered.
- **Browser sources** have a new **GPU handoff (experimental)** switch. When it's on, the page renders inside Ferrous
  Studio and the picture is handed straight from the graphics card, like OBS, instead of being copied through memory
  every frame. It falls back to the normal path on its own when the session can't host a webview. Needs a restart to
  take effect, and it's off by default.
- A looping **animated WebP** in a media source no longer plays a moment and then freezes. The loop lost its pictures
  after the first pass; it now keeps playing. PNG, JPEG and BMP pictures get the same fix, and GIF and video clips
  are unchanged.
- When another app keeps your sound device to itself, Ferrous Studio says so once, in plain words. It showed a Windows
  error number, three times over, and again every few seconds.
- **GoXLR channels** that couldn't be opened stayed silent without a word. They are tried again until they work, also after
  the GoXLR was unplugged, and you are told.
- **Set up my GoXLR** also picks its Chat Mic as your microphone, as it always said it did.
- No more warnings about the headphone buttons' sound device while none of them is on.
- The picture no longer waits for the graphics card to finish the one before it when nothing needs it back. That could
  hold Ferrous Studio at 50 fps instead of 60 while another window was in front, with the card almost idle.
- The preview follows its selected frame rate more closely when the canvas runs at a different rate. In Studio Mode,
  the live picture keeps updating while you edit a still scene.
- The GPU preview draws only on the ticks the window can use. A vertical output can run with its preview hidden
  without drawing preview frames. A Ferrous Link sending a single source no longer pins the main canvas at full size.
- Preview repaints follow the window's last present. A new frame can be shown as soon as the window has room for it.
- The TikTok LIVE chat dock connects again. It used to sit forever on "Connecting" because two encryption libraries
  were compiled into the app at once, which silently crashed the connection task before it could report anything.
- The TikTok LIVE chat dock finds an account whatever case the handle is typed in. TikTok only answers for the exact
  lowercase username, so a mixed-case handle used to say "No TikTok account"; it is now retried lowercased once.
- The TikTok LIVE dock's error messages and status notes read the same way everywhere: they start with a capital letter
  and end with a period, like the rest of the app.
- **Browser sources** have a new **Match capture size to canvas** switch. When the item is shown smaller than its page,
  fewer pixels are captured, which is easier on the processor and memory; the page layout stays the same.
- **Browser sources imported from OBS** now turn **Match capture size to canvas** on by default, like new browser
  sources. Existing browser sources keep their setting; turn the switch on in the source's properties to shrink their
  capture, or import the scene again.
- Browser sources showing a screen-sharing page use less processor: the page's pictures go through the fast decoder
  built for them. Other pictures are unchanged.
- Packaging a release no longer rejects a version that ends in `.0` (like 1.2.0): the version check kept the extra
  zero and refused the correct build.

## v1.2.0 - 2026-12-27

A new look, a much lighter preview, and a lot of small things that were in the way.

### New
- **Three stingers to use right away:** Molten, Burn and Forge, made for Ferrous Studio, with sound.
- **Stingers play their own sound,** with a volume beside the other stinger settings.
- **Redesigned from top to bottom.** Every panel, menu, dialog and settings page shares one look, with colored icons and
  plain words. It keeps OBS's arrangement.
- **One top bar.** Menus, search, live time, recording time and your microphone share a row with the window buttons. A
  thin red line shows you are live. **Settings → General → One top bar** brings the Windows title bar back.
- **Three matching themes.** Ferrous, Nebula (was Studio Glass) and Midnight (was Broadcast), plus high contrast. They
  share one design and change only its colors. Midnight no longer paints the window red as if you were live.
- **See a source before you add it,** live and with its settings.
- **A new app icon.**
- **Eric is a robot now.** He checks your setup, fixes what he can and takes you to the rest. His jokes and his moving
  about can each be turned off.
- **Setup** handles several places to stream at once and listens to your microphone while you talk.
- **Ask before stopping a stream,** on by default.
- **TikTok LIVE** shows the real gift pictures in chat.
- **Calmer TikTok panels.** Your profile picture, titles you used before, and a warning with an Unmute button when your
  microphone is muted before a LIVE.
- **A Docks menu,** where panels are switched on and off without the menu closing.
- **The replay buffer can start with your stream.** Settings → Recording → Start with your stream.
- **Short fades and slides** in menus, buttons and pages, and dragging at your screen's full speed. A window nobody
  touches draws no more often than before. **Settings → General → Animations** turns them off.
- **The landscape preview has a detail setting** too, beside the vertical one.
- **Undo covers more:** volumes and closed panels too, and it says what it took back. Muting is never undone, so it can't
  open your microphone by surprise.

### Lighter
- **Graphics card use with the preview on is under 1 %** in Task Manager on an RTX 4070 Ti SUPER, where 1.1.6 could show
  far more. A good part of that was Windows counting the card as busy when it had already finished.
- Studio Mode, Multiview, transitions and nested scenes stay on the graphics card.
- The preview stops while another window fully covers it. Streams and recordings don't change.
- A dozen browser sources need less than half the memory, and a third of the processes.
- Browser sources take about half the time per picture. Only the part that changed is sent to the card.

### Fixed
- See-through WebM videos lost their transparency, so a stinger covered the scene in black.
- Starting a stream or recording could freeze the app when the graphics card had run out of room.
- Every stinger held up the picture for a moment, and its first pictures were lost.
- The TikTok panel used more and more memory during a long LIVE while it was hidden.
- The advice on stream volume counted all the sound since the app was opened. It now starts over with each stream.
- Muting and moving a volume slider could click.
- The volume sliders' knobs had jagged corners, and the lock and eye in Sources were small and washed out.
- The soundboard's headphone button did nothing, and its volume wasn't kept.
- Closing the window while it was minimized lost its size.
- Sound from a scene you were only preparing in Studio Mode, or that showed in Multiview, could be heard on stream.
- Desktop sound could go silent for good with Voicemeeter and similar devices.
- Some choices of file type and sound format recorded silence or failed to start. The app now offers what fits, and says
  what it will use instead.
- Replay clips couldn't be saved with an AV1 encoder.
- A blank window flashed the first time you pressed + in Sources.
- Settings could grow until it filled the screen, and its pages reopened scrolled to the bottom.
- Typing a name in a menu closed the menu.
- Closing the app while it was minimized made it open tiny for a moment the next time.
- Undo could get stuck and do nothing.
- **Browser sources can't run away with your PC's memory.** There is only ever one browser, crashed pages and windows a
  page opened by itself are cleaned up, a page that keeps failing is tried less and less often, and Windows holds the
  browser to a memory limit. Typing an address no longer opens a page for every letter.
- **Display Capture (DXGI)** could flicker or freeze, and showed a rotated monitor sideways.
- With several monitors, HDR brightness is now measured for each one.
- Cameras and videos could go blank for a moment.
- Network cameras (RTSP) had no sound, and one that was switched off could leave a process waiting for good.
- The TikTok chat showed somebody else's LIVE after you had watched one and then went live yourself.
- Application Audio went silent when the program was restarted.
- **Game Capture** started over again and again with games that show their frame rate in the window title.
- **H.264 on NVIDIA cards** could stop after two pictures and leave a Ferrous Link black. A Link whose encoder stops now
  starts again by itself.
- Starting a second output, such as a recording during a stream, could stop the first one's encoder for a moment.
- Ferrous Studio now tells you when a game is using so much of the graphics card that your video skips pictures.
- The Performance Monitor counted Link pictures it left out on purpose as lost.
- The bottom bar showed Ferrous Studio's processor use per core, so it could read above 100%.
- **Let Ferrous Studio go first on the graphics card** now covers screen capture and encoding too, not only drawing.
- **Ferrous Link:** a lossless link on a bad network could show a wrong picture, and a source coming back into a scene
  could start with a broken one.
- The soundboard's channel in the mixer ignored its headphone button, and forgot its volume, mute, tracks, delay, filters
  and name. Muted GoXLR channels could unmute themselves.
- **Help → User guide** opened an old version of the guide.

### Changed
- The installer needs Windows 10 version 1903, as screen capture always has.

## v1.1.6 - 2026-12-02 - game-friendly Ferrous Link and interface polish

### Capture
- **Display Capture (DXGI)** is now a real Add Source option with a raw `IDXGIOutputDuplication`
  backend. On a 2560×1440 240 Hz HDR display showing full-screen 60 fps content it published
  60 frames a second with a maximum gap of 17.4 ms and 9.1% average 3D, and no Copy, Encode or
  Decode work. It composes the cursor itself (colour, legacy and monochrome), tone-maps each HDR
  monitor, releases every frame immediately and bounds the acquire at 3 ms. It keeps the display
  awake (`ES_DISPLAY_REQUIRED`), because DXGI cannot capture a monitor that is already off, and it
  captures at most 60 fps. WGC remains the default and the fallback for new scenes. The Add Source
  label is **Display Capture (DXGI)**.

### UI
- **The shell now follows the concepts.** Studio Glass gets the white glass film, lavender
  hairlines, tinted top/status bars with hairlines, visible tab bars on every dock, a 26 px
  gradient logo and version chip, a 30 px status bar, a rounded preview with PROGRAM/fps badges,
  the controls order from the concept, and vertical mixer strips with M/S tags, a dB scale and
  gradient meters. All of it is ordinary painter geometry: no new GPU pass and no continuous
  repaint.
- **Fresh profiles open with the vertical strip mixer**; existing profiles keep their choice.

### Performance
- **A static Link no longer re-encodes.** The hardware (H.264/HEVC) Link now holds the last picture
  while the canvas is unchanged instead of re-encoding it 60 times a second. A connected Link with
  no sources or a still scene drops from tens of percent of GPU to almost nothing; one keyframe is
  still sent about once a second while the scene is still (and on receiver connect), so late joiners work.
- **Whole-app X3D scheduling.** New **Settings → Video → Advanced rendering → CPU placement (X3D)**
  with **Auto / Always / Off**. On a CPU with two L3 groups of different sizes (Ryzen X3D), Auto
  confines Ferrous and its child processes to the frequency CCD while a fullscreen game is focused,
  leaving the cache CCD to the game; Always keeps it there; Off leaves affinity alone. The split is
  detected from the L3 topology, not a model list. Link's software workers are sized to that CCD and
  run below normal priority.
- **Gaming preset for hardware Link**: P5 and 40 Mbps in one click, with a corrected note that the
  preset affects GPU work per frame.
- **Link pushes follow the frame count**, so a slow tick can no longer skip a 16.7 ms send slot and
  create a 33 ms gap.

### TikTok LIVE
- **A room ends durably.** The room id is kept until Streamlabs confirms the end (404 means done),
  with retries and backoff, and an unfinished end is retried on the next launch.
- **Stopping is bounded**: a room that is still being created can be cancelled, and ending the room
  on exit takes no more than 1.5 s.
- **Sign-in and media are bounded**: an expired sign-in (401) asks you to sign in again instead of
  retrying; gift images have timeouts and size caps and decode off the network thread; chat
  disconnects when the room ends.

### Fixes
- **Old theme ids are migrated and written back.** Thunderhead, Vapor, Synthwave, Aurora, Nebula,
  Sakura, Rainfall and Neon Noir were glass themes; they now become **Studio Glass** instead of
  Graphite, and a migrated glass profile that had glass effects off becomes **Full** so the style
  actually shows. AMOLED/Bloodmoon go to Broadcast, Ember to Graphite. The stale id is normalised
  on load, so it cannot linger in a profile across saves. The unused `gore` field is gone.
- **Uninstall can remove your data.** The uninstaller asks whether to delete settings, scenes,
  profiles, sounds, WebView2 data, caches and logs, plus leftovers from older Ferrous/Ember
  versions. Recordings in your Videos folder are never touched. Silent uninstall keeps data unless
  `/CLEAN=1` is passed.

### Build and release

## v1.1.5 - the interface styles release

The old theme list is gone. The three concept directions are now the only styles, and each one is a
complete look.

### UI
- **Three interface styles**: **Graphite**, **Studio Glass** and **Broadcast**, from the design
  concepts. Settings → General previews the style as you click and keeps it when you press OK; the
  previous theme ids migrate to the closest new style, so saved settings keep working.
- **Studio Glass** panel styles: Solid, Frosted and Full glass over the static backdrop; Full adds the
  light sheen and bright edge.
- **Static backdrops**: the Studio Glass glows are painted once and hold still; the drifting, raining
  and twinkling backgrounds are gone, so an idle window stops repainting for the backdrop.
- **System typography**: Segoe UI / Semibold / Consolas loaded from the OS with an egui fallback, one
  type scale (Small 10.5, Body/Button 12.5, Heading 16, Monospace 12, display 26, caption 10.5, dock 10).
- **Vector icons**: monochrome shapes drawn with the egui shape tessellator on a 16×16 grid; no icon
  font and no texture.
- Buttons, toolbars and source menus use the vector icons; the source context menu leads with Raise /
  Lower.
- Keyboard focus, hover, pressed and disabled states on every new control.

### Performance
- No animated backdrop: an idle window no longer schedules backdrop animation repaints.

## v1.1.1 - the performance and field-fix release

This release is about cost, not features. The compositor, captures and audio engine stop working
when nothing can see the result, a live Link allocates less per frame, and the window stays
responsive while idle. There are no protocol changes, so a 1.1.0 PC and a 1.1.1 PC can connect.

### Performance
- **Idle preview**: the canvas is composed only when the preview is due; an unchanged scene with a
  GPU preview is served from the memo, and the virtual camera is fed at 30 fps instead of on every
  composed frame.
- **Preview cap**: an unlimited preview is held to the window's redraw rate.
- **Capture at the canvas rate**: display/window/game capture, FFmpeg and Media Foundation media and
  browser screencasts no longer run faster than the canvas; HDR tone-mapping reuses its source view.
- **Browser idle**: an unpolled browser source stops its screencast and image decode after a second.
- **Audio**: muted channels skip the VST3/RNNoise chain, mix and monitor buffers are reused,
  monitoring pushes nothing when idle, and the Soundboard caps voices and decoded audio.
- **Link**: lossless and JPEG codec scratch buffers are reused, and JPEG decode skips the alpha
  write. The encoded bytes are unchanged (tested).
- **UI**: the frame cap does not sleep the UI thread, layout is saved only when it changes, GoXLR
  detection backs off with no device, TikTok starts on first use, shutdown has no fixed wait, an
  idle profile is not rewritten, and effect-panel bookkeeping no longer grows.
- **System monitor**: starts paused and samples only while Stats or Performance is open.

### Fixed
- The Windows version resource reports the real build version; it was fixed at 1.0.0.
- Scene collections keep the previous copy as a `.bak`.
- Crash reports are pruned to the newest five at startup.
- The preview redraws after a scene change or a transition ends, and after a preview resize.
- TikTok LIVE events, gift textures, failed image URLs and downloads are bounded; Link discovery
  remembers a bounded number of names.
- Rust dependencies updated, with the Windows crates kept on one generation.

### Build and release
- Media, multitrack and transition tests wait for the engine instead of sleeping a fixed interval.
- CI uses `actions/checkout` 7.
- Version 1.1.1.

## v1.1.0 - the full-source reconciliation

This release brings the newer full source together with the security, UI and release work from the
1.0.2-1.0.3 line. The newer source contributes GoXLR, Soundboard, the TikTok LIVE dock/chat,
Bloodmoon, native Link decoding, HDR capture and the later performance passes; this line contributes
Link protocol v4, diagnostics, the update check, the calmer UI, accessibility, fuzzing and the
release tooling.

### Security
- **Ferrous Link protocol v4**: SPAKE2 (ristretto255) replaces the PIN/SHA-256 verifier. No offline
  verifier is sent, fresh ephemeral secrets give forward secrecy, and the `Hello` is the PAKE
  associated data. Both PCs must run this build; older peers get the "different version" message.
- A PIN-protected receiver refuses an unencrypted sender; handshakes are capped at 64 KB; one source
  IP is limited to 12 attempts per 10 seconds; a failed OS random generator fails closed.
- Weekly cargo-fuzz targets cover the framing, `Hello`, discovery, AEAD, codec-header and PAKE
  parsers.

### New from the newer source
- **TikTok LIVE dock and chat**: sign in, create the room with title/category, hand its server/key to
  the stream, and show chat, gifts, follows and live numbers.
- **Soundboard**: pads with custom files, OneShot/Loop/Hold, per-pad volume/colour, global hotkeys,
  ducking, and synthesized starter sounds.
- **GoXLR / GoXLR Mini**: detects the device by name and adds System/Game/Chat/Music/Sample and the
  Chat Mic as mixer channels.
- **Bloodmoon** theme effects, native Link decoding, GPU ring buffers, TS demux, HDR capture and the
  later camera/media/output optimizations.

### UI and accessibility
- One **Project** menu; the Edit menu is gone (Transform is in the source menu, Settings is in File,
  the ⚙ button and **Ctrl+,**). Five top-bar menus in Advanced.
- Controls puts Record and Stream first; replay, the virtual camera and Studio Mode sit in a
  self-opening **More** row.
- Settings shows five everyday tabs and puts Hotkeys, Ferrous Link and Advanced under **More**;
  search focuses on open, Enter jumps to the first match, Esc closes without applying.
- **Focus mode** (View) keeps only the preview and controls.
- Visible keyboard focus, keyboard source navigation, fader arrow keys, AccessKit names, and the
  calmer source rows (lock/vertical controls on hover, but still in the menu).
- **Save diagnostics** and the GitHub update check.

### Build and release
- `tools/release.py` has unit tests; the winget step updates the installer manifest's version too.
- GitHub issue forms and the `winget-pr` automation.
- Version 1.1.0; GPL-3.0-or-later because of the TikTok LIVE dock.

## v1.0.0 - Ferrous Studio

The first release under the new name, with an installer. Highlights since v0.4:

### New
- **Renamed to Ferrous Studio.** Settings, profiles, scenes and plugins are copied from `%APPDATA%\Ferrous` to `%APPDATA%\Ferrous Studio` on first launch (the old folder is left as it was). The virtual camera is now "Ferrous Studio Virtual Camera".
- **Windows installer** with everything included: FFmpeg (GPL build with every encoder), the virtual camera, the OBS plugin host, the example plugin, the C runtime built into the exe, WebView2 installed where it's missing, and an optional Windows Firewall rule for Ferrous Link. A portable zip is published alongside it.
- **Preview straight from the GPU** (Settings → Video → *GPU preview*): the compositor and the window share one GPU device, so the preview is drawn from the canvas texture with no copy back to the CPU, as OBS does.
- **Vertical-only mode**: hide the main canvas and keep just the vertical one when you only stream vertically; the main picture isn't composited while nothing uses it.
- **A monitoring button on every mixer channel**, like OBS: one click to hear a channel through your monitoring device, one click to stop.
- **Ferrous Link by computer name**: type the sending PC's Windows computer name (or the Link's name, in any case) instead of its IP address; the list of senders shows which PC each one is on, with a firewall hint when nothing appears.
- **Ctrl+Shift+F12 saves a screenshot** of the Ferrous Studio window as a full-resolution PNG (in `%APPDATA%\Ferrous Studio\screenshots`), handy for bug reports.
- **Encoder preset for Hardware Links** (Settings → Ferrous Link): P1 (fastest) to P7 (best quality), P6 by default: cleaner detail at the same bitrate, on the GPU's own video engine so games keep their frame rate.

### Better
- **Cleaner docking**: tab bars appear only where a dock holds more than one tab; single docks get a small corner title that stays readable on every theme. Docks still snap together exactly as before.
- **Performance Monitor and Stats** scale to any dock size: steady graph cards, summary rows that don't jump, multi-column stats in wide docks, no wasted space.
- **Controls** fit narrow docks without scrolling; the settings cog and Recordings button always stay visible.
- **Hardware Links**: a keyframe every 2 seconds instead of every second (fewer quality pulses).

### Fixed
- **Changing a Hardware (NVENC) Link setting froze Ferrous until Windows closed it**: the old Link and its GPU encoder waited on each other. A restart now takes about a tenth of a second.
- **Saved replays hitched every 2 seconds**: the replay segments were joined with a gap of 2–4 frames at each join. Replays are now continuous in picture and sound.
- **"The system cannot find the path specified (os error 3)" on a Hardware Link receiver**: a saved FFmpeg path that no longer exists now falls back to the bundled FFmpeg, and a decoder that can't start says which path it tried.
- **The darker GPU preview** and a stale preview after a scene switch.
- **Add Source menu text overlapping**, and the Window Capture icon missing from it.
- **A "frame size mismatch" error** logged when the vertical replay buffer started (harmless, now silent).
- The preview reopens by itself if its dock is closed.

### Removed (simpler, nothing lost)
- **HDR10 output**: SDR sources mapped to HDR gave nothing over SDR. HDR *capture* (tone-mapping an HDR display to SDR) stays.
- **The GPU capture, pipelined read-back and adaptive-JPEG switches**: GPU capture and pipelined read-back are now always on where they work and fall back by themselves; the JPEG Link keeps a fixed quality.
- **Snap guides and the dock compass**, which duplicated the live snap preview.

## v0.4
- **Start never freezes the window**: Start Recording, Start Streaming, Go Live and the replay buffer start in the background (FFmpeg and the GPU encoder can take a few seconds), with "Starting…" on the button until they are up.
- **Sources start off the render thread**: capture, media, devices, browser, images, plugins and Link receivers start on a helper thread and appear when ready, so a slow driver, a hung window or a big file can't hold up rendering (and every recording, stream and Link with it).
- **Reconnects off the render thread, and zero-copy again**: a dropped stream reconnects on a helper thread without holding up rendering, and the reconnected stream uses zero-copy GPU encoding again (it used to fall back to FFmpeg encoding).
- **Hardware Links at start-up** get their GPU encoder (they were made before the render thread existed, waited 3 s and fell back to FFmpeg).
- **CI**: a muxer test passed Windows paths through FFmpeg's tee list, where `:` and `\` mean something else; it now uses plain names.
- **Lighter preview**: the GPU draws the preview at the window's size, in the window's colour order, and only that small copy comes back to the CPU (about 3.7 MB a frame at 1440p instead of 14.7 MB, with no CPU scaling). Recordings, streams and Links are unaffected.
- **Game Capture can't stall rendering any more**: looking for the game ran on the render thread and reads window titles, which waits on each window; a game still loading (or hung) froze rendering for many seconds, so a recording started before the game failed with "FFmpeg audio input never opened". The search and the capture start now run on their own thread.
- **One graphics API fewer**: the Ferrous window draws with DirectX 12 like the compositor (Vulkan was eframe's default), falling back to Vulkan by itself; `WGPU_BACKEND` still overrides.
- **Capture hands frames over without waiting**: the capture signals a shared fence after each GPU copy and the compositor's GPU waits on it, instead of the capture thread polling for the copy to finish. Devices without shared fences keep the old wait.
- **Quieter log**: the game-search and UI-rate lines appear every 5 minutes instead of every 15–30 seconds (and losing the game is logged at once).
- **CI fixed**: the Windows build's only failing test assumed the system monitor sampled within 4 s, but on Windows it waits 5 s after start on purpose; the test now waits for the sample.
- **Video filters on the GPU**: chroma key, colour correction, scroll, LUTs and the background-removal mask now run as GPU passes in the compositor instead of per-pixel CPU loops, with CPU twins kept as the fallback (tests prove both give the same picture).
- **GPU-resident capture (experimental, off by default; Settings → Video → GPU capture)**: Windows display, window and game capture can hand each frame to the GPU renderer as a shared texture, skipping the copy to system memory. It falls back to the normal CPU copy by itself for plugin filters, background removal, nested scenes, a different GPU, or any error.
- **Sharper downscaling**: layers shrunk more than ~1.25:1 (a 4K display capture on a 1080p canvas, a big camera in a corner) are now area-averaged instead of bilinear-sampled, on both the GPU and CPU compositors, so fine lines and text no longer shimmer or vanish. 1:1 and enlarged layers are unchanged and cost nothing extra.
- **A GPU figure you can rely on**: the Performance Monitor's system GPU percentage now comes from the card's own utilisation counter (the one RTSS and the NVIDIA overlay read), with the Windows counters as a fallback. Windows' per-engine counters can read far too high, and they no longer drive the headline figure. CPU totals say whether they are "of all cores" or "of one core".
- **Window frame rate** (Settings → General): Ferrous's own window redraws at most 30, 60 (default), 120, 144 or 240 times a second, or unlimited. It never changes your video's frame rate; lower values use less GPU.
- **Startup stability**: the GPU compositor only considers Vulkan and DirectX 12 (the OpenGL probe could crash on some PCs), GPU filter shaders compile the first time a filter is used, and a native crash writes `native-crash.txt` (exception code and module) next to your settings.
- **NVIDIA encoding inside Ferrous, straight from the GPU (as OBS does)**: recording, streaming, the replay buffer and Hardware Links of the program picture encode with NVENC in-process from the canvas texture; FFmpeg only writes the file or sends the stream. B-frames, your rate control and preset carry over; frames reach FFmpeg in MPEG-TS/IVF with exact timestamps (a bare stream starved recent FFmpeg's audio input). Settings → Video → *Zero-copy encoding* (on); anything else, or any failure starting it, uses the FFmpeg path.
- **Only the read-back a frame needs**: the GPU path no longer copies the full BGRA picture back every frame. Outputs that take the GPU's NV12 get only that, GPU-encoded outputs get nothing, and BGRA comes back only when the preview is due, a transition runs or something else on the CPU looks at the picture.
- **JPEG Link the obs-teleport way**: the GPU converts the program picture to JPEG's YCbCr (BT.601 full range) and the Link compresses those planes directly: 1.5 bytes a pixel read back instead of 4, and no colour conversion on the CPU.
- **HDR displays**: captures are taken in 16-bit and tone-mapped on the GPU to standard range, with Windows' SDR content brightness as white, so highlights roll off instead of clipping to flat white.
- **GPU capture really on**: captures follow the setting live (game capture used to start before it was applied and stayed on the CPU path), and the log says when it is in use.
- **Fixes**: a recording with a static scene no longer waits forever for its first frame; audio from the seconds FFmpeg takes to open its inputs is kept, so sound starts with the picture; a window saved at a tiny size (minimised, remote desktop) reopens at a normal size.
- **Ferrous Link, tested gaming PC to streaming PC**: JPEG now works like obs-teleport (quarter-resolution colour, every core but one, short bursts queue instead of dropping), with a *Full colour detail* option for sharper HUD text; the Hardware codec no longer bursts frames (no lookahead, frames released as encoded, "hq" tuning) and the receiver paces them evenly; a link keeps its port when its settings change.
- **GPU priority on by default**, as in OBS: with a game using the whole GPU, this is what keeps Ferrous at its frame rate.
- **Game Capture finds anti-cheat and Game Pass games** (Call of Duty and similar didn't appear at all), tolerates borderless windows a few pixels short of the monitor, and logs why when it can't find a game.
- **Vertical canvas** reads back a frame late like the main canvas, instead of stalling every changed frame.
- **Works with newer FFmpeg builds**: recent FFmpeg refuses `-thread_queue_size` in front of an input, which stopped the replay buffer (and would stop recording and streaming) with "Error opening input files: Invalid argument". Ferrous now tests your FFmpeg once and leaves the option out when it isn't accepted.
- **Efficiency and robustness pass**: one persistent GPU buffer for layer parameters instead of a new buffer per layer per frame; the capture thread sleeps instead of spinning while the GPU finishes a copy; audio buffers are sized up front; event, remote-control and client queues are bounded so a stalled reader can't grow memory; a frame of the wrong size is skipped instead of panicking; a poisoned lock no longer stops transitions.
- **Security and robustness pass**: the remote-control server no longer lets a client skip the password with Reidentify; Ferrous Link survives malformed or hostile senders (empty/short messages, absurd picture sizes), encrypts each connection under its own key, and no longer lets a silent peer block new receivers; Stop no longer hangs when FFmpeg stops reading (it is killed after 15 s).
- **Debug pass**: damaged settings, scene and library files are repaired or kept as `.bad` instead of failing; 14 corrupt-profile launches (truncated, empty, binary, zero/huge fps, bad UI scale or layout) start cleanly; Settings tabs and the scene/source button rows now wrap in narrow windows so nothing is unreachable.
- **Recording presets and a speed/quality benchmark** (Settings → Recording).
- **HDR10 output** for HEVC and AV1 (SDR sources mapped to BT.2020/PQ, adjustable white level).
- **Encoder quality pass**: NVENC two-pass and lookahead, H.264 High profile, AV1 10-bit internals, Quick Sync
  adaptive I/B, AMF VBAQ, SVT-AV1 visual-quality tune.
- **New icon** (Fe 26 glass) in the exe, taskbar and top bar.
- Safe Game Capture, Source Clone, Track Matte transitions, OBS-style Add Source dialog, undo/redo,
  audio sync offset, per-scene transitions, projector and multiview windows.
- Renamed from Ember Studio to Ferrous (settings migrate automatically).
- Leaner build: trimmed eframe and env_logger default features.
