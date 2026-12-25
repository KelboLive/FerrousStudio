# Known issues: Ferrous Studio Qt beta

This page is for the **Qt preview shell** (`ferrous_qt.exe`), not the shipping egui app
(`Ferrous Studio.exe`, 1.1.x). It is the list support can quote and the owner can hand to testers:
what an earlier preview got wrong and is worth retesting, what is still limited and how to work
around it, what only looks wrong, how to report, and which reports force a hotfix.

It is not a changelog and not a roadmap. A row here exists because a user can hit it.

Checked against the tree on 2026-12-05, branch `ui/modern-shell`, HEAD `65902fb`, and against a
running `ferrous_qt.exe` for the rows that needed it (persistence, Add Source, the a11y suite).
Rows marked **fixed** were re-verified by running the shell, not only by reading the source; where a
row was corrected without a run, it says so. If your build is older than that, a "fixed" row may
still reproduce. If it is newer, a limitation may have moved.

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
| F-09 | Settings and scenes did not survive a restart; only the dock layout and the preset files did. The shell now owns a profile store (`profiles/<name>.json`, `collections/<name>.json`, atomic write + `.bak`, one-writer lock): a successful settings apply saves after 1 s, a collection edit after 2 s, and exit flushes anything pending. | ProfileStore + `enginebridge.cpp` | Change a setting and add a scene/source, quit, relaunch: both are back. Verified: a real apply wrote a 4,153-byte settings document and a 1,061-byte collection, and a restart logged `settings … loaded 4153 bytes` / `collection … loaded 1061 bytes`. |
| F-10 | Add Source offered four kinds (Color, Test Pattern, Display Capture, Application Audio) and no pickers. It now lists the engine's full catalog with 18 available kinds — display (WGC and DXGI), window, game, camera, application audio, image, media, text, color, test pattern, scene, clone, group, native plugin, OBS plugin, browser, Link receiver — and pick-first kinds open the matching monitor/window/device/process/plugin/URL/sender picker. | `crates/ferrous-ffi/src/capture.rs` catalog | Open Add Source: the sections and pickers are present; an engine-owned kind (scene/clone/group) is created by its engine operation, not from this menu. |
| F-11 | A device loss froze the preview and failed outputs; the only advice was to restart. The compositor now rebuilds on a loss, outputs recover (zero-copy recordings roll a new segment, FFmpeg recordings continue in one file, replay saves a valid clip), and the shell reports `GPU recovering` / rebuild counts. Forced-loss e2e tests cover all three. | device-loss e2e (`ferrous-engine/tests/device_loss_output_e2e.rs`), M3 | Force a loss (test hook `FERROUS_FORCE_DEVICE_LOSS`) or wait for a driver update; the picture returns and the recording stays playable. After repeated losses it falls back to the CPU compositor until restart (see KI-05). |
| F-12 | The Link panel showed no per-receiver truth and no RTT/latency; a dead link could look healthy. Receiver state now carries connected/error, fps, kbps, RTT, latency, dropped, late and decode errors, the card shows live/error/offline, and Reset explains that it clears the quality window only. | `690c01d` | Open Ferrous Link with a running receiver: the numbers and state are live; stop the sender and the card changes state within the poll. |
| F-13 | A fresh install used `libx264` even on a machine whose Pre-flight proved NVENC, and choosing NVENC meant typing its exact FFmpeg name. A fresh profile now switches to `h264_nvenc` once, with the measured low-GPU profile (`p3`, no B-frames, Balanced effort: 12.2 → 10.0 % 3D at 1080p60, same bitrate), and the encoder field is a picker filled from the Pre-flight probe. A saved, migrated or `--settings`-seeded choice is never overridden. | `c155699` + this batch | Fresh install on an NVIDIA PC: Settings → Encoder shows NVENC and "Balanced"; restart keeps it; a seeded/verify/bench run is unchanged. |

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
| KI-01 | Preview / canvas | **The Multiview dock is a schematic; the projector windows are real.** Programme and source projector windows are implemented and pass verify 165-168 and 446-447, but no second-display run exists (fullscreen, Esc, unplug). The live N-up grid is not shipped: T0 (tiles sampling the existing programme ring) is implemented and not built or measured, and per-scene/multiview-grid projector targets need the per-scene ring set. | Use the Qt programme/source projector windows for a second display; use egui (`View → Monitoring windows`) for a live multiview grid. | `PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`, `wip/perf/MULTIVIEW-DESIGN.md` §9, `DESIGN-PROJECTOR.md` §5 |
| KI-03 | Preview / canvas | **Canvas editing, Studio Mode and the GPU transition mix ship; the studio render half is post-beta and the GPU series is owed.** The preview is directly editable on both canvases (drag with snapping, eight resize handles, rotate, crop, keyboard nudge); Studio Mode is an opt-in preview/programme pair with a preview-scene selector and a Fade take, unavailable on the CPU compositor; the transition editor has eight kinds and the GPU mix pass is implemented. What is unproven: a live four-state `gpu-probe` series for Studio on/off, transition frames and an open projector; the studio render half is still labelled post-beta (`BETA-SCOPE.md`). | None needed for editing or Studio Mode. For the unmeasured GPU cost, read Stats/Performance and report a regression with the numbers. | `CANVAS-EDITING.md`, `STUDIO-MODE.md`, `TRANSITIONS-GPU.md`, `FINISH-QUEUE.md` L1/L6/L10 |
| KI-04 | Preview / canvas | **HDR and 10-bit are out of scope.** Preview is BGRA8; the engine refuses an `RGBA16F` request; every output is SDR 8-bit. | No workaround; SDR only. | P2-3, BETA-RELEASE §1.2 |
| KI-05 | GPU | **Device loss recovers, with a floor.** The compositor rebuilds and outputs restart (F-11), and the shell reports `GPU recovering`; after repeated losses the rebuilds give up and the engine runs the CPU compositor until the app is restarted. There is no manual Retry for the GPU path. | Let it recover; if the status says `CPU fallback`, restart before a long recording. Save diagnostics if a single loss does not recover. | device-loss e2e, `EngineStatus.gpu_*` |
| KI-08 | Scenes / sources | **The migrated dock layout is applied, with documented limits.** Import applies the classic dock layout through the same ids, tab groups, splits, floating rects and closed panels the document carries. Not carried: tab order, collapsed groups and side bars, exact split shares (applied as initial sizes), Simple mode, focus/tab-strip scroll, and classic `custom-N` docks. Qt-only docks (VST3, Filters, Multiview, Ferrous Link, Browser, and Vertical when absent) stay closed and View reopens them. A refused plan leaves the workspace exactly as it was. | Re-open Qt-only docks from View; re-running the import from Settings is safe and rebuilds from the document instead of duplicating. | `4e449ae`, `c3228e9` |
| KI-09 | Scenes / sources / Help | **No UI for templates, scene doctor, watchdog incidents, loudness gain advice, automation, chat rules, Help menu/tour/troubleshooting.** The libraries exist; most are not staged in the payload. The update check now ships in Qt's About dialog (unsigned GitHub releases; signed manifest path has no URL/key). The loudness *meter* is in the mixer, but the advice/targets are not. | Watchdog-style numbers are in **Stats** and **Performance**; loudness is in the mixer. egui has fixed scene templates and a Help menu. No workaround for scene doctor, automation or chat rules. | `0ec7515`, `54983b4`, `4b5a20e`, `aba6b32`, `6f94cc7`, `e4e6911`; not staged |
| KI-10 | Scenes / sources | **OBS import is one collection per pass.** Unsupported items are kept as `obs_plugin` (OBS Studio + the plugin required); the profile import has no encoder choice; nothing is written back to the OBS folders. | Import one collection at a time; install OBS and the plugin for `obs_plugin` sources; set encoders in Settings. | `2676aa5`, `a6ece0a` |
| KI-11 | Audio | **Loudness is per track, not per channel.** The ABI exposes EBU R128 per track and master. A strip shows the integrated LUFS of the lowest track it feeds, so two channels on the same track show the same number. | Route a channel to its own track (`T1`–`T6`) to isolate its loudness. | `6faf7ef`, `39c8913`, `6bcce9b` |
| KI-12 | Audio | **Mixer solo and master gain are runtime-only.** They are engine state, not settings-document fields, so they are lost on restart even though settings now persist (F-09); a device switched from **Devices** is a live switch, while the device fields in `Settings → Audio` persist. | Re-apply solo/master after launch; set the device in `Settings → Audio` if it must survive a restart. | `6fe952c`, `6bcce9b` |
| KI-13 | Audio | **VST3 is a test bench, not an insert.** The plugin loads, edits, saves state and embeds its editor, but no audio is routed through it and there is no picker to add a VST3 filter. Plugins run in-process, so a crashing plugin takes the shell; fixed-size editors are clipped when the dock is smaller. | Do not expect audio routing; avoid untrusted plugins; resize or float the dock for a fixed-size editor. | `5377228`, `ui-qt/README.md` VST3 limits |
| KI-14 | Audio | **The Soundboard mixes, but nobody has listened to it yet.** Pads edit, persist and trigger (one-shot, loop and hold), queue through the **SNDBRD** mixer channel with Stop all, Test and a level meter, and the queue/mix are unit-tested. Unproven: an audible run on a real output device, ducking control (engine-side, no dock control) and format coverage. A Hold pad bound to a global hotkey is one-shot because `RegisterHotKey` has no key-up. | Press the on-screen pad for a true hold. If a pad is silent while the SNDBRD strip shows level (or the reverse), report which one you saw. | `SOUNDBOARD-PLAYBACK.md`, `FINISH-QUEUE.md` L11, `DOGFOODING.md` §2.10 |
| KI-15 | Outputs | **FFmpeg ships and Start is gated.** `ffmpeg.exe` (pinned GPL build, no `ffprobe`) is bundled beside the shell, and pre-flight now runs at startup: if the binary is missing, quarantined or set to a path that does not exist, a banner says so and Record/Stream/Replay are **refused before queueing** with the same message, instead of `STARTING` -> `FAILED`. A WARN without NVENC still records (libx264). | Open `View -> Pre-flight checks...` to see the resolved path and version; if the row fails, fix the path in `Settings -> Advanced -> FFmpeg path` (the banner Fix button goes there). | `eb26560`, `2ff262c`, `docs/archive/FFMPEG-STRATEGY.md` |
| KI-16 | Outputs | **The stream-services engine exists, but the shell does not use it yet.** `ferrous-streamservices-ffi` now carries the catalog (Twitch, YouTube, Kick, TikTok LIVE, Facebook Live, Custom), server/key validation rules and a low/standard/high bitrate ladder; the DLL is **not staged** in the Qt payload and the Settings window still edits the server/key as free text, so none of that appears in the UI. Pre-flight only proves a TCP connect. | Use **Custom** with the server Kick gives you; re-copy the key; check upload headroom yourself. | `ferrous-streamservices-ffi` (ABI, not staged) |
| KI-17 | Remote | **Remote control is plain `ws://` only.** There is no `wss://` listener or certificate. LAN mode listens on every IPv4 interface in plain HTTP/WS, and the installer adds no firewall rule. At most 8 clients; each request waits at most 5 s for the shell. | Point the client at `ws://127.0.0.1:4455` (or the LAN address), firewall the port, and leave network access off unless you need it. | `2d4deb3`, `ui-qt/README.md` remote limits |
| KI-18 | Remote | **No Studio Mode, and only 36 request types.** Preview-scene and transition requests return 205; `GetStudioModeEnabled` is always false. Virtual camera, hotkeys, filters, transforms, media transport, scene-item order and per-source audio are not request types. | Use the Qt panels (or egui) for those operations; Studio Mode is available in egui. | `2d4deb3`, `c182c84` |
| KI-19 | Plugins | **OBS plugin-host recovery is bounded.** Per-source host; 5 attempts at 0.5/1/2/4/8 s; the budget resets after 30 s healthy; the last frame is held 5 s, then a slate, then `Failed`. The host banner offers **Retry**, which starts the budget over. Hosts support OBS 30–32; 33+ needs a rebuilt host. | Fix the plugin/install, then press **Retry** on the banner; after `Failed` without a banner, remove and re-import the source or restart. Use OBS 30–32. | `159ff4a`, `b2af103`, PLUGIN-ISOLATION |
| KI-20 | Shell / docks | **KDDockWidgets 2.5.1 Qt Quick limits.** No tab reordering (`moveTabTo` is a no-op); no side bars/auto-hide (the flags crash at QML load); programmatic tab activation can keep the old highlight until you click it; every floating window has its own scene graph. | Re-dock or rebuild the group; use **Reset**/**Save** for layout; expect the highlight quirk. | `d52ac10`, upstream 2.5.1 |
| KI-21 | Shell / native windows | **Native child windows are not fully DPI/input hardened.** The WebView2 browser and VST3 editor are native HWNDs: mixed-DPI monitor moves are not validated, and the browser has no IME, clipboard, drag/drop, accessibility, page context menus or new-window handling. | Keep the app on one DPI scale while testing; restart after moving if the child mis-sizes; use an external browser for pages that need those features. | `ui-qt/README.md` known limits, VALIDATION block 5 |
| KI-22 | Shell / hotkeys | **Global hold actions are one-shot.** Chords are now recorded from the keyboard (`1daf3a8`): modifier-only presses are ignored, Escape cancels, and a duplicate/pad collision is refused inline before it is stored. `RegisterHotKey` has no key-up, so a Soundboard Hold pad bound to a global hotkey fires once. `toggle_mute` and `transition` report `not run` because the shell has no path for them; a global vcam hotkey does not exist in the action list. | Use the on-screen pad for a true hold; use the mixer/scene controls for those two actions. Per-release (hold) support needs a low-level keyboard hook. | `ff220f5`, `1daf3a8` |
| KI-23 | Shell / settings | **Encoder and preset are pickers; some fields are still text.** The encoder comes from the pre-flight FFmpeg probe (NVENC H.264/HEVC/AV1 and libx264, in preference order); the preset list follows the chosen encoder (NVENC p1–p7, x264/x265 names) and falls back to text for an encoder with no known list. Hotkey targets, and the scene/channel/audio-device sources, are not resolved yet; path fields guess file vs folder, and Link `target`/`codec` are validated JSON. | Use the pickers; type only the values whose lists are not resolved yet; confirm with Pre-flight. | `ui-qt/preflightbridge.cpp`, `ui-qt/SettingsField.qml` |
| KI-24 | Shell / stats | **Per-source CPU/GPU cost is not exposed** by the stats ABI. Performance says so instead of estimating. | Use whole-engine stage costs and the 30 s graphs; per-source timings exist only in egui. | `07ea8b7`, `ui-qt/README.md` |
| KI-25 | Installer | **The signing pipeline works; the payload in `target\qt-package` is still unsigned.** `tools/ferrous-sign.ps1` creates the self-signed code-signing certificate (`CN=Ferrous Studio (Kelbo Live)`, thumbprint `C31DE4474382E08C6D19320ACEB36239913ADAFD`; PFX outside the repo at `D:\FerrousStudio-Pins\signing\`) and signs/verifies it; `tools/package-qt.ps1 -Sign` wires it into packaging. In the 2026-12-07 pass, temporary copies of `ferrous_qt.exe`, `ferrous_ffi.dll`, `ferrous_vcam.dll`, `ferrous-obs-host.exe` and the Setup signed and verified (`Valid` once the `.cer` was trusted). The current staged `ferrous_qt.exe` and `FerrousStudio-Qt-1.1.6-Setup.exe` verify **NotSigned** — `-Sign` has not been run end to end. SmartScreen warns on a clean machine either way: a self-signed certificate has no reputation. | Compare the SHA-256. A build may only be called signed after `pwsh -File tools/ferrous-sign.ps1 Verify` passes on those exact files; for this payload it does not. Trusting the published `.cer` shows the publisher name but does not remove SmartScreen. | `docs/SIGNING.md` (Evidence 2026-12-07), `tools/ferrous-sign.ps1`, `PRODUCT-DECISIONS.md` #1 |
| KI-26 | Shell / accessibility | **Desktop accessibility is verified; assistive tech and some display cases are not.** The 2026-12-05 pass added Windows text size 100–225 % (integer ramp, app font included), window default/floor clamped inside the work area (1366×768 at 150 % keeps the status bar on screen), keyboard scene/source reorder and Ctrl+L lock, a one-Tab-stop pad grid with arrow/Home/End roving, names/roles for the controls that read as bare glyphs, contrast ≥ 4.5:1 everywhere measured (chat ≥ 14.5:1 in all three themes) and gated per-second dock polls. `--verify` 416–437 passes; the full suite is 651 ticks, 0 failures. The dock-chrome build made every dock's title keys (Float/Close) named, Tab-focusable stops with a focus ring and Return/Space, retiring the `⋯` rail's "Panel menu" everywhere except FiltersPanel. Still unverified: **NVDA/Narrator**, **Windows high-contrast themes**, **4K at 100 %**, and **mixed-DPI with the native child windows** (Browser, VST3 editor). | Run the owner checklist in `docs/VALIDATION.md` on real hardware with NVDA; keep the app on one DPI scale while testing the native children. | `docs/archive/A11Y-GAPS.md`, `docs/VALIDATION.md`, `a11y/pass` |
| KI-27 | Sources | **Stable source identities are used when present; a legacy document can still retarget.** Display, window and camera configs carry `display_id`, `window_id` and `device_path`, and when present they are the only address: a miss is an error, never a fall-through. A document written before those IDs (or hand-edited without them) still resolves by monitor index, title substring or friendly name and can point at another device after a reorder or rename; the display paths also fall back to the primary display for an out-of-range index. | Re-pick a capture source after changing the display arrangement if its document predates the stable IDs; Pre-flight does not check capture sources. | `docs/archive/DESIGN-STABLE-SOURCE-IDS.md`, `crates/ferrous-core/src/scene.rs` |
| KI-28 | Sources | **Editing a source re-opens its capture device.** There is no capture update path, so any change to a display/window/camera source tears the device down and reopens it, which shows as a short black or frozen frame in the preview. | Prefer batching changes; expect one blink per edit. | `docs/archive/DESIGN-SOURCE-EDITOR.md` |
| KI-29 | Installer / virtual camera | **The virtual camera needs a machine-wide registration.** `ferrous_vcam.dll` now ships and setup registers it, but it is a Media Foundation camera *source* (an in-proc COM server registered in HKLM) because the Windows Frame Server service loads it; there is no per-user (HKCU) form. A per-user install raises one administrator prompt; if it is declined, or a silent per-user install skips it, the **VIRTUAL CAMERA** card starts and reports `failed` and no application sees the camera. Setup hides the task on Windows 10, because `MFCreateVirtualCamera` needs Windows 11 build 22000. There is one CLSID machine-wide: installing the preview over a classic install repoints it at the preview's DLL, and uninstalling the preview removes it (re-run the classic app's Tools → Install Virtual Camera to restore). The DLL is x64 only: 32-bit Media Foundation apps still see the camera (the 64-bit Frame Server loads it), but DirectShow-only apps never do, at any bitness. | Tick **Register the virtual camera** and approve the prompt, install with `/ALLUSERS`, or run `regsvr32 /s "<install folder>\ferrous_vcam.dll"` in an elevated Command Prompt. Use an MF-based consumer (Windows 11 Camera, Teams, browsers), not an old DirectShow-only app. | `installer/FerrousQt.iss`, `docs/QT-PACKAGING.md` |
| KI-30 | Plugins | **OBS plugin sources are authorable but unproven against a real host.** Add Source → *OBS Plugin Source* lists the types and the Source tab renders the plugin's own property tree, but OBS Studio 30-32 (its `libobs`) and `ferrous-obs-host.exe` beside the shell are still required, and this build was only exercised with fixtures: the live tree, a real button and a real restart are untested. An unsupported OBS version fails after **one** start (M1) and the banner's Retry starts the budget over. A `font` property cannot be edited and `other` kinds are read-only because the ABI exposes no editor for them. The native `plugin` kind stays disabled: `ferrous_plugin_sources_json` does not exist. | Install OBS 30-32 (or use the egui build); use Retry after fixing the install; keep the native plugin kind for later. | `PARITY-MATRIX` X-05/X-06, `KI-19`, `docs/archive/PLAN-OBS-PLUGIN-HOST.md`, `ui-qt/README.md` "OBS plugin sources" |
| KI-32 | Plugins | **An OBS setting edit stores only the changed key.** The form writes through `ferrous_source_update_json` with a one-key `settings` patch (the task's rule, and the reason a hidden property is never clobbered: the running source merges the patch). The *collection* keeps exactly what was sent, so after an app restart the plugin starts from the last patch plus its own defaults, not from the full settings object that was live. Everything the user edited since launch survives; values the plugin changed on its own do not. | Re-open the source's settings once after a restart if a plugin-owned value matters. The fix is an engine-side merge-back of the live settings into the stored config (crates/**, outside this UI task). | `crates/ferrous-capture/src/obs.rs` `update`, `ui-qt/ObsPropertyForm.qml` |
| KI-31 | Link | **Reset clears the quality window, not lifetimes; rows exist only while the source runs.** The Link panel's Reset calls `ferrous_link_quality_reset`; the window restarts but the receiver keeps running and its lifetime frames plus the sender's counters keep counting, so a reset receiver briefly reads "waiting for frames". A hidden or stopped receiver has no entry in the outputs snapshot, so its row disappears instead of keeping the last numbers. RTT and latency **are** now in the receiver state and the panel; the sender codec/fps are joined from the saved `settings.links` document, not the runtime snapshot. | Treat "No data" after Reset as expected until the next 1 Hz poll; use the sender's lifetime counters in Stats for totals. | `crates/ferrous-ffi/src/outputs.rs`, `crates/ferrous-link/src/quality.rs`, `ui-qt/LinkPanel.qml` |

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
| **Preview and schematic labels.** `preview: local gradient`, `preview: engine shared starting`, `preview: native child` and the vertical dock's `SCHEMATIC` are status labels. | They name the active path, not a rendering failure. The local gradient is a deliberate never-black fallback while the shared ring starts; the vertical dock's schematic appears only when its live ring is unavailable, and the notice carries the reason (including "the vertical canvas is off"). If it never leaves "starting", report it with the engine log. |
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
| **S4 — known limit** | A deliberate post-beta gap or a cosmetic difference. | Multiview output (**KI-01**), templates/doctor/automation (**KI-09**), self-signed installer still warns on SmartScreen (**KI-25**). | No. Keep the version stable. |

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
- a missing post-beta panel or a §1.2 item in [BETA-RELEASE.md](archive/BETA-RELEASE.md);
- a missing per-source cost;
- an older build's behaviour already listed as fixed here: ask for the retest on the current build
  first.
| KI-33 | Scenes | **Duplicating a scene can stall the verify suite after an injected compositor failure.** Verify case 457 passes standalone (copy inserted after the original, fresh ids, independent visibility, removal restores state), but in a full run that has already executed the device-loss block it makes no progress and the suite watchdog aborts. The app-level effect (a real driver reset, then Duplicate) is unproven; the action writes the collection through the same `setCollectionJson` path every other scene edit uses. Reproduce standalone with `--verify-from 457 --verify-to 458`. | Duplicate a scene after forcing a device loss; if the shell stalls, the blocking call is the collection apply on a CPU-fallback compositor. |
