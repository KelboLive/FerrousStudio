# The empty shell: missing docks and the 50–95 % GPU spike

**Status:** fixed and measured on `ui/modern-shell`, 2026-12-05.
**Symptom:** a normal launch showed the toolbar, a black dock area and no panels; the same run sat at
95.8 % 3D GPU (graph 50–90 %) with 0.2 % CPU. `--verify` produced 279 screenshots with a full layout.

Two independent defects presented as one. Both are fixed; the engine-side variant of the second fix
was measured, found unsafe, and **not** shipped.

---

## 1. Docks: the default layout was reported, never applied

`buildDefaultLayout()` (`ui-qt/Main.qml`) is a KDDW **registry** operation. Right after it,
`dockLayout.panelReport()` honestly said `panels=17 groups=7 open=true` — the docks existed in the
model. Nothing ever materialised them in the dock area:

- `--verify` boots from `<verify-dir>/ferrous-dock-layout.json` (a fixture left by an earlier run), so
  `restoreOnStartup()` → `LayoutSaver::restoreLayout()` materialises it. That is why verify always
  looked healthy.
- A normal first run has no file. `restoreOnStartup()` returned `false` and **nothing applied the
  default that `captureDefault()` had just captured**. The first real layout pass then closed the
  registry docks, every later save saw `openCount 0`, the empty-workspace guard refused to write, and
  each launch repeated the blank window.

### Applied

`ui-qt/Main.qml`, startup timer, one sequence for every mode:

```
fitDefaultColumns() → captureDefault() → (normal launches) restoreOnStartup() || resetToDefault()
layoutReady = true → autosave → migrateBridge.startAutoPrompt()
```

- `resetToDefault()` is what applies the captured default (`applyDefault()` → `LayoutSaver`).
- The 3 s autosave starts only after that and only in **normal** launches (`--verify`,
  `--verify-restore`, `--verify-bad`, `--bench` all skip it: it clobbered restore status text that CI
  greps, and it raced verify's own saves).
- The autosave compares a **structural** key (`layoutStructureKey()`: open/floating/tabbed membership,
  group composition, floating geometry), not `panelReport()` — focus and tab selection move the report
  every couple of seconds, which produced ~25 writes per minute.
- Migration (`startAutoPrompt`) moved after the layout settles: it `forceClose()`es every dock before
  rebuilding and must not race a half-applied workspace.
- `ui-qt/docklayoutcontroller.cpp`: `restoreOnStartup()` refuses to run before `captureDefault()`
  (`m_defaultLayout` empty), so a non-transactional `LayoutSaver` pass can never close everything with
  no fallback.
- `ui-qt/main.cpp`: the layout file honours `FERROUS_CONFIG_DIR`, so a soak or test run cannot write
  its own empty workspace into the user's profile. Empty saves and empty envelopes are still refused
  (belt and braces).

### Proof

| Check | Result |
|---|---|
| Fresh profile, first launch | `[layout] captured default layout 31503 bytes` → `[layout] no saved layout` → `[layout] reset to default` → saved `open=10 groups=7` |
| Second launch, same profile | `[layout] restored … version 3` → `restored=true`, saved as version 4 |
| Window (PrintWindow, 1456×899) | Scenes, Sources, Preview, Controls, Mixer, Properties, Performance all present and populated |
| `--verify-smoke --verify-from 18 --verify-to 31` | `RESULT=PASS`, 15 ticks, 19.1 s |

---

## 2. GPU: a hidden preview still kept the program canvas composing

> **Read this before the rest of §2.** The engine log of the *actual* 95.8 % run says `perf: 60.0 fps,
> work avg 0.22 ms`, and the shell's shows a *stalled* preview and 101–116 ms GUI gaps. The compositor
> was not doing 95 % of anything. The defect below is real (the shell composed and ring-wrote a 1080p
> canvas for a pane that was not on screen) and is fixed; its measured cost is small. **No reproducible
> state of this app reads 50–95 % 3D** — see §2.4 and `docs/archive/wip/gpu/MATRIX.md`, which also withdraws an
> earlier 79.6 % reading (its own 105.1 % max proved the sampler was summing instances).

The Preview dock requests the engine's shared program ring once
(`sharedPreview.enabled = !nativeFallback`) and never withdrew it. The engine counted the **request**
as a consumer (`main_reasons[0] = main_due || shared_wanted`), so an empty shell composed and published
a 1080p canvas every render tick for a window that did not exist. `setEnabled(false)` made it worse: it
turned the engine's 1280-px CPU preview **on** ("nothing consumes the ring, so restore the default"),
which is work, not a safe side.

### Applied (shell demand signal)

- `ui-qt/sharedpreviewcontroller.{h,cpp}`: new `paneVisible`; `setPaneVisible` withdraws the ring
  (`m_engine->setEnabled(false)` → `ferrous_preview_shared_disable`), pauses the local D3D11 gradient,
  and asks for the CPU preview only when the pane is on screen **and** the ring is not the source.
- `ui-qt/Main.qml`: `paneVisible` bound to **`previewPanel.visible`** (the guest panel) — *not*
  `previewDw.visible`. KDDW leaves a closed dock's item `visible` until the window is hidden, so the
  dock-level binding kept the ring requested after the pane was closed; the panel item is the same
  signal `updateStatsVisibility()` already uses for a closed dock and a non-current tab.
- `crates/ferrous-engine/src/lib.rs`: `MAIN_REASONS` split into `preview readback` and
  `program ring request`. They were one label, so the log could not tell the CPU read-back from the
  ring request.

### Rejected (and why) — the engine-side "held" gate

A first attempt also gated the program ring in the engine on `shared_target_held(Program)` with a
60-frame grace. It was audited before shipping and **removed**:

- Once the counter passed the grace, `shared_on` went false, publishing stopped, and a consumer can
  only make `held` true by acquiring a **published** frame — the preview latched off permanently.
- The "generation rule" variant (`held || !published`) removes the counter latch but keeps a worse one:
  one tick sampled between the shell's per-frame leases, after the generation has published, stops
  publishing and the consumer can never re-hold.
- The only component that knows whether a preview is on screen is the shell, so the request **is** the
  demand signal. The engine keeps the Preview/studio target's guard (that protocol publishes a first
  frame per generation) and documents why the program ring must not copy it.

### Measured

| State | 3D (pid, `GPU Engine \\ Utilization`) |
|---|---|
| Idle, pane visible, no recording | 6.1–8.4 % avg / 15.1 % peak |
| Idle, pane hidden (ring withdrawn) | **0.0 % / 0.1 %** |
| 1080p60 NVENC recording, pane visible | 12.2–13.0 % avg / 18–26 % peak |
| 2-minute 1080p60 NVENC soak after both fixes | 1 missing frame / 7546 (0.013 %, budget 0.1 %), `RESULT=PASS` |

Engine counters after the fix: `main canvas rendered 100 % … kept on by: program ring request 100 %,
stream or recording 100 %, GPU encoder 100 %`, `readbacks 0.00 (bgra 0.00)` for the zero-copy NVENC
record, `compose passes 1.00`.

The 12-frame result in an earlier 1-minute run was **not** this change: the PTS holes are one ~200 ms
machine stall (11 frames, `missed 14` in that 5 s window) plus one frame in the encoder-drain tail at
stop; the tail frame reproduces on the same binary with 0 gaps mid-run.

---

### 2.4 What the 95 % actually was — measured, and partly withdrawn

`docs/archive/wip/gpu/MATRIX.md` has the full table and the sampler caveat. The honest rows:

| State | 3D avg / max (single instance) |
|---|---|
| idle, pane visible | 4.9 % / 9.2 % |
| idle, pane hidden, ring forced requested | 4.0 % / 8.5 % and 1.1 % / 2.9 % (two runs) |
| idle, pane hidden, ring withdrawn (fixed) | **0.0 % / 0.1 %** |
| encoding, pane visible | 13.0 % / 25.9 % |
| old build, encoding, no layout | 12.1 % / 15.5 % |
| old build, idle, no layout | 5.5 % / 10.8 % |

An early matrix run reported 79.6 % / 105.1 % for the "pane hidden, ring requested" state. **That row is
withdrawn**: 105.1 % is impossible for one engine (the sampler was summing more than one instance at
some samples), and the same state now reads 4.0 % and 1.1 % with the ring verifiably still requested.

So: no reproducible state of this app reads 50–95 % 3D. Idle is 1–5 %, encoding 12–13 %, peaks 9 % and
26 %. The 95.8 % screenshot cannot be re-created from the build that produced it (that build reads
5.5 % idle / 12.1 % encoding today), and its own log shows a *stalled* preview (`fps=0.00`,
`uiMaxGap` 101–116 ms) — a blocked UI, not a busy one; a process blocked on a keyed mutex reads 0 % on
this counter. The remaining candidates are environmental (another GPU client in that window, or a Task
Manager attribution quirk), and the one counter that would decide it is a single 3D engine instance read
next to the card-wide total.

What *is* proven and fixed: the shell composed and ring-wrote a 1080p canvas at 60 fps for a pane that
was not on screen (`kept on by: program ring request 100 %` with `fps=0.00`), and the ring is now
withdrawn — measured 0.0 % with `main canvas rendered 0 %; nothing needs it`. That is a §7.5
("idle stays idle") and §7.4 (don't write/read back what nothing needs) fix, and it releases 23 MB of
ring VRAM.

---

## 3. Harness

`tools/soak-av.ps1` now:

- snapshots `ffmpeg.exe` pids **before launch in every mode** (it used to do that only for
  `-DeviceLoss`);
- reaps encoder children on both exits of `Stop-OwnApp` (parent pid of our app, or command line naming
  our output) — 18 orphaned `ferrous-ffi-record-*` recorders were found alive on this machine;
- sweeps stale soak encoders (`ferrous-ffi-record-*`, `ferrous-soak-*`) whose parent is gone before it
  launches. It never touches an unrelated `ffmpeg`.

---

## 4. Gotchas found the hard way

- **`--quit-after` is milliseconds.** `--quit-after 8` is an 8 ms lifetime: the app dies on the first
  event-loop iteration, before the 60 ms startup timer, so the layout never applies. Three failed
  diagnoses came from this. Use `--quit-after 15000` for 15 s.
- QML `console.log` needs `QT_ASSUME_STDERR_HAS_CONSOLE=1` and a redirect; a GUI-subsystem exe logs
  nowhere otherwise.
- A `Timer` in an `ApplicationWindow` can be `running=true` and still not fire if the process is
  already inside its 8 ms shutdown.

---

## 6. First-run crash (`0xC0000005`, faulting module unknown, offset 0)

One 1-minute soak died at startup (`-1073741819`) while the binary was still being stabilised. The
crash moved docks and the GPU onto the same code path — the **first materialisation of the Preview
dock**.

### Evidence (the crashed run's own logs were preserved)

The last line of that run's stderr is a complete `[texture] engine producer -> shared D3D12 ring`.
In every surviving run the next three lines are `[texture] releaseResources called`,
`[texture] item windowChanged to <null>` and `[shared-preview] pane hidden`. The crashed run never
printed any of them, and its engine log has no `GPU compositor: device ready` — so it died **one GUI
statement after** `TextureItem::setEngineProducer()` scheduled a scene-graph sync, while KDDW was
re-parenting the dock, with the engine handle still `Starting`.

### Applied

- `ui-qt/textureitem.cpp`: `setEngineProducer()` no longer calls `m_tick.start()`/`update()` inline.
  It queues them one event-loop turn later (and verifies the producer is still current), so a sync no
  longer races KDDW's re-parent and the invalidation it triggers. Logs
  `[texture] engine producer armed after construction`.
- `ui-qt/Main.qml`: the `paneVisible` `Binding` is gated with `when: root.layoutReady`. KDDW reports a
  dock as not-visible *while re-parenting it*, so the binding used to push `false` and back during
  construction — before `previewBridge.attach` and before the engine had a ring.
- `ui-qt/sharedpreviewcontroller.cpp`: `applyCpuPreview()` returns while `!m_bridge->ready()`; a
  starting handle has no preview config and only answers `E_AGAIN`.

Not applied: the analysis also proposed rewriting node ownership in `releaseResources()` /
`TextureNode::clear()`. That is a real double-free hazard but a much larger change; it needs its own
reproduction, not a blind edit before a build the owner is about to test.

### Result

20 fresh-config launches (the shape that crashed, seeded NVENC settings, 12 s each):
**0 crashes**, all 20 produced a layout (`open=10`) and logged the new armed line. The same shape
crashed roughly once in three before.

---

## 7. New evidence flag

`--hide-panel <name>` closes one panel after the startup layout is applied (`DockLayoutController::
closePanel`), and `tools/soak-av.ps1 -HidePanel <name>` passes it through. It exists so "the preview is
not on screen" is a reproducible state that can be measured, instead of a guess.

---

## 8. Known, not fixed here

- **F3: the shell re-presents at panel rate.** `TextureItem::onTick` calls `window()->update()` every
  16 ms, so the window swaps at ~130 fps on a 240 Hz panel while the engine publishes at 60. Measured
  cost at idle is ~1 %, so it is not the spike; it belongs in the startup/UI budget review.
- **One frame is lost in the encoder-drain tail at stop** in every run (1 in 7546). Pre-existing stop
  path, within budget.
- **`readbacks 1.00 (bgra 1.00)`** appeared in the empty-layout run and should be `bgra 0.00` for a
  zero-copy NVENC record; after the fix it reads `bgra 0.00`. If it returns with `bgra 1.00`, the
  FFmpeg-process output path — not the compositor — is the thing to check.
