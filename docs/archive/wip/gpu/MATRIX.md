# GPU matrix: per-engine measurement of the reported 95 % state

**Method** (`docs/GPU-BUDGET.md` §1): `Get-Counter '\GPU Engine(*)\Utilization Percentage'` filtered to
the app's pid, sampled every ~0.9 s; never the PowerShell process aggregate and never the Task Manager
column. Every run uses an isolated `FERROUS_CONFIG_DIR`.

Two samplers were used and that matters:

- the first matrix summed all instances per engine type, and printed **105.1 % max** — impossible for a
  single engine. An impossible number invalidates that row.
- the corrected probe (`%TEMP%\opencode\measure-one.ps1`) prints the busiest single instance, the max,
  the sum, and the **card-wide** total, plus how many instances it saw. On this machine the app has
  **one** 3D instance (`pid_…_eng_0_engtype_3d`).

---

## 1. Numbers (corrected where re-measured)

| State | 3D avg / max (single instance) | Engine says |
|---|---|---|
| New build, **idle, pane visible** | **4.9 % / 9.2 %** (one instance; card-wide 5.3 %) | `main canvas rendered 100 %`, `compose passes 1.00`, `perf 60.0 fps` |
| New build, **idle, pane hidden, ring forced requested** | **4.0 % / 8.5 %**, **1.1 % / 2.9 %** (two runs, one instance) | `main canvas rendered 100 %; kept on by: program ring request 100 %` |
| New build, **idle, pane hidden (fix active)** | **0.0 % / 0.1 %** | `main canvas rendered 0 %; nothing needs it`, `compose passes 0.00` |
| New build, encoding, pane visible | 13.0 % / 25.9 % (videoencode 11.8 %) | 1080p60 NVENC zero-copy |
| New build, encoding, pane hidden | 12.6 % / 17.2 % (videoencode 11.9 %) | 1080p60 NVENC zero-copy |
| Old build, encoding, no layout | 12.1 % / 15.5 % (videoencode 12.4 %) | `kept on by: main preview or projector window 100 %` |
| Old build, idle, no layout | 5.5 % / 10.8 % | `main canvas rendered 100 % … main preview 100 %` |

The row that needs care: an early matrix run reported `79.6 % / 105.1 %` for the "pane hidden,
ring requested" state. I first withdrew it because `105.1 %` cannot be one engine — but the red-team
review (`docs/archive/wip/redteam/COUNTER.md`) showed this process has **exactly one** 3D instance, so the sum
*is* the instance value and the 79.6 % average is a genuine per-process reading. The two attempts that
re-measured 4.0 % / 1.1 % closed the pane through `--hide-panel`, which does **not** recreate the state
that costs the 13 ms/frame: the pane was materialised, leased frames, and the lease was then abandoned
(`frames=6` frozen in the original). That is a race, not a flag.

**Current status: observed once, mechanism identified, controlled bench pending.** The bench is
`FERROUS_KEEP_RING=1` (keep the request while the pane is hidden), same binary, same 30 s. The
unheld-write half of the original bench (`FERROUS_RING_UNHELD_HZ`, below) never had a reader in
the code and has been removed from this doc; see §5. See §6.

---

## 2. What is actually proven

1. **The withdraw works and is the right layer.** With the demand signal bound to the guest panel,
   closing or tabbing the Preview away disables the ring and the engine reports
   `main canvas rendered 0 % of frames; nothing needs it`; measured 3D is 0.0 %.
2. **The shell was composing and ring-writing for a pane that was not on screen** (the engine log says
   `kept on by: program ring request 100 %` while `fps=0.00` and five or six frames frozen). That is
   wasted work and a §7.5 violation regardless of its measured percentage; it is now gone.
3. **No reproducible state of this app reads 50–95 % 3D.** Idle is 1–5 % (5 % with a live preview,
   1–4 % with the pane hidden and the ring even forced requested); encoding is 12–13 %; the peak seen
   in any 22–45 s window is 9.2 % idle and 25.9 % encoding. The 30-minute soak that the owner
   screenshotted at 95.8 % cannot be re-created from the build that produced it: that build in an
   empty layout reads 5.5 % idle / 12.1 % encoding today.
4. **The engine's own counters are consistent with that**: 60.0 fps, `work avg 0.19–0.28 ms`,
   `compose passes 1.00`, `GPU per pass 0.02 ms` where measured, `missed 0`.

---

## 3. So what was the 95.8 %?

Not reproducible on this build set, and its own evidence contradicts it:

- The run's per-pass timestamps were **off** for almost the whole window (the stats dock was closed, so
  `GPU per pass` reads `not measured`); the one measured line predates recording. So its 0.02 ms cannot
  be used to *rule out* the compositor, but neither does it support 95 %.
- The run's own log shows a **stalled** preview (`fps=0.00`, `shared ring stalled`), `AcquireSync`
  timeout and `uiMaxGap` of 101–116 ms — a blocked UI, not a busy one. A process blocked on a keyed
  mutex reads **0 %** on this counter (busy time / wall time), never 95 %.
- The machine had other GPU clients resident during that period; the card-wide 3D total is ~5 % when
  our app is idle, and the "~8 % desktop baseline" reported elsewhere is a **card-wide** figure.

The remaining candidates are environmental: another GPU client in the same window, a Task Manager
attribution quirk, or a stall that the counter reports oddly. There is no state of this shell we can
enter that reproduces it, and the state that *was* real (composing for an off-screen preview) costs
about the same as an ordinary idle preview.

If it recurs, the one counter that decides it is a single instance, at the same moment as the card
total:

```powershell
Get-Counter '\GPU Engine(pid_<ferrous_qt>_luid_*_eng_0_engtype_3D)\Utilization Percentage'
```

plus `Get-Counter '\GPU Engine(*)\Utilization Percentage'` summed card-wide for context
(`docs/wip/attribution/probe-pid3d.ps1`).

---

## 4. Fixed anyway, and why

- `paneVisible` bound to the **guest panel** (`previewPanel.visible`), not the dock: KDDW leaves a
  closed dock's item `visible` until the window is hidden, so the dock-level binding never withdrew the
  ring. Same signal Stats/Mixer already sample on.
- Withdrawing releases 23 MB of ring VRAM and stops a full 1080p ring write at 60 fps for nobody. It is
  a §7.5 ("idle stays idle") correctness fix and a §7.4 (read back only what the frame needs) fix even
  where the percentage is small.

## 5. Open

- **Engine defence for an orphaned consumer** — ~~a gate on the ring *write*: `ring_write_due(held,
  unheld_frames, keepalive)`, `RING_LEASE_GRACE_FRAMES` (2), an unheld ring writing once a second
  (`FERROUS_RING_UNHELD_HZ`, default 1), and `FERROUS_RING_UNHELD_HZ=0` for an A/B.~~ **Removed
  2026-12-08 (dead-code hunt):** none of `ring_write_due`, `RING_LEASE_GRACE_FRAMES` or a
  `FERROUS_RING_UNHELD_HZ` reader exists anywhere in the tree (whole-tree grep, plus a passing
  `cargo check --workspace`). The gate was superseded by the one-frame-per-unheld-generation rule
  (`preview_target_due`, `crates/ferrous-engine/src/lib.rs:6093`); the switch was never implemented,
  so the paragraph was deleted rather than "fixed". If the write-gate A/B is still wanted it needs a
  new switch and a measured design, not this one.
- **Controlled bench** — `FERROUS_KEEP_RING=1` (which does exist, in the Qt preview controllers)
  keeps the request while the pane is hidden. The `~80 %` state is reproduced by hiding the pane and
  abandoning the lease, not by an env switch; there is no unheld-Hz knob to compare against.
- **U1 / conditional idle tick**: the visible idle is ~5 %; capping the window's present rate to the
  engine's 60 fps is worth ~0.4–0.6 pp and its failure mode is the very freeze this investigation was
  about (`docs/archive/wip/present/AUDIT.md`). Not worth the risk before a beta test; it belongs in the
  startup/UI budget pass.
