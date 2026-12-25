# Windows GPU scheduling, capture and encoder budget

> **Ported from `main` (`c62a670`), 2026-12-09.** The OS/NVIDIA analysis and the measurement traps
> stand; the "Ferrous in code" facts were checked at `15d7601` and have moved. §6.1's line numbers
> are all stale (the engine and renderer were reorganised), "session reuse" now means encoder
> groups plus the shared NV12 ring (BEYOND-OBS B1), and gap §6.3.4 is partly done - `wgc.rs` calls
> `SetMinUpdateInterval` on 24H2+. §7.3 is a 1.1.4-era run. For what "GPU %" means in this app now,
> `HUNT-PRESENT.md` §0 and `GPU-BUDGET.md` §6 are authoritative (PDH engine time is
> context-scheduled time, not execution time); for capture-path costs, `AUDIT-CAPTURE.md`.

This is a working note for the `perf/gpu-budget` line: what Windows and the NVIDIA driver do with
Ferrous Studio's GPU work, which levers a capture application actually owns, and how to measure the
result without trusting a single "GPU %" number. It is deliberately conservative: settings that are
driver- or machine-specific are presented as tests, not as defaults.

**Status.** Research note, 2026-12-01. No production code was changed to write it. The Windows
measurements were taken without changing system settings on the host below; the Ferrous facts were
checked against commit `15d7601`.

**Test host for `[M]`**

| | |
|---|---|
| CPU | AMD Ryzen 9 7950X3D |
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER |
| Driver | 621.01 (`nvidia-smi`), Windows device version `32.0.16.2101` |
| OS | Windows 11 Pro, build 26200 |
| ffmpeg | 9.0.2-full_build (gyan.dev) |

**How to read the tags**

| Tag | Meaning |
|---|---|
| `[D]` | Documented by Microsoft, NVIDIA or the OBS project. Link in **Sources**. |
| `[C]` | Verified in this tree at `15d7601`; file and line in **Appendix A**. |
| `[M]` | Measured on the host above for this note; commands and results in **Appendix B**. |
| `[R]` | A measurement already recorded in the repository (a code comment or doc), not re-run here. |
| `[I]` | Inference or engineering judgement. Needs a test on the target machine before it is a rule. |

The important consequence of the tags: a `[D]` claim is safe to repeat; a `[I]` claim is a hypothesis
with a suggested test, not a recommendation to apply blindly.

**Short version.** Leave HAGS, Game Mode, MPO and VRR at the OS/driver default until an A/B on that
machine says otherwise; cap the game below the refresh and leave 5–10% GPU headroom; keep the game,
Ferrous and the display on one adapter; capture with WGC and encode with NVENC without a CPU round
trip; use LL/ULL + p5 + no look-ahead for live and HQ + look-ahead + QRES for recording; measure with
NVML's encoder counter and per-engine PDH counters, not Task Manager's headline; and never set the
MMCSS `GPU Priority` value, because Microsoft documents it as unused.

Out of scope: AMD/Intel encoders, Linux, overclocking/undervolting, and kernel/driver changes.

---

## 0. The budget model

A 60 fps frame is 16.7 ms. The mistake is to treat "the GPU" as one resource. A modern GPU has
independent engines (3D, compute, copy, video decode, video encode, display), and each has its own
queue and clock domain. Microsoft's Task Manager documentation says this directly: an engine is an
independent unit of silicon that can be scheduled and run in parallel with the others `[D]`
(`MS-TASKMGR`).

For a gaming + streaming PC, the consumers are:

| Consumer | Engine it mostly uses | What it costs | Can Ferrous remove it? |
|---|---|---|---|
| The game | 3D (plus compute) | The frame budget the player feels | No |
| DWM / desktop composition | 3D or a display plane | A copy/compose per changed desktop frame; near zero when an app is in independent flip | Only by changing the game's display mode |
| WGC capture | 3D + copy | One GPU-to-GPU copy into Ferrous's ring; callbacks at the captured item's composition rate (driver/build dependent) | Partly: cap, idle, or use dirty regions on 24H2+ |
| Ferrous compositor | 3D | Scene draw, filters, NV12 conversion, preview | Partly: simpler scenes, fewer GPU effects, preview cap |
| NVENC | VideoEncode (plus CUDA for some tools) | Encoder engine time; look-ahead/AQ/multipass also use CUDA | Yes: preset/tuning/features, session reuse |
| NVDEC (Link, media) | VideoDecode | Decode engine; a copy if the frame leaves the GPU | Partly: keep it on the GPU, avoid CPU readback |
| Browser source | CPU (Ferrous) or 3D (CEF/WebView2) | CPU decode or a browser GPU process | Yes: cap fps, hide/stop, static images |
| Ferrous preview window | 3D + present | A present per UI frame, capped separately | Yes: 30 fps when unfocused, lower window cap |

Two rules follow from the table.

1. **"GPU 100%" almost never means "all of the GPU".** A 4K NVENC encode can peg the Windows
   VideoEncode counter while the 3D engine is idle, or peg the 3D counter while NVML reports very
   little SM time. Section 7 shows a measured example of exactly that.
2. **Zero-copy is not copy-free.** Ferrous's GPU capture path copies each accepted WGC texture into a
   shared ring texture so the compositor can open it on its D3D12 device `[C]` (`wgc.rs:136-179`,
   `ferrous-link/src/gpu_ring.rs:1-20`). At 4K60 BGRA that is about 33 MB per frame, or 2 GB/s one
   way, before the compositor samples it `[I]` (arithmetic in §4.7). "Zero-copy" means no CPU round
   trip, not no GPU bandwidth.

The latency chain is separate from the throughput budget:

```
game render -> game present queue -> DWM compose / direct flip -> display scanout
                                  \-> WGC frame -> Ferrous ring -> composite -> readback/NV12
                                      -> NVENC (look-ahead/B-frames) -> mux -> network
```

Every arrow can add a frame. The encoder's look-ahead and B-frames deliberately add frames; the
capture ring adds up to one; the preview adds another present. A configuration that wins on GPU
percentage can still lose on latency, and vice versa. Section 3.3 separates the two.

---

## 1. Windows GPU scheduling and presentation

### 1.1 WDDM, VidSch and Hardware-Accelerated GPU Scheduling (HAGS)

Before HAGS, a high-priority CPU thread in the WDDM GPU scheduler (VidSch) coordinated, prioritised
and scheduled work submitted by applications. HAGS moves most of the high-frequency work — quantum
management and context switching across engines — onto a scheduling processor on the GPU. Windows
still decides which applications have priority `[D]` (`MS-HAGS`). It requires hardware support and a
WDDM 2.7 driver, shipped as an opt-in in Windows 10 2004, and Microsoft's stated expectation was that
most users would not notice a change `[D]`.

What HAGS is **not**:

- It is not an FPS boost. It reduces submission/scheduling overhead and can reduce latency; Microsoft
  explicitly framed the first phase as modernisation, not free performance `[D]`.
- It is not per-application. An application cannot enable it for itself; it can only query whether
  the adapter has it on `[D]` (`D3DKMT_WDDM_2_7_CAPS`, see below).
- It is not universally better. The two most-cited vendor positions disagree, which is the clearest
  evidence that this is machine-specific:
  - The OBS knowledge base says HAGS "may cause performance issues and failures with OBS and hardware
    encoders" and recommends disabling it **as a troubleshooting step** `[D]` (`OBS-HAGS`).
  - NVIDIA's OBS guide says that above roughly 95% GPU utilisation Windows starts prioritising the
    game over everything, and that HAGS "will automatically balance the different workloads" so the
    game, stream and other apps can run at once `[D]` (`OBS-NVENC`).
  - OBS itself changed behaviour with HAGS: since 29.1.2 it adjusts the GPU priority level when HAGS
    is enabled `[D]` (`OBS-2912`). Its current D3D11 device code (when built with the GPU-priority
    option) asks for `D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH` when HAGS is on and `REALTIME` when it is
    off, then also calls `IDXGIDevice::SetGPUThreadPriority` `[D]` (`OBS-D3D11`).

**How to query it.** OBS reads the adapter's WDDM 2.7 capabilities with
`D3DKMTOpenAdapterFromLuid` + `D3DKMTQueryAdapterInfo(KMTQAITYPE_WDDM_2_7_CAPS)` and checks
`HwSchSupported`, `HwSchEnabled` and `HwSchEnabledByDefault`; on 21H2+ it also queries the 2.9 caps
for the driver's support state `[D]` (`OBS-D3D11`). Ferrous does not query this today `[C]`
(no source match for `KMTQAITYPE_WDDM_2_7_CAPS`). That is a cheap, read-only diagnostic to add to the
log and the preflight report.

**Do not** script the undocumented `HwSchMode` registry value. Microsoft documents the Settings
toggle, not the value; on the test host the value was absent `[M]`, so do not key automation off it.
Use Settings for a user change, and the caps query for a diagnostic.

### 1.2 Flip model, present and waitable objects

The presentation path determines how many copies a frame makes before scanout.

- **BitBlt model**: the runtime copies the back buffer into a DWM redirection surface on every
  `Present`; DWM then reads that surface. That is at least one extra read/write of the whole frame
  `[D]` (`MS-FLIP`).
- **Flip model** (`DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL` / `FLIP_DISCARD`): the back buffers are shared
  with DWM, which composes straight from them. In windowed mode this is the large win; it also gives
  present statistics and lower latency `[D]` (`MS-FLIP`, `MS-FLIP-BLOG`).
- **DirectFlip / independent flip (iflip)**: when the swap chain matches the screen and the window
  covers it, DWM can scan out the application's buffer directly and go to sleep; other desktop content
  can demote it back to composition or use a multiplane-overlay plane `[D]` (`MS-FLIP-BLOG`).
- **Waitable object**: create the swap chain with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`,
  then wait on `GetFrameLatencyWaitableObject()` before rendering each frame. In independent flip this
  can get down to one frame of latency, with a graceful fallback when composed `[D]` (`MS-WAIT`,
  `MS-FLIP-BLOG`).

`Present`'s `SyncInterval` is the other half:

- `1` (the usual) waits for the next vertical blank; `2..4` wait for that many blanks. This caps the
  producer at the display rate and adds up to a refresh of latency.
- `0` presents without waiting for a blank. In a windowed flip-model swap chain, tearing is only
  allowed when the swap chain was created with `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` **and** the present
  passes `DXGI_PRESENT_ALLOW_TEARING` with `SyncInterval = 0`; it cannot be used in fullscreen
  exclusive mode `[D]` (`MS-PRESENT`).
- `SetMaximumFrameLatency` controls how many frames may be queued. OBS creates a flip-discard swap
  chain with the waitable flag and raises maximum frame latency to 16 to avoid `Present` stalls `[D]`
  (`OBS-D3D11`). That is a throughput/latency trade, not a free win.

**Ferrous's own present path.** The window is eframe 0.37 with wgpu 30, preferring D3D12 on Windows
`[C]` (`app/src/main.rs:170-194`, `Cargo.toml:68,75`). Ferrous does not create the swap chain or set
the present mode itself; it inherits eframe/wgpu's default (auto-vsync). The compositor is offscreen;
the window only shows the preview, which is already capped when unfocused `[C]` (`app/src/app.rs`
preview cap; `docs/archive/PERFORMANCE.md`). So the game's present path is not something Ferrous controls;
the levers Ferrous has are its preview window and its capture/encode path.

**Practical reading:** if a game is windowed, the flip model is the single biggest presentation win.
If it is borderless and covered by nothing, Windows can still give it independent flip. If a capture
overlay or another window is on top, DWM composes and the cost returns `[D]` (`MS-FLIP-BLOG`). That
is one mechanism by which "just capturing" can cost the game frame time `[I]`; confirm with
PresentMon's present mode on the actual driver rather than assuming it.

### 1.3 DWM, fullscreen optimisations and "Optimizations for windowed games"

DWM always owns the desktop in windowed and borderless modes. In true fullscreen exclusive (FSE),
the game owns the display and DWM is bypassed; overlays then have to intercept the game's rendering,
which is why FSE is hostile to overlays and anticheat `[D]` (`MS-FSO`).

Windows 10's **Fullscreen Optimizations** makes an FSE game run as an optimized borderless window:
DWM recognises a fullscreen borderless window with nothing else on screen and gives it the display
and almost all of the GPU, so performance is intended to match FSE while Alt-Tab and overlays still
work. When an overlay such as Game Bar appears, DWM takes control back and a small composition cost
returns `[D]` (`MS-FSO`). For a capture app this is usually good news: the game is a normal
flip-model window that WGC can capture.

Windows 11's **Optimizations for windowed games (OWG)** upgrades DirectX 10/11 windowed and
borderless games from the blt model to the flip model. That lowers presentation latency and is what
lets Auto HDR and variable refresh rate work in those modes `[D]` (`MS-OWG`, `MS-OWG-BLOG`). It
applies to DX10/DX11; DX12 games already use the modern path `[D]`. It is a system-wide switch with
per-app overrides, and a game restart is required `[D]` (`MS-OWG-SUPPORT`).

Implications:

- A game in **borderless windowed** is the easiest case for WGC and for overlays, and is the mode to
  recommend for a single-PC stream. It is not automatically slower than FSE on modern Windows `[D]`.
- A game in **true FSE** is the hardest case for composition-based capture. WGC may still work on
  some drivers/configurations, but it is the case to test per game `[I]`. Hook/injection capture is
  the alternative, with the anticheat and stability costs in §4.4.
- Disabling Fullscreen Optimizations per `.exe` is a troubleshooting step Microsoft documents
  `[D]` (`MS-FSO`), not a default. It can make capture harder, not easier.

### 1.4 Multi-plane overlay (MPO)

MPO lets the display hardware scan out several planes (the DWM swap chain plus application/video
planes) and blend them, instead of DWM rendering everything into one buffer. It is a WDDM 1.3 /
Windows 8.1 feature; plane 0 is DWM's swap chain and the others can be assigned to suitable
application surfaces `[D]` (`MS-MPO`, `MS-MPO-HW`). DWM can use an MPO plane to keep an application
in a direct-scanout path while other content is present, which saves power and can reduce latency
`[D]` (`MS-FLIP-BLOG`, `MS-COMP-SWAP`).

What matters for a capture app:

- MPO is a **presentation optimisation**, not a quality setting. It changes which surface the display
  scans out. It can engage and disengage per frame as windows appear, which is why driver bugs in this
  area show up as flicker or stutter rather than as a steady performance number `[D]`/`[I]`.
- NVIDIA publishes an MPO disable/restore registry file as a **troubleshooting** step, and notes that
  from release 610 MPO is supported on all monitors in multi-monitor configurations on Blackwell GPUs
  `[D]` (`NV-MPO-KB`). That is not a recommendation to disable it globally.
- A capture consumer can keep a window from being the only thing on screen, which can demote it from
  independent flip to composition `[D]` (`MS-FLIP-BLOG`). Whether MPO rescues the direct-scanout path
  in that moment is driver-specific `[I]`.

**Rule:** leave MPO at the Windows/driver default. Only disable it as a reversible diagnostic when
there is a reproducible flicker/stutter that correlates with a second monitor or with capture, and
record the driver version before and after.

### 1.5 Variable refresh rate, Game Mode and Game DVR

**Variable refresh rate (VRR).** The Windows VRR toggle (Windows 10 1903+) augments G-SYNC /
FreeSync / Adaptive-Sync; it does not replace the driver/monitor setting. It exists to give DirectX 11
fullscreen games that do not support VRR natively a path to it, and it is off by default `[D]`
(`MS-VRR`). OWG extends VRR to windowed/borderless DX10/11 games `[D]` (`MS-OWG-BLOG`). If a game
stutters only with VRR on, Microsoft's own advice is to turn the Windows toggle off and retest `[D]`.

For streaming, a frame cap slightly below the maximum refresh keeps the display inside the VRR range
and avoids the latency penalty of a queue that is always full; NVIDIA documents this for its Max Frame
Rate feature `[D]` (`NV-MAXFPS`).

**Game Mode.** Microsoft's support page says Game Mode prioritises the gaming experience by turning
background work off: it prevents Windows Update driver installs and restart notifications while a game
runs, and "helps achieve a more stable frame rate depending on the specific game and system". It is on
by default `[D]` (`MS-GAMEMODE`). The older developer documentation is more explicit: Game Mode grants
a foreground game "exclusive or priority access to hardware resources", and the gain depends on what
else is running `[D]` (`MS-GAMEMODE-DEV`).

That is exactly why it is not a universal win for a capture PC:

- NVIDIA's OBS guide says to enable Game Mode because it prioritises the game **and** the streaming
  software `[D]` (`OBS-NVENC`).
- OBS's own troubleshooting guide says Game Mode prioritises the game and "can negatively impact other
  processes like OBS Studio"; it recommends leaving it on only on Windows 10 1809+ and disabling it on
  older builds `[D]` (`OBS-ENC`).

The honest summary: Game Mode gives the foreground game priority. On a machine with headroom that
changes nothing; on a saturated machine it can take time away from the encoder/compositor. Test it
with the actual game and scene; do not ship "Game Mode on" as a hard requirement.

**Game DVR / background recording.** Xbox Game Bar's "Record what happened" keeps a rolling buffer of
recent gameplay `[D]` (`MS-GAMEDVR`). It is a second recorder competing for the same encoder and disk,
so it costs resources while a game runs `[I]`; on NVIDIA it can hold an NVENC session `[I]`. OBS's
guide recommends disabling Game DVR when OBS is recording `[D]` (`OBS-ENC`). Ferrous has its own replay
buffer, so running both is rarely useful.

### 1.6 The "95% cliff"

NVIDIA's guide states that when GPU utilisation is above about 95%, Windows starts prioritising the
game over everything else, which can make the stream lag; HAGS is offered as the balancing mechanism,
and running OBS as administrator is offered as the fallback because it lets OBS request a higher GPU
scheduling priority `[D]` (`OBS-NVENC`).

Treat the 95% as NVIDIA's empirical rule of thumb, not a documented Windows threshold `[D]`/`[I]`.
The mechanism is real: the GPU scheduler and Game Mode favour the foreground game, and a capture app
that needs a slice of the 3D engine at the same time can miss its deadline. The practical fixes are
the boring ones NVIDIA lists: cap the game's frame rate, use borderless, lower game settings or
resolution, and leave 5–10% GPU headroom. Ferrous's own equivalent is to keep the scene and preview
cheap and to avoid a full-rate preview behind the game `[C]` (`docs/archive/PERFORMANCE.md`).

---

## 2. Process, thread and GPU priority

There are four different things people call "GPU priority". Keeping them apart prevents most bad
registry advice.

| Thing | API / location | Scope | What it actually does |
|---|---|---|---|
| CPU process priority | `SetPriorityClass` | Process | Changes the base priority of every thread in the process |
| CPU thread priority | `SetThreadPriority` | Thread | Moves one thread up/down within the process class |
| MMCSS task priority | `AvSetMmThreadCharacteristics` | Thread | Lets MMCSS boost a time-sensitive thread, including above normal class limits |
| GPU scheduling class | `D3DKMTSetProcessSchedulingPriorityClass` | Process (GPU contexts) | Tells the WDDM scheduler this process's GPU work is high/realtime |
| GPU thread priority | `IDXGIDevice::SetGPUThreadPriority` | D3D device | Relative priority of this device's GPU contexts |
| Adapter preference | Windows Graphics settings / `UserGpuPreferences` | Application | Chooses iGPU vs dGPU, not priority |

### 2.1 CPU priority classes and threads

Windows maps a process priority class and a thread priority value to a base priority from 1 to 31
`[D]` (`MS-PRIO`). The normal class with `THREAD_PRIORITY_NORMAL` is 8; `ABOVE_NORMAL` is 9;
`HIGHEST` is 10; `TIME_CRITICAL` is 15. A realtime process with `TIME_CRITICAL` is 31.

- `HIGH_PRIORITY_CLASS` preempts normal and idle processes and is allowed for a normal user token.
  Microsoft warns that a high-priority thread running for a long time can starve the system `[D]`.
- `REALTIME_PRIORITY_CLASS` is different: it requires the `SeIncreaseBasePriorityPrivilege`
  ("Increase scheduling priority"), which is granted to Administrators by default. Without it, the
  highest a process can reach is High `[D]` (`MS-SECPRIO`, `MS-WMI-PRIO`). Microsoft advises almost
  never using it because it interrupts mouse/keyboard and disk-flushing threads `[D]`.
- Setting a thread's priority within the process class does **not** require that privilege. So an
  ordinary app can set its own worker to `ABOVE_NORMAL` or `HIGHEST`; it cannot create a realtime
  process without the privilege.

Ferrous uses this conservatively: the render thread is raised to `ABOVE_NORMAL` `[C]`
(`engine/lib.rs:2527-2535`), and the NVENC worker to `THREAD_PRIORITY_HIGHEST` `[C]`
(`ferrous-nvenc/src/encoder.rs:1202-1225`). The UI thread and source threads stay at normal. That is
the right shape: raise the threads with deadlines, not the whole process.

### 2.2 MMCSS

The Multimedia Class Scheduler Service lets a thread register for a named task (`Audio`, `Capture`,
`Distribution`, `Games`, `Playback`, `Pro Audio`, `Window Manager`) with
`AvSetMmThreadCharacteristics`. MMCSS then boosts it according to the task's registry settings and
category: High is 23–26, Medium 16–22, Low 8–15, with the exact value depending on the base priority,
the requested `AvSetMmThreadPriority` and how much CPU the category is using `[D]` (`MS-MMCSS`).

This is how a non-admin process can get a thread above priority 15. It is designed for periodic,
latency-sensitive work, not for "make everything faster".

Two details that matter:

- `SystemResponsiveness` under
  `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile` reserves a percentage
  of CPU for low-priority work; values below 10 or above 100 are clamped to 20, and 100 disables MMCSS
  `[D]`. Do not "tune" this to 0 on a capture PC; it can make the desktop and encoder starve.
- The `GPU Priority` value under `...\SystemProfile\Tasks\<task>` is documented with the range 0–31
  and the sentence **"This priority is not yet used."** `[D]` (`MS-MMCSS`). On the test host the
  `Games` task already has `GPU Priority = 8` `[M]`, which is the value many guides tell people to
  set. Changing it is a no-op with respect to GPU scheduling. The real GPU lever is the D3DKMT class
  in §2.3.

Ferrous registers its WASAPI audio callback threads with the `"Audio"` task `[C]`
(`ferrous-audio/src/lib.rs:89-121`). It does not register video capture callbacks; that is not
obviously needed (the WGC callback is short and mostly a GPU copy), but a `"Capture"` registration is a
plausible experiment if capture callbacks are seen missing deadlines under CPU load `[I]`.

### 2.3 GPU scheduling class and GPU thread priority

`D3DKMTSetProcessSchedulingPriorityClass(process, class)` is exported by `gdi32.dll` and takes the
enum from `d3dkmthk.h`: `IDLE` (0), `BELOW_NORMAL` (1), `NORMAL` (2), `ABOVE_NORMAL` (3), `HIGH` (4),
`REALTIME` (5) `[D]` (`MS-D3DKMT`, `MS-D3DKMT-ENUM`). It changes how the WDDM scheduler treats the
process's GPU contexts. It is not the CPU priority class, even though the names are similar.

`IDXGIDevice::SetGPUThreadPriority(priority)` is the per-device relative lever. In relative mode the
value is -7..7, with 0 normal and -7 idle; bit 30 selects an absolute mode with 0..31, including
soft/hard realtime `[D]` (`MS-SETGPU`). Microsoft's own remarks warn that misuse can impede rendering
and hurt the user experience `[D]`.

How OBS uses them (current D3D11 code):

- Query HAGS state from the adapter caps.
- `D3DKMTSetProcessSchedulingPriorityClass(GetCurrentProcess(), HAGS ? HIGH : REALTIME)`.
- `IDXGIDevice::SetGPUThreadPriority(GPU_PRIORITY_VAL)`.
- Log failure as a debug message; OBS logs a setup failure with "(not admin?)" `[D]` (`OBS-D3D11`).

The HAGS-dependent choice is not cosmetic: OBS 29.1.2's release notes say it "adjusted GPU priority
level when Hardware-Accelerated GPU Scheduling (HAGS) is enabled" to fix freezes and driver crashes
some users had with NVIDIA Audio Effects filters `[D]` (`OBS-2912`). In other words, REALTIME was
not universally safe once HAGS was on.

**What Ferrous does today** `[C]` (`engine/lib.rs:2568-2588`):

```text
if video.gpu_priority {
    for class in [HIGH (4), REALTIME (5)] {
        if D3DKMTSetProcessSchedulingPriorityClass(me, class) succeeds { log; return; }
    }
}
```

Consequences:

1. Because HIGH normally succeeds, Ferrous **stops at HIGH and never tries REALTIME**, regardless of
   HAGS. The `docs/archive/PROGRESS.md` line "GPU priority realtime/high like OBS" is therefore only true on
   the failure path `[C]` (`docs/archive/PROGRESS.md:1571`).
2. Ferrous does not call `SetGPUThreadPriority` at all `[C]` (no source match for it).
3. The Stats dock shows "GPU priority: limited (not administrator)" whenever the process is not
   elevated, even if the GPU-priority setting is off or the HIGH class was granted `[C]`
   (`app/src/docks.rs:528-529`). It is reporting elevation, not the granted class.
4. The setting's tooltip recommends running as administrator and having Game Mode on `[C]`
   (`app/src/settings_ui.rs:833-835`). Both are stronger claims than the evidence supports: elevation
   is at most needed for the top GPU class, and Game Mode favours the game, not necessarily Ferrous.

None of that is a bug that must be fixed for this note, but it is a documentation/UX debt: the UI
should report the class actually granted (`D3DKMTGetProcessSchedulingPriorityClass`) and the HAGS
state, not infer "limited" from elevation.

### 2.4 What an application can set without administrator

| Lever | Without admin? | Evidence / caveat |
|---|---|---|
| Own thread priority up to `TIME_CRITICAL` | Yes | Within the process class; `SetThreadPriority` on own thread `[D]` |
| Process `HIGH_PRIORITY_CLASS` | Yes (not recommended) | Normal token can set High; Microsoft warns about starvation `[D]` |
| Process `REALTIME_PRIORITY_CLASS` | No | Requires `SeIncreaseBasePriorityPrivilege` `[D]` |
| MMCSS registration (`Audio`, `Capture`, …) | Yes | `AvSetMmThreadCharacteristics`; no admin requirement documented `[D]` |
| GPU scheduling class HIGH | Usually best-effort | Docs do not state the privilege check; OBS treats failure as "not admin?" `[D]`/`[I]` |
| GPU scheduling class REALTIME | Often no | Treat as best-effort; verify the NTSTATUS `[I]` |
| `SetGPUThreadPriority` | Likely yes, for own device | Relative -7..7; misuse can hurt `[D]` |
| Enable HAGS / Game Mode / Game DVR | No, user setting | Settings app; not an app API `[D]` |
| Driver power mode / MUX | No, user/OEM setting | NVIDIA Control Panel / firmware `[D]` |

The practical rule for Ferrous: **do not require elevation**. Run at normal integrity, raise the
render and encoder threads, and make the GPU scheduling class a best-effort request that logs what it
got. Requiring admin for a capture app expands the attack surface (plugins, browser, FFmpeg children)
for a scheduling hint that may not matter on a machine with headroom.

### 2.5 Recommended priority policy

| Thread / process | Priority | Why |
|---|---|---|
| Render/compositor | `ABOVE_NORMAL` | Meets the 16.7 ms deadline without starving the game; already done |
| NVENC worker | `HIGHEST` | Short, deadline-bound submissions; already done; NVENC has no session-priority parameter `[C]` |
| Capture callback | Normal (MMCSS "Capture" as an experiment) | Mostly a GPU copy; do not outrank the render thread |
| Audio callback | MMCSS "Audio" | Already done; audio glitches are more audible than a dropped preview frame |
| UI thread | Normal | The preview is already capped; raising it steals from the compositor |
| FFmpeg child | Normal | It is a muxer in the zero-copy path; do not let it outrank the compositor |
| Whole process | Normal | Avoid HIGH/REALTIME; the per-thread levers are enough |

If a GPU scheduling class is requested at all, the OBS-compatible policy is the safer starting point:
**HIGH when HAGS is on, HIGH when unsure, and only consider REALTIME when HAGS is off and a measured
rendering-lag problem remains**. Do not make REALTIME the default for a long-running app.

---

## 3. NVIDIA-specific behaviour

### 3.1 Driver and NVENC API floors

NVENC is exposed through `nvEncodeAPI64.dll`, which ships with the display driver. The API is
backward compatible: an app built against an older SDK keeps working on newer drivers `[D]`
(`NV-NVENC-GUIDE`). The reverse is not true: an app built against a newer SDK fails on an older
driver. The floors in the current documentation are:

| Video Codec SDK | Minimum Windows driver | Notes |
|---|---|---|
| 13.1 | 610 | Also CUDA 13.1 for the SDK samples; `nv-codec-headers` 13.1.15 says Windows 610+ `[D]` (`NV-SDK-README`, `NV-HEADERS`) |
| 13.0 | 570 | `nv-codec-headers` 13.0.x matches the 570 branch `[D]` (`NV-SDK13-README`) |

Ferrous's in-process encoder is generated from the **13.1** headers: `NVENCAPI_MAJOR_VERSION = 13`,
`NVENCAPI_MINOR_VERSION = 1` `[C]` (`ferrous-nvenc/src/sys.rs:507-509`). At start-up it calls
`nvEncGetMaxSupportedVersion`, compares the driver's API with 13.1, and refuses with:

> "the NVIDIA driver supports encoder API X.Y, Ferrous Studio needs 13.1: update the driver"

`[C]` (`ferrous-nvenc/src/lib.rs:396-403`). That is the correct failure mode, but it means the
zero-copy NVENC path needs a **610+ driver** on Windows. Older 580-branch drivers can decode and use
CUDA but cannot initialise a 13.1 encode session `[D]` (`NV-HEADERS`).

The FFmpeg path has its own floor, set by the headers the FFmpeg binary was built with. Ferrous pins a
BtbN build from 2026-11-29 `[C]` (`docs/FFMPEG_SOURCE.md`); a build from that era is likely 13.1-era,
but the exact NVENC API version is a property of the binary, not of Ferrous `[I]`. Verify with the
startup log / `ffmpeg -hide_banner -h encoder=h264_nvenc` and do not assume the FFmpeg fallback works
on a driver that the in-process path rejects.

**Action:** the diagnostics/preflight report should print, in one place: driver version
(`nvidia-smi --query-gpu=driver_version`), the driver's NVENC API version (from
`nvEncGetMaxSupportedVersion`), the API version Ferrous was built against, and whether zero-copy NVENC
is therefore available. That turns "NVENC doesn't work" into one line.

### 3.2 Encoder sessions and sharing

NVENC classifies GPUs as qualified (professional/server) and non-qualified (GeForce). On non-qualified
GPUs the number of concurrent encode sessions is limited **per system**, across all non-qualified
cards; qualified cards are limited only by resources `[D]` (`NV-NVENC-APP`). The documented limit has
moved:

| Date / SDK | Limit on non-qualified GPUs | Source |
|---|---|---|
| Before March 2023 | 3 | Press reports; secondary history `[I]` |
| March 2023 | 5 | Press reports; secondary `[I]` |
| SDK 12.x / 13.0 era | 8 | SDK 13.0 application note `[D]` (`NV-NVENC-APP-130`) |
| SDK 13.1 | 12 | SDK 13.1 application note `[D]` (`NV-NVENC-APP`) |

The support matrix lists "Max # of concurrent sessions = 12" for current GeForce cards `[D]`
(`NV-MATRIX`). Check the exact card rather than assuming; a few low-end models have had lower limits.

Ferrous's own accounting says a stream + recording + replay + three watched hardware Links can reach
seven sessions, and that sharing identical encodes is the way to keep that number down `[C]`
(`docs/archive/ENCODER-SHARING.md:95-115`). Other applications add to the same budget: Discord screen share,
GeForce Experience/ShadowPlay instant replay, Xbox Game Bar background recording, a second recorder,
or a browser tab doing WebRTC encoding. Ferrous already reads the encoder-session list through NVML
and lists the other PIDs in the Stats dock `[C]` (`ferrous-sysmon/src/nvml.rs:159-177`,
`app/src/docks.rs:531-533`).

**Actions:**

- The other-session list is already visible; add a numeric session count ("n of 12") rather than only
  the names.
- Prefer one shared encoder for outputs with identical settings over separate sessions `[C]`
  (the sharing design in `docs/archive/ENCODER-SHARING.md`).
- In the preflight, warn when another process holds an encoder session and the user is about to start
  a multi-output session.
- Do not open a session speculatively. An idle Link or a disabled output should not hold one; the
  code already treats a Link as a consumer only while it has clients `[C]` (`docs/archive/PERFORMANCE.md`).

### 3.3 Encoder knobs and what they cost

NVENC's quality/performance trade is exposed through tuning info and presets:

- Tuning info: high quality (`HQ`), low latency (`LL`), ultra-low latency (`ULL`) and lossless. NVIDIA
  recommends HQ for archiving/OTT, LL for streaming with CBR when occasional large frames are
  tolerable, and ULL for strictly bandwidth-constrained streaming `[D]` (`NV-NVENC-GUIDE`).
- Presets P1 (fastest) to P7 (best quality), per tuning `[D]`. The application note's 1080p tables
  pair different rate-control modes, so the P1/P7 numbers are an envelope rather than a like-for-like
  preset comparison: H.264 P1 CBR LL is roughly 855–977 fps and P7 VBR HQ roughly 207–227 fps on the
  listed GPUs; HEVC and AV1 have their own tables `[D]` (`NV-NVENC-APP`). These are encoder-only
  throughput numbers on a test bench, not end-to-end stream capacity.
- Multi-pass: one pass, two passes at quarter resolution, or two passes at full resolution. Two-pass
  improves bit distribution, especially for CBR, at lower performance `[D]` (`NV-NVENC-GUIDE`). For a
  live stream, one pass is the usual choice; quarter-resolution two-pass is the cheaper quality option
  for recordings if the encoder has headroom.
- Look-ahead: NVENC uses future frames to distribute bits; it spends latency and encoder work. Ferrous
  documents it as "recordings yes, live streams no" `[C]` (`ferrous-nvenc/src/lib.rs:126-129`).
- Adaptive quantisation (AQ): spatial AQ, strength 1–15, NVIDIA's default 8; it is a quality knob with
  a small cost `[C]`/`[D]`.
- B-frames: more compression efficiency, one frame of latency each; `b_ref` (HEVC B-frames as
  references) is recordings-only in Ferrous `[C]`.
- Split-frame encoding: one picture's strips encoded on several NVENC engines at once. NVIDIA
  introduced it in SDK 12.0 on Ada GPUs for HEVC and AV1; H.264 cannot be split. The driver owns the
  strip layout, and it does not change the picture, only how fast it is produced. It only helps when
  the GPU actually has more than one NVENC engine `[D]` (`NV-NVENC-APP`). Ferrous implements
  `Auto`/`On`/`Off` and queries `NV_ENC_CAPS_NUM_ENCODER_ENGINES` `[C]`
  (`ferrous-nvenc/src/encoder.rs:689-707,952-993`).

The non-obvious cost: several "encoder" features are implemented with CUDA. NVIDIA's programming
guide lists two-pass rate control for high-quality presets, look-ahead, all adaptive quantisation
modes, weighted prediction, RGB encoding, temporal filtering and hierarchical B-frames as features
that internally use CUDA; it calls the impact on CUDA/graphics performance "minimal" but not zero
`[D]` (`NV-NVENC-GUIDE` §6.4). So "NVENC is free" is only true for the core encode; the quality tools
borrow from the same GPU.

**Measured on the test host** `[M]` (details in Appendix B):

| Workload | NVML `utilization.gpu` | NVML `utilization.encoder` | Clock / state | Sessions | Encoder avg |
|---|---|---|---|---|---|
| Idle | 0% | 0% | — | 0 | — |
| 4K60 HEVC, p5, HQ, 20 Mbit/s, `-re` | 5–7% | 20–33% | 2640 MHz, P2 | 1 | ~61 fps, 8.7 ms |
| 4K60 H.264, p5, HQ, 25 Mbit/s | 6–8% | 37–46% | 2835 MHz, P2 | 1 | 60 fps, 12.9 ms |
| 2× 1440p60 H.264, p5, 10 Mbit/s each | 6% | 33–39% | — | 2 | 60 fps each, 6.4/6.7 ms |

The SM utilisation stays in single digits while the encoder is at 20–46%. That is the expected shape:
NVENC is a separate block, and "GPU %" in the SM sense is not the encoder's load. The Windows GPU
Engine counters for the same runs are in §7.3; they tell a very different story, which is the point.

**Suggested defaults** (already close to Ferrous's defaults):

| Use | Tuning | Preset | Look-ahead | Multipass | B-frames | Notes |
|---|---|---|---|---|---|---|
| Live stream | LL or ULL | p5 | 0 | Off | 0 (or 2 if the platform tolerates it) | Latency first; CBR |
| Recording | HQ | p5–p6 | 8–20 | QRES | 2 | Quality first; VBR/CQ |
| Replay buffer | same as recording | same | same | same | same | Reuse the recording encoder if settings match |
| Hardware Link | LL | p4–p5 | 0 | Off | 0 | Latency first; one session, shared |

Do not enable full-resolution multipass plus deep look-ahead on a live stream and then blame the
network when the encoder is late. That is a latency budget decision, not a quality bug.

### 3.4 Power management and clocks

NVIDIA GPUs report performance states P0 (maximum) to P12 (minimum) `[D]` (`NV-SMI-Q`). In the default
adaptive mode the driver lowers clocks when the workload looks light. NVIDIA's "Prefer maximum
performance" keeps clocks high, which reduces latency in CPU-bound cases at the cost of power, heat
and fan noise; NVIDIA describes it as a latency tool, not a quality tool `[D]` (`NV-POWER`,
`NV-REFLEX`). "Optimal power" does the opposite and is the battery-friendly choice on a laptop.

Why a capture app cares: a card that is busy at a low clock can report a high utilisation percentage
while delivering fewer frames. Ferrous's Stats dock already flags "GPU clock < 60% of max while load
≥ 10%" and suggests a per-app "Prefer maximum performance" profile `[C]` (`app/src/docks.rs:534-542`).
That is a good diagnostic. It is not proof that the power mode is the cause; check the clock,
P-state, power draw and the frame times together `[I]`.

Recommendation: on a desktop gaming + streaming PC, set **Ferrous Studio** (and optionally the game)
to "Prefer maximum performance" in the NVIDIA Control Panel's Program Settings, not Global Settings,
so idle desktop power is not wasted. On a laptop, test both; the fan/noise/battery trade is real, and
the dGPU may not be able to hold boost in a thin chassis.

### 3.5 NVML and `nvidia-smi`

NVML is NVIDIA's management library (`nvml.dll` on Windows). The fields Ferrous uses:

- `nvmlDeviceGetUtilizationRates`: `gpu` is the percentage of the sample period during which one or
  more kernels was executing; `memory` is the percentage of time device memory was being read or
  written `[D]` (`NV-SMI`, `NV-NVML`). It is **not** "percentage of the GPU's capacity" and it is not
  the encoder.
- `nvmlDeviceGetEncoderUtilization`: encoder engine utilisation over a sample period.
- `nvmlDeviceGetEncoderSessions`: session id, pid, codec, resolution, average fps, average latency
  `[C]` (`ferrous-sysmon/src/nvml.rs:27-40,159-177`).
- `nvmlDeviceGetClockInfo` / `GetMaxClockInfo`, `GetPerformanceState`: clock and P-state for the
  "busy but slow" diagnostic `[C]` (`nvml.rs:119-157`).

`nvidia-smi` is a CLI over the same driver. On Windows, use query mode:

```powershell
nvidia-smi --query-gpu=timestamp,name,utilization.gpu,utilization.encoder,clocks.current.graphics,pstate,power.draw --format=csv -l 1
nvidia-smi --query-gpu=encoder.stats.sessionCount,encoder.stats.averageFps,encoder.stats.averageLatency --format=csv -l 1
nvidia-smi encodersessions
```

`nvidia-smi dmon` and `pmon` are documented for bare-metal Linux; on Windows, a loop over
`--query-gpu` is the portable path `[D]` (`NV-SMI`). Do not parse the human-readable table when a CSV
field exists.

The sampling period matters: NVML's utilisation is computed over roughly 1 s down to 1/6 s depending
on the product `[D]` (`NV-SMI`). A 16.7 ms spike can disappear. For frame-level questions use
PresentMon or a GPU trace, not a 1 Hz counter.

### 3.6 Hybrid laptops, Optimus and MUX

On a classic Optimus laptop the internal panel is wired to the integrated GPU. The dGPU renders 3D
and copies the finished surface to the iGPU for display; that copy adds latency and can cost
performance, and dGPU-only display features (G-SYNC, the panel's highest refresh) may not be available
`[D]` (`NV-OPTIMUS`). A MUX (or NVIDIA Advanced Optimus) can connect the panel directly to the dGPU,
removing the copy and enabling G-SYNC; Advanced Optimus can switch dynamically `[D]` (`NV-OPTIMUS`,
`NV-ADV-OPTIMUS`).

For capture this creates a hard adapter question:

- Desktop Duplication must run on the adapter that owns the output; a display driven by the iGPU is
  duplicated on the iGPU `[D]` (`MS-DD`).
- WGC frames come from the captured item's compositor, normally the adapter driving that display
  `[D]`/`[I]` (`MS-WGC`). Ferrous's shared-texture consumer checks the frame's LUID against the
  compositor's D3D12 adapter and refuses a mismatch `[C]` (`ferrous-render/src/gpu.rs:1544-1563`).
  On an Optimus laptop with the panel on the iGPU and Ferrous on the dGPU, the zero-copy path
  therefore cannot open the frame; expect the CPU-readback path to be used, and verify it on hardware
  `[C]`/`[I]`.
- OBS's own guidance reflects the same split: for Game Capture and Window Capture choose the high
  performance GPU; for Display Capture choose the power-saving GPU, because the capture must run where
  the display is `[D]` (`OBS-GPU`).

**Recommendation for laptops:** if the machine has a MUX/Advanced Optimus, set the display to the
dGPU (or "Automatic Select" with Ferrous in the allow list) and run the game, Ferrous and the display
on the same adapter. If it does not, run Ferrous on the adapter that drives the display and accept
that dGPU-rendered games will cross adapters; do not expect zero-copy WGC from an iGPU display into a
dGPU compositor. Treat "hybrid laptop" as unverified until it is tested on real hardware; the repo
already lists it that way `[C]` (`docs/HARDWARE.md`).

---

## 4. Capture APIs

### 4.1 Comparison

| | Windows Graphics Capture (WGC) | DXGI Desktop Duplication | Game hook / shared texture | GDI BitBlt |
|---|---|---|---|---|
| Since | Windows 10 1803 | Windows 8 | Game/API-specific | Ancient |
| Captures | Window, display, visual | Display output only | The hooked game's back buffer | A window's GDI surface |
| GPU path | D3D11 texture per frame; app copies or samples it | D3D11 texture, BGRA8 always | Shared texture from the game's device | CPU/GDI |
| HDR | 16-bit float frame pool (Ferrous's HDR path; hardware-unverified) `[C]`/`[I]` | No: the surface is always `B8G8R8A8_UNORM` `[D]` | Depends on the game/API | No |
| Cursor | API option | Separate pointer shape/position | Usually drawn by the game | Usually included |
| Dirty regions | Windows 11 24H2+ (`DirtyRegionMode`) | Yes, dirty + move rects | No | No |
| Exclusive fullscreen | Driver/OS dependent; FSO makes it a window | Usually fails or shows a black/blank surface in true FSE | Yes (that is its main advantage) | No |
| Injection / anticheat | None | None | Injects a DLL; ban/crash risk | None |
| Main cost | Composition target + one GPU copy; callbacks at the captured item's composition rate | One copy from the display; dirty rects can reduce work | One copy from the game's back buffer to a shared texture | CPU readback |
| Ferrous use | Yes, the only screen/window capture API `[C]` | No `[C]` | No: "no injection" `[C]` (`docs/HARDWARE.md`) | No `[C]` |

The choice is not "which API is fastest" in the abstract. It is "which API can see the content, on
which adapter, without changing the game".

### 4.2 WGC in detail

WGC captures a `GraphicsCaptureItem` (window, display, or visual) into a
`Direct3D11CaptureFramePool`; each `Direct3D11CaptureFrame` exposes a D3D11 surface and a
`SystemRelativeTime` `[D]` (`MS-WGC`, `MS-WGC-FRAME`). Properties that matter:

- **Format**: the frame pool is created with a `DirectXPixelFormat`. Ferrous uses `Bgra8` normally
  and `Rgba16F` when any active display is in HDR, then tone-maps to BGRA on the GPU `[C]`
  (`wgc.rs:386-390,217-233`). Desktop Duplication cannot do this because its format is fixed to
  BGRA8 `[D]` (`MS-DD`).
- **Callback rate is not output rate.** WGC delivers frames when the captured item's composition
  changes. On some Windows builds/drivers it has delivered on every display refresh (the maintainer's
  sample saw 120 fps on a 120 Hz panel on 23H2, and the behaviour changed in 24H2), so the callback
  rate must be measured rather than assumed `[D]` (`WGC-ISSUE`). Ferrous observes display-refresh
  delivery on its target and enforces its canvas/source fps cap *after* arrival, because
  `MinUpdateInterval` quantises to display refreshes and cannot give a steady 60 on a 75/90/144 Hz
  panel `[C]` (`wgc.rs:200-216,401-405`).
- **MinUpdateInterval**: on 24H2+, it can reduce the delivery rate; on older Windows the property is
  absent. Do not rely on it for a cross-version product `[D]` (`MS-WGC-MIN`, `WGC-ISSUE`).
- **Dirty regions**: on 24H2+, `DirtyRegionMode` can report only changed regions; the default still
  renders the whole frame. For a mostly static window this is a real saving; for a game it usually is
  not `[D]` (`MS-WGC-DIRTY`, `WGC-ISSUE`).
- **Border**: Windows draws a yellow border around the captured item. On Windows 11, apps can request
  borderless capture (`IsBorderRequired = false` + `GraphicsCaptureAccess` consent); Ferrous uses the
  borderless setting when the API reports support `[C]` (`wgc.rs:394-399`).
- **Cursor**: `IsCursorCaptureEnabled` (Windows 10 2004+) `[D]` (`MS-WGC-SESSION`).
- **Free-threaded**: the frame pool's free-threaded mode (`CreateFreeThreaded`, used through the
  crate's `start_free_threaded`) lets frames arrive on a worker thread, which is what Ferrous uses
  `[C]` (`wgc.rs:409`); it keeps the render thread out of the capture callback.
- **HDR cost**: an `Rgba16F` frame is 8 bytes per pixel instead of 4, and Ferrous runs a tone-map pass
  from 16F to BGRA `[C]` (`hdr.rs`, `wgc.rs:217-233`). That doubles the capture surface bandwidth and
  adds a full-screen pass. It is the right trade for not clipping highlights, but it is not free.
  HDR capture is still marked unverified on real hardware in the repo `[C]` (`docs/HARDWARE.md`).

**When WGC is the right choice:** windowed/borderless games, window capture, display capture on
Windows 10 1903+, HDR, and any case where injection is unacceptable. It is Ferrous's only screen/window
capture path today `[C]`.

### 4.3 DXGI Desktop Duplication

`IDXGIOutputDuplication::AcquireNextFrame` returns a DXGI surface with the desktop image, always
`DXGI_FORMAT_B8G8R8A8_UNORM` "no matter what the current display mode is" `[D]` (`MS-DD`). It also
returns dirty rectangles (non-overlapping areas changed since the last frame) and move rectangles
(regions the OS moved, with source and destination), which a smart client can use to avoid processing
unchanged pixels. The pointer is separate: the app must draw the pointer shape itself unless it is
already composed into the image `[D]`.

Other properties:

- One duplication object per output; access is lost on mode changes and must be recreated `[D]`.
- Rotated modes return an unrotated surface with the desktop rotated inside it; the app must rotate
  `[D]`.
- It cannot capture a single window, only the output.
- It is BGRA8, so HDR highlights are clipped/tone-mapped by the OS before the app sees them; there is
  no 16F path in the duplication API `[D]`.

**When DD is the right choice:** full-screen display capture on a machine where WGC is unavailable,
or a capture path that wants dirty/move rectangles on older Windows. It is not a substitute for
window/game capture, and it is not an HDR path. Ferrous does not implement it today `[C]`; adding it
would be a fallback for display capture, not a replacement for WGC `[I]`.

### 4.4 Game hook / shared texture

A game-capture hook injects a helper DLL into the game, hooks the graphics API's `Present` (D3D9/11/12
or Vulkan), copies the back buffer into a shared texture, and signals the capture app. OBS's Game
Capture is the best-known implementation. Advantages: it sees true exclusive fullscreen and can be
lower latency than a composition capture; it can capture a game that WGC cannot. Disadvantages:
injection is exactly what anticheat systems are designed to detect; a hook can crash or be blocked; it
must be maintained per API and per game; and it still costs a GPU copy (the back buffer is not free
for the capture app to read while the game is rendering).

Ferrous deliberately does not inject: its "Game capture" is WGC window capture, documented as
"Windows Graphics Capture, no injection" `[C]` (`docs/HARDWARE.md`, `crates/ferrous-capture/src/wgc.rs`
header). That is the right default for a general-purpose app. Do not add injection as a performance
optimisation; add it only if a specific, supported game cannot be captured otherwise, and treat
anticheat compatibility as a product risk `[I]`.

### 4.5 BitBlt

GDI `BitBlt` copies pixels through the CPU/GDI path. It is fine for GDI-era windows and screenshots of
simple UI; it is a poor fit for a D3D/flip-model game window, where it commonly returns black or stale
content, and it has no path to exclusive fullscreen `[I]`. It also pulls the whole frame through the
CPU, which is the opposite of the zero-copy goal. Do not add it except as a last-resort window
thumbnail path.

### 4.6 Cross-adapter copies

A shared texture is opened by handle on the consumer's device. If the producer and consumer are on the
same adapter, the copy is device-local. If they are on different adapters (iGPU display → dGPU
compositor, or two dGPUs), the copy crosses PCIe (or goes through shared system memory), which is much
more expensive and adds latency `[I]`. NVIDIA's Optimus description says the display copy "introduces
a performance and latency overhead" `[D]` (`NV-OPTIMUS`).

Ferrous makes this explicit: the shared frame carries the producer's LUID, and the D3D12 compositor
returns `None` if it does not match its own adapter `[C]` (`ferrous-render/src/gpu.rs:1544-1563`). That
is a safe design (no undefined cross-adapter behaviour), but it means the zero-copy path is
same-adapter only. If a future version wants cross-adapter capture, it needs a deliberate copy stage
and a measurement, not just an `OpenSharedHandle` on the other device `[I]`.

### 4.7 Capture rate vs output rate, and HDR cost

**Rate.** On builds where WGC delivers at the display's composition rate, a 144 Hz monitor with a
60 fps canvas runs the callback ~144 times per second, and Ferrous drops ~84 of those frames after
arrival `[C]` (`wgc.rs:200-216`). On 24H2+ the delivery may be change-driven instead, so measure
`FrameArrived` rather than assuming either behaviour `[D]` (`WGC-ISSUE`). Dropped frames still cost
the callback and the WGC frame pool; they do not cost the ring copy because Ferrous copies only
accepted frames `[C]` (`wgc.rs:136-179`). On Windows 11 24H2+ a `MinUpdateInterval` can cut the
callback rate, but it quantises to refreshes and may not give a steady 60 on 75/90/144 Hz panels,
which is why Ferrous enforces its own gap `[C]` `[D]` (`WGC-ISSUE`).

**HDR cost (arithmetic).** For a BGRA frame:

| Resolution | Bytes/frame | At 60 fps, one way | Read + write copy |
|---|---|---|---|
| 1920×1080 | 8.29 MB | 0.50 GB/s | ~1.0 GB/s |
| 2560×1440 | 14.75 MB | 0.88 GB/s | ~1.8 GB/s |
| 3840×2160 | 33.18 MB | 1.99 GB/s | ~4.0 GB/s |

An `Rgba16F` capture doubles those numbers (16.6 MB, 29.5 MB, 66.4 MB per frame), and the tone-map
pass reads 16F and writes BGRA, so the capture + tone-map path at 4K60 is on the order of 4 GB/s read
plus 2 GB/s write `[I]`. That is a few percent of a modern card's bandwidth, not a bottleneck by
itself, but it competes with the game's texture traffic and it is paid every frame. The practical
levers are: capture at the output size, not the monitor size, when the source allows it; cap the
source fps; avoid HDR unless the display/content needs it; and keep the ring slot count minimal `[I]`.

---

## 5. Browser: WebView2, CEF, and what Ferrous actually does

There are two different browser stories in Ferrous, and they have different costs.

### 5.1 Ferrous's scene browser source is a CDP screencast

`crates/ferrous-capture/src/browser.rs` starts one shared headless Edge/Chrome (`--headless=new`) with
a DevTools endpoint, opens one window per source, and uses `Page.startScreencast` to receive PNG (or
WebP) frames with a transparent background. The frames are base64-decoded and decoded to BGRA on the
capture thread; there is no shared GPU texture `[C]` (`browser.rs:1-6,140-177,576-596`).

Consequences:

- **CPU, not GPU.** The browser's GPU process still exists, but the source's per-frame cost in Ferrous
  is a PNG/WebP decode plus a base64 decode on the CPU. The code comment records 1280×720 decode
  times of 2.5 ms (PNG) versus 7.7 ms (WebP) for a text+photo page, 1.5 vs 2.3 ms flat, and 0.8 vs
  3.8 ms transparent `[R]` (`browser.rs:582-586`). At 60 fps, 2.5 ms per frame is 15% of a core before
  compositing; a 1080p page is more.
- **Paint-driven.** `startScreencast` only sends a frame when the page repaints, so a static page can
  leave the source empty; Ferrous takes a snapshot after a quiet spell and stops the screencast after
  1 s with no consumer `[C]` (`browser.rs:601-633`). That is good idling behaviour.
- **FPS cap is frame skipping.** `everyNthFrame` is derived from 60/fps, so the browser still paints
  at its own rate; Ferrous decodes every Nth frame `[C]` (`browser.rs:576-581`).
- **One browser, many windows.** The shared browser keeps one GPU process and one set of helpers for
  all sources `[C]` (`browser.rs:140-143`). This is the same idea as OBS's single CEF instance. It
  also means one bad page can affect the others.

This is usually the biggest browser cost in Ferrous, and it is not a GPU scheduling problem. The fixes
are product-level: cap the source fps, use a smaller viewport, prefer static images for overlays, and
stop the source when it is not visible (already done).

### 5.2 WebView2 docks

The custom docks are WebView2 child windows laid over the egui UI, not scene sources `[C]`
(`app/src/webdock.rs:1-8`). WebView2 uses Chromium's process model: a browser process, one or more
renderer processes (one per view/domain, subject to site isolation), a GPU process and utility
processes `[D]` (`MS-WEBVIEW2-PROC`). Each environment/user-data folder gets its own process group;
sharing an environment shares the group, not necessarily the renderer `[D]`.

Cost controls Microsoft documents:

- Set `CoreWebView2Controller.IsVisible = false` when the app is minimized or the page is hidden. It
  stops rendering and lets Chromium throttle animations/timers and purge caches `[D]`
  (`MS-WEBVIEW2-VIS`).
- `CoreWebView2.TrySuspendAsync()` pauses scripts and animations and minimizes renderer CPU; it
  requires `IsVisible = false` and is best-effort `[D]` (`MS-WEBVIEW2-SUSPEND`).
- `MemoryUsageTargetLevel = Low` reduces memory without stopping scripts `[D]` (`MS-WEBVIEW2-PERF`).
- Do not disable the GPU (`--disable-gpu`) except for troubleshooting; WebView2 uses the GPU for
  rendering by default and disabling it is slower `[D]` (`MS-WEBVIEW2-PERF`).

Ferrous sets `set_visible(false)` when a dock is covered by a menu/dialog or another tab, and drops
the page (renderer + GPU memory) after 45 s hidden, keeping the profile/sign-in on disk `[C]`
(`webdock.rs:217,269-315`). It does not currently call `TrySuspendAsync`; for a dock that must stay
logged in but is hidden for a long time, that is a candidate `[I]`.

### 5.3 CEF / OBS browser source

OBS's browser source is CEF-based. Its properties include a custom frame rate and "Shutdown source
when not visible", and CEF flags such as `--enable-gpu` can be passed from the OBS shortcut `[D]`
(`OBS-BROWSER`). Conceptually:

- CEF can render offscreen and hand the host a texture/frame; whether that is zero-copy depends on
  the build and the GPU path. The host still composites the result, and a browser frame is a full
  RGBA surface.
- The browser's GPU process is separate from the host's; it has its own device and VRAM.
- The cost controls are the same: cap the frame rate, stop/suspend when hidden, avoid heavy pages.

Ferrous does not use CEF for scene sources; it uses the CDP screencast above `[C]`. So an apples-to-
apples comparison is: OBS/CEF can avoid the PNG encode/decode and keep the frame on the GPU, at the
cost of a CEF process group and a shared-texture path; Ferrous's CDP approach is simpler and more
portable but pays CPU decode `[I]`. If browser overlays become a major use case, a CEF/WebView2
shared-texture path is the direction to evaluate, with the same fps/hidden controls `[I]`.

### 5.4 Hidden-window cost

A hidden Chromium page is not free:

- CSS/JS animations and timers are throttled, not necessarily stopped; `requestAnimationFrame` can
  stop when the page is not visible, but `setInterval`, WebSocket/WebRTC, audio and layout can
  continue `[D]`/`[I]` (`MS-WEBVIEW2-VIS`).
- The renderer and GPU process remain alive, holding memory and some GPU allocations, until the page
  is dropped or suspended `[D]`.
- A native child window that is merely moved off-screen is still "visible" to Chromium; use
  `IsVisible = false`, not negative coordinates `[D]` (the WebView2 feedback thread shows the
  negative-coordinate pattern still costing CPU `[D]` `WV2-ISSUE`).

Ferrous's 45 s drop is a reasonable compromise between keeping chat state and releasing resources.
For a scene browser source, the equivalent is stopping the screencast when no consumer samples it,
which the source already does after 1 s `[C]`.

### 5.5 Browser guidance

- Scene overlays: cap at 30 fps unless the content needs 60; keep the viewport small; use static
  images/GIFs instead of a full page when possible; stop hidden sources.
- Docks: set visibility false when covered; drop pages after a hidden timeout; do not run a
  permanently hidden dock "just in case".
- Do not disable WebView2's GPU for performance; it makes rendering slower `[D]`.
- Measure the browser's helper PIDs separately. Task Manager groups them under the app, and Ferrous's
  Performance dock samples watched PIDs `[C]` (`docs/archive/PERFORMANCE.md`).

---

## 6. What Ferrous controls in code, and what it must document

### 6.1 In code today

| Lever | Where | State |
|---|---|---|
| Render thread `ABOVE_NORMAL` | `engine/lib.rs:2527-2535` | Done |
| NVENC worker `THREAD_PRIORITY_HIGHEST` | `ferrous-nvenc/src/encoder.rs:1202-1225` | Done |
| MMCSS "Audio" for WASAPI callbacks | `ferrous-audio/src/lib.rs:89-121` | Done |
| GPU scheduling class (HIGH → REALTIME fallback) | `engine/lib.rs:2568-2588` | Done, behind the `gpu_priority` setting; stops at HIGH |
| `SetGPUThreadPriority` | — | Not used |
| HAGS capability query | — | Not used |
| WGC capture (window/display), no injection | `ferrous-capture/src/wgc.rs` | Done |
| Canvas/source fps cap enforced after WGC arrival | `wgc.rs:200-216,304-330` | Done |
| GPU→GPU ring copy for the compositor | `wgc.rs:136-179`, `ferrous-link/src/gpu_ring.rs` | Done |
| HDR 16F capture + tone map | `wgc.rs:217-233,386-390`, `hdr.rs` | Done, hardware-unverified |
| Zero-copy NVENC, shared canvas slots, session reuse | `ferrous-nvenc`, `docs/archive/ENCODER-SHARING.md` | Done |
| NVENC tuning/preset/look-ahead/AQ/multipass/split policy | `ferrous-nvenc/src/lib.rs`, `encoder.rs` | Configurable; defaults are sane |
| Preview cap when unfocused / minimized | `app/src/app.rs`, `docs/archive/PERFORMANCE.md` | Done |
| UI repaint cap / meter throttling | `app/src/app.rs:4363-4387` | Done |
| Browser source idle stop/quiet snapshot | `browser.rs:601-633` | Done |
| WebView2 dock hide + 45 s drop | `app/src/webdock.rs:269-315` | Done |
| NVML clock/encoder/other-session readout | `ferrous-sysmon/src/nvml.rs`, `docks.rs` | Done |
| 1 ms timer resolution, released on exit | `app/src/main.rs:63-66,89`, `timer.rs` | Done |

### 6.2 User / OS / driver settings (must be documented, not forced)

| Setting | Where | Why Ferrous cannot decide it |
|---|---|---|
| HAGS on/off | Settings → System → Display → Graphics → Change default graphics settings | Machine/driver-specific; reboot required; OBS and NVIDIA guidance conflict |
| Game Mode | Settings → Gaming → Game Mode | Favours the foreground game; may help or hurt the capture app |
| Game DVR / background recording | Settings → Gaming → Captures; Game Bar | A second recorder; may hold an encoder session |
| Optimizations for windowed games | Settings → System → Display → Graphics | Affects the game's present path; helps WGC/VRR |
| Variable refresh rate | Settings → System → Display → Graphics → Advanced | Depends on monitor/driver; can interact with capture |
| MPO | Driver/OS default | Only a troubleshooting disable; not a performance toggle |
| NVIDIA power management | NVIDIA Control Panel → Manage 3D settings → Program Settings | Per-app; heat/noise/battery trade |
| GPU preference (iGPU/dGPU) | Settings → System → Display → Graphics → per-app Options | Must match the display adapter for zero-copy |
| MUX / Advanced Optimus | OEM software / BIOS / NVIDIA Control Panel | Firmware/OEM, not an app API |
| Driver branch | NVIDIA installer | Determines the NVENC API floor and HAGS behaviour |
| Windows build | Windows Update | WGC MinUpdateInterval/dirty regions are 24H2+ |

### 6.3 Gaps and experiments (not code changes in this note)

1. **Log the HAGS state and the granted GPU class.** Query WDDM 2.7 caps and
   `D3DKMTGetProcessSchedulingPriorityClass`; print both in the log and the Stats dock. Replace the
   elevation-based "limited (not administrator)" line with the actual class `[C]` (`docks.rs:528`).
2. **Choose the GPU class like OBS.** HIGH when HAGS is on; only consider REALTIME when HAGS is off
   and a measured rendering-lag problem remains. This is a small change with a clear A/B `[D]`
   (`OBS-D3D11`, `OBS-2912`).
3. **Consider `SetGPUThreadPriority`.** OBS sets it on the D3D device; Ferrous does not. Test it on a
   saturated GPU before adopting; Microsoft warns about misuse `[D]` (`MS-SETGPU`).
4. **Use WGC `MinUpdateInterval` and dirty regions on 24H2+.** For a 144 Hz display with a 60 fps
   canvas, a custom interval can cut callbacks; for a static window, dirty regions can cut the copy.
   Both are version-gated and should be feature-detected, not assumed `[D]` (`MS-WGC-MIN`,
   `MS-WGC-DIRTY`).
5. **Show a session budget.** NVML already lists other encoder PIDs; add "n of 12 sessions" and a
   warning when the limit is close `[C]` (`nvml.rs:159-177`).
6. **Label latency knobs.** In the encoder UI, show the expected latency of look-ahead/B-frames/
   multipass next to quality. This is the clearest way to stop a user from enabling a recording recipe
   on a live stream `[I]`.
7. **Try `TrySuspendAsync` for hidden WebView2 docks.** `IsVisible = false` is already set; suspending
   would release more renderer CPU/memory for docks that stay hidden but logged in `[D]`
   (`MS-WEBVIEW2-SUSPEND`).
8. **Measure a zero-copy vs FFmpeg capture/encode path on the same scene.** The 4K FFmpeg test below
   shows the 3D engine pegged; the in-process path should not. A side-by-side render_bench or a real
   capture would make the claim concrete `[I]`.

### 6.4 Do not add

- Do not set MMCSS `GPU Priority`; Microsoft documents it as unused `[D]`.
- Do not force `REALTIME` process or GPU class by default; OBS moved away from it with HAGS for a
  reason `[D]`.
- Do not disable MPO globally, HAGS globally, Game Mode globally, or VRR globally as a "performance
  tweak". Each is a diagnostic with a machine-specific outcome `[D]`.
- Do not require administrator for normal operation; raise threads and request the GPU class
  best-effort `[D]`/`[I]`.
- Do not inject into games for performance; the anticheat and stability costs are not worth it for a
  general-purpose app `[I]`.
- Do not use BitBlt for a D3D game window `[I]`.
- Do not disable VBS/memory integrity or other security features to chase capture performance; the
  gain is unproven and the security cost is real `[I]`.

---

## 7. Measurement

### 7.1 The tools and what they actually measure

| Tool / counter | What it measures | Good for | Not good for |
|---|---|---|---|
| Task Manager → Performance → GPU | The **busiest engine's** percentage, plus per-engine graphs `[D]` (`MS-TASKMGR`) | A quick "is something pegged" look | "How much of the GPU is used"; summing engines |
| PDH `\GPU Engine(*)\Utilization Percentage` | Per-process, per-engine utilisation; the instance name carries `pid`, `luid`, `eng` and `engtype` `[D]`/`[C]` (`gpu_win.rs:81-88`, `lib.rs:299-365`) | Attributing 3D vs VideoEncode vs Copy to a PID | A single total; cross-vendor comparisons |
| NVML / `nvidia-smi utilization.gpu` | Percentage of the sample period with at least one kernel executing `[D]` (`NV-SMI`) | "Is the SM doing work?"; idle detection | Encoder load; queue occupancy |
| NVML / `nvidia-smi utilization.encoder` | Encoder engine utilisation `[D]` | NVENC headroom | 3D/game impact |
| `nvidia-smi encoder.stats` / `encodersessions` | Session count, average fps, average latency `[D]`/`[C]` | Session limits, encoder latency | End-to-end latency |
| NVML clocks / P-state | Graphics clock and P0–P12 `[D]` | "Busy but slow" diagnosis | Load by itself |
| PresentMon | Present mode, frame times, display latency `[D]` (`PRESENTMON`) | Whether a game is in iflip/composed; stutter | GPU engine attribution |
| WPR/WPA | CPU stacks, GPU engine/queue activity, scheduling `[D]`/`[C]` (`docs/archive/PERFORMANCE.md`) | Root-causing a missed deadline | A quick check |

### 7.2 Why "GPU %" is misleading

Five independent reasons, all visible on the test host:

1. **Engines are independent.** A number for VideoEncode says nothing about 3D, and vice versa
   `[D]` (`MS-TASKMGR`). The GPU is not a single pool that fills up.
2. **The headline is the busiest engine, not an average.** Microsoft chose this deliberately: an
   average across many engines would make a game saturating 3D look like 10% `[D]` (`MS-TASKMGR`).
   Ferrous's Stats dock labels its number "busiest engine" for the same reason `[C]` (`docks.rs:524`).
3. **PDH and NVML answer different questions.** NVML's `utilization.gpu` is the share of the sample
   period with at least one kernel executing `[D]` (`NV-SMI`). Windows' GPU Engine counter is an
   engine-utilisation counter, and the project's NVML module notes that it "can read far higher for
   the same card, because they count time a queue holds work, not time the card spends busy" `[C]`
   (`nvml.rs:1-3`). The measured 99% PDH 3D versus 7% NVML SM in §7.3 is consistent with that
   difference. PDH is still the right tool for attribution; it is not a physical "busy" percentage
   `[C]`/`[I]`.
4. **A low clock inflates utilisation.** A card at 800 MHz doing the same work reads a higher
   percentage than the same card at 2.6 GHz. Check the clock and P-state `[D]` (`NV-SMI`) `[C]`
   (`docks.rs:534-542`).
5. **Multiple adapters and the software adapter.** A machine lists the iGPU and "Basic Render Driver"
   alongside the dGPU. Summing them, or reporting the wrong one, produces nonsense; Ferrous picks the
   adapter with the most dedicated VRAM in use `[C]` (`gpu_win.rs:125-133`) and aggregates only its
   engines `[C]` (`lib.rs:330-365`).

### 7.3 Measured example

All runs: `ffmpeg` 9.0.2, RTX 4070 Ti SUPER, driver 621.01, Windows 11 26200, 2026-12-01. The source
is a CPU-generated `testsrc2`/`smptebars`; `-re` keeps it at real time. This is the FFmpeg path (CPU
frames uploaded to the GPU), not Ferrous's in-process zero-copy path `[M]`.

**4K60 HEVC, p5, HQ, 20 Mbit/s**

| Sample | NVML GPU | NVML encoder | Clock / P-state | PDH 3D | PDH VideoEncode |
|---|---|---|---|---|---|
| 1 | 7% | 20% | 2640 MHz, P2 | 98.9% | 52.0% |
| 2 | 5% | 32% | 2640 MHz, P2 | 99.9% | 52.1% |
| 3 | 7% | 33% | 2640 MHz, P2 | 99.6% | 52.4% |

Session count: 1. Encoder average: ~61 fps, 8694 µs (8.7 ms) in the separate `encoder.stats` run.

**4K60 H.264, p5, HQ, 25 Mbit/s**

| NVML GPU | NVML encoder | Clock / P-state | PDH 3D | PDH VideoEncode |
|---|---|---|---|---|
| 6–8% | 37–46% | 2835 MHz, P2 | 98–99% | 77–79% |

Session count: 1. Encoder average: 60 fps, 12940 µs (12.9 ms).

**2× 1440p60 H.264, p5, 10 Mbit/s each**

| NVML GPU | NVML encoder | Sessions | Encoder average |
|---|---|---|---|
| 6% | 33–39% | 2 | 60 fps each; 6432 µs and 6740 µs |

**Interpretation.**

- The SM-time number stays in single digits while the encoder is at 20–46%. Encoding is not 3D work.
- The Windows 3D engine counter is at ~99% on the same runs. Task Manager's headline would therefore
  show ~99%, even though NVML says the SM is mostly idle. The 3D instance belongs to ffmpeg, so the
  driver is doing real work there — most plausibly the CPU-frame upload/format-conversion path, since
  this is the non-zero-copy FFmpeg path `[I]`. The exact split (queue occupancy vs execution) needs a
  GPU trace; the actionable point is that "99%" here means one engine's counter is pegged, not that
  every engine (or the whole card) is at 99%.
- The two-session test shows the encoder absorbing two 1440p60 streams at 33–39%, with both sessions
  at 60 fps and ~6.5 ms average encoder latency. Two sessions are not two GPUs; they share the
  encoder engines.
- The 4K H.264 run shows an aggregate VideoEncode counter of ~78% while NVML's encoder reads 37–46%;
  the two are not the same scale. The instance layout and how the driver distributes work vary by
  codec/GPU; do not compare percentages across rows without checking the instance count `[M]`/`[I]`.

### 7.4 Attribution recipe

1. Pick the adapter. Use the LUID of the adapter that drives the display/compositor; ignore the
   software adapter and the iGPU unless the workload is on them.
2. Read `\GPU Engine(*)\Utilization Percentage` and parse the instance name:
   `pid_<pid>_luid_<hi>_<lo>_phys_0_eng_<n>_engtype_<Type>`.
3. Group by `(pid, engtype)` and take the **maximum** per process (that is what Task Manager's GPU
   column does), and by `engtype` across processes for the system view. Do not sum 3D + VideoEncode +
   Copy and call it "total GPU".
4. Use the engine type to attribute:
   - `3D`: game rendering, DWM composition, shaders, some video processing.
   - `VideoEncode`: NVENC (Ferrous's zero-copy encoder or FFmpeg's).
   - `VideoDecode`: NVDEC (Link, media).
   - `Copy`: DMA, uploads, cross-adapter copies.
   - `Compute`: CUDA/ML.
   - `GDI`/`Render`/`LegacyOverlay`: desktop composition.
5. Cross-check with NVML: `utilization.gpu` for SM activity, `utilization.encoder` for NVENC,
   `clocks.current.graphics`/`pstate` for the clock, `encoder.stats` for sessions/latency.
6. For frame-level questions, add PresentMon (present mode/frame times) or a WPR GPU trace. Counters
   at 1 Hz cannot see a 16.7 ms miss.

### 7.5 Commands

Windows GPU Engine counters (PowerShell; the counter names are localized, so use English PDH names in
code, as Ferrous does):

```powershell
# One sample, raw instances. Stale instances can make Get-Counter complain; retry or filter Status.
$s = (Get-Counter '\GPU Engine(*)\Utilization Percentage' -MaxSamples 1 -ErrorAction SilentlyContinue).CounterSamples

# Per-engine totals (useful for 3D vs VideoEncode vs Copy).
$rows = foreach ($c in $s) {
  if ($c.InstanceName -match '^pid_(\d+)_.*engtype_([A-Za-z0-9_]+)') {
    [pscustomobject]@{ Pid=[int]$Matches[1]; Engine=$Matches[2].ToLower(); Pct=[double]$c.CookedValue }
  }
}
$rows | Group-Object Engine | ForEach-Object {
  [pscustomobject]@{
    Engine  = $_.Name
    Busiest = [math]::Round((($_.Group | Measure-Object Pct -Maximum).Maximum), 1)
    Sum     = [math]::Round((($_.Group | Measure-Object Pct -Sum).Sum), 1)
  }
} | Sort-Object Busiest -Descending | Format-Table -AutoSize
```

NVIDIA:

```powershell
nvidia-smi --query-gpu=timestamp,name,utilization.gpu,utilization.encoder,clocks.current.graphics,pstate,power.draw --format=csv -l 1
nvidia-smi --query-gpu=encoder.stats.sessionCount,encoder.stats.averageFps,encoder.stats.averageLatency --format=csv -l 1
nvidia-smi encodersessions
```

Ferrous's own performance log already records the GPU clock, P-state and encoder load every 10 s `[C]`
(`docs/archive/PROGRESS.md:1562`); use it for a long session, and the counters above for attribution.

### 7.6 A/B protocol

1. Record: Windows build, driver version, GPU, monitor refresh, game, resolution, frame cap, Ferrous
   settings, and the exact source/scene.
2. Use the same scene for at least 5 minutes; do three runs; report p50 and p99 frame time, dropped
   frames, encoder latency, GPU clock, P-state and power, not just averages.
3. Change one setting. HAGS needs a restart to be meaningful; Game Mode applies immediately, but the
   game may need to be restarted to be recognised. Do not compare a fresh boot against a machine that
   has been running for hours.
4. Keep the game capped below the refresh and below 95% GPU; an uncapped game makes every capture
   comparison a measurement of the game's headroom, not of the capture path.
5. A result is a keeper only if it wins on both frame time and quality. A faster preset that looks
   worse is not a win `[C]` (`docs/archive/PERFORMANCE.md` quality guardrail).

---

## 8. Checklist for a gaming + streaming PC

### 8.1 Safe defaults (do these)

- [ ] Windows and the NVIDIA driver are current for the machine; the driver exposes NVENC API 13.1
      (610+) if zero-copy NVENC is expected. Check the startup log, not the marketing version.
- [ ] The game, Ferrous and the display are on the same GPU. On a laptop, use the MUX/dGPU-only mode
      if available; otherwise run Ferrous on the display's adapter.
- [ ] The game is in borderless windowed (or fullscreen with FSO), not true exclusive fullscreen,
      unless a hook-based capture is deliberately being used.
- [ ] Cap the game a few percent below the refresh (or use Reflex/VRR) so the GPU is not pinned at
      100%; leave 5–10% headroom.
- [ ] Close Game DVR background recording and other encoder users (Discord screen share, GeForce
      Experience instant replay, a second recorder).
- [ ] Ferrous preview: 30 fps while another window is in front, and the window frame rate capped
      (`docs/archive/PERFORMANCE.md`).
- [ ] Browser scene sources: cap fps, keep the viewport small, stop hidden sources; WebView2 docks:
      hide when covered, drop after the hidden timeout.
- [ ] Live NVENC: LL/ULL, p5, no look-ahead, no full multipass, no B-frames unless the platform
      tolerates the latency. Recording: HQ, p5–p6, look-ahead 8–20, QRES, 2 B-frames.
- [ ] NVIDIA power mode: per-app "Prefer maximum performance" for Ferrous on a desktop; test on a
      laptop.
- [ ] Measure with NVML + per-engine counters + PresentMon, not Task Manager alone.

### 8.2 Test per driver / per machine (A/B, record the result)

- [ ] HAGS on vs off. Same scene, same driver, reboot between. OBS KB and NVIDIA disagree; the
      machine decides.
- [ ] Game Mode on vs off. Watch both the game's 1% lows and Ferrous's dropped frames/encoder
      latency; Game Mode favours the game.
- [ ] Optimizations for windowed games on vs off. It changes the game's present path and enables VRR
      in windowed mode; it can help or change capture behaviour.
- [ ] VRR on vs off. If stutter appears only with VRR, test the Windows toggle off, then the driver
      G-SYNC/FreeSync setting.
- [ ] MPO default vs disabled **only if** there is a reproducible flicker/stutter with a second
      monitor or capture; restore it afterwards.
- [ ] NVIDIA power mode adaptive vs prefer-maximum, and "Optimal power" on a laptop.
- [ ] Driver branch changes (especially 580 → 610+ for NVENC 13.1). Re-run the session/encoder tests.
- [ ] WGC vs DXGI Desktop Duplication (if/when implemented) for display capture; WGC vs hook for a
      specific exclusive-fullscreen game (only if the product accepts injection).
- [ ] HDR on vs off: check the tone-mapped SDR picture, SDR white level, and the extra bandwidth.
- [ ] NVENC preset/tuning/split/B-frames/look-ahead: measure encoder latency and dropped frames, not
      just file size.

### 8.3 Do not change (or do not change by default)

- [ ] Do not set MMCSS `GPU Priority` (`...\Tasks\Games`); Microsoft documents it as unused.
- [ ] Do not force `REALTIME` process/GPU class as a default; use HIGH and only escalate with evidence.
- [ ] Do not disable MPO globally as a "gaming tweak"; it is a troubleshooting step.
- [ ] Do not disable HAGS globally because an old guide said so; test it on the current driver.
- [ ] Do not disable Game Mode globally; test it with the actual capture app.
- [ ] Do not run Ferrous elevated permanently; raise threads and request the GPU class best-effort.
- [ ] Do not inject into games for a general-purpose capture app.
- [ ] Do not use BitBlt for D3D games.
- [ ] Do not disable VBS/memory integrity or other security features for capture performance.
- [ ] Do not set `SystemResponsiveness` to 0 or use "timer resolution" tools that hold 0.5 ms
      globally; they can starve the desktop and the encoder.

### 8.4 Verification quick reference

| Question | Check |
|---|---|
| Is the GPU actually busy? | NVML `utilization.gpu` + clock/P-state; not Task Manager's headline alone |
| Is NVENC the bottleneck? | NVML `utilization.encoder`, `encoder.stats.averageLatency`, session count |
| Which engine is the game using? | PDH `engtype_3D` for the game PID |
| Is Ferrous copying frames? | PDH `engtype_Copy` for the Ferrous PID; WGC ring copy is GPU-local |
| Is the display composed or in iflip? | PresentMon present mode |
| Is the card throttling? | `nvidia-smi` clock, P-state, power draw, `clocks_event_reasons` |
| Is another app using the encoder? | `nvidia-smi encodersessions`; Ferrous Stats "Other encoders" |
| Is HAGS on? | Settings toggle; or WDDM 2.7 caps (`HwSchEnabled`) in a diagnostic build |
| Is the zero-copy path active? | Ferrous log "GPU capture: sharing captured frames on the GPU" and encoder "GPU encoder" lines |

---

## Sources

All URLs checked 2026-12-01.

| Label | Source |
|---|---|
| `MS-HAGS` | Microsoft, *Hardware Accelerated GPU Scheduling* (DirectX Developer Blog, 2020-06-30) — https://devblogs.microsoft.com/directx/hardware-accelerated-gpu-scheduling/ |
| `MS-FLIP` | Microsoft Learn, *DXGI flip model* — https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model |
| `MS-FLIP-BLOG` | Microsoft, *For best performance, use DXGI flip model* (2018-04-09) — https://devblogs.microsoft.com/directx/dxgi-flip-model |
| `MS-WAIT` | Microsoft Learn, *IDXGISwapChain2::GetFrameLatencyWaitableObject* — https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_3/nf-dxgi1_3-idxgiswapchain2-getframelatencywaitableobject |
| `MS-PRESENT` | Microsoft Learn, *DXGI_PRESENT* — https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-present |
| `MS-DD` | Microsoft Learn, *Desktop Duplication API* — https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api |
| `MS-WGC` | Microsoft Learn, *Screen capture* (Windows apps) — https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture |
| `MS-WGC-FRAME` | Microsoft Learn, *Direct3D11CaptureFrame* — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframe |
| `MS-WGC-SESSION` | Microsoft Learn, *GraphicsCaptureSession* — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession |
| `MS-WGC-MIN` | Microsoft Learn, *GraphicsCaptureSession.MinUpdateInterval* — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.minupdateinterval |
| `MS-WGC-DIRTY` | Microsoft Learn, *GraphicsCaptureSession.DirtyRegionMode* — https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.dirtyregionmode |
| `WGC-ISSUE` | robmikh/Win32CaptureSample issue #80, *WGC captures windows constantly instead of when content is changed* — https://github.com/robmikh/Win32CaptureSample/issues/80 |
| `MS-MMCSS` | Microsoft Learn, *Multimedia Class Scheduler Service* — https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service |
| `MS-PRIO` | Microsoft Learn, *Scheduling Priorities* — https://learn.microsoft.com/en-us/windows/win32/procthread/scheduling-priorities |
| `MS-SETTHREAD` | Microsoft Learn, *SetThreadPriority* — https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-setthreadpriority |
| `MS-SETPRIO` | Microsoft Learn, *SetPriorityClass* — https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-setpriorityclass |
| `MS-SECPRIO` | Microsoft Learn, *Increase scheduling priority* (SeIncreaseBasePriorityPrivilege) — https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/security-policy-settings/increase-scheduling-priority |
| `MS-WMI-PRIO` | Microsoft Learn, *SetPriority method of the Win32_Process class* — https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/setpriority-method-in-class-win32-process |
| `MS-D3DKMT` | Microsoft Learn, *D3DKMTSetProcessSchedulingPriorityClass* — https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/nf-d3dkmthk-d3dkmtsetprocessschedulingpriorityclass |
| `MS-D3DKMT-ENUM` | Microsoft Learn, *D3DKMT_SCHEDULINGPRIORITYCLASS* — https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/ne-d3dkmthk-_d3dkmt_schedulingpriorityclass |
| `MS-SETGPU` | Microsoft Learn, *IDXGIDevice::SetGPUThreadPriority* — https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgidevice-setgputhreadpriority |
| `MS-GAMEMODE` | Microsoft/Xbox Support, *Use Game Mode while gaming on your Windows device* — https://support.microsoft.com/en-us/windows/using-game-mode-on-your-pc-5c94107e-a537-206e-e9e9-20600523bc43 |
| `MS-GAMEMODE-DEV` | Microsoft Learn, *Game Mode* (developer portal, APIs deprecated in 1809) — https://learn.microsoft.com/en-us/previous-versions/windows/desktop/gamemode/game-mode-portal |
| `MS-FSO` | Microsoft, *Demystifying Fullscreen Optimizations* (2019-12-17) — https://devblogs.microsoft.com/directx/demystifying-full-screen-optimizations/ |
| `MS-OWG` | Microsoft, *Updates in Graphics and Gaming* (2022-02-16) — https://devblogs.microsoft.com/directx/updates-in-graphics-and-gaming |
| `MS-OWG-BLOG` | Microsoft, *Navigating the Redesigned Graphics Settings page* (2023-01-19) — https://devblogs.microsoft.com/directx/navigating-the-redesigned-graphics-settings-page |
| `MS-OWG-SUPPORT` | Microsoft Support, *Optimizations for windowed games in Windows 11* — https://support.microsoft.com/en-us/windows/hardware/display-graphics/optimizations-for-windowed-games-in-windows-11 |
| `MS-VRR` | Microsoft, *OS Variable Refresh Rate* (2019-06-04) — https://devblogs.microsoft.com/directx/os-variable-refresh-rate |
| `MS-TASKMGR` | Microsoft, *GPUs in the task manager* (2017-07-21) — https://devblogs.microsoft.com/directx/gpus-in-the-task-manager |
| `MS-MPO` | Microsoft Learn, *MPO Support* (WDDM) — https://learn.microsoft.com/en-us/windows-hardware/drivers/display/multiplane-overlay-support |
| `MS-MPO-HW` | Microsoft Learn, *Multiplane overlay hardware requirements* — https://learn.microsoft.com/en-us/windows-hardware/drivers/display/multiplane-overlay-hardware-requirements |
| `MS-COMP-SWAP` | Microsoft Learn, *Composition swapchain programming guide* — https://learn.microsoft.com/en-us/windows/win32/comp_swapchain/comp-swapchain |
| `MS-GAMEDVR` | Microsoft/Xbox Support, *Adjust capture settings on Windows* — https://support.xbox.com/en-US/help/games-apps/game-setup-and-play/adjust-capture-settings-windows-10 |
| `MS-WEBVIEW2-PROC` | Microsoft Learn, *Process model for WebView2 apps* — https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model |
| `MS-WEBVIEW2-PERF` | Microsoft Learn, *Performance best practices for WebView2 apps* — https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/performance |
| `MS-WEBVIEW2-VIS` | Microsoft Learn, *CoreWebView2Controller.IsVisible* — https://learn.microsoft.com/en-us/dotnet/api/microsoft.web.webview2.core.corewebview2controller.isvisible |
| `MS-WEBVIEW2-SUSPEND` | Microsoft Learn, *CoreWebView2.TrySuspendAsync* — https://learn.microsoft.com/en-us/dotnet/api/microsoft.web.webview2.core.corewebview2.trysuspendasync |
| `WV2-ISSUE` | MicrosoftEdge/WebView2Feedback issue #3207, hidden WebView2 CPU usage — https://github.com/MicrosoftEdge/WebView2Feedback/issues/3207 |
| `NV-NVENC-APP` | NVIDIA, *NVENC Application Note* (Video Codec SDK 13.1) — https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-application-note/ |
| `NV-NVENC-APP-130` | NVIDIA, *NVENC Application Note* (Video Codec SDK 13.0) — https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-application-note/ |
| `NV-NVENC-GUIDE` | NVIDIA, *NVENC Video Encoder API Programming Guide* (13.1) — https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/ |
| `NV-SDK-README` | NVIDIA, *Video Codec SDK 13.1 Read Me* — https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/read-me/ |
| `NV-SDK13-README` | NVIDIA, *Video Codec SDK 13.0 Read Me* — https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/read-me/ |
| `NV-HEADERS` | FFmpeg/nv-codec-headers, README (13.1.15; Windows driver 610+) — https://github.com/FFmpeg/nv-codec-headers |
| `NV-MATRIX` | NVIDIA, *Video Encode and Decode GPU Support Matrix* — https://developer.nvidia.com/video-encode-and-decode-gpu-support-matrix-new |
| `NV-NVML` | NVIDIA, *NVML API Reference* — https://docs.nvidia.com/deploy/nvml-api/index.html |
| `NV-SMI` | NVIDIA, *nvidia-smi Manual* — https://docs.nvidia.com/deploy/nvidia-smi/index.html |
| `NV-SMI-Q` | NVIDIA, *Useful nvidia-smi Queries* — https://nvidia.custhelp.com/app/answers/detail/a_id/3751/ |
| `NV-POWER` | NVIDIA, *Setting "Power management mode" from Normal to Maximum Performance* — https://nvidia.custhelp.com/app/answers/detail/a_id/3130/ |
| `NV-MAXFPS` | NVIDIA, *Max Frame Rate: Cap Frame Rates, Save Power, and More* — https://nvidia.custhelp.com/app/answers/detail/a_id/4958/ |
| `NV-REFLEX` | NVIDIA, *Introducing NVIDIA Reflex* (Prefer Maximum Performance and latency) — https://www.nvidia.com/en-us/geforce/news/reflex-low-latency-platform/ |
| `NV-OPTIMUS` | NVIDIA, *Advanced Optimus Overview* — https://nvidia.custhelp.com/app/answers/detail/a_id/5097 |
| `NV-ADV-OPTIMUS` | NVIDIA, *How Advanced Optimus Delivers Max Performance With Optimal Battery Life* — https://www.nvidia.com/en-us/geforce/news/rtx-laptops-advanced-optimus |
| `NV-MPO-KB` | NVIDIA, *What is Multi-Plane Overlay (MPO) in Windows 11* — https://nvidia.custhelp.com/app/answers/detail/a_id/5157 |
| `OBS-HAGS` | OBS Project, *Hardware-Accelerated GPU Scheduling (HAGS)* — https://obsproject.com/kb/hags |
| `OBS-2912` | OBS Studio 29.1.2 release notes (GPU priority with HAGS) — https://github.com/obsproject/obs-studio/releases/tag/29.1.2 |
| `OBS-D3D11` | OBS Studio, `libobs-d3d11/d3d11-subsystem.cpp` (GPU priority, HAGS caps, swap chain) — https://github.com/obsproject/obs-studio/blob/master/libobs-d3d11/d3d11-subsystem.cpp |
| `OBS-GPU` | OBS Project, *GPU Selection Guide* — https://obsproject.com/kb/gpu-selection-guide |
| `OBS-ENC` | OBS Project, *Encoding Performance Troubleshooting* — https://obsproject.com/kb/encoding-performance-troubleshooting |
| `OBS-BROWSER` | OBS Project, *Browser Source* — https://obsproject.com/kb/browser-source |
| `OBS-NVENC` | NVIDIA, *NVIDIA NVENC OBS Guide* — https://www.nvidia.com/en-us/geforce/guides/broadcasting-guide/ |
| `PRESENTMON` | Intel, *PresentMon* — https://github.com/GameTechDev/PresentMon |

---

## Appendix A: Ferrous code map

All line numbers are at commit `15d7601`.

| Claim | File:line |
|---|---|
| Render thread `ABOVE_NORMAL` | `crates/ferrous-engine/src/lib.rs:2527-2535` |
| GPU scheduling class HIGH → REALTIME fallback, only if enabled | `crates/ferrous-engine/src/lib.rs:2568-2588,2632-2634` |
| No `SetGPUThreadPriority` / HAGS caps query | no source match |
| Stats dock "busiest engine" label | `app/src/docks.rs:524` |
| "GPU priority: limited (not administrator)" is elevation-based | `app/src/docks.rs:528-529` |
| Other encoder PIDs from NVML | `crates/ferrous-sysmon/src/nvml.rs:159-177`; `app/src/docks.rs:531-533` |
| GPU clock warning below 60% max while load ≥ 10% | `app/src/docks.rs:534-542` |
| WGC is the only screen/window capture API; no injection | `crates/ferrous-capture/src/wgc.rs` header; `docs/HARDWARE.md` |
| WGC delivery is composition-rate; cap after arrival | `crates/ferrous-capture/src/wgc.rs:200-216,304-330,401-405` |
| WGC HDR 16F; tone map | `crates/ferrous-capture/src/wgc.rs:217-233,382-390`; `hdr.rs` |
| WGC GPU ring copy | `crates/ferrous-capture/src/wgc.rs:136-179`; `crates/ferrous-link/src/gpu_ring.rs:1-20` |
| Shared-frame LUID check | `crates/ferrous-render/src/gpu.rs:1544-1563` |
| NVENC built against SDK 13.1 | `crates/ferrous-nvenc/src/sys.rs:507-509` |
| Driver API < 13.1 refused with a clear message | `crates/ferrous-nvenc/src/lib.rs:396-403` |
| NVENC worker `HIGHEST`; no session priority in NVENC | `crates/ferrous-nvenc/src/encoder.rs:1202-1225`; `lib.rs:248-260` |
| Split-frame policy and engine count | `crates/ferrous-nvenc/src/encoder.rs:689-707,952-993` |
| Look-ahead/B-frames/multipass policy comments | `crates/ferrous-nvenc/src/lib.rs:102-144,158-211,272-318` |
| MMCSS only for audio | `crates/ferrous-audio/src/lib.rs:89-121` |
| Browser source is CDP screencast (PNG/WebP) | `crates/ferrous-capture/src/browser.rs:1-6,140-177,576-596` |
| Browser decode cost recorded in code | `crates/ferrous-capture/src/browser.rs:582-586` |
| Browser idle stop / quiet snapshot | `crates/ferrous-capture/src/browser.rs:601-633` |
| WebView2 docks hide and drop after 45 s | `app/src/webdock.rs:217,269-315` |
| WGC settings / borderless border | `crates/ferrous-capture/src/wgc.rs:391-408` |
| eframe/wgpu D3D12 preference | `app/src/main.rs:170-194`; `Cargo.toml:68,75` |
| 1 ms timer resolution acquired/released | `app/src/main.rs:63-66,89`; `app/src/timer.rs` |
| FFmpeg build pin | `docs/FFMPEG_SOURCE.md` |
| Encoder sharing/session design | `docs/archive/ENCODER-SHARING.md` |

## Appendix B: measurement log

Host: Ryzen 9 7950X3D, RTX 4070 Ti SUPER, driver 621.01, Windows 11 Pro 26200, 2026-12-01.

Commands (abridged; the ffmpeg input is a CPU test pattern, `-re` keeps real time):

```powershell
ffmpeg -hide_banner -loglevel error -re -f lavfi -i testsrc2=s=3840x2160:r=60 -t 16 `
  -c:v hevc_nvenc -preset p5 -tune hq -b:v 20M -f null -

nvidia-smi --query-gpu=utilization.gpu,utilization.encoder,clocks.current.graphics,pstate --format=csv,noheader
Get-Counter '\GPU Engine(*)\Utilization Percentage' -MaxSamples 1
nvidia-smi --query-gpu=encoder.stats.sessionCount,encoder.stats.averageFps,encoder.stats.averageLatency --format=csv,noheader
nvidia-smi encodersessions
```

Raw results:

```text
# 4K60 HEVC p5 HQ 20M, three consecutive samples
nvidia-smi gpu/enc/clk/pstate: 7 %, 20 %, 2640 MHz, P2
  pdh 3d = 98.9%   videoencode = 52.0%
nvidia-smi gpu/enc/clk/pstate: 5 %, 32 %, 2640 MHz, P2
  pdh 3d = 99.9%   videoencode = 52.1%
nvidia-smi gpu/enc/clk/pstate: 7 %, 33 %, 2640 MHz, P2
  pdh 3d = 99.6%   videoencode = 52.4%

# same workload, encoder stats
stats: 7 %, 30 %, 1, 0, 0
stats: 7 %, 30 %, 1, 61, 8694
stats: 7 %, 29 %, 1, 0, 0
encodersessions: H.265 3840x2160 60 fps, average latency 8713 us

# 4K60 H.264 p5 HQ 25M
nvidia-smi gpu/enc/clk/pstate: 6 %, 37 %, 2835 MHz, P2
  pdh 3d = 99.1%   videoencode = 78.6%
nvidia-smi gpu/enc/clk/pstate: 6 %, 46 %, 2835 MHz, P2
  pdh 3d = 99.0%   videoencode = 78.4%
nvidia-smi gpu/enc/clk/pstate: 8 %, 41 %, 2835 MHz, P2
  pdh 3d = 98.0%   videoencode = 77.3%
encoder stats: 1 session, 60 fps, 12940 us

# 2x 1440p60 H.264 p5 10M
two-session stats: 6 %, 39 %, 2, 61
two-session stats: 6 %, 35 %, 2, 0
two-session stats: 6 %, 33 %, 2, 0
encodersessions: H.264 2560x1440 60 fps, 6432 us; H.264 2560x1440 60 fps, 6740 us

# idle, for the baseline
pdh copy = 4.4% (DWM/desktop); other engines 0%
```

Notes:

- `encoder.stats.averageFps` and `averageLatency` read 0 on some samples; the 61 fps/8694 µs pair is
  the one taken while the session was steady. Do not average the zeros.
- The 4K H.264 and HEVC runs can report different VideoEncode instance layouts. The script above sums
  per engine type, so inspect the raw instances before comparing percentages; the session count was 1
  in both.
- The test pattern is CPU-generated, so the 3D engine load is the FFmpeg upload/conversion path, not
  NVENC. That is representative of the non-zero-copy path, not of Ferrous's in-process path. The
  purpose of the table is to show how differently the two measurement systems report the same run,
  not to benchmark the encoder.
- `Get-Counter` can return a "data ... is not valid" error when a stale GPU instance disappears
  between enumeration and sampling. Filter `Status -eq 0` or retry; the per-instance values that are
  returned are still usable.
