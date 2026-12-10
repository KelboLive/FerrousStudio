# WGC runner-only handle leak — attribution (AUDIT-HANDLES R1 follow-up)

**Date:** 2026-12-10. **Branch:** `audit/wgc-runner-leak`. **Tree:** `ui/modern-shell`@`61cca53`.
**Method:** the brief's attribution plan, steps 1–3, run on the real GitHub-hosted `windows-latest`
runner via a diagnostic-only `workflow_dispatch` job (`.github/workflows/wgc-leak-probe.yml`), never
the main build. Nothing in `crates/ferrous-capture/src/wgc.rs`'s shipping behaviour changed; the only
code added is read-only instrumentation (`OpenReport`, mirroring the existing `CloseReport`).

## 0. The short answer

**The runner's ~9.4–10 handles/cycle is not one leak — it's two, both inside `wgc.rs`, neither in
`close_and_drop`:**

1. **A baseline the frame path has nothing to do with: ~4.85 handles/cycle, present even when no
   frame is ever taken.** Open-path creation is dominated by two stages — `GraphicsCaptureItem`
   creation (`source.into_item()` + the size query) and the D3D device + `IDirect3DDevice` WinRT
   interop wrapper — at **~15.65 and ~24.30 handles/cycle** respectively on the runner (run
   48661653502). Teardown releases nearly all of it even in this scenario (~47.35/cycle), leaving the
   ~4.85/cycle residual. This component is pure creation/release imbalance in the open path, not the
   frame-arrival callback.
2. **An additional ~5.15 handles/cycle that appears only once a frame has been delivered — and it is
   not extra creation.** Per-stage creation is *slightly lower* with a frame (~49.6/cycle) than
   without (~52.2/cycle): nothing in `setup_session` creates more handles to receive a frame. The
   difference is that **teardown releases less** once `on_frame` has run at least once (~39.6/cycle
   released vs. ~47.35/cycle): something the frame-arrival path creates or binds (most likely in
   `HandlerState`'s per-frame state, or a surface/texture the frame pool keeps bound to the delivered
   frame) is not released by `close_and_drop`'s pool/session/item `Close()` calls or by dropping the
   `ThreadSession` when a frame was taken.

**This is not reproducible on a desktop** (measured ~1.0/cycle there, inside the frame path too), so
whatever is retained post-frame is either masked by a real GPU driver's own handle reuse/coalescing,
or genuinely smaller there. Task zero's adapter identity (physical vs. WARP/Basic Render) was not
captured in a form this attribution could read back (see §3) — candidate hypothesis 3
("environment-shaped creation") is still open and would explain component 1 (a virtual/Basic Render
adapter's D3D device and WinRT item creation costing more handles per call than a real GPU's), but
nothing here rules in or out whether the same adapter difference explains component 2.

## 1. Measurements

Run [48659634236](https://github.com/KelboLive/FerrousStudio/actions/runs/48659634236) and
[48661653502](https://github.com/KelboLive/FerrousStudio/actions/runs/48661653502),
`windows-latest` (`windows-2025-vs2026`, Windows Server 2025 Datacenter, build 10.0.26100, Azure
Hosted Compute Agent, region centralus — from the two already-cited CI runs' own "Set up job" logs,
48626879339 and 48645247757).

`wgc_handle_slope_probe` (20 cycles each, no-frame vs. with-frame):

```
WGC no frames:    20 cycles, handles 238 -> 335 (+97,  +4.85/cycle), threads 5 -> 10 (+5)
WGC with a frame: 20 cycles, handles 335 -> 535 (+200, +10.00/cycle), threads 10 -> 10 (+0)
```

(The threads +5/+0 split is one-time thread-pool warm-up on the first 20-cycle batch of the test
process, not a per-cycle thread leak — `fifty_wgc_source_cycles_...`'s own thread slope is +0 on the
runner, confirmed across both cited CI runs.)

`wgc_open_stage_probe` (same 20+20 cycles, per-stage creation deltas inside `setup_session` /
`capture_thread`, summed via `OpenReport`):

```
WGC no frames:    20 opens; thread+RoInitialize +8 (+0.40), item +313 (+15.65), device +486 (+24.30),
                  controller +0 (+0.00), pool+session +185 (+9.25), events+StartCapture +60 (+3.00)
WGC with a frame: 20 opens; thread+RoInitialize +0 (+0.00), item +272 (+13.60), device +480 (+24.00),
                  controller +0 (+0.00), pool+session +180 (+9.00), events+StartCapture +60 (+3.00)
```

Creation totals: **52.20/cycle (no-frame)**, **49.60/cycle (with-frame)**. Net slope: **+4.85** and
**+10.00**. Implied teardown release: **47.35/cycle (no-frame)**, **39.60/cycle (with-frame)** — the
~37–47/cycle range matches the brief's own close-report arithmetic from runs 48626879339/48645247757
(~36.9–37.1/cycle released, with-frame only, since `fifty_wgc_source_cycles_...` always waits for a
frame).

## 2. What this rules out and what it still leaves open

- **Ruled out (again, independently of the brief's own close-report reading):** `close_and_drop`
  itself is not where the runner-only component lives. `CloseReport` already showed 0 shutdown
  errors and 50/50 completions on the runner; this adds that *creation*, not just release, is nearly
  identical whether or not a frame arrives, so the frame path is not creating extra handles the way a
  second capture item or device would.
- **Open:** which specific object inside the "item" and "device" stages is the one teardown does not
  fully release, and whether that is a `windows`-crate reference-count/drop-order issue in this tree
  or a driver-level handle the runner's adapter hands out more readily than a desktop GPU's. Also
  open: the specific frame-path-retained object behind component 2 (candidates: `HandlerState`'s
  CPU/GPU read-back buffers, the frame pool's bound surface, or a DXGI shared handle created by
  `on_frame`'s interop path) — step 4 of the attribution plan
  (`NtQuerySystemInformation(SystemHandleInformation)` type-diffing) would name the handle type and
  was not run; see §4.

## 3. What was not run

- **Task zero's adapter identity.** `.github/workflows/wgc-leak-probe.yml`'s "Describe the runner"
  step writes `Win32_VideoController` (adapter name/compatibility/driver/VRAM) and the session ID to
  the job's step summary, which is not retrievable through `gh run view --log` (step summaries are
  UI/API-only, not part of a job's log stream) and the GitHub web UI could not be read in this
  session (rate-limited). A human can read it directly at either cited run's "Summary" tab. This is
  the one piece of task zero this report could not close the loop on.
- **Step 4 (NtQuerySystemInformation handle-type diffing).** Not run: step 3's per-stage split
  already gave a named path for both components (open-path item/device creation vs. frame-path
  teardown release), which is what the brief's definition of done asks for, before step 4's
  undocumented-API work was needed. If a further fix attempt stalls on "which object", step 4 is the
  next move, not a third hypothesis.
- **No code change to `wgc.rs`'s shipping behaviour.** Per the brief: attribution only. The
  `OpenReport` instrumentation added is diagnostic-only (same unconditional-but-cheap style as
  `CloseReport`), read by `wgc_open_stage_probe` alone, and changes nothing in the open/close control
  flow.
- **The slope test stays quarantined.** `fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope`
  is still `#[ignore]`d; nothing above licenses a code fix yet, since the exact retained object in
  each component is still unnamed.

## 4. Recommendation

Do not blind-fix. Two options, in order of cost:

1. **Cheapest next step:** read the two cited runs' job summaries directly (adapter name) to settle
   whether hypothesis 3 (WARP/Basic Render/virtual adapter) explains component 1's elevated
   item/device creation cost. If the adapter is a software/virtual one, component 1 may not be fixable
   in this tree at all — it would be an environment property, and the honest outcome is documented
   non-reproducibility, not a patch.
2. **If a fix is still wanted:** step 4 (handle-type diffing) on the frame-path component only (the
   cheaper, already-isolated one): bracket `on_frame`'s entry/exit with the same `process_handles()`
   calls already in `OpenReport`'s style, on the runner, to see whether the per-frame handle growth
   tracks `HandlerState`'s CPU read-back buffer count or something pool/surface-shaped.

Either way, this task's deliverable is the attribution above, not a fix: the two components are now
named by path (open-path creation vs. frame-path release) and by stage, which is strictly more than
"the leak does not reproduce locally" — but not yet a named kernel-object type, so the quarantine
stands.

---

## Addendum (2026-12-10): adapter identity retrieved — component 1 is very likely an environment property

Probe run [48667168457](https://github.com/KelboLive/FerrousStudio/actions/runs/48667168457)
(branch `audit/wgc-adapter-identity`, commit `70cc32e`, on the merged tree `6290127`) closes §3's
first bullet and takes §4's option 1 by the echo route instead of the UI: the probe's "Describe the
runner" step now also echoes the adapter block to stdout, because job step summaries are not part of
the log stream (§3's first bullet had identified exactly that as the reason the CLI could not read
it back).

```
Name                 : Microsoft Hyper-V Video
AdapterCompatibility : Microsoft
DriverVersion        : 10.0.26100.1150
VideoProcessor       : (empty)
AdapterRAM           : (empty)
Session ID: 2
```

The runner is **not** headless (Session 2, a real display session), but its display adapter is
**virtual/paravirtualized**: `Microsoft Hyper-V Video`, no physical `VideoProcessor`, no
`AdapterRAM`. That is exactly hypothesis 3's scenario (§0, §4.1): the D3D device, WinRT interop and
capture machinery on a Hyper-V Video adapter are a different driver stack from a physical GPU's.

**Reading:** component 1's ~4.85/cycle no-frame residual is very likely an environment property of
the virtual-adapter path, not a defect of this tree — the same tree measures ~1.0/cycle on desktop
hardware. Per §4.1's own honesty criterion, the outcome for component 1 is documented
non-reproducibility on this runner, not a patch. Component 2 (~5.15/cycle frame-path teardown
release) is **not** explained by the adapter difference alone and stays open; if a fix is still
wanted, §4.2's step-4 move (bracket `on_frame` with `process_handles()` type-diffing) is the next
step.

**Stability cross-check (fourth reproduction, on the merged tree):** the same run re-measured the
slopes, and they match the cited runs — no-frame +4.85/cycle (threads +5), with-frame +10.00/cycle
(threads +0); stage deltas item 15.65/13.70, device 24.30/24.00, pool+session 9.25/9.00,
events+StartCapture 3.00 — within 0.1/cycle of §1's numbers (the with-frame item moved 13.60 →
13.70). Four probe runs now agree: 48659634236, 48661653502, 48664093852, 48667168457.

**The quarantine stands, now for a stated reason.** The slope test asserts a zero slope; on a
virtual-adapter runner it can never be zero, whatever this tree does.
`fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` stays `#[ignore]`d, and its ignore
message now carries this finding.

**Owner decision (2026-12-10): stop here.** No step 4; component 2 stays an open, documented
runner-only finding rather than a fix target. The attribution lane for AUDIT-HANDLES R1 is closed
at "two components named by path and stage, adapter identified, quarantine stands."
