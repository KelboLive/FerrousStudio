# Soak gap investigation — 12 missing frames, 2026-12-05 08:11 run

Read-only investigation. Nothing outside `docs/wip/soak-gaps/` was written; no cargo, cmake,
git or `ferrous_qt.exe` was run.

## Evidence

| what | path |
| --- | --- |
| report (FAIL) | `%TEMP%\ferrous-soak-20261205-081104.mkv.report.txt` |
| recording | `%TEMP%\ferrous-soak-20261205-081104.mkv` (3927 video packets) |
| soak stdout | `C:\Users\Administrator\AppData\Local\Temp\opencode\soak-after-fix2.log` |
| engine log | `%TEMP%\ferrous-soak-config-20261205-081104\logs\ferrous-studio.log` |
| Qt stderr | `%TEMP%\ferrous-soak-config-20261205-081104\ferrous-qt.stderr.log` |
| comparison, previous binary (PASS) | `%TEMP%\ferrous-soak-config-20261205-074024\` |
| comparison, newest binary (PASS, 2 min) | `%TEMP%\ferrous-soak-config-20261205-081519\` |

Binaries seen in the reports (each run was a different build; `ui-qt\build\ferrous_qt.exe`):

* the six earlier 0-missing runs (07:16–07:40 and the 30 min one at 01:51) all passed on builds
  between 9,086,976 and 9,096,192 bytes (e.g. `2A33E082…` at 07:40); each run's SHA differs, so
  "the previous binary" is only exact for the run immediately before this one (07:40)
* `BB549E14…` 9,106,944 bytes — the **failing** 08:11 run
* `D38342A9…` 9,106,944 bytes — a rebuild that appeared between 08:12 and 08:15; the 08:15
  two-minute run used it

Engine log timestamps are UTC; report/stderr timestamps are local (-05:00).

Harness definition (`tools/soak-av.ps1`, `Get-PacketSpan`/`Get-ProbeReport`): packets are read with
`-show_entries packet=pts_time`, sorted, a gap is `delta > 1.5 × (1/fps)`, and
`missing = round(video_duration × fps) − packet_count` where `video_duration` is the stream duration
(or `last_pts − first_pts + 1/fps`). So `missing` counts **holes in the PTS grid**, not just a short
tail; a run whose file simply ends early counts 0 (the duration shrinks with it). Budget is
`-MaxMissingPct 0.1` → **3.9 frames** in a 1-minute run at 60 fps.

## 1. Where the 12 frames are

Sorted video PTS, the only two deltas above 1.5 frame periods (whole file, 3927 packets,
first 0.000000, last 65.633330):

| # | prev PTS | next PTS | delta | frame periods | frames absent | offset from output_started (08:11:13.281) |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 2.016670 | 2.216670 | 0.200000 s | 12 | **11** | 08:11:15.298 → 08:11:15.498 |
| 2 | 65.583330 | 65.616670 | 0.033340 s | 2 | **1** | 08:12:18.864 → 08:12:18.898 |

Neighbourhoods (proves these are holes, not reorder noise):

```
... 1.983330 | 2.000000 | 2.016670 || 2.216670 | 2.233330 | 2.250000 ...
... 65.550000 | 65.566670 | 65.583330 || 65.616670 | 65.633330          <- EOF
```

`packets=3927, span=65.649997 s, expected=3939, missing=12` — 11 + 1 = the report's 12 (0.305 %).

So the loss is **one 200 ms hole 2.02 s into the file** plus **one frame two frames before the last
PTS** (i.e. on the stop path, 0.26 s before `output_stopped` at 08:12:19.160). It is neither the
start of the file (the first 2 s are dense, 0.000, 0.0167, 0.0333 …) nor a short tail (the tail is
accounted for by the stream duration).

Consistency with the three candidates named in the task:

* **200 ms stall** — yes: exactly 12 frame periods, and the engine reports a 210.71 ms render-thread
  stall in the 5 s window that contains it (below).
* **encoder session start** — no. The session opened at 13:11:13 (`output_started` 08:11:13.281,
  first packet 320.8 ms later); PTS 0–2.0 s is dense.
* **stop path** — only for hole 2. It is a separate 1-frame event 2 frames before EOF.

Note on the harness's own clock: `measured wall clock: 60.011 s` vs `video duration: 65.650 s`. The
soak starts its stopwatch when it *detects* the file in `Videos\` (08:11:19), while the muxer opened
it at `output_started` = 08:11:13.281, so it under-measures the recorded span by ~5.7 s. That is a
soak-accounting quirk only; `missing` is computed from the video stream, not from that window.

## 2. Correlation with the logs

The only ring/epoch/session lines in the whole engine log (13:11:04 → 13:12:20):

```
13:11:05Z  shared program target enabled: 1920x1080 BGRA8 (3 slots, 1 consumer(s), 23 MB)
13:11:13Z  GPU encoder session 0x7e… (group 0x1, profile record): first packet after 320.8 ms …
13:11:13Z  h264_nvenc: encoding on the GPU inside Ferrous Studio (zero copy), record profile, gop 120
13:12:19Z  GPU encoder session 0x7e… stopped (3935 frames, 3 repeated, 0 skipped)
13:12:19Z  GPU encoder conversion group … closed after 3935 conversion(s), 0 dropped
```

No `shared … target unavailable`, no disable, no second enable, no device loss, no
`GPU encoder session … (2 …)` — i.e. **no ring rebuild and no GPU epoch change during the run**.
Qt side: `[engine-preview] engine epoch changed -> 1` and `[shared-preview] pane shown | ring
requested` happen once at startup (before recording); the only `[shared-preview] pane hidden | ring
withdrawn` is the pre-engine startup one and the one at shutdown. No pane/ring transition after
08:11:05.

The perf windows around the holes (5 s each, `missed` is **per window**, not cumulative —
`Perf::frame` logs `lagged − lagged_at_start`):

| window ends | fps | work avg / p95 / max | missed | main canvas | kept on by |
| --- | --- | --- | --- | --- | --- |
| 13:11:09 | 60.2 | 0.29 / 0.71 / 12.68 ms | 0 | 95 % | preview readback 6 %, program ring request (held) 90 % |
| 13:11:14 | 58.2 | 0.84 / 0.49 / **163.28 ms** | **8** | 72 % | program ring request (held) 72 %, stream or recording 32 %, GPU encoder 32 % |
| 13:11:19 | 57.0 | 1.35 / 0.48 / **210.71 ms** | **14** | **100 %** | program ring request (held) 100 %, stream or recording 100 %, GPU encoder 100 % |
| 13:11:24 … 13:12:14 | 60.0 | ≤ 4.03 ms | 0 | 100 % | 100 % |
| 13:12:19 | 59.6 | 0.27 / 0.44 / 1.26 ms | **2** | 93 % | program ring request (held) 93 %, stream or recording 84 %, GPU encoder 84 % |

* **Hole 1** (PTS 2.017–2.217 → 08:11:15.30–15.50) sits inside the 13:11:14–19 window: the one and
  only window with a 0.2 s-scale stall (max work **210.71 ms** vs 0.41–4.03 ms in every other
  recording window) and `missed 14`. `main canvas rendered 100 %` and every reason is 100 %, so the
  canvas never stopped composing there — the 11 frames were skipped by the loop's deadline
  catch-up, not by an idle/withdrawn canvas.
* Engine `missed` is derived from the same code that skips the frames
  (`crates/ferrous-engine/src/lib.rs:4059-4062`: `missed = (now − next)/period; lagged += missed;
  frame_no += missed`), and `frame_no` *is* the NVENC timestamp (`set_encode_pts(Some(frame_no))`,
  line 4386). One 210 ms stall ⇒ `missed ≈ 11` ⇒ the next picture is stamped 12 frame numbers
  later = the observed 0.200 s hole.
* **Hole 2** is in the 13:12:14–19 window, whose max work is only **1.26 ms** and `missed 2`: the
  loop lost two deadlines while *not working* (preemption around the stop hotkey), and one of them
  lands before the last muxed frame. This is not a compose stall.
* Same-second, non-ring correlates: the Qt UI's own frame gap jumps from 85.4 ms to **438.0 ms**
  (`[preview-stats] … uiMaxGap=438.0ms`, first printed at stderr line 286, i.e. ≈08:11:15.5, right
  across hole 1), the preview's delivered-frame counter stalls (frames 502 → 505 across one stats
  line, `fps=39.47`), and the WGC line for that window reports `delivered 75/s, accepted 55/s`
  (80/60 in every other window). So the engine, the Qt UI thread and desktop capture all hiccuped
  together at 08:11:15.3; no dock-layout save, pane event, ring enable or encoder line sits between
  the two preview-stats lines that bracket it.
* The `missed 8` window (13:11:09–14) is the recording-start window. Its 163 ms stall is the
  encoder attach (`add_gpu_encoder` runs on the render thread) and happens **before the first
  submitted picture**, so it shifts `frame_no` without leaving a hole — the first 2 s of the file
  are dense. This is also where the new gate is visible (`main canvas rendered 72 %`), see §4.

## 3. `missed 2` vs 12 file frames

`missed` in a perf line is that window's share only; the perf lines cannot be added up to
"the run lost N frames" and the final line's `missed 2` is not the run total (the run had 8 + 14 + 2
across its windows). What matters is that the *specific* loses are visible:

* 11 of the 12 are the 0.200 s hole, and its window is the only one with a 210.71 ms stall.
* 1 of the 12 is the stop-tail hole.

Decisive check that the last frame is **not** an engine-loop loss: the 08:15 two-minute run on the
newest binary has exactly the same single hole (125.700 → 125.733, one frame, two frames before the
last PTS) while the engine reports `missed 0` in **every** window of the run (including the last
one, max work 0.52 ms) and the session stops after 7557 frames with 7545 packets in the file. So
that one frame is lost in the encoder drain/muxer tail at stop, outside the render loop, and it is
a pre-existing edge (it does not fail a run on its own: 0.013 %).

The 11-frame hole, by contrast, is fully accounted for by the engine's own clock catch-up: it is a
real render-thread stall (210.71 ms measured), not muxer/stop accounting. `missed 2` alone would
not explain 12 frames; the 210 ms stall does explain 11 of them, and the stop tail explains the 12th.

## 4. Was the previous 0-missing run structurally different?

| run | binary | video | packets | missing | PTS gaps | worst work | `missed` per window | max Qt `uiMaxGap` | layout saves |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 07:40 (PASS) | `2A33E082` | 65.767 s | 3946 | 0 | 0 | 61.81 ms (attach only) | 2, then 0 … 0 | 61.9 ms | 0 |
| **08:11 (FAIL)** | `BB549E14` | 65.650 s | 3927 | **12** | **2** | 163.28, **210.71** | 8, **14**, 0 … 0, **2** | **438.0 ms** | **25** |
| 08:15 (PASS, 2 min) | `D38342A9` | 125.767 s | 7545 | 1 | 1 (tail) | 61.79 ms (attach only) | 2, then 0 … 0 | 60 ms | 45 |

* Same pipeline in all three: zero-copy NVENC, 3-slot program ring, `bgra 0.00` (no readback), one
  consumer, same `shared program target enabled … 3 slots, 1 consumer(s), 23 MB`. The old binary
  simply merged the ring request and the CPU readback into one `MAIN_REASONS` label
  (`main preview or projector window 100 %`); the new code splits them
  (`preview readback 6 %, program ring request (held) 90 %`). That is a label/behaviour split, not a
  different capture or encode path.
* The ring was **never disabled** in the failing run; the pane never hid during recording, and the
  shared target was enabled once, before recording.
* The new gate did have its intended effect **before** recording: in the 13:11:14 window the main
  canvas was on for only 72 % of frames (`program ring request (held) 72 %`) because the ring was not
  held, and the preview's frame counter plateaued at 324 for ~1.5 s. The 08:15 run shows the same
  thing more strongly (canvas 54 %) and still lost **zero** mid-run frames. So the gate is not a
  frame-loss path for a recording: while `o.record.is_some()`, the `stream or recording` reason
  (index 2) keeps the canvas on regardless of `program_ring_wanted`, and the canvas was in fact
  100 % in the window that contains hole 1.
* The only structural difference that is new and repeated is `[layout] saved … version N` every 3 s
  (25 saves in 66 s here, 45 in 137 s in the 08:15 run) from `layoutAutosave` in `Main.qml:1753`
  (`interval: 3000; repeat: true`, saving whenever `panelReport()` differs from the last signature)
  — the older binaries saved 0/1 times per run. It is a synchronous 43 KB `QSaveFile` on the UI
  thread. It is **not** what stalled the engine: no save line falls in the interval that brackets
  hole 1, and the 08:15 run saved 45 times with `uiMaxGap` 60 ms and no stall. Recorded here because it is a real
  per-3-s UI-thread write and a plausible source of future jitter, not as this failure's cause.

## 5. Verdict

**Not a regression from the `MAIN_REASONS`/`program_ring_wanted` gate or from
`SharedPreviewController::setPaneVisible`.** The 12 file frames are 11 frames skipped by the render
loop's own deadline catch-up during a single **~200 ms machine-level stall at 08:11:15.30**
(PTS 2.0167 s; the only 0.2 s-scale stall in the run, max work 210.71 ms, `missed 14`, with the
canvas composing 100 % and no ring/epoch/session event anywhere near it) plus **1 frame lost in the
encoder-drain/muxer tail at stop**, which reproduces on the newest binary in a run where the engine
counted `missed 0` for the whole two minutes. This is a genuine, reported dropped-frame path (not a
harness accounting artifact — the harness's wall-clock offset does not feed `missing`), but its
trigger is the 200 ms stall, not either of the two tree changes; that same-gate binary ran 120 s with
1 tail frame and 0 stalls. The gate's cost is confined to the pre-recording interval, where the
canvas is legitimately idle because nobody displays it.

Exact gate mechanism (for the record): `crates/ferrous-engine/src/lib.rs:4416-4422` increments
`program_unheld_frames` while `compositor.shared_target_held(Program)` is false and
`program_ring_wanted = shared_wanted && unheld_frames <= 60`; `shared_on` (line 4594) then feeds
`set_shared_preview_live`, so an unheld request stops *publishing* to the ring. It is never a
condition on the encoder: `set_encode_pts`/`encoders_tick` are unconditional on `main_idle`/`shared_on`.
`shared_target_held` is an atomic load (`gpu.rs:1085`), so the gate itself cannot cost 200 ms.

## 6. Diff

**None.** The failing event is a 200 ms stall of the render thread inside "sources + compose"
(`gpu wait avg 0.00 ms`, so not an instrumented GPU wait) that also froze the Qt UI thread (438 ms)
and desktop capture (75/s) — nothing in the two tree changes sits on that path, and there is no
in-repo change that would have prevented an external stall. The frame loss that follows is the
engine's deliberate `frame_no += missed` catch-up (keeps video on the wall clock/A-V sync), not a
bug.

If the product wants 1-minute soaks to survive a single stall, the options are decisions, not fixes,
so none is proposed as a diff here:

1. budget: 0.1 % of 3939 frames is 3.9 frames, so a stall that skips 4 frames (~70 ms) already
   fails a 1-minute run (4/3939 = 0.102 %);
2. the encoder already repeats pictures in some paths (`3 repeated` in this run) — extending that
   to deadline skips would keep the PTS grid dense at the cost of duplicate frames (GPU budget /
   parity decision, `docs/GPU-BUDGET.md`);
3. the one-frame stop-tail loss (holes 2 above / the 08:15 hole) is the only part that is
   structurally ours; it is below budget and reproduced on a passing run, so it is not worth a
   change until a stop-path task takes the encoder drain.

Next evidence step if the 200 ms stall needs a root cause: re-run with `FERROUS_PERF_LOG=1` and the
per-stage maxima, plus an ETW/GPUView capture, to see whether the 08:11:15.3 stall is the WGC source
acquire, a DXGI/DWM hitch, or a driver call — the current log cannot separate those.

## Appendix — commands used (read-only)

```powershell
# holes
ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 <mkv> |
  % { [double]$_ } | Sort-Object   # then deltas > 0.025 s
# engine log
Select-String <ferrous-studio.log> -Pattern 'perf:|shared program target|first packet|stopped'
# Qt shell events
Select-String <ferrous-qt.stderr.log> -Pattern '^\[event\]|uiMaxGap|\[layout\] saved|pane'
```
