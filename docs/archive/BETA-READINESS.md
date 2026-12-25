# Beta readiness — the honest answer

**Written 2026-12-08.** Scope authority: `CLAUDE.md` and `BETA-RELEASE.md` §1.3 — **the merged P0 set
+ the OBS plugin UI + the accessibility/DPI pass + package/soak**. Projector output, the transitions
GPU mix, scene groups and studio mode's render half are **post-beta and must not gate this release**.

This page does not replace the deep documents. It reconciles them for one question: *what is left?*
The rule it enforces: **a feature is "in" when the code is on the branch; a gate is "done" only when
the evidence exists for the artifact that will ship.** A number from another build, another shell or
another machine is `unmeasured` here, not a pass.

The product changed shell in the 2026-12-08 batch (`REBUILD-PROGRESS.md`): the Qt shell was frozen at
`qt-dogfood-2026-12-08-b2` (`df857c8`) and the classic egui app became the thing we ship
(`tools/package-app.ps1`, `docs/PACKAGING.md`). The release documents written for the Qt preview
(`BETA-RELEASE.md`, `RELEASE-CHECKLIST.md`, `QT-INSTALLER.md`, `ACCEPTANCE.md`'s verify stage) are
historical for this cut. Rows that only exist for the Qt payload are marked out of scope below.

---

## 0. One-screen summary

**20 gates** in the table below:

| state | count |
|---|---:|
| done | **7** |
| done, unverified on hardware | **5** |
| blocked | **1** |
| not started | **5** |
| out of scope | **2** |

**No beta gate is blocked by code except one: the accessibility/DPI pass.** The colour-cue part is
implemented and tested, but the DPI audit found five code-level risks (window minimum in points, the
status bar's missing width guard, Settings' non-scrolling rail, fixed-size secondary windows, VST3
editor scaling) and none has a fix yet; the pass also has twelve `[needs screen]` items. Every other
open gate is evidence, a frozen artifact or an owner decision, not missing code.

**11 gates need the owner at the machine** (the DPI/screen items, NVDA, OBS 30–32, the package rebuild,
clean VM and packaged soak, the freeze/version/note, and the real-TDR row). **0 gates need the second
PC** as a beta-cut gate: the two-machine Link/NVENC run and the hardware matrix gate *claims* (and a
public drop), not this artifact. They are in the measurement debt, not the gate table.

The three blockers are listed in §3; the shortest honest path is: fix the DPI findings, run a
30-minute packaged soak, freeze a commit with a beta version and a release note. Everything else is
verification debt that can be written down in the known-limits page rather than waited on.

---

## 1. How to read the table

| state | means |
|---|---|
| **done** | code on the branch and evidence exists for this cut's artifact (or the gate is a process step that has passed). |
| **done, unverified on hardware** | code and tests exist, but the run that would prove it on the target machine/device has not happened. The exact missing run is in `needs`. |
| **blocked** | a named beta-scope item cannot pass without code that is not written. |
| **not started** | no code or evidence for this cut; the thing is understood, not begun. |
| **out of scope** | not part of this beta (post-beta feature, or a Qt-shell-only step for the frozen shell). |

`needs` is one of: **nothing**, **the owner at the machine**, **the second PC**, **a stream key**,
**NVDA**, **a decision**, **code**.

---

## 2. Gate table

### 2.1 The four scope items

| gate | state | evidence | needs |
|---|---|---|---|
| **The merged P0 set — engine pipeline** (P0-2…P0-6, B1/B3/B4, P1-1…P1-4) | **done** | P0-2 `a2eab59` (1 canvas→slot copy/frame, byte-identical packets); P0-3 `30058a6` (pool 27→13 at 4K, first packet 209 vs 415 ms; sync half only, async off by decision); P0-4 `eaac23d` (4K60 3–8 % CPU, 0 readbacks, 60 fps); P0-5 `f881719` (13.18→3.81 ms/frame, PSNR 44.4 dB); P0-6 `e015379` (tile work 8160→2040, compose GPU −20 %, SSIM 1.00000); render batch `327e93d` (compose only when due, 995 MB/s of fill removed, prefix 8.29 MB→0). `GPU-BUDGET.md` classifies P1-5/P1-7 as rejected; L3's +2 NV12 passes are an accepted, capped trade. | nothing (re-run `pipeline-budget` on the frozen commit) |
| **The merged P0 set — encoder** (NVENC pools/look-ahead, per-output profiles, first-run NVENC) | **done** | `30058a6` (pool 27→13, first packet 209 ms), `b878947` (first-run profile), `3d3cdf3` (session open off the render thread 49–64 ms; NV12 ring 35.6→11.9 MiB at 1080p, 142.4→47.5 MiB at 4K; IDR every 120 frames = 2.000 s measured; probe 96 µs vs 1224 ms). | nothing for this box; the 3900X/2070S NVENC row is debt, not a gate |
| **The merged P0 set — output lifecycle, recovery, bounded stop/quit** | **done** | `39fdcf4` (four 20 s recordings: container 20.68 / video 20.58 / audio 20.65 s, drift −94…−46 ms, 0 drops; stall watchdog 5.02 s; replay 1.96→0.77 s, 770→26 MB; disk-full leaves a playable 12.03 s file; MP4 fragmented); `bc6b21f` (stop flush 12 held + 2 in flight, 1 s bound; quit 17.5 s vs ~51 s); PLUGIN-ISOLATION M3 (recovery 1.46/2.57 s, `(recovered).mkv`, join 380 frames / 12.71 s, originals byte-identical). | nothing (the packaged soak is the separate gate below) |
| **The merged P0 set — GPU device loss** | **done, unverified on hardware** | detection/rebuild/output survival committed (`9b30ab7`..`35a2f1e`); e2e with forced loss and `FERROUS_FORCE_DEVICE_LOSS`; batch `c30bf9b` folds the preview fix. **No real TDR has ever happened on this machine.** | the owner at the machine (a real driver reset/GPU loss) |
| **The merged P0 set — bundled FFmpeg, pre-flight, Start gate** | **done** | pinned GPL `ffmpeg.exe` staged and run by `package-app.ps1`; `ffmpeg -version` names `N-129398-gbfce5ca571`; the package's process-tree check proves the packaged copy is the one the app spawns (`PACKAGING.md`, recorded 2026-12-08); KI-15's launch/Start gap is documented, not claimed fixed. | nothing (rebuild on the frozen commit) |
| **The merged P0 set — app parity** (persistence, scenes/sources/properties, per-source audio, hotkeys, remote) | **done** | the classic app is the mature shell: 399 app tests pass on this tree (2026-12-08), and 1.1.6 shipped from it. Persistence, the full source catalog, per-source audio, hotkeys and the 36-request remote are the paths the 1.1.x users already run. | nothing |
| **OBS plugin UI** (classic shell: Add Source entry, plugin type picker, plugin property form, import hand-off) | **done, unverified on hardware** | `app/src/obs_ui.rs` (background type listing, per-plugin form from the host's property list), `obs_import.rs`, Add Source catalog; PLUGIN-ISOLATION M1/M3. The only recorded exercise is the stand-in host (`obs_recovery_e2e`); KI-19/KI-30 name the real-OBS gap. The Qt form lane (`OBS-PLUGIN-UI.md`) is frozen with the Qt shell and is not this gate. | the owner at the machine + OBS Studio 30–32 (the live host, a real property tree, one crash/Retry) |
| **OBS plugin host isolation** (crash recovery, bounded retries, no orphans) | **done, unverified on hardware** | PLUGIN-ISOLATION M1: kill ×3 gives 0.71/1.26/2.26 s replacements, picture held 71/124/223 samples with 0 missing, record 1→19→57→126 and stream 1→18→56→125 kept advancing, 5 restarts in 17.6 s then Failed, 14 hosts / 0 orphans. M3: recovered segments + join. **Stand-in host only; no real libobs.** | the owner at the machine + OBS 30–32 (`Stop-Process` the host ×3 during stream+record) |
| **Accessibility — non-colour cues and accessible names** | **done, unverified on hardware** | `docs/archive/UI-A11Y.md`: 39 cues audited, 9 fixed (status-bar deferred mode, five stats bars, other encoders, GPU clock, recording-left, audio buffer, perf total/stage, preflight glyphs), each with a word/glyph plus a `WidgetInfo` name; tests `the_status_bar_says_when_a_mode_change_is_deferred`, `bar_thresholds_have_words`, `audio_buffer_says_high`, `the_gpu_rows_say_what_is_wrong`, `performance_cards_say_high`, `preflight_cues_carry_a_word`. | NVDA (announcement order and no double-read, per the doc's `[needs NVDA]`) |
| **Accessibility/DPI pass — DPI/zoom** | **blocked** | `docs/archive/UI-DPI.md` is an audit (code reading only, 2026-12-08), not a fix: 12 `[needs screen]` items and 5 code risks — (1) the 960×600-point minimum becomes 1440×900 px at 150 %, larger than a 1280×800 screen; (2) `ui_scale` can exceed the floor and the restore re-sends 1440×860 *points*; (3) the status bar has no width guard and clips at 853 pt with a live stream; (4) Settings' rail does not scroll and the dialog cannot fit at `ui_scale 2.0`; (5) fixed-size secondary windows (projector/Add Source) exceed a 150 % screen. | **code** + the owner at a 125/150 % screen |
| **Accessibility — screen reader, keyboard, contrast, 4K/mixed DPI** | **not started** | UI-A11Y's residual list marks the read order, stat-row double-read, preflight glyph and perf-stage glyph `[needs NVDA]`; UI-DPI's twelve screen items are unshot. The Qt shell had a 140-stop/0-unnamed verify; the classic app has no equivalent scripted pass. | NVDA + the owner at the machine (high contrast, 4K@100 %, mixed DPI) |
| **Package — portable zip of the classic app** | **done, unverified on hardware** | `PACKAGING.md` recorded run 2026-12-08 on 1.1.6: `dist\FerrousStudio-1.1.6-portable-win64.zip` 163.2 MiB; extracted and launched; window "Ferrous Studio"; packaged `ffmpeg.exe` found and spawned by child-process path; `[startup] process->window 405 ms`; WM_CLOSE exit 0; extracted tree and real `%APPDATA%`/`%LOCALAPPDATA%` byte-identical. It is **not** on the beta commit and not on target hardware. | the owner at the machine (rebuild on the frozen beta commit) + a clean VM for the next row |
| **Package — clean-machine extract and run** | **not started** | PACKAGING's "A clean-VM install still has to prove" list: no developer tools, no VC++ redist, WebView2 absence, OBS absence, GPU matrix, Defender scan, vcam registration, profile writes. No clean-VM run exists. | the owner at the machine (a clean Windows 10/11 VM or second PC) |
| **Soak — 30-minute packaged A/V, and the 2-hour run** | **not started** | `tools/soak-app.ps1` exists and is retargeted to `ferrous.exe`; ACCEPTANCE's `soak-app` stage defines the 30-minute gate. The 2026-12-08 package run was a launch check, not a soak. The only 30-minute A/V PASS is the 2026-12-04 Qt artifact (`7353/7353` frames, A/V 0.081 s) — a different shell, not evidence. REBUILD's owed list names the 2-hour packaged soak. | the owner at the machine (30 min now, 2 h for the release) |
| **Source gates — workspace tests, clippy, fmt** | **done** | 399 app tests pass on this tree (2026-12-08); the batch's lanes each carry their test counts. The freeze gate is `cargo test --workspace`, `clippy --workspace -D warnings`, `fmt --check`; re-run on the frozen commit. | nothing today; the owner re-runs at freeze |
| **GPU budget / pipeline budget** | **done** | `pipeline-budget.ps1` PASS in six scenes per the batch; `GPU-BUDGET.md` binding; L3's regression is an accepted capped trade (`heavy/nv12PassesPerFrame` ≤ 2), P1-7 is rejected (and is post-beta, §3c). | nothing (re-run on the frozen commit) |
| **Freeze, version, hashes, signing** | **not started** | tree is dirty (uncommitted lanes: audio notices, drag override, a11y cues, the Link batch, docs); `Cargo.toml` is 1.1.6; no beta version string; `dist\SHA256SUMS` exists only for the 1.1.6 zip. Signing is optional per `SIGNING.md`; no decision for this cut. | a decision (version/signing) + the owner at the machine (freeze and hash the artifacts) |
| **Release note and known-issues page** | **not started** | `BETA-NOTES.md` and `KNOWN-ISSUES.md` describe the **Qt** preview; no classic-app beta note exists. The scope-honesty gate (`BETA-SCOPE.md` "Definition of done" #8) needs the note to match the shipped classic build. | the owner at the machine + a decision on the wording |
| **Installer** | **out of scope** | `PACKAGING.md`: the classic path has **no installer yet**; the deliverable is the portable zip. The Qt Setup (`FerrousQt.iss`) is frozen with its shell. | a decision if the beta must be installable; otherwise nothing |
| **Qt-shell release gates** (Qt CI, 52-file payload, Qt `--verify`, Setup, clean-VM Qt install) | **out of scope** | the Qt shell is frozen at `df857c8`; `BETA-RELEASE.md`, `RELEASE-CHECKLIST.md`, `QT-INSTALLER.md`, `QT-PACKAGING.md`, `ACCEPTANCE.md`'s verify/package stages belong to it. | nothing |

### 2.2 Ships in this beta, not a scope gate

These are product features with the beta, but they are not one of the four scope items; a red number
here is written in the release note, not held as a beta blocker.

| item | state | evidence / gap |
|---|---|---|
| Ferrous Link | done on loopback, **no real-network number ever** | `d788287` (socket pin gone: 0.27–0.44 s parked → 4.4 ms; dead transport at 1.5 s; orderer 1 s bound; adaptive ring 32→5, 273→57 MB); AUDIT-LINK-FULL §2. Two-machine matrix **unmeasured**; 30-min Link soak **unmeasured**; receiver memory with a Link **unmeasured**. |
| TikTok LIVE | works, live room unproven | docks + bridge; a real sign-in/create/Go Live/end run is owed (KI/D4). |
| Soundboard | plays through SNDBRD; audible/ducking unproven | playback documented; no recorded listening run. |
| VST3 | hosted/editable, routes no audio | documented limit (KI-13), not a bug. |
| Studio mode | in the tree, render half post-beta | `STUDIO-MODE.md`; P1, not P0. |
| Programme/source projector windows | in the tree, post-beta | `PROJECTOR-OUTPUT.md`; per-scene/grid targets post-beta. |
| Startup/idle budget | idle done; launch over target | idle 4.84 %→0.01–0.07 % (preview off), static preview 9.84 %→0.14 % (`1672b2b`); packaged launch `process->window 405 ms` vs the <300 ms target (`STARTUP-UI-BUDGET.md`), cold/warm unseparated. |
| Remote control | 36 requests, ws:// only | `REMOTE-PROTOCOL.md`; no Studio Mode request types by design. |

---

## 3. The three lists

### (a) What would block a beta

1. **The accessibility/DPI pass.** The only code blocker. The colour-cue work is in and tested; the
   DPI audit's five code risks are not fixed, and the pass needs a screen. `UI-DPI.md` predicts the
   status bar clips mid-word at 853 pt with a live stream; that is a beta-grade defect, not polish.
2. **A 30-minute packaged A/V soak on the classic build.** The package's launch check is not a soak;
   the only 30-minute PASS is the old Qt artifact. 30 minutes now, 2 hours for the release.
3. **A frozen beta artifact.** The tree is dirty, the version is 1.1.6, and there is no classic beta
   release note or hashes. A beta cannot be cut from a dirty tree or announced with the Qt notes.

### (b) What would make a beta embarrassing, but not block it

- **Link with no real-network number.** Every Link number in the repo is loopback, one clock, no NIC.
  A beta that markets low-latency Link without a two-machine number is claiming something unmeasured.
- **OBS plugin sources against a real OBS 30–32.** The code and the stand-in-host recovery are in;
  a real host, a real property tree and a real crash/Retry have not been run.
- **A real stream key.** Loopback proves handshake/mux/flush, not service auth, TLS, CDN rules or
  internet delivery.
- **A clean-VM extract-and-run.** The local extract-and-run is not a clean machine; WebView2, Defender,
  no-VC++ and profile writes are unproven.
- **The hardware matrix** (Windows 10, AMD/Intel, 4K, camera, real OBS, a vcam consumer). Every
  unrun row is untested until then.
- **A real TDR.** Only forced device loss has been exercised.
- **The 3900X / RTX 2070S numbers** (NVENC, decode, receiver memory). The loopback numbers are from a
  faster CPU doing both ends.
- **NVDA/Narrator, high contrast, 4K@100 %, mixed DPI** beyond the colour-cue tests.
- **TikTok a live room, the soundboard audibly, the limiter audibly, the cursor probe on a static
  desktop.** Each is a five-minute check that has not been recorded.
- **Startup: 405 ms to a window vs the 300 ms target.** Not a beta gate (`STARTUP-UI-BUDGET.md` is a
  budget, not the scope sentence), but it will be noticed.

### (c) Explicitly post-beta — must not be raised again in a beta review

- **Projector output** in the per-scene and multiview-grid target sense (programme/source windows may
  be present; they are not gates).
- **The transitions GPU mix pass** (implemented; `GPU-BUDGET.md` P1-7 is rejected; owner
  reclassification pending; CPU transitions are the shipping path).
- **Scene groups** (design only).
- **Studio mode's render half** (present and verified in the tree; not a gate).
- **The multiview live grid** (N-up tiles; configuration/schematic only).
- **HDR / 10-bit** (SDR 8-bit by decision).
- **The signed update channel** (the unsigned GitHub check is what ships; the signed manifest has no
  published key/URL).
- **M4 shared-texture OBS plugin frames** (PLUGIN-ISOLATION M4, design only).
- **Qt shell deliverables** (installer, Qt CI, Qt payload, Qt OBS form polish) — the shell is frozen.

If a gate is red for one of these, the answer is "not in this cut", not "delay the beta".

---

## 4. Measurement debt

Every claim below is currently `unmeasured` in the sense that matters (or measured on the wrong
machine/shell). Cite the command that would settle it and what it needs. **The Link row is first
because no Link number in this repository has ever come from a real network.**

The list is the claims a beta note would make. A claim not listed here, and not cited elsewhere as
measured with a machine/date, is `unmeasured` by default — do not infer a pass from its absence.

| # | claim / number | why it is not evidence | command that settles it | needs |
|---|---|---|---|---|
| 1 | **Link latency, loss, buffering, reconnect on a real network** | every number is loopback, one clock, no NIC (`AUDIT-LINK-FULL.md` §0.2, §0.3); §0.2 says the app soaks have `links: []` | `pwsh -File tools/link-pair.ps1` (the two-machine matrix) or `link_soak.exe --role sender/receiver` on both PCs, 10 min, 1080p60 q85; repeat at 40 Mbps and over Wi-Fi | **the second PC**, a NIC/firewall, an owner |
| 2 | Link receiver memory with a Link, 30 min / 2 h | no app soak has ever had a Link source; the 2-minute rule leaves it UNMEASURED (`RESULTS-PERF-BATCH.md:47`) | `pwsh -File tools/soak-link.ps1 -Minutes 30 -Keep` then 120 | the owner at the machine (+ second PC for the 2 h shape) |
| 3 | Link decode/CPU on the 3900X | 11.04 ms p50 was the sender's own cores with 16 encoders (`REPORT.md:118`) | `codec_stages` + `link_soak` on the receiver PC | **the second PC** |
| 4 | GPU-resident Link frames on the 2070S (L9/C8) | the harness has no `--gpu-frames`; `latest_frame()` disables GPU frames; never measured on any machine | add the harness flag (decision/code), then `link_gpu_bench`/`link_soak` with the flag on/off | **the second PC** + a tool change |
| 5 | The Link q92 default (L11) | every measured run is q85; the harness cannot express 92 | add `jpeg92`/`--quality` (tool), then `link_bench -- jpeg92 30 1920x1080 60` | a decision (tool change) |
| 6 | Two-machine NVENC/2070S encode and decode | measured on the 4070 Ti SUPER only | the pair runs in `docs/LINK-PAIR.md` | **the second PC** |
| 7 | Link 4:4:4 and scaled-link pictures on the receiving PC | the GPU path's picture was measured on the sender; the receiver's decoded 4:4:4 picture and the pair's bandwidth were not | link-pair.ps1 row 2 (scaled link) and row 5 (4:4:4), 10 min each | **the second PC** |
| 8 | Link audio drift and A/V offset over 30 minutes | the drift arithmetic is tested; the two clocks have never run against each other; the A/V offset is a proxy in link_soak, not a recorded clip | link_soak both roles for 30 min; plot udio_buffer_ms/udio_drift_ppm; then the recorded-clip check in docs/archive/wip/link-soak/CHECKLIST.md | **the second PC** + an owner with a recorded clip |
| 9 | Real-service ingest | loopback listener only; no service auth/TLS/CDN | a 10-minute throwaway key in Settings → Stream; watch the dashboard and the file | **a stream key** |
| 10 | Clean-machine extract/run and coexistence | only the local extract-and-run; no clean VM, no classic-vs-Qt coexistence | `package-app.ps1`, then the PACKAGING §"clean VM" list on a fresh Windows 10/11 | the owner at the machine / a clean VM |
| 11 | NVDA/Narrator, high contrast, 4K@100 %, mixed DPI | UI-A11Y marks the read order and glyphs `[needs NVDA]`; UI-DPI has 12 `[needs screen]` items, unshot | the UI-DPI §5.3 checklist + UI-A11Y `[needs NVDA]` list | **NVDA** + the owner at a 125/150 % screen |
| 12 | DPI/zoom at 100–225 % (window floor, status bar, Settings, projector, VST3) | UI-DPI is code reading; no fix, no capture | UI-DPI H2/H7/H10 headless tests + the twelve screen items | **code** + the owner at the machine |
| 13 | Hardware matrix (Win10, AMD/Intel, 4K, camera, OBS, vcam consumer) | only this box; rows in `SUPPORTED-CONFIGURATIONS.md` are untested | `docs/VALIDATION.md` blocks 1–8; `hardware-report.ps1` | the owner at the machine / **the second PC** |
| 14 | Real TDR / GPU-loss recovery | only `FERROUS_FORCE_DEVICE_LOSS`; no real driver reset | force a driver reset (or a real GPU hang) during record+stream; read events and the recovered file | the owner at the machine |
| 15 | 30-minute packaged A/V soak (and 2 h) | no classic packaged soak; the only PASS is the 2026-12-04 Qt artifact | `pwsh -File tools/soak-app.ps1 -Minutes 30 -Exe <packaged ferrous.exe> -Keep`, then 120 | the owner at the machine |
| 16 | OBS plugin sources with a real OBS 30–32 | stand-in host only; the manual `Stop-Process` check was never run with libobs | install OBS 30–32, add one plugin source, start stream+record, kill the host ×3, read `source_info` and the file | the owner at the machine + OBS |
| 17 | TikTok LIVE room | no live room run; provider-limited 6-digit flow | sign in, create the room, Go Live, end it | a TikTok account / live access |
| 18 | Soundboard audibility and ducking; the limiter audibly | the soak proves the mix reaches the file, not the speakers | play a pad through a real device; compare the recording | the owner at the machine + audio device |
| 19 | Cursor probe on a static desktop | unmeasurable while this app animates the captured screen | a static desktop + `CURSOR-OVERLAY.md` probe | the owner at the machine |
| 20 | Startup cold/warm on the packaged build | the one number (405 ms) is not split cold/warm and is over the 300 ms target | `FERROUS_STARTUP_LOG=1` on cold and warm launches; compare the `[startup]` marks | the owner at the machine |
| 21 | The classic app has no scripted `--verify` equivalent | `ACCEPTANCE.md`'s verify stage launches `ferrous_qt.exe`; the classic shell has unit tests, a package launch check and `soak-app`, not a full UI/verify suite | decision: port the verify harness or accept the unit+soak gate | a decision (tooling) |

A gate is not "green" because a number exists somewhere: a number from the Qt shell, a dev build, a
different GPU or a loopback pair is a `RECORDED`/`PARTIAL` artifact, not this cut's evidence
(`RELEASE-CHECKLIST.md`'s own tag definitions).

---

## 5. What is actually left, in one paragraph

Fix the DPI findings (the only code blocker) and have the owner look at 125/150 %, then run a
30-minute packaged soak on the classic build, then freeze a commit, bump the version, package and
hash it, and write the classic release note from this page. In parallel, the evidence that does not
gate the artifact — one real Link pair, one real stream key, one clean VM, OBS 30–32, NVDA, the
hardware matrix and a real TDR — should be collected and quoted as `measured` or left in the
known-limits page. Do not let any §3(c) item into a beta review.
