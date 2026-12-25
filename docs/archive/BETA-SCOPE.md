# Beta scope: what is in, what is partial, what is not a gate

**Written 2026-12-07.** This reconciles the owner's beta scope — recorded in
[`BETA-RELEASE.md`](BETA-RELEASE.md) §1.2 on 2026-12-04 as *the merged P0 set + the OBS plugin UI +
the accessibility/DPI pass + package/soak* — with what is actually in the tree. It is the scope
authority for the release note and for `RELEASE-CHECKLIST.md` Phase 0.5.

> **Status (2026-12-09): the Qt half of this scope is gone.** The Qt shell was frozen at
> `qt-dogfood-2026-12-08-b2` (`df857c8`) and removed from the tree on `cleanup/remove-qt`
> (`baabbad`); the classic egui app is the product. The rows whose evidence is a Qt path or a
> `--verify` case (7, 17, and 27–32 among them) describe that frozen build and are historical. The
> record is the tag; the current release documents are [`BETA-NOTES.md`](BETA-NOTES.md) and
> [`BETA-READINESS.md`](BETA-READINESS.md). The scope rule below — post-beta features must not gate
> the release — still holds.

The rule this page enforces: **the post-beta features must not gate the release.** They may be present
in the build (several are), but no gate, no hash and no sign-off line may depend on them, and the
release note may describe only what the tree does.

**States.** **In** — implemented and gated on the current tree; the owed column is the evidence still
missing for the *frozen packaged* build, not missing code. **Partial** — implemented but a stated part
is unproven. **Post-beta** — explicitly outside the beta scope; must not gate. **Owed** — evidence
only; the feature is not in question.

| # | Scope item | State | Evidence | Still owed |
|---|---|---|---|---|
| 1 | Engine lifecycle, event pump, async start, shared-texture preview | In | `c07e209`, `c947d08`; `REBUILD-PROGRESS.md` "Qt shell"; `--verify` | Re-run `--verify` on the frozen packaged payload |
| 2 | Pipeline P0-2…P0-6, B1/B3/B4, P1-1…P1-4 (sessions, shared NV12 ring, damage tiles, static atlas, output-res compose, fused scaling/filters) | In | `REBUILD-PROGRESS.md` "Done / Pipeline"; `GPU-BUDGET.md`; `PIPELINE-BUDGET.md` | Hardware matrix rows; P1-5 and P1-7 stay rejected under `GPU-BUDGET.md` |
| 3 | NVENC pools/look-ahead, per-output profiles, first-run NVENC profile | In | P0-3 (`30058a6`), P2-1 (`b878947`), F-13 | 2070S numbers (see #38) |
| 4 | Output lifecycle and recovery (stop completion, bytes, cancellable starts, M3 segment recovery) | In | `cddb59c`, `30e6dea`, F-02 | Packaged soak |
| 5 | GPU device-loss detection, rebuild, output survival | In | F-11, `device_loss_output_e2e.rs` | A real TDR (only forced loss has been tested) |
| 6 | Bundled FFmpeg, launch pre-flight, Start gate | In | KI-15, `eb26560`, `2ff262c` | Packaged evidence for the frozen payload (5.1) |
| 7 | Qt persistence, atomic profile store, first-run migration | In | F-09, `af60515`, `DESIGN-PERSISTENCE.md` | Frozen-payload rerun |
| 8 | Scenes/sources/properties from the engine catalog (18 kinds) with pickers | In | F-10, `feat/source-editor`, `DESIGN-SOURCE-EDITOR.md` | A real camera row in the hardware matrix |
| 9 | Nested scenes and clones | In | `4947bb5` | — |
| 10 | Transitions: eight kinds, collection default, per-scene override | In | `6e0ae14`, `DESIGN-TRANSITIONS.md` | — (the blend path on the GPU compositor is the GPU mix, row 34) |
| 11 | Controls: record, stream, replay, virtual camera as queued lifecycle with real completion | In | F-02, `01aa5e0` | vcam consumer row (see #42) |
| 12 | Mixer: channels, faders, mute, global solo, master, devices, loudness | In | F-06, `6fe952c`, `39c8913`; loudness verdict `51a4c73` | Loudness is per track by design (KI-11) |
| 13 | Audio master monitor and brickwall limiter | In | L2 (`FINISH-QUEUE.md`: 52 audio tests, FFI tests, header check; mix tick 20.6 µs) | An audible check of the limiter on a real output device — the soak proves the mix reaches the file, not the speakers |
| 14 | Vertical canvas: 9:16 placements, live shared-ring preview, H\|V switch, vertical destinations, companion recording | In | `776cd2a`, `f536e7f`, `feat/vertical-record`, vertical rows in `REBUILD-PROGRESS.md` | — (a vertical-first workspace is out of scope) |
| 15 | Ferrous Link: sender/receiver panels, JPEG/lossless/hardware, quality, idle-hold, stale-job drop | **Partial** | F-12, `53a2aea`/`098726c`, `64dce9a`; C4/C5 measured on one host | The two-machine run (#38) |
| 16 | Remote control (obs-websocket v5, 36 requests) and global hotkeys | In | `2d4deb3`, `ff220f5`, `1daf3a8` | `ws://` only and no Studio Mode request types, by design (KI-17/KI-18) |
| 17 | UI: 16 docks, layout save/restore/reset, three themes, a11y pass | In | wave 1–3 (`5b57802`…`6df4892`), `7419014`, `a11y/pass` | Frozen-payload captions |
| 18 | OBS import, diagnostics, report-a-problem, tray, drag-and-drop, paste image | In | `2676aa5`, `a6ece0a`, `162c93c`, `e104c9d` | — |
| 19 | TikTok LIVE and chat docks | **Partial** | `0e3057c`, `3fd7f05`, `tiktokbridge.cpp` | A live room run (sign-in, create, Go Live, end); the 6-digit flow is provider-limited (D4) |
| 20 | Soundboard playback through the mixer | **Partial** | L11, `SOUNDBOARD-PLAYBACK.md`; `DOGFOODING.md` §2.10 | An audible run, ducking and format coverage |
| 21 | VST3 dock and embedded editor | In | `5377228` | Routes no audio; documented, not owed (KI-13) |
| 22 | Direct canvas editing, 16:9 and 9:16 | In | L10, `CANVAS-EDITING.md`; smoke 438–447 | — |
| 23 | Studio Mode (preview/programme pair, Fade take) | In | L1, `STUDIO-MODE.md`; `studio-mode-1440x725.png` | **Owner scope label** (see below); live `gpu-probe` on/off series |
| 24 | Programme and source projector **windows** | **Partial** | L7/L12/L14, `PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`; verify 165–168, 446–447 | A real second display, fullscreen/Esc and unplug; **owner scope label** |
| 25 | OBS plugin UI: Add Source entry, picker, generated property form, import hand-off | In | L5, `OBS-PLUGIN-UI.md`, F-10 | A real OBS Studio 30–32 run (KI-30; tracked as evidence row 42) |
| 26 | Accessibility/DPI pass: text size 100–225 %, window clamping, keyboard reorder, names/roles, contrast, focus | In | `a11y/pass`, `A11Y-DPI-PASS.md`, `A11Y-GAPS.md`; 140 stops / 0 unnamed; contrast ≥ 4.5:1 | NVDA/Narrator, high contrast, 4K@100 %, mixed DPI (#41) |
| 27 | Payload manifest, parity, compile-time guard, audit | In | `payload.manifest.json`, `check-payload-parity.ps1` (52 files / 15 FFI DLLs / 13 licences) | Re-run on the frozen payload |
| 28 | Installer: per-user default, shortcuts, vcam task, uninstall choices, recordings never removed | **Partial** | `QT-INSTALLER.md` (2026-12-07 compile + install/uninstall, exit 0) | A Setup built from the **pinned** payload; the non-elevated clean-VM path; the opt-in vcam and 1903 patches (D7/D10); coexistence |
| 29 | Package + launch smoke | In | `package-dogfood.log`; `DOGFOOD-BUILD.md` | Frozen-payload rerun |
| 30 | 30-minute packaged A/V soak | **Partial** | L9: 7353/7353 frames, A/V 0.081 s, GPU mean 3.1 % | The soak on the **packaged frozen** build (6.2) |
| 31 | CI: build, package, payload parity, deploy check | **Partial** | `QT-CI.md`, `qt.yml` | Green on the frozen commit |
| 32 | Version, naming, signing, hashes | **Partial** | D1/D3; `SIGNING.md` "Evidence (2026-12-07)" — cert + sign/verify proven on temporary copies | Apply `1.2.0-beta.1` and the `.iss` identity; run `package-qt.ps1 -Sign` end to end and sign the Setup; the files in `target\qt-package` still verify **NotSigned**; `SHA256SUMS` |
| 33 | Per-scene and multiview-grid projector **targets** | **Post-beta** | `DESIGN-PROJECTOR.md` §5, `MULTIVIEW-DESIGN.md`; engine has config only | Design/implementation; must not gate |
| 34 | Transitions **GPU mix pass** | **Post-beta** (present in tree) | `TRANSITIONS-GPU.md`, L6 (3.00 passes / 1.00 read-back) | Owner reclassification pending: `GPU-BUDGET.md` P1-7 now records the counters and the missing per-engine `gpu-probe` series, and is not approved |
| 35 | Scene groups | **Post-beta** | `DESIGN-SCENE-GROUPS.md` only | Implementation; must not gate |
| 36 | Studio Mode **render half** | **Post-beta** (present in tree) | `PLAN-STUDIO-RENDER.md`, `STUDIO-MODE.md`, `1016299` | Live `gpu-probe`; the label is the open item, not the code |
| 37 | Multiview **live grid** (N-up tiles) | **Post-beta** | `MULTIVIEW-DESIGN.md`; T0 is the recommended first tier | Engine pass + QML tile item; measurement of tier (a)/(b) |
| 38 | Two-machine Link + NVENC (3900X / RTX 2070 SUPER) | **Owed (evidence)** | `RELEASE-CHECKLIST.md` §6.6; one-host C4/C5 only | The whole pair run |
| 39 | Real-service ingest (one 10-minute throwaway key) | **Owed (evidence)** | §2.6; loopback proven only | The service ingest and its dashboard note |
| 40 | Clean-VM install/launch/uninstall + coexistence | **Owed (evidence)** | `QT-INSTALLER.md` "What a clean VM must still prove" | Items 1–10 on a clean VM |
| 41 | NVDA/Narrator, high contrast, 4K@100 %, mixed DPI | **Owed (evidence)** | §6.5, KI-26, `VALIDATION.md` | The owner a11y run |
| 42 | Hardware matrix: Windows 10, AMD/Intel GPUs, 4K, HDR, camera, real OBS, vcam consumer | **Owed (evidence)** | §6.6, `SUPPORTED-CONFIGURATIONS.md` | Every unrun row, marked untested until then |
| 43 | Signed update channel (manifest + key) | **Owed (evidence)** | D8, `UPDATE-CHANNEL.md` | Key, published manifest, verify cases; not a beta gate |

## The post-beta features, explicitly

The owner's 2026-12-04 note and `CLAUDE.md` name four things as post-beta. Their current state differs,
and the difference is the scope question this page exists to settle:

1. **Projector output** — *partly present*. Programme and source projector windows are implemented,
   integrated and gated (L7/L12/L14). What remains post-beta is the **per-scene and multiview-grid
   target set** (row 33), which needs the per-scene ring work in `DESIGN-PROJECTOR.md` §5. The release
   note therefore describes programme and source projectors and puts scene/grid targets under "not
   yet".
2. **Transitions GPU mix pass** — *present*, and in direct tension with `GPU-BUDGET.md`: P1-7 is in the
   **rejected** table ("keep CPU transitions"), while `TRANSITIONS-GPU.md` and L6 report it implemented
   with the counters pinned and `pipeline-budget` passing. This needs an owner decision, not a docs
   edit. Until it has one, the release note claims only the eight transition kinds, not the GPU mix.
3. **Scene groups** — *design only* (`DESIGN-SCENE-GROUPS.md`). Nothing to ship; nothing to gate.
4. **Studio Mode's render half** — *present and verified* (L1, `studio-mode-1440x725.png`), with the
   live `gpu-probe` series owed. Like (1) and (2), the label is stale rather than the code being
   absent.

**Consequence for the gate list:** none of these four appears in "Definition of done" below. If the
owner keeps the 2026-12-04 label, delete the studio and projector sentences from the release note (they
are the ones that depend on it); if the owner lifts it, the note stands and the `gpu-probe` series
becomes evidence, not a gate.

## Definition of done for the beta

Every line points at the document that owns the procedure. A gate is green only with its evidence in
the tree; "it passed earlier" is not green.

1. **A frozen, clean commit.** `git status --porcelain` empty; branch, SHA and timestamp recorded; no
   tag pushed. [`RELEASE-CHECKLIST.md`](../RELEASE-CHECKLIST.md) 0.1, 0.3.
2. **One version everywhere.** `Cargo.toml`, `ISCC /DAppVersion`, the zip and Setup names all read
   `1.2.0-beta.1`; the Add/Remove display name carries "(Preview Build)". §7.1–7.2, D3.
3. **Source gates.** `cargo test --workspace`, clippy `-D warnings`, fmt, FFI header parity. Phase 1.
4. **Engine and performance evidence.** `pipeline-budget.ps1` exit 0 on all six scenes; the render
   matrix; no regression against the recorded baseline. Phase 2.3, [`PIPELINE-BUDGET.md`](../PIPELINE-BUDGET.md).
5. **The full scripted evidence run on the packaged frozen build.** `--verify`, not a smoke subset.
   Phase 2.1.
6. **A 30-minute A/V soak on the packaged build.** Phase 6.2, `VALIDATION.md`.
7. **The installer built from the frozen payload, then a clean-VM run:** per-user install with no
   elevation, launch from the shortcut, uninstall with `/CLEAN=1` and without, recordings and the
   classic app's data intact, coexistence with the egui install, the opt-in vcam path. Phase 4,
   `QT-INSTALLER.md` (removed with the Qt shell).
8. **The scope is honest.** The release note matches this page: no post-beta feature promised, every
   limitation present, no number that is not in a doc. §9.1–9.3.
9. **Hashes and signing.** `SHA256SUMS` for zip and Setup, recomputed after signing; the self-signed
   verify passes; the warning text and hash are in the note. §7.3–7.4, [`SIGNING.md`](../SIGNING.md).
10. **Licence payload present and the source offer decided.** Phase 8,
    `QT-LICENSING.md` (removed with the Qt shell) §5.
11. **Owner sign-off on the exact file list.** Phase 10, D2.

**Publishing gates, beyond cutting the beta** (D2): the two-machine Link/NVENC run (#38), the
real-service ingest (#39), the licence source offer (gate 10 above) and the owner's written approval.
Those gate a *public drop*, not the internal beta cut. The a11y and hardware rows (#41–#43) gate the
claims the note makes, not the artifact.

**Never a gate:** rows 33–37 (projector targets, transitions GPU mix, scene groups, studio render half,
multiview grid). If a gate is red for one of them, the answer is "not in this cut", not "delay the
release".

## Owner decisions this reconciliation needs

Named, not taken here:

1. **The 2026-12-04 post-beta label** on studio mode, projector windows and the transitions GPU mix.
   They are in the tree and (for studio and projectors) gated. Lift the label and re-verify the
   packaged build, or keep them out of the release note. The draft note currently describes studio
   mode and programme/source projectors and omits the GPU-mix internals.
2. **The transitions GPU mix against `GPU-BUDGET.md`.** P1-7 is listed as *rejected*, and the rule
   allows a GPU-busier change only when it removes more work than it adds, proven. `TRANSITIONS-GPU.md`
   argues that (three passes replace two read-backs, a CPU blend, an upload and a re-compose) and
   `pipeline-budget` passes; the row now records "implemented, reclassification pending" but is still
   not approved, because the counters cover read-backs/CPU round-trips, not per-engine GPU usage. Decide
   with the four-state `gpu-probe` series: approve, or revert to the CPU path.
3. **The installer patches the note already assumes:** vcam opt-in (D7), `MinVersion=10.0.18362` (D10),
   the `1.2.0-beta.1` identity (D3), and the signing run on the frozen payload (D1: the certificate
   and the pipeline are proven in `SIGNING.md`; `package-qt.ps1 -Sign` has not been run end to end and
   the current staged files verify NotSigned). Until they land, the note's install section is ahead of
   the artifact.

## Doc conflicts this reconciliation found — and their state

These were stale statements, not disagreements of fact. The ones marked **fixed 2026-12-07** were
corrected in their own documents in the same pass; the last row is still an owner decision.

| Document | Was | Now |
|---|---|---|
| `KNOWN-ISSUES.md` KI-01 | "the P1-6 auxiliary renderer and projector window do not exist" | **Fixed.** Projector windows exist and pass verify 165-168/446-447; the grid and per-scene targets are unproven/missing |
| `KNOWN-ISSUES.md` KI-03 | "Studio Mode and the GPU transition mix pass are not" | **Fixed.** Canvas editing, Studio Mode and the GPU mix are described as shipped; the unproven `gpu-probe` series is what remains |
| `KNOWN-ISSUES.md` KI-14 | "The Soundboard plays no audio" | **Fixed.** It mixes through SNDBRD; audibility and ducking are named as unverified |
| `KNOWN-ISSUES.md` KI-25 | the exe/DLLs/Setup "carry an Authenticode signature" | **Fixed.** The pipeline is proven on temporary copies; the staged payload verifies NotSigned |
| `REBUILD-PROGRESS.md` line 42 | "Soundboard (stub audio)" | **Fixed.** Pads play through the SNDBRD strip |
| `REBUILD-PROGRESS.md` line 167 | "P1-6 multiview/projector renderer" still missing | **Fixed.** Projector windows landed, T0 is implemented; only the N-up grid and per-scene targets remain |
| `BETA-RELEASE.md` §1.1 | Link "in flight" | **Fixed.** Committed (`53a2aea`, `64dce9a`); two-machine run owed |
| `BETA-NOTES.md` §7 | GPU mix "classified as needs-proof" | **Fixed.** P1-7 is rejected in `GPU-BUDGET.md`, now recorded as implemented with reclassification pending |
| `BETA-NOTES.md` §2 | Install path `Ferrous Studio Qt Preview` | **Fixed.** Now `Ferrous Studio Beta`, with the side-by-side reason |
| `wip/ui-parity/AUDIO-MASTER-LIMITER.md` | "implemented, **not yet built or verified**" | **Fixed.** Built and tested (52 audio tests, mix tick 20.6 µs); audible run still owed |
| `RELEASE-CHECKLIST.md` §0.2 | batch list stopped at the two performance batches | **Fixed.** The L1–L14 finish lanes are listed |
| `wip/ui-parity/FINISH-QUEUE.md` | L1/L6/L7 listed as "post-beta" lanes, and also as implemented | **Open — owner decision.** The scope label and the code disagree (see above) |

`KNOWN-ISSUES.md` is explicitly dated (2026-12-05) and says a limitation may have moved on a newer
build, so those rows were stale rather than false when written.
