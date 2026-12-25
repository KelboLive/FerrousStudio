# AUDIT - "work for nobody": timers, threads, producers and GPU resources with no consumer

**Scope:** the Qt shell (`ui-qt/`) and the engine crates it drives (`ferrous-engine`, `-capture`,
`-output`, `-link`, `-remote*`, `-audio`, `-render`, `-nvenc`, `-sysmon`, `-tiktok-ffi`).
**Mode:** read-only, code reading only. No `cargo`, no `cmake`, no `git`, no `ferrous_qt.exe`
(per the task). Only this file was written.
**Branch:** `ui/modern-shell`, tree as of 2026-12-05.
**Question:** any timer, thread, producer, poller or GPU resource that runs when nothing displays or
consumes it, and **what makes it stop**.

**Legend - verdict**
`fine` = runs only while something consumes it, or costs nothing measurable.
`waste` = runs with no consumer; CPU/IO/GPU/VRAM burned for nobody. Fix is local.
`leak` = resource held past its consumer's lifetime with no bound.
`risk` = bounded today, but the bound depends on a lease/exit path that can fail.

**Already fixed, not re-reported** (found during the same day, excluded from the ranking):
1. the shared preview ring was requested while the pane was off screen
   (`Main.qml:494-506`, `sharedpreviewcontroller.cpp:147-192`);
2. the 960x540 BGRA local gradient kept rendering at 60 Hz while the engine ring was the source
   (`sharedpreviewcontroller.cpp:418-432`);
3. the program-ring "unheld grace" latch (`docs/archive/wip/ring-gate/AUDIT.md`) - the gate is gone from
   `render_loop`; the request is now the only demand signal (`lib.rs:4396-4405`).

---

## 0. Verdict

**The two fixed bugs were instances of a shell-wide pattern, not one-offs.** The shell generally
gates on `panel.visible`, which KDDW reports correctly for a closed dock and a non-current tab - but
**not for a minimised window**. Exactly one QML binding in the tree adds
`root.visibility !== Window.Minimized` (`Main.qml:505`); four C++ visibility helpers do the same for
native children (`textureitem.cpp:815-817`, `previewcontroller.cpp:266-268`, `webviewhost.cpp:540-541`,
`vst3editorhost.cpp:548-549`). Everything else keeps polling, ticking and logging while the window is
minimised.

Three subsystems have **no visibility gate at all**: the mixer meters (30 Hz), the native-fallback
preview controller (62.5 Hz + a log line every second, while the fallback is *disabled*), and the
TikTok service (30 Hz + a 3-thread Tokio runtime, created on every launch for a dock that is closed
by default). The engine has one equivalent: a webcam or media source in the program scene keeps
capturing video when nothing composes, because `may_have_audio()` counts it as "may have audio".

Nothing in the `--verify` path survives into a normal launch (stores, logs and timers are all
mode-gated); what *does* survive is two pieces of measurement instrumentation that were never
gated - `[preview-stats]` once a second and `[shared-preview-stats]` four times a second.

---

## 1. Ranked table

Rank is cost x frequency x lifetime, times how many users hit it. `file:line` is the place that
starts/owns the thing.

| # | Item | file:line | runs when | stop condition | Verdict |
|---|---|---|---|---|---|
| 1 | **Mixer meter poll** (`ferrous_audio_snapshot`, per-row `dataChanged`) | `ui-qt/mixerbridge.cpp:16-19,32-44,331,391-412,487` | engine ready; **30 Hz** while the window is active, 10 Hz otherwise | engine not ready, app exit. **Dock closed, non-current tab, minimised: still runs** | **waste** |
| 2 | **Video capture kept alive by "may have audio"** (webcam, media file, game capture with audio) | `crates/ferrous-engine/src/lib.rs:833,911-917,4850,6558-6571` | whenever the item is visible in the program scene - even when `main_idle` and the vertical canvas is off | hiding/removing the item; the 10 s idle grace **does not apply** to these kinds | **waste / risk** |
| 3 | **TikTok service + 30 Hz poll at every launch** | `ui-qt/main.cpp:428`; `ui-qt/tiktokbridge.cpp:22,236`; `crates/ferrous-tiktok-ffi/src/handle.rs:199-226` | every launch, before any dock or setting asks for it | app exit (`shutdown()`), DLL missing | **waste** |
| 4 | **Preview stats timer + log, hidden or not** (`[shared-preview-stats]` x4/s) | `ui-qt/sharedpreviewcontroller.cpp:37-39,400-504` (log at `:493`) | from construction, every 250 ms | app exit | **waste** |
| 5 | **EBU R128 loudness analysis, always on** | `crates/ferrous-audio/src/lib.rs:989-1003`; default `crates/ferrous-audio/src/loudness.rs:271` | 100 Hz from engine start | engine shutdown. **No FFI exists to turn it off** (`ferrous-ffi/src/audio.rs` has read/reset only) | **waste** |
| 6 | **Native fallback (`PreviewController`) timers while disabled** + `[preview-stats]` 1/s | `ui-qt/previewcontroller.cpp:80-85,163-164,403-420` (log `:418`) | from `attach()` (startup), `m_enabled` false by default | app exit (`shutdown()` `:501-508`) only | **waste** |
| 7 | **VST3 editor + 300 ms param poll outlive the dock** | `ui-qt/vst3editorhost.cpp:111-113,332,351`; `ui-qt/vst3bridge.cpp:108,555`; `ui-qt/Vst3Panel.qml` (no visibility hook) | after the user loads a plugin / opens an editor; 16 ms geometry + 300 ms params | user closes the editor, unloads the plugin, or exits | **waste** |
| 8 | **Local gradient's own D3D11 device + textures, resident for the session** | `ui-qt/sharedpreviewcontroller.cpp:22`; `ui-qt/videoproducer.cpp:296-449,516-539` | from construction; paused, never stopped | only on `start()`/`setFormat()` (i.e. never in a normal run) | **waste** (VRAM + 66 wakeups/s) |
| 9 | **WebView2 geometry tracker while minimised** | `ui-qt/webviewhost.cpp:77,132-139,540-549` | dock item visible - which stays true when the window is minimised; the page is hidden, but the 16 ms timer keeps calling `updateGeometry()` (early-out) for the whole minimised period | dock closed/hidden, exit | **waste** (low) |
| 10 | **TextureItem 16 ms tick** | `ui-qt/textureitem.cpp:674-676,728,759,808-822,841` | always, once a producer is bound (always) | item destroyed | **waste** (low; it *is* the pause mechanism) |
| 11 | Stats 250 ms poll + engine sysmon | `ui-qt/statsbridge.cpp:484,805,1371-1400`; `Main.qml:521-525` | any of stats/performance/link dock items visible | all three hidden - **minimised does not count as hidden** | `fine` (one hole) |
| 12 | Controls `outputs_get_json` 4 Hz | `ui-qt/controlsbridge.cpp:320-325,561-568,589-594` | while the engine is ready | engine not ready | **waste** (low) |
| 13 | Engine event poll 50 Hz | `ui-qt/enginebridge.cpp:32,407-413,1864` | while the engine runs | shutdown | `fine` (one bounded call/tick) |
| 14 | Engine stats fold 1 Hz | `ui-qt/enginebridge.cpp:407-408,1151` | while the engine runs | shutdown | `fine` (feeds GPU-recovery) |
| 15 | Preview source probe 250 ms | `ui-qt/enginepreviewsource.cpp:39-41,311-314` | always; returns early when disabled | never | `fine` (early-out) |
| 16 | Audio: 3 cpal streams (desktop loopback, mic, monitor out) | `crates/ferrous-audio/src/lib.rs:626-682` | engine start | engine shutdown | `fine` (design; monitor stream stays open with nothing monitored, by comment) |
| 17 | Audio mix loop 100 Hz | `crates/ferrous-audio/src/lib.rs:706-717,772-820` | engine start | shutdown | `fine` (track 0 always mixed for master meters) |
| 18 | `RemoteBridge` 30 Hz pump, zero clients | `ui-qt/remotebridge.cpp:20,417-425` | only when the user enables remote control | server stop | `fine` / waste-low (opt-in; a wake callback already exists) |
| 19 | `TikTokBridge` 30 Hz event poll (only useful while LIVE) | `ui-qt/tiktokbridge.cpp:236` | handle exists - i.e. always (see #3) | `shutdown()` | `fine` per-tick; the *lifetime* is #3 |
| 20 | Link discovery listener | `crates/ferrous-link/src/receiver.rs:477` | only with a Link receiver | receiver stop | `fine` |
| 21 | Link sender beacon 1/s | `crates/ferrous-link/src/sender.rs:382-403` | per configured Link output | link removed | `fine` (it is the discovery contract) |
| 22 | Engine render loop 60 Hz | `crates/ferrous-engine/src/lib.rs:4026-4048,4406-4421` | always | engine shutdown | `fine` (skips compose when `main_idle`) |
| 23 | Plugin folder scan | `crates/ferrous-plugins/src/discovery.rs:104-128`; engine `:1856` | once, during engine start | scan finishes | `fine` (one-shot, bounded) |
| 24 | sysmon sampler | `crates/ferrous-sysmon/src/lib.rs:105-140` | only while a stats dock is shown | condvar park / engine shutdown | `fine` |
| 25 | Multiview engine renderer (one scene per 100 ms + readback) | `crates/ferrous-engine/src/lib.rs:5090-5123` | **never in Qt**: `set_multiview` is only called from `app/src/app.rs:968`, there is no FFI | - | `N/A` (dead path; Qt's multiview dock shows no engine thumbs) |
| 26 | Source projector / screenshot compose (30 Hz + full BGRA conversion) | `crates/ferrous-engine/src/lib.rs:5125-5193` | only while `source_watch` is set | watch cleared | `fine` |
| 27 | QML FPS timer, `running: true` | `ui-qt/Main.qml:1137-1156` | always, 1 Hz | never | `fine` (no repaint unless the value changes) |
| 28 | QML layout autosave | `ui-qt/Main.qml:1795-1808` (+ `layoutStructureKey`) | every 3 s while the window is visible - **including minimised** | `layoutReady` false, verify/bench | `waste` (low: builds and JSON-parses the dock report every 3 s) |
| 29 | QML sources/editor 1 Hz polls | `ui-qt/SourcesPanel.qml:388-393`, `ui-qt/SourceEditor.qml:283-288` | panel item visible | dock closed / non-current tab | `fine` (minimised hole only) |
| 30 | QML one-shot / debounce / seed timers (13 of 24) | `Main.qml:166,751,1159,1846,1857`; `PropertiesPanel.qml:168,176`; `ObsPropertyForm.qml:191`; `TikTokDock.qml:380`; `SoundboardPad.qml:270,277`; `SoundboardPanel.qml:647`; `SettingsDialog.qml:317` | user action / one evidence mode | one-shot, or the mode ends | `fine` |
| 31 | QML `Timer` blocks in `SoundboardPreview.qml` (3, incl. a 500 ms repeater) | `ui-qt/SoundboardPreview.qml:499,506,513` | **never** - the file is not in `FERROUS_QML_FILES` (`ui-qt/CMakeLists.txt:129-190`) | - | `fine` (dead file) |
| 32 | Infinite animations (3) | `FerrousEmptyState.qml:70-78`, `SetupDialog.qml:541-556`, `SoundboardPad.qml:221-239` | only while `busy`/`visible`/`active`; `FerrousEmptyState.busy` is never bound true | state clears; `Theme.reduceMotion` | `fine` |
| 33 | Bundled browser home page clock | `ui-qt/web/browser-home.html:159` (`setInterval(tick, 500)`) | while that page is the loaded document | navigation away / WebView2 hidden | `fine` |
| 34 | Retired shared-preview rings (keeper pins a whole wgpu device per generation) | `crates/ferrous-render/src/gpu.rs:2355,2375-2409,2666-2683` | after a compositor rebuild while a generation is still held | pruned on lease release (`in_use()`) - **a consumer that dies mid-lease pins it forever** | `risk` (already analysed in `docs/archive/wip/leak/ANALYSIS.md`) |
| 35 | Published ring frame on withdraw | `crates/ferrous-engine/src/lib.rs:2177` | - | cleared when the request is withdrawn | `fine` |
| 36 | NVENC input pools / bitstreams / fabric converters | `crates/ferrous-nvenc/src/encoder.rs:209-259,940-1000`; `fabric.rs:489-544` | only while an output encodes | output stop / session drop | `fine` (no process-wide pool; `static` is group ids only) |
| 37 | B3 damage tiles / B4 static atlas / `nv12_pool` | `crates/ferrous-render/src/gpu.rs:2646-2685`; drop path `crates/ferrous-engine/src/lib.rs:6695-6701` | while composing | source removed -> dropped off-thread; compositor drop frees the rest | `fine` |
| 38 | WebView2 environment + browser process tree | `ui-qt/webviewhost.cpp:188-201,809-820` | after the Browser dock is first opened | app exit (`shutdown()`); closing the dock only hides the page | `risk` (by design: fast reopen, ~100 MB + child processes) |
| 39 | VST3 plugin instance (DSP) | `ui-qt/vst3bridge.cpp:553-585` | after the user loads one | "Unload" or exit | `fine` |
| 40 | `--verify` / `--bench` evidence timers and stores | `Main.qml:1159,1890,8124,8166,8219`; `main.cpp:262-275,296-300,801-1000` | only in an evidence mode | the mode ends | `fine` (nothing survives; see §4) |

---

## 2. The five to fix, in order

**One line each:**
1. Gate the mixer meter/loudness polls on the Mixer dock being on screen (`mixerbridge.cpp`).
2. Create the TikTok service on first use, not at launch (`main.cpp:428`).
3. Start `PreviewController`'s 16 ms/1 s timers only when the fallback is enabled, and stop the
   per-second `[preview-stats]` log (`previewcontroller.cpp:163-164,418`).
4. Enable the engine's EBU R128 tap only while a loudness consumer is visible (`loudness.rs:271`).
5. Do not keep a webcam/media source capturing video when only its audio could be needed
   (`lib.rs:916`).

Detail:

1. **Give the mixer meters a visibility gate** (`mixerbridge.cpp`). Copy `StatsBridge` exactly:
   `setDockVisible(bool)` from `MixerPanel.visible && root.visibility !== Window.Minimized`, and add
   `!m_dockVisible` to the same guard that already stops the timers when the engine is not ready
   (`:402-419`). Keep the 10 Hz unfocused rate for a visible-but-inactive mixer.
2. **Do not construct the TikTok service until it is used** (`main.cpp:428`). Call `tiktok.start()`
   from `TikTokDock`'s first `visible` (or from `setEnabled(true)`), and `shutdown()` when the dock
   has been closed with no live room. Removes 3 threads, a keyring read, a session-file read and a
   30 Hz timer from every launch of a feature most users never open.
3. **`PreviewController::attach()` must not start its timers while `!m_enabled`** (`:163-164`), and
   `onStatsTick` must not log `[preview-stats]` unless the fallback is actually running (`:418`).
   Start the track/stats timers in `setEnabled(true)`, stop them in `setEnabled(false)`. Removes
   62.5 Hz of window projection work and 3,600 log lines an hour from the default path.
4. **Stop starting the engine's loudness tap by default** (`loudness.rs:271`, `lib.rs:989`). Gate it
   on a subscriber: the mixer's 4 Hz loudness poll already goes through `MixerBridge`, so add the
   tri-state `ferrous_audio_set_loudness_enabled` to `ferrous-ffi/src/audio.rs` and drive it from
   the same dock-visibility signal as #1. This is engine CPU that no setting can currently turn off.
5. **Split "may have audio" from "needs video"** in `shown_items_for` (`lib.rs:916`). A webcam or
   media source with no audio consumer should fall under the 10 s idle grace like everything else;
   keeping the *audio* side alive is enough. Today a minimised app with no output keeps the camera
   LED on and a media file decoding.

`.3` is a two-line fix; `.1` is the biggest steady-state win; `.5` is the one with a user-visible
symptom.

---

## 3. Per-class notes

### 3.1 Why 46 `Timer {` and not 24

`ui-qt` has **24** `Timer {` blocks in tracked QML. The other 22 that make 46 are copies in
`ui-qt/build/**` (the qmlcache mirror) - they are build output, not shipped source.
Of the 24: **3 are in `SoundboardPreview.qml`, which is not in the build**; 13 are one-shot or
user-action debounces (including the `--settings` seed); 4 are evidence-only (`running: verifyMode`
and friends); 2 are visibility-gated (`SourcesPanel`, `SourceEditor`); 1 is literally `running: true`
(the 1 Hz FPS counter, `Main.qml:1139`); 1 is the 3 s layout autosave. **No QML
timer polls or repaints on a fixed interval with no gate except the 1 Hz FPS counter, which is
free** (it only writes a property, and no property change means no repaint).

The gap is not in QML: it is in C++ and in the engine.

### 3.2 The minimised-window hole (affects #1, #9, #11, #28, #29)

KDDW reports a closed dock and a non-current tab as `visible: false` on the guest item - that part
is real and is what `Main.qml:501-504` documents. It does **not** report a minimised window: item
`visible` stays true, so every `running: panel.visible` keeps running. The only QML binding that
compensates is the shared-preview one (`Main.qml:505`), which is exactly the fix that closed the
GPU bug this morning. One helper - `root.interactive` = `visible && visibility !== Window.Minimized`
- would let `statsBridge`, `mixerBridge`, `layoutAutosave`, `SourcesPanel`, `SourceEditor` and both
16 ms trackers share it.

### 3.3 C++ timers: start/stop summary

| Timer | starts | stops |
|---|---|---|
| `MixerBridge` meter/state/loudness | engine ready (`:402-414`) | engine not ready (`:415-419`) |
| `StatsBridge` sample | a stats dock visible (`:1371-1381`) | all hidden |
| `EngineBridge` events 50 Hz / stats 1 Hz | engine start (`:1864,1151`) | shutdown |
| `ControlsBridge` 4 Hz outputs | engine ready (`:561-568`) | engine not ready |
| `SharedPreviewController` 250 ms | constructor (`:39`) | shutdown |
| `EnginePreviewSource` 250 ms | constructor (`:41`) | shutdown (early-out while disabled) |
| `PreviewController` 16 ms + 1 s | `attach()` (`:163-164`) | shutdown only |
| `TextureItem` 16 ms | producer bound (`:728,759`) | item destroyed |
| `WebViewHost` 16 ms | dock item visible (`:134`) | dock item hidden (`:139`) |
| `Vst3EditorHost` 16 ms | editor opened (`:332`) | editor closed (`:351`) |
| `Vst3Bridge` params 300 ms | plugin loaded (`:555`) | unload / exit |
| `TikTokBridge` poll 30 Hz | handle created (`:236`) | `shutdown()` |
| `RemoteBridge` 30 Hz | server started (`:417`) | server stopped (`:425`) |
| `AutotuneBridge` 30 Hz | run started (`:478`) | run ended (`:907`) |
| `PreflightBridge` 15 Hz (run + media gate) | check started (`:435,725`) | check finished (`:602,629,864,890`) |
| `MigrateBridge` collection 250 ms | import (`:1219`) | import done (`:1233`) |
| `ProfileStore` debounces | a change (`:430,460`) | one-shot / flush |
| `ConfigBridge` apply timeout | apply (`:917`) | result / timeout |

Rows 1, 5, 6 and 7 have a lifetime independent of any consumer. `TextureItem` (8) is
consumer-independent by design: it is the thing that pauses the local producer.

### 3.4 Engine threads at idle (minimised, no output, preview closed)

Still running: render loop (60 Hz, no compose), audio device thread (3 cpal streams), audio mixer
(100 Hz, track 0), loudness analysis (100 Hz), logging writer (parked), FFI worker (parked),
engine-events channel (bounded, drained by the shell), and - if the program scene has an audio-capable
item - that item's capture. Stopped: every other source (10 s grace, `:6572-6584`), Link discovery
(no receiver), remote accept (no server), sysmon (parked), NVENC (no output), VST3 scan (finished).

Spin/poll with a sleep, reviewed: `ferrous-link/src/gpu_ring.rs:298-321` spins 50 times then sleeps
100 us while waiting for a copy query - bounded by a 100 ms timeout, on a copy path only.
`ferrous-nvenc/src/session.rs` 1-5 ms sleeps are inside bounded waits. No unbounded spin loop found.

### 3.5 GPU resources: released or not

- **Released when the consumer goes:** shared ring on withdraw (`lib.rs:2177`), retired rings once
  the last lease drops (`gpu.rs:2403-2409`), NVENC pools and converters with the session, B3/B4 and
  the compositor with the source/compositor, `CachedSource` off-thread (`lib.rs:6695-6701`).
- **Held for the session:** the local producer's D3D11 device, shaders and two textures (#8);
  WebView2's surface and browser process tree after the dock is closed (#38); any VST3 editor left
  open when its dock is closed (#7); the mixer's monitor render stream.
- **Not allocated at all in Qt:** multiview renderer, projector targets (`set_multiview` has no
  FFI; `docs/wip/leak` already covers device-per-generation rings).

---

## 4. `--verify` and the packaged launch (question 5)

**Nothing evidence-only survives into a normal launch.** `verifyMode`/`benchMode`/`restoreMode`
gate every evidence timer in QML (`Main.qml:1159,1890,8124,8166,8219`) and every one-shot in
`main.cpp` (`801-1000`). Persistent state is redirected before any store is constructed:
`FERROUS_LOG_DIR` and `FERROUS_QT_PROFILE_DIR` to `<verifyDir>` (`main.cpp:262-275`),
`FERROUS_CONFIG_DIR` (`:497`), layout/pads/tiktok/vst3/stats/migrate files (`:299,348,407,422,464,551`),
WebView2 profile (`:394`). A `--verify` run cannot write the user's collection.

Two caveats, neither evidence-only:
- **Two loggers that look like instrumentation run in normal launches:**
  `[preview-stats]` every second (`previewcontroller.cpp:418`) and `[shared-preview-stats]` every
  250 ms (`sharedpreviewcontroller.cpp:493`). On a GUI-subsystem exe these go to
  `OutputDebugString`; with `QT_ASSUME_STDERR_HAS_CONSOLE=1` (what the verify harness sets) they go
  to a file. ~18,000 lines/hour of a feature that is off.
- `TikTokBridge` treats `restoreMode` (which includes `verifyMode`) as "ephemeral store", so an
  evidence run cannot touch the keyring - but a *normal* launch does read and create it (#3).

---

## 5. What this audit could not determine

No measurements were allowed, so every "waste" is a code-path judgement, not a before/after number.
The two worth measuring first are #1 (mixer: count `audio_snapshot` calls and QML binding evals with
the Mixer dock closed) and #5 (loudness: thread CPU with the Mixer closed versus the tap disabled),
because both are continuous, both are on by default, and neither has a setting that turns it off.
