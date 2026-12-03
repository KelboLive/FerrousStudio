# Qt 6 / QML hover-repaint spike — Phase 0 benchmark

Untracked, throwaway benchmark. No git commit. It exists to answer one
question: **does a retained-mode QML shell repaint (and cost) far less on
mouse hover than egui's full-window redraw?**

Short answer: yes. At 1440×860 a complete QML scene pass costs **0.038–0.054 ms**
of GPU time (run-to-run spread is GPU idle-clock state), versus the egui figure
of ~0.8 ms per full-window pass. A pointer that jitters inside a control (real
raw mouse motion, 615 events/s) causes **20 frames in 10 s** (one 90 ms fade),
then nothing. A pointer moving over the inert preview causes **0 frames in 32 s**
while 11,689 mouse events are delivered. Only continuous hover-across-controls
or a real slider drag repaints at the display rate, and even then 3D
utilisation is 0.83–1.20 % at 216–224 fps.

## Environment used

| | |
|---|---|
| OS | Windows 11, 96 DPI, 2560×1440 @ 240 Hz HDR (LG UltraGear+) |
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER, driver 32.0.16.2101 |
| Qt | **6.8.3 LTS**, `msvc2022_64`, installed at `D:\Qt\6.8.3\msvc2022_64` |
| Qt install | `aqtinstall 3.3.0` (`python -m aqt install-qt windows desktop 6.8.3 win64_msvc2022_64 -O D:\Qt`) |
| Compiler | VS 18 Community, MSVC 19.52.37029 (Qt's msvc2022 binaries link fine) |
| CMake / Ninja | 4.5.1 / 1.13.2 |
| Renderer | QRhi D3D11, threaded render loop, animation vsync 4.17 ms (from `QSG_INFO=1`) |

## Build

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S qt-spike -B qt-spike\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64
cmake --build qt-spike\build
D:\Qt\6.8.3\msvc2022_64\bin\windeployqt.exe --release --qmldir qt-spike ^
      qt-spike\build\ferrous_qt_spike.exe
```

`windeployqt` only exists to make `qt-spike\build\ferrous_qt_spike.exe`
self-contained; without it, put `D:\Qt\6.8.3\msvc2022_64\bin` on `PATH`.
`build/` is generated (≈108 MB with the deployed Qt runtime) and can be deleted.

## The app

`Main.qml` + `Theme.qml` (singleton) + four small components. 1440×860 dark
window that mimics Ferrous's proportions:

* 54 px toolbar (project/scene/source buttons, LIVE chip, Record, Settings)
* 240 px left panel — SCENES and SOURCES `ListView`s (15 hoverable rows)
* centre preview placeholder (`Rectangle`, no video, no timers)
* 330 px Controls panel — `TabBar` with Video/Audio/Output/Filters pages,
  six `Slider` rows per page, buttons, toggles
* 180 px mixer — six `ChannelStrip`s with vertical faders, static meters,
  mute/solo buttons, master readout

Hover feedback everywhere is an explicit `HoverHandler` (or `Slider.hovered`)
plus a 90 ms `ColorAnimation` on the affected colours. Nothing runs when the
pointer is still; the QML's only looping animation is the opt-in 8 px stress
probe (`FERROUS_BENCH_STRESS=1`), which is off in every benchmark run.

## Measure

One command per configuration:

```powershell
pwsh -File qt-spike\measure\run-bench.ps1 -Anchor controls -HoverMotion jitter
pwsh -File qt-spike\measure\run-bench.ps1 -Anchor center   -HoverMotion jitter
pwsh -File qt-spike\measure\run-bench.ps1 -Anchor controls -HoverMotion sweep
```

Each run starts the app, starts `gpu-sample.ps1`, injects the phases, stops the
app, and writes `qt-spike\measure\runs\<anchor>-<motion>\report.md` plus the raw
`frames.csv`, `gpu.csv`, `per-second.csv` and `phases-*.json`.

Phases: **8 s idle, 10 s hover, 8 s click-drag, 6 s after** (≈0.15 s setup
overhead per phase, hence 8.2/10.2/8.2/6.2 in the tables).

Injection (same method as the egui measurements):

* real relative input: `mouse_event(MOUSEEVENTF_MOVE, +2/+1, -2/-1)` about
  every 1 ms, alternating so the pointer stays on the anchor;
* `SetCursorPos(anchor)` once per second to undo drift (this emits no raw
  motion);
* hover = jitter on a control (Temperature slider handle, client 1255,344);
  centre = jitter on the inert preview; sweep = real vertical motion that
  crosses controls so hover feedback must keep re-animating (worst case);
* drag = press on the slider and slide ±, which changes its value every frame
  (worst case for repaints);
* the window is raised and made foreground before every phase; `WindowFromPoint`
  is re-checked at every recentre and re-raised on failure. All runs below had
  0 repairs and 0 hit-test failures, with the window foreground at every phase
  start.

GPU: `measure/gpu-sample.ps1` enumerates the pid's exact GPU Engine instance
paths once and takes 1 s samples from **one** PDH query (the broad query can
fail on this machine). It reports the busiest 3D engine (`3D`), all-engine sum,
Copy, and the overall max. `3D %` × 10 ms is GPU ms per second; dividing by the
frames presented in that second gives **GPU ms per full-window pass**.

Frames/input: with `FERROUS_BENCH_LOG` set, `main.cpp` writes
`epoch_ms,frames,mouseMoves,mousePresses` once per second using a plain 1 s
QTimer that only writes a line (it never touches QML). `frameSwapped` on the
render thread supplies the frame count, and an application event filter counts
mouse moves that actually reach Qt.

Two extra diagnostics, off by default:

* `FERROUS_BENCH_STRESS=1` runs one tiny looping animation (an 8 px dot
  crossing the window). Used by `measure/stress-probe.ps1` to measure the fixed
  per-frame cost and the present-rate ceiling.
* `FERROUS_BENCH_SIZE=1920x1140` changes the window size for the area-scaling
  check.

## Results

Hardware/driver above, app window 1440×860 (1.24 MP), D3D11.

### 1. Hover on a control, pointer jitter (the direct comparison) — `controls-jitter`

| phase | dur s | 3D min % | 3D avg % | 3D max % | frames | fps | moves/s | GPU ms/pass | CPU % |
|---|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 0.000 | 0.000 | 0.000 | 27 | 3.3 | 10 | 0.000 | 0.06 |
| **hover** | **10.2** | **0.000** | **0.000** | **0.000** | **20** | **2.0** | **614** | **0.000** | **0.33** |
| drag (slider value) | 8.2 | 1.191 | 1.197 | 1.203 | 1,798 | 219.7 | 617 | 0.054 | 3.51 |
| after (parked) | 6.2 | 0.000 | 0.000 | 0.000 | 24 | 3.9 | 2 | 0.000 | 0.08 |

The 20 hover frames are exactly the single 90 ms colour transition on entry
(225 fps × 0.09 s); the previous run of the same configuration counted 12
frames. After it settles the window presents **zero frames for the remaining
~10 s** while Qt receives ~615 real mouse-move events/s. Idle's 27 frames are
the window-raise/exposure at phase start; after that idle is exactly 0.

The drag figure varied between runs (0.907 % / 0.041 ms on one run, 1.197 % /
0.054 ms here) because the GPU sits at idle clocks at <1 % load; the intra-run
min/avg/max are tight (±0.5 %). The sweep-hover figure below is the more stable
continuous-load case.

### 2. Hover over the inert preview — `center-jitter`

| phase | dur s | 3D avg % | frames | moves/s | CPU % |
|---|---|---|---|---|---|
| idle | 8.2 | 0.000 | 0 | 10 | 0.00 |
| hover | 10.2 | 0.000 | 0 | 615 | 0.47 |
| drag (no target) | 8.2 | 0.000 | 0 | 642 | 0.57 |
| after | 6.2 | 0.000 | 0 | 3 | 0.00 |

Whole 32 s run: **27 frames total** (all at startup) while **11,689 mouse
moves** reached Qt. Zero GPU work, ~0.47 % of the 16 logical processors visible
to the process (≈0.08 core) just to process input. egui would have rebuilt and
redrawn the entire window on those moves.

CPU % in these tables is the process's share of all 16 logical processors
(Task-Manager style), so 3.4 % ≈ 0.55 of one core.

### 3. Continuous hover across controls (worst case) — `controls-sweep`

| phase | dur s | 3D min % | 3D avg % | 3D max % | frames | fps | GPU ms/pass | CPU % |
|---|---|---|---|---|---|---|---|---|
| idle | 8.2 | 0.000 | 0.006 | 0.048 | 55 | 6.8 | 0.009 | 0.04 |
| **hover** | **10.2** | **0.696** | **0.829** | **0.904** | **2,192** | **216.0** | **0.038** | **3.60** |
| drag | 8.2 | 0.901 | 0.905 | 0.911 | 1,831 | 223.9 | 0.040 | 3.51 |
| after | 6.2 | 0.000 | 0.000 | 0.000 | 26 | 4.2 | 0.000 | 0.08 |

Even while hover animations restart continuously, QML uses **0.83 % 3D at
216 fps**. At the 30 fps of the egui figure that would be ≈0.11 % 3D.

### 4. Fixed per-frame cost and present-rate ceiling — `stress-probe.ps1`

One 8 px dot animating across the window, no UI changes:

| window | area | 3D avg % | fps | GPU ms/pass |
|---|---|---|---|---|
| 1440×860 | 1.24 MP | 0.45 | 219.0 | 0.021 |
| 1920×1140 | 2.19 MP | 0.55 | 219.4 | 0.025 |

So the ceiling is ~220 fps on this 240 Hz display, and a complete scene pass is
0.02 ms even when almost nothing in the scene changes. A 1.77× area increase
costs only 1.18–1.22× GPU, i.e. there is a large fixed per-present cost plus a
small fill term — not a linear "redraw every pixel" cost.

## Verdict

* **Does QML hover stay well under egui's ~0.8 ms/full-window pass?** Yes, by
  roughly 15–20×: 0.038 ms/pass worst case for continuous hover across controls,
  0.054 ms/pass for a value-changing slider drag, 0.021 ms/pass for the minimal
  animation probe, and effectively **0 ms and 0 frames** for a pointer that
  stays inside one control or over inert UI. Normalised to 30 fps the sweep
  hover is 0.11 % 3D versus egui's 2.3 % (4.2 % peak).
* **Redraw behaviour:** fully retained. A mouse move alone never dirties the
  scene; only hit-state changes and animation ticks do. A hover transition is a
  ~90 ms burst (12–20 frames at 225 fps) and then silence. A slider drag, which
  changes a value every input event, runs at the display ceiling (~224 fps,
  0.04–0.05 ms/pass). Idle and parked-pointer phases present zero frames.
* **Feel/layout:** the same proportions and control types (240 px scene/source
  list, tabbed 330 px controls, 180 px six-channel mixer, hover highlight with
  a 90 ms colour fade). Hover starts within one frame and animates at 225 fps,
  so it is smoother than a 30 fps egui redraw (which updates in one step). The
  layout is visually comparable; nothing here needs immediate-mode behaviour.
* **Blockers:** none. Qt 6.8.3 LTS installed cleanly, MSVC 19.52 linked
  against the msvc2022 Qt binaries, Quick Controls (Basic style) deployed
  without WebEngine. Two harmless CMake policy warnings (CMP0156, QTP0001).

## Caveats

* Shell only: no video, canvas, blur/shadow effects or HDR tone-mapping. Those
  dominate Ferrous's full-app GPU numbers; this spike isolates the UI shell.
* Absolute ms scale with window area and content. At 1440×860 the worst hover
  pass is 0.038–0.045 ms; at 1920×1140 the same sweep is 0.045 ms. Extrapolating
  to 2560×1440 gives roughly 0.06–0.08 ms — still ~10× under 0.8 ms.
* `GPU Engine \Utilization Percentage` is reported in 0.01 % steps; at 225 fps
  that is ~0.004 ms/pass of quantisation, which is why the phase tables show
  min/avg/max rather than a single number.
* The egui baseline was measured elsewhere; compare **per pass**, not per
  second. The QML rows above also list fps so the per-second figures can be
  normalised.
* `src` untouched: everything here is under the untracked `qt-spike/`
  directory, and `qt-spike/build/` and `qt-spike/measure/runs/` are generated.
