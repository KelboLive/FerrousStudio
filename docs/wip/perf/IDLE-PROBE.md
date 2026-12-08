# Idle probe — the classic app, and the price of a moving mouse

`tools/idle-probe.ps1` is the measurement behind `docs/POLISH-LEDGER.md` §3 (Idle) and §1
(pointer path). It runs the shipping egui app (`target\release\ferrous.exe`) three times, once with
the live preview off, once with it on, and once with the cursor driven across the window, and
writes per-phase GPU/CPU/working-set numbers plus the two deltas.

The question it answers is narrow on purpose: **with nothing happening, does the app hold 0.0 % of
the GPU, and what does the 1000 Hz pointer path add?**

## Phases

| Phase | What runs | Settle | Sample |
|---|---|---|---|
| `idle-closed` | the app, live preview off, pointer parked off the window | 20 s | 20 s |
| `idle-open` | the same profile, live preview on (the app default), pointer parked | 20 s | 20 s |
| `mouse-sweep` | **the same `idle-open` process**, cursor driven over its client rect at ~1000 Hz | none | 20 s |

`mouse-sweep` deliberately reuses the `idle-open` window: the pair is measured in one process, so
the delta is the pointer and not a second launch. The process is closed after the sweep.

### "preview closed" has no CLI flag

`app/src/main.rs` understands only `--scan-vst3`. There is no command-line switch for the preview or
the dock layout, and `Layout::ensure_preview` puts a canvas back whenever none is open, so a dock
cannot be launched closed. The app's own switch is **Settings → Show the live preview**
(`ui.preview_enabled` in the active profile), which `sync_preview_config` turns into
`PreviewConfig { enabled: false }`: no preview target, no compose, nothing to re-read or upload.

The tool therefore:

1. copies the active profile and scene collections into `<OutDir>\config\<phase>`;
2. sets `ui.preview_enabled` (false / true) plus `setup_done` and `tour_done` in that copy, so the
   first-run wizard never draws during a measurement;
3. launches with `FERROUS_PERF_LOG=1` and `FERROUS_CONFIG_DIR=<OutDir>\config\<phase>`.

The operator's `%APPDATA%\Ferrous Studio` is never written. Both idle phases see the same scene, so
the only difference between `idle-closed` and `idle-open` is the preview switch. The cloned configs
contain the profile (stream key included) and are deleted unless `-Keep`.

## Counters

Per 1 s sample:

- **GPU** — every `\GPU Engine(*)\Utilization Percentage` instance whose `pid_<n>` matches, read one
  `PerformanceCounter` per instance path and **summed** (the method that showed 3.9 % against 0.0 %;
  the busiest single engine and the engine count are also recorded). DWM's sum is recorded as
  context: a moving mouse wakes DWM too.
- **CPU %** — `TotalProcessorTime` delta over the sample divided by the wall time and the logical
  processor count.
- **Working set** — MB.
- **App log** (`FERROUS_PERF_LOG=1`, set for all three phases) — the 5 s lines appended during the
  sample window only: `UI redraws: N/s`, `program preview: N uploads/s, N MB/s`, `perf: N fps`,
  `main canvas rendered N%`, `compose passes N` and `readbacks N (bgra N)` from `pipe/frame`.

The log columns matter as much as the counters:

- **0 `UI redraws` lines** during a phase means the UI drew nothing for 5 s or more (the line is only
  emitted from `update()`). That is what "idle stays idle" looks like in the log.
- **0 `perf:` lines** means nothing was composed — with the preview off and no outputs running, the
  engine stays asleep.
- `readbacks`/`preview uploads/s` show whether the preview is being read back and re-uploaded, which
  is the §1 finding.

## Expected result

```
idle-closed  GPU 0.0 %   (gate: mean <= 0.25 % PASS, <= 1.0 % WARN, above FAIL)
idle-open    GPU the preview's cost (scene dependent; a static scene can also be ~0)
mouse-sweep  GPU idle-open + the pointer cost (the reported spike was 3.9 % vs 0.0 %)
```

`idle-open - idle-closed` is the preview's price; `mouse-sweep - idle-open` is the pointer's. Both
are reported in `idle.json`/`idle.md` and neither is gated (the pointer finding is open; the tool
must be able to show it without failing its own run).

The preview cost in `idle-open` depends on the scene. With a display-capture source and the preview
showing a live picture it is real; with an empty scene the canvas is a black rectangle and both idle
means can be near 0. For the ledger's 3.9 % number, run it against a profile whose scene has a live
source. The counter path itself is verified independently by `-SelfTest` (this PowerShell process
reads 0 engines / 0.00 %, DWM reads 48 engines / ~0.6 % on this PC).

## Gates and output

| Output | Contents |
|---|---|
| `<OutDir>\idle.json` | `ferrous.idle` v1: exe + SHA-256, plan, per-phase GPU/CPU/WS/log stats, deltas, gates, verdict |
| `<OutDir>\idle.md` | the same numbers as tables, the command, and the verdict line |
| `<OutDir>\samples.csv` | every 1 s sample, all phases (`phase,time,gpu_pct,gpu_max_engine_pct,gpu_engines,cpu_pct,ws_mb,dwm_gpu_pct`) |

Exit codes: `0` PASS, `1` WARN, `2` FAIL (a gate), `3` setup (exe missing, no window, counters
unreadable, app died), `4` refused (another `ferrous.exe` or another probe holds the lock).

The tool refuses to start while another `ferrous.exe` is live: a second instance draws on the same
GPU and its window would confuse the per-process/foreground reading. Close other GPU-heavy apps
too; the app's own counter is per pid, but contention still moves the idle floor.

## Commands

```powershell
# the plan only: timings, the launch line, the gates; writes nothing
pwsh -File tools/idle-probe.ps1 -DryRun

# the measurement (close Ferrous first)
pwsh -File tools/idle-probe.ps1

# longer phases, a chosen binary, and keep the per-phase configs/logs
pwsh -File tools/idle-probe.ps1 -Minutes 2 -Exe "D:\FerrousStudio-Pins\1.1.6\ferrous.exe" -Keep

# prove the counter path and the profile rewrite without launching the app
pwsh -File tools/idle-probe.ps1 -SelfTest
```

`-Minutes` is the sampled time for all three phases together: the per-phase sample is
`Minutes * 60 / 3` (default 1 → 20 s each), so a default run is 20 s settle + 20 s sample twice,
20 s sweep, plus two launches (~2.5 min including startup). `-SettleSeconds` changes the settle,
`-OutDir` the artifact folder, `-ConfigDir` the profile to clone, `-Keep` the cloned configs.

## Validation state

- PowerShell parser: clean.
- `-DryRun`: resolves the exe (1.1.6, 67.5 MB), the timings and the launch line; writes nothing.
- `-SelfTest`: GPU Engine category present (483 instances), this PowerShell pid → 0 engines,
  0.00 %, DWM (positive control) → 48 engines, 0.45–0.73 % over two samples; the profile clone takes
  `preview_enabled=false` and the clone is deleted.
- The app run itself is the operator's: the display is held for other work, so the numbers above are
  from the counter self-test, not from a phase. Run the command in §Commands and the ledger row gets
  its before/after.
