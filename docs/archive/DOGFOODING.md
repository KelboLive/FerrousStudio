# Dogfooding — tonight's Qt build

A short tester pass over the Qt shell (`ferrous_qt.exe`) in one sitting. The egui app (`app/`)
is still the shipping shell; this build is the Qt preview, so the goal is to find what is broken
or confusing, not to ship with it.

**Scope:** the list below, in order — stop early if something blocks the rest and report that.
**Machine:** Windows 10/11 with an NVIDIA GPU — a single RTX 4070 Ti SUPER is the only hardware that
has run this build; see [`SUPPORTED-CONFIGURATIONS.md`](../SUPPORTED-CONFIGURATIONS.md) for what that
does and does not cover.

Everything here is user-facing except the two bench commands in *Where the evidence is*.

---

## 1. Launch

1. Open the **staged folder** the packaging step printed —
   `target\qt-package\FerrousStudio-Qt\` — and run `ferrous_qt.exe` from **there**, not from
   `ui-qt\build`. The staged tree is the payload a release would ship; the build tree can borrow
   files from the repo.
2. If you want the Qt/engine diagnostics in a console window, start it like this:
   ```bat
   set QT_ASSUME_STDERR_HAS_CONSOLE=1
   ferrous_qt.exe
   ```
3. The first launch offers **migration** from the classic app if it finds a profile. **Skip** it
   unless you specifically want to test the import — skipping is stored, and a re-run is available
   from **View → Settings… → Migrate from the classic app…**.

---

## 2. What to try, in order

### 2.1 Record 2 minutes, then stop with the hotkey

1. **Controls → Record** and let it run for two minutes. Do something visible (move a window, play
   a video) so the capture has motion.
2. Press **`Ctrl+Shift+Alt+F12`** to stop — the built-in `toggle_recording` chord. (Settings →
   Hotkeys shows the same chord in canonical spelling; a binding you add there wins over the
   built-in.) Watch that the card goes `STARTING → RUNNING → STOPPING → STOPPED` and that the
   elapsed time and file path appear; nothing should stick on a pending chip.
3. Play it back. The default folder is the Windows **Videos** folder; the recorded file is the
   newest `.mkv` there (the Controls card shows the path). Open it in any player, or from
   **View → Pre-flight checks…** use the Recording row's folder action.

Pass: 2 minutes of picture and sound, a clean stop, a playable file, no gap or freeze at the stop.

### 2.2 Stream to a local RTMP listener with `stream_probe`

This proves the engine's stream path against a real RTMP receiver. It is **not** a service test —
there is no service key here.

Terminal 1 (a listener that writes what it receives to `out.flv`, from the repo root):

```bat
ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
```

Terminal 2 (the probe, release profile — a debug compositor is not the shipping path):

```bat
cargo run --release -p ferrous-engine --example stream_probe -- --url rtmp://127.0.0.1:1935/live/test --seconds 15
```

Pass: `STREAM-PROBE: PASS (…)` with a non-zero `kbps`, `reconnects=0`, `stop_result=ok`, and the
listener's `out.flv` exists. `stream_probe` is a plain example binary: it takes no single-instance
lock and **does** open the real audio devices, so close the shell first (or pass `--no-audio`).
Details: `docs/archive/wip/perf/STREAM-PROBE.md`.

### 2.3 Scenes

Add a scene, **double-click a tile to rename it**, drag to reorder, switch between them, and set a
scene transition from the row menu. Add a source to one scene only and confirm the other scenes do
not gain it.

> **Duplicate:** the Scenes tile menu has **Duplicate scene**. The copy lands directly after the
> original and becomes the program scene, named `"<name> copy"` (then `" copy 2"`, `" copy 3"` if
> taken). Items, transforms, crop, filters, visibility, audio, colour, item transitions, vertical
> placements and group membership are independent copies; live captures watch the original through a
> Clone and start muted, so nothing is captured twice. Hotkeys are global Settings entries keyed by
> scene name and are not copied.

### 2.4 Sources

From the Sources dock's **Add source** action (the **+** in its header), add each of these and
check it appears in the program picture:

- **Display** capture (your main monitor);
- **Window** capture (pick one window; start the app first so it is in the list);
- **Text** (type something, change the font/size);
- **Color** source.

Then hide/show, rename, reorder, lock one, and delete one. Canvas-edit a source as described in 2.5.

### 2.5 Canvas editing (program, then vertical)

In the **Preview** pane, click a source to select it and drag it: you should get snapping guides,
eight resize handles (**Shift** keeps the aspect), rotate, and crop mode. Keyboard nudge/scale/
rotate should work too. Program edits are committed when the gesture ends.

Then switch the pane's **H | V** toggle to **Vertical** and check the 9:16 target: the safe-area
bands, the platform zones, and that the picture is the engine's vertical ring, not a stretched 16:9.

### 2.6 Studio Mode

In the Preview pane's footer, turn on **Studio mode**, pick a **preview scene**, and press
**Fade →**. Pass: the program changes to the chosen scene and the old program becomes the preview.
On a machine where the engine cannot provide a studio preview (CPU fallback), the toggle refuses and
says why — that is expected, not a bug.

### 2.7 Vertical canvas: Apply / Revert

Open **View → Vertical canvas dock**. Drag a source's placement box, change x/y/scale/rotation/crop,
then **Apply**. Pass: the engine's read-back confirms the placements and the program picture matches
the plan. Change something else and press **Revert**: the panel returns to the engine's state without
touching the scene. The canvas here is a **schematic** preview (boxes and safe areas); it does not
draw a live vertical frame of its own.

### 2.8 Program projector: open, close, fullscreen

Open **View → Multiview / projectors dock**, add a projector target with target **program**, pick
the **display**, tick **fullscreen**, and press **Open** on the card. Pass: a real projector window
draws the same program picture the Preview dock shows. **Esc** leaves fullscreen, **Esc** again
closes the window, and the card's chip goes back to `CLOSED`. **Close all** closes every window.

### 2.9 Multiview cards

Add two or three tiles, change the grid (auto or manual columns/rows), toggle labels and title-safe
guides, and watch the geometry summary and the schematic update. Swap a tile's fit between
`contain`/`cover`/`stretch`. Note that this is a **configuration preview** — there is no live N-up
grid today (see limitations).

### 2.10 Soundboard with a WAV

Open **View → Soundboard**, edit a pad, **Browse** to a `.wav` on this PC, then press the pad (and
the pad's **Test** action). Watch the **SNDBRD** channel strip in the Mixer while it plays. The
engine decodes once to 48 kHz stereo and mixes into the SNDBRD channel; the lamps come from the
engine, not from a fake timer.

> **Not verified:** the audible strip, format coverage and ducking have not been checked on real
> audio hardware yet. If you hear nothing but the mixer shows level (or the other way round), that is
> a finding worth reporting — say exactly which of the two you saw.

### 2.11 Settings: staged diff, then apply

Open **View → Settings…** (`Ctrl+,`). Change a couple of values on different tabs and read the
footer's **staged diff** — it is old → new per field, and nothing is live yet. Press **Apply** and
confirm the engine confirms the new values. Press **Revert** on a fresh edit and confirm the base
document comes back; **Restore defaults** only resets schema fields (layout, mixer and soundboard are
left alone).

If an Apply is refused because an output is live, that is by design: stop recording/streaming/replay/
virtual camera and try again. Fields marked `affects: restart` produce a warning, not a block.

### 2.12 OBS import: dry run

**View → Import from OBS…**, let it detect, pick a collection and let the **preview** load. That
preview changes nothing: the live Scenes list must be identical after you close the dialog. Read the
count chips and the per-source mapping table, and check that unsupported items are listed with a
reason rather than silently dropped. **Do not press Import collection** for the dry run; if you do,
it replaces the live collection (that is the only call that changes the workspace).

### 2.13 About: update check, offline and online

Open **View → About Ferrous Studio…**, then **Check for updates**. Online, it should say this build
is the latest, or offer a newer release and a link. Then disconnect the network (or block
`api.github.com`) and check again: it must report an error that says it could not reach GitHub,
**never** "up to date". The check only reads GitHub's latest-release JSON; it never downloads or
installs anything. There is no startup request, so nothing should appear in the log unless you press
the button.

### 2.14 Tray: show/hide, record, close to tray

Find the Ferrous icon in the notification area (the overflow chevron may hide it) and hover it — the
tooltip says `Ferrous Studio — Idle`, or `Recording 00:12 · Streaming` while an output runs. From the
menu, **Start recording**, then watch the toolbar and Session card change to the running state; stop
from the card and the tray label reverts. Try **Show / Hide Ferrous Studio** and, with **Close to
tray** ticked (View menu or the tray), press Alt+F4 — the window hides and one balloon appears; the
tray's **Show** brings it back. Untick **Close to tray** and confirm Alt+F4 quits again. Pass: both
routes share one output state, the preference survives a relaunch, and closing is unchanged while the
option is off (the default).

### 2.15 Report a problem

Open **View → Session → Report a problem…** (or the command palette). The dialog should show the
diagnostics consent preview — files, sizes, redacted field names — before anything is written.
**Save bundle** writes one `.zip`, **Show in folder** selects it in Explorer, **Open GitHub issues**
opens the browser, and **Save diagnostics…** switches to the full dialog with its notes field. Pass:
one zip, nothing uploaded, and the copy says the bundle stays on this computer with known secrets
stripped. Open the zip before you attach it — it is redacted, but paths and log lines can contain your
user name.

### 2.16 Drop a file onto Sources, and paste an image

Drag a `.png` from Explorer onto the **Sources** dock: it becomes an image source named after the
file and appears in the program picture. Repeat with an `.mp4` (media source). Drag a `.txt`: the
Sources banner should say it is not an image or supported media and **no** source is added. Drag a
dock tab over Sources: the tab must still re-dock (the drop target only accepts local files). Then
copy an image (Snipping Tool / PrtScn), run **View → Paste image as source**: a PNG lands under the
config folder and an image source appears. Copy text instead and repeat: a warning toast says the
clipboard does not contain an image and nothing is added.

### 2.17 Status-bar stream health row

Look at the trailing side of the status bar while idle: it should read **Loudness · Dropped · Network
· Encoder**, e.g. `On target · 0 dropped · idle · no output`. Start recording: Dropped counts the
active output's skipped frames, Network stays `idle` (no stream), and Encoder names the configured
one (`NVENC`, `x264`, …). Start a stream: with no real ingest key it will usually go `starting…` and
then `failed` — record what it says; a kbps number needs a receiver, and 2.2's loopback is a separate
probe binary, not the shell's own stream. Click or Tab to the row and press Enter: the Stats dock
opens. Pass: four honest readings, one Tab stop, and the tooltip explains all four at any width
(below 208 px the row keeps Loudness + Dropped and folds the other two into the tooltip).

### 2.18 Loudness verdict and target

With audio playing, watch the Mixer's master strip: one meter with a **±1 LU target band**, a state
chip (**On target / Too quiet / Too loud / No reading**), a target chip (**Streaming −14** /
**Broadcast −23** / **Custom**) and one plain line, e.g. `Loudness: 12 too quiet`. Type a custom
target (e.g. −18): the chip should switch to Custom, and the status-bar health row's Loudness reading
should follow it. The red **Peaks clipping** chip must appear only while true peak is above −1 dBTP;
INT/TP/LRA live in the details popup. Pass: the words match the numbers, the target persists across a
relaunch, and nothing about the recorded file changes (this is a display/target preference, not a
processing change).

---

## 3. Known limitations (state these plainly, they are not bugs to file)

Most of what a tester used to report here is now a **recorded decision of record** in
[`PRODUCT-DECISIONS.md`](../PRODUCT-DECISIONS.md), with the evidence that would reopen it. Do not file
those; point at the decision. What follows is only what still changes your pass, with a pointer where
the limitation *is* a decision.

- **No real service stream has been run — decision #12.** Only the local RTMP loopback in 2.2 exists.
  No Twitch/YouTube/custom-ingest session has been opened from this build, so the health row's Network
  reading has never been seen against a service verdict. A real key is owed before any claim.
- **The live multiview grid is absent — decision #6.** The dock edits and previews the configuration
  geometry; T0 (tiles sampling the programme ring) is the approved first tier but needs the shell's
  ring-owner work, and tiers (b)/(c) are measurement-gated. Design:
  [`wip/perf/MULTIVIEW-DESIGN.md`](wip/perf/MULTIVIEW-DESIGN.md).
- **Per-scene and multiview projectors are refused** with the engine's reason. Only `program`
  projectors open. (A program projector is live; a scene or multiview-grid target is not.) This is
  out of the beta per [`BETA-RELEASE.md`](BETA-RELEASE.md) §1.2.
- **Filters have no A/B or live preview.** Parameters commit on release and the chain is applied; you
  cannot watch before/after while dragging. The approved route reuses the existing preview target and
  is gated like any new picture consumer: [`wip/ui-parity/FILTERS-AB.md`](wip/ui-parity/FILTERS-AB.md).
- **TikTok's 6-digit code sign-in is not supported — decision #4.** Sign-in goes through Streamlabs in
  the browser (OAuth); the native TikTok device-code flow needs a provider grant we do not have.
- **The update check only notifies — decision #8.** About reads the unsigned GitHub releases and links
  to the release page; there is no signed manifest URL/key, no download and no install step. Details:
  [`UPDATE-CHANNEL.md`](../UPDATE-CHANNEL.md).
- **The preview presents once per painted frame now; the Studio and Vertical panes still paint at
  their own driver's rate.** The programme pane's C1/C2 fix landed (`c30bf9b`: presents per paint
  2.0 → 1.16, window 95–98 → 35–37 fps at a 30 fps ring), so an fps chip above the ring's rate is
  other UI (the 4 Hz loudness meter, toasts), not the preview. Studio and vertical keep the
  single-lease cadence and their half of the fix is open
  (`docs/archive/wip/perf/PREVIEW-CADENCE-ATTEMPT.md`).
- **Stream health reads the app, not the service.** Encoder is the **configured** encoder (the outputs
  JSON carries no encoder name, so a mid-start fallback to x264 is invisible), Dropped is the active
  output's skip counter since it started, and Loudness is shared with the row: it stays live with the
  Mixer dock closed and reads "no reading yet" once the reading is more than 5 s old. Network cannot
  prove a service accepted the stream -
  only a real key can (2.2 is loopback), and no real key has been used from this build (#12).
- **The tray needs a notification area** and is easy to miss in the overflow; **Close to tray** is off
  by default, so Alt+F4 still quits unless you tick it.
- **Report a problem does not file anything for you — decision #9.** It saves a local diagnostics zip
  and opens the GitHub issues page; nothing is uploaded and no ticket is created from the app. That is
  deliberate: there is no telemetry and no crash upload.
- **Drop/paste only accepts what the engine catalog can render:** images (`.png .jpg .jpeg .bmp .gif
  .webp`) and the listed media extensions. Anything else is refused with the reason in the Sources
  banner; the clipboard is read only when the command runs, and only if it holds an image.
- **Hardware: one NVIDIA machine — decisions #10/#11.** Everything has been exercised on a single
  RTX 4070 Ti SUPER. AMD/Intel GPUs, hybrid laptops and a CPU-only machine are not validated. The
  receiving + encoding pair (Ryzen 9 3900X + RTX 2070 SUPER) has never run **this build**, so its
  hand-off, decode and NVENC numbers are owed, not known. The full tested/claimed/untested matrix is
  [`SUPPORTED-CONFIGURATIONS.md`](../SUPPORTED-CONFIGURATIONS.md).
- **Soundboard audibility/ducking is unverified** (see 2.10).
- **The pinned artifact is the folder and zip.** Inno Setup *is* installed on this machine (6.7.4) and
  the 1.1.6 installer compile plus install/uninstall evidence is in
  `QT-INSTALLER.md` (removed with the Qt shell), but a Setup built from *this exact pinned payload* is not part
  of the pin. For this pass run the staged folder; do not treat an older `Setup.exe` in
  `target\qt-package` as this build.

---

## 4. Where the evidence is

### Runtime logs

Set these before launching (any combination):

| Variable | What it adds |
|---|---|
| `FERROUS_PERF_LOG=1` | a frame-time summary every 5 s (frame rate, where the time went, compose work) |
| `FERROUS_GPU_STATS=1` | GPU pass timestamps, copies, VRAM, stalls (also what the Stats/Performance docks use) |
| `FERROUS_CAPTURE_STATS=1` | capture liveness/queues per source |
| `FERROUS_STARTUP_LOG=1` | `[startup]` marks: window shown, first frame, engine started |

The engine writes its own rotating log (the Qt shell writes none):
`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`, or `FERROUS_LOG_DIR\ferrous-studio.log` when that
variable is set. With `QT_ASSUME_STDERR_HAS_CONSOLE=1` the same lines also reach the console.

### Diagnostics zip

**View → Save diagnostics…** shows a consent **preview** first (files, sizes, redacted field names,
warnings); **Save bundle** writes one local `.zip` to
`%USERPROFILE%\Documents\Ferrous Studio\Diagnostics\`. It includes the log tail. Nothing is uploaded.
Open the zip before sharing: it is redacted, but paths and log lines can contain your user name.

### Bench and baseline

From the repo root (close the shell first):

```powershell
pwsh -File tools/bench-all.ps1 -Mode Quick
```

`Quick` runs `render_bench` (7 scenes), `pipeline-budget` and the shell's `--bench` preview phase.
It writes `run-<UTCstamp>-<sha>.json` and `.md` plus per-phase logs under `ui-qt\build\bench\`, and
compares against the machine-specific baseline `ui-qt\build\bench\baseline.json`. It uses the repo
build tree (`target\release\examples\render_bench.exe` and `ui-qt\build\ferrous_qt.exe`), not the
staged folder, so build both from the same commit before comparing. A baseline recorded on another
GPU is reported as not comparable — never “fixed” by `-UpdateBaseline` (that is a product decision,
not a way to pass).

For a release-level run, do **not** pass `-Pending`: pended phases still run but their thresholds
are reported `PENDING` and never gate, so a `-Pending` run is not a release run. For the live GPU
phases use:

```powershell
pwsh -File tools/gpu-probe.ps1 -Launch
```

---

## 5. How to report

Send, in one message:

1. the diagnostics **zip** (or just `logs/ferrous-studio.log.tail.txt` if the zip is too big);
2. the **run JSON** from `ui-qt\build\bench\` if you ran the bench;
3. the **exact steps** — what you clicked, in what order, what you expected, what happened, and
   whether it reproduces after a restart.

Screenshots help most for layout/DPI/theme issues. **Never include** a stream key, destination key,
TikTok session, password, PIN or token — the diagnostics bundle redacts them, but your own notes and
screenshots do not.

---

## 6. Safe reset (without deleting your files)

The stores, deliberately separate:

| What | Where |
|---|---|
| Qt shell store: profiles, collections, active profile, dock layout (`dock-layout.json`) | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` (the layout follows `FERROUS_CONFIG_DIR` when that is set) |
| WebView2 profile (browser cache) | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile` |
| Qt local data | `%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell` |
| Classic/engine config and settings/filter presets | `%APPDATA%\Ferrous Studio` (the `FERROUS_CONFIG_DIR` default) |
| Soundboard pads | `%TEMP%\ferrous-qt-soundboard.json` |
| Engine log | `%LOCALAPPDATA%\Ferrous\logs` |

The supported ways to start fresh:

- **Dock layout / panels:** **View → Layout → Reset to default** (or the toolbar's **Reset**)
  re-applies the default layout. Nothing on disk is deleted.
- **Settings:** Settings → **Revert** (back to the live document) or **Restore defaults** (schema
  fields only).
- **Scenes:** switch collection or add/remove scenes; the default collection is still there.
- **A completely fresh shell without touching your real store:** launch with new empty profile and
  config folders, e.g.
  ```bat
  set FERROUS_QT_PROFILE_DIR=%TEMP%\ferrous-dogfood-profile
  set FERROUS_CONFIG_DIR=%TEMP%\ferrous-dogfood-config
  ferrous_qt.exe
  ```
  The shell then reads and writes only those folders — profile store, dock layout, presets and
  engine config — starts from defaults, and your normal profiles, layout and scenes are untouched.
  (Two shells cannot share a profile store: the second opens read-only. The WebView2 profile stays
  in the normal shell folder; it is browser cache only.)

If you truly need a hard reset, **rename** `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` to something
like `…Qt Shell.old` and relaunch — do not delete it, and do not delete the shared
`%APPDATA%\Ferrous` parent, which still holds the classic app's data. Recordings live in **Videos**
and diagnostics zips in **Documents\Ferrous Studio\Diagnostics**; neither is removed by any of the
steps above.
