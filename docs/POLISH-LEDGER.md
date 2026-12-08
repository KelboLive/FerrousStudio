# Polish ledger

One row per finding. No row is "fixed" without a number, and "audited, no cost" is a result too.

Status: **open** (measured, not fixed) · **fixed** (before/after in the row) · **audited** (checked, nothing to do)

## 1. Input / event path

| Finding | Evidence | Status |
|---|---|---|
| Moving the mouse over the app UI spikes 3D GPU | Owner report, 1000 Hz mouse. A/B with the dwell-hover probe at 4 Hz: read-back preview **idle 19.29 % / hover 21.09 % (+1.80 pp)**; shared-device preview **5.49 % / 5.21 % (-0.28 pp)**; **default** run **7.83 % / 7.44 % (-0.39 pp)**. Peak 27.58 % to 7.92 %. | **fixed** — the spike was the per-repaint read-back + upload; with the shared device a repaint samples the existing texture |
| Preview texture read-back + upload per frame | `compositor.take_preview()` → egui texture upload; ~8.3 MB read + ~8.3 MB upload per 1080p frame. Measured A/B with the dwell-hover probe (4 Hz, per-process GPU): `gpu_preview` **off** idle **19.29 %** (max 27.58), hover **21.09 %** (+1.80 pp); **on** idle **5.49 %** (max 7.92), hover **5.21 %** (**-0.28 pp**). The read-back was 3.5x the idle cost and the pointer spike was sitting on it. | **fixed** — `share_window_device` (the window-device path that already existed) is now the default (`gpu_preview` defaults to true); the CPU read-back stays as the fallback when the device cannot be shared |

## 2. Capture

| Finding | Evidence | Status |
|---|---|---|
| DXGI pointer-only updates are treated as new desktop frames | `crates/ferrous-capture/src/dxgi.rs` `acquire()` returned the texture for **every** successful `AcquireNextFrame`. DXGI signals that event for mouse movement too, and `DXGI_OUTDUPL_FRAME_INFO::LastPresentTime == 0` means the desktop image did not change — so a 1000 Hz mouse (≈16× a 60 Hz picture rate) made the source `CopyResource`, cursor-draw and publish one unchanged image per event. | **fixed (code, unit-tested) — live GPU number owed.** Before: `copies`/`published` ran at pointer-event rate for one unchanging image. After: `frame_has_new_image(info) == (info.LastPresentTime != 0)`; a false result is released inside `acquire()` without setting `holding` and answered with the same `Ok(None)` as a timeout, so **no copy, no cursor draw, no publish** — it is counted in a new `pointer-only N/s` stat (`acquired 0/s, published 0/s, pointer-only ≈ events/s, copies 0.0/frame`, 3D flat) while a presenting desktop keeps `published` at its own rate. `AccumulatedFrames` never overrides: it is only valid when the present time is set, and a set present time with zero accumulated frames is still a new image (a flip/full-frame present, not "nothing presented"); a count with no present time is still pointer-only. A duplication's first frame is taken whatever it reports, so a source opened on a static desktop is not blank. The position is kept in `DxgiDisplaySource::last_pointer()` (`PointerUpdate`: position, visible, duplication tick, seen-at) for a future overlay; nothing draws from it because `CursorCapture` reads `GetCursorInfo` every frame, so a baked-in cursor now moves on the next frame that has a new image (a desktop that stops presenting holds it still — the loop warns after 2 s). Held-frame, WGC and access-loss paths untouched. Evidence owed (no app launch from this lane): `pwsh -File tools/gpu-probe.ps1 -Launch` with a 1000 Hz mouse sweep, then `tools/dxgi-capture-check.ps1` for the 60/s picture rate with a window presenting. Stats docs (`CAPTURE-GPU-MATRIX.md` §Metrics, `USER-GUIDE.md` env table) still quote the old `dxgi capture:` line — add `pointer-only …/s` after `lost …/s`. |

## 3. Idle

| Finding | Evidence | Status |
|---|---|---|
| Idle budget | Qt shell measured 0.0 % GPU with the preview dock closed (per-process GPU Engine counters, 12 samples). The classic app's equivalent is not measured yet. | **open** — `tools/idle-probe.ps1` written and validated with `-DryRun`/`-SelfTest`; the app run is pending. Plus the timer audit (meter poll, stats, layout, hover) |

The measurement is `tools/idle-probe.ps1` (phases, counters and expected numbers:
`docs/wip/perf/IDLE-PROBE.md`). It runs the classic app in three phases — preview off, preview on,
and preview on with the cursor driven across the window at ~1000 Hz — and reports per-phase GPU,
CPU and working set with the two deltas:

```powershell
pwsh -File tools/idle-probe.ps1 -DryRun   # plan, launch line, gates; writes nothing
pwsh -File tools/idle-probe.ps1           # close Ferrous first; writes idle.json + idle.md
```

Expected: `idle-closed` 0.0 % GPU (PASS at ≤ 0.25 % mean), `idle-open - idle-closed` is the
preview's price and `mouse-sweep - idle-open` is the pointer's. There is no CLI switch for the
preview, so the tool clones the active profile, sets `ui.preview_enabled` in the clone and launches
with `FERROUS_CONFIG_DIR`; a second Ferrous instance makes it refuse (exit 4).

## 4. Hot path / passes

| Finding | Evidence | Status |
|---|---|---|
| Per-frame allocations in compose | Not measured yet: layer vectors, uniform buffers, status strings on the render thread | **open** |
| Encoder conversion groups | B1 groups outputs of the same size onto one BGRA→NV12 ring; verify the classic app's record+stream actually share a group | **open** |

## Method

- GPU: Windows `\GPU Engine(*)\Utilization Percentage` filtered to the app's PID (not `nvidia-smi`, which is whole-GPU and was saturated by other processes on this machine).
- Engine counters: `FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1`, `FERROUS_CAPTURE_STATS=1`; `render_bench` / `pipeline-budget` for the render side.
- Any pixel change needs SSIM/VMAF parity in the row, not "looks fine".
