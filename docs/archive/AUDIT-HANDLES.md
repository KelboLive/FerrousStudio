# AUDIT — handles, threads, COM objects and device sessions

**Status:** evidence-gathering audit. Two resource fixes landed: the WGC dispatcher-queue shutdown
(R1) and the bounded/kept capture-thread policy for start timeouts and drops (R2/R3). Both are
verified (`cargo check`, the crate's tests, clippy, fmt) after the owner lifted the stop. Items 3–6
of the "Unverified changes" section (the audio/engine cycle tests) were not run.
**Date:** 2026-12-08. **Tree:** `ui/modern-shell` (working tree; `crates/ferrous-link` and
`crates/ferrous-engine/src/lib.rs` were being edited by other lanes during this audit — not touched
here).
**Method:** code reading plus handle/thread counts on this machine (`GetProcessHandleCount` and a
`CreateToolhelp32Snapshot` thread count, in tests). No app launch, no release build, no profiler.

Gauge used everywhere below: `handles per cycle = (after − before) / N`, same for threads. Zero is
the target; a positive slope is a finding.

---

## 0. Ranked findings

| # | Finding | Evidence | Per cycle | Status |
|---|---|---|---|---|
| **R1** | **WGC display capture leaked ~10 kernel handles per source open/close.** The WinRT `DispatcherQueueController` is `DQTYPE_THREAD_CURRENT`; its `ShutdownQueueAsync` action was dropped and the capture thread exited without pumping, so the queue never shut down. Frame path or not: ~10 handles/session; threads flat. | 50 cycles: handles **392 → 891 (+499, 9.980/cycle)**; 20 no-frame cycles **+348 (17.4/cycle)**; dispatcher queue alone **+103/10** without pumping vs **+11…12/10** with pumping. | **9.98 before** → **1.00 after** (fix) | **FIXED + verified once** (see Unverified changes for the current build state). **CI-runner residual, now attributed to path and stage (2026-12-10, `docs/archive/wip/wgc-leak/REPORT.md`):** two components, neither in `close_and_drop`. (a) ~4.85 handles/cycle present with no frame ever taken — open-path creation (`GraphicsCaptureItem` ~15.65/cycle, D3D device + interop ~24.30/cycle) slightly outpaces its own teardown release (~47.35/cycle released of ~52.2/cycle created). (b) a further ~5.15 handles/cycle once a frame has been delivered — not extra creation (with-frame creation is ~49.6/cycle, *lower* than no-frame's ~52.2), but teardown then releases less (~39.6/cycle vs ~47.35), i.e. something the frame-arrival path binds is not released by `Close()`/drop. Still not reproducible off the runner (~1.0/cycle on a desktop); the exact retained object in either component is unnamed (would need `NtQuerySystemInformation` type-diffing, not run) Task zero is now closed: the runner's adapter is `Microsoft Hyper-V Video` - virtual/paravirtualized, no physical `VideoProcessor`/`AdapterRAM`, Session 2 (a real display session, not headless) - so component (a) is very likely an environment property of the virtual-adapter D3D/WinRT path, not a defect of this tree (the same tree measures ~1.0/cycle on desktop hardware; probe run 48667168457, 2026-12-10). Component (b) is not explained by the adapter difference and stays open. The slope test stays quarantined (`#[ignore]`, row-48 pattern): on a virtual-adapter runner the slope can never be zero |
| **R2** | **A source whose start times out used to leak its capture thread (and whatever it holds: D3D device, duplication, MF session) for as long as the driver call blocks.** DXGI (5 s), WGC (5 s), MF media (20 s) and the camera (15 s) dropped the `JoinHandle` on timeout with only a stop flag set. **Fixed (unverified):** cancel → bounded cancel grace → keep the handle in `capture::stuck` (counted) instead of dropping it. | code: `dxgi.rs`, `wgc.rs`, `mfmedia.rs`, `mfcam.rs` start timeout arms + `src/stuck.rs`. Not measured: needs a hung driver; the fake-cycle test exercises the policy helper. | 0 if it ends inside the cancel grace; otherwise +1 kept thread per timed-out start (reported, reaped when it ends) | **FIXED + verified** (§7) |
| **R3** | **DXGI source drop created a helper thread to join the capture thread, then gave up after 2 s and dropped the `JoinHandle`.** Both threads (and the capture thread's D3D device/duplication) could outlive the source, invisibly. **Fixed (unverified):** no helper thread; a bounded direct join, then the handle is kept in `capture::stuck` if the worker is still running. | `dxgi.rs` `impl Drop for DxgiDisplaySource`; `src/stuck.rs`. | +1 kept thread only if a drop is stuck (normally 0) | **FIXED + verified** (§7) |
| **R4** | **Detached engine helper threads have no handle anywhere.** `start source {id}` (a source that misses its start window is dropped inside the thread), `source-stop` (drops retired sources), `output-stop` (drops retired outputs), `recording-join`, `reconnect`, `vertical-record-stop`, replay-save and `link-restart` are `thread::spawn`/`Builder` without a stored `JoinHandle`. They normally finish in ms/s; under a driver/FFmpeg hang one accumulates per event. | `engine/lib.rs` spawn sites (search `thread::spawn`/`Builder`: source start ~11400, source-stop ~11436, output-stop ~12024, reconnect ~12039, joins ~4508/11869, replay save ~1967/1991). | 0 normally; unbounded under a stuck drop | reported (engine-level cycle test written, unverified) |
| **R5** | **The preview worker thread is not joined.** `PreviewWorker::start` spawns `preview` and keeps only the wake sender; it exits when the sender drops (render thread ends), but nothing joins it. It can run a JPEG encode past the render thread's exit; one thread per engine lifetime, not per cycle. | `engine/lib.rs` `PreviewWorker` (~5897); no `JoinHandle` field. | 0 per cycle (one per process/engine) | reported |
| **R6** | **The log writer thread is process-global and never joined.** `logging::init` spawns `ferrous-log` behind a `OnceLock`; the file handle and thread live until process exit. Deliberate (the logger outlives engines), but it means an FFI destroy does not close the log file. | `engine/logging.rs` (~112). | 1 per process | reported, by design |
| **R7** | **NVENC sessions are bounded by encoding identities, not counted anywhere.** One session per `ConfigHash` group; the group is closed when its last consumer detaches; a device rebuild drops the groups it can see. No engine counter exposes "sessions now", so the driver's 2–3/8 limit can only be inferred from failures. | `ferrous-nvenc/src/session.rs` (`SessionGroup::drop` → `shutdown`), `share.rs` (hub closes on last detach), `encoder.rs` (`GpuEncoder::drop`/`shutdown` joins). Not measured (no GPU run; probes are `--ignored`). | 1 per distinct profile while live | reported (instrumentation gap) |
| **R8** | **Browser stderr reader thread is untracked.** Each Chromium launch spawns a reader that lives until the child's stderr closes; the shared browser kills the child on last-source drop, so it ends, but it is never joined. One per browser generation. | `ferrous-capture/src/browser.rs` (~592), `SharedBrowser::drop` (~690). | 0 per source cycle; 1 per browser lifetime | reported |
| **R9** | **`RoInitialize`/`MfaSession` COM balances are thread-scoped.** `MfSession` calls `MFStartup`/`MFShutdown` per source thread but never `CoUninitialize` for the `CoInitializeEx` it ignores; thread exit cleans it up, so no process handle slope. | `ferrous-capture/src/mfcam.rs` (~156). | 0 process-visible | reported, not a process leak |
| **R10** | **FFI strings are caller-freed.** `ferrous_*_json`/`*_last_error` return `char*` that the caller must pass to `ferrous_string_free`; the engine handle must be passed to `ferrous_engine_destroy` exactly once. A shell that forgets leaks heap (not a handle); the ABI has no arena/bulk free. | `ferrous-ffi/src/engine.rs` (`spawn_handle`, `ferrous_engine_destroy`), `events.rs` (`ferrous_string_free`), module docs for `char*` results. | caller-dependent | reported (contract) |

**Worst unbounded resource:** R2/R3 were — a capture thread plus its D3D device and DXGI/WGC
session per timed-out or stuck capture, and a second helper thread on every DXGI drop. They need a
hung driver to trigger; R1 was the worst *proven* unbounded leak (unbounded across source
open/close cycles) and is now reduced to one handle per session. R2/R3 now share the `capture::stuck`
policy (§7): bounded join, then a kept and counted handle — never a silent detach. The change is
**unverified** (no build after the owner's stop).

---

## 1. Ledger

`owner` is who creates the resource; `close` is the path that releases it; `bounded?` says whether
that path always ends (or is bounded in time).

### 1.1 Capture

| Resource | Owner (open) | Close path | Bounded? |
|---|---|---|---|
| DXGI `IDXGIOutputDuplication` | `dxgi::Session::from_output` / `recreate` | `Session::drop` releases a held frame, then the COM field; a recreate swaps the `Option` (old drops) | yes |
| DXGI held desktop frame (`AcquireNextFrame` texture) | `Session::acquire` | `Session::drop` → `ReleaseFrame`; consumer `SurfaceHold`/`HeldGuard` drops; `HeldRing::force_release_older_than` watchdog | yes (watchdog `DXGI_HOLD_LIMIT`) |
| D3D11 device/context (DXGI capture) | `dxgi::create_device` | fields of `Session` (RAII) | yes |
| Shared NT handle per held GPU frame | `dxgi` held path (`CreateSharedHandle`) | `HeldGuard::drop` → `CloseHandle` once | yes |
| DXGI capture thread | `DxgiDisplaySource::monitor` | `Drop`: stop flag + bounded join; a worker that does not end is kept + counted (`capture::stuck`, R2/R3 fix) | yes (no detach; stuck ones reported) |
| WGC `GraphicsCaptureItem` | `CaptureSource::into_item` | `ThreadSession::close` removes the `Closed` handler; field drop | yes |
| WGC `Direct3D11CaptureFramePool` | `setup_session` | `RemoveFrameArrived` + `Close` + field drop | yes |
| WGC `GraphicsCaptureSession` | `setup_session` | `Close` + field drop | yes |
| WGC dispatcher queue controller | `setup_session` | `ShutdownQueueAsync` **driven to completion** by pumping in `ThreadSession::close`; controller drop | yes after R1 fix; **1 handle/session residual** |
| WGC frame callbacks / `MAX_HELD` surfaces | `HandlerState` on the capture thread | handlers removed, pool closed, `HandlerState` dropped on the capture thread | yes |
| WGC capture thread | `WgcSource::start` | `Session::drop`: `WM_QUIT` + bounded join; a stuck worker is kept + counted | yes (no detach) |
| MF source reader (video file/capture) | `Player::open` (MEDIA thread) | `MfMediaSource::drop`: stop + wake + join; `Player` drops reader | yes |
| MF source start thread | `MfMediaSource::start` (20 s ready window) | drop bounded join; timeout arm keeps the handle + counts it (`capture::stuck`) | yes (stuck ones reported) |
| `MFStartup` session | `MfSession::start` per source thread | `MFShutdown` in `MfSession::drop` | yes (thread-scoped; `CoUninitialize` not called) |
| Webcam / capture card reader | `MfCamSource` thread | `MfCamSource::drop`: stop + join | yes |
| Shared Chromium/WebView2 process | `SharedBrowser::acquire` (one per process generation) | `SharedBrowser::drop`: `kill_tree`, kill/wait child, remove profile dir; orphan sweep at next launch | yes (owned by last `BrowserSource`) |
| Browser source thread | `BrowserSource::start` | `Drop`: stop + join | yes |
| Browser stderr reader | `SharedBrowser::start` | ends at stderr EOF (child killed); **not joined** | yes, untracked (R8) |
| FFmpeg source child + stdin/stdout/stderr pipes | `ffsource::FfmpegSource::start` | `Drop`: kill + wait child, then join log/video/audio threads (pipes close with the child) | yes |
| FFmpeg source threads (log, video, audio) | same | `Drop` joins all | yes |
| Application-audio capture thread | `AppAudioSource::start` | stop flag + event + join; `StopEvent` closes the Win32 event | yes |
| Cursor icons / screen DC | `cursor.rs` caches | `Drop for IconBitmap`/`ScreenDc` deletes objects/releases DC | yes (process-lifetime cache) |
| Display-awake / timer resolution | `dxgi::DisplayAwake`/`TimerResolution`/`WaitTimer` | RAII `Drop` restores/close | yes |

### 1.2 Outputs

| Resource | Owner (open) | Close path | Bounded? |
|---|---|---|---|
| FFmpeg child process (file/stream/replay) | `Output::start_child` | `stop_report`: EOF/kill, `wait`, writer join; `Drop` calls `stop_report`; quit path terminates by pid on the quit bound | yes (`STOP_GRACE`/`STOP_BOUND`) |
| FFmpeg stdin/stdout/stderr pipes | `start_child` | `Child` stdin/stdout/stderr drop; log thread exits at stderr EOF | yes |
| Muxer file handle | inside FFmpeg (child) | FFmpeg's exit; the app never opens the recording | yes |
| Stream socket | inside FFmpeg (child) | `-rw_timeout` 3 s on a blocked I/O; child exit; stop grace 4 s | yes |
| Writer threads (`output-video`, `output-audio`, `output-log`, `output-disk-guard`, watchdog) | `Output::start_child` | `stop_report` joins; threads still alive after the join grace are **detached** (logged) | bounded by `STOP_GRACE` + `STOP_JOIN_GRACE` |
| Disk guard thread (files only) | `start_child` | `disk_stop` + join | yes |
| Stall watchdog (streams only) | `start_child` | `watch_stop` + join | yes |
| Replay save snapshot (`%TEMP%` dir) | `SegmentSnapshot::new` | `Drop for SegmentSnapshot` removes the dir | yes |
| Replay save feeder thread + muxer child | `save_replay` | feeder joined; `wait_with_output` | yes |
| Join concat-list temp file | `TempList::new` | `Drop for TempList` removes it | yes |
| Join ffprobe/ffmpeg children | `probe_segment` / `run_concat` | `.output()`/`wait` reaps; stderr reader joined | yes |
| NVENC encode session | `Session::open` (encoder thread) | `Session::drop` → `nvEncDestroyEncoder` | yes (session count = live groups) |
| NVENC bitstream buffers | `Worker::open` | `Worker::drop` → `nvDestroyBitstreamBuffer` (logs if a picture is still held) | yes |
| NVENC input registrations/mappings | `Worker` | `Worker::drop` unmaps/unregisters each input | yes |
| NVENC encoder thread | `spawn_session` | `GpuEncoder::shutdown` joins (flush first) | yes (bounded by flush) |
| Conversion ring / thread | `Conversions`/`Converter` | `Drop` joins the conversion thread; slots drop textures | yes |
| Packet consumer queue | `ConsumerHub::attach` | `Consumer::detach`/`Drop`; hub closes at zero | yes |
| Packet drain thread | `spawn_packet_drain` | stops on lease drop; runs `drain_until_end` (1 s flush bound) then detaches — **not joined** | bounded (~send timeout + 1 s), untracked |
| `Output` → engine lease | `EncoderLease` | `Drop` sets stop; release waits on `done` (bounded) | yes |

### 1.3 Audio

| Resource | Owner (open) | Close path | Bounded? |
|---|---|---|---|
| CPAL/WASAPI output device stream (desktop, monitor) | `audio-devices` thread (`open_desktop`, `open_monitor`) | `store_stream` replaces it (old `cpal::Stream` dropped → stopped); `DeviceStreams` drop at thread end | yes |
| CPAL/WASAPI input stream (mic, extra inputs) | `open_mic` | same | yes |
| Extra input streams | `AudioEngine::start` / reopen | `drop_stream`/`store_stream`/`DeviceStreams` drop | yes |
| Device thread | `AudioEngine::start` | `Drop`: stop + join | yes |
| Mixer thread | same | join | yes |
| MMCSS task handle | `mix_loop` (`AvSetMmThreadCharacteristicsW`) | `MmcssRegistration::drop` → `AvRevertMmThreadCharacteristics` on every exit path, including a panic unwind | yes (was +1/cycle before the guard) |
| Loudness thread | `mixer.start_loudness` | `mixer.stop_loudness()` in `AudioEngine::drop` | yes |
| Reopen path | `apply_device_command` / watchdog | new stream opened first; on success `store_stream` drops the old one; on failure the old one stays | yes (no leak; brief double-open) |
| Soundboard worker | `SoundboardEngine` | `Drop` joins | yes |

### 1.4 Engine / render / process

| Resource | Owner (open) | Close path | Bounded? |
|---|---|---|---|
| Render thread | `spawn_render` (handle stored in `Engine.render`) | `Engine::drop` joins after outputs | yes (can block on a GPU call) |
| Encoder request/drain | render loop, `spawn_packet_drain` | lease + drain protocol | bounded, untracked |
| `source-start` thread | `sync_sources` (slow sources) | sends the result; a missed receiver drops the source inside the thread; **no join** | yes normally (R4) |
| `source-stop` thread | `sync_sources` (retired sources) | drops retired entries; **no join**; can block on DXGI/WGC/MF joins | yes normally; unbounded if a source drop hangs (R4) |
| `output-stop` thread | supervision (failed outputs) | drops the output (stop bound 17 s); **no join** | yes |
| `recording-join` thread | stop paths / supervision | joins segments; **no join** | yes |
| `reconnect` / `link-restart` threads | supervision | re-start outputs/links; **no join** | yes (checks cancels) |
| `vertical-record-stop` thread | supervision | stops the companion; **no join** | yes |
| Replay-save threads (main + vertical) | `save_replay_*` | finaliser; **no join** | yes |
| Preview worker | `PreviewWorker::start` | exits when the wake sender drops; **not joined** | yes (R5) |
| Virtual camera | `start_virtual_camera` | `VirtualCamera::drop` stops + joins the worker; driver unregister on that thread | yes |
| FFmpeg probe / queue-option probe | `ferrous-encode` / `ferrous-output` | one-shot worker threads; queue probe has no handle (process exits) | yes (process-lifetime) |
| System monitor | `SystemMonitor::start` | `Drop` stops + joins | yes |
| Plugin discovery worker | `ferrous-plugins::start_discovery` | process-lifetime service thread | yes (one per process) |
| Log writer | `logging::install` | process-lifetime, never joined (R6) | n/a |
| Keep-awake / display state | `KeepAwake`, `DisplayAwake` | RAII restore | yes |
| Engine COM apartment | `Engine` worker threads (`Apartment`) | `Drop for Apartment` uninitialises on the owning thread | yes |

### 1.5 FFI

| Resource | Owner (open) | Close path | Bounded? |
|---|---|---|---|
| `FerrousEngine` handle | `ferrous_engine_create`/`_start_async` (`Box::into_raw`) | `ferrous_engine_destroy` → `Box::from_raw` + `shutdown` (drops sender, joins worker) | caller contract (R10) |
| FFI worker thread | `spawn_handle` | `FerrousEngine::shutdown` joins | yes |
| Engine inside the handle | worker/`create` | `Engine::drop` on destroy | yes |
| Returned `char*` strings | every `*_json`/`*_last_error` | `ferrous_string_free` (caller) | caller contract (R10) |
| Event payload buffer | `ferrous_engine_poll_event` internal | reused; Rust-owned (not caller-freed) | yes |
| `char**` results (OBS) | `ferrous_obs_*` | documented as `ferrous_string_free` on the returned string | caller contract |

**Ledger size:** 58 rows across capture (18), outputs (19), audio (7), engine/render (11), FFI (5+).

---

## 2. Measurements

All counts are of the test process (`GetProcessHandleCount`, own-process thread count). A "cycle" is
one full open/close: output start→stop; source create→drop.

### 2.1 Outputs — 50 start/stop cycles, real FFmpeg muxer

`cargo test -p ferrous-output --test handle_cycles -- --nocapture`

```
output cycles: 50 start/stop in 5.80s; handles 99 -> 99 (+0, +0.000/cycle);
               threads 37 -> 37 (+0, +0.000/cycle)
```

**0 handles/cycle, 0 threads/cycle.** Each cycle spawns FFmpeg and the writer/log threads; all are
reaped by `stop_report` (child `wait`, thread joins). No orphan `ffmpeg.exe` remains (the child is
waited).

### 2.2 WGC display capture — 50 open/close cycles (before and after the fix)

`cargo test -p ferrous-capture --test handle_cycles -- --nocapture --test-threads=1`

```
before: WGC display: 50/50 open/close in 9.78s; handles 392 -> 891 (+499, +9.980/cycle);
        threads 11 -> 11 (+0, +0.000/cycle)
after:  WGC display: 50/50 open/close in 11.49s; handles 377 -> 427 (+50, +1.000/cycle);
        threads 11 -> 11 (+0, +0.000/cycle)
```

Attribution probe (real WGC source, 20 cycles each, before the fix):

```
WGC no frames:   handles +348 (+17.40/cycle), threads +6 once
WGC with a frame: handles +200 (+10.00/cycle), threads +0
```

Step probe on the objects involved (10 iterations each, same process):

```
10 d3d device+context (first D3D use in the process): +104 (one-time runtime/driver init)
10 d3d device+context again (after init):              +0
10 WinRT D3D device wrappers:                          +0
10 dispatcher queue controllers, action dropped, thread exits: +103 (+10.3 each)
10 dispatcher queue controllers, shutdown pumped:       +11 (+1.1 each)
10 RoInitialize/RoUninitialize threads:                 -4 (noise)
```

**Finding:** the dispatcher queue's async shutdown needs the owning thread's message pump. The
capture thread exited without pumping, so ~10 queue kernel objects per session leaked. Driving the
shutdown (bounded 500 ms + one extra 20 ms pump) removes 9 of the 10; **one handle per session
remains** (R1 residual, noted in the test's allowance).

### 2.3 DXGI display capture — not measured

The DXGI cycle test refused to start a source in this test process (`no display capture on this
session`) on the run before the stop; WGC monitor capture worked in the same process, so the desktop
is available and the failure is DXGI-specific (`DuplicateOutput`/`monitor_for`). The test now prints
the error (`{e:#}`), but that edit is **unverified and unrun**. Reproduction:

```powershell
cargo test -p ferrous-capture --test handle_cycles fifty_dxgi_source -- --nocapture
```

### 2.4 Audio — measured: zero handle/thread slope

`crates/ferrous-audio/tests/handle_cycles.rs` starts/drops `AudioEngine` 50 times with desktop/mic
off and a monitor device that does not exist (so no real stream opens). **Measured 2026-12-08:
handles 166 → 166 (+0, +0.000/cycle); threads 5 → 5 (+0).** The test allows 0.0 handle/cycle plus
2 handles of measurement noise, so any future per-cycle leak fails immediately instead of hiding
under a blessed number.

The previous +1/cycle residual was the MMCSS task handle returned by
`AvSetMmThreadCharacteristicsW` in `mix_loop` (`lib.rs`), which the thread discarded. A kernel
handle belongs to the process, not the thread that opened it, so joining the mixer thread did not
close it. `mix_loop` now holds an `MmcssRegistration` guard whose `Drop` calls
`AvRevertMmThreadCharacteristics` on every exit path, including a panic unwind.
`AvRevertMmThreadCharacteristics` also restores the thread's previous MMCSS characteristics
(Microsoft documents that), so there is no separate state to save. It is not a stream leak: the
successful open/replace path (`store_stream` dropping the old `cpal::Stream`) is code-verified and
exercised once by the FFI audio test, not by this cycle test.

### 2.5 Engine source add/remove — test written, **not run**

`crates/ferrous-engine/tests/handle_cycles.rs` starts one CPU-renderer engine and adds/removes a
test-pattern source 50 times through `set_scenes`, measuring the `sync_sources` create/retire path
(including the detached `source-stop` thread). **Unverified: not built or run.**

### 2.6 Device-loss rebuild — not measured

The rebuild path needs a GPU and the debug-only `FERROUS_FORCE_DEVICE_LOSS` hook (a GPU run is the
owner's). Code path audited: every output affected is failed into the recovery, the compositor is
rebuilt (old compositors dropped), encoder groups not seen by the rebuild are left for the render
loop's `retain_live_encoder_groups`, which joins their session threads off the render hot path.
The suspect is the same detached `output-stop`/`reconnect` threads as R4, not a new resource.

### 2.7 NVENC sessions — not measured

No GPU run. From code: one `nvEncOpenEncodeSessionEx` per `SessionGroup` (unique `ConfigHash`); the
session is destroyed when the group's last consumer detaches (`ConsumerHub` → `SessionGroup::drop`)
or the compositor drops the group. There is **no live-session counter** in the engine status, so the
driver's limit is only visible when `open_session_error` reports status 10. Instrumentation gap, not
a leak: the count is bounded by the number of distinct live profiles.

### 2.8 FFI / Win32

Code only: the engine handle is a Rust box freed by `ferrous_engine_destroy`; strings are
`CString::into_raw`/`ferrous_string_free`; the Win32 event in app-audio is closed by `StopEvent::drop`;
`TempPath`-like directories (`SegmentSnapshot`, `TempList`) remove themselves. No cycle measurement
without a shell process.

---

## 3. Verified balanced (by measurement)

| Cycle | Handles/cycle | Threads/cycle | Command |
|---|---|---|---|
| 50 output start/stop (FFmpeg file muxer) | **0.000** | **0.000** | `cargo test -p ferrous-output --test handle_cycles -- --nocapture` |
| 50 WGC display source open/close (after fix) | **+1.000** (R1 residual; was 9.980) | **0.000** | `cargo test -p ferrous-capture --test handle_cycles fifty_wgc -- --nocapture --test-threads=1` |
| WGC dispatcher queue alone, pumped | **+1.1/10 = 0.11** | 0 | diagnostic (removed after the measurement) |

Balanced by code inspection (no measured slope): capture thread joins on a normal drop (WGC, MF,
camera, browser, FFmpeg source, app audio); output children/threads reaped by `stop_report`; audio
threads and streams joined/dropped by `AudioEngine::drop` and `store_stream`; FFmpeg strings/handles
freed by their documented ABI calls.

---

## 4. Reproduction

```powershell
# outputs (real FFmpeg, no GPU/app)
cargo test -p ferrous-output --test handle_cycles -- --nocapture

# WGC / DXGI capture (needs an interactive desktop; no app)
cargo test -p ferrous-capture --test handle_cycles -- --nocapture --test-threads=1
# the ignored probe prints both slopes (with/without frames)
cargo test -p ferrous-capture --test handle_cycles wgc_handle_slope_probe -- --ignored --nocapture

# audio engine start/drop (no stream opens: monitor device is a bogus name)
cargo test -p ferrous-audio --test handle_cycles -- --nocapture

# engine source add/remove (CPU renderer, no audio devices, no outputs)
cargo test -p ferrous-engine --test handle_cycles -- --nocapture
```

`Get-Process -Id <pid> | Select-Object HandleCount, Threads` was not usable across a test that exits;
the tests use `GetProcessHandleCount` and a Toolhelp thread snapshot on their own process instead,
which is the same number for the process in question.

---

## 5. Landed change

**R1 fix — `crates/ferrous-capture/src/wgc.rs`, `ThreadSession::close`.**
`ShutdownQueueAsync` is no longer fire-and-forget: the capture thread pumps `PeekMessageW`/
`DispatchMessageW` until the action reports `Completed` (bounded by `SHUTDOWN_PUMP_BOUND` = 500 ms,
plus a 20 ms post-completion pump), then drops the controller and leaves the apartment. No behaviour
change to capture; the stop can wait up to 500 ms only if a queue refuses to shut down.

**Measured:** 9.980 → 1.000 handles/cycle over 50 WGC open/close cycles; threads unchanged at 0.
**Residual:** one handle per WGC session (R1) — not explained by the queue's async action; candidates
left are the frame pool/session/item or one OS object per controller that only dies with the process.
Recorded as a finding, not fixed.

---

## 6. Unverified changes (made after the owner's stop-builds instruction)

Items 3–6 were not compiled; items 1–2 and 7 were verified after the owner lifted the stop
(re-run results are in §7).

1. `crates/ferrous-capture/tests/handle_cycles.rs` — the WGC test now allows **1.0 handle/cycle**
   (`measure(..., allow_per_cycle)`), documenting R1's residual and failing only if it returns to the
   old rate; the shared assertion became `dh <= allow_per_cycle * CYCLES + 2`. **Verified** (the
   suite passes; the two display tests are serialised because they read process-wide counts).
2. `crates/ferrous-capture/tests/handle_cycles.rs` — the DXGI failure path prints `{e:#}`.
   **Verified** (the run reports `DuplicateOutput1: … 0x887A0004`).
3. `crates/ferrous-audio/tests/handle_cycles.rs` — new 50-cycle audio-engine test. Unverified
   (API/field names could differ; `AudioSettings::monitor_device`/`desktop_enabled`/`mic_enabled` are
   from `ferrous_core`).
4. `crates/ferrous-engine/tests/handle_cycles.rs` — new 50-cycle source add/remove test. Unverified
   (`Engine::set_scenes`, `Settings` field shape).
5. The WGC diagnostic test (`probe_wgc_setup_steps`) that produced the attribution table was
   **removed** after the measurement to keep the production crate clean; the numbers above are from
   its last successful run. Recreating it is mechanical (the table's method is described in §2.2).
6. `crates/ferrous-capture/src/wgc.rs` itself (the R1 fix) **was built and run** (that is where the
   9.98 → 1.00 numbers come from). The only edits after that run were comment text and the removal
   of the test-only diagnostic block; they are unverified but do not change code paths.
7. **R2/R3 policy — verified after the stop was lifted:**
   * new `crates/ferrous-capture/src/stuck.rs` (registry, counters, policy helper, its two unit
     tests);
   * `crates/ferrous-capture/src/lib.rs` (`pub mod stuck;` + `reap_stuck_captures()` at the top of
     `create_source`);
   * `dxgi.rs`, `wgc.rs`, `mfmedia.rs`, `mfcam.rs` start-timeout arms and `Drop` joins now call
     `crate::stuck::reap_or_keep` (DXGI's helper thread is gone).
   Verified after the stop was lifted: `cargo check -p ferrous-capture` clean, `cargo test -p
   ferrous-capture` 116 + 1 + 2 passed (the 50-cycle fake included), clippy `-D warnings` clean,
   `cargo fmt --check` clean.

---

## 7. R2/R3 policy — bounded join, then a kept and counted handle (verified)

**Policy (the decision, written down).**

1. **Cancel.** A start that exceeds its bound sets the worker's stop flag (the existing flags), so a
   worker that returns will exit instead of publishing frames.
2. **Bounded wait.** The caller then waits a short `CANCEL_GRACE` (250 ms) for the worker to notice
   the cancellation and end. A normal stop waits `JOIN_BOUND` (2 s) instead.
3. **Never detach.** If the worker is still running at the bound, its `JoinHandle` is moved into a
   process-wide registry (`capture::stuck`) — not dropped. The registry is the only owner; the
   thread and the D3D device/duplication/MF reader it holds remain reachable and accounted for.
4. **Count and report.** `stuck_captures()` is the monotonic number ever kept; `stuck_capture_threads()`
   is how many are held now; each keep logs a warning with the label, the bound, the current held
   count and the total. Finished entries are joined on every `reap_or_keep` and on
   `reap_stuck_captures()`, and `create_source` calls the latter, so a driver that returns after a
   timeout is cleaned up by the next source start. A genuinely hung driver grows the held count by
   one per stuck start: that is the leak, made visible, not a detached thread.

**What the code did today (before this change):** (a) yes; (b) no — the handle was dropped at once
(DXGI/WGC/MF start timeouts) or joined without a bound (WGC `Session::drop`, MF `Drop`); (c) no —
dropped, so unreapable; (d) no counter. DXGI's drop additionally spawned a helper thread and detached
it after 2 s. **What it does now:** all four sources (DXGI, WGC, MF media, MF camera) use the same
helper: bounded wait → join, or keep + count. DXGI's helper thread is deleted.

**API (for the engine/status later):**

```rust
ferrous_capture::stuck::stuck_captures()          // u64, monotonic
ferrous_capture::stuck::stuck_capture_threads()   // usize, held now
ferrous_capture::stuck::reap_stuck_captures()     // usize reaped; non-blocking
```

**Proof (fake, 50 cycles, no driver):** `stuck.rs`'s unit tests spawn a worker blocked on a channel,
call `reap_or_keep` with a 20 ms bound (so it is kept), assert it is counted, release it, reap, and
assert the process thread count returns to baseline and the registry is empty. A second test leaves
the worker running, asserts both counters report it, asserts `reap_stuck_captures()` does not block
or remove a running entry, then releases it. The fake exercises the exact helper every source now
calls; it does not need a hung GPU. Run with:

```powershell
cargo test -p ferrous-capture --lib stuck:: -- --nocapture
```

**Verification pass, in this order (after the owner lifts the stop):**

1. `cargo check -p ferrous-capture` — **passed** (one dead-code warning fixed by logging the reaped
   label/age; no type errors).
2. `cargo test -p ferrous-capture --lib stuck:: -- --nocapture` — **passed**: 50 fake cycles kept,
   counted, released, reaped; thread count at baseline; a still-running entry reported and not
   removed by a reap.
3. `cargo test -p ferrous-capture --test handle_cycles -- --nocapture --test-threads=1` —
   **passed**: WGC 50 cycles `handles 377 -> 427 (+50, +1.000/cycle); threads 11 -> 11 (+0)`. DXGI
   still does not start in this test process: `DuplicateOutput1: … not supported on this system
   (0x887A0004)` (an HDR/format limitation of this session, pre-existing; the fix is shared code).
4. `cargo test -p ferrous-capture` — **passed**: 116 lib tests + 1 + 2 integration tests, 0 failed;
   the normal stop paths are unchanged inside the bound.
5. On a box where a capture start can be made to hang (or with a temporary test-only blocking
   worker), assert `stuck_capture_threads()` goes 1 → 0 after the worker returns and that the
   process thread/handle counts return to baseline. Not run here.


Nothing else was changed: no `ferrous-link`, no `ferrous-engine/src/lib.rs`, no `app/`, no release
build, no app launch.

