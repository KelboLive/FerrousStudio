# Known issues: Ferrous Studio Qt beta

This page is for the **Qt preview shell** (`ferrous_qt.exe`), not the shipping egui app
(`Ferrous Studio.exe`, 1.1.x). It is the list support can quote and the owner can hand to testers:
what an earlier preview got wrong and is worth retesting, what is still limited and how to work
around it, what only looks wrong, how to report, and which reports force a hotfix.

It is not a changelog and not a roadmap. A row here exists because a user can hit it.

Checked against the tree on 2026-12-04, branch `ui/modern-shell`, HEAD `6357d6e`. Items that depend
on uncommitted work say **working tree**; everything else is committed. If your build is older than
that, a "fixed" row may still reproduce. If it is newer, a limitation may have moved.

Quote the ID (`F-01`, `KI-14`) when you report; it is stable and saves a round trip.

## 1. Fixed in this beta

These are issues a tester could have seen in an earlier preview. Retest them on the current build
before reporting them again. This is not every change in the beta; only user-visible fixes.

| ID | What you may have seen | Fixed by | What to retest |
|---|---|---|---|
| F-01 | Starting a second engine, or restarting Display Capture after a teardown, faulted with `0xC0000005` in `IsPropertyPresent`. It looked like a crash on **Re-scan**, on a second engine, or on a capture restart. Root cause: the WGC thread's `RoUninitialize` let COM unload `WinTypes.dll` while `windows-rs` still held a process-wide vtable into it. | `c487586` | Start/stop the engine and Display Capture repeatedly, including a second engine and a source restart. |
| F-02 | The stop chip reached `STOPPED` while the file was still being finalised; replay and virtual camera had no engine status; `bytes` was null for outputs other than the recording. `OUTPUT_STOPPED` meant "stop requested", not "file flushed". | `cddb59c` | Record, press Stop, watch `STOPPING` → `IDLE`, then play the file. Start/stop replay and vcam and check their chips and byte counts. |
| F-03 | Filters disappeared when a source was added or duplicated, or when a source update was applied. `build_item` hard-coded empty chains, so the add path dropped them. | `7009e28` | Build a video + audio chain, Apply, then add another source and reopen the first. Both chains must still be there. |
| F-04 | Filters Apply reported `not saved: the collection kept the previous filter chains` for ordinary fractional values such as `0.9`, although the engine had stored them. The confirmation compared at full precision instead of f32. | `c584267` | Set `0.9`, `0.25` and another fractional value, Apply, close and reopen the source. No false "not saved". |
| F-05 | `cargo test` aborted intermittently in the render suite with `0x87D`: parallel wgpu instances enabled the D3D12 debug layer process-wide, which rejected valid descriptor handles. | `1a01840` | Run the render suite in parallel several times. A developer-facing fix; testers who build from source should see it stop. |
| F-06 | The mixer had no solo, no master fader, a read-only device list and no loudness; the strip's right-click text said solo was not implemented in the audio engine. | `6bcce9b` (engine `6fe952c`) | Press `S` on a strip, move the MASTER fader, switch devices in **Devices**, read LUFS on a track and on MASTER. Solo/master/device are still runtime-only (**KI-12**); loudness is per track (**KI-11**). |
| F-07 | Save diagnostics wrote a bundle with the warning `no log file was given, so there is no log tail in this bundle`, because the shell never passed the engine log. | `6bcce9b` | Save a bundle, open the zip, confirm `logs/ferrous-studio.log.tail.txt` exists and contains engine lines. |
| F-08 | A virtual-camera start/stop cycle leaked a Media Foundation reference, and the camera was not reliably unregistered on the apartment that registered it; start → stop → start could fail and leave the camera claimed. | `5974399`, `bc59b59` | Start, stop and start the virtual camera again; confirm the camera is released after the stop. |

Notes:

- "not saved" is still a possible, truthful Filters answer when the engine genuinely refuses the
  write, or when the loaded `ferrous_ffi.dll` predates `7009e28`. F-04 only covers the false
  positive for fractional values.
- A fixed item that still reproduces usually means a mixed payload: a new exe beside old
  `ferrous*_ffi.dll` files, or the reverse. Reinstall the same preview build; do not copy one file
  into an existing folder.

## 2. Known limitations (by area)

Ordered by area. "No workaround" is literal: the shell cannot do it, and waiting or using the egui
build are the only options. The egui build is 1.1.x and still ships; treat it as the fallback for
work you need to keep.

| ID | Area | Symptom | Workaround | Tracking |
|---|---|---|---|---|
| KI-01 | Preview / canvas | **Multiview and projector output are not rendered.** The Multiview dock edits the `ferrous.multiview/1` geometry and draws a schematic, but the P1-6 auxiliary renderer and projector window do not exist. | Use the egui build (`View → Monitoring windows`) for a real projector/multiview. | `1959504` (geometry ABI), P1-6, `ui-qt/Main.qml` |
| KI-02 | Preview / canvas | **The vertical canvas is a schematic editor.** Apply writes real per-scene placements to the engine, but the dock's canvas is boxes and safe-area bands, and the program preview shows the main canvas only. You never see the vertical composite in the shell. | Check a vertical output instead: the 9:16 replay clip or a stream destination set to the vertical canvas. The egui build has a live vertical dock. | `776cd2a`, `f536e7f` |
| KI-03 | Preview / canvas | **No canvas editing, Studio Mode or transitions.** The preview is output only: no drag, resize, rotate or crop; scenes switch directly. | Move and scale from **Properties** (X, Y, Scale, Opacity). Use egui Advanced for Studio Mode and transitions. | USER-GUIDE §4 and §6 |
| KI-04 | Preview / canvas | **HDR and 10-bit are out of scope.** Preview is BGRA8; the engine refuses an `RGBA16F` request; every output is SDR 8-bit. | No workaround; SDR only. | P2-3, BETA-RELEASE §1.2 |
| KI-05 | GPU | **No device-loss recovery (M2).** A driver reset or update can freeze the preview and fail outputs; the event reads `GPU device lost`. Nothing rebuilds the renderer or encoder sessions. | Restart the app. Save diagnostics and note what you saw (freeze, slate, dialog) so the M2 baseline exists. | PLUGIN-ISOLATION M2, REBUILD-PROGRESS queue 5 |
| KI-06 | Scenes / sources | **Add Source offers four kinds only:** Color, Test Pattern, Display Capture (monitor 1, cursor) and Application Audio (empty process name). There is no Window, Game, Camera, Media, Image, Text, Browser or Clone source, and no monitor/process picker. | Import an OBS collection for mapped kinds; unsupported items are kept as `obs_plugin` and need OBS Studio plus the plugin. Or use egui. | USER-GUIDE §4 |
| KI-07 | Scenes / sources | **Scenes and engine settings are not saved between runs.** The engine starts from defaults; applied settings last until exit. Only the dock layout, TikTok settings, VST3 state, browser profile and the two preset files persist. | Save a Settings **preset** and a dock layout; re-import the OBS collection after a restart; keep work you need to keep in egui. | Deliberate beta cut, BETA-RELEASE §1.2 |
| KI-08 | Scenes / sources | **The migrated dock layout is applied, with documented limits.** Import applies the classic dock layout through the same ids, tab groups, splits, floating rects and closed panels the document carries. Not carried: tab order, collapsed groups and side bars, exact split shares (applied as initial sizes), Simple mode, focus/tab-strip scroll, and classic `custom-N` docks. Qt-only docks (VST3, Filters, Multiview, Ferrous Link, Browser, and Vertical when absent) stay closed and View reopens them. A refused plan leaves the workspace exactly as it was. | Re-open Qt-only docks from View; re-running the import from Settings is safe and rebuilds from the document instead of duplicating. | `4e449ae`, `c3228e9` |
| KI-09 | Scenes / sources | **No UI for templates, scene doctor, watchdog incidents, loudness gain advice, automation, chat rules or update check.** The libraries exist; most are not staged in the payload. The loudness *meter* is in the mixer, but the advice/targets are not. | Watchdog-style numbers are in **Stats** and **Performance**; loudness is in the mixer. egui has fixed scene templates and the update check. No workaround for scene doctor, automation or chat rules. | `0ec7515`, `54983b4`, `4b5a20e`, `aba6b32`, `6f94cc7`, `e4e6911`; not staged |
| KI-10 | Scenes / sources | **OBS import is one collection per pass.** Unsupported items are kept as `obs_plugin` (OBS Studio + the plugin required); the profile import has no encoder choice; nothing is written back to the OBS folders. | Import one collection at a time; install OBS and the plugin for `obs_plugin` sources; set encoders in Settings. | `2676aa5`, `a6ece0a` |
| KI-11 | Audio | **Loudness is per track, not per channel.** The ABI exposes EBU R128 per track and master. A strip shows the integrated LUFS of the lowest track it feeds, so two channels on the same track show the same number. | Route a channel to its own track (`T1`–`T6`) to isolate its loudness. | `6faf7ef`, `39c8913`, `6bcce9b` |
| KI-12 | Audio | **Mixer state is runtime-only.** Solo and master gain are not in the settings document; a device switched from **Devices** is a live switch, not a saved setting. Because settings do not persist (**KI-07**), all three are lost on restart. | Re-apply after launch. A Settings preset does not carry solo/master; set device fields in `Settings → Audio` if you need a repeatable device. | `6fe952c`, `6bcce9b` |
| KI-13 | Audio | **VST3 is a test bench, not an insert.** The plugin loads, edits, saves state and embeds its editor, but no audio is routed through it and there is no picker to add a VST3 filter. Plugins run in-process, so a crashing plugin takes the shell; fixed-size editors are clipped when the dock is smaller. | Do not expect audio routing; avoid untrusted plugins; resize or float the dock for a fixed-size editor. | `5377228`, `ui-qt/README.md` VST3 limits |
| KI-14 | Audio | **The Soundboard plays no audio.** Pads edit, persist and trigger (including a global hotkey), but only log and update the status bar. There is no file picker, and a Hold pad bound to a global hotkey is one-shot because `RegisterHotKey` has no key-up. | Use egui for playable pads; press the on-screen pad for a true hold. | `a3363b7`, `SOUNDBOARD.md` |
| KI-15 | Outputs | **FFmpeg ships and Start is gated.** `ffmpeg.exe` (pinned GPL build, no `ffprobe`) is bundled beside the shell, and pre-flight now runs at startup: if the binary is missing, quarantined or set to a path that does not exist, a banner says so and Record/Stream/Replay are **refused before queueing** with the same message, instead of `STARTING` -> `FAILED`. A WARN without NVENC still records (libx264). | Open `View -> Pre-flight checks...` to see the resolved path and version; if the row fails, fix the path in `Settings -> Advanced -> FFmpeg path` (the banner Fix button goes there). | `eb26560`, `2ff262c`, `docs/FFMPEG-STRATEGY.md` |
| KI-16 | Outputs | **No stream-services checks.** No platform catalog beyond the six-entry **Service** list, no key-shape validation, no resolution/fps bitrate ladder, no Kick preset. Pre-flight only proves a TCP connect. | Use **Custom** with the server Kick gives you; re-copy the key; check upload headroom yourself. | `140bf6b` (ABI, not staged) |
| KI-17 | Remote | **Remote control is plain `ws://` only.** There is no `wss://` listener or certificate. LAN mode listens on every IPv4 interface in plain HTTP/WS, and the installer adds no firewall rule. At most 8 clients; each request waits at most 5 s for the shell. | Point the client at `ws://127.0.0.1:4455` (or the LAN address), firewall the port, and leave network access off unless you need it. | `2d4deb3`, `ui-qt/README.md` remote limits |
| KI-18 | Remote | **No Studio Mode, and only 36 request types.** Preview-scene and transition requests return 205; `GetStudioModeEnabled` is always false. Virtual camera, hotkeys, filters, transforms, media transport, scene-item order and per-source audio are not request types. | Use the Qt panels (or egui) for those operations; Studio Mode is available in egui. | `2d4deb3`, `c182c84` |
| KI-19 | Plugins | **OBS plugin-host recovery is bounded.** Per-source host; 5 attempts at 0.5/1/2/4/8 s; the budget resets after 30 s healthy; the last frame is held 5 s, then a slate, then `Failed`. There is no Retry button in the shell. Hosts support OBS 30–32; 33+ needs a rebuilt host. | Remove and re-import the source after `Failed`, or restart. Use OBS 30–32 and fix the plugin. | `159ff4a`, `b2af103`, PLUGIN-ISOLATION |
| KI-20 | Shell / docks | **KDDockWidgets 2.5.1 Qt Quick limits.** No tab reordering (`moveTabTo` is a no-op); no side bars/auto-hide (the flags crash at QML load); programmatic tab activation can keep the old highlight until you click it; every floating window has its own scene graph. | Re-dock or rebuild the group; use **Reset**/**Save** for layout; expect the highlight quirk. | `d52ac10`, upstream 2.5.1 |
| KI-21 | Shell / native windows | **Native child windows are not fully DPI/input hardened.** The WebView2 browser and VST3 editor are native HWNDs: mixed-DPI monitor moves are not validated, and the browser has no IME, clipboard, drag/drop, accessibility, page context menus or new-window handling. | Keep the app on one DPI scale while testing; restart after moving if the child mis-sizes; use an external browser for pages that need those features. | `ui-qt/README.md` known limits, VALIDATION block 5 |
| KI-22 | Shell / hotkeys | **Global hold actions are one-shot.** Chords are now recorded from the keyboard (`1daf3a8`): modifier-only presses are ignored, Escape cancels, and a duplicate/pad collision is refused inline before it is stored. `RegisterHotKey` has no key-up, so a Soundboard Hold pad bound to a global hotkey fires once. `toggle_mute` and `transition` report `not run` because the shell has no path for them; a global vcam hotkey does not exist in the action list. | Use the on-screen pad for a true hold; use the mixer/scene controls for those two actions. Per-release (hold) support needs a low-level keyboard hook. | `ff220f5`, `1daf3a8` |
| KI-23 | Shell / settings | **Encoder, preset and hotkey-target fields are text, not pickers.** The config service exposes no option list. Path fields guess file vs folder from the name; Link `target`/`codec` are edited as validated JSON. | Type the exact FFmpeg encoder name (`h264_nvenc`); use **Mixer → Devices** for live device switching; confirm with Pre-flight. | REBUILD-PROGRESS schema gaps |
| KI-24 | Shell / stats | **Per-source CPU/GPU cost is not exposed** by the stats ABI. Performance says so instead of estimating. | Use whole-engine stage costs and the 30 s graphs; per-source timings exist only in egui. | `07ea8b7`, `ui-qt/README.md` |
| KI-25 | Installer | **The preview build is unsigned.** Windows SmartScreen warns on first run and the publisher reads "Unknown publisher" because there is no certificate or signing step yet. | Run it only if the SHA-256 matches the published hash; choose **More info → Run anyway**; never disable SmartScreen or add an exclusion. | BETA-RELEASE §4 (blocked) |
| KI-26 | Shell / accessibility | **The accessibility tail is partly verified.** The Phase 3 pass (2026-12-04) made focus order, focus rings, dialog Escape/Return, Page Up/Down, accessible names/units and 24 px hit targets measurable: `--verify` cases 330-348 report **140 Tab stops with 0 unnamed**, 87 contrast pairs with 0 below 4.5 in three themes, all seven dialogs closed by a real Escape key, a real Return accept, 0 of 40 Tabs escaping a modal, and Page Down moving `contentY` 0 → 136 → 0. Still unverified: **NVDA/Narrator was not run**, **mixed-DPI with the native child windows** (Browser, VST3 editor) is unvalidated, **4K at 100 %** and **Windows high-contrast themes** were not measurable here, and KDDW's title-bar buttons remain mouse-only (close/float via `Ctrl+W`/`Ctrl+Shift+W` or each dock's `⋯` rail). At **150 %** on a 1366×768 panel (911×512 logical) the Properties empty-state body and the Performance table clip at the default split until the splitter is dragged or a dock is closed; the mixer and master switch to a compact strip. | Run the 12-step owner checklist in `docs/VALIDATION.md` §D on real hardware with NVDA. For dock actions use `Ctrl+W` / `Ctrl+Shift+W`, the `⋯` rail, or the View menu. Keep the app on one DPI scale while testing the native child windows. | `docs/VALIDATION.md` (accessibility block), `docs/UI-REFRESH.md` §11, `docs/A11Y-AUDIT.md`, `feat/a11y-dpi` |
| KI-27 | Sources | **A saved capture source can retarget silently.** Display capture stores a monitor index, window capture a title substring, camera capture a friendly name; reordering monitors or retitling a window can point an existing source at another device or at nothing, and both display paths silently fall back to the primary display when the index is out of range. | Re-pick the source after changing the display arrangement; there is no pre-flight check for capture sources yet (Pre-flight covers FFmpeg, encoders, ingest, disk and the OBS host only). | `docs/DESIGN-STABLE-SOURCE-IDS.md` |
| KI-28 | Sources | **Editing a source re-opens its capture device.** There is no capture update path, so any change to a display/window/camera source tears the device down and reopens it, which shows as a short black or frozen frame in the preview. | Prefer batching changes; expect one blink per edit. | `docs/DESIGN-SOURCE-EDITOR.md` |
| KI-29 | Installer / virtual camera | **The virtual camera needs a machine-wide registration.** `ferrous_vcam.dll` now ships and setup registers it, but it is a Media Foundation camera *source* (an in-proc COM server registered in HKLM) because the Windows Frame Server service loads it; there is no per-user (HKCU) form. A per-user install raises one administrator prompt; if it is declined, or a silent per-user install skips it, the **VIRTUAL CAMERA** card starts and reports `failed` and no application sees the camera. The DLL is x64 only: 32-bit Media Foundation apps still see the camera (the 64-bit Frame Server loads it), but DirectShow-only apps never do, at any bitness. | Tick **Register the virtual camera** and approve the prompt, install with `/ALLUSERS`, or run `regsvr32 /s "<install folder>\ferrous_vcam.dll"` in an elevated Command Prompt. Use an MF-based consumer (Windows 11 Camera, Teams, browsers), not an old DirectShow-only app. | `installer/FerrousQt.iss`, `docs/QT-PACKAGING.md` |
| KI-30 | Plugins | **OBS plugin sources are authorable but unproven against a real host.** Add Source → *OBS Plugin Source* lists the types and the Source tab renders the plugin's own property tree, but OBS Studio 30-32 (its `libobs`) and `ferrous-obs-host.exe` beside the shell are still required, and this build was only exercised with fixtures: the live tree, a real button and a real restart are untested. An unsupported OBS version fails after **one** start (M1) and the banner's Retry starts the budget over. A `font` property cannot be edited and `other` kinds are read-only because the ABI exposes no editor for them. The native `plugin` kind stays disabled: `ferrous_plugin_sources_json` does not exist. | Install OBS 30-32 (or use the egui build); use Retry after fixing the install; keep the native plugin kind for later. | `PARITY-MATRIX` X-05/X-06, `KI-19`, `docs/PLAN-OBS-PLUGIN-HOST.md`, `ui-qt/README.md` "OBS plugin sources" |
| KI-32 | Plugins | **An OBS setting edit stores only the changed key.** The form writes through `ferrous_source_update_json` with a one-key `settings` patch (the task's rule, and the reason a hidden property is never clobbered: the running source merges the patch). The *collection* keeps exactly what was sent, so after an app restart the plugin starts from the last patch plus its own defaults, not from the full settings object that was live. Everything the user edited since launch survives; values the plugin changed on its own do not. | Re-open the source's settings once after a restart if a plugin-owned value matters. The fix is an engine-side merge-back of the live settings into the stored config (crates/**, outside this UI task). | `crates/ferrous-capture/src/obs.rs` `update`, `ui-qt/ObsPropertyForm.qml` |
| KI-31 | Link | **Reset clears the quality window, not the counters, and receiver rows exist only while the source runs.** The Link panel's Reset calls `ferrous_link_quality_reset`; the window (jitter/loss/late/decode) restarts but the receiver keeps running and its lifetime frames plus the sender's `frames_*`/`bytes_*` counters keep counting, so a reset receiver briefly reads "waiting for frames". A hidden or stopped receiver has no entry in the outputs snapshot, so its row disappears instead of keeping the last numbers. The panel also has no RTT/latency line: that measurement is not in `LinkQuality`. Sender codec/fps are joined from the saved `settings.links` document (one read when the dock opens), not the runtime snapshot. | Treat "No data" after Reset as expected for up to the next 1 Hz poll; check the sender's lifetime counters in Stats for totals. Use the egui build if you need the old Link tab's live selected-receiver line. | `crates/ferrous-ffi/src/outputs.rs`, `crates/ferrous-link/src/quality.rs`, `ui-qt/README.md` Ferrous Link panel |

## 3. Not bugs

Things that look wrong, are reported regularly, and are by design. Do not file these as defects;
report them only if the behaviour differs from the description.

| What you see | Why it is not a bug |
|---|---|
| **Watchdog incidents only advise.** When the panel lands, an incident tells you what to change; it never lowers the bitrate, stops a stream or reconfigures the encoder. | The watchdog library is advice-only by contract. Until the dock exists (**KI-09**), read the same numbers in **Stats** and **Performance**. |
| **Remote answers that are not facts.** `GetStats` sends constant 0 for `cpuUsage`, `memoryUsage`, `availableDiskSpace`, `renderTotalFrames` and the WebSocket counters; `GetVersion` sends constant `30.2.0` / `5.5.0`; `outputBytes` is 0; `outputPaused` is always false; `outputCongestion` is 0.0; `Toggle*` returns a prediction, not the new state; a `Start*` reply means "accepted", not "running"; `StopRecord.outputPath` is read before the stop; every `SaveReplayBuffer` failure is a 501. | These are compatibility answers copied from the egui dispatcher, not measurements. Use **Stats**, **Performance**, the output cards and the events (`RecordStateChanged` / `StreamStateChanged`) for the truth. |
| **Synthetic scene UUIDs.** `sceneUuid` is `ferrous-scene-<collection index>`. | Ferrous has no persistent UUIDs. The value changes after a reorder or delete; clients must match scenes by name. |
| **Whole-second timecodes.** `outputTimecode` ends in `.000` and durations are whole seconds. | The ABI reports seconds; the fraction is not measured. Do not use it for frame-accurate sync. |
| **"No solo" in an older build.** The engine has had a global, per-channel solo since `6fe952c`, and this shell calls it. | If a build has no `S` button, it is older than this beta. Text in older notes saying "solo is not implemented in the audio engine" is stale. |
| **Preview and schematic labels.** `preview: local gradient`, `preview: engine shared starting`, `preview: native child` and the vertical dock's `SCHEMATIC PREVIEW` are status labels. | They name the active path, not a rendering failure. The local gradient is a deliberate never-black fallback while the ring starts, or when the LUID/format is unsupported. If it never leaves "starting", report it with the engine log. |
| **An Apply is refused while an output is live.** Settings or Setup says something like `Refused: ... stop ...` instead of applying. | By design: an apply that would restart the render thread or audio devices is refused while recording, streaming, the replay buffer or the virtual camera is live. Stop every output, then Apply. Applies that leave the pipeline alone still succeed. |
| **A multistream start is `RUNNING` with a warning.** One destination failed but the main stream and the others are live. | A partial start is reported as running instead of failing the whole session. Read the summary; it names each failed destination and reason. Only a start where nothing came up is `FAILED`. |
| **Settings show `schema defaults (engine not running)`.** | The window reads the live engine document. Without an engine there is nothing real to show; restart the engine and reopen Settings. |
| **The stream key is gone after a restart.** | The key lives in engine memory only. Settings presets deliberately store no secrets. Retype it (or use the TikTok managed flow, which issues a fresh key). |
| **`STARTING` / `STOPPING` look stuck.** | A start means queued, not open. Wait for `RUNNING`; a stop is finalised before `IDLE`. A `FAILED` chip carries FFmpeg's or the engine's text verbatim; that text is the diagnosis, not a shell bug. |

## 4. How to report

### Before you file

1. Reproduce once on the current build, with the same payload (exe and all `ferrous*_ffi.dll`
   files from one build).
2. Read the engine chip (`engine: GPU · v… · N scenes`) and run `View → Pre-flight checks…` if the
   problem involves recording, streaming, FFmpeg or an encoder.
3. Check this page and [USER-GUIDE.md](USER-GUIDE.md) §8 for the exact message.
4. Collect the bundle below. A report without it usually costs a day.

### The diagnostics bundle

`View → Save diagnostics…` shows a **preview** first: every file, its size, the hidden field names
and the warnings. Nothing is written until you press **Save bundle**. It writes one local zip to
`Documents\Ferrous Studio\Diagnostics\diagnostics-YYYYMMDD-HHMMSS.zip` (UTC) and never uploads it.
Attach it yourself.

Members: `manifest.json`, `README.txt`, `settings.redacted.json`, `state.redacted.json`, `env.json`,
`notes.txt` (when given) and `logs\<name>.tail.txt` for each log that could be read. The engine log
tail is included since `6bcce9b` (**F-07**).

Write **Your notes** in the dialog: exact steps, expected vs actual, first time (local and UTC), and
whether an output was live. Editing the notes marks the preview stale; press **Refresh preview**.

### Include in the report

- The ID from this page (`KI-14`, `F-02`) or "new".
- Build: engine chip text, `ferrous_qt.exe` SHA-256, version, and the commit if you know it.
- Repro: numbered steps, frequency (always / sometimes / once), and the first occurrence.
- Environment: Windows edition and build, GPU and driver version, monitor layout (resolution,
  refresh, per-monitor scaling), audio devices, FFmpeg path/version from Pre-flight, OBS installed
  (for plugin sources), and whether an overlay/injector (Discord, Steam, RTSS) was running.
- What you changed: settings, layout save/restore, plugin loaded, OBS import, remote server, hotkeys.
- For output problems: the card's summary text with the key masked, and `ffprobe` numbers if the
  recording is not private.
- For a crash or hang: whether Task Manager was needed, and any `native-crash.txt` / `crash-*.txt`
  from `%APPDATA%\Ferrous Studio`, plus the engine log and its rotations from
  `%LOCALAPPDATA%\Ferrous\logs` (`ferrous-studio.log`, `.1.log`, `.2.log`, `.3.log`).
- For install failures: rerun Setup with `/LOG="%TEMP%\ferrous-qt-install.log"` and attach it.

### Never attach

- A stream key, destination key, TikTok session, password, PIN, token or OBS/Streamlabs credential.
- An unredacted `settings.json`, an OBS profile or another person's diagnostics zip.
- A recording or screenshot that contains private content. Crop or describe it instead.

The bundle already redacts by field name (`key`, `pin`, `password`, `token`, `secret`,
`passphrase`), strips credentials and the query from a `server` URL, scrubs known secret values from
free text and log tails, and refuses to write (`E_UNSAFE`) if a known secret remains. Two limits:
values shorter than 6 characters are not searched for in free text, and paths, device names and log
lines can contain your Windows user name. Open the zip before sharing it.

Send the zip through the channel the beta was delivered through. Do not paste a key into a public
issue even when the bundle redacts it.

## 5. Triage and hotfix rule

Severity is assigned by the maintainer. A report that names an ID and includes the bundle is
triaged fastest; do not inflate a cosmetic issue to jump the queue.

| Severity | Definition | Examples from this page | Hotfix? |
|---|---|---|---|
| **S1 — blocker** | Data loss, secret exposure, a crash on launch or a crash loop, a hang that needs Task Manager, an installer that damages another install, or A/V breakage beyond the soak thresholds. | A recording that reports `IDLE` but is not finalised; a key in a log or dialog; a launch crash after a clean install. | Yes. Cut a new build on the same branch, same checklist, no new features. |
| **S2 — major** | A core path fails for a common configuration with no workaround, or corrupts state. | Record or stream never reaches `RUNNING` on ordinary hardware; the preview never leaves the local gradient; a layout restore loop; migration damaging a collection. | Hotfix if reproducible on ordinary hardware, otherwise the next beta. |
| **S3 — minor** | Degraded, but a documented workaround exists. | Missing pickers (**KI-23**), KDDW tab order (**KI-20**), no M2 (**KI-05**), per-source cost (**KI-24**). | No. Document and schedule. |
| **S4 — known limit** | A deliberate post-beta gap or a cosmetic difference. | Multiview output (**KI-01**), templates/doctor/automation (**KI-09**), unsigned installer (**KI-25**). | No. Keep the version stable. |

### A hotfix is forced for

- data loss: a recording, screenshot, sound or user file removed by install/uninstall, or a
  recording that reports `IDLE` but is not finalised;
- a secret exposed: stream key, token or password in the UI, a log, a diagnostics bundle or a crash
  dialog;
- a crash on launch for a common configuration, a crash loop, or a hang that needs Task Manager;
- the installer or uninstaller damaging the classic egui install or its data;
- a security issue, or a payload that fails signature/hash verification;
- A/V drift or missing frames beyond the soak thresholds on ordinary hardware.

### A hotfix is not forced for

- cosmetic docking, KDDW tab order or side bars;
- a missing post-beta panel or a §1.2 item in [BETA-RELEASE.md](BETA-RELEASE.md);
- a missing per-source cost;
- an older build's behaviour already listed as fixed here: ask for the retest on the current build
  first.
