# Rebuild progress: Qt shell and pipeline

**Branch:** `ui/modern-shell` · **Since:** `061f0ac` (1.1.6, 2026-12-02) · **Commits:** 45
**Written:** 2026-12-03. Handoff page, not a release note. Sources: commits below, the
pipeline/startup status logs and the measurement reports they cite.

## Status

The pipeline rebuild has landed its first structural wins: NVENC pool/look-ahead sizing (P0-3,
sync half), GPU media frames (P0-4), the browser JPEG/dedup interim (P0-5), pipeline counters
(D8), the static-layer atlas (B4), damage/tile compositing (B3) and copy-free static repeats
(P1-2). The encoder fabric is **not** done: session-sharing code exists in `ferrous-nvenc` but
is not wired, so P0-1/P0-2 and B1 remain open. Qt Phase 1 is complete: the connected `ui-qt`
slice has the real FFI engine, async lifecycle, engine shared-texture preview at 60 fps,
KDDockWidgets persistence, engine-backed panels and a reproducible package script. Shipping
1.1.x stays egui until Qt parity. In the tree: startup deferral (S7/S8/U1), startup marks, a
shared-preview fence/`COPY_DST` fix, encoder target profiles and Qt CI.

**Status-log caveat:** Appendix D and `BEYOND-OBS.md` §8 lag the commits (P1-2, B2 and B12 are
still marked open); this page follows the commits and code comments.

## Done

### Pipeline

| Task | Commit | Result |
|---|---|---|
| P0-3 NVENC async + pool | `30058a6` | Pool 27→13 at 4K (−174 MB, 320→154 MiB); first packet 209 ms vs 415 ms; live 2/5 slots; `begin` scans all slots; DTS monotonic. **Sync half only:** async protocol documented, `enableEncodeAsync` still 0. |
| P0-4 GPU media frames | `eaac23d` | MF hardware decode publishes a shared BGRA ring slot + fence via the D3D11 video processor; no staging/`Map`. 4K60: ~3–8 % CPU, 0 readbacks, 60 fps vs ~19–31 % and 218–330 % CPU-BGRA at 38–52 fps on the readback path. FFmpeg-only formats stay CPU. |
| P0-5 browser frames (interim) | `f881719` | JPEG q95 after 8 opaque frames; identical payloads skipped; buffers reused. 13.18→3.81 ms/frame animated (~3.5×), static pages ~0; PSNR 44.4 dB vs lossless. D7 shared-texture host still open. |
| D8 measurement harness | `6f518c6` | `PipelineCounters` (passes, copies, readbacks, blits, submits, sessions, VRAM), `FERROUS_PERF_LOG` `pipe/frame` line, `Engine::pipeline_counters()`, `render_bench` reporting. |
| B4 static-layer atlas | `be9df4c` | Bottom static run cached as one BGRA atlas; exact parity; 21 % lower wall, 29 % lower compose GPU; layer draws 4→2. `FERROUS_NO_STATIC_PREFIX=1` disables. |
| B3 damage/tile compositing | `e7e8356` | Persistent canvas + 32 px damage tiles. 320×240 webcam over static 1440p: 2.7 % of tiles, compose GPU 0.006 ms, byte-identical parity. `FERROUS_NO_DAMAGE=1` / `FERROUS_DAMAGE_DEBUG=1`. |
| P1-2 repeat without copy | `af35c85` | Static frames re-submit the same immutable NV12 input; separate bitstream ring. 10-minute static run: 0 NV12 copies, 0 skipped ticks, one packet per tick. Acceptance test `hardware_static_scene_repeats_without_copies` is hardware-only/`#[ignore]`. |
| B2 held-frame capture | `a41ed25` | WGC and DXGI publish the API's own surface; no `CopyResource` in steady state; `MAX_HELD = 3`, newest frame dropped if all lanes are held. No before/after hardware number logged yet. |

### Qt shell

| Task | Commit | Result |
|---|---|---|
| Phase 1 decisions/spikes | `125283e`, `781bdf4`, `0979063` | Qt 6.8.3 / C++/QML / D3D11 RHI chosen; QML hover 0.038 ms/pass (0.11 % at 30 fps) vs egui's 0.8 ms full-window pass (2.3 %, 4.2 % peak). Shared-texture and WebView2 spikes recorded. |
| FFI bridge + async lifecycle | `c07e209`, `145ea3d`, `e9eedd8` | C ABI in `ferrous-ffi`; real event polling; non-blocking start/apply. `start_async` returns in 0 ms; `ENGINE_STARTED` observed 3 ms after window show (238 ms from process); first frame 19 ms after show. |
| Engine shared preview | `c947d08`, `f49f2c9`, `020d5be` | 3-slot BGRA8 D3D12 ring, shared fence, LUID check, QSG import. `--bench`: 492 frames in 8 s (~61.5 acquires/s, 60 fps), no skips; survives a floating Preview dock and a ring generation change. |
| KDDW layout/persistence | `d52ac10` | KDDockWidgets 2.5.1 QtQuick, eight docks, versioned `ferrous.dock-layout` envelope, validation + snapshot/rollback, fresh-process `--verify-restore`. Open: tab-order repair (QML `moveTabTo` no-op) and side-bar crash. |
| Scenes/Sources/Properties | `c792658`, `e15de1b` | Engine-backed lists and CRUD; `--verify` builds 3 scenes/5 sources through FFI and writes `collection.json`; transforms use partial patches. |
| Qt packaging | `3110309` | `tools/package-qt.ps1` builds, `windeployqt`s, stages KDDW QML + licences, smoke-tests from a clean profile, and zips to `target/qt-package`. |
| TikTok service split | `f1ebbd4` | Headless service separated from the egui dock; the Qt panel is not ported. |

### egui shell (still shipping)

| Task | Commit | Result |
|---|---|---|
| Raw-motion repaint fix | `f015908` | Per-packet raw mouse motion no longer repaints: 40 % 3D / 199–224 redraws/s → 2.3 % at the 30 fps cap (~30 redraws/s); drag measured 4.5 %. |
| One repaint clock | `2ca4a7b` | `FramePace` is the only clock (preview, pointer, meters). Idle 1.6 % at 10 redraws/s; pointer jiggle 4.9 % at ~30 (was 9.9 % at ~60). |
| Pointer pacing | `13002d9` | Coalesced pointer moves, no settle pass for pointer-only input: idle 0.4 % at 4 redraws/s; continuous jiggle 5.4 % at the UI cap. |

## In flight

| Area | Scope | Uncommitted |
|---|---|---|
| Startup budget / marks | Defer monitor + GoXLR enumeration and `ffmpeg::locate` past the first frame; remove the unconditional 250 ms tick; add `[startup]` marks. S7/S8/U1 plus the S1 measurement. | `app/src/startup.rs` (new), `app/src/app.rs`, `main.rs`, `settings_ui.rs`, `docks.rs`, `update.rs`, `tiktok.rs`; `docs/README.md` index; `docs/GPU-BUDGET.md`, `docs/STARTUP-UI-BUDGET.md` (new/untracked). |
| Shared-preview hand-off | Per-slot `free_value = signal + 1` so reuse waits for the consumer; add `COPY_DST` to the ring texture; remove the Qt `FERROUS_NO_DAMAGE=1` workaround; debug via `FERROUS_FENCE_DEBUG`. | `crates/ferrous-render/src/shared.rs`, `gpu.rs`; `crates/ferrous-ffi/src/preview.rs`, `include/ferrous.h`, `tests/abi.rs`; `ui-qt/textureitem.cpp`, `ui-qt/main.cpp`. |
| Encoder fabric | Wire `ferrous-nvenc` session groups into the engine, then remove the per-output canvas copy. P0-1/P0-2 remain open; B1 is blocked on them. | None beyond `53aae06`; no engine/output changes yet. |
| Encoder defaults (P2-1) | Recording/live/replay target profiles and a once-per-session latency log in `ferrous-nvenc`; `zero_copy_config` does not apply them yet. | `crates/ferrous-nvenc/src/lib.rs`, `encoder.rs`. |
| Qt CI + soak | Windows packaging check for `ui-qt` (build, package, smoke test; no release), plus an A/V soak script for long record validation. | `.github/workflows/qt.yml`, `docs/QT-CI.md`, `tools/soak-av.ps1` (untracked). |
| Plugin recovery (B10/M1) | Design only: bounded backoff, registry republish, last-frame hold. M1 is the next code milestone; M2 device-loss rebuild has a cross-crate window-device blocker. | None; `docs/PLUGIN-ISOLATION.md` is committed. |
| Qt browser/TikTok/vertical | Browser dock host still undecided (keep `wry` child HWND vs Qt WebEngine); TikTok panel still egui; vertical canvas/editor and projector windows not ported. | None for Qt; the service split is committed. |

## Next queue (dependency order)

1. **P0-1 → P0-2 → B1.** Wire session sharing into the engine, collapse identical outputs to
   one session, then remove the per-output canvas copy. Do not start B1 before that ownership
   decision settles.
2. **P0-6.** Compose encoder-only canvases at output resolution; keep the base path when a
   preview/projector is due. `render_bench ... 4k` already models the shape.
3. **M1 plugin recovery.** Backoff, registry republish, last-frame hold, bounded retries.
   M2 (device loss) after the window-device ownership question.
4. **Qt browser / TikTok / vertical.** Choose the browser host and re-test z-order, focus and
   alpha; port the TikTok panel onto the split service; add the vertical canvas + projectors.
5. **Startup P0s still open.** S1 GPU preview default on DX12 (with fallback), S2 lazy blend
   pipelines, S6 deferred plugin load. S7/S8/U1 are in the working tree.
6. **Validation / hardware matrix.** P0-3 async and B-frames on hardware; P1-2 10-minute static;
   B2/B3/B4 at 4K plus parity; Qt DPR 1.25/floating docks; the pending rows in
   `docs/CAPTURE-GPU-MATRIX.md`; then P2-4 as a CI `render_bench` mode.

## Decisions pending

- **GPU budget as an absolute rule.** `GPU-BUDGET.md` says binding and already rejects
  P1-5, P1-7, B8 and B9; confirm that it stays absolute (including the "needs proof" list)
  rather than case-by-case, because it blocks those tasks.
- **10-bit / HDR (P2-3).** Keep P010 end-to-end or keep tone-mapping HDR to SDR at ingest.
  Needs a product spec before any code; out of scope under the current GPU budget until chosen.
- **Qt shipping milestone.** 1.1.x stays egui until parity. Define the gate: which panels,
  windows, settings/dialogs, browser/TikTok, accessibility/IME and DPI states must pass before
  Qt becomes `dist`.
- **Signing and publish path.** `package-qt.ps1` does not sign; Inno Setup still installs
  `..\dist\*`; Qt packaging, SBOM/source offer, winget and the release workflow are not wired
  to the Qt payload.

## How to verify

```powershell
# Rust tests
cargo test --workspace

# Frame work, stage split, compose GPU, and pipe/frame counters
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu heavy
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu 4k
cargo run --release -p ferrous-engine --example render_bench -- 10 cpu light
$env:FERROUS_PERF_LOG=1   # per-frame timing + pipe/frame; FERROUS_GPU_STATS=1 for GPU stats

# Live per-engine GPU sample with key-marked phases (CSV in %TEMP%\ferrous-probe-*.csv)
pwsh -File tools/gpu-probe.ps1
pwsh -File tools/gpu-probe.ps1 -Launch

# Qt shell: build FFI first, then package (build + deploy + staged smoke test + zip)
cargo build --release -p ferrous-ffi
pwsh -File tools/package-qt.ps1
# or, for an existing ui-qt build:
pwsh -File tools/package-qt.ps1 -SkipBuild

# Qt evidence runs (screenshots + logs; does not touch the user profile)
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
ui-qt\build\ferrous_qt.exe --verify-restore --verify-dir ui-qt\build\verify
ui-qt\build\ferrous_qt.exe --verify-bad --verify-dir ui-qt\build\verify\rollback `
      --layout-file ui-qt\build\verify\ferrous-dock-layout-rollback.json
ui-qt\build\ferrous_qt.exe --bench
```

**Pipeline budget:** there is no dedicated `pipeline-budget` command yet. Today it is
`render_bench ... 4k` plus the `pipe/frame` counters (passes, copies, readbacks, VRAM) under
`FERROUS_PERF_LOG=1`; P2-4 is the CI mode.

**Artifacts:** `ui-qt\build\verify\` (screenshots, `run-dock.log`, `bench.log`,
`collection-verify.log`, `collection.json`); `target\qt-package\FerrousStudio-Qt\` and
`FerrousStudio-Qt-<version>-win64.zip`, with `verify\launch-summary.txt` and `windeployqt.log`;
`render_bench` stdout; GPU probe CSV under `%TEMP%`. Status evidence: `PIPELINE-REBUILD-BRIEF.md`
Appendix D, `BEYOND-OBS.md` §8, `PERFORMANCE.md`, `QT-DECISIONS.md`, `QT-PACKAGING.md`,
`STARTUP-UI-BUDGET.md`, `GPU-BUDGET.md`.

## Known gaps that will bite the next person

- The shared ring publishes `free_value == signal_value` in committed code; the consumer-signal
  fix is uncommitted. Until it lands, Qt skips an equal-value signal and `main.cpp` sets
  `FERROUS_NO_DAMAGE=1`; do not treat that as the design. P0-3 async stays off until the
  event-per-buffer lifetime protocol in `ferrous-nvenc/src/encoder.rs` is implemented.
- KDDW 2.5.1 QtQuick tab reordering is a no-op and side bars crash; the envelope stores tab
  order but only group membership is verified. Qt `destroy` joins an in-flight async start
  synchronously (up to ~5 s mid-start; 53 ms idle); Re-scan/exit are safe but can pause.
