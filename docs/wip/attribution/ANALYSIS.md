# ATTRIBUTION — was `ferrous_qt.exe` really at 95.8 % 3D?

**Status:** read-only investigation. Nothing launched, nothing built, no `cargo`/`cmake`/`git`.
Every number below is either quoted from an artifact on this disk (with its path and line) or
sampled live from the Windows counters (read-only).
**Written:** 2026-12-05. Branch `ui/modern-shell`. Companion to
[`../gpu/DIAGNOSIS.md`](../gpu/DIAGNOSIS.md) — that one assumes the 95.8 % is the engine's own
work; this one tests that assumption first.

---

## 0. Answer, before the evidence

| Question | Answer |
|---|---|
| Can 95.8 % be **the compositor** given `GPU per pass: main canvas 0.02 ms`? | **No.** 0.02 ms at 60 fps is 0.12 % of one engine. It is 798× short. The compositor is exonerated by its own counter. |
| Can 95.8 % be **real for this process**? | **Yes, in principle** — the process total includes everything the 0.02 ms does *not* cover (the Qt present path, the capture tone-map, copies, NVENC). 95.8 % of one engine over one second is 958 ms: **16.0 ms/frame at 60 Hz, or 4.0 ms/present at 240 Hz** (this panel runs 2560×1440 @ 240 Hz). Neither is explained by any engine counter we have. |
| Is it **likely** real? | **No.** The build 90 minutes later (08:30, after a crash at 08:09) measured **13.0 % avg / 25.9 % max** 3D in the closest comparable encode state. The sampler that produced the 50–90 % shape is proven to fabricate numbers (it logged **105.1 %**, which one instance cannot produce). And the run's own log has **no** per-pass reading for the window in question. |
| Was it **another process / an aggregate**? | **Plausible and unrefuted.** There were four other hardware-accelerated 3D clients resident (Chrome's GPU process, a `--headless=new` Chrome GPU process that does not vsync, Discord's, WebView2's). And "the desktop baseline is ~8 %" from the other tool matches, to a tenth, this box's **card-wide** 3D engine total today (**8.7 %**), not a per-process number — so the 8 % and the 95.8 % may have been read off two different quantities. |
| **The one counter that decides it** | `\GPU Engine(pid_<ferrous_qt>_luid_0x00000000_0x0000F393_phys_0_eng_0_engtype_3D)\Utilization Percentage`, read as **one instance** (Task Manager's per-process quantity, without Task Manager's ambiguity), at the same moment as the card-wide 3D total. ≤ ~15 % ⇒ the 95.8 % was not this process. ~96 % ⇒ it was real and it is **outside** the compositor (the shell's present path), not the engine. |

Run it: [`probe-pid3d.ps1`](probe-pid3d.ps1) (validated read-only against DWM: percentage 0.6 %,
`Running Time` 0.6 % — the two agree, which is the whole point of §2).

---

## 1. What Task Manager's per-process "GPU" actually is

The authoritative description is the DirectX team's post by Steve Pronovost (the engineer
responsible for the GPU scheduler and memory manager), *GPUs in the task manager*, 2017-07-21,
<https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/>. The load-bearing sentences:

> "The data in the Task Manager is gathered directly from VidSch and VidMm. […] performance data
> for the GPU is available no matter what API is being used."

> "**The solution we decided to go with is to display the utilization of the busiest engine, across
> all GPUs, for that process as representing its overall GPU utilization.** But if that's all we
> did, things would still have been confusing. One application might be saturating the 3D engine at
> 100 % while another saturates the video engine at 100 % […] To address this problem, we added a
> second column, which indicates which GPU and Engine combination the utilization being shown
> corresponds to."

> "Similarly, the utilization summary at the top of the column is the maximum of the utilization
> across all GPUs."

Consequences, stated plainly:

1. **It is a max, not a sum.** The per-process number is the busiest single (GPU, engine) pair for
   that process. It is *not* the process's total GPU work: a process using 3D at 30 % and Copy at
   30 % shows **30 %**, not 60 %. So the column can *under*-report a process that spreads work
   over engines — and it can never exceed 100 % for one process unless the real engine was ~100 %.
2. **It is not `engtype_3D` only.** It is any engine type; 3D usually wins, which is why the
   adjacent "GPU Engine" column nearly always reads "GPU 0 - 3D".
3. **It is a genuine share of that engine, not a share of "the GPU".** VidSch time-slices the
   engine between processes (the same arbitration Windows Internals 7th ed., Part 1 describes under
   the GPU scheduler); a process's instance counts only the slices it ran. Two processes at
   100 % on *different* engines are both shown as 100 % — that is why the second column exists.
   Multiple processes on the *same* engine split it: their instances on that engine sum to that
   engine's utilisation (this is exactly the bug fixed in NetSpeedTray #328/#338,
   <https://github.com/erez-c137/NetSpeedTray/issues/328> — taking the max over *instances* shows
   the busiest process, summing the processes on one `(luid, phys, eng)` reproduces Task Manager's
   aggregate).
4. **The Performance tab's "3D" graph is a different number: it is the whole card, all processes.**
   Same blog: the aggregated figure is "the percentage utilization of the busiest engine as a
   representative of the overall GPU usage". So *"GPU (3D) 95.8 %"* means one thing on the
   Processes/Details tab (this process's share of its busiest engine) and something else entirely on
   the Performance tab (every process on the card's busiest engine). **The first thing to establish
   is which surface the 95.8 % was read from** — the 50–90 % "spiky graph" phrasing is Performance-
   tab language (the Processes tab has no per-process graph).
5. **Attribution follows the engine that executed the work, not the window it appears in.** DWM
   composing an app's window is DWM's 3D time, not the app's. The blog says the same thing about
   memory: window surfaces "are created by csrss.exe on behalf of the application […] and shared
   with the desktop window manager (dwm.exe)", so they appear against several pids at once. For
   time, only the submitting process is charged — which is why a window that looks expensive can
   leave its app at ~0 % while `dwm.exe` climbs.
6. **A GPU-identity mismatch does not move the time to another process, it moves it to another
   GPU.** The adapter LUID is part of the instance name, so the work is charged where it ran. What
   breaks is the *label*: `engtype` "is only a label and can differ or be blank even for the same
   engine" (NetSpeedTray). A process whose preferred GPU is the iGPU but which renders on the dGPU
   will show its load under the GPU index the user is not watching — and on a two-adapter box, the
   card-wide graph on GPU 0 can sit at 0 % while the app is at 90 % on GPU 1.
7. **A protected (hardware-DRM) path** is composed through DWM's protected pipeline: the app's
   submits (decode/copy) are charged to the app, the composition to DWM/the protected subsystem.
   Expect the app to look *cheaper*, not dearer, on such content. Nothing in the 07:29 run
   indicates protected content (it is a desktop capture of a normal desktop).

---

## 2. The counter underneath, and what it can and cannot say

Instance grammar (one instance = **one process on one engine of one adapter**):

```
pid_<PID>_luid_0x<HIGH>_0x<LOW>_phys_<N>_eng_<N>_engtype_<TYPE>
```

`Utilization Percentage` is `PERF_100NSEC_TIMER` (`Timer100Ns`): PDH divides the **delta of
`Running Time`** (a raw 100 ns busy-time accumulator) by the elapsed wall time and multiplies by
100. So the value is *busy time / wall time for that pid on that engine*. Three things follow:

- **A blocked process reads 0.** Waiting on a keyed mutex, a fence, or `AcquireSync` is wall time
  in which the process owns no engine slice, so it contributes nothing. **95.8 % cannot be "time
  spent waiting".** A keyed-mutex timeout can make a process look *idle*, never busy.
- **Summing instances of the same pid+engtype can exceed 100 %** — not because the maths is wrong,
  but because those are *different engines*. On this machine one pid has **15** instances on the
  RTX alone (1 × 3D, 6 × Copy, 2 × Encode, plus decode / overlay / security / OFA / VR), and
  **33** 3D instances on the software adapter. Two `3d` instances at 60 % each is a legal reading
  and sums to 120 %.
- **The correct per-pid reading is the max over that pid's instances** (Task Manager's rule), and
  the correct per-engine reading is the **sum over the pids on that same `(luid, phys, eng)`**.

Verified live on this box today:

| Check | Result |
|---|---|
| `Running Time` vs `Utilization Percentage` for DWM's 3D instance | 0.6 % and 0.6 % — the ratio is busy-time/wall-time, confirmed |
| Two LUIDs present | `0x0000f393` (RTX 4070 Ti SUPER, 1550.6 MB dedicated) and `0x00011edf` (**0 MB dedicated, no PnP display device, 33 identically-typed `3d` nodes per pid** — the Microsoft Basic Render Driver / WARP signature) |
| Instances in the set | 528 total; 220 are `3d`; 198 of those belong to `0x00011edf` |
| Encode engine reported twice | `..._eng_6_engtype_videoencode` = 6.40 % and `..._eng_7_engtype_videoencode` = 6.40 % — the **same engine under two indices**; summing by engtype reports 12.8 % |
| Card-wide 3D while idle | **8.7 %** = `ferrous_qt` **7.4 %** + `dwm` 0.9 % + `OpenCode` 0.3 % |

That last row matters twice over. It is the "~8 % desktop baseline" the other tool reports (and its
1.55 GB dedicated matches the "1.6 GB"), which tells us **that tool reports the card-wide busiest
engine** — so a 95.8 % from the same surface would be card-wide too, not the app's.

### The sampler we used has a real bug, and its own log proves it

`C:\Users\Administrator\AppData\Local\Temp\opencode\gpu-matrix.ps1`, `Get-EngineSample` (lines
13-27): it filters to `pid_<pid>_*` (good), then **adds every matching instance into one bucket per
`engtype`** (line 23, `$byType[$type] +=`). That is a sum over engines, not a per-pid reading.

Its own output (`...\gpu-matrix.log`) contains the proof:

```
STATE new idle, pane up      3d   6.1% avg /  10.8% max
STATE new idle, pane hidden  3d  79.6% avg / 105.1% max     <-- impossible for one instance
STATE new encode, pane up    3d  13.0% avg /  25.9% max | videoencode 11.8% avg
```

- **105.1 %** cannot come from a single `(pid, engine)` instance; it is the sum of the RTX 3D
  engine plus some of the 33 WARP `3d` nodes, or of the driver's duplicate indices.
- **79.6 % "hidden" vs 6.1 % "shown"** is the tell: hiding the preview cannot cost 13× more than
  showing it. The summed bucket moved, not the GPU.
- `videoencode 11.8 %` is almost certainly `2 × 5.9` from the `eng_6`/`eng_7` pair above.

By contrast `tools/gpu-probe.ps1` is correct and should be the only sampler trusted: it takes the
**max** per pid (line 330), drops per-instance values above 100 (line 326), and labels
`allProc3dSum` as card-wide and non-additive (lines 27-30).

---

## 3. Staleness, blocking, and "the number that stays put"

What is real:

- The counter instance is **busy time**; a blocked process's value *falls to zero* on the next
  sample. It does not hold a high value because the process is stuck.
- Task Manager repaints its columns on its own sampling cadence (about a second). Between samples
  the displayed number is the last computed one, and after a process stops submitting (or exits)
  the last value can remain on screen until the next refresh. A **screenshot** taken across a
  100 ms stall can therefore show a stale high number — for one refresh, not for minutes.
- PDH itself can hand back an invalid or carried-over sample when an instance disappears
  mid-interval; every careful sampler guards it (`gpu-probe.ps1` discards `< 0` and `> 100`;
  `Running Time` on this driver is presented as a wrapped unsigned 64-bit value, so only its
  *difference* is meaningful — `probe-pid3d.ps1` handles both).

What is *not* documented, and should not be assumed: there is no evidence of a Task Manager defect
that charges one process's engine time to another process. The documented "wrong process" effects
are all **aggregation** effects (Performance tab = all processes; Details tab memory = shared
surfaces counted in several pids) and **adapter** effects (work charged to the LUID that ran it,
which may be GPU 1 while you watch GPU 0).

One mechanical detail that bites both instruments: an instance exists while the process holds GPU
allocations, reads 0.0 % when it is not running on that engine, and **disappears when the process
exits** (or frees its allocations). So a process that is idle can legitimately be absent from one
`Get-Counter` walk and present in the next, and after an exit Task Manager can still be showing the
last value while a counter walk no longer sees the instance at all. Two instruments, two different
windows, one state — they can disagree without either lying.

### Corroborating signs in the 07:29 run

`%TEMP%\ferrous-soak-config-20261205-072931\ferrous-qt.stderr.log`:

| Line | Reading | What it says |
|---|---|---|
| 153 | `[texture] consumer AcquireSync(1) timed out; timeouts= 1` | one keyed-mutex timeout at start-up, then never again |
| 154 / 189 | `engine CPU preview on (a fallback may read its frames)` → `off (shared ring is the source)` | the full-canvas read-back fallback was on for ~1 s, then off. A 1080p BGRA read-back **plus** the Qt upload at 60 fps is ~1 GB/s of copying, i.e. ~60 ms/s of CPU on its own — essentially all of the 64 ms/s that CPU 0.2 % allows |
| 194, 199, … | `uiMaxGap=101.5ms`, later `115.9ms` (463 occurrences) | the GUI thread missed its 16 ms cadence by ~7× throughout — a *stall*, not GPU load |
| 208, 214, 247 | `engine shared stalled`, `shared ring stalled; re-requested (attempt 1/2)` | the preview never delivered: `fps=0.00 frames=6` for the whole run |
| 155 → end | `path=engine shared texture fps=0.00` / `path=local gradient` | the pane showed a static fallback for 7½ minutes |

So the run that produced 95.8 % was a run in which **the preview was broken and static**, the UI
thread was stalling 100+ ms, and the engine was recording 1080p60 with NVENC in-process. A static
preview cannot be repainting a new 1080p texture 60×/s. That is a *cheap* shell state, not an
expensive one — the opposite of what 95.8 % needs.

And the engine log for the same run
(`...\logs\ferrous-studio.log`): **92 `perf:` lines, exactly one with a measured pass** —
line 20, `2026-12-05T12:29:36Z`, i.e. 4 s after launch and **4 s before `output_started`
(12:29:40Z)**, with `sessions 0`, `vram 0 MB`, `kept on by: main preview 100 %`:

```
GPU per pass: main canvas 0.02 ms x10
```

The other **91** lines say `GPU per pass: not measured`. That is not a mystery: timestamp
collection is a stats-consumer switch (`gpu.rs:2587-2590`, and `gpu.rs:3062` drops every reading
when it is off — "a disabled compositor must not keep reporting an old number"), and the stats dock
was closed during the record.

**So the 0.02 ms in that log does not describe the 95.8 % window at all.** It is a ten-frame sample
of the *preview-only, pre-encode* compositor. Citing it as the per-frame cost of the spiky run —
which `docs/wip/gpu/DIAGNOSIS.md` §0/§5 does — is the central error this note corrects.

The compositor number does exist for a comparable encode, in a later run
(`%TEMP%\ferrous-soak-config-20261205-084042\logs\ferrous-studio.log`): every 5 s line reads
`main canvas 0.02 ms x285 … x301` while recording 1080p60 NVENC, i.e. ~300 timestamp samples per
window. The composite pass is genuinely **20 µs**, not a fluke.

---

## 4. What else was on this GPU

Read-only process/file evidence, no launches:

| Client | Evidence | GPU consequence |
|---|---|---|
| Chrome, 20+ processes | `chrome.exe --type=gpu-process` (pid 37732), 20 renderers, `--top-chrome-webui`, extension processes | its own 3D engine share; not ferrous_qt's |
| **Chrome headless** | `chrome.exe --type=gpu-process --headless=new` (pid 11628, started 12/4 22:10 — i.e. **running during the 07:29 soak**) | headless compositing has no vsync: exactly the shape of a spiky 50–90 % 3D graph, charged to pid 11628 |
| Discord | `Discord.exe --type=gpu-process` (pid 5732) | overlay/compositor 3D |
| WebView2 | 5 × `msedgewebview2.exe`, incl. `--type=gpu-process` (pid 3660) | a **separate process** from the shell; the shell's browser page never appears under `ferrous_qt` |
| DWM | pid 2324 | composes every window; 0.9 % at idle |
| OpenCode | pid 32924 | 0.3–0.5 % — the agent's own UI |
| `ffmpeg.exe` | 173 MB copy in `ui-qt\build`; **no ffmpeg process alive** now. The engine log shows video was encoded **in-process, zero-copy** (`h264_nvenc: encoding on the GPU inside Ferrous Studio (zero copy)`, Quality(20) p4, look-ahead 8, B-frames 2, multipass, 12-texture NV12 pool); the `ffmpeg` child was a muxer only (`-c:v copy -c:a aac`) | the "18 orphans" are gone; no orphan during this check; the encode cost is on `engtype_VideoEncode`, not 3D |
| bake-off / render exes | `target\release` holds only `ferrous.exe`, `ferrous-obs-host.exe`; `ui-qt\build` holds `ferrous_qt.exe`, `ferrous_qt_before.exe` | none running |
| WER / crash | `%LOCALAPPDATA%\CrashDumps\ferrous_qt.exe.32840.dmp` (1.1 GB, 08:09:21) + one Application Error at 08:09:17 | a crash at 08:09 — after the 07:29 run, on a *different* binary (`ferrous_qt.exe` was rebuilt at 08:30) |
| Recordings | `C:\Users\Administrator\Videos\2026-12-05 07-29-40.mkv` 88.5 MB, written 07:29:40–07:37:15 | the soak ran ~7.7 min, not 30 |

So: four other hardware-accelerated 3D clients, one of them a *non-vsynced headless* compositor,
were resident on the same engine. None of them can be charged to `ferrous_qt` by the counters — but
all of them can be charged to the **Performance tab's card-wide 3D graph**.

### Build identity — the 95.8 % run is not the binary we have now

| Artifact | Size | Identity | When |
|---|---|---|---|
| the 95.8 % soak | 9,092,096 | SHA-256 `CC97B427…26D37D1` (soak log) | ran 07:29:31 → 07:37:15 |
| next soak (PASS) | 9,096,192 | SHA-256 `2A33E082…C5C2B` | 07:40:24 |
| `gpu-matrix.ps1` run | — | `ui-qt\build\ferrous_qt.exe`, rebuilt | 08:30:38 build, run 08:35 |
| crash of that build | — | `ferrous_qt.exe.32840.dmp` (1.1 GB) | 08:09:21 |
| current build | 9,110,528 | `ui-qt\build\ferrous_qt.exe` | 08:30:38 |

The 13.0 % encode row came from the **08:30 build**, not the 07:29 one, and a crash sits between
them. So "reproduce it on the current build" is not a formality here — the binary that showed
95.8 % no longer exists on disk as a build output.

---

## 5. The arithmetic

| Claim | Number |
|---|---|
| `GPU per pass: main canvas 0.02 ms` at 60 fps | 1.2 ms of engine time per second = **0.12 %** of one engine |
| 95.8 % of one engine, one second | 958 ms of engine-busy |
| … as time per engine frame at 60 fps | **15.97 ms/frame** |
| … as time per present at 240 Hz (the panel) | **3.99 ms/present** |
| The window | 1456 × 899 at DPR 1 = 1.31 Mpx → 3.99 ms/present ≈ **3 ns/pixel**, i.e. on the order of **10³ texel-fetches per output pixel** at this card's fill rate — against ~5–30 for a translucent UI with a few layers |
| The shell's own idle 3D today | **7.4 %** (≈ 1.2 ms/frame at 60 Hz, or 0.31 ms/present at 240 Hz) |
| The 08:30 build, encode with the pane up | **13.0 % avg / 25.9 % max** 3D (gpu-matrix), 6.4 % VideoEncode |
| So 95.8 % would be | **13× the shell's measured idle cost and 7× its measured encode cost** |

Two honest readings of the CPU column, since it is often used as the tiebreaker: 0.2 % of **32
logical processors** is **64 ms of CPU per second** — enough for a 240 Hz present loop (~0.1–0.25 ms
of CPU per present) *and* the 60 Hz engine (12 ms/s). So **CPU 0.2 % does not rule out 240 Hz
presenting**, and it does not prove the shell was blocked. It does leave almost nothing for the
full-canvas fallback: an 8 MB read-back plus the Qt upload at 60 fps is ~1 GB/s of copying, ~60 ms/s
of CPU on its own.

Nothing in the artifacts puts 16 ms/frame (or 4 ms/present) anywhere in this process. That is not
proof of innocence — it is proof that **the measurement to convict or acquit it does not exist yet**.

---

## 6. The decisive experiment

Smallest set that separates "our shell spends 4 ms/present in 3D" from "the 95.8 % was another
process / an aggregate / a stale sample". One run, ~60 s, no rebuild.

### 6.1 The counters (read-only, same interval)

```powershell
# terminal 1 — the per-pid truth AND the card-wide truth, from the same sample
pwsh -File docs\wip\attribution\probe-pid3d.ps1 -Seconds 60
```

It prints, every second: the pid's busiest instance (Task Manager's number), that instance's
**card-wide total** and who else is on it, the pid's 3D-only value, and — at the end — the pid's
`Running Time` delta as ms of engine-busy per second, which is the same quantity computed from the
raw counter (they must agree; that agreement is the sanity check).

### 6.2 The app's own per-frame GPU time, for the whole run

The 07:29 log has no per-pass numbers because the stats consumer was off. Force it on and keep it
on:

```powershell
$env:FERROUS_PERF_LOG = '1'
$env:FERROUS_GPU_STATS = '1'
# the Stats/Performance dock must stay OPEN for the whole run (gpu.rs:2588-2590), or every line
# says "GPU per pass: not measured" again.
```

`GPU per pass: main canvas X ms xN` with `N ≈ 60 × 5` proves collection is live; `X` is the
composite pass only (`perf_pass_ms`, "timestamp queries around the compositing pass",
`gpu.rs:2578`, taken at `gpu.rs:5547`).

### 6.3 The shell's own present rate and cost

```powershell
$env:QSG_RENDER_TIMING = '1'   # Qt logs per-frame sync/render/polish times and the frame cadence
$env:QT_ASSUME_STDERR_HAS_CONSOLE = '1'
```

This is what distinguishes **60 presents/s at 16 ms** from **240 presents/s at 4 ms** — and
`TextureItem::onTick` (`ui-qt/textureitem.cpp:808-843`) calls `window()->update()` unconditionally
every 16 ms while the item exists, so the cadence is worth knowing rather than assuming.

### 6.4 What the readings mean

| per-pid 3D (probe) | `GPU per pass` | `QSG_RENDER_TIMING` | Verdict |
|---|---|---|---|
| ~96 % | ~0.02 ms | ~4 ms/frame at ~240 fps | **real, and it is the shell's present path** — the compositor is innocent; the fix is in Qt/painting (glass overdraw, unconditional `update()`), and `GPU-BUDGET.md` U1/U5/U13 are the right tasks |
| ~96 % | ~0.02 ms | ~60 fps, ~1 ms | real but unexplained by Qt either → next suspect is the capture tone-map / copy path in the same pid (`FERROUS_CAPTURE_STATS=1` prints `tone-mapped N/s avg X ms`) |
| ~10–15 % while card-wide 3D is 90 % | ~0.02 ms | normal | **misattribution**: the 95.8 % was the Performance tab's card-wide 3D (Chrome headless / Chrome / Discord / WebView2 / DWM) |
| ~10–15 % and card-wide ~15 % | ~0.02 ms | normal | the 95.8 % was a stale/spiky sample; the graph was never 50–90 % in that window |
| 0 % while card-wide 90 % | not measured | — | the app was blocked (see 6.5) and the high number belonged to someone else |

### 6.5 The control that closes the "blocked looks busy" question

A process blocked on a keyed mutex is the case the report worries about. It is also the easiest to
test, because the answer is structural: `Utilization Percentage` is
`Δ(Running Time) / Δ(wall)` and `Running Time` does not advance while the process owns no engine
slice. So:

- **Correct reading for a blocked process:** `Utilization Percentage` → **0.0 %**, `Running Time`
  delta → **~0 ms/s**, while its wall-clock time still passes. `AcquireSync` timing out and
  retrying shows up as *idle* engine time, not busy.
- To see it directly: hold a keyed mutex held by another process against a small D3D11 consumer
  (or simply observe the shell during the existing `AcquireSync` timeout in
  `ferrous-qt.stderr.log:153`) and confirm both counters read ~0 for the stalled interval.
- **A sustained 95.8 % therefore cannot be a wait.** If the probe shows a high % *and* a `Running
  Time` delta consistent with it, the process really ran that engine for 958 ms/s and the question
  is what it ran; if the % is high but `Running Time` is ~0, the number is stale and 6.1's
  agreement check will say so.

### 6.6 Stop condition

Run 6.1–6.3 for the *same* state as the 07:29 report (layout restored, preview pane present,
1080p60 NVENC, 60 s after a 10 s settle). If `probe-pid3d.ps1` shows the pid at ≤ ~15 % 3D while
card-wide 3D is what the graph shows, stop: the shell is not the 95.8 %, and the fix list is the
instrument (`gpu-matrix.ps1`'s sum, `docs/GPU-BUDGET.md` §1's own warning) plus whatever *else* was
on the engine. If it shows ~96 %, stop optimising the compositor — go to the present path, with
6.3's per-frame time as the before/after number.

---

## 7. What would make this wrong

- If the 95.8 % was read from the **Processes/Details tab of `ferrous_qt.exe`** at that moment, the
  card-wide explanation is out, and only §6.4's first two rows remain.
- If `QSG_RENDER_TIMING` shows ~240 presents/s and ~4 ms of render time, the shell really is
  spending what the 95.8 % says — and the 13 % in `gpu-matrix.log` was itself under-reported by a
  sampler that was measuring a *different* state (that run's layout had 10 open docks vs the
  restored real profile in the 07:29 run).
- If a rerun reproduces 95.8 % **and** `Running Time` agrees, the "stale sample" row is out.

What does **not** survive in any case: "the engine composited 1080p at 60 fps with `main canvas
0.02 ms`" as an explanation of the 95.8 %. That number is real, and it is 0.12 % of the engine;
the other ~957 ms/s is somewhere the 07:29 log never measured.
