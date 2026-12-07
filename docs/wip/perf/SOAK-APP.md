# SOAK-APP — daily-driver harness for the Qt shell

`tools/soak-app.ps1` runs one real `ferrous_qt.exe` through a long, self-driving session and writes
one report. A two-hour run is one command:

```powershell
pwsh -File tools/soak-app.ps1 -Minutes 120 -Keep
```

The harness exists because of the 2026-12-07 packaged long run: the wrapper exited 1 while the app
kept recording, and only the app's own hotkey finalised a 25.7-minute file
(`docs/wip/ui-parity/HANDOFF.md`). Here the wrapper owns the process: it never returns while the app
is alive, graceful close is a gate, a force kill is a FAIL, and an orphan `ferrous_qt` at the end is
a FAIL. The old path is still useful as a recording check; this one is the session/health harness.

## 1. What it drives

There is no generic `--command` channel in `ui-qt/main.cpp`. The available flags are `--quit-after`,
`--bench`, `--verify*`, `--screenshot`, `--hide-panel`/`--show-panel`, `--layout-file`, `--settings`
and the global hotkey. `--verify` is evidence fixtures, not a session; `--quit-after` would make
the app exit on its own, which is the opposite of this harness's lifetime rule. Neither is used.

The real command surface is the shell's **obs-websocket v5 server** (`ui-qt/remotebridge.cpp` +
`crates/ferrous-remote*`). The throwaway profile seeds `remote.enabled = true` on a free loopback
port with no password, so the harness connects as a normal obs-websocket client:

| Cycle action | Request | Notes |
|---|---|---|
| Scene switch | `SetCurrentProgramScene` | verified with `GetCurrentProgramScene` every cycle |
| Transition | seeded per-scene override | the Qt host refuses `SetCurrentSceneTransition` (205); Cut / Fade 450 ms / Swipe 300 ms are set on the three seeded scenes, and the engine plays the incoming scene's transition on the switch |
| Source visibility | `GetSceneItemList` + `SetSceneItemEnabled` | toggles the active scene's first item each cycle |
| Recording | `StartRecord` / `StopRecord` (or the global hotkey) | every `-RecordEveryCycles` cycles, for `-RecordSeconds` |
| Stream (optional) | `StartStream` / `StopStream` | `-StreamPreset loopback` only |
| Health | `GetStats`, `GetRecordStatus`, `GetStreamStatus` | every 5 s / while recording |

The profile also seeds:

* three scenes — **Soak Cut** (test pattern + title), **Soak Fade** (720p bars + title),
  **Soak Swipe** (display capture + bars), each with its own transition;
* `record.vertical_too = true`, so the engine composes the vertical canvas and writes a
  `-vertical` companion file (both canvases);
* the normal default composition, which includes the Preview dock; its
  `[shared-preview-stats]` line is sampled (path, fps, frame counter);
* the recording folder, a 1080p60 libx264 recording encoder (the shipping default) and the
  `Ctrl+Alt+Shift+F12` recording hotkey.

`-RecordVia remote|hotkey|alternate` selects the recording path. `remote` is the default;
`alternate` exercises the real global hotkey on every other recording. If the remote command
channel is unavailable (DLL missing, bind failure), the harness reports the scene/source actions as
UNMEASURED and falls back to the hotkey; it does not pretend they ran.

What it cannot drive, stated rather than hidden:

* **Transitions through the remote.** `SetCurrentSceneTransition` is a 205 in the Qt host. The
  seeded per-scene overrides are the transitions that actually play; the report counts the engine
  perf windows that name the `scene transition` main-canvas reason.
* **Studio mode.** The Qt remote host refuses the studio requests too. `-StudioMode` starts the
  shell with `--studio-mode` (the only startup hook) if you want that path in a run; the default is
  the normal composition.
* **Projects and Soundboard.** The protocol has no project/soundboard requests, and the seeded
  profile has no pads. The docks can be open, but no project is loaded and no pad is triggered.
* **Link and a real stream service.** One machine and no service key; use `tools/soak-link.ps1`
  for the Link protocol soak and a real service key for ingest.

## 2. Sampling

Every `-SampleSeconds` (5 s) the harness records:

* process CPU percent of the whole machine, CPU seconds, working set, private bytes, handle count,
  thread count;
* `nvidia-smi` total GPU memory/utilization and, when the driver reports it, the app pid's
  used-memory row (WDDM often reports no per-process row; then it is blank, not zero);
* the latest `[shared-preview-stats]` line: preview path, fps, shared-preview frame counter, active
  flag; and `[preview-stats]` childFPS/uiMaxGap if the CPU fallback is in use;
* the latest engine `perf:` line (engine fps, that window's `missed`);
* cumulative log counters (below);
* the remote `GetStats` fields (`activeFps`, `renderSkippedFrames`, `averageFrameRenderTime`,
  `outputSkippedFrames`).

`samples.csv` has one row per sample plus **one row per cycle**, so a stall is a visible gap in the
cycle timestamps. The JSON carries a 10-minute working-set/thread/handle curve; the Markdown prints
the same curve as a table. The curve is never smoothed away or hidden behind a single number.

The log counters are counted from a **byte offset taken at the end of the 90 s startup window**, so
startup noise (the first frame, the first ring acquire, the GPU epoch settling) is excluded:

| Counter | Source |
|---|---|
| keyed-mutex timeout | `[texture] consumer AcquireSync(1) timed out; timeouts=N` |
| engine shared stalled | `stalled` lines (`[engine-preview] shared ring stalled`, `engine shared stalled`) |
| GPU device lost | `GPU device lost` in the engine log |
| FFI event-queue overflow | `[engine] FFI event queue overflow: N` |
| UI-thread layout saves | `[layout] saved` |
| GPU epoch / LUID / D3D errors | `[engine-preview] engine epoch changed`, `LUID mismatch`, `D3D11 error` |
| engine perf windows / missed frames / transition windows | `perf:` lines (`missed N`, `scene transition`) |

There is no output-queue depth gauge in the ABI or the remote protocol. The only queue counter the
shell logs is the FFI event queue; the report says so instead of inventing one.

## 3. Gates

Each gate is named in the report with the measured number and the limit. A FAIL sets the exit code
of its category; the first FAIL wins.

| Gate | PASS when | Notes |
|---|---|---|
| `app alive at end` | the process is still running at the end of the `-Minutes` window | measured as `alive` / `exited` |
| `app exited by the script` | `WM_CLOSE` was accepted and the app exited **0** on its own | a 30 s wait, then a force kill is a FAIL |
| `no orphan ferrous_qt` | no shell process survives the harness | the failure class this harness was written for |
| `no wedge (cycle gap)` | largest gap between consecutive cycle starts ≤ `2 × CycleSeconds` | record cycles are inside a cycle; `-RecordSeconds` must be ≤ `-CycleSeconds` |
| `no wedge (window hung)` | longest `IsHungAppWindow` span ≤ `-MaxWindowHungSeconds` (10 s) | sampled every 5 s |
| `working set growth` | final average < baseline × 1.10 | baseline = average of samples in [10:00, 11:00); final = last 3 samples |
| `thread growth` | final average − baseline < 20 | same baseline |
| `handle growth` | final average − baseline < 500 | same baseline |
| `no AcquireSync timeout` | 0 keyed-mutex timeouts after the startup window | `timeouts=N` is the cumulative count |
| `no engine shared stalled` | 0 stall lines after the startup window | startup window = `-WarmupSeconds` (90 s) |
| `no GPU device loss` | 0 `GPU device lost` lines after the startup window | extra gate: a TDR is not a healthy session |
| `recording files` | one main (+ one vertical unless `-NoVerticalRecord`) per record cycle | a missed start is listed in the failures section |
| `recording duration` | every probed file within ±5 % of `-RecordSeconds` | `ffprobe` `format.duration`; UNMEASURED if ffprobe is missing |
| `recording stream count` | 1 video + 1 audio per file (or video-only with `-AllowVideoOnly`) | UNMEASURED if ffprobe is missing |
| `stream received (loopback)` | FLV exists, duration within 5 % of the streaming window, 1 video + 1 audio | only with `-StreamPreset loopback` |
| `scene switching drove the shell` | ≥ 80 % of cycles switched scene via the remote | UNMEASURED if the remote never connected |
| `source toggles drove the shell` | ≥ 80 % of cycles toggled a source via the remote | UNMEASURED if the remote never connected |
| `SetCurrentSceneTransition (remote)` | UNMEASURED by design | the Qt host answers 205; the seeded per-scene transition is the one that plays |

The 10-minute growth baseline means a **short validation run reports the growth gates as
UNMEASURED** (honest, not a manufactured pass). A full 2-hour run has ~1440 samples and a real
baseline.

## 4. What good looks like

A healthy daily-driver run is **PASS**, with every gate PASS except the two the build cannot measure
by design: `SetCurrentSceneTransition (remote)` (the Qt host answers 205) and
`stream received (loopback)` when the stream was not requested. Those two are reported as
UNMEASURED/N/A, never as a pass. If the remote command channel was unavailable, the scene/source
gates are UNMEASURED too; the run can still be PASS on health, but it did not prove it drove the
shell. The run should also have:

* a **working set that plateaus** after the 90 s warm-up. Startup and the first ring/encoder attach
  are allowed to climb; from 10 minutes to the end the average must grow < 10 %. A slow monotonic
  ramp across hours is a leak, not a plateau. A 20–30 MB sawtooth is normal allocator/driver noise.
* **flat threads**. A few pool threads may appear at startup; the 10-minute baseline to final growth
  must stay under 20. A steady climb after the warm-up is a leak.
* **flat handles**. Handles fluctuate by tens; the gate is +500 over the run. A monotonic climb is a
  leak even below 500, so read the curve, not only the gate.
* **regular cycle gaps**, close to `-CycleSeconds`, with a record cycle still inside one cycle. A gap
  above `2 × CycleSeconds` is a wedge; the window-hung gate is the second witness.
* **steady rates**: the engine `perf:` fps stays near 60 (the seeded 1080p60), and the shared
  preview keeps delivering frames. A lower preview fps while the window is in the background is
  expected; the shared-preview frame counter must still advance.
* **complete recordings**: one main and one `-vertical` companion per record cycle, duration within
  5 % of `-RecordSeconds`, 1 video + 1 audio each. A missing vertical file is a real finding when
  `record.vertical_too` is on; use `-NoVerticalRecord` only if the build does not support it.
* **zero log-health counters** after the warm-up: no AcquireSync timeout, no engine-shared stall,
  no GPU device loss, no FFI queue overflow.

### Reading a failure

1. Open `soak.md` and read the gate table first. The first FAIL sets the exit code; the `detail`
   column names the measured number and the limit. The report never hides a failing gate behind an
   average.
2. Read **Cycle and recording failures** for the exact cycle. A scene switch, source toggle or
   record start that failed is listed there even when the run as a whole passed the ratio gate.
3. Read **Log counters**: AcquireSync, engine-shared stalls, device loss, queue overflows. A gate
   can pass while the log still has a recovery line; the counters start after the warm-up, so a
   startup-only event is not counted against the run.
4. Read the **working-set curve** and the recordings table. A growth failure with a flat curve is
   usually a baseline artefact; a growth failure with a ramp is a leak. A recording failure with one
   short file is a stop-path or disk problem; a missing vertical file is the vertical path.
5. If the remote channel was unavailable, the scene/source gates are UNMEASURED and recording fell
   back to the hotkey. The run can still be PASS on the health gates, but it did not prove it drove
   the shell; treat the driving coverage as missing, not as a pass.
6. A gate marked UNMEASURED is not a pass. It means the evidence is missing (ffprobe absent, the
   remote never connected, a short run with no 10-minute baseline).

### Accepting a run and comparing the next one

The checked-in `tools/soak-baseline.json` is an **empty shape**, not a measurement: every value is
null and `measured` is false. Comparing against it always reports UNMEASURED; it exists so the
schema and thresholds are visible in Git.

1. Accept a run only when it is **PASS**, the curve is flat and the recordings are complete.
2. Keep that `soak.json` unchanged as the accepted baseline (for example
   `D:\soak\accepted\soak.json`). Do not copy the empty template over it.
3. Run the next soak with the comparator built in:

   ```powershell
   pwsh -File tools/soak-app.ps1 -Minutes 120 -CompareTo D:\soak\accepted\soak.json -Keep
   ```

   or compare afterwards:

   ```powershell
   pwsh -File tools/soak-compare.ps1 `
     -Baseline D:\soak\accepted\soak.json `
     -Path D:\soak\run-1\soak.json,D:\soak\run-2\soak.json `
     -OutJson D:\soak\compare.json -Markdown D:\soak\compare.md
   ```

   `-Path` accepts the comma form above, or the positional form
   `tools/soak-compare.ps1 baseline.json run-1.json run-2.json`. Separate arguments after a named
   `-Path` are not a PowerShell binding shape; use the comma form or the positional form. Without
   `-Baseline`, the first path is the baseline. The comparator writes `compare.json` and
   `compare.md`, and the soak appends the verdict and table to `soak.md`.

4. Read the verdict:
   * **REGRESSED** — a gate that was not FAIL is now FAIL, or a metric worsened by more than **both**
     its per-metric absolute floor and 10 %. Block acceptance until it is explained or fixed.
   * **WORSE** — a metric crossed one threshold but not both. Investigate; it is a warning, not a
     hard block.
   * **UNMEASURED** — a field is missing/null, or a gate lost coverage on one side. The comparison
     is incomplete; do not claim a pass from it.
   * **SAME / BETTER** — acceptable. BETTER means a FAIL became PASS, or a metric improved past both
     its floor and 10 %.
5. If the run failed, compare anyway: the table shows which gate flipped and whether the curve moved
   with it. The comparison is advisory; the soak's own exit code remains the run's verdict.

### Why the regression rule is "floor AND 10 %"

A percentage alone over-flags tiny baselines: 0.2 % → 0.3 % recording-duration deviation is a 50 %
change but only 0.1 percentage point. An absolute floor alone over-flags large baselines: 500 → 540
MB is 8 % and 40 MB, but the gate is about a 10-minute trend, not a 40 MB wiggle. The comparator
therefore defines:

* **REGRESSED** = worsening > the metric's absolute floor **and** > 10 % (`-WorsenPct`).
* **WORSE** = worsening > 0 and one of the two crossed (visible, but not material on both axes).
* **BETTER** = improvement > floor **and** > 10 %.
* **SAME** = otherwise.
* **counts** (AcquireSync, stalls, device losses, queue overflows, remote failures): floor 0, so any
  increase is REGRESSED and any decrease BETTER.
* **info** rows (cycles, runtime, driven counts, stream fields when off) are shown for completeness
  and are not counted in the verdict; a null there is UNMEASURED but does not poison the summary.

The per-metric floors are printed by every comparison and are in `soak-compare.ps1`:

| Metric | Floor | Metric | Floor |
|---|---|---|---|
| Working set, final | 10 MB | Working set growth | 2 points |
| Threads, final | 2 | Thread growth | 1 |
| Handles, final | 25 | Handle growth | 25 |
| Max cycle gap | 2 s | Max window hung | 1 s |
| Preview / engine fps | 2 fps | Recording duration worst | 1 point |
| Engine missed / min | 1 frame | Curve max working set | 15 MB |
| Curve avg working set | 10 MB | Curve max threads | 3 |
| Curve max handles | 30 | Counters | 0 (any increase) |

The full rules table, including the informational fields, is in every `compare.md` and in the
console output.

## 5. Artifacts and cleanup

```
<OutDir>\
  soak.json            ferrous.soak v1: schema, gates, numbers, curve, recordings, failures, notes
  soak.md              human summary: the same gates, the curve, the recordings, the limits
  samples.csv          every 5 s sample + one cycle row per cycle
  seed-settings.json   the profile settings document the run used
  seed-collection.json the three-scene collection the run used
  app.stdout.log       Qt stdout (kept on failure / -Keep)
  app.stderr.log       Qt qInfo/qWarning, including shared-preview stats
  engine\ferrous-studio.log   engine perf/device/ring lines
  profile\             the throwaway profile store (profiles/Default.json, collections/Default.json)
  recordings\          the main and vertical recordings
  stream-capture.flv   the loopback listener's FLV (only with -StreamPreset loopback)
  stream-ffmpeg.*.log  the listener's ffmpeg output
  compare.json         soak-compare result (with -CompareTo, or a manual soak-compare run)
  compare.md           soak-compare table (with -CompareTo, or a manual soak-compare run)
```

On PASS without `-Keep` the heavy evidence (recordings, profile, config, engine log, app logs,
stream capture/logs) is deleted; `soak.json`, `soak.md`, `samples.csv`, the two seed documents and
any `compare.json`/`compare.md` stay. On FAIL, or with `-Keep`, everything stays. The report says
which happened.

The profile is throwaway: `FERROUS_QT_PROFILE_DIR`, `FERROUS_CONFIG_DIR` and `FERROUS_LOG_DIR` all
point inside `<OutDir>`. The operator's `%APPDATA%\Ferrous Studio` is not read or written. A fresh
`FERROUS_CONFIG_DIR` also keeps the first-run migration discovery from finding a profile and
opening its prompt. A few shell preferences that live in Qt `QSettings` (tray, stats visibility,
mixer loudness target) still come from the operator's registry; the soak reads them and does not
change them.

## 6. Commands

### Build tree

```powershell
# two hours, full evidence
pwsh -File tools/soak-app.ps1 -Minutes 120 -Keep

# two hours, compared to the last accepted run; the verdict is appended to soak.md
pwsh -File tools/soak-app.ps1 -Minutes 120 -CompareTo "D:\soak\accepted\soak.json" -Keep

# compare several runs afterwards (the first is the baseline when -Baseline is omitted)
pwsh -File tools/soak-compare.ps1 `
  -Baseline "D:\soak\accepted\soak.json" `
  -Path "D:\soak\run-1\soak.json,D:\soak\run-2\soak.json" `
  -OutJson "D:\soak\compare.json" -Markdown "D:\soak\compare.md"

# a ~4 minute validation: 90 s warm-up, 20 s cycles, a record every cycle
pwsh -File tools/soak-app.ps1 -Minutes 4 -CycleSeconds 20 -RecordSeconds 8 -RecordEveryCycles 1 -Keep
```

`-Exe` defaults to `ui-qt\build\ferrous_qt.exe`. The harness runs the exe from its own directory
(where its DLLs and Qt plugins are staged), not from the repo root.

### Packaged payload

```powershell
pwsh -File tools/soak-app.ps1 `
  -Exe "D:\FerrousStudio-Pins\2026-12-08-dogfood\FerrousStudio-Qt\ferrous_qt.exe" `
  -Minutes 120 -OutDir "D:\soak\2026-12-08-dogfood" -Keep
```

The packaged payload must have the FFI DLLs beside it (including `ferrous-remote-ffi.dll` and
`ferrous-remote-dispatch-ffi.dll` for the command channel). If they are missing the soak still
runs, but the scene/source gates are UNMEASURED and recording uses the hotkey. The packaged
payload's default recording encoder is the app's own; the profile seeds 1080p60 libx264 (the
engine's default `recording_default`), so the recording gate measures the shipping software path.

### Loopback stream

```powershell
pwsh -File tools/soak-app.ps1 -Minutes 30 -StreamPreset loopback -Keep
```

This starts `ffmpeg -listen 1 -i rtmp://127.0.0.1:<free port>/live/soak -c copy
<OutDir>\stream-capture.flv`, points the seeded stream settings at it, and starts the stream for
the session. It is the convention in `docs/wip/perf/STREAM-PROBE.md`; there is no
`tools/stream-probe.ps1` in this tree — the probe is
`crates/ferrous-engine/examples/stream_probe.rs`. The listener's FLV is probed after `StopStream`.
This proves handshake, muxing, encode and flush on loopback; it does not prove internet delivery.

### Dry run

```powershell
pwsh -File tools/soak-app.ps1 -DryRun -Minutes 3 -CycleSeconds 20 -RecordSeconds 8 -RecordEveryCycles 1

# the compare plan, against the checked-in empty template
pwsh -File tools/soak-app.ps1 -DryRun -CompareTo tools\soak-baseline.json
```

Prints the resolved exe/hash, OutDir/profile/record paths, remote port, stream plan, seed scenes,
tool paths, the cycle/record estimate, the gate table and (with `-CompareTo`) the baseline path and
whether it is the empty template. It does not write the profile, leave a port bound, take the run
lock or launch `ferrous_qt` (the free-port probe binds and closes a loopback listener).

## 7. Prerequisites and failure modes

* **One shell at a time.** The harness refuses with exit 3 if `ferrous_qt` (or the basename of
  `-Exe`) is already running, and it takes `%TEMP%\ferrous-soak-app.lock` so two soak runs cannot
  overlap. The shell holds the single-instance profile lock and the global hotkey; a second
  instance would be a false measurement.
* **An interactive desktop** for the hotkey path. The remote path does not need focus; the
  `alternate`/`hotkey` recording paths inject `Ctrl+Alt+Shift+F12` with `SendInput`, which needs a
  real input desktop. Run it from the console session, not a service.
* **`ffprobe`** for the duration/stream gates, `ffmpeg` for `-StreamPreset loopback`, and
  `nvidia-smi` for GPU memory. Missing ffprobe makes the recording duration/streams UNMEASURED
  (the file-existing gate still runs); missing nvidia-smi leaves GPU columns blank.
* **Disk.** At the default 20 s record every 5 one-minute cycles, a 2-hour run writes ~24 main
  files + 24 vertical files of 1080p60. At a typical 20–40 Mbps that is roughly 2–5 GB. Use
  `-RecordSeconds 15 -RecordEveryCycles 10` for a smaller artifact. The harness refuses with exit 1
  if the `-OutDir` drive has less than 3 GB free.
* **Audio.** The profile enables desktop audio and disables the mic. On a machine with no audio
  endpoints, pass `-AllowVideoOnly`; the recording gate then accepts one video stream. The
  loopback stream still maps the shell's audio track.
* **Warm-up.** The first 90 s are not gated on AcquireSync/stall/device-loss lines; the engine is
  still opening the ring, the preview and the encoder. A startup failure is still a setup FAIL.
* **Window size.** The run starts at 1440x860, graphite, so the default composition (including
  Preview) is deterministic. A saved layout is not read because the profile/config are fresh.
* **Studio mode.** Studio mode is off unless `-StudioMode`; the remote studio requests are refused
  by the Qt host, so it cannot be toggled mid-run.

## 8. Exit codes

| Code | Meaning |
|---|---|
| 0 | PASS |
| 1 | setup/launch (exe missing, seed rejected, no window, startup exit, scene/source driving failed) |
| 2 | lifecycle (died early, needed a force kill, orphan left behind) |
| 3 | refused (another shell or another soak run is live) |
| 4 | wedge (cycle gap or window not responding) |
| 5 | growth (working set, threads, handles) |
| 6 | recording (missing file, duration, stream count) |
| 7 | stream (loopback listener/FLV) |
| 8 | log health (AcquireSync, engine shared stalled, GPU device loss) |
| 9 | internal harness/report failure |

## 9. Honest limits

* **No second machine and no real network.** Link over a real NIC, a second PC's ingest, NAT,
  firewalls, TLS, a service's auth and a CDN are out of reach. `-StreamPreset loopback` is a local
  receiver, not a service. The Link loopback soak is `tools/soak-link.ps1`.
* **No real stream key.** Nothing here can prove a service accepted the stream; only the service's
  dashboard can. Do not put a production key in a soak.
* **Projects and Soundboard are not addressable** over the remote protocol. They are not driven.
* **Transitions are seeded, not switched remotely.** The Qt host answers 205 to
  `SetCurrentSceneTransition`; the per-scene overrides are the kinds that play. Rotating kinds
  mid-run would need a UI/Settings action or a new request, not a harness change.
* **Studio mode is startup-only** (`-StudioMode`), because the remote studio requests are refused.
* **WDDM GPU memory is usually blank per process.** `nvidia-smi` reports total GPU memory and
  utilization, but its compute-apps row is often absent on WDDM. The GPU memory column is then
  blank, not zero; the harness never fabricates a per-process figure.
* **The app's window and ABI can change.** The harness treats a missing remote/FFI as UNMEASURED
  and falls back, and it never edits `ui-qt/`. If a future shell renames a request, the report will
  show the UNMEASURED gate and the cycle failures rather than a false pass.
* **The growth gates need a run of at least 11 minutes.** Shorter runs are validation, not a
  memory verdict.
* **The 5 s sampler is not a profiler.** It sees process-level working set/threads/handles and the
  app's own counters; it cannot attribute a spike to a source, a dock or a GPU pass. Use
  `tools/gpu-probe.ps1`, `tools/pipeline-budget.ps1` or the perf log for attribution.
* **The app is one process on one desktop.** A driver TDR, a locked/RDP desktop or another
  full-screen app can fail a run for reasons outside the shell. The report keeps the exit code,
  the curve and the log counters so that is visible; it does not silently retry.

## 10. Evidence for this harness (without launching the shell)

The owner held the single-instance lock while this was written, so the harness was validated
without `ferrous_qt`:

* `[System.Management.Automation.Language.Parser]::ParseFile` — clean.
* `-DryRun` — clean output for the 3-minute validation plan and the default 2-hour plan.
* The seed documents were passed to the real `ferrous_scenecheck_json` and
  `ferrous_config_validate_json` exports: scenecheck `ok=true`, 0 errors/warnings/info;
  config `ok=true`, 0 errors/warnings.
* The obs-websocket client (`Connect-Remote` / `Invoke-Remote`) was exercised against a local
  dummy obs-websocket v5 server (Hello, Identify, op 5 event skipped, op 7 reply matched,
  `GetSceneList` parsed): PASS.
* `Evaluate-Gates` was exercised with synthetic samples/cycles/recordings; `Sample-Once` was run
  against the harness's own process with synthetic `[shared-preview-stats]` / `perf:` lines; and
  `Update-LogCounters` was run against synthetic AcquireSync/stall/queue/perf lines. All PASS.
* `Write-Reports` was exercised with synthetic samples and a synthetic recording: `soak.json`
  parsed, `soak.md` rendered, curve/recordings/gates tables present.
* `tools/soak-compare.ps1` passed the parser check and was run against four synthetic
  `ferrous.soak` v1 documents with a real baseline:
  * an improvement (memory 510→440 MB, handles 930→780, max cycle gap 61.2→55 s) → **BETTER**,
    exit 0;
  * a regression (three gates flip to FAIL, working set 510→580 MB, handles 930→1600, gaps
    61.2→130 s, AcquireSync 0→2) → **REGRESSED**, exit 2, 11 regressed / 2 worse;
  * a document with `workingSetFinalMb` and `handleGrowth` missing and the `no GPU device loss` gate
    absent → **UNMEASURED**, exit 3, exactly 3 unmeasured rows, no zero-substitution;
  * all three at once against the same baseline → per-run summary BETTER / REGRESSED / UNMEASURED
    and a combined REGRESSED;
  * `tools/soak-baseline.json` (the empty template, `measured=false`) against the improvement →
    every row UNMEASURED, exit 3, with the template note.
* `-DryRun -CompareTo tools\soak-baseline.json` — clean; it prints the template note and does not
  run the comparator.
* `Add-ComparisonToReport` (the `-CompareTo` append path) was exercised with a synthetic
  `soak.md`/`soak.json`: it wrote `compare.json`/`compare.md`, returned **BETTER**, and appended
  `## Comparison to baseline` with the verdict and table to `soak.md`.

The first real run is the owner's; the readiness command is the dry run, then the 4-minute
validation above, then the 2-hour run. Accept that run as the baseline and use `-CompareTo` on the
next one.
