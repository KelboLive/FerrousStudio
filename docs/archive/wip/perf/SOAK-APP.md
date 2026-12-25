# SOAK-APP — daily-driver harness (classic app by default, Qt on request)

`tools/soak-app.ps1` runs one real shell through a long, self-driving session and writes one report.
A two-hour run is one command:

```powershell
pwsh -File tools/soak-app.ps1 -Minutes 120 -Keep
```

**It drives the shipping app by default.** `-Shell classic` (the default) launches
`target\release\ferrous.exe`, the egui app in `app/`. `-Shell qt` launches
`ui-qt\build\ferrous_qt.exe` instead, for the Qt parity work. `-Exe <path>` overrides either. Every
soak report should be evidence about the binary that ships, which is why the default flipped on
2026-12-08; the earlier reports in `D:\soak` (b2-*) were the Qt shell.

The harness exists because of the 2026-12-07 packaged long run: the wrapper exited 1 while the app
kept recording, and only the app's own hotkey finalised a 25.7-minute file
(`docs/archive/wip/ui-parity/HANDOFF.md`). Here the wrapper owns the process: it never returns while the app
is alive, graceful close is a gate, a force kill is a FAIL, and an orphan shell at the end is a FAIL.

## 1. What it drives

Both shells host the same **obs-websocket v5 server** (`crates/ferrous-remote*`; the classic app's
is `app/src/remote.rs`). The throwaway profile seeds `remote.enabled = true` on a free loopback port
with no password, so the harness connects as a normal obs-websocket client:

| Cycle action | How | Notes |
|---|---|---|
| Scene switch | `SetCurrentProgramScene` | verified with `GetCurrentProgramScene` every cycle (both shells) |
| Transition | seeded per-scene override | neither shell implements `SetCurrentSceneTransition`; Cut / Fade 450 ms / Swipe 300 ms are set on the three seeded scenes, and the engine plays the incoming scene's transition on the switch |
| Source visibility | `GetSceneItemList` + `SetSceneItemEnabled` | toggles the active scene's first item each cycle |
| Recording | **global hotkey** (`Ctrl+Alt+Shift+F12`, SendInput) | every `-RecordEveryCycles` cycles, for `-RecordSeconds`; the remote `StartRecord`/`StopRecord` is available with `-RecordVia remote` |
| Replay buffer | **global hotkeys** (`Ctrl+Alt+Shift+F11` toggle, `F10` save) | start, fill, two saves in one second, one after the ring wraps, stop — see §4 |
| Stream (optional) | remote `StartStream` / `StopStream` | `-StreamPreset loopback` only |
| Health | `GetStats`, `GetRecordStatus`, `GetStreamStatus` | every 5 s / while recording |

The hotkey path is the user's path and the only one both shells share for every action (the Qt
remote host implements no replay request). Global hotkeys fire through `RegisterHotKey`, so **the
window never needs focus**: the harness sends chords with `SendInput` and never asserts
`GetForegroundWindow`. Nothing in the current cycle needs the app focused; if a future step does
(driving the Settings UI), it must say so explicitly instead of quietly stealing focus.

The profile also seeds:

* three scenes — **Soak Cut** (test pattern + title), **Soak Fade** (720p bars + title),
  **Soak Swipe** (display capture + bars), each with its own transition;
* `record.vertical_too = true`, so the engine composes the vertical canvas and writes a
  `-vertical` companion file (both canvases);
* hotkeys for record, replay toggle, save replay, stream and the seeded scenes/source (the chords
  live in `$script:Hotkeys`, seed and presses read the same table);
* the recording folder, a 1080p60 libx264 recording encoder (the shipping default).

`-RecordVia remote|hotkey|alternate` selects the recording path; the default is `hotkey` (above).
If the remote command channel is unavailable (DLL missing, bind failure), the harness reports the
scene/source actions as UNMEASURED and keeps using the hotkey; it does not pretend they ran.

What it cannot drive, stated rather than hidden:

* **Transitions through the remote.** Neither shell implements `SetCurrentSceneTransition`
  (`204`/`205`). The seeded per-scene overrides are the transitions that actually play; the report
  counts the engine perf windows that name the `scene transition` main-canvas reason.
* **Studio mode.** Only the Qt shell has a startup hook for it (`-Shell qt -StudioMode`); the
  classic app has none, and a `-StudioMode` request for it is noted and ignored.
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
* the engine `perf:` line (engine fps, that window's `missed`) from the log;
* the remote `GetStats` fields (`activeFps`, `renderSkippedFrames`, `averageFrameRenderTime`,
  `outputSkippedFrames`) — both shells answer this;
* for the Qt shell, the `[shared-preview-stats]` / `[preview-stats]` lines (path, fps, frame
  counter, childFPS, uiMaxGap); the classic app writes no such line, so those columns are blank
  for it (an honest blank, not zero);
* cumulative log counters (below).

The engine log is read from `FERROUS_LOG_DIR` (`<out>\engine`) **or** the app's config dir
(`<out>\config`), whichever has the newest `ferrous-studio.log`: the engine's own logger writes the
latter for the classic app, which ignores `FERROUS_LOG_DIR`. A missing log is not a silent pass — the
drift and audio-drop gates report UNMEASURED when there is no `output stop:` line at all.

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
| `recording duration` | every probed file within ±5 % of `-RecordSeconds` | `ffprobe` `format.duration`; a container is the longest stream, in practice the **audio**. UNMEASURED if ffprobe is missing |
| `recording video span` | every probed file's **last video packet timestamp** within ±5 % of `-RecordSeconds` | the picture's own length; catches a recording whose audio is intact and whose video lost seconds (the 20 s → 9.7 s class). UNMEASURED if ffprobe is missing |
| `recording drift` | every stop's `drift_ms` within `-MaxRecordDriftMs` (150 ms) | read from the engine's `output stop:` line, not ffprobe: video timeline minus audio at the stop. The stop sequence itself leaves the audio up to one writer poll longer than the video, hence the small negative bias |
| `recording audio drops` | 0 | 10 ms mixer chunks the output could not consume (its ~2 s subscriber queue was full). The file keeps time — the gap is silence — so this is the only field that shows the output fell behind |
| `recording stream count` | 1 video + 1 audio per file (or video-only with `-AllowVideoOnly`) | UNMEASURED if ffprobe is missing |
| `replay clips` | one clip per requested save per canvas (`-ReplaySaves` × (1 or 2)) | hotkey-driven; two saves inside one second must be two files, so a count below the expectation is exactly the old overwrite bug. N/A with `-ReplayPreset off` |
| `replay save` | every clip > 1.5 s with a video stream | per-clip durations are in the measured column and the `## Replay clips` table; the ring's history length is the expected size |
| `stream received (loopback)` | FLV exists, duration within 5 % of the streaming window, 1 video + 1 audio | only with `-StreamPreset loopback` |
| `scene switching drove the shell` | ≥ 80 % of cycles switched scene via the remote | UNMEASURED if the remote never connected |
| `source toggles drove the shell` | ≥ 80 % of cycles toggled a source via the remote | UNMEASURED if the remote never connected |
| `SetCurrentSceneTransition (remote)` | UNMEASURED by design | the Qt host answers 205; the seeded per-scene transition is the one that plays |

The 10-minute growth baseline means a **short validation run reports the growth gates as
UNMEASURED** (honest, not a manufactured pass). A full 2-hour run has ~1440 samples and a real
baseline.

## 4. Replay soak (`-ReplayPreset soak`, the default)

Replay is the one output the *Qt* remote cannot drive (its host implements no replay request), so it
is driven entirely through the app's **global hotkeys**: `Ctrl+Alt+Shift+F11` toggles the buffer and
`Ctrl+Alt+Shift+F10` saves. On the first non-record cycle the harness:

1. starts the buffer, then waits `-ReplaySeconds` + 3 s so the ring is full;
2. presses **Save twice in the same wall-clock second** — the case that used to give both saves the
   same file name, so the second replaced the first;
3. waits `-ReplaySeconds` + 4 s, long enough for the segment muxer to wrap and reuse its oldest
   names, and presses Save again (this is the save that used to be able to read a name being
   rewritten);
4. waits for every expected clip (a muxer runs per save), stops the buffer, and probes each clip.

`-ReplaySeconds` defaults to 8: the ring is `ceil(seconds/2) + 3` two-second segments, so it wraps
every ~14 s and a 3-cycle run sees a wrap inside the save window. `-ReplaySaves 3` is the minimum
(two in one second + one after the wrap) and more saves are spaced a second apart.

Seeded: `replay.vertical_too = true`, so every save writes a main and a `(vertical)` clip (2 files
per save) — the vertical companion replay is covered too. The clips are `Replay <epoch>.<ext>` and
`Replay <epoch> (2).<ext>` in the recording folder; the harness does not rename or move them.

**Measured 2026-12-08, classic shell, 3 cycles** (`-Minutes 3 -WarmupSeconds 40 -CycleSeconds 45
-RecordSeconds 12 -RecordEveryCycles 2 -ReplaySeconds 8 -ReplaySaves 3 -Keep`,
`D:\soak\soak-classic-3c-b`): 6/6 clips, `Replay 1796710224.mp4` and `Replay 1796710224 (2).mp4`
from the same second plus `Replay 1796710236.mp4` after the wrap, each with its vertical twin, all
8.02–8.03 s with 1 video + 1 audio stream. Both recording cycles were 4/4 files inside 3.8 %, drift
79 ms, 0 audio drops.

A second run of the same script overlapped another lane's `cargo build` and **failed the recording
gates as designed** (`skipped=265`, 121 audio drops, drift out of bounds) while its replay gates
still passed — evidence the gates are load-sensitive, not decorative. That run is kept in
`D:\soak\soak-classic-3c-c`.

## 5. What good looks like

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

## 6. Artifacts and cleanup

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

## 7. Commands

### Build tree

```powershell
# the shipping app, two hours, full evidence (default: -Shell classic)
pwsh -File tools/soak-app.ps1 -Minutes 120 -Keep

# two hours, compared to the last accepted run; the verdict is appended to soak.md
pwsh -File tools/soak-app.ps1 -Minutes 120 -CompareTo "D:\soak\accepted\soak.json" -Keep

# compare several runs afterwards (the first is the baseline when -Baseline is omitted)
pwsh -File tools/soak-compare.ps1 `
  -Baseline "D:\soak\accepted\soak.json" `
  -Path "D:\soak\run-1\soak.json,D:\soak\run-2\soak.json" `
  -OutJson "D:\soak\compare.json" -Markdown "D:\soak\compare.md"

# a 3-minute proof run with record + replay (this is the retarget evidence)
pwsh -File tools/soak-app.ps1 -Minutes 3 -WarmupSeconds 40 -CycleSeconds 45 -RecordSeconds 12 `
  -RecordEveryCycles 2 -ReplaySeconds 8 -ReplaySaves 3 -Keep -OutDir D:\soak\soak-classic-3c

# the same cycle against the Qt shell (parity work only)
pwsh -File tools/soak-app.ps1 -Shell qt -Minutes 120 -Keep
```

`-Exe` defaults to `target\release\ferrous.exe` for `-Shell classic` and
`ui-qt\build\ferrous_qt.exe` for `-Shell qt`; `-Exe <path>` overrides. Nothing falls back silently:
a missing exe is a launch FAIL (exit 1). The harness runs the exe from its own directory (where its
DLLs/plugins are staged), not from the repo root.

### Packaged payload

```powershell
pwsh -File tools/soak-app.ps1 `
  -Shell qt -Exe "D:\FerrousStudio-Pins\2026-12-08-dogfood\FerrousStudio-Qt\ferrous_qt.exe" `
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
the session. It is the convention in `docs/archive/wip/perf/STREAM-PROBE.md`; there is no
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

## 8. Prerequisites and failure modes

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

## 9. Exit codes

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

## 10. Honest limits

* **No second machine and no real network.** Link over a real NIC, a second PC's ingest, NAT,
  firewalls, TLS, a service's auth and a CDN are out of reach. `-StreamPreset loopback` is a local
  receiver, not a service. The Link loopback soak is `tools/soak-link.ps1`.
* **No real stream key.** Nothing here can prove a service accepted the stream; only the service's
  dashboard can. Do not put a production key in a soak.
* **Projects and Soundboard are not addressable** over the remote protocol. They are not driven.
* **Transitions are seeded, not switched remotely.** Neither shell implements
  `SetCurrentSceneTransition`; the per-scene overrides are the kinds that play. Rotating kinds
  mid-run would need a UI/Settings action or a new request, not a harness change.
* **Studio mode is Qt-only** (`-Shell qt -StudioMode`); the classic app has no startup hook for it.
* **The classic shell writes no preview-stats line.** The `[shared-preview-stats]` columns
  (`PreviewFps`, `PreviewFrames`, `ChildFps`, `uiMaxGap`) are blank for `-Shell classic`; the engine
  `perf:` fps and the remote `GetStats` fields are still sampled. A blank is not a zero.
* **Qt has no replay requests**, so the replay soak is hotkey-driven for both shells; on the Qt
  shell the buffer is started/saved through the same hotkeys the user presses.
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

## 11. Evidence for this harness

**Retargeted to the classic app and proven with a real run (2026-12-08).** `D:\soak\soak-classic-3c-b`
is the report: `target\release\ferrous.exe` (the shipping shell), 3 cycles,
`-Minutes 3 -WarmupSeconds 40 -CycleSeconds 45 -RecordSeconds 12 -RecordEveryCycles 2
-ReplaySeconds 8 -ReplaySaves 3`. Every gate PASS or UNMEASURED (the 10-minute growth baseline and
`SetCurrentSceneTransition`); replay 6/6 clips, two named `Replay <epoch>.mp4` / `Replay <epoch>
(2).mp4` from the same second, all 8.02–8.03 s; recording 4/4 files inside 3.8 %, drift 79 ms,
0 audio drops. A second run (`soak-classic-3c-c`) overlapped another lane's `cargo build` and failed
the recording gates as designed (265 skipped frames, 121 dropped audio chunks) — the harness is not
decorative.

Things fixed while retargeting, so the next reader knows why the code looks like it does:

* the classic app's library root is `FERROUS_CONFIG_DIR`, not the Qt profile store — the seed now
  goes to whichever root the chosen shell reads (`$script:LibraryDir`);
* the classic app ignores `FERROUS_LOG_DIR` and writes `ferrous-studio.log` into its config dir —
  `Get-EngineLogPath` reads the newest of the two (this was why drift/audio-drop gates were
  UNMEASURED and the log-health gates passed vacuously);
* `setup` was added whenever no check had been recorded yet, which is *always* the case before
  `Evaluate-Gates` — every successful run carried a spurious `setup FAIL`. It now fires only when
  the app never launched (`$script:AppId -le 0`).

Earlier validation (while the owner held the single-instance lock) is kept below:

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
