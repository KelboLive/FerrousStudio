# Idle probe — the classic app, and the price of a moving mouse

`tools/idle-probe.ps1` is the measurement behind `docs/archive/POLISH-LEDGER.md` §3 (Idle) and §1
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

### The window the sweep uses

`Process.MainWindowHandle` resolves to the tray wrapper's hidden message window (0x0 client), which
is why earlier sweeps parked the cursor at (0,0) and never crossed the UI.
`tools/lib/window.ps1` enumerates the process's top-level windows, keeps the visible ones with a
non-empty client rect, prefers the exact title `Ferrous Studio` and otherwise takes the largest.
`idle-probe.ps1`, `hover-probe.ps1` and `cursor-probe.ps1` all dot-source it and call
`Wait-FerrousTopWindow`; a 0x0 client is a **FAIL** (exit 2), never a silent sweep over nothing
(`cursor-probe`/`hover-probe` stop at setup if no real window is found).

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

## Measured result (2026-12-08, 1440x860 client, 20 s phases)

`UI redraws/s` is the app log's `UI redraws:` line over the sample window.

| scene (profile) | idle-closed GPU | idle-open GPU | mouse-sweep GPU | open - closed | sweep - open | idle-open redraws/s |
|---|---|---|---|---|---|---|
| static (all items removed) | 0.20 % | **0.14 %** | 13.25 % | -0.06 pp | **+13.11 pp** | 1.0 |
| display capture | 0.12 % | 11.85 % | 19.76 % | +11.73 pp | +7.91 pp | 30.0 |
| browser (local animated page) | 0.14 % | 9.03 % | 14.71 % | +8.88 pp | +5.68 pp | 30.0 |

The static row is the preview's own idle cost after the repaint gate: a still scene publishes an
identical ring at the preview rate, so the ring serial alone is not a change signal; the shell
compares it only while the shown scene can animate (capture, media, browser, test pattern, plugin,
Link, or a nested scene containing one) and otherwise keeps a 1 Hz floor. A live scene keeps the
preview's rate by design, so `idle-open` stays at 9–12 % when a source is moving and
`UI redraws/s` is 30. A full-window pointer sweep adds the hover cost shown in the last two columns
(50–55 redraws/s while the pointer moves).

The browser scene is a `browser` source on `http://127.0.0.1:47873/` (a locally served animated
page). This counter is the app's own pid: it covers the browser capture + compose + preview window,
while WebView2's render runs in a separate `msedgewebview2.exe` process and is not included.

## Gates and output

| Output | Contents |
|---|---|
| `<OutDir>\idle.json` | `ferrous.idle` v1: exe + SHA-256, plan, per-phase GPU/CPU/WS/log stats, deltas, gates, verdict |
| `<OutDir>\idle.md` | the same numbers as tables, the command, and the verdict line |
| `<OutDir>\samples.csv` | every 1 s sample, all phases (`phase,time,gpu_pct,gpu_max_engine_pct,gpu_engines,cpu_pct,ws_mb,dwm_gpu_pct`) |

Exit codes: `0` PASS, `1` WARN, `2` FAIL (a gate, including a 0x0 window client), `3` setup (exe
missing, counters unreadable, app died), `4` refused (another `ferrous.exe` or another probe holds
the lock).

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

- PowerShell parser: clean on `idle-probe.ps1`, `hover-probe.ps1`, `cursor-probe.ps1` and
  `lib/window.ps1`; `-DryRun` resolves the exe, timings and launch line and writes nothing.
- Window lookup: the helper finds the real 1440x860 `Ferrous Studio` client (the tray's 0x0 message
  window is excluded); the `window client` gate reads `closed 1440x860, open 1440x860,
  sweep 1440x860`.
- Three measured runs on 2026-12-08 (this table, `-Minutes 1`): static, display capture, browser.
  The pointer sweep reached 941–953 `SetCursorPos` calls/s and crossed the client rect; the pointer
  cost is reported as INFO.
- `hover-probe.ps1` with the shared helper: `window: 1440x860`, idle 6.90 % → hover 8.52 %
  (**+1.62 pp** mean) over the dwell points.
- `cursor-probe.ps1` with the shared helper: finds the window, monitor `0,0 2560x1392`, sweeps
  `2280,20 260x260` at 200 calls/s; the run reported the profile's expected setup failure because the
  active scene uses a WGC Display Capture and the probe needs a DXGI source.
- `-SelfTest` unchanged: the GPU Engine category is present, this PowerShell pid reads 0 engines /
  0.00 %, DWM is the positive control, and the profile clone takes `preview_enabled=false`.

## Correction (2026-12-08): the per-engine counter is not a share of the GPU

Every percentage in this file was read from `GPU Engine(*)\Utilization Percentage`, which on D3D12 is a
**scheduling** counter, not card utilisation. Measured together, same run, same window, **0 of 2,736
samples discarded**:

| phase | per-engine counter | whole-GPU (`nvidia-smi`) |
|---|---|---|
| idle, preview closed | 0.18 % | **0.00 %** |
| idle, preview open | 41.66 % | **2.10 %** |
| pointer sweep | 56.13 % | **2.42 %** (+0.32 pp) |
| maximised, live preview | - | **4.0 %** |

So the app's real cost with a live preview is **~2 % windowed and ~4 % maximised**, and the 9.84 % /
11.85 % / 14.44 % / 49 % figures are **superseded** - they are not percentages of the card. The
*relative* comparisons they were used for (preview off vs on, still vs live, sweep vs idle) remain
directionally valid because both sides came from the same counter.

`tools/lib/gpu.ps1` now: reads one `PerformanceCounter` per instance with the instance set
re-enumerated every sample, validates each sample (provider rejection, delta window < 0.2 s, value
outside 0..100), **fails a run that discards more than 5 %**, and reports whole-GPU beside it with the
process list. A probe that cannot measure no longer passes.
