# User guide

How to get a picture, sound, a recording and a stream, and what to do when something goes wrong.

**Lost?** Press **Ctrl+K** and type what you want. It finds every command, scene, source and setting.

1. [First run](#1-first-run)
2. [Finding your way around](#2-finding-your-way-around)
3. [Sources](#3-sources)
4. [Scenes and Studio Mode](#4-scenes-and-studio-mode)
5. [Sound](#5-sound)
6. [Recording](#6-recording)
7. [Streaming](#7-streaming)
8. [Vertical video](#8-vertical-video)
9. [TikTok LIVE](#9-tiktok-live)
10. [Two PCs with Ferrous Link](#10-two-pcs-with-ferrous-link)
11. [Coming from OBS](#11-coming-from-obs)
12. [Keyboard and accessibility](#12-keyboard-and-accessibility)
13. [Fixing problems](#13-fixing-problems)
14. [Files, privacy and updates](#14-files-privacy-and-updates)

## 1. First run

Setup asks where you'll go live, tests your PC and picks settings that fit it. It takes about a minute, nothing goes
live, and you can skip it. To run it again, open **Tools → Set up again…** (in Advanced mode).

Then:

1. **Add something to show.** Press **+** in the Sources panel and pick your screen, a game, a window or a camera. You see
   it before you add it.
2. **Check your sound.** Say something: the **Mic/Aux** bar in the Audio Mixer should jump.
3. **Record or go live.** **Start Recording** saves a video to your Videos folder. **Start Streaming** needs your stream
   key first, in **Settings → Stream**.

Eric, the little robot, checks your setup before you go live and offers to fix what he finds. You can turn him down or off
in **Settings → General**.

## 2. Finding your way around

**The top bar** holds the menus, the search, and the window buttons. While you are live or recording it also shows for how
long, and whether your microphone is on: click that to mute it. Drag the empty part to move the window, or double-click it
to fill the screen. If you prefer the normal Windows title bar, turn off **One top bar** in **Settings → General**.

**Simple or Advanced.** You start in Simple, with only the essentials. Choose **Advanced** in the **View** menu for Studio
Mode, transitions, more panels and more menus. Your scenes and settings stay the same.

**Panels** can be dragged by their title, resized and floated in their own window. The **Docks** menu (in Advanced) turns
each one on or off, saves your layouts, and can lock everything in place.

**Settings** opens with **Ctrl+,** and has a search of its own.

## 3. Sources

A source is anything in your picture. Press **+** in the Sources panel:

| Source | What it's for |
|---|---|
| **Game Capture** | Finds and follows your game. The best choice for games. Nothing is injected into the game |
| **Display Capture** | Everything on one monitor |
| **Window Capture** | One app's window |
| **Video Capture Device** | A webcam or capture card |
| **Application Audio** | The sound of one app |
| **Image**, **Media**, **Text**, **Color** | Pictures, videos and music, words, a plain background |
| **Clock** | The time, a countdown or a stopwatch |
| **Browser** | Alerts, chat and other web pages |
| **Scene** | One of your scenes inside another |
| **Ferrous Link** | The picture from another PC |
| **Display Capture (DXGI)**, **Test Pattern** | Under **Show more**: another way to capture a screen, and color bars for testing |

Plugins, and OBS plugins if you have OBS, have groups of their own. **Use one I already have** adds a copy of a source from
another scene without capturing it twice.

**Media** can be paused, restarted and moved to another moment while it plays: the controls are in its properties.

**Browser pages** share one browser, and a page keeps running while you change its settings. One that crashes is started
again by itself, less often each time it fails.

**GPU handoff (experimental)**, in a browser source's properties, hands the page straight to the graphics card, which takes
work off your processor. If it can't run, the source goes back to the normal way by itself. You can turn it on for every
browser source in the collection at once, except those that match their size to the canvas, and **Ctrl+Z** takes that back.
With it on, changing the page, its CSS, frame rate or size reloads the page.

**On the preview:** drag to move, drag the corners to resize, and hold **Alt** while dragging an edge to crop. The round
handle turns it. Sources snap to edges and to each other.

**Right-click a source** for filters, transform, order, locking and more. The buttons under the preview do the most common
ones.

**Filters** for the picture include chroma key, background removal, color correction, sharpen and invert. For sound there
is noise suppression, gate, compressor, limiter and VST3 effects.

**Ctrl+Z** takes back what you did to your scenes, including volumes.

## 4. Scenes and Studio Mode

A scene is a set of sources. Press **+** in the Scenes panel for an empty one, or start from a template such as Gameplay or
Just chatting. Click a scene to switch to it. The arrows at the top
of the panel put scenes in order.

In Advanced mode:

- **Scene Transitions** sets how one scene turns into the next: cut, fade, slide, a stinger video and more. Right-click a
  scene to give it a transition of its own. Three starter stingers with sound (Molten, Burn, Forge) are ready to use.
- **Studio Mode** gives you a second preview. Get the next scene ready there, then press **Transition** to show it.
- **View → Program projector** shows the finished picture in a window you can put full screen on another monitor.
  **Multiview** shows every scene at once.

## 5. Sound

Each channel in the **Audio Mixer** has a meter, a fader and a few buttons. The speaker mutes it, the headphones let you
hear it yourself, and **⋯** opens filters, tracks and more. Double-click a fader for 0 dB. The buttons at the top switch
between **Vertical** and **Horizontal**.

Choose your microphone and desktop sound in **Settings → Audio**, and which headphones to listen through.

**Is it loud enough?** The top of the mixer says so in words, from too quiet to too loud. Click it for how much to turn
things up or down. It goes by the last 30 seconds of sound, so make a change, give it half a minute, and look again. If it says the loudest parts may crackle, turn something down.

**Tracks.** Every source can go on any of 6 tracks, so your game, voice and music end up separate for editing. Pick the
tracks to record in **Settings → Recording**.

**Soundboard** (Docks menu): pads that play sounds, each with its own volume, color and hotkey. They can lower your
microphone while they play.

**GoXLR:** choose **Settings → Audio → Set up my GoXLR** to add its channels to the mixer.

## 6. Recording

**Settings → Recording** has:

- **Folder** and **File name**.
- **File type.** MKV is the default and survives a crash. If you choose something that can't hold your sound or picture
  format, the app tells you what it will use instead.
- **Quality.** **Lighter** is easiest on your PC, **Best quality** looks best, **Small files** saves space. You can see
  about how many GB an hour takes.
- **Encoder.** One on your graphics card leaves your processor free for the game. The app only offers what passed a test
  on your PC.

**Markers** remember a moment while you record. Press **Add Marker** in Controls, or give it a hotkey. The **Markers** panel
(Docks menu) lists them: name them or take them out while you record. When you stop, they are saved next to the recording
in a `.chapters.txt` file. **Copy for YouTube** copies them for your video's description, where they become chapters.

**Replay buffer** keeps the last seconds in memory. Start it in Controls, and when something great happens press
**Save Replay**. Give it a hotkey in **Settings → Hotkeys**. It can save a vertical clip too.
To have it on for every stream, turn on **Settings → Recording → Start with your stream**.

## 7. Streaming

In **Settings → Stream**:

1. Choose your **service**, or type a server address (RTMP, SRT or WHIP).
2. Paste your **stream key** from the service's website. Keep it secret: anyone with it can stream as you.
3. **Start from a preset** fills in the size and bitrate the service asks for.

**Add another** streams to a second place at the same time. Each place needs its own upload speed, so stay well below what
your connection can do.

If your internet drops, the stream reconnects by itself. The bar at the bottom shows bitrate and dropped frames.

### Rehearse first

Click **Rehearse** under the picture (or **Tools → Rehearse**). After a short countdown you have 30 seconds to talk, play and
switch a scene as if you were live. Nobody can see it, and nothing goes online. **Stop and watch** ends it early.

Then it plays back the way viewers would have seen and heard it, made with the settings of your main stream, or of your first
destination when there is no main one. If the vertical picture is the one you stream, that is the one you rehearse.

- Yellow dots on the line show where something was wrong. Click one to go there.
- **Fix it for me** turns the game down when it drowns your voice, turns everything up when the stream is quiet, switches a
  muted microphone on, or brightens a dark webcam. **Before** and **After** let you compare, and **Undo the fixes** puts
  everything back.
- **Phone size** shows it as small as on a phone.

**"Quieter than other streams"** doesn't mean nobody hears you. It sounds fine in your own headphones because you set their
volume, but a viewer who comes from another stream has to turn you up. What counts as a dark webcam is an estimate, so trust
your own eyes over Eric's there.

You hear it on your monitoring device (**Settings → Audio**). It tests your PC, not your internet connection, and a site may
compress your picture once more. The test is deleted when you close the window.

## 8. Vertical video

For TikTok, Shorts and Reels. Turn on the **Vertical canvas** in **Settings → Video**. Every scene then has a second,
upright layout with the same sources.

- The switch in the Sources panel chooses which layout you are **editing**.
- The switch above the preview chooses what you **stream and record**: Landscape, Vertical or Both.
- If only the vertical picture is on screen and the switch is on Landscape, Record and Go Live show you both pictures and
  ask which one you mean. Hotkeys start right away.
- The **Vertical Canvas** panel shows the upright picture beside the normal one.
- Each preview can be drawn at **Full**, **Half** or **Quarter** detail (**Landscape detail** and
  **Vertical detail** in the preview settings). A lower detail costs less and looks softer; your
  stream and recordings stay full quality.

## 9. TikTok LIVE

You need a Streamlabs account linked to your TikTok, and LIVE access from TikTok.

1. Open **TikTok LIVE** in the Docks menu, and choose **Sign in with Streamlabs**. Your browser opens; come back when it's
   done.
2. Turn on **Stream to TikTok next time**, and set a title and category. The clock button has titles you used before.
3. If it says your microphone is muted, press **Unmute**. Then press **Go LIVE on TikTok**. The app opens the room and fills in the key.
4. **End LIVE** stops the stream and closes the room.

**TikTok LIVE Chat** shows chat, gifts and follows, yours or anyone's:

- **Watch someone.** Type any username. To switch, select the name at the top, or choose **Watch another LIVE** in Chat
  options. Recent accounts and **My LIVE** are there too.
- **Pause to read.** Scroll up or select some text. **Resume live** takes you back and shows how many messages came in.
- **Right-click** a message or a name to copy it, pin it, see only that viewer's messages, draft a reply or manage a
  question. Answered and dismissed questions leave the **Questions** tab, and **Undo** brings the last one back. Pins and
  questions are only on your PC, and only for this chat session.
- **Big gifts** get a moment at the top. **Thanked** takes the gift off your thank-you list, **Later** moves it behind the
  next one, and **Skip** ends the moment but keeps it on the list. It lasts seven seconds; choose three to twenty in Chat
  options. When many gifts arrive at once, each one is shorter.
- **The box at the bottom is a draft.** Enter copies your message and opens the LIVE on TikTok, where you paste it. The app
  doesn't send it for you.
- **Earnings are an estimate** from the dollars per diamond you set, not what TikTok will pay. They only show if you turn
  them on.

Chat options also hold the graph, your top supporters, the repost reminder and how it looks. Movement follows
**Animations** in Settings. The chat keeps counting while Ferrous Studio is minimized.

## 10. Two PCs with Ferrous Link

Play on one PC and stream from the other. Install the **same version** on both, on the same network.

**On the gaming PC:** open **Settings → Ferrous Link**, choose **Add an output**, and pick what the other PC sees. Use
**Lowest delay** on a wired network and **Least network** on Wi-Fi. Set a **Pairing PIN**: without one, anyone on your
network can watch. Press **Apply**.

What does the work depends on **Picture**:

| Picture | Who does the work |
|---|---|
| **Lowest delay** | The processor sends each frame as a JPEG picture. **Full color detail** takes about twice the work |
| **Least network** | The encoder you choose. With **Your whole picture** and an NVIDIA encoder it stays on the graphics card; anything else goes through FFmpeg, which costs more |
| **Lossless** | The processor, and a very fast network |

If the picture stutters while you play, see [Fixing problems](#13-fixing-problems).

**On the streaming PC:** press **+** in Sources, choose **Ferrous Link**, pick the other PC and type the PIN.

If it isn't in the list, allow Ferrous Studio in Windows Firewall on both PCs, or type the address shown under **On the
other PC**. VPNs and guest Wi-Fi often stop PCs from finding each other.

## 11. Coming from OBS

**File → Import from OBS Studio…** brings your scene collections and settings over, and tells you what it couldn't
translate. Your OBS files aren't changed.

**Browser sources** imported from OBS turn on **Match capture size to canvas**, like new ones: the page keeps its OBS
size and layout, and only the captured picture shrinks when the item is shown small. An OBS scene you imported before
keeps its old setting; turn the switch on in the source's properties or import the scene again.

Stream Deck, Touch Portal, Streamer.bot and TikFinity work the way they do with OBS: see [Remote control](REMOTE.md).

**Profile** and **Scene Collection** in the top bar (Advanced) keep separate sets of settings and scenes, as in OBS.

## 12. Keyboard and accessibility

| Keys | What they do |
|---|---|
| **Ctrl+K** | Search everything |
| **Ctrl+,** | Settings |
| **Ctrl+Z**, **Ctrl+Shift+Z** | Undo, redo |
| **F2**, **Del** | Rename or remove the selected source |
| **Ctrl+C**, **Ctrl+V** | Copy and paste a source |
| **Ctrl+G** | Group sources |
| **Ctrl+E**, **Ctrl+F** | Edit transform, fit to screen |
| Arrow keys | Move the selected source a little, or change a selected fader |
| **Ctrl and +**, **Ctrl and −**, **Ctrl+0** | Bigger, smaller, normal size |

**Settings → Hotkeys** lists everything a key can do, with your own scenes, sources, channels and sounds. Press **Set** and
then the keys. They work while you play, and your game gets the keys too. With **Push to talk**, a channel is silent until
you hold the key. If a game runs as administrator, Ferrous Studio has to as well.

**Settings → General** has bigger sizes, interface styles (**Ferrous**, **Nebula**, **Midnight**), a
**High contrast** look and meters that don't rely on red and green. Screen
readers get names for the controls. Tab moves between them, and Space or Enter presses one.

## 13. Fixing problems

Most of these answers are also in the app under **Help → Troubleshooting**.

| Problem | What to try |
|---|---|
| The picture stands still | Update to 1.3.2 or newer. If it still happens, add **Display Capture (DXGI)** (under **Show more**) instead |
| The picture is black | For a game, use Game Capture and pick the game while it runs. If that doesn't work, use Display Capture. On a laptop with two graphics chips, set Ferrous Studio to the same chip as the game in Windows' Graphics settings |
| Nobody hears me, or there's no game sound | Look at the mixer. A crossed-out speaker is muted. If the bar doesn't move, choose the right device in Settings → Audio |
| It stutters or drops frames | Choose **Lighter** under Quality, or 30 fps in Settings → Video. Use an encoder on your graphics card. On a Ryzen X3D, leave **Keep off your gaming cores** on **While gaming** |
| It stutters only while I play | The game is using the whole graphics card. Turn on **Let Ferrous Studio go first on the graphics card** in Settings → Video, or limit the game's frame rate a little |
| "Another app is keeping your speakers to itself" | Close other sound apps, or run `mmsys.cpl`, open the device's **Advanced** page and untick **Allow applications to take exclusive control of this device** |
| Recordings are huge | Choose **Balanced** or **Small files** under Quality |
| A recording won't open | Try VLC. Some players don't know every format |
| An update didn't install | The old version opens again. The reason is in `update.log` (**File → Open config folder**). Download the installer and run it over the old version |
| The stream key is refused | Copy it again: they are long and easy to cut short. Check that the service is the right one |
| I can't find a recording | **Recordings folder** in Controls opens it |
| Something disappeared | **Ctrl+Z**. For a panel, look in the Docks menu, where you can also reset the layout |

**Still stuck?** **Help → Save diagnostics…** makes a zip with the log and your settings. Stream keys, passwords and PINs
are taken out, and nothing is sent anywhere. Attach it to [a report](https://github.com/KelboLive/FerrousStudio/issues).
Look through [known issues](KNOWN-ISSUES.md) first.

## 14. Files, privacy and updates

Your settings and scenes are in `%APPDATA%\Ferrous Studio` (**File → Open config folder**). Recordings go to your Videos
folder unless you choose another.

There is no account and no tracking. [Privacy](../PRIVACY.md) lists everything the app connects to.

When there is a new version, the app tells you. Click **Update now** to have it downloaded, checked and installed: Ferrous
Studio closes, Windows may ask for permission, and it opens again. It never updates without that click, and not while you
are live or recording. To look for one yourself, choose **Help → Check for updates…**.

You can also run the new installer over the old version, or replace the files of the portable version. Either way your
settings and scenes stay. **Don't uninstall first:** the uninstaller asks whether to delete your settings, and **Yes**
removes your scenes too.
