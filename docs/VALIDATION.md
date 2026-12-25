# Validation: A/V soak and capture matrix

Two repeatable checks for the hardware validation queue:

| Tool | Answers |
|---|---|
| `tools/soak-av.ps1` | Does a long recording keep video and audio for the whole run, with no A/V drift and no missing frames? |
| `tools/capture-matrix.ps1` | What does the Ferrous process's GPU cost look like for WGC window capture vs DXGI display capture, and how much of it is the UI pointer/drag path? |

They reuse the existing diagnostics: `tools/gpu-watch.ps1`, `tools/gpu-probe.ps1`, `FERROUS_PERF_LOG`, and `FERROUS_CAPTURE_STATS`. They are not a replacement for in-game PresentMon frame-time runs or a human visual check. `tools/ui-snapshot.ps1` (see *Visual snapshots*) is the matching before/after evidence for the UI refresh.

## Workspace tests (release gate)

`cargo test --workspace` is the normal command and `tools/test-workspace.ps1` runs the same
tests, one `cargo test` per package with its own log, duration and timeout. It exists because
the shared `target` lock makes one whole-workspace invocation silent for ~20 minutes on this
machine, and because a single hung test otherwise kills the run without naming the package.
`-Package a,b` narrows it, `-NoBuild` skips the upfront build, `-TimeoutSeconds` defaults to
900. The summary lands in `<OutDir>\summary.csv` (default `%TEMP%\ferrous-workspace-sweep`).

Last full sweep (2026-12-04, HEAD `1daf3a8`): **1,471 passed, 0 failed, 28 ignored, 20.0 min**
across 49 packages. The four slow ones are the e2e suites: `ferrous-engine` 189 s,
`ferrous` 179 s, `ferrous-ffi` 169 s, `ferrous-capture` 81 s.

## Safety and isolation

Both scripts:

- copy `-ConfigDir` (default `%APPDATA%\Ferrous Studio`) into a fresh directory under `%TEMP%` when soaking the egui shell; the source profile is never written to;
- point `FERROUS_CONFIG_DIR`/`FERROUS_LOG_DIR` at a temp folder for the Qt shell (which reads no profile) and never write into `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` (soak only);
- replace the copied scene, recording folder, UI flags and hotkeys in the egui profile, so the test cannot stream, link, update or touch the user's real profile;
- refuse to run while another Ferrous is open, unless `-AllowOtherFerrous` is passed. Even then, they stop **only the pid they started**;
- stop their own app in a `finally` path. `-Keep` on the soak keeps the temp config/artifacts; it does not leave the app running.

Use a release build for evidence (`target\release\ferrous.exe`, or `dist\Ferrous Studio.exe`). A debug build logs to stderr, not `ferrous-studio.log`; the matrix supports `-RedirectStderr` for that case, but a release build is the normal path.

Prerequisites:

- Windows with a real GPU and an interactive desktop (not a service/headless session). Both tools need an interactive desktop: the soak starts/stops through a global hotkey, and the matrix injects a real pointer;
- `ffprobe` and `ffmpeg` in `PATH` or in `dist\`;
- for the Qt shell: its Qt runtime must be resolvable. A raw `ui-qt\build\ferrous_qt.exe` needs `D:\Qt\6.8.3\msvc2022_64\bin` on `PATH` (the QML Dialogs plugin loads `Qt6QuickDialogs2.dll` from there), or use a `windeployqt`/`package-qt.ps1` staging folder;
- for the matrix: the primary display awake. DXGI Desktop Duplication delivers no frames while the panel is asleep; WGC does. `tools\dxgi-capture-check.ps1` wakes the display for the same reason;
- for the 2560x1440 @ 240 Hz baseline: close games and other GPU-heavy apps, leave preview on, and do not connect Link, record or stream during the matrix.

## A/V soak

```powershell
# 30 minutes, 1280x72030, software x264, output in %TEMP% (egui shell)
pwsh -File tools/soak-av.ps1

# Explicit build and output
pwsh -File tools/soak-av.ps1 -Exe .\target\release\ferrous.exe -Minutes 30 `
  -Output "$env:TEMP\ferrous-soak-1440p.mkv"

# 1440p60 with NVENC
pwsh -File tools/soak-av.ps1 -Exe .\target\release\ferrous.exe -Minutes 30 `
  -Width 2560 -Height 1440 -Fps 60 -Encoder hevc_nvenc -Preset p5

# Qt shell (auto-detects ferrous_qt; -Shell qt is optional)
pwsh -File tools/soak-av.ps1 -Shell qt -Exe .\ui-qt\build\ferrous_qt.exe -Minutes 30

# Short smoke run (30 s; -Minutes accepts fractions)
pwsh -File tools/soak-av.ps1 -Shell qt -Exe .\ui-qt\build\ferrous_qt.exe -Minutes 0.5

# Keep the temp config and logs for a failure report
pwsh -File tools/soak-av.ps1 -Minutes 30 -Keep

# Prepare the isolated config only
pwsh -File tools/soak-av.ps1 -DryRun -Minutes 1

# Check prerequisites only (no launch, no recording)
pwsh -File tools/soak-av.ps1 -SelfTest
pwsh -File tools/soak-av.ps1 -SelfTest -Shell qt -Exe .\ui-qt\build\ferrous_qt.exe
```

### Shells: `-Shell auto|qt|egui`

`-Shell auto` (default) picks `qt` when the `-Exe` name is/contains `ferrous_qt` (or a `ferrous_qt.exe` sits next to it); otherwise `egui`.

The two shells do not read settings the same way:

- **egui** copies `-ConfigDir` (default `%APPDATA%\Ferrous Studio`) into `%TEMP%`, writes `profiles\Default.json` + `collections\Default.json`, and installs `-Hotkey` as the profile's `toggle_recording` binding.
- **qt** does **not** read a profile, `active.json` or `settings.json` at startup. `EngineBridge` starts the engine with the compiled `Settings::default()` and applies `ferrous_engine_settings_json` back, so the soak uses the engine defaults: the default **Scene / Display Capture** source (desktop + mic audio), 1920x1080@60, libx264 quality 20, **MKV**, folder = the engine's default recording folder (the Windows **Videos** known folder), filename = the default `%Y-%m-%d %H-%M-%S` pattern. Nothing is written into `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` (that folder holds the shell's dock layout and WebView2 profile, not recording settings). `FERROUS_CONFIG_DIR` (preset store) and `FERROUS_LOG_DIR` (engine log) point at the temp work folder instead.
- Because the Qt file name is not predictable, the script snapshots the recording folder before launch and treats any new `*.mkv`/`*.mp4` as this run's file, then moves it to `-Output`. `-RecordFolder` overrides the folder to poll; the Qt shell itself always uses its engine default.

What it does:

1. For egui: copies the config and writes a deterministic scene (generated 10 s `testsrc2` + 440 Hz Media source, or a Test Pattern and the mixer's silent audio track if `ffmpeg` is unavailable). For qt: gives the engine defaults above.
2. Makes the recording settings shell-appropriate (egui profile copy; qt engine defaults) and uses one global hotkey (`-Hotkey`, default `Ctrl+Alt+Shift+F12`; the Qt shell registers this as its built-in `toggle_recording` chord when `settings.hotkeys` has no recording binding).
3. Launches the build, waits for its window, lets the engine/hotkeys settle, and starts recording through the same global hotkey a user would press. It does not click a UI button.
4. Records for `-Minutes`, stops with the same hotkey, and closes the app if finalisation did not happen. If the app exits during startup or recording the run stops with status 1; if the hotkey never starts a file, or the file stays at 0 bytes, it exits 5.
5. Probes the file with `ffprobe` and writes `<output>.report.txt`.

`-Output`'s extension chooses the container: `.mkv` (default), `.mp4`, `.mov`, `.ts`, `.flv`. Existing files are refused unless `-Force` is passed. The Qt shell always writes its engine-default container (MKV); if that differs from `-Output`, the script follows the real file and reports the adjusted path. `-Minimize` starts the test window minimised (recording continues) for a shared desktop. The soak records by default at 1280x72030 (egui) or the engine defaults (qt) with `libx264 veryfast` so a half-hour run does not need a separate disk; raise `-Width/-Height/-Fps/-Encoder` for a full-quality egui soak. The point of this test is timing and muxing, not encoder quality.

### Self-test

`-SelfTest` launches nothing and records nothing. It prints one line per prerequisite and exits 0 only when every hard check passes:

- the `-Exe` exists (and prints the detected shell);
- `ffprobe` is in `PATH` or `dist\`;
- `-Hotkey` parses to a supported chord (F1-F12, A-Z, 0-9 + Ctrl/Alt/Shift);
- qt: `ferrous_ffi.dll` and `ferrous_hotkeys_ffi.dll` sit next to the exe, and the record folder resolves (exists, or its parent does);
- egui: the source `profiles\Default.json` exists (a warning, because a fresh profile is written if it does not);
- `-Output`'s extension is supported.

`ffmpeg` and "another Ferrous is already running" are warnings, not failures.

### Pass criteria

A run passes only when all of these hold (the script exits 0 only then):

- the app started, the global hotkey started and stopped a recording, and the file exists with size > 0;
- `ffprobe` reads the container and finds a video stream;
- the video duration is within `-DurationToleranceSec` of the measured start-to-stop window;
- `abs(video duration - audio duration)` is within `-AvDeltaSec` (a video-only file fails unless `-AllowVideoOnly`);
- missing frames are within `-MaxMissingPct` (`-FailOnGaps` additionally rejects PTS holes).

The Qt defaults exercise a real Display Capture + desktop audio path, so its numbers are the shell's defaults, not the deterministic egui test card; for a 30-minute soak the thresholds are the same.

### Thresholds and exit codes

| Setting | Default | Meaning |
|---|---|---|
| `-AvDeltaSec` | 0.5 s | Fails when `abs(video duration - audio duration)` is above this. |
| `-DurationToleranceSec` | 2.0 s | The file may be this much shorter than the measured start-to-stop window. |
| `-MaxMissingPct` | 0.1 % | Fails when expected frames (`duration x fps`) minus packet count is above this. `0` disables the gate. |
| `-FailOnGaps` | off | Also fail on any PTS gap larger than 1.5 frame intervals. Off because some hardware encoders legitimately use VFR. |
| `-AllowVideoOnly` | off | Accept a file with no audio stream. |

The report shows:

- container duration, video duration/fps/frame count, audio duration;
- video and audio start/end PTS, A/V duration delta, and start offset;
- file size, expected frames, missing frames, PTS gap count and largest gap;
- the measured wall-clock recording window and the verdict.

Exit codes:

| Code | Meaning |
|---|---|
| 0 | Pass |
| 1 | Setup/launch error (bad exe/config/output, another Ferrous, no window) |
| 2 | Recording shorter than the measured window beyond tolerance |
| 3 | A/V duration delta above `-AvDeltaSec` |
| 4 | Missing frames above `-MaxMissingPct`, or a gated PTS gap |
| 5 | Recording never appeared, stayed at 0 bytes, no audio stream (without `-AllowVideoOnly`), or the file is missing after stop |
| 6 | `ffprobe` could not read the recording |
| 7 | `-DeviceLoss` verification failed (hook never fired, a segment is missing/unreadable, the sum is short, a failed segment was rewritten, an `ffmpeg.exe` orphan remains, or the app did not exit 0) |

A/V duration delta is not the same as lip-sync offset: it compares the two stream lengths. The report also gives the start offset, which should be near zero. A file may have a small duration delta from AAC frame padding and still be in sync; 0.5 s is deliberately generous for a 30-minute soak, so a larger figure is a real muxing/timestamp problem.

### Soak through device losses

The normal soak proves timing on a healthy GPU. This mode destroys the compositor's GPU device while the recording is running, using the debug hook from `docs/DEVICE-OWNERSHIP.md` §5, and then verifies every segment the output rolled.

```powershell
# Debug build first (the hook is compiled only with debug_assertions)
cargo build -p ferrous

# 3 minutes, device destroyed on render frame 300 and every 600 frames after it
pwsh -File tools/soak-av.ps1 -Minutes 3 -DeviceLoss "300,600"

# 2 minutes at 60 fps: about 4 s in, then every 8 s
pwsh -File tools/soak-av.ps1 -Minutes 2 -DeviceLoss "240,480" -Fps 60

# Explicit binary / self-test (nothing is launched)
pwsh -File tools/soak-av.ps1 -Minutes 3 -DeviceLoss "300,600" -Exe .\target\debug\ferrous.exe
pwsh -File tools/soak-av.ps1 -SelfTest -DeviceLoss "300,600"
```

At 30 fps, `300,600` is about 10 s in and every 20 s; at 60 fps it is about 5 s and every 10 s. The mode sets `FERROUS_FORCE_DEVICE_LOSS=N[,M]` for the app and `FERROUS_REBUILD_STORM` so the designed cadence is not mistaken for a failing GPU (3 losses in 30 s would otherwise fall back to the CPU compositor). When `-Exe` is not given it uses `target\debug\ferrous.exe`; when `-Encoder` is not given it uses `h264_nvenc` with preset `p5`, because the in-process (zero-copy) path is the one that rolls a new segment per loss. `libx264` is an FFmpeg-process output: it keeps one file and repeats the last picture over the gap, so it does not produce `(recovered)` segments.

The hook is `debug_assertions`-only and the mode is egui-only. There is no Debug Qt shell with staged debug `ferrous_ffi.dll`, so `-Shell qt -DeviceLoss` is refused rather than claiming coverage it cannot deliver. For the same reason a release `ferrous.exe` is refused before launch: its GUI subsystem and missing hook are detected, not assumed.

**Expected segment pattern.** The base recording is `name.mkv`. If a loss kills the in-process encoder, M3 retires that file untouched and starts the next one beside it:

```text
name.mkv
name (recovered).mkv
name (recovered 2).mkv
...
```

A loss that happens while the compositor is being rebuilt can produce a shorter segment; the next one starts on a keyframe. The failed file is never appended to, renamed or overwritten. If the shell's *Join* action has run, `name (joined).mkv` also exists; it is not a segment and is not counted in the sum.

**Pass criteria** (exit 0; anything below fails with exit 7):

- the binary is a debug build, the hook string is in it, and the app exits 0;
- the hook fired at least once, the renderer was the GPU (not the CPU compositor), and at least one loss happened while recording;
- every segment, including `(recovered N)`, parses with `ffprobe` and has a video **and** audio stream (the mode always requires audio; `-AllowVideoOnly` does not relax it);
- the sum of the segment durations is at least `measured wall time - 5 s x losses - DurationToleranceSec` (the 5 s is the maximum last-picture repeat per rebuild);
- every SHA-256 captured when a segment was retired is unchanged at the end (no later loss rewrote a failed file);
- no `ffmpeg.exe` started by this run remains after the app stops;
- if `name (joined).mkv` exists, it parses and has video and audio too.

The report gives per-segment frames, duration and worst PTS gap, the segment sum against the wall clock and the repeat budget, the hook/recovery lines with frame numbers, the hash checks, the exit code and which file to keep (the joined file if present, otherwise every segment in order). The isolated config and the debug stderr log are kept on success as evidence; the log is where the forced-loss and `Recording recovered` lines come from.

*Measurement status: pending a quiet machine; the 2-minute `240,480` run has not been taken yet.*

**What it does not prove.** A forced `Device::destroy()` is not a real TDR: it exercises the lost-callback, the rebuild, the output supervisor and M3's segment naming, but not a driver timeout, a hung GPU or a reset caused by another process. It only covers the encoder that was selected (the default run proves the in-process NVENC path; `libx264` only proves the one-file FFmpeg-process bridge). It does not cover the Qt shell, AMD/Intel zero-copy, the vertical canvas, or whether audio is gap-free across the loss: the sum is a duration check, not a listen test. Windows' real device-loss behaviour still needs the manual sleep/wake and disable/enable-GPU block in the hardware validation day.

## Capture matrix

```powershell
# Both sources, 20 s per phase (use -Seconds 60 for the published baseline)
pwsh -File tools/capture-matrix.ps1 -Seconds 60 `
  -Output "$env:TEMP\ferrous-capture-matrix.csv"

# One source
pwsh -File tools/capture-matrix.ps1 -Source wgc -Seconds 60
pwsh -File tools/capture-matrix.ps1 -Source dxgi -Seconds 60

# Existing scene file(s): the base name becomes the source label
pwsh -File tools/capture-matrix.ps1 -Scene .\scene-wgc.json, .\scene-dxgi.json -Seconds 60

# Debug build: stderr is the app log
pwsh -File tools/capture-matrix.ps1 -Exe .\target\debug\ferrous.exe -RedirectStderr -Seconds 20

# Prepare configs only, or print the human procedure
pwsh -File tools/capture-matrix.ps1 -DryRun
pwsh -File tools/capture-matrix.ps1 -Manual
```

### What it measures

For each source it launches one isolated app, resizes the client to 1280x760, verifies the source is actually delivering frames, then runs four phases:

| Phase | Pointer |
|---|---|
| `outside_still` | parked outside the Ferrous window, no motion; the app stays foreground |
| `inside_still` | over the middle of the window, no motion |
| `inside_moving` | over the window, moved with real relative injection |
| `inside_drag` | left button held, moved the same way |

The generated sources are:

- **WGC window capture** of a borderless full-screen `testsrc2` stand-in. `tools\standin-1440p.ps1` is tried first; if its WinForms `Add-Type` is unavailable on the current PowerShell/.NET build, the matrix falls back to `ffplay` with the same title and 60 fps content.
- **DXGI display capture** of monitor 0 showing that stand-in.

The app is launched with `FERROUS_PERF_LOG=1` and `FERROUS_CAPTURE_STATS=1`. GPU figures come from `tools\gpu-watch.ps1`, which reads the per-pid `GPU Engine` counters (3D, Copy, Video Encode, Video Decode). Redraw rates come from the app's `UI redraws: N/s` line. Capture health comes from `capture:` / `dxgi capture:` and the `perf:` line's `pipe/frame` counters.

Pointer motion is **relative `SendInput`** (`MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE`), the path that reproduced the real-mouse cost in the pointer-repaint investigation. `SetCursorPos` is used nowhere; it produces no relative/raw motion and under-reports the problem. Absolute injection is used only to place the pointer at the start of a phase.

### CSV columns

| Column | Meaning |
|---|---|
| `source`, `scene`, `phase` | Which scene and pointer state |
| `seconds`, `samples` | Wall-clock phase length and GPU counter samples |
| `gpu3d_avg/min/max` | Ferrous 3D engine, per-pid, percent |
| `gpu_copy_avg`, `gpu_encode_avg`, `gpu_decode_avg` | Other per-pid engines; expect 0 on the capture path |
| `redraws_avg/min/max`, `redraw_samples` | App `UI redraws: N/s` lines inside the phase |
| `capture_path`, `capture_delivered`, `capture_accepted` | Delivery path and rates from `FERROUS_CAPTURE_STATS` |
| `capture_copies_per_frame` | WGC copies/frame; target **0** |
| `capture_dropped`, `capture_timeouts`, `capture_lost` | Capture health |
| `pipe_readbacks_per_frame` | `pipe/frame` readbacks; target **0** for GPU media |
| `pipe_canvas_copies_frame` | Canvas copies per frame |
| `damage_tiles_per_frame`, `damage_tiles_pct` | Damage tile planner: tiles per frame and % of canvas on damage-composed frames |
| `fallbacks_per_frame` | Frames that fell back to a full compose |
| `missed_frames_max` | Largest `missed` value in a 5 s perf window |

The script writes one CSV plus `<csv>.summary.txt`. If a source cannot be verified, it writes no rows for it, reports it as skipped and exits 2; if nothing at all could be measured it also writes `<csv>.manual.txt` with the human procedure. If the desktop is not interactive or pointer injection is blocked, it exits 3 with that manual file instead of inventing data. `-KeepRaw` keeps the per-phase `gpu-watch` CSVs; the isolated configs and logs are kept either way.

| Code | Meaning |
|---|---|
| 0 | All requested sources measured |
| 1 | Setup/launch error |
| 2 | One or more sources could not be measured; the measured rows are still written |
| 3 | Manual intervention required; no rows are invented |

### Reading the result

- Compare **within the same source**: `inside_moving - outside_still` is the pointer cost; `inside_drag - inside_moving` is the held-button extra.
- `outside_still` is not the UI idle floor when a capture source is loaded. It includes the capture path and the preview; an empty scene is needed to reproduce the ~1 % UI-only floor.
- WGC `capture_copies_per_frame` must be **0**. A nonzero value means the held/GPU publish path fell back to a copy.
- `pipe_readbacks_per_frame` must be **0** on the GPU media/preview path. A nonzero value means a frame is being read back to the CPU.
- `damage_tiles_pct` is only meaningful when `fallbacks_per_frame` is near zero. On a build or source that falls back to a full compose, the line shows 0 damage tiles and a high fallback count; do not read that as a 97 % damage cost.
- The counter is noisy at 20 s. Use 60 s per phase for a release figure, and treat differences under roughly one percentage point as unresolved.

## Expected values from the recent fixes

These are the reference points for the fixed build, on 2560x1440 @ 240 Hz, 60 fps canvas, preview on, no Link/record/stream, pointer still unless stated:

| Measurement | Expected | Notes |
|---|---|---|
| UI idle, empty scene | ~1 % 3D | ~1.0 % with the pointer still; ~1.6 % on the real 30 fps profile. |
| Pointer hover / jiggle | ~2–5 % 3D | 4.9 % at ~30 redraws/s in the handoff; the old behaviour was 9.9 % at ~60. |
| Click-drag | ~2–5 % 3D | 4.5 % at ~30 redraws/s after the relative-motion fix; 17 % before. |
| Damage tiles | ~2–3 % of the canvas | Only when the damage planner is engaged (`fallbacks` near 0). |
| WGC copies | **0** copies/frame | `held`/`gpu` publish path; `cpu` or a copy count is a regression. |
| GPU media readbacks | **0** readbacks/frame | `pipe/frame: ... readbacks 0.00`. |
| UI redraws, idle | app cap (30 fps) or less | A 60 fps idle redraw rate on a 30 fps cap means an extra timer or input-driven pass returned. |
| A/V soak | no missing frames, A/V delta ≤ 0.5 s | 30 minutes; video/audio start offset near zero. |

A capture source adds its own 3D cost (the matrix's `outside_still`), which is why the matrix compares phases and does not use the empty-scene 1 % figure as its pass line.

### Latest soak on the packaged build (2026-12-04)

Run with `tools/soak-av.ps1 -Shell qt -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe
-Minutes 30` - the shell with its own Qt runtime and the bundled `ffmpeg.exe` beside it, not a dev
build. This is the reference result for the beta candidate:

| Measurement | Result |
|---|---|
| Duration / fps | 1801.05 s / 60.000 |
| Frames | 108,063 of 108,063 expected, **0 missing (0.000 %)** |
| PTS gaps > 1.5 frame | **0** (largest 0.000 s) |
| A/V duration delta | **-0.101 s** (start offset 0.000 s) |
| Size | 108.52 MiB |
| Verdict | **PASS** |

The exe SHA-256 was `FB7C6C9511ACB5FCD70BC9CA3B8379D34855AEE79B8B426F1DFF846CC1EDCBE0`. Keep the
`.report.txt` beside the release; do not commit the recording.

## Visual snapshots

`tools/ui-snapshot.ps1` is the before/after evidence for the UI refresh. It does not launch the
shell: capture the screenshots first (the Qt shell's `--verify` mode writes
`ui-qt\build\verify\*.png`), copy them into a labelled snapshot, then diff two snapshots. It uses
`System.Drawing` from PowerShell, so there is no new dependency, and it writes only under
`target\ui-snapshots\`.

```powershell
# 1. Capture an existing evidence folder (read-only) as a named snapshot
pwsh -File tools\ui-snapshot.ps1 -Label before -From ui-qt\build\verify

# 2. After the UI change, capture again. -Force replaces an old label.
pwsh -File tools\ui-snapshot.ps1 -Label after -From ui-qt\build\verify -Force

# 3. Compare. Exit 0: every screen is identical or within 0.5 % of pixels.
pwsh -File tools\ui-snapshot.ps1 -Compare before after
pwsh -File tools\ui-snapshot.ps1 -Compare before after -Threshold 0
pwsh -File tools\ui-snapshot.ps1 -Compare before after -Mask "clock:0,0,320,40"

# Smoke test: a snapshot against itself must report identical and exit 0.
pwsh -File tools\ui-snapshot.ps1 -Compare before before
```

Output:

- `target\ui-snapshots\<label>\` holds copies of the source images plus `manifest.json` with each
  file's name, width, height, SHA-256 and timestamp, and the git commit/branch at capture time.
- `target\ui-snapshots\diff-<a>-<b>\` holds `composite-<screen>.png` (before | after),
  `diff-<screen>.png` (per-channel delta multiplied by `-Amplify`, default 4x), `summary.txt` and
  `summary.csv`.

Verdicts are heuristics; the composite and difference images are the evidence:

| Verdict | Meaning |
|---|---|
| `identical` | No pixel differs. |
| `colour` | Pixels differ, but the change is one solid recoloured region or the edge map stayed in place: same geometry, different palette/contrast. |
| `layout` | The changed mask moved or split into large separate regions, the edge map shifted, or the image dimensions differ. |
| `missing/extra` | The screenshot exists in only one snapshot, so no pixel comparison is possible. |

`ChangedPct` is over compared pixels (masks excluded); `MeanDelta` is the mean max-channel delta over
all compared pixels (0–255). `summary.csv` also gives `ChangedMeanDelta`, `MaxDelta`, the edge
overlap and the changed-region count so a borderline verdict can be checked. `-Threshold` (default
0.5 %) gates the exit code: a 10x10 change on a 1440x860 screen is about 0.01 % and passes at the
default, so use `-Threshold 0` when every pixel must match.

**Masks.** `-Mask x,y,w,h` (alias `-IgnoreRegion`) or `name:x,y,w,h` applies to every screen.
Separate several rectangles with `;` (each rectangle already uses commas), for example
`-Mask "clock:0,0,320,40;fps:1200,0,100,20"`, or pass a PowerShell array. Nothing is masked by
default: the `--verify` screenshots contain no live clock/fps and every pixel is compared. Use a
mask only for a known live element (for example a clock in a real capture) and record the rectangle
and the reason in the review. Masked pixels are painted dark purple with a magenta outline in the
difference image; the stored snapshots are never blurred or modified. There is no whole-image blur
option.

**Exit codes:** `0` all pairs identical or within `-Threshold`; `1` setup/usage error; `2` one or
more screens changed beyond `-Threshold`; `3` one or more pairs missing/extra (no verdict can be
trusted).

**Limit.** This compares pixels, not intent. A deliberate redesign (new spacing, type, colours) is
reported as a large diff and must be reviewed screen by screen; it cannot approve itself. It also
cannot catch a change that leaves pixels identical (a button wired to the wrong action, a
keyboard/focus regression), changes below `-Threshold`, screens that were not captured, or content
outside the screenshot (native child windows, animation frames, different DPI/font rendering on
another machine). A pass means "no unintended pixel change in the captured set", not "the UI works".

## Accessibility and DPI checklist (Qt shell)

Two parts: what `--verify` measures on this machine (repeatable, no hardware assumptions) and the
15-minute owner run on real hardware and a real screen reader. The automated half is evidence, not
approval: it cannot hear NVDA, cannot attach a high-contrast theme to the Windows compositor, and
cannot move a window between two monitors.

### A. What the automated cases prove (`--verify`, cases 330-348)

Run the block alone with `--verify --verify-from 330` (it is a contiguous case block inserted just
before the single `Qt.quit()` case; on this lane that quit is still case 311, so the block is reached
with `--verify-from` — in the merged tree it follows the OBS plugin UI cases and the quit). Cases
330-348 write `ui-qt\build\verify\340-a11y-focus-ring-*.png`, `343-a11y-125pct-1366x768.png`,
`344-a11y-settings-125pct.png`, `345-a11y-preflight-125pct.png`, `346-a11y-150pct-1366x768.png`,
`347-a11y-restored.png` and log one `[verify] a11y ...` line per assertion.

| # | Assertion | How it is measured | Result on this machine (2026-12-04) |
|---|---|---|---|
| 1 | Focus order is real and every stop is named | `a11yProbe.focusOrder()` walks `nextItemInFocusChain()` (the chain Tab uses) and reads each stop's `QAccessible` role and name | 140 stops, **0 unnamed**; the map is the table below |
| 2 | Tab advances through the same chain | 14 `Tab` key events through `QQuickWindow`, one `describeActive()` each | 15/15 stops named |
| 3 | Focus ring is visible in Graphite, Studio Glass and Broadcast | theme segment + Scenes row focused with `Qt.TabFocusReason`, 2 px ring read from the background, screenshot per theme | ring width **2 px**, `visualFocus` true, `340/341/342-*` |
| 4 | Escape closes every dialog | `Popup.closePolicy & CloseOnEscape` for Settings, Rename, Pre-flight, Diagnostics, OBS import, Setup, First run; then a real `Escape` key event into Rename, Settings, Diagnostics, Pre-flight, OBS import, Setup and First run | policies all true; **all seven closed** |
| 5 | Return accepts | real `Return` key event into Rename (name set to the current one, so the collection does not change) | closed, scene unchanged |
| 6 | A modal dialog is a focus trap, a dock is not | 40 `Tab` events with Settings modal; each focus item is mapped into the dialog's content item | **0 of 40 outside** |
| 7 | Page Up/Down in a scroll area | Settings → Advanced, the pane's scroll view focused, real `PageDown`/`PageUp` | `contentY` **0 → 136 → 0** |
| 8 | Values carry units for a screen reader | `Accessible.name`/`description` on faders, meters, preview, status bar | "Desktop Audio volume", "−6.0 dB, minus 60 to plus 6", "Master peak … dB", "Integrated loudness −23.0 LUFS", "Output resolution 1920 by 1080", "Preview 60 frames per second" |
| 9 | Dialog surfaces fit the work area | `FerrousDialog` clamps to the parent minus 48 px; body scrolls | at 1092×614: Settings **760×566**, Pre-flight **900×566** — both fit, content scrolls |
| 10 | KDDW floating rects stay on screen | float Stats, grow it to 3000×2000 with the raw resize helper, then clamp | grown **2580×1460 outside** → clamped to **2544×1376+8+8 inside** (1 rect changed) |
| 11 | Integer `font.pixelSize` only | CMake a11y lint (`a11y lint: fractional font.pixelSize literals`) | **0** |
| 12 | Token contrast, three themes, every text pair | live `Theme.contrastRatio()` over 29 pairs × 3 themes, selected/hover fills composited as painted, Glass measured over the brightest blob | **87 required pairs, 0 below 4.5** (table B2) |

**Work area evidence.**

| Case | Window | Dialogs | Verdict |
|---|---|---|---|
| 1366×768 at **125 %** (1092×614 logical) | 1092×614 — `343-a11y-125pct-1366x768.png` | Settings 760×566, Pre-flight 900×566, both inside and scrolling | usable |
| 1366×768 at **150 %** (911×512 logical) | 911×512 — `346-a11y-150pct-1366x768.png` | dialogs clamp the same way | usable with one caveat: the default dock split leaves the bottom row ~174 px, so the Properties empty-state body and the Performance table clip until the splitter is dragged or a dock is closed. The mixer and master now switch to a compact strip (`ChannelStrip.compactStrip`, `MixerPanel.shortPanel`) so the fader, dB and M/S/MON stay reachable. |
| 4K at 100 % | not measurable here (no 4K panel on this machine) | — | owner |

The 125 %/150 % rows are produced by lowering the window minimum to 720×480 and resizing, which is
exactly what `main.cpp` does on a screen whose work area is smaller than 1100×700; the numbers above
are the real rendered sizes (`captureRoot` logs `QSize`).

### B. Focus-order map (measured, Graphite, verify fixture)

Order is Qt's Tab chain: the same order a screen reader and a keyboard user get. Re-measured on the
dock-chrome build (cases 330–332: 140 stops, **0 unnamed**). Every dock's header now carries named
`Float <dock>` / `Close <dock>` title keys (24 px, Tab-focusable, focus ring, Return/Space) — they
are the keyboard path to Float/Close; the old rail `⋯` "Panel menu" is retired everywhere except
FiltersPanel (KI-26 resolved by the title keys). Layout/Stream live under "View and more", the theme
segment inside the Appearance popover.

| # | Stop | Role | Announced as |
|---|---|---|---|
| 0 | command palette | Button | "Command palette" |
| 1-2 | Record, View and more | Button | "Record", "View and more" |
| 3-4 | Preview title keys | Button ×2 | "Float Preview", "Close Preview" |
| 5-9 | Preview canvas tabs | PageTab ×5 | "Horizontal canvas", "Vertical canvas", "Studio frame: program and the vertical target", "Program frame only", "Vertical guide over the program" |
| 10-11 | overlay combo, Popup (verify fixtures) | ComboBox, Button | "Overlay: take 01", "Popup" |
| 12-13 | overlay toggles | CheckBox ×2 | "Safe area guides", "Rule-of-thirds grid" |
| 14-15 | Scenes title keys | Button ×2 | "Float Scenes", "Close Scenes" |
| 16-17 | Add scene, Rename scene | Button | "Add scene", "Rename scene" |
| 18 | Scenes list | List | "Scenes, 1 items" |
| 19 | transition control (disabled until Studio Mode; owner decision D1) | Button | "Configure transition?" |
| 20-21 | Sources title keys | Button ×2 | "Float Sources", "Close Sources" |
| 22-24 | Add / Remove / Rename source | Button ×3 | "Add source", "Remove source", "Rename source" |
| 25 | Sources list | List | "Sources, 2 items" |
| 26-27 | Stats title keys | Button ×2 | "Float Stats", "Close Stats" |
| 28-29 | Choose statistics, Stats pane | Button, Pane | "Choose statistics", "Stats" |
| 30-31 | Mixer title keys | Button ×2 | "Float Mixer", "Close Mixer" |
| 32-33 | Audio devices, Reset | Button | "Audio devices", "Reset" |
| 34-47 | per channel (Desktop Audio, Mic/Aux, Soundboard): grouping, fader, M, S, MON | Grouping, Slider, Button ×3 | "Desktop Audio volume", "Mute Desktop Audio", "Solo …", "Monitor …" |

Then the master fader, Link, soundboard pads, filters and the status bar's Diagnostics button.
Hidden docks are skipped (they are not in the chain), so the order follows the layout, not the
manifest; the Stats/Performance and Properties/VST3/Filters dock tabs enter the chain with their
dock.

### C. Contrast table (WCAG 2.1, measured from the live tokens)

AA body text = 4.5:1. Every pair below that renders text passes in all three themes. `faint` was
raised (`#7b8798` / `#96849f` / `#8a8a95`) and Graphite `muted` to `#8f99ab` in Phase 1/3 so the
selection and hover fills clear AA too; `accentSoft` is composited at 20 % over the panel, and Glass
is measured over its brightest blob (`#8b5cf6` at 77/255) under the 88 % film — the worst case on
screen.

| pair | Graphite | Studio Glass | Broadcast |
|---|---|---|---|
| `text` on `panel` | 15.85 | 15.12 | 18.40 |
| `text` on `surface` | 14.25 | 13.68 | 16.61 |
| `text` on `hover` | 11.30 | 10.81 | 13.15 |
| `muted` on `panel` | 6.48 | 7.81 | 6.76 |
| `muted` on `surface` | 5.83 | 7.06 | 6.11 |
| `muted` on `hover` | 4.62 | 5.58 | 4.83 |
| `muted` on a selected row | 4.60 | 5.85 | 5.44 |
| `faint` on `panel` | 5.11 | 5.07 | 5.39 |
| `faint` on `surface` | 4.59 | 4.59 | 4.87 |
| `faint` on `bg` | 5.46 | 5.95 | 5.80 |
| `faint` on `modal` | 5.11 | 5.00 | 5.39 |
| `accent` on `panel` | 7.61 | 6.61 | 5.19 |
| `accent` on `surface` | 6.84 | 5.98 | 4.68 |
| `accentInk` on `accent` | 7.78 | 7.13 | 5.67 |
| `text` on a selected row | 11.25 | 11.33 | 14.80 |
| `warn` on `panel` | 11.00 | 10.32 | 10.88 |
| `ok` on `panel` | 8.77 | 8.23 | 8.67 |
| `live` on `panel` | 4.76 | 4.46 | 4.70 |
| `dangerInk` on `rec` | 5.15 | 5.15 | 5.15 |

Three pairs are reported but not gated, because no renderer paints text in them: `muted` on the
pressed fill (labels go to `text` while the button is down), `muted` on `accentSoft` over a *surface*
(highlighted rows — menu, picker — use the highlight text colour), and `live` on `panel` (the tally
colour is a 4-6 px dot and a 18 % pill fill; 4.46:1 clears the 3:1 UI-component bar). The `LIVE`
pill's 9 px label is `text`, not `live`: red on the 18 % red fill was 3.67:1 in Glass.

### D. The owner's 15 minutes (real hardware, real screen reader)

Run against the packaged build. Record pass/fail per row; a skip is not a pass.

| # | Step | Pass looks like |
|---|---|---|
| 1 | Start NVDA. Tab from the toolbar through the window without touching the mouse | every stop is announced with a name and a role ("Graphite theme, tab, selected"; "Scenes, 1 items, list"). No "button" with no name. |
| 2 | In Scenes, press ↓/↑ then Enter, then Del on a scratch scene | selection follows the arrows and is announced; Enter renames; Del removes; focus stays in the list |
| 3 | In Sources, press Space on a row | visibility toggles and the row reads "hidden"/"visible" |
| 4 | Open Settings with the keyboard (View → Settings), Tab 40 times | NVDA announces the dialog title once; focus never leaves the dialog; the rail reads "General, tab, selected" |
| 5 | In Settings, Page Down twice, Page Up twice | the pane scrolls and NVDA keeps reading the focused control |
| 6 | Press Escape in Settings, Rename, Pre-flight, Diagnostics, Import from OBS, Setup | each dialog closes and focus is back on the control that opened it |
| 7 | Mixer: Tab to a fader, arrow it | NVDA reads "<channel> volume, slider" and the dB value with its unit |
| 8 | Set Windows to 125 % on a 1366×768 panel (or emulate: 1092×614 window), restart | window fits the work area, no clipped status bar, every dialog footer is on screen, Settings scrolls |
| 9 | Set 150 % (911×512), restart, open the mixer | faders and M/S/MON visible; drag the bottom splitter up if the Properties empty state is cut (known, measured) |
| 10 | Windows Settings → Accessibility → Contrast themes → any theme, restart | the shell still renders (KDDW chrome follows the system palette; QML panels keep the Ferrous palette). Note anything unreadable. |
| 11 | Windows Settings → Accessibility → Visual effects → Animation effects **off**, restart | log line `os animations: off | reduce motion: on`; no colour fades, no spinners (the busy label remains) |
| 12 | Two monitors at different DPI, drag the window across with the Browser dock open | no crash; the page re-sizes within one frame; record any 1 px seam (KI-21) |

### E. What this pass could not test here

- **NVDA / Narrator.** Everything above is the QML side of the contract plus the Qt accessible tree
  read through `QAccessible`; no screen reader was attached. Rows 1-7 are the owner's run.
- **Mixed DPI across two monitors** (KI-21, KI-26) and **4K at 100 %**: this machine is 2560×1392
  at 100 %.
- **Windows high-contrast themes** over the QML panels: the shell keeps its own palette by design
  (`Theme.highContrast` is a flag, not a system binding); row 10 is where that decision is checked.
- **Reduced motion across every animation**: `Theme.animMs` is gated and the four literal-duration
  animations (spinner, progress shine, pad ripple, pad scale) are gated, but only the OS-off path
  was observed in the log, not each animation frame by frame.
- **Touch / pen hit targets**: the 24 px rule is enforced by review (every interactive control is
  ≥24 px in at least one dimension; the mixer keys are exactly 24), not by a pointer-injection test.

## Manual fallback

The pointer phases need a person at the PC when automation cannot run (headless/remote session, UIPI/elevation mismatch, a locked desktop, or no app log). `-Manual` and the script's failure path print the full procedure, including:

1. start the stand-in (`tools\standin-1440p.ps1`, or ffplay with the same title);
2. launch Ferrous with the prepared `FERROUS_CONFIG_DIR`, `FERROUS_PERF_LOG=1`, `FERROUS_CAPTURE_STATS=1`;
3. resize the client to 1280x760;
4. use `tools\gpu-probe.ps1 -ProcessId <pid> -ConfigDir <config> -MaxSeconds 600` and press `I` (idle), `H` (hover), `D` (drag), `O` (outside), `Q`;
5. use a **real mouse** for moving/drag; do not use `SetCursorPos`;
6. check `copies X/frame` (expect 0) and `readbacks` (expect 0) in the log, and keep the CSV/log.

## Attaching the results to a release

Do not commit generated media or temp configs. Keep the evidence beside the release:

1. Run the soak and matrix on the release candidate and copy the files out of `%TEMP%`:

   ```text
   ferrous-soak-<version>-<host>-<date>.mkv
   ferrous-soak-<version>-<host>-<date>.mkv.report.txt
   ferrous-capture-matrix-<version>-<host>-<date>.csv
   ferrous-capture-matrix-<version>-<host>-<date>.csv.summary.txt
   ```

2. In the release notes or the draft release, record: commit, exe SHA-256, Windows build, CPU/GPU/driver, display mode, the exact commands, and the pass/fail lines. The report and summary already contain the exe hash, config paths and thresholds.
3. Attach the CSV, summary, report and (if small enough) the soak file to the draft release as artifacts. Keep the full soak media on the test PC or upload it separately; do not commit it.
4. For a GitHub release, use `gh release upload <tag> <files>` after the tag exists, or attach them to the draft. Nothing is published or tagged without the owner's approval.

A skip is not a pass. If the matrix reports a source unavailable, the release note must say which source was not measured and why (no display, wrong scene, no log, pointer blocked).

## Limitations

- **Per-pid GPU counters vary run to run.** `gpu-watch` reads the same `GPU Engine` counters as Task Manager. A release comparison needs 60 s phases and the same scene; a single 5 s smoke run is only a wiring check.
- **WGC needs a target window.** Without one, the WGC source is skipped. The stand-in fallback uses `ffplay`, which is a video window, not a game; absolute capture costs are content-dependent.
- **DXGI stops while the panel sleeps.** Wake the display first. The script does not change the display mode.
- **The app's own window is part of a DXGI display capture.** It is small and identical across phases, but it is not a perfect third-party reference.
- **Pointer injection is synthetic.** It uses relative `SendInput`, not a physical mouse; some protected/elevated apps ignore it. If the cursor does not move, the script stops and prints the manual steps.
- **A debug build does not write `ferrous-studio.log`.** Use a release build, or `-RedirectStderr` with the matrix. Never redirect stderr over a release build's own log.
- **A/V delta is a duration check, not a lip-sync check.** For perceptual sync, play the file at a known marker and confirm the tone/visual alignment; the soak's generated 440 Hz tone is there for that follow-up.

## Keeping the machine healthy

`pwsh -File tools/clean.ps1` is a dry run that lists `target\debug`/`ci-test`, WER crash dumps, stale `target\qt-package-*` and `%TEMP%\ferrous-*`/`opencode-*` scratch older than `-OlderThanDays` (default 1) — `-Apply` deletes them, it never touches `release/`, `dist/` or any repo path outside `target/`, and on 2026-12-04 it reclaimed 2.20 GB on C: (21.41 → 23.61 GB free).

## Beta hardware validation day (Qt shell)

One session at the PC; none of this can be automated. Run it against the **packaged** build
(`tools/package-qt.ps1`) and record the exe SHA-256 with the results.

### Before you start

- Run `pwsh -File tools/hardware-report.ps1` first (read-only, a few seconds): it writes
  `hardware-report-<host>-<date>.md`/`.json` in `%TEMP%` with the Windows build, CPU/RAM, GPU and the
  app's renderer, per-display mode/DPI/HDR, the FFmpeg encoder list, default audio endpoints, the
  packaged exe and staged DLL hashes, the log, and the `FERROUS_*` flags — read its verdict and
  `ATTENTION:` list against the blocks below before changing anything.
- Note: commit, exe SHA-256, CPU/GPU/driver, Windows build, display modes (SDR/HDR, Hz, DPI),
  audio devices, and any injector running (Discord, Steam, RTSS) — overlays change capture cost.
- Evidence flags per block: `FERROUS_STARTUP_LOG=1` for launch, `FERROUS_PERF_LOG=1` and
  `FERROUS_GPU_STATS=1` for active measurements, `FERROUS_CAPTURE_STATS=1` for capture. Do not
  leave all of them on for benchmark runs.
- Keep the temp config and logs; see *Evidence* below.

### 1. Launch and idle (10 min)

`pwsh -File tools/gpu-probe.ps1 -Launch`, then leave the shell idle with the preview on.

- Startup marks inside `docs/archive/STARTUP-UI-BUDGET.md`; no `ERROR` in the log.
- Idle redraws and GPU use inside the budget; the Stats dock, when open, shows a live sample.
- Pass: budgets met; idle returns after the pointer stops.

### 2. Preview and layout (5 min)

Move and resize every dock, float and re-dock Preview, split and tab groups, switch scenes,
drag sources, open the browser and VST3 docks.

- Preview stays near 60 fps; no airspace glitches when a menu/popup opens over a native child
  window; zero QML warnings in the log.
- Pass: no stall over 100 ms, no lost preview after a floating/docked change.

### 3. Stream + record in-game (10 min)

Stream to a private ingest (or a local RTMP sink), record to disk, play the game in borderless
fullscreen.

- Stats: one encoder group, two sessions when profiles differ, zero encoder drops.
- Recording plays end to end; A/V delta within the soak threshold.
- Pass: 60 fps for both outputs; no unexplained `skipped_frames`.

### 4. Capture paths

Exercise, one at a time: WGC window, WGC display, DXGI display, then alt-tab to a minimized game.

- Record for each: does the source recover, and how long; does the placeholder appear.
- Pass: recovery within 5 s and the output keeps advancing; a failure is written down with the
  path used, not just "black screen".

### 5. Display and DPI changes

Toggle SDR↔HDR on the monitor while previewing; switch 144→240 Hz; set 150 % DPI and move the
window between monitors.

- Pass: no crash or hang; preview recovers or the limitation is recorded. HDR output is out of
  scope and stays a finding, not a regression.

### 6. Sleep/wake and device loss

Sleep 30 s mid-preview, wake; unplug and replug the display; if comfortable, disable/enable the
GPU in Device Manager.

- M2 (device-loss rebuild) is **not implemented**: a GPU reset is expected to require a restart.
  Record exactly what happens — freeze, slate, error dialog, recovery after restart — so M2 has a
  baseline. No crash or hang is acceptable.

### 7. Plugin host kill (M1)

With a plugin source in the scene, kill `ferrous-obs-host.exe` during record+stream.

- Pass: last frame holds up to 5 s, a new host starts within 5 s, stream and recording keep
  advancing, the event log shows the attempt, no orphan host processes remain.

### 8. Soak (30 min)

`pwsh -File tools/soak-av.ps1 -Minutes 30 ...` with preview open, streaming and recording.

- Pass: frames written equals frames expected, `|A/V delta| < 0.5 s`, VRAM and process memory flat,
  GPU stable, no encoder drops beyond the documented backpressure.

### Evidence to send

1. Diagnostics bundle from Help → *Save diagnostics…* (it contains the redacted settings, log tail
   and versions; never the stream key).
2. The soak report/summary and capture CSV from `%TEMP%`, the exe SHA-256, and screenshots of any
   failure.
3. A line per block: pass, or what failed with the exact source/path used. **A skip is not a pass.**

### Known limits to record rather than fix on the day

- **M2 device loss** is not implemented; GPU reset recovery is a restart.
- **HDR / 10-bit** is out of scope pending a product decision.
- **KDDW**: no tab reordering (QML `moveTabTo` is a no-op) and no side bars (crash); the shell
  validates and rolls back layout restores.
- **Exclusive fullscreen** may show a short black frame on WGC switch; DXGI is the documented
  fallback.
- **Mixed DPI** with native child windows (browser, VST3 editor) is the highest-risk visual case;
  screenshot it if anything clips.