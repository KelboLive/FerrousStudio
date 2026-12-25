# Run handoff — X3D, Link GPU, UI shell

Saved 2026-12-02 for testing at the PC. Branch `ui/modern-shell`, base commit `6f74f36`
(`release: v1.1.5`). The main checkpoint is `e42aca6`; a follow-up checkpoint adds the dependency
dedupe, GPU diagnostics guide and dock tests. The tree is now version **1.1.6** and a local release
candidate has been built; it is not tagged or pushed.

Local artifacts:

- `release/FerrousStudio-1.1.6-Setup.exe`
- `release/FerrousStudio-1.1.6-portable-win64.zip`
- `release/SHA256SUMS`

## What is implemented

### 1. Ferrous Link GPU cost
- Hardware (H.264/HEVC zero-copy) Links **hold the last picture** on unchanged frames instead of
  re-encoding it every tick. The encoder gets a real keyframe when a receiver connects and about
  once a second while the canvas is still; the receiver's 3 s stall watchdog stays satisfied.
- Recordings/streams keep constant-rate repeats; only Links hold.
- Catch-up is capped at 8 frames, so a paused/held output cannot burst a backlog of repeats.
- The Link push gate is tick-based with no wall-clock skip, so a slow tick cannot leave a 33 ms gap
  between sends.
- Encoder log now includes `held`:
  `GPU encoder: 2560x1440: … frames encoded, … repeated, … held, … skipped, … KB out`.
- Link JPEG/Lossless workers are sized to the frequency CCD and run below normal priority.

### 2. Theme migration and uninstall cleanup
- Old glass themes (Thunderhead, Vapor, Synthwave, Aurora, Nebula, Sakura, Rainfall, Neon Noir) now
  migrate to **Studio Glass**, not Graphite. AMOLED/Bloodmoon → Broadcast; Ember → Graphite.
- A migrated glass profile with `glass = 0` becomes **Full** so the style actually shows.
- The stale theme id is normalised on load and written back; it cannot linger across saves.
- Removed the unused `gore` field.
- Uninstaller now offers to remove settings, scenes, profiles, sounds, WebView2 data, caches, logs,
  old `Ferrous`/`EmberStudio` folders, and `%TEMP%` scratch. Recordings are never touched. Silent
  uninstall keeps data unless `/CLEAN=1`.

### 3. P0 interface shell
- Studio Glass white film, 17% lavender hairlines, `faint`/`on_accent` tokens, 2.7% chrome tint,
  corrected backdrop alpha/falloff, dock sheen, diagonal primary gradient with shadow.
- Tab bars are visible on **every** dock; the corner-title path is gone.
- 46 px top bar with gradient F logo, brand, version chip, 28 px nav; 30 px status bar with hairline.
- Rounded preview with inside ring and PROGRAM/fps badges; controls ordered Streaming → Recording →
  Replay → Save Replay → Virtual Camera → Settings/Recordings.
- Vertical mixer strips (`StripState`/`StripResponse`/`strip`) with M/S tags, cubic dB scale, two
  7 px gradient meters, holds, clip LED, monitor footer. Fresh profiles default to vertical.

### 4. Whole-app X3D / dual-CCD scheduling
- `ferrous-core::cpu` detects the two L3 groups; larger L3 = game/X3D CCD, smaller = frequency CCD.
  On this 7950X3D: `game CPUs 0-15, Ferrous CPUs 16-31`.
- Settings → Video → Advanced rendering → **CPU placement (X3D)**: `Auto` (default), `Always`, `Off`.
  Auto polls the foreground window every 2 s and confines the Ferrous process + children to the
  frequency CCD while a visible, monitor-filling non-shell app is focused; restores the original
  mask when it loses focus. Always applies immediately; Off leaves affinity alone.
- Process mask is intersected with the original mask; existing descendants are moved best-effort
  via Toolhelp; new children inherit.
- Engine applies the mode at startup and immediately on settings changes.
- Link software workers use `software_worker_count(16)` and below-normal priority.

### 5. Docs, tests and handoff
- README, release notes, GUIDE and PERFORMANCE updated for the new styles, Link behaviour, X3D
  placement and uninstaller cleanup. README version/status now says 1.1.5.
- Regression tests added for `CpuMode` serde/default, the `cpu_mode` field, ignored legacy
  `link_cpu`, theme migration (unknown → Glass, Solid → Full), mixer strip width, fader curve and
  dB formatting.

### 6. Pointer-move redraw cap
- eframe 0.37's `egui-winit` repainted the whole window for every pointer event, so a 240 Hz mouse
  drove ~240 full-window passes/s; Ferrous's `FramePace`/`max_fps` could not stop an input-forced
  paint.
- `egui-winit` 0.37.0 is vendored at `vendor/egui-winit/` and selected with `[patch.crates-io]`.
  Pointer moves now coalesce to one repaint per 16 ms (60 Hz), a held button still repaints
  immediately, and the latest pointer positions are batched rather than dropped.
- `egui` 0.37.0 is vendored too (`vendor/egui/`) so a pass that only carries pointer motion skips
  egui's extra settle pass.
- `FramePace` is now the only repaint clock: preview frames, pointer motion and the mixer meters
  all ask through it, with their deadline anchored to the current frame. Before that, the three
  timers drifted half a frame apart and a 30 fps cap still repainted at 60 Hz. Meters now run at
  30 fps focused / 10 fps background.
- On the real profile: motion fell from 9.9 % to **4.9 % 3D** at ~30 redraws/s, idle 1.6 %.
- Measurements, the reproduction recipe and the re-vendor caveat are in
  **Pointer-move repaint cost** below.

## Verification already done

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`
- `cargo nextest run --workspace --locked` — **365 passed, 2 skipped** (full workspace)
- `cargo test -p ferrous --bins` — 56/56 (adds mixer strip/fader/dB tests)
- `cargo test -p ferrous-core` — 38/38 (incl. X3D detection and `CpuMode` serde tests)
- `cargo test -p ferrous-engine --lib` — 12/12
- `cargo test -p ferrous-link` — 30 unit + 14 e2e
- Pointer-repaint pass: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D
  warnings` and `cargo fmt --all -- --check` all pass; `cargo test -p egui-winit` runs the gate
  test, `cargo test -p egui --test drop_zone` runs upstream's drop-zone tests against the patched
  tree. `dist/` now carries `THIRD-PARTY-NOTICES.md` and `licenses/` for both vendored crates.
- Installer script compiled with Inno Setup 6.7.4 using dummy `dist` files.
- Dependency audit: `cargo machete` found no unused dependencies; CI now runs it. `parking_lot` was
  deduped from 0.13/0.12 to **0.12.5**, removing `lock_api 0.5` and `parking_lot_core 0.10`
  (728 → 725 locked packages); the remaining duplicate versions are upstream.
- Cleanup: removed unused mixer/icon/helper code, stale allows, `is_split_active`, unused
  `protocol::now_ms`; app icons now only keep the 13 used glyphs.
- UI screenshot captured from a temp Studio Glass profile:
  `%TEMP%\ferrous-ui-test\ui-capture-new2.png` (the unrelated Windows Security prompt for the OBS
  host covers the preview centre).

## Portable 1.1.6 validation (2026-12-02)

- Extracted the portable zip to `%TEMP%\ferrous-rc-1.1.6` and ran it with a temp config (no
  install, registry, shortcut or firewall changes to the real app). `FileVersion/ProductVersion`
  are **1.1.6**.
- Clean `PrintWindow` capture (excludes the Windows secure-desktop prompt):
  `%TEMP%\ferrous-rc-1.1.6\rc-printwindow.png`. Shows the 1.1.6 chip, Studio Glass, visible tab
  bars, new controls order, vertical mixer strips, rounded preview and status bar.
- 10-minute idle soak, 10 s samples: CPU **0.01–0.81% of all cores (avg 0.14%)**, working set
  **353.2–353.6 MB**, private **573.0–574.7 MB**, threads 65→63, handles 913→910, always
  responding. No crash or leak trend.
- Idle 3D engine on repeated direct `Get-Counter` samples: **0.08–0.21%**. Note: one wildcard
  sample in the soak produced impossible >100% spikes; direct 2 s samples confirm the low figure.
  Treat the soak CSV’s GPU max column as unreliable, not as real load.
- Installer/uninstaller prompt was **not** exercised: Windows Sandbox is unavailable on this
  machine (`Class not registered`). Run the setup when at the PC, or in a VM.

## Pointer-move repaint cost (2026-12-02)

- Empty scene with the preview on (no capture source), 2560×1440 240 Hz: **1.0 % 3D** with the
  pointer still and **20.1 %** while it moved over the Ferrous window. The cost was not capture.
- Forcing the window to redraw at 240 Hz with no mouse at all produced **18.6 % 3D**, confirming
  that the pointer event stream was driving full-window repaints.
- Root cause: eframe 0.37's `egui-winit` returns `EventResponse { repaint: true }` for every
  `WindowEvent::CursorMoved`, so a 240 Hz pointer stream forces ~240 full-window egui passes/s.
  Ferrous's own `FramePace`/`max_fps` cannot suppress an input-forced paint.
- Fix: `egui-winit` 0.37.0 is vendored at `vendor/egui-winit/` and selected with
  `[patch.crates-io]` in the root `Cargo.toml`. The patch coalesces pointer-move repaints to one
  per 16 ms (`POINTER_REPAINT_INTERVAL`, 60 Hz): it returns `repaint: false` and schedules
  `egui_ctx.request_repaint_after(wait)`, while a held button (a drag) still repaints immediately.
  The latest pointer positions are batched, not dropped.
- Residual: a pass that begins with unconsumed input makes egui schedule one extra "settle" pass
  (`InputState::wants_repaint_after`). `egui` 0.37.0 is now vendored at `vendor/egui/` too, with a
  narrow change: a pass whose only input is `PointerMoved` no longer schedules it. Button, key,
  wheel and file events still get one.
- Those two fixes still left the window at **60 redraws/s on a 30 fps cap**. The cause was three
  independent timers (the end-of-pass pace request, the pointer gate and the mixer meters) each
  asking for the next frame 33 ms after *their own* last call; half a frame apart, they interleave
  into two passes per frame. `FramePace` is now the single clock: every source calls `wake_in`,
  which anchors its deadline to the start of the current frame, so all requests for the same
  interval land on the same deadline. Preview frames, pointer motion (through a new
  `egui_winit::set_pointer_wake` hook) and the meters all go through it.
- Meters: the mixer asked for a full-window repaint every 16 ms whenever any meter moved, so
  60 fps during desktop audio, a call or a game. It now runs at 30 fps focused and 10 fps
  backgrounded (500 ms minimised).
- Measured on the real profile (30 fps cap, DXGI capture, mixer visible, focus verified with
  `WindowFromPoint`), 2560×1440 240 Hz: idle **1.6 % 3D** at 10 redraws/s; pointer jiggle
  **4.9 %** at ~30 redraws/s (was 9.9 % at ~60); 1.6 % again after the pointer stops. The same
  test with Graphite measured 6.2 % (one 24 % spike), so the Studio Glass backdrop is not a
  meaningful part of the per-frame cost; a full-window repaint costs about 1.6 ms of GPU either
  way.
- Dragging was the expensive case: the gate let every drag move through immediately, so a held
  button redrew the window per event — **17.0 % 3D at ~60 redraws/s** for a click-and-drag in the
  same test. With the wake hook, drags go through the same clock (the position is delivered on the
  next frame); the fallback without a hook still repaints drags immediately.
- **Raw mouse motion was a separate uncapped path.** A real gaming mouse sends
  `DeviceEvent::MouseMotion` at ~1000 Hz. eframe turned each packet into `Event::MouseMoved` and
  asked for an immediate repaint, and the settle-pass patch only recognised `PointerMoved`, so
  every raw packet re-armed an immediate pass. `SetCursorPos` produces no raw motion, which is why
  synthetic tests missed it. A user session captured with `tools/gpu-probe.ps1` showed
  **0.5 % → 40 % 3D** with **199–224 redraws/s** (DWM stayed at 1 %) as soon as the real mouse
  moved over the window. Raw deltas are now accumulated and delivered once per frame on the app
  clock, `MouseMoved` counts as pointer motion for the settle check, and the held-button mask is
  cleared even when a release arrives without a position. Real relative injection then held
  ~30 redraws/s and **4.5 %** during a drag; hover stays at the cap.
- The edits are marked with `Ferrous patch` comments in `vendor/egui-winit/src/lib.rs` and
  `vendor/egui/src/input_state/mod.rs`, and described in each vendor folder's `FERROUS-PATCH.md`.
  `cargo test -p egui-winit` (`ferrous_tests::pointer_moves_coalesce_but_drags_do_not`) covers the
  gate. Re-vendoring either crate means re-applying the patch and re-running that test.
- Measurement: sample the per-PID engines with
  `pwsh -File tools/gpu-watch.ps1 -ProcessId <pid> -Seconds 60 -Interval 1 -Csv out.csv`. Use a
  config-isolated run (`FERROUS_CONFIG_DIR` pointing at a copy of `%APPDATA%\Ferrous Studio` with
  an empty collection) to measure pure UI, then repeat with the pointer still and moving. The live
  probes used here (`%TEMP%\ferrous-diag.ps1`, `%TEMP%\ferrous-jiggle.ps1`) are not in the repo.
- Interactive follow-up: [`tools/gpu-probe.ps1`](../../tools/gpu-probe.ps1) samples Ferrous 3D against
  DWM once a second while you press I/H/D/C/O to mark idle, hover, drag, click and pointer-outside
  phases (M marks one event, Q stops). It prints 3D/DWM per phase and the hottest seconds, plus the
  app's redraw rate and causes when it was started with `FERROUS_PERF_LOG=1`; the CSV defaults to
  `%TEMP%\ferrous-probe-<timestamp>.csv`.

## Display capture GPU probe (2026-12-02)

- Display Capture (2560×1440, 240 Hz HDR display) + preview: **3D avg 19–23%, max ~28%**;
  Copy/Encode/Decode all **0%**. Empty scene + preview with the pointer still is ~0.1% 3D; see
  **Pointer-move repaint cost** below.
- The source `max_fps` cap and canvas FPS 30 did not meaningfully reduce it.
- The WGC OS minimum update interval worked: delivered fell **240 → ~60/s**, accepted ~60/s, but
  3D stayed ~19–23%.
- Forcing the SDR capture path (diagnostic, now removed) changed 3D by only **−0.86 pp**
  (21.98 vs 21.12), so HDR tone-mapping is **not** the cost.
- `FERROUS_PERF_LOG=1` on the same scene: **main canvas composite 0.02 ms**, engine work 0.05 ms,
  preview render 25% of frames. With the pointer still, that points at **capture-side WGC work**,
  not the compositor or tone-mapping, and the single-layer compose-bypass idea would not recover
  it. The pointer-move section below reproduces the same order of cost with no capture at all, so
  re-sample this row with the pointer still before attributing all of it to WGC.
- Per-process attribution on the same 60 s run: **Ferrous 20.6% 3D vs dwm.exe 1.3%**. The cost is
  inside Ferrous, not DWM; whether it is WGC's capture device/frame pool or UI repaint depends on
  the pointer being still (see below). A DXGI Desktop Duplication prototype (240 Hz-safe) and a
  Window Capture A/B are the next tests.
- Next hardware comparisons (the monitor must stay **240 Hz**; refresh reduction is not an option):
  Game Capture vs Display Capture, DXGI Desktop Duplication, WGC dirty-region settings, and OBS
  display capture on the same scene/card. A capture card or streaming directly from the gaming PC
  are the likely zero-capture-cost alternatives.
- Reusable probes: `tools/gpu-watch.ps1` (see PERFORMANCE/GUIDE) and `tools/display-refresh.ps1`
  (diagnostic only; not a recommended fix for a 240 Hz gaming monitor). The refresh A/B attempt
  kept the display at 240 Hz, so it provided no trade-off data.
- Refresh tool: `pwsh -File tools/display-refresh.ps1 -List` is read-only and prints the primary
  display's current mode plus every available mode (240 Hz panels often enumerate as 239/240; the
  script matches within 2 Hz). Do not use `-Refresh` as a gaming fix; 240 Hz is fixed. The probe is
  session-only and restores the original mode in `finally`; if force-killed, `-Restore` reapplies
  the snapshot under `%TEMP%`.

### Raw DXGI follow-up (2026-12-02)

- The earlier full-screen DXGI zero-frame run was a **sleeping display**, not wrapper starvation:
  DXGI Desktop Duplication delivers `acquired 0/s` and `timeouts 60/s` while the panel is off, while
  WGC keeps composing off-screen and still captures. The `windows-capture` wrapper was not the cause.
- Raw `IDXGIOutputDuplication` (non-blocking `AcquireNextFrame(0)`, immediate `ReleaseFrame`, the
  adapter that owns the output, per-monitor HDR, tone-map into the ring slot, GDI cursor) at
  2560×1440, 240 Hz HDR, 60 fps canvas, display awake, full-screen `ffplay` testsrc:
  `dxgi capture: 2560x1440 acquired 60/s, published 60/s, dropped 0/s, timeouts 0/s, lost 0/s, tone-mapped 60/s, HDR, max gap 17.4 ms, path gpu`.
- The DXGI source holds `ES_DISPLAY_REQUIRED` while it runs. That prevents a new sleep but does not
  wake an already-off panel; an off display still needs a wake, a dummy plug, or a WGC fallback.
- Regression: `tools/dxgi-capture-check.ps1` (pass = published ≥ 55/s, no 3 consecutive zero
  samples; `-WithFFplay` is the full-screen reproducer). It wakes the display first because DXGI
  stops when the panel is off.
- The 6.9 %/7.2 % rows were low-damage/low-rate content, not API constants. At full-screen 60 fps,
  WGC window was ~31.9 % and DXGI ~17.6 % in the older content; the decisive metric is game frame
  time with capture off vs on.

### In-game frame-time A/B harness (2026-12-02)

`tools/capture-fps-ab.ps1` records the running game with PresentMon in three phases (baseline, WGC
Game Capture, DXGI Display Capture) and reports avg fps, 1 % low, p99.9 and worst frame time.

- The NVIDIA FrameView `PresentMon_x64.exe` on this box exits 1 without writing a CSV even elevated.
- The RTSS provider builds work with `--terminate_after_timed`:
  `PresentMon-2.3.1-x64.exe --process_id <pid> --output_file <csv> --timed <s> --terminate_after_timed --no_console_stats`
  (`PresentMon-1.10.0-x64.exe` uses single-dash flags plus `-no_top`). Without the terminate flag
  `--timed` stops the recording but leaves the process running, which looked like a hang.
- The script probes each candidate with a 1 s capture and picks the first that writes frames, so a
  broken build or stale ETW session is skipped instead of failing the run. It must run elevated.
- Validated on a 60 fps `ffplay testsrc2` source (baseline only): 280 frames, 4.96 s, 56.5 avg fps,
  33.2 1 % low. Do not run the WGC/DXGI phases without a real game in a fixed scene.
- Still pending: the actual in-game run (capture off vs WGC vs DXGI) at 240 Hz. Compare AvgFps and
  Low1Fps against baseline on the same scene; the per-process 3D counter alone is not the verdict.

## Important environment note

This OpenCode session starts every process with affinity `0xFFFF0000` (system mask is all 32 CPUs,
but the process/job is pinned to the frequency CCD). The X3D scheduler correctly treats that as the
original mask: `Always`/`Auto` see it is already on the frequency CCD and `Off` leaves it alone.
The split/restore path will engage when Ferrous is launched with all cores (normal desktop launch).
Check during a game:

```powershell
Get-Process ferrous | Select-Object Id, ProcessorAffinity
```

`0xFFFF0000` = CPUs 16–31 (frequency CCD); `0xFFFFFFFF` = all cores.

## How to run the new build

For the release-candidate install, run `release/FerrousStudio-1.1.6-Setup.exe`, or unpack the
portable zip. Close the installed Ferrous first (avoids Link port conflicts).

For a debug build:

```powershell
cd "D:\Kelbo AI Dashboard Projects\FerrousStudio"
cargo build -p ferrous
.\target\debug\ferrous.exe
```

The real profile will migrate on load: `theme=glass`, `glass=2`, `cpu_mode=auto`. The existing
hardware Link (Gaming PC) stays enabled; its static-hold fix applies automatically.

Useful diagnostics:

```powershell
$env:FERROUS_PERF_LOG = "1"        # 5 s render/GPU summary in the log
$env:FERROUS_CAPTURE_STATS = "1"   # delivered/accepted capture + HDR tone-map cost
.\target\debug\ferrous.exe
```

Log: `%APPDATA%\Ferrous Studio\ferrous-studio.log`.

## Test matrix for the PC session

Quick capture checks before gameplay:

```powershell
# Raw DXGI 20 s check (wakes the display, starts a full-screen ffplay reproducer)
pwsh -NoProfile -File tools/dxgi-capture-check.ps1 -WithFFplay -Seconds 20

# In-game frame time: baseline -> WGC -> DXGI, same fixed scene, elevated shell
pwsh -NoProfile -File tools/capture-fps-ab.ps1 -ProcessName cs2.exe -Seconds 60
```

Run these in order and note the Task Manager **GPU Engine** split (`3D`, `Copy`,
`Video Encode`, `Video Decode`) plus the Stats/Performance dock:

1. **Idle hardware Link**: Link connected, empty scene, preview off. After the first second, GPU
   should fall to near zero. Log should show `held` rising ~60/s and `frames` ~1/s.
2. **Hardware Link, moving game**: game running at the desktop, Link connected. Note engine split.
3. **JPEG Link**: switch the codec to JPEG (quality 90, full colour off), CPU placement Auto.
   Check logical CPUs 16–31 carry the encode; game keeps 0–15.
4. **HDR on vs off**: if the game/desktop is HDR, repeat step 2 with HDR off. This isolates the
   tone-map pass.
5. **Preview on vs off**, **static vs moving**, **game focused vs alt-tabbed**.
6. **X3D**: while the game is focused, `Get-Process ferrous` affinity should be `0xFFFF0000`;
   alt-tab to Ferrous and after ~2 s it should restore to `0xFFFFFFFF` (on a normal all-core launch).

## Known gaps / next candidates

- The **GPU engine breakdown** is now in the Stats dock (toggle “GPU engine breakdown”) and
  Performance dock; `FERROUS_CAPTURE_STATS=1` adds delivered/accepted capture rates and HDR
  tone-map cost to the log. Use those before choosing the next optimization.
- If **3D** dominates: HDR tone-map offload (send HDR to the receiver / tone-map there), direct
  capture→encoder for a single full-screen source, or lower canvas fps.
- If **Copy** dominates: WGC `MinimumUpdateInterval` / ring-buffer copies / preview texture
  readbacks.
- If **Encode** dominates: P5 instead of P7, lower Link fps/bitrate, or JPEG on the frequency CCD.
- `gpu_priority` is still default-on; turn it off if the game should win under full GPU load.
- Solo on the mixer is visual-only until an app-level solo state exists.
- Tab-bar icons / exact 2 px accent underline need a custom `DockPainter`.
- This run is committed as a checkpoint on `ui/modern-shell`; the 1.1.6 release-candidate artifacts
  are local under `release/`. Nothing has been tagged or pushed.
