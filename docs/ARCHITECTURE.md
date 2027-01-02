# Architecture

How Ferrous Studio is put together, and where to look when you want to change something.

It is one Windows program written in Rust. The window (`app/`) shows what is happening and passes on what you click. The
**engine** (`crates/ferrous-engine`) does the work on its own threads, so a busy window never holds up a stream.

**For agents**: Read [CODE-MAP.md](CODE-MAP.md) first to find the right file. It's an auto-generated index of all source files with their sizes and public items. This saves tokens on discovery tasks.

## From source to stream

```
 screens, games, cameras, files, web pages, other PCs
                        │
                 ferrous-capture          each source keeps its newest picture ready
                        │
                 ferrous-engine           60 times a second: which scene, which pictures
                        │
                 ferrous-render           draws the scene on the graphics card
                        │
      ┌─────────────────┼──────────────────┬────────────────────┐
   preview        landscape picture   vertical picture   Ferrous Link, virtual camera
 (the window)           │                  │
                        └────────┬─────────┘
                                 │
             NVIDIA: ferrous-nvenc encodes on the card, FFmpeg only packs the result
             others: FFmpeg encodes and packs
                                 │
                          ferrous-output ──► a file, or RTMP / SRT / WHIP
```

Sound takes its own path: `ferrous-audio` reads devices and sources, mixes 6 tracks, and hands 10 ms at a time to every
output.

A few choices explain most of the design:

- **Pictures stay on the graphics card when they can.** The window and the engine share one Direct3D 12 device, so the
  preview is a texture and never travels through memory. On NVIDIA cards the finished picture goes to the encoder the
  same way. Other encoders need a copy in memory, because FFmpeg runs as a separate program.
- **Nothing is drawn twice.** A still scene isn't drawn again, an unchanged source isn't uploaded again, and outputs with
  the same settings share one encoder.
- **Helpers are separate programs.** FFmpeg, OBS plugins, browser sources and VST3 scanning run outside the app, so one
  of them crashing doesn't end your stream. Windows closes them all if the app goes away (`app/src/job.rs`).
- **The graphics card can fail and come back.** After a driver reset the engine rebuilds what it needs and outputs carry
  on. If that keeps failing, drawing moves to the processor. See [DEVICE-OWNERSHIP.md](DEVICE-OWNERSHIP.md).

## The parts

Each part owns one job. Knowing what it must *not* do is usually the quickest way to decide where something belongs.

| Part | Its job | What it leaves to others |
|---|---|---|
| `app` | The window: panels, menus, settings, setup, search, tray icon | Drawing scenes, talking to FFmpeg |
| `ferrous-engine` | The clock, scenes, starting and stopping sources and outputs, reconnecting | Encoding, decoding |
| `ferrous-core` | Shared types: scenes, settings, profiles, OBS import | Anything that touches a device |
| `ferrous-capture` | Getting pictures (and app sound) from one source | Knowing about scenes or outputs |
| `ferrous-render` | Drawing a scene, picture filters, transitions; a processor version of the same | Capturing, starting programs, waiting on files |
| `ferrous-audio` | Devices, mixer, sound filters, loudness, soundboard, GoXLR | Pictures |
| `ferrous-encode` | The list of encoders, testing which work here, building FFmpeg options | Running outputs |
| `ferrous-nvenc` | NVIDIA encoding inside the app | Writing files |
| `ferrous-output` | FFmpeg processes: recording, streaming, replay clips | Choosing settings |
| `ferrous-link` | Ferrous Link: finding PCs, encryption, sending and receiving | Drawing |
| `ferrous-tiktok` | TikTok LIVE: sign-in through Streamlabs, the room, chat and gifts | Streaming itself |
| `ferrous-remote` | The server Stream Deck and similar tools connect to (obs-websocket 5) | Deciding what a request does: that is `app/src/remote.rs` |
| `ferrous-obs` | Talking to the OBS plugin helper | Running the plugins: that is `tools/obs-host` |
| `ferrous-plugin-api`, `ferrous-plugins` | The native plugin interface, and loading plugins | |
| `ferrous-vst3` | Running VST3 sound effects | |
| `ferrous-vcam`, `ferrous-vcam-source` | The virtual camera, and the DLL Windows loads for it | |
| `ferrous-matte` | Background removal | |
| `ferrous-bench` | The speed tests in setup | |
| `ferrous-sysmon` | Processor, memory and graphics card readings | |
| `ferrous-loudness-ffi`, `ferrous-update-ffi` | Loudness measuring; checking the signature of update information | |

Also in the repository: `plugins/example` (start your own plugin from this), `plugins/vst3-test-gain` (for tests),
`fuzz` (robustness tests) and `vendor` (copies of egui with small changes, each described in its `FERROUS-PATCH.md`).

`ferrous-mf-encode` compresses video with Windows' own hardware encoders, for AMD and Intel cards. Streams and
recordings **don't use it yet**: they use FFmpeg on those cards. It has to pass on real ones first. It is built only
with the `check-encoders` feature, so the shipped exe does not carry it: `cargo run --release -p ferrous --features
check-encoders -- --check-encoders` tries every card in a PC; it writes `encoder-check/report.txt` in the settings
folder and opens it.

## Finding your way in the code

These files are very large: `ferrous-render/src/gpu.rs` (~8,500 lines), `ferrous-engine/src/lib.rs` (~13,800 lines), and
`app/src/docks.rs` (~4,800 lines). `ferrous-link/src/receiver.rs` (~7,800 lines) is another. Search them instead of reading them from the top.

### The window (`app/src`)

| File | What is in it |
|---|---|
| `main.rs` | Start-up: logging, crash reports, creating the window |
| `app/mod.rs` | `FerrousApp`, everything the window knows, and the per-frame loop |
| `app/live_bar.rs`, `app/menus.rs`, `titlebar.rs` | The top bar, its menus, and how it stands in for the Windows title bar |
| `app/preview.rs`, `app/canvas_edit.rs`, `canvas_drag.rs`, `canvas_handles.rs` | The preview, and moving, resizing and cropping on it |
| `app/scenes.rs`, `app/sources.rs`, `app/source_rows.rs`, `add_source.rs` | The Scenes and Sources panels, and adding a source |
| `app/controls.rs`, `app/transitions.rs` | Start and stop buttons, Studio Mode, transitions |
| `app/mixer_dock.rs`, `mixer.rs` | The Audio Mixer: layout, then meters and faders |
| `layout.rs`, `app/dock.rs`, `docks.rs`, `docks/view.rs` | Panel layouts, then the Stats and Performance Monitor panels |
| `settings_ui/` | The Settings window, one file for each page in `pages/` |
| `kit.rs`, `sheet.rs`, `theme.rs`, `icons.rs`, `fonts.rs` | The shared look: controls, dialogs, colors, icons |
| `app/rehearse.rs`, `rehearsal.rs` | Rehearse: its window, then what it finds in the recording and how it fixes it |
| `app/markers.rs` | The Markers panel |
| `helper.rs`, `preflight.rs`, `eric.rs`, `quips.rs` | Eric and the check before you go live |
| `history.rs`, `app/edit_history.rs` | Undo and redo |
| `palette.rs`, `app/commands.rs` | The Ctrl+K search and what it can do |
| `webdock.rs`, `tray.rs`, `hotkeys.rs`, `update.rs`, `diagnostics.rs` | Web page panels, tray icon, hotkeys, update check, the diagnostics zip |

### The engine room (`crates`)

| File | What is in it |
|---|---|
| `ferrous-capture/src/wgc.rs`, `dxgi.rs` | Screen, window and game capture; the second display capture method |
| `ferrous-capture/src/mfcam.rs`, `mfmedia.rs`, `ffsource.rs` | Cameras and media files through Windows, with FFmpeg as the fallback |
| `ferrous-capture/src/browser.rs`, `obs.rs`, `text.rs` | Web pages, OBS plugin sources, text |
| `ferrous-render/src/gpu.rs`, `gpufx.rs` | Drawing scenes, and picture filters, on the graphics card |
| `ferrous-render/src/gpu/aside.rs` | Extra pictures beside the main one: Studio Mode, Multiview, a watched source |
| `ferrous-render/src/lib.rs`, `filters.rs` | The processor version of both |
| `ferrous-nvenc/src/fabric.rs`, `share.rs`, `encoder.rs` | Color conversion, sharing one encoder, the encoder itself |
| `ferrous-nvenc/src/settle.rs` | Makes Task Manager report the graphics card's real load |
| `ferrous-output/src/lib.rs`, `lifecycle.rs`, `recovery.rs` | FFmpeg outputs, how they start and stop, restarting after a failure |
| `ferrous-link/src/sender.rs`, `receiver.rs` | Ferrous Link: sending; receiving, and choosing when each picture is shown |
| `ferrous-audio/src/rehearse.rs` | Keeps each channel's sound of a rehearsal apart, and mixes it again after a fix |
| `ferrous-core/src/settings.rs`, `scene.rs`, `library.rs` | Settings, scenes, profiles and scene collections |

## Threads

| Thread | What it does |
|---|---|
| Window | Draws the interface. It never waits on the network, a device or a file |
| `render` | The engine's clock. It never waits on a source, an output or a reconnect |
| `preview` | Prepares preview pictures for the window |
| `start source …`, `source-stop` | Opening and closing sources, which can be slow |
| `audio-mixer` | Mixes sound every 10 ms |
| `output-video`, `output-audio`, `output-log` | Feed one FFmpeg output and read its messages |
| `gpu-encoder`, `gpu-settle` | NVIDIA encoding, and the Task Manager fix |
| `reconnect` | Gets a dropped stream back |
| `link-…` | Ferrous Link |
| `sysmon` | Reads processor and graphics card load once a second |

Each source also has a thread of its own.

Rules that keep this reliable:

1. Pictures move between threads as read-only shared data, or as a shared texture with a fence that says when it is ready.
2. Only the `render` thread uses the compositor.
3. Queues have a limit. When something falls behind, it drops old work and says so.
4. Every canvas drawn in one frame gets the same picture of a source. `begin_frame` tells the source that a frame starts, and
   only that moves it on to its next picture.
5. A source or output that fails becomes a message in the app. It doesn't take the engine down.

## Adding something

**A source.** Add its settings to `SourceConfig` in `ferrous-core/src/scene.rs`, the capture to `ferrous-capture`, and
its tile to `app/src/add_source.rs`.

**A picture filter.** Write it for the graphics card in `ferrous-render/src/gpufx.rs` and for the processor in
`filters.rs`. A test compares the two.

**An encoder.** Add it to `ferrous-encode/src/catalog.rs`, make sure `probe.rs` tests it before it is offered, and map its
quality settings in `args.rs`.

**A setting.** Add it to `ferrous-core/src/settings.rs` with a default for older profiles, to both `new-user*.json` files
in `crates/ferrous-core/tests/fixtures`, to its page in `app/src/settings_ui/pages`, and give it a name in
`app/src/settings_diff.rs` so the settings search finds it.

**A panel.** Add it to `Dock` in `app/src/layout.rs`, and draw it from `app/src/app/dock.rs`.

**A plugin** needs no change here. See [PLUGINS.md](PLUGINS.md).

## Files it keeps

Everything is in `%APPDATA%\Ferrous Studio`: `profiles` (settings), `collections` (scenes), `plugins`, and the log,
`ferrous-studio.log`. Files are written to a temporary name first and then swapped in, so a crash can't leave half a file.

Set these before starting the app when you are looking into a problem:

| Variable | What it does |
|---|---|
| `FERROUS_CONFIG_DIR` | Uses another folder, so your own settings aren't touched |
| `FERROUS_PERF_LOG=1` | Logs where frame time goes, every 5 seconds |
| `FERROUS_GPU_STATS=1` | Logs the graphics card time of each step |
| `FERROUS_CAPTURE_STATS=1` | Logs capture speed for each source |
| `FERROUS_STARTUP_LOG=1` | Logs how long start-up takes |

## Tests and releases

The checks to run are in [CONTRIBUTING.md](../CONTRIBUTING.md). The automatic checks have no graphics card, camera or
sound device; [HARDWARE.md](HARDWARE.md) records what has been tried on real ones.
[RELEASING.md](RELEASING.md) describes making a release.
