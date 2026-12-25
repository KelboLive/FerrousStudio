# Measuring GPU 3D on a real desktop (preview visible)

The test machine for this repo cannot hold the Qt window in the foreground while a shell drives it:
the preview pane is occluded, Qt throttles it, the shell falls back to the CPU preview, and any
"preview visible" number taken there is invalid. That is why the preview's own cost is still an upper
bound (matrix: 13.0 % visible vs 12.6 % hidden). This runbook is for measuring it where it is real —
the target rig, with the app actually on screen.

## What to run

1. Install or run the build from `target/qt-package/FerrousStudio-Qt-1.1.6-Setup.exe` (or the portable
   zip). Do not run two `ferrous_qt` instances: it takes a single-instance lock and one global hotkey.
2. Set the environment for the session (PowerShell, before launching):

   ```powershell
   $env:FERROUS_PERF_LOG = "1"
   $env:FERROUS_GPU_STATS = "1"
   $env:FERROUS_CAPTURE_STATS = "1"
   $env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
   ```

3. Launch the app, leave the **Preview dock visible and in front**, and start a recording at
   1920×1080 / 60 fps with NVENC (Setup → quality, or the Settings the build ships with).
4. Record **60 seconds** of the normal content (game or desktop).
5. While it runs, note the app's 3D figure the way the budget requires — one engine instance, not the
   Task Manager column:

   ```powershell
   # pick the ferrous_qt pid, then read its single 3D instance
   Get-Counter '\GPU Engine(pid_<pid>_luid_*_eng_0_engtype_3D)\Utilization Percentage'
   ```

   `tools\gpu-probe.ps1` does the same with per-engine rows if you prefer.
6. Stop the recording and send back:
   - the engine log **`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`** (or the `FERROUS_LOG_DIR` copy);
   - the `[shared-preview-stats]` lines from the shell log, which state the preview's real fps;
   - the 3D avg/peak.

## What the log must show for a valid run

- `[shared-preview-stats] path=engine shared texture fps=NN` with **fps near 60** — if it reads
  2–10 fps the pane is not painting and the run does not measure a live preview.
- `perf: 60.0 fps … missed 0` every 5 s.
- `main canvas rendered 100% … kept on by: program ring request 100%, stream or recording 100%`.

If the preview fps is low, move the window fully on screen (not behind another window, not minimized,
HDR/SDR does not matter) and repeat.

## What the numbers should look like (from this machine)

| State | 3D |
|---|---|
| idle, preview painting | ~5 % (4.9 %, one instance) |
| recording 1080p60 NVENC, preview hidden | 10.9–11.7 % |
| recording, preview painting | +0.4 pp over hidden (matrix 13.0 vs 12.6) |

If the target rig is materially different (much higher idle, or recording above ~15 %), the log lines
above will say whether it is the preview path, the encoder hand-off, or something in that machine.

## What is known and being fixed

- The NVENC hand-off (D3D11 video-processor BGRA→NV12 + submit) costs ~+6 pp over a CPU encoder,
  independent of resolution, copies and look-ahead. See `docs/archive/wip/gpu/ATTRIBUTION.md`.
- `docs/archive/wip/gpu/MATRIX.md` records the idle/hidden/encoding matrix and one withdrawn sample.
