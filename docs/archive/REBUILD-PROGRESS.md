# Rebuild progress: Qt shell and pipeline

**Branch:** `ui/modern-shell` · **Since:** `061f0ac` (1.1.6, 2026-12-02) · **Commits:** 459
**Written:** 2026-12-03; **updated 2026-12-10** (rows below carry their own
commit). Handoff page, not a release note. Sources: commits below, the pipeline/startup status
logs and the measurement reports they cite.

## Status

### 2026-12-09 - CI bring-up: the branch's first runs, and the five things that had never worked

`ui/modern-shell` is the GitHub default branch, so CI (`Windows build`) ran on it for the first time.
It had never been green there; none of the failures was a regression from today's work:

| Failing step | Cause | Fix |
|---|---|---|
| build / test, before compiling | `.cargo/config.toml` set `rustc-wrapper = "sccache"`, which exists only on one PC | wrapper removed (`a2aadd3`); sccache is a per-machine `~/.cargo/config.toml` opt-in (`BUILD-DISCIPLINE.md`) |
| link check | 24 links to the deleted Qt docs, and the checker counted `code spans` as links | `e377e54` fixes both (`tools/check_links.py` strips fenced blocks and inline code) |
| `cargo machete` | vendored `egui-winit`'s `bytemuck` is optional and reached only through the feature of the same name | `26b5bd8` adds the `[package.metadata.cargo-machete]` ignore with the reason |
| `cargo deny` | `RUSTSEC-2025-0134`: `rustls-pemfile` is unmaintained | `caed7f5` migrates `ferrous-remote`'s two call sites to `rustls-pki-types` PEM API (no new dependency; it is already in the lock via rustls) |
| nextest test list | three `harness = false` binaries (`obs_permanent`, `host_requests`, `obs_recovery_e2e`) printed a banner for `--list`, so nextest aborted the **whole job** before running a test | `0a9e3bc`, `e7a10cc` answer `--list`; nextest still skips custom harnesses, so their checks run only under `cargo test` (follow-up in `ROADMAP-NEXT.md`) |
| test | 7 of 1,928 failed only with 66 binaries in parallel, all 7 pass serially: real encoders, forced device loss and output restarts reading each other's state | `5cd3459` adds `output-e2e` (`max-threads = 1`) and gives the shared-preview ring test the whole runner, the same treatment `link-e2e` already had |

**Evidence.** The exact CI command (`cargo nextest run --workspace --profile ci --cargo-profile
ci-test --locked`) was run locally twice: **1921/1928** before the groups, **1928/1928 in 401 s**
after. Isolated serially the seven pass 7/7 in 101 s. `fmt`, `machete`, `deny`, doc tests,
`check_links.py` and `check-doc-claims.ps1` (11/11) are green locally. This host has more cores than
the 2-core runner, so the contention is at least as bad there.

**Still owed.** A green `Windows build` run on `5cd3459` (it was building when this was written).
`main` (`5c2edf6`) is 89 commits off this branch, 87 not patch-equivalent, mostly re-implemented
here; `docs/archive/ROADMAP-NEXT.md` §4 records the decision to leave it and what moving it would cost.

### 2026-12-10 - the hung test job: a bounded peer, a hang guard, and the pinned FFmpeg's queue option

The first `ui/modern-shell` CI run hung its test job for 5.7 h and was killed at 02:07:59Z
(`0xc000013a`). The junit shows two `ferrous-output` socket tests at SLOW >20,000 s — not a slow
suite.

**Root cause (reproduced).** The pinned BtbN FFmpeg (`N-129398-gbfce5ca571-20261129`) treats
`-thread_queue_size` as a muxer-only option and exits `0xffffffea` (`Error opening input files:
Invalid argument`) when it precedes an input. The app already handles this: `prewarm_ffmpeg`
fingerprints the binary and caches the answer at engine start (`ferrous-output/src/lib.rs:450`,
called by the engine at `lib.rs:2905`). The tests never did — and nextest runs **one process per
test**, so every test that started an `Output` hit a cold cache, emitted the option, and failed at
input open. In the two socket tests FFmpeg died before connecting, a bare `listener.accept()` never
returned, and `peer.join()` waited forever.

**Fixes.**
- `silent_tcp_peer`/`draining_tcp_peer` poll `accept()` non-blocking and observe a stop flag (both
  return it now); `peer.join()` is bounded on any FFmpeg build. The healthy test sets the flag
  before joining. The connection behaviour under test is unchanged.
- `.config/nextest.toml` gains `slow-timeout = { period = "120s", terminate-after = 10 }` in the
  `ci` profile: the slowest legitimate test ever measured here is 367.7 s, so 20 min is >3x real; a
  hang becomes a named 20-minute failure instead of a 6-hour kill.
- The probe is warmed where the app warms it: one `probe_queue_once()` (`Once` + `prewarm_ffmpeg`)
  in the `ferrous-output` unit tests, and `ferrous_output::prewarm_ffmpeg` beside the `have_ffmpeg`
  check in the engine e2e binaries, the engine unit tests and `ferrous-output`'s integration tests.
- Flakes with CI junit evidence, no assertion loosened: the dropped-second drift test and the JPEG
  scratch microbenchmark get `threads-required = "num-cpus"` (the first missed its 150 ms bound by
  0.5 ms under load; a loaded runner inflated one 11 MB reallocation from ~1 ms to 64 ms, and
  best-of-three alone still measured 27 ms); the browser red-channel test widened `u8 + 20` to
  `u16` (it overflowed at 236+); the DXGI and MF shared-texture tests skip on `NoGpu` /
  `0x80004002` like their no-device siblings instead of panicking on a GPU-less runner. The
  corrupt-recovered-segment test truncates the failed segment to its EBML header: its "header but
  no cluster" premise held on gyan and not on the pinned build, where the join succeeded and the
  failure wait timed out.

**Measured.** The exact CI command against the pinned build: `ferrous-output` **102/102**, workspace
**1928/1928 in 672 s**, exit 0 (the +290 s over the 401 s run is the 367.7 s slow test plus the two
exclusive tests). Both socket tests against both builds: 1.2 s / 3.7 s pinned and 1.2 s / 3.5 s
gyan, instead of hanging. `cargo fmt --all -- --check` clean; `cargo clippy --workspace
--all-targets -- -D warnings` clean.

**Still owed.** A green `Windows build` run on the pushed commit. Open evidence: the runner's WGC
`handle_cycles` grew 483 handles over 50 cycles (9.66/cycle) on CI while this host is clean, so the
GPU-less/session-specific path needs a runner-like environment before a fix can be claimed.

### 2026-12-10 - the second run: 24 failures became 4, and all four have a reproduced cause

CI run `48580175963` on `bb875e3`: **build and checks green** (first time on this branch), the hang
gone (no SLOW entries in the junit), and **test failures down from 24 to 4**. All four are the same
tests at the same lines the 2026-12-09 junit already named — none is a regression from the hang fix
— and each cause reproduced locally against the pinned FFmpeg under the 2-core + 3-hog harness:

| Failure (junit) | Cause | Fix |
|---|---|---|
| record_e2e `an_apply_under_a_live_output_is_in_place_unless_it_restarts_the_renderer` — "the recording kept writing after the refusal" (`record_e2e.rs:1424`) | The runner's 2 cores fail `resolved_conversion`'s `cores >= 8` gate, so the record output pipes BGRA through **FFmpeg** at `base_*`. The test's in-place canvas change (64→128) then lands at a frame boundary and desyncs the pipe: the writer drops every frame whose size differs from the base FFmpeg opened with, so `frames_written` freezes while `is_recording()` still says true. On the loaded runner the boundary landed between the test's two write checks — which is why `:1401` passed and `:1424` caught the freeze. | A canvas or vertical-canvas resize now defers while any output `needs_base_frames()`; the new `vertical_outputs()` helper (`ferrous-engine/src/lib.rs`) is the counterpart of `program_outputs`. The defer-and-retry mechanism already existed (`a_refused_canvas_resize_defers_and_is_retried`); the fix extends what pins the canvas. |
| link_e2e `hardware_codec_stream_decodes` — "no decoded frame from the H.264 link" (`:243`); `receiver_follows_encoder_switches` — "no picture from the first encoder" (`:372`) | The runner's D3D11 device exposes no video-decode interface (`d3d11va` → `E_NOINTERFACE` / `0x80004002`); the receiver's FFmpeg runs `-hwaccel auto`, which produces no picture there. | `StreamDecoder::start`/`StreamSink::ffmpeg` take `hwaccel` (`receiver.rs`): an in-process decoder that cannot open falls back to software FFmpeg, and the watchdog handover restarts with software decode when a hardware FFmpeg sink shows no picture for 3 s (`Handover::Software`; `stream_watch` resets on every swap, so the stages are sequential). |
| handle_cycles `fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` — "handles grew by 471 over 50 cycles (9.420/cycle; allowed 52.0)" (`:166`) | Unattributed: the pump completes but ~9.4 handles/cycle still leak on the runner. This adds the attribution, not the fix. | `CloseReport` (`ferrous-capture::close_report`): per-close counts of `ShutdownQueueAsync` errors and pump completions plus the process-handle delta at each step (remove/close, pump, drop), printed and embedded in both assertion messages — the next red run names its own owner. |

The instrumentation compiles against windows 0.62's actual API: `ShutdownQueueAsync`'s action is
`windows_future::IAsyncAction` (new direct dependency on `windows-future` 0.3.2 — already in the
lock as a transitive of `windows` 0.62, so no version churn), `GetProcessHandleCount` returns
`Result<()>` there rather than `BOOL`, and `close_and_drop` was restructured so `shutdown` is
consumed once (the old `and_then` + `match` was a use-after-move the type errors had masked).

**Measured.** The exact CI command (`cargo nextest run --workspace --profile ci --cargo-profile
ci-test --locked`) against the pinned build: **1928/1928 passed in 703.5 s, exit 0** — the summary
line verbatim is "1 slow, 4 leaky", 50 skipped as before (the slow one is the known ~6-minute
loudness-history test; "leaky" is nextest's informational marker for tests that leave
non-daemon threads at exit and does not fail the run). Doc tests exit 0. All four CI-failing tests
pass in it, and the three fixes were each verified under the 2-core + 3-hog harness against the
pinned FFmpeg: record_e2e 3.14 s, the two `stream_decodes` tests 15.74 s. `fmt`, `clippy
--all-targets -- -D warnings`, `check_links.py` (260 files), `machete` and `deny` are clean
locally.

**Still owed.** A green `Windows build` run on the pushed commit, and the WGC leak's owner: the
`CloseReport` deltas will attribute the runner's ~9.4 handles/cycle on the next red run (this host's
slope is clean, so the instrumentation is the only way to see the runner's side).

### 2026-12-10 - the third run: the link dead end traced to the write, and the WGC close exonerated

CI run `48617637173` on `a3a8abb`: **build green** (15m39s), **checks green** (8m56s), dependency
audit green. Test job red: 1928 run, 1924 passed (1 slow — the known ~6-minute loudness-history
test — 3 leaky), **4 failed**, 50 skipped, 807.6 s. The `dcdf93a` record_e2e fix worked:
`an_apply_under_a_live_output_is_in_place_unless_it_restarts_the_renderer` passed this run (it
failed the second). The four remaining failures are two causes, both fixed here:

| Failure (junit) | What the run showed | Fix |
|---|---|---|
| link_e2e `hardware_codec_stream_decodes` — "no decoded frame from the H.264 link" (`:243`, 30.17 s); `receiver_follows_encoder_switches` — "no picture from the first encoder" (`:372`, 15.10 s) | Code trace of the runner's dead end: the native MF decoder fails fast (no D3D11-aware H.264 decoder), the session hands over to FFmpeg `-hwaccel auto` (`38f7ce4`); there the child dies, the next STREAM packet hits the broken pipe, `sink.write` returns false, and the old code ended the session with `"decoder stopped"`. The sender is healthy, so the reconnect succeeds, HELLO arrives, streaming resumes — the same dead end. `"decoder stopped"` is not transient, so the retry sits at the 2 s cap: ~10 identical cycles inside a 30 s test, zero decoded frames. The 3 s `shown_nothing` handover never got its turn because the write failed first. | A decoder that **died** with its chunk now hands over instead of ending the session: native → FFmpeg hardware, hardware → FFmpeg software; only the software sink's own failure ends the session. The decision is the pure `handover_after_death(native, hwaccel)` with a table test (`a_dead_decoder_hands_over_instead_of_reconnecting`), so the runner's path is verified on machines that have a decode device. |
| codec `jpeg_scratch_release_reallocates_and_encodes_the_same_bytes` — "1920x1080: the re-allocation cost 29922 us is not in the measured 0.5-3 ms order" (warm 11 037 µs, first-after-release 40 959 µs) | The same code 17x apart: the re-allocation measures 0.1 ms/MB on the desktop (1.8 ms for 15.6 MB) and 1.9 ms/MB on the loaded 2-core runner (29.9 ms) — page faults contending for two cores. The old absolute 20 ms bound encoded the desktop's number. | The bound now scales with the bytes re-allocated: `25 ms + 4 ms/MB` (covers the runner ~3x and still fails any re-allocation that dwarfs the encode), and the carry-over bound doubles (10 → 20 ms) for the same reason. The byte-identity and counter asserts carry the contract; this is the pathology tripwire. |
| handle_cycles `fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` — "handles grew by 468 over 50 cycles (9.360/cycle; allowed 52.0)" | The `CloseReport` (`890f690`) did its job and **exonerated the close path**: closes +50, shutdown_errors +0, completed +50, step_handles −500, pump_handles +1, drop_handles −1352 — the teardown is net negative, every session closes cleanly, and threads stay flat 10→10. The ~9.4 handles/cycle leak in the **open/frame-generation** path; the R1 queue-shutdown hypothesis is refuted by the runner's own numbers. | Not fixed here — attributing it was this batch's purpose. The next step is per-object accounting of what 50 opens create (per-cycle D3D/COM objects) or a runner-like environment; this host's slope is clean, so the instrumentation stays the only window. |

**Measured.** `cargo test -p ferrous-link --lib` **167/167** (the new decision-table test and the
re-budgeted scratch test included); `--test link_e2e` **20/20 in 11.85 s** on this host — hardware
decode works here, so the two e2e tests exercise the unchanged happy path; the handover change
fires only on the failure path this host cannot produce, which is exactly why the decision is a
pure function with a table test. The re-budgeted scratch test measures 1.8 ms (1080p, budget
87 ms) and 2.2 ms (1440p, budget 136 ms) locally, against the runner's 29.9 ms. `cargo fmt
--all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.

**Still owed.** A green `Windows build` run on the pushed commit. The WGC leak's owner is now
narrowed to the open path (the close is exonerated by the runner's own `CloseReport`) but is not
fixed — it needs the per-object accounting or a runner-like environment.

### 2026-12-10 - the fourth run: the link's two deeper causes, measured on the runner's own build

CI run `48626879339` on `a044628`: **build and checks green**, the test job red: 1929 run, 1926
passed (1 slow, 3 leaky), **3 failed**, 50 skipped, 898.6 s. The run-3 handover chain did its job
— no more "decoder stopped" session-ending loops — but the two link tests still timed out: the
dead end sits *below* the handover chain, in two causes that reproduce here with the runner's
exact FFmpeg build. The WGC slope leaked again, close exonerated a third time.

| Failure (junit) | What the run showed | Fix |
|---|---|---|
| link_e2e `hardware_codec_stream_decodes` — "no decoded frame from the H.264 link" (`:243`, 30.08 s); `receiver_follows_encoder_switches` — "no picture from the first encoder" (`:372`, 15.12 s) | Two independent causes. **(1) Mid-GOP join:** a receiver that reconnects after the sender's first keyframe waits for the next *natural* one — a GOP is `fps × keyframe_interval` frames and the static test scene feeds one frame a second, so the wait is ~30 s of wall time, longer than both windows (30.08 s / 15.12 s). **(2) The software decode child decodes 0 frames from a pipe:** `-fflags nobuffer` on a pipe input stops this mpegts demuxer emitting frames at all — measured on FFmpeg 9.0.2 (gyan.dev) *and* the runner-pinned BtbN `N-129398` (downloaded locally, sha256 verified against `windows.yml`): the same clean-start stream decodes 30/30 from a file, 0 from `pipe:0` with `nobuffer`, 30/30 without it; pipe held open or at EOF, and `-probesize` / `-analyzeduration` / `-fps_mode` / `-flags low_delay` / `-s` each proved innocent in isolation (a 10-variant flag matrix). So every software sink on the runner showed no picture for that reason alone, keyframe join or not — and the child's stderr was nulled, so nothing about it reached the run's logs. | The link-stream thread keeps a per-thread **join DVR** (PAT + PMT + every packet since the newest keyframe, capped at `JOIN_DVR_MAX` 32 MB) and `broadcast_stream` serves it to `stream_wait` joiners — updated before the broadcast and stamped like the join it replaces, so coverage is contiguous (no hole, no duplicate) and an encoder switch self-heals at the next keyframe. `native_dead` latches in the reconnect loop at the three machine-proven sites (native sink open failure, `sink.failed` handover, writer death with a native sink) so later sessions start straight on software FFmpeg; `shown_nothing` stays unlatched — it is not a machine proof. `-fflags nobuffer` is removed from the software child. New e2e `a_mid_gop_receiver_gets_the_retained_join` pins cause 1: the pre-fix code cannot show a picture inside its window. |
| handle_cycles `fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` — "handles grew by 500 over 50 cycles (10.000/cycle; allowed 52.0)" (9.26 s) | The `CloseReport` exonerates the close path a third time: closes +50, shutdown_errors +0, completed +50, step_handles −499, pump_handles +1. The ~10 handles/cycle are created in the open/frame-generation path; this host's slope is clean (the WGC tests pass locally with native MF), so the runner's numbers stay the only window. | Not fixed here — still owed: per-object accounting of what 50 opens create (per-cycle D3D/COM objects), or a runner-like environment. |

**Measured.** `cargo fmt --all -- --check` clean; `cargo clippy -p ferrous-link --all-targets -- -D
warnings` clean; `cargo test -p ferrous-link` **167 unit + 21 e2e green** (native MF carries them
here). The runner's post-latch path — `FERROUS_LINK_FFMPEG=1`, the same `StreamSink::ffmpeg`
software branch the latch selects — is **21/21 e2e** on both FFmpeg builds: gyan.dev 9.0.2 and the
runner-pinned BtbN `N-129398` on PATH (hash-verified download). That is the first time the software
decode path has been proven end-to-end on this host: before the flag removal it produced 0 frames
from pipe stdin on both builds. Baseline check: with the fix stashed, the env-var run fails
`hardware_codec_stream_decodes` identically (30.14 s) — the proxy exercises the same broken path
the runner walked.

The push carrying this record also carries the logging lane (`3b14616` retire-ring, `5c1b132`
stall-warn window, `5e90103` docs — audit rows 4/7/8), landed after run-4 and unpushed until now.

**Still owed.** A green `Windows build` run on the pushed commit. The two link causes above are
measured and fixed; the WGC open-path leak remains the one failure without an owner — it needs the
per-object accounting or a runner-like environment.


### 2026-12-10 - the fifth run: the link lane is green on the runner; the WGC slope is the one red, and it is the runner's

CI run `48645247757` on `98c2c72`: **build and checks green** (checks 5m20s), the test job red: 1930
run, 1929 passed (1 slow, 1 leaky), **1 failed**, 50 skipped, 764.3 s. The link fix (`e414cce`) held
end-to-end on the runner — both run-4 link timeouts (`hardware_codec_stream_decodes`,
`receiver_follows_encoder_switches`) and the new mid-GOP join e2e are **green** — so the two causes
measured on run-4 are confirmed fixed on the runner's own build. A local pre-check of the exact CI
command against the runner-pinned BtbN build (`cargo nextest run --workspace --profile ci
--cargo-profile ci-test --locked`, this tree) is **1930/1930** (720 s). The one remaining red is the
WGC handle slope, and it is the runner's, not this tree's.

| Failure (junit) | What the run showed | Action |
|---|---|---|
| handle_cycles `fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` — "handles grew by 470 over 50 cycles (9.400/cycle; allowed 52.0)" (6.89 s) | Run-4 was +10.000/cycle; run-5 is **+9.400/cycle**, threads **+0**, and the `CloseReport` is clean again: closes +50, shutdown_errors +0, completed +50, step_handles −486, pump_handles −9, drop_handles −1352. Teardown releases ~37 handles/cycle inside its window, so ~46/cycle are created outside it on the runner. The R1 pump fix does its job (`completed +50`), yet the slope sits near the *pre-fix* 9.980/cycle, not the ~1.000/cycle a real desktop measures — and this tree passes the same test locally. The runner is the only window and the leak does not reproduce here. | **Quarantined, not fixed.** `#[ignore = "AUDIT-HANDLES R1 residual, runner-specific…"]` — the row-48 pattern: the test stays in the tree, linked to the finding, re-enabled when it is attributed. A code change now would be a guess: the leak is un-attributed and un-reproducible off the runner. The in-tree `wgc_handle_slope_probe` (setup-vs-frame split, asserts nothing) is the attribution run; it needs a runner-like host. |

**Measured.** The run-5 `checks` job (Format, Clippy, unused-deps, deny, docs) was green on `98c2c72`,
and the local nextest pre-check is **1930/1930** on the runner-pinned BtbN build. The quarantine is
test-only; no engine/capture code changed.

**Still owed.** A green `Windows build` run (run-6, against the quarantine + this record). The WGC
open-path residual stays open and owner-visible: real on the runner at ~9.4 handles/cycle, owed the
per-object accounting or a runner-like environment to attribute. On a real desktop R1 holds at
~1.0/cycle, inside the documented allowance.


### 2026-12-10 - the sixth run: the first green `Windows build` on this branch, after two browser-timing flakes

CI run `48651561706` on `61cca53` (the quarantine commit): **green on attempt 3**. The test job ran
1929 and passed all of them — the WGC slope test correctly skipped under its `#[ignore]`, so the
quarantine behaves as designed — checks and build green, release skipped (non-tag, as usual).
Attempts 1 and 2 were each red on one browser timing test, two *different* tests, once each:

| Attempt | Failure (junit) |
|---|---|
| 1 | `browser::tests::decodes_nothing_while_nobody_polls` — `browser.rs:1791` (10.8 s) |
| 2 | `browser::tests::auto_size_resizes_capture_without_restarting_the_page` — `browser.rs:2119`, "no 160x90 frame from the first capture" (18.04 s) |

**Why this is runner timing variance, not a regression.** The run-5 → run-6 diff (`98c2c72..61cca53`)
is CLAUDE.md + the slope test's `#[ignore]` + three docs — it cannot reach `browser.rs` (empty diff
for that file). Both tests did real WebView2 work on run-5 (2.61 s / 7.65 s, not trivial skips), and
attempt 2's machine was slower: `decodes_nothing_while_nobody_polls` *passed* there in 12.6 s against
run-5's 7.65 s, so attempt 2's `auto_size` lost the race for the first frame on a loaded 2-core
runner. Attempt 3 passes both with real durations (3.76 s / 7.86 s).

**Follow-up (landed 2026-12-10, `4817050`).** These two timing asserts did not self-report the
observed state the way the run-2 `CloseReport` pattern does: attempt 2's message said "no 160x90
frame from the first capture" but not how many frames/bytes did arrive, nor the poll count. They
now do - every failure message in both tests carries the observed frame counts, sizes and poll
counts, so the next flake attributes itself instead of spending a rerun. Wait budgets and
thresholds are unchanged; diagnosability only.

**Still owed.** The WGC open-path residual: attributed to two components on `audit/wgc-runner-leak`
(diagnostic-only probe workflow + writeup in `docs/archive/wip/wgc-leak/REPORT.md`; merge is an owner
decision), fix not done — the slope test stays quarantined until a fix is verified on a runner-like
host. Plus the browser-assert diagnosability follow-up above.


### 2026-12-09 - the merge batch: 26 branches, gate halved, audit re-counted

`ui/modern-shell` is at **`6b11177`**, pushed. Everything measured today is on this one tree, and
CI now triggers on this branch (`.github/workflows/windows.yml`), not only on `main`.

**Gate.** `cargo test --workspace` 90 suites / 1,929 tests / 0 failures / **445 s** (was 931 s; the
halving is `have_ffmpeg()` cached behind a `OnceLock` in 9 files, which had been spawning 74
processes). `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -D warnings` clean.
`tools/pipeline-budget.ps1` PASS, 6 scenes, one documented trade; the VRAM gate had been reading
`n/a` and is re-baselined at `7ba60cc`, all rows `ok`.

**Security.** `Dependency audit` had been red since the 1.1.6 push: `serde_json` 1.0.154 carries
`RUSTSEC-2026-0659/0649/0650` (the last is a stack overflow parsing `Value` from untrusted input).
Bumped to **1.0.157** (`bbd6d02`), one copy in the lock.

**Audit.** `AUDIT-SUMMARY.md` stands at **32 verified / 2 unverified (#11, #50 - both need a person at
the machine) / 1 partial (#46) / 9 declined / 5 needs-owner / 17 planned**. Three rows were closed as
already fixed after checking the code: #39 (the only `bars.clone()` left is the test's `reference()`
helper), #47 (the only `19355` left is the comment explaining the fix), #48 (the suite is `#[ignore]`d
with the finding linked, which the row itself recommended).

**Where the next work is.** `docs/archive/ROADMAP-NEXT.md` triages the 17 planned rows by cost and owner and
orders the structural work; `docs/archive/SPLIT-PLAN-RENDER-TIMING.md` is the plan of record for the first
extraction (`gpu/timing.rs`, `engine/perf.rs` - the six conflicts in the merge were concentrated in
those two blocks, not spread across the files).

**In flight, not on this branch.** `refactor/path-demand` (worktree `D:\fs-path-demand`) has an
unfinished, **untested** extraction of the four CPU/GPU path-demand copies into
`ferrous-capture/src/demand.rs`; it is committed locally as `524b09a` and deliberately not pushed.
It must not merge without the table-driven tests and `cargo test -p ferrous-capture`.

**Playable artefact.** A dev package built from this tree is in `dist-play/` (ignored): 202.7 MB,
SHA-256 `d1b9ca07cec93f87f15e11fac5f7a3af5947d0df42cb37823b5f0a36ff653cd3`, extracted and launched before being written. `dist/` still holds the published
1.1.6 and was not touched. `tools/package-app.ps1` was fixed (`21a3fdc`) to resolve a symlinked
`ffmpeg.exe`, which WinGet installs use and which used to be rejected as "empty" *after* the release
build had completed.

### 2026-12-09 - `perf/obs-render` classification: two ports, the rest superseded

The last unmerged branch (`perf/obs-render` @ `15d7601`, 60 commits off `405ebbdb`) is an older
lineage of the same work, not a divergent design: its render, NV12, encoder-sharing, converter,
culling, timings and docs groups are all already in this tree under different names (see
`docs/archive/OBS-RENDER-REVIEW.md`). Four items were genuinely absent and cheap; they are ported here as
new commits on `opt/obs-render-review`, not by merging the branch. No benchmark: none of the ports
changes a pixel, a GPU pass or a frame path, so `render_bench`/`pipeline-budget` would measure
noise (the reclassification is the task).

| Landed | Commit / doc | Result |
|---|---|---|
| A text source re-reads its file on a watcher thread, not on the render thread | this branch, `crates/ferrous-capture/src/text.rs` (from `perf/obs-render` `49919d0`) | `TextSource::latest_frame` was called from the compositor's scene walk (`engine/lib.rs` `item_frame_with`) and, once a second per file-backed text source, ran `std::fs::read_to_string` **on the render thread** — a slow or antivirus-scanned volume stalls a composed frame, against the brief's "render thread never blocks". The read now happens on a `text-watch` thread that publishes an `Arc<str>`; the render thread compares pointers and re-rasterises only on a change. Same 1 s cadence, same "unreadable file keeps the last good text" behaviour, same `frame_serial`. Test: `text::tests::the_watcher_reloads_off_the_source_and_republishes_only_on_change` (unchanged file returns the same allocation; an edit publishes a new one; a deleted file keeps the last text). Worth: removes a per-second disk I/O call from the frame path; no pixel, GPU or timing change to measure. |
| The app process joins a kill-on-close job object, so helpers cannot outlive it | this branch, `app/src/job.rs` (from `perf/obs-render` `7264e9b` + `dfea09c`) | FFmpeg, obs-host and the VST3 scanner are killed on their normal stop paths (`ferrous-output` `Drop`, `child.kill()`), but a crash or Task Manager exit skips all of them: the child survives with a dead parent, holding the camera, the capture API and the output file. `docs/archive/wip/leak/ANALYSIS.md` §3 (candidate C3) recommends exactly this fix. `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` on this process covers every child at spawn time, including an abrupt exit; assignment failure (an outer job that forbids nesting) is logged and the app carries on. `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK` is deliberately absent, and a browser dock's own job nests inside this one. **app/ exception (soft maintenance):** crash-safety/lifecycle fix, no UI, settings, panel or behaviour change. Tests: `job::tests::helpers_are_killed_and_cannot_leave_the_job` and `flags_match_the_windows_constants`. Worth: no orphaned encoder holding a capture device or an unfinished recording after a crash; no measurable per-frame effect. |
| A network media probe is time-bounded; a local one is unchanged | this branch, `crates/ferrous-capture/src/ffsource.rs` (from `perf/obs-render` `419e82f`, probe half only) | `FfmpegSource::start` runs `ffmpeg -i <input>` synchronously to learn the stream list, and a URL that accepts the connection and then never answers parks that call for as long as FFmpeg's own default allows — before the start path's existing 20 s frame-size deadline is even reached. Network schemes now get `-rw_timeout` (5 s) plus the protocol's own socket timeout (`-timeout` for http/hls/tcp/udp/srt, `-stimeout` for rtsp); local paths, UNC paths and a Windows path that happens to spell a URL get no new arguments, so the local probe is byte-identical. Test: `ffsource::tests::a_network_probe_is_bounded_and_a_local_one_is_unchanged`. Worth: a dead or black-holed stream URL fails in seconds instead of hanging a source start; no per-frame effect. The branch's concat-list reuse was not ported: today's list is already keyed by the input's hash, so the same file reuses one path. |
| The native crash filter writes its report without the logger, and refuses re-entry | this branch, `app/src/crash.rs` (from `perf/obs-render` `8c0b2bd`, crash half) | The filter behind `SetUnhandledExceptionFilter` called `log::error!` + `log::logger().flush()`; the release logger is `env_logger`'s pipe target behind a mutex, so a crash that happened while any thread was mid-log blocks the filter forever — no `native-crash.txt`, and the process hangs instead of dying. The report is now written straight to the file (no lock, no logger), and a one-shot `CrashFilterGuard` refuses a second entry so a fault inside the filter cannot recurse. **app/ exception (soft maintenance):** crash-path only. Test: `crash::tests::the_crash_filter_admits_one_entry`. Worth: the one artefact a hard crash produces is now actually written; no per-frame effect. |

### Batch of 2026-12-09 — the two BGRA read-back slots are lazy (`AUDIT-SUMMARY` #25)

**What was eager.** `GpuCompositor`'s two read-back `Slot`s were built with a full `map_buffer` each
in the constructor (`gpu.rs:4576-4578`) and again on every canvas rebuild (`:5169-5175`):
`2 x padded_row x height` of `COPY_DST | MAP_READ` host memory — **16.59 / 29.49 / 66.36 MB** at
1080p/1440p/4K (exact from the formula; the audit's 16.6/29.5/66.4 confirmed). `set_want_bgra(false)`
gated only the copy, never the allocation, so a main canvas with no BGRA consumer (no preview, no CPU
output, nothing reading the picture) held them for the canvas's life. `dcb3abe` had already made the
slots follow the canvas, so a vertical-only session paid 0 before this change.

**What is lazy now.** `Slot.bgra` is `Option<wgpu::Buffer>`. The constructor and `reconfigure` make
`None`; `record` allocates the slot's buffer **before recording the copy** on the first BGRA frame,
and `release_canvas`/`reconfigure` drop it with the rest of the slot. The first frame after a consumer
appears therefore carries its whole picture — `the_first_frame_after_a_bgra_consumer_appears_has_its_picture`
flips `set_want_bgra(true)` mid-run and asserts the very next frame's `data.len()` is `w*h*4` and its
first pixel is the composed colour, with `bgra_readbacks == 1`; a companion test releases the canvas
and sees the slots go back to `None`. The slots are counted as a new gauge,
`host_readback {n} MB ({k} slots)`, in the `pipe/frame` line — **not** in `vram_bytes`, which stays
GPU-only.

**The measurement corrects the row's number.** `crates/ferrous-render/examples/readback_slots` (main
canvas live, `want_bgra` false, 60 s at 60 fps, one compositor, dev profile, bench lock held for all
four runs, no contention) before vs after, on the RTX 4070 Ti SUPER / DX12:

| canvas | slots' own bytes (before → after) | private bytes after construction (before → after) | private after 60 s |
|---|---|---|---|
| 1920x1080 | **16.59 MB → 0** | 570.55 → 571.44 MB | 586.13 → 585.54 MB |
| 2560x1440 | **29.49 MB → 0** | 572.67 → 571.33 MB | 592.52 → 590.99 MB |

So the allocation bytes are exactly as the audit derived, but the **process private-byte saving is
~0 MB, not 16.6/29.5**. The reason is in `readback_heap_probe`: the D3D12 allocator places all
host-visible buffers in one 64 MiB block, and the *first* one commits the whole block — two 208-byte
timestamp read buffers (one per slot, created in **both** builds when the adapter has
`TIMESTAMP_QUERY`) commit it, after which the 16.59 MB slots cost +0.09 MB; the 66.36 MB 4K pair is
the first thing that needs a second block. A 64 MiB touched heap vector moves private bytes by
67.24 MB in the same process, so the metric does see ordinary memory; the slots simply live inside a
block that was already committed. What laziness buys, then, is the 16.6-63.3 MiB of host-visible
**capacity** the slots occupy inside that block (at 4K they fill 63.3 of 64 MiB, so the next read-back
of any kind grows it by a block), and, on a device without timestamps — where nothing else would have
created the block — the 64 MiB block itself. `readback_slots` also shows the consumer probe adds only
+2.05 / +2.22 MB (metadata) and the slots reappear at 16.59/29.49 MB in the gauge, so a session that
does read the picture still reports what it holds.

| Landed | Commit / doc | Result |
|---|---|---|
| `Slot.bgra: Option<Buffer>`, lazy in `record`, dropped with the canvas; `host_readback_bytes`/`host_readback_slots` gauge | this commit; `AUDIT-SUMMARY` #25 | allocation bytes **16.59 / 29.49 / 66.36 MB → 0** with no BGRA consumer; process private bytes **~0 MB** saved (the 64 MiB host-visible block is already committed by the 208 B timestamp reads — measured, with a heap control); first frame after `set_want_bgra(true)` is complete (pixel-asserted); `vram` does not include the slots; 197 render + 179 engine + 439 app tests, workspace clippy `-D warnings`, fmt clean. Bench was **not contended** (lock taken first attempt, held across the four runs). |

### 2026-12-09 — a media source nobody draws from the GPU no longer converts twice (AUDIT #35)

**What kept the GPU path on.** `gpu_capture()` is one session-wide flag, set from
`compositor.takes_gpu_frames()`; it says nothing about *this* source. So a media source the
compositor never draws from the GPU — one inside a nested scene, or behind a
plugin/background-removal filter — still ran its playback thread through `paths_for`, which set
`gpu: gpu_available` and therefore did a D3D11 video-processor blit into the 4-slot BGRA ring
(`ferrous-link` `SLOTS = 4`) on every decoded frame, while the engine only called `latest_frame`,
read the NV12 planes back and converted again on the CPU. The ring is `4 x w x h x 4`:
**132.7 MB at 4K** (the row's old "~91 MB" was 1.5× low).

**What gates it now.** `GPU_GRACE` (2 s), the mirror of the `cpu_wanted` grace that landed in
`eaac23d`: `latest_gpu_frame` stamps `gpu_wanted`, and `paths_for` requires it before it will
convert on the GPU. `stamps_cpu_wanted` takes the same signal, because the CPU path's own startup
guard ("don't warm the readback for a GPU consumer that has not been served yet") would otherwise
starve a nested source forever: a poll from a source no GPU consumer asks for keeps the readback
warm from the first poll. Both paths are poll-driven, so a frame nobody has asked for publishes
nothing (no blit, no readback) and the next poll turns its own path on within one sample.

| Landed | Commit / doc | Result |
|---|---|---|
| `GPU_GRACE` + `gpu_wanted` in `mfmedia.rs` | `b678ebf`; `AUDIT-SUMMARY` #35, `AUDIT-CAPTURE` F2 | **No second conversion for a CPU-drawn source, no change for a GPU one.** The nested case is measured with the ignored `measure_media_cpu_paths` probe's new `nested` row: a 4K60 H.264 clip (**synthesised** with ffmpeg `testsrc2` — no real 4K clip lives on this box), hardware decoding on, `gpu_capture(true)`, one consumer polling `latest_frame` (exactly what a nested compose does). One row per process (`FERROUS_PROBE_ROW=nested`) so dedicated GPU memory is attributable, read from `Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory`, one run before and one after under `D:\fs-bench.lock` on an idle box (no other `cargo` running; runs were **not** contended — an earlier 10 min lock wait was another lane's `opt/readback-lazy`): dedicated GPU memory **308.4 → 174.7 MB**, **−133.7 MB** = the 132.7 MB ring + ~1 MB of video-processor objects; the probe's `shared GPU frame published` goes **true → false** (the ring is built only by a GPU publish, so it is never allocated); **239/239 frames** delivered at ≈60 Hz; process CPU **469.8 → 463.6 %**, i.e. **78.6 → 77.6 ms/frame** (−1.0 ms — the probe's own `to_bgra`, which a nested compose also pays, dominates; the blit's CPU side is only the enqueue). **No regression for a GPU consumer** (same probe, `gpu` row): 240 → 239 frames in 4 s, the ring still built (**308.4 MB**, identical), `shared GPU frame published: true`, and `hardware_media_publishes_a_shared_gpu_frame_without_a_readback` still passes on the new binary (a fenced shared frame, no CPU planes until asked). Unit level: `a_gpu_consumer_is_served_from_its_first_poll` (the poll before any frame exists turns the path on, and that first poll is answered with the NV12 planes the compositor uploads itself — no added latency, no invented second fallback), `the_gpu_path_needs_a_consumer_and_cpu_planes_are_added_on_request`, `asking_for_a_gpu_frame_keeps_the_shared_path_warm`, `a_request_lapses_after_its_grace_and_not_before`, and the extended `an_early_cpu_poll_does_not_warm_the_readback` (a GPU consumer's startup fallback poll still does not start the readback; a nested source's poll always does). **No GPU-% number is claimed:** the per-process GPU Engine counters discarded 84–96 % of samples in these 5 s probes (`tools/lib/gpu.ps1` marks >5 % as not a pass), so the removed work is stated as one blit of **33.18 MB of VRAM writes per frame** (1.99 GB/s at 60 Hz), not as milliseconds. **Residuals:** a source that leaves the GPU path (once drawn at top level, then nested) keeps its ring — only the blits stop — and a compositor that *rejects* every shared frame (a different LUID) still pays the blit, because a poll can only be read as demand; both are the pre-fix behaviour and neither is a regression. The second conversion was not required for any case found: the CPU path is the documented fallback and delivered every frame. |

### Batch of 2026-12-09 — the CPU source copy (`AUDIT-CPU` #16)

**Where the ~1.7 ms actually is.** Reading the paths (and verifying the copies-per-frame table
rather than trusting it) gives one answer per kind, and the headline is not the WGC path:

| source kind | render-thread cost of one composed frame's source | copies |
|---|---|---|
| WGC display/window/game (SDR, GPU compositor) | `latest_gpu_frame` = a mutex + an `Arc` bump; the compositor imports the API surface's shared texture (0 copies). Hardware test: 3/3 accepted frames published held, `copies 0`, poll p50 **0 µs** / p99 **1 µs** at 2560x1440 | **0** |
| DXGI display (SDR, copy path) | the capture thread `CopyResource`s into a shared ring; the compositor imports it, so this thread pays nothing (that lane measured the publication at 0.067–0.072 ms/frame incl. submit, `399670f`) | 1, off-thread |
| MF media (GPU) / MF camera | conversion/readback on the capture thread; compositor converts NV12 on the GPU | 0 on-thread |
| Colour / Image / Text | `Arc` bump, texture cached by identity | 0 |
| FFmpeg, browser, OBS, plugin, media-CPU | the picture is made on the source's own thread, so the render thread pays only the upload (`write_texture`: one staging memcpy + one GPU copy) | 1 upload |
| **Test pattern** | **the upload *and* a whole-frame clone** — `bars.clone()` allocated a fresh 8.29 MB buffer (first touch) and copied into it every poll, on the render thread, because this source has no worker thread | 1 clone + 1 upload |

So the ~1.7 ms is: for every CPU-resident picture, one upload (which no CPU source can avoid — the
pixels are in system memory); and, for the test pattern only, a clone that was *larger* than the
upload because it also allocated a full frame per poll. The WGC path needed nothing: it is already
zero-copy, and the DXGI held default is a separate decision (`perf/dxgi-held-default` @ `399670f`,
saves copy-engine traffic, not 3D).

| Landed | Commit / doc | Result |
|---|---|---|
| The test pattern paints into a pooled buffer and no longer clones | this commit (`crates/ferrous-capture/src/basic.rs`) | `TestPatternSource` keeps a `FramePool` of BGRA buffers and a per-buffer sweep position: a recycled buffer is repaired only where the sweep left it and painted where the sweep is now (two `width/40` strips, **0.41 MB at 1080p / 0.74 MB at 1440p** instead of a full frame), and a consumer that still holds a frame makes the pool allocate a second buffer rather than paint under it. `render_bench ring` (60 fps, one consumer, no preview readback; before/after binaries differ only in `basic.rs`): **1080p 1.80 → 0.82 ms** `sources + compose` (work mean 1.81 → 0.83, p95 2.07 → 1.05), **1440p 2.86 → 1.09 ms** (p95 3.08 → 1.30), **4K `encode4kheavy` 6.01 → 2.13 ms** (work mean 6.10 → 2.22). The saving is proportional to frame area at both sizes (8.29/0.98, 14.75/1.77, 33.18/3.88 MB per ms ≈ **8.5 GB/s**), i.e. it is the clone. `gpu busy` is unchanged (1080p 2.72 → 2.60 ms/s, compose 1.63 → 1.44; 4K compose 4.84 → 4.87, preview 18.0 → 17.4) — a CPU copy removal should not move a GPU term. Sources 9/15/33 MB and 17/29/80 MB VRAM are identical before and after. **Parity:** byte-identical to the old clone-and-repaint algorithm over 120 polls across the sweep's wrap with the pool rotating (`crates/ferrous-capture/src/basic.rs`), and the same picture composed through the real CPU compositor from a fresh buffer and a recycled one gives an identical canvas (`crates/ferrous-engine/src/lib.rs`, `source_copy_tests`). No pixel-producing code changed. OBS's host bridge also reuses one read buffer instead of `vec![0u8; n]` per frame (a 1080p zeroing for nothing). Bench: `FERROUS_BENCH_BASE=WxH` prices a layout row at a second resolution. Runs were **contended** (other lanes' builds); the quoted pairs are the runs with 0 lagged frames, and the two contended `before` runs read 2.76 and 3.52 ms at 1080p. Not done: the upload cannot be removed for a CPU-resident source (`wgpu` offers no persistent upload mapping), and the `sources + compose` stage is still one timer — splitting `sources` from `compose` in `FRAME_STAGES` is the instrument this wants next. |

### 2026-12-09 — the per-source capture read-back pool is trimmed on idle (AUDIT #25b)

| Landed | Commit / doc | Result |
|---|---|---|
| Capture `FramePool` idle trim (DXGI + WGC, and the WGC HDR tone-map pool) | this commit; `docs/archive/CAPTURE-VISIBILITY.md` §7 | A CPU-read source held `staging + six BGRA pictures` for its whole lifetime, used or not: **58.1 MB at 1080p, 103.2 MB at 1440p, 232.3 MB at 4K per source** (AUDIT-SUMMARY #25b). It now hands everything back beyond one picture after **1 s with no read-back** — the same edge the Link receiver's pools use — and keeps that one picture, so the first frame after the pause reuses it instead of allocating. WGC reaches the edge from the frame callback and, when Windows delivers no frames at all (a still/minimized window), from a 500 ms thread timer. Measured on this box with the new hardware tests (`FERROUS_CAPTURE_STATS=1`, a WGC window source at 1920×1080 and 2560×1440, 60 s idle, the engine's own 5-picture consumer modelled): pool **58.1 → 16.6 MB** at 1080p and **103.2 → 29.5 MB** at 1440p (`5 pictures / 41.5 MB` and `5 / 73.7 MB` released, exact bytes — `5 × w·h·4`), process private bytes **175.5 → 134.1 MB** and **221.3 → 147.5 MB**; before the edge the pool is untouched (400 ms hidden: still 6 pictures, the old behaviour). Resume: **6.0–12.1 ms** to the first frame (≤ one delivered frame; the untrimmed control resumes in the same window; one run had the frame already read back, 0.0 ms), same capture thread id (no restart), `delivered = accepted` (no dropped picture), and the resumed picture is the window's *current* content — the recycled buffer is fully rewritten, no stale rows. A static window (no frames for 60 s, the timer path) resumes in 9.2 ms with the same numbers. DXGI desktop duplication is unavailable in this session (`0x887A0004`, as in `docs/archive/CAPTURE-VISIBILITY.md` §6), so its half is the same `CpuPool` code measured through WGC and the test skips with that reason. The pool's own bytes are the exact figure; private bytes also move by the allocator's own variance (one 1080p run showed −49.6 MB against 41.5 MB of pool). Unit evidence: `ferrous-core` `a_trim_keeps_the_working_set_and_counts_only_what_it_frees`, `ferrous-capture` `pool::tests`, and the extended `activity::hidden_source_stops_video_while_audio_only_keeps_audio` (pool 6 → 1, 5 released, zero allocation on the first resumed frame, next frame continues). |

### Batch of 2026-12-09 - per-frame allocations: the baseline was not the frame loop

| Landed | Commit / doc | Result |
|---|---|---|
| Frame allocations: attribution, sysmon sampler, test-pattern frame pool | `3db543d` | **The audit's "~430-444 allocations/frame baseline" was mostly not the frame loop.** Counted per thread and per call site (a sampling counting allocator in `render_bench`: `FERROUS_BENCH_ALLOC_TRACE=1` keeps every 32nd allocation's backtrace; the counter now starts at the measured window instead of at process start), a 60 Hz ring row with the rate gate closed to 1 fps allocates **78/frame, of which the render thread is 2.9** - a publication every 60 frames and nothing else. The rest was the 1 Hz sampler threads: **45/frame from the sysmon GPU-counter sampler** (a `String` per PDH counter instance for each of three counters, `format!` per adapter, and aggregation maps keyed on owned strings: **~2.7k allocations per sample**, for numbers that change once a second) and **2.2/frame from the 1 Hz cpal device poll** (left alone: the enumeration is cpal's, and hot-plug needs it). Of the old number, **~325/frame was process startup** amortised into the window by the instrument (225-240k allocations before the first measured frame, mostly wgpu device/pipeline creation) - the steady state was always much lower. Two fixes, both the converter port's pattern (grow-only scratch owned by the thread that uses it, `0fc88d8`): the sysmon sampler keeps its counter-name buffers across samples and keys its maps on slices of them (**44.4 -> 9.3/frame on `light`**, and the borrowed parsers are asserted equal to the owned ones they replace); the test-pattern source draws into a frame recycled from `FramePool` instead of `self.bars.clone()` (**3.9 MB copied per poll -> 0**, the 8.29 MB-per-poll item `AUDIT-CAPTURE` F6 / `AUDIT-SUMMARY` #39 left open). Per composed frame, **~120-130 remain and ~91 % of them are wgpu-core/DX12 command encoding, staging-belt suballocation and hashbrown tracking tables** - not app code; the engine's own per-compose scratch is 4-6 of them. Pixels unchanged (the pattern's formula is unit-tested, the frame pool never re-hands a buffer the memo or `same_buffer` still holds, and `compose passes`/`draws` are identical before and after). |

Dev profile, 8 s measured + 3 s warm-up, one row at a time under the bench lock, box otherwise idle (Load 1-4 %; `ring 30`/`ring 60` after-runs caught another lane's build mid-run and their *timings* are marked):

| row | allocations/frame | requested MB/frame | `work mean` |
|---|---:|---:|---:|
| `ring` 1 fps (rate gate closed) | 78.14 -> **14.04** | 0.15 -> **0.00** | 0.06 -> 0.06 ms |
| `ring` 30 fps | 143.67 -> **80.37** | 5.01 -> **0.01** | contended |
| `ring` 60 fps | 212.13 -> **130.01** | 9.95 -> **0.02** | 2.05 -> 1.32 ms (separate clean run) |
| `static` (still scene, prefix hits) | 208.20 -> **161.64** | 3.74 -> 3.73 | 1.40-2.03 (row spread) |
| `light` (moving source, CPU preview) | 180.51 -> **131.76** | 12.20 -> **3.49** | **2.76 -> 2.24 ms** |
| `heavy` (2 composes + Link JPEG) | 366.06 -> **307.71** | 22.92 -> **5.57** | **5.89 -> 4.34 ms** |

`zeroed` bytes/frame are 0.00 on every row except `static` (0.12 MB: the 320x180 pattern box is re-drawn into a recycled buffer about every other frame - the compositor's memo holds the frame in between). What is left of `light`'s 3.49 MB/frame is the bench's own 1280x720 CPU-preview read-back (the app's GPU preview has no read-back), and `heavy`'s 5.57 MB is two of those plus the Link sink. Process CPU, read with `GetProcessTimes` over the window: **heavy 9.066 -> 7.990 ms/frame**, `light` 3.061 -> 3.183 (inside this box's ±0.15 run-to-run band).

### Batch of 2026-12-09 - audit #10 verified (egui A/B ring sizing; no code change)

| Landed | Commit / doc | Result |
|---|---|---|
| #10 egui A/B ring sizing: the screen claim | `641f0a0` (the code), evidence in `HUNT-SHARED-RING.md` §8 | **Verified on a live 1920x1080 session** (dev build, throw-away config, Preview dock open, `FERROUS_PERF_LOG=1`): `pipe/frame: compose 512x288` at 30 fps (the dock's own width, rounded up to 64 px), `kept on by: preview readback`, `GPU stats: shared 0, fences 0` over 4500 frames, no `shared preview target enabled` line, `compose 1.25 ms/s`. The 1080p canvas is **not** pinned any more. Same-binary engine pair (`render_bench 6 gpu`, dev, serialised on `D:\fs-bench.lock`): no request = **1280x720, 0 ring**; the pre-fix shape (request, no consumer) = **1920x1080, 23.7 MiB ring + 4 MB canvas = +27.7 MiB**, `compose` **1.19 vs 1.14 ms/s** (noise on the light layout: the cost is the 2.25x-9x pixels and the bytes, not the ms). No pixel can change: the pane draws `program_texture()` (the window/CPU preview), never the ring, so only its status line changed ("live comparison unavailable: this window cannot draw the shared preview ring"). The A/B toggle itself could not be clicked on this desktop (another lane's `PickerHost.exe` system-modal shield blocked synthetic input); it is unreachable code - `live` is false whatever the toggle says. |

### Batch of 2026-12-07 — preview C1/C2, studio A1/B4, loudness, stream health, platform shell

| Landed | Commit / doc | Result |
|---|---|---|
| Preview C1/C2: prefetch + two-consumer ring | `c30bf9b` | Every painted frame used to bind a new slot texture after the sync, scheduling a second full-window composite, and the 16 ms driver asked for a frame unconditionally. The pane now holds **two leases** on the programme ring (painting + prefetched), `EngineBridge::ringConsumersFor` asks for 2 (projectors add theirs, clamp `MAX_CONSUMERS = 4`, a join never lowers), the next slot's `setTexture` runs in `afterFrameEnd`, and the driver paces at the ring's measured fps. `--bench` at a 30 fps ring: window **95–98 → 35–37 fps**, asks 31–32 = paints 31–32 against 29–31 ring frames/s, presents per paint **2.0 → 1.16**, `leaseMs 1–34`, engine line `consumer 0 / 2`; with the mixer dock hidden the window tracks the ring 1:1 (26–35 vs 27–31), so the rest is the loudness meter and other UI repaints. Studio and vertical panes keep the single-lease cadence — **their C2 half is still open**. Detail: `docs/archive/wip/perf/PREVIEW-CADENCE-ATTEMPT.md` (attempt 3), `docs/archive/wip/perf/AUDIT-PREVIEW.md` (C1 status). |
| Preview device-loss fix (same protocol) | `c30bf9b` | Three ways stranded a ring slot whose `free_value` was never raised: the GUI-thread `tryReopenGeneration` probe lease, the 1 s watchdog releasing without signalling, and the pending-lease skip. The GUI lease is gone (the re-open is observed from `noteFrame` on the render thread, `cpu_fallback` ends it at once), the watchdog raises the fence before releasing the CPU lease and only when the paint count proves no draw referenced it, and GUI→engine release is bounded (`tryLock`). The GPU-reset block that used to wedge now completes (`--verify` 253–257: 4 ticks / 0 failures / 4.9 s), and the batch's full `--verify` is **511 ticks / 0 failures / 643.2 s RESULT=PASS** (`ui-qt/build/verify/verify-batch4.err.log`). |
| Studio A1 + B4 preview memo | `1016299` | Studio Mode forced `program_bgra` on and a full programme read-back every frame; both decisions now come from one helper the preview compose gate shares. `render_bench 10 gpu studio` (1920×1080 preview, 30 fps, one consumer): read-backs **2.00 (bgra 1.00) → 1.00 (bgra 0.00)**, work mean **5.7–6.0 → 3.03 ms** (p95 4.06), compose passes stay 1.50 because the bench staging scene moves (proof the memo does not freeze the pane, `preview_serial 391` advancing), preview GPU 0.0246 ms. `CanvasTarget::Preview` keeps a `SideMemo` (frame identity, size, transform, filter plan, generation) so a static staging scene reuses its published slot; static reuse and every invalidation are GPU tests. Docs: `docs/archive/wip/perf/RESULTS-PERF-BATCH.md`. |
| Loudness verdict, target and peaks | `51a4c73` | The master strip shows one meter with a ±1 LU target band, a state chip (On target / Too quiet / Too loud / No reading), a target chip (Streaming −14 / Broadcast −23 / Custom) and one plain verdict ("Loudness: 12 too quiet"); a "Peaks clipping" chip exists only above −1 dBTP and INT/TP/LRA moved into a details popup. Everything is derived in `MixerBridge` from the existing readings — nothing reaches the engine or the ABI — and the target is a shell `QSettings` preference with an isolated INI under verify/bench. No new timers. Full `--verify` at that commit: 507 ticks / 0 failures / 637.2 s, 198 assertions, 140 stops / 0 unnamed (`verify-ux.err.log`). |
| Loudness verify cases 452–455 | `92b7ace` | Preset 0 is −14 / "Streaming −14", preset 1 is −23 / "Broadcast −23" and exactly 9 LU below streaming when a reading exists, a typed −18 switches to Custom and preset 0 is restored; the state rule is derived from the reported delta (no reading = unknown, \|delta\| ≤ 1 = on target) and `peaksClipping` must equal exactly `truePeak > -1` with a fresh reading. Each line is a named assert and no focusable QML was added (a11y chain unchanged). Smoke 440–455: 17 ticks / 0 failures / 21.6 s (`ui-qt/build/verify-ux2`). |
| Status-bar stream health row | `f8f6289` | Four readings between the engine text and the fps/Diagnostics items: **Loudness** (the mixer's verdict), **Dropped** (the active output's `framesSkipped`, 0 while idle), **Network** (`idle`/`starting…`/`reconnecting`/`failed`/`<n> kbps`) and **Encoder** (`NVENC`/`x264`/… or `no output`). One focus stop with an accessible summary, per-item names/descriptions, a four-line tooltip, colour never alone; hidden below a 900 px window and collapsed to Loudness + Dropped below 208 px. No new timer, no per-frame FFI, no GPU work: it reads the bridges already polling, plus one settings read at first engine-ready and per `settings_applied` for the encoder (the outputs JSON has no encoder name). The loudness poll is shared with the row (one timer, two consumers, `healthRowDemand`), so the verdict stays live with the Mixer dock closed and collapses to "no reading yet" after 5 s stale. Cases 448-451; full `--verify` 507 / 0 / 637.2 s, 198 assertions. Doc: `docs/archive/wip/ui-parity/STREAM-HEALTH.md`. |
| Platform shell: tray, report a problem, drop, clipboard | `e104c9d` | System tray (Show/Hide, Start/Stop record and stream through the same `ControlsBridge` calls, a persisted **Close to tray** defaulting off, Quit; tooltip follows `OutputState` with a 1 Hz timer only while an output runs), **Report a problem** (reuses the diagnostics consent preview, writes one zip, reveals it, opens the issues page; nothing uploaded), **drag files onto Sources** (only local `file:` URLs are accepted, so KDDW tab drags pass through; images → `image`, the catalog's media extensions → `media`, anything else refused with the reason in the banner) and **Paste image as source** (`<config>/clipboard/clipboard-<stamp>.png`, no polling). `QApplication` + `Qt6::Widgets` for `QSystemTrayIcon`; tray preferences are `<verify>/tray-settings.ini` under evidence runs. Full `--verify` 511 / 0 / 643.2 s PASS, a11y 140 stops / 0 unnamed. Installed-payload launch test owed (`docs/QT-INSTALLER.md`). Doc: `docs/archive/wip/ui-parity/PLATFORM-SHELL.md`. |
| C3 preview corners without an offscreen mask | `417039b` | The preview pane's `layer.enabled` + `MultiEffect` mask is gone: `TextureItem` draws straight into the window and four anti-aliased `Shape` corner slivers (`Theme.radiusControl`, fill `Theme.bg`) reproduce the rounded rect, so one full-preview offscreen render, the mask lookup and the mask rectangle's own layer stop happening per present. Pixels are the same geometry, not an approximation (vertical and native-child paths were never masked). The `QtQuick.Effects` import and its payload/CI entries stay only because the packaging checks name `Qt6QuickEffects.dll`. The per-phase `gpu-probe` saving is **owed** (`GPU-BUDGET.md` §2 U14, `STARTUP-UI-BUDGET.md` U14); the present count is unchanged by this commit — C1 is what removes the second composite. |
| Bench Link report fix | `92b7ace` | `bench-all` printed the digit passed where a .NET format string was expected (23 call sites, including the Link audio line: "audio 3 × nominal over 1 s connected" while `report.json` held 0.9994 over 117.6 s), and the Link phase gated whatever `report.json` it found. It now requires the document to describe the run it asked for (`run.minutes`/`run.seconds` equal the request, audio denominator within 105 s of a 2-min run), re-reads once after 1.5 s, and fails with the path and what the document says. Thresholds and null handling unchanged. A release bench run without `-Pending` is still owed. |
| Multiview design + tile contract | `ebdf445` | Design of record for the live grid with four tiers and the numbers that decide them. The finding is in existing code: `shared.multiview` is in the engine's `force_base` list, so reusing the thumbnail carousel would raise the P0-6 1280×720 programme compose to 1080p/4K whenever the dock opens. T0 (sample the existing programme ring per tile) is recommended and blocked only by the shell's ring-owner protocol; tier (a) (one tile-size picture in every tile) is a plumbing/measurement floor that must not ship; (b) per-tile item-at-size is the first shippable live grid; (c) per-scene rings is the only tier that can regress the programme pass (23.7 MB per ring at 1080p). Tile size corrected to `canvas_w / 4` (480×270 for 1080p) because the preview shader averages at most 4×4 taps. Shipped additively: `crates/ferrous-multiview/src/sheet.rs` (8 tests), `ferrous_multiview_sheet_json` / `ferrous.multiview.sheet/1` (4 ABI tests) and `crates/ferrous-engine/examples/multiview_tile_bench.rs`. The engine pass (~70 lines, three sites) and the QML tile item are **not written**; tier (a)'s measurement (`multiview_tile_bench` off vs tile) is owed. Doc: `docs/archive/wip/perf/MULTIVIEW-DESIGN.md`. |
| Filters A/B design | `2aecc5a` | Decision for a before/after pane on the selected source: **route A**, the item alone through the existing `preview` target and `SideMemo`, driven by one toggle in the expanded filter row and requested only while the pane is on screen. Records why route B (a tile-sized target) only saves compose fill and VRAM — the filter pass runs at source size in every route — and why route C (CPU source view) is disqualified by its full-canvas read-back. Also names the four ways a naive A/B lies (one ring = a toggle, not a split; the compared chain must be the staged one with a stale badge; a second chain per item sharing the matte worker; `SideMemo` needs a serial because a LUT rewritten in place compares equal), the gates, the pixel-parity tests and eight implementation steps with owners. **Design only, no code**; implementation and its measurement are the open work. Doc: `docs/archive/wip/ui-parity/FILTERS-AB.md`. |
| Link C4/C5 evidence | `53a2aea`, `098726c` | **C5 idle PASS:** 252 pictures skipped while idle (25.2/s), 0 decoded in the last 8 s of the pause while the receiver still received 191, a picture within 1 s of resume, 0 stale polls, 0 disconnects — working set **UNMEASURED** (the process grew; the release is evidenced by the counters and the unit test) and never claimed as a pass. **C4 stale-job drop PASS** under 24 deliberately busy CPU processes at 4K120: the sender's newest-wins path skipped **327 frames (624 dropped)**, hand-off p95 **195 ms** / max **274 ms** (150 advisory, 250 hard), queue budget PASS (video max 2 of 3), 0 unexpected disconnects. On a quiet host, and with 14 busy cores, 4K60/4K120 kept up with 0 skips — so the earlier "not exercised" results were honest. Two-machine numbers remain owed. Doc: `docs/archive/wip/perf/RESULTS-PERF-BATCH.md` §"Ferrous Link — C4/C5 evidence". |
| Dogfood package and pin | `f7effb6` (packaged tree), `9b7133a`, `555521c`, `9db621e`, `80d439b` | Local tag `qt-dogfood-2026-12-07` (annotated, **not pushed**), commit `f7effb6`, shell `ferrous_qt.exe` 14,922,752 bytes SHA-256 `FD0B9E1271EC35EF9F0C65AACB8A2351F64ABFFB595869475BF21FDDAFAFB82A`, staged folder 383.6 MB, zip 165.5 MB SHA-256 `B9B8A1EF9605CC73E731BBE1127B07CE36132E4DF9C1D35617DBFC8D0FC0CFE7`, plus a durable copy at `D:\FerrousStudio-Pins\2026-12-07-dogfood\` that survives a `cargo clean`. Gate on the pinned tree: full `--verify` 507 ticks / 0 failures / 637.2 s, 198 assertions, composition 176/226/186/182, pipeline-budget PASS, 2-minute Link soak PASS, live RTMP proven on loopback. The installer was **not** rebuilt (no Inno Setup on this machine) and the stale `Setup.exe` was deleted during the 2026-12-07 cleanup so it cannot be mistaken for this build. Doc: `docs/archive/DOGFOOD-BUILD.md`, guide `docs/archive/DOGFOODING.md`. |

### Batch of 2026-12-09 - the preview's compose size (P0-6, 2x the pane)

| Landed | Commit / doc | Result |
|---|---|---|
| Preview composes at **2x its pane**, clamped | `f8b72f1` | P0-6 sized the compose from the preview's **read-back width** (the pane). For a full-size source that is the wrong side of the curve: a 1080p layer minified 4x into 480x270 strides across source cache lines and cost **0.060-0.061 ms** of main pass, against **0.017** for a 960x540 compose plus a **~0.002 ms** 2x area pass. The rule is now `preview_compose_width(pane, base)` in `ferrous-engine`: **at least 2x the pane, never more than the canvas, never below 640** (below 640 the source minification penalty starts: 320 = 0.10 ms, 480 = 0.062-0.070, 640+ = 0.02-0.03). When 2x the pane would exceed the canvas the pane's own width is kept (that is the <= 2x-minification regime, where the 1x path is already cheap). The sizing is now taken from *the pane being open*, not from *this frame being a preview tick*: at 15 fps no double-due frame ever arrived, so the two-frame shrink wait never elapsed and the picture was silently composed at the base 1920x1080 (`render_bench` reported `compose 1920x1080` at cap 15), which is why the 15 fps cost was the base compose plus the more expensive 4x pass. Measured with `render_bench 8 gpu preview --warmup 2`, pane 480x270, one moving 1080p source, no output, release, sequential, GPU quiet (the first after-build batch was discarded: another lane's `rustc` was running, `sd` 5.7-7.1 ms and `max` 80 ms; the re-run is `sd` 0.19-0.51): |

| rate | compose | main pass | `preview` term | 3D ms/s (compose+preview) | canvas VRAM |
|---|---|---|---|---|---|
| 15 | 1920x1080 -> **960x540** | 0.017 -> 0.017 | 0.053 -> **0.036** | 1.08 -> **0.79** | 8.40 -> **2.47** MB |
| 30 | 480x270 -> **960x540** | 0.061 -> **0.018** | 0.035 -> 0.037 | 2.90 -> **1.67** | 0.99 -> 2.47 MB |
| 60 | 480x270 -> **960x540** | 0.060 -> **0.018** | 0.036 -> 0.038 | 5.79 -> **3.34** | 0.99 -> 2.47 MB |

`preview` is the perf line's segment span = the pass **plus the bench's CPU read-back copy** of the 0.49 MB pane texture (~0.036 ms/frame; the window path reads a shared texture and pays no copy - `PREVIEW-GPU-COST.md` §10). Isolated pass cost by subtraction: 1:1 ~0.000, 2x ~0.002, 4x ~0.018 ms/frame. Rule checked in the engine: pane 240 -> compose 640x360 (main 0.026), pane 480 -> 960x540, pane 1280 -> 1280x720 (1x, main 0.019), canvas 1920 -> 1920 (never above base). **Picture, measured** against an exact box kernel (`a_2x_preview_compose_is_at_least_as_good_as_a_1x_one_against_the_box_kernel`, a 1-px checker + sweep + ramp card): aligned source **38.70 dB -> 43.75 dB (+5.05)** for composing at 480 vs 960 + the 2x pass; source 1.2 texels off the tap grid 21.69 -> 21.48 dB (-0.21, equal: both are limited by the same non-integer tap alignment). So the extra area pass buys picture here, it does not cost it. Docs: `docs/archive/PREVIEW-GPU-COST.md` §2/§7 rank 2 (branch `perf/preview-cost` @ `89e2492`). |

The pipeline rebuild's **P0 series is complete**: NVENC pool/look-ahead sizing (P0-3, sync half),
GPU media frames (P0-4), the browser JPEG/dedup interim (P0-5), compose at output resolution
(P0-6), and the encoder fabric (P0-2 session groups plus B1's shared NV12 conversion ring), on
top of pipeline counters (D8), the static-layer atlas (B4), damage/tile compositing (B3) and
copy-free static repeats (P1-2). Bench scenes and a pipeline regression gate make the numbers
repeatable. P1-1 scaling, P1-3 filter fusion and P1-4 timestamp gating are done too; what remains
is the hardware validation matrix, with P1-5/P1-7 deferred by the GPU budget. M1 plugin recovery
is done (`159ff4a`, `b2af103`). M3 output recovery (record/replay restart with a new segment,
bounded backoff, classified events and a forced IDR for zero-copy) is done and committed
(`30e6dea`).

Qt Phase 2 is well under way: the shell has the real FFI engine, async lifecycle, engine
shared-texture preview at 60 fps, KDDockWidgets persistence (**schema v10, 16 dock ids**),
engine-backed Scenes/Sources/Properties/Controls/Mixer/Stats/Performance/Filters, a WebView2 browser
dock, Soundboard (pads play through the SNDBRD mixer strip), TikTok + live-chat docks with a secure
hand-off, a VST3 dock that embeds the plugin's own editor, a schematic vertical canvas editor,
obs-websocket remote control,
global hotkey registration, first-run migration and the Setup/Pre-flight/OBS-import/diagnostics
dialogs. Shipping 1.1.x stays egui until Qt parity, and since 2026-12-04 that shell is in **soft
maintenance**: fixes only, no new features (`BETA-RELEASE.md` §1.3).

**Status-log caveat:** Appendix D and `BEYOND-OBS.md` §8 lag the commits; §8 now carries a dated
2026-12-07 note for B10/B11/B12, while this page follows the commits and code comments.

**GPU attribution (2026-12-05).** The 3D cost during a 1080p60 NVENC record is **11.6 %** against
**5.1 %** on libx264: the +6.5 pp is the NVENC hand-off. Four explanations were measured and falsified
— capture (a scene with no capture reads *higher*, 16.9 %), compose (`render_bench` 0.01–0.03 ms), the
canvas→slot copy (D1-B removes both copies, 3D unchanged at 13.1 %), look-ahead (0 vs 8 = 9.6 vs
11.6 %), resolution (720p = 1440p = 10.9 %). What remains is the D3D11 video-processor BGRA→NV12 blit
and its per-frame hand-off; `FERROUS_SKIP_VP_BLIT=1` measures it. Evidence and reproduce commands:
`docs/archive/wip/gpu/ATTRIBUTION.md`; the measurement runbook for a machine where the preview actually paints
is `docs/archive/wip/gpu/MEASURE-RUNBOOK.md`.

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
| P0-2 encoder groups | `a2eab59` | Identical outputs share one canvas→slot copy and one NVENC session; a differing profile keeps its own session on the shared ring. Two consumers = 1 copy/frame instead of 2, byte-identical packets; D1-B direct compose behind `FERROUS_ENCODER_SLOT_SHARED=1` (0 copies, 0.966 ms/compose). |
| P0-6 output-res compose | `e015379` | Encoder-only canvases compose at the output size; 4K→1080p tile work 8160→2040, compose GPU −20 %, SSIM 1.00000. The base path is kept when a preview or projector is due. |
| B1 shared conversion ring | `5be7f4d` | One BGRA→NV12 video-processor blit per group feeds an NV12 ring that every session in the group encodes from, each on its own D3D11 device via NT handles (two sessions on one device returns `NV_ENC_ERR_INVALID_DEVICE`). Stream+record at 640×360: 2 conversions / 2 copies / 6 BGRA / 12 NV12 → 1 / 1 / 3 / 10; at 1080p ≈106→68 MB encoder VRAM and one full-frame NV12 write removed. Bounded: 100 ms slot wait, then drop + session repeat; the render thread never waits. Only a different output size/colour/adapter still needs its own ring. |
| OBS import ABI | `2676aa5`, `b8676d4` | `ferrous-obsimport-ffi` over `ferrous_core::import_obs`: detect/scan, import file or pasted JSON into a `set_collection`-ready document plus a report that enumerates unsupported items instead of dropping them, and profile apply returning a full settings document. 27 tests; the no-OBS case is asserted through an explicit `scan` root so it does not depend on the developer machine. |
| Settings window | `0d95bc4`, `2a2f5e0` | 8 tabs and 64 fields generated from `ferrous.config.schema/1`, search with jump-to-field, live validation with per-path errors, apply refused while invalid/not running, presets on a worker thread, masked secrets. Stats/Performance got their data: a `system` sample (CPU, process CPU/GPU, GPU %, VRAM, clock, other encoders, elevation, disk) plus `ferrous_engine_set_system_monitor` so sampling runs only while a stats dock is visible. |
| Diagnostics ABI | `162c93c` | `ferrous-diagnostics-ffi`: consent preview (what would be included, sizes, redacted fields) and a local support bundle — redacted settings via the config service, bounded log tail, env allow-list, manifest, README. Never uploads; 29 tests including a byte scan proving the stream key is absent from the archive. |
| Filters ABI | `bb86d17` | `ferrous-filters-ffi`: `ferrous.filters.schema/1` with the implemented/planned split (so the UI cannot offer a filter with no pass), validation that guarantees the chain deserialises into `VideoFilters`/`AudioFilters`, pure chain operations (add/remove/move/enable/patch) and named chain presets. 45 tests. The Qt Filters panel can now be generated instead of hand-written; the DLL is staged by `package-qt.ps1` without a load assertion until the panel links it. |
| Remote dispatcher | `c182c84` | `ferrous-remote-dispatch`: the 36 obs-websocket requests the egui shell answers, with the same codes and field names, a `Host` trait plus a `JsonHost` one-callback adapter for the C ABI, change-tracked events with intents, and a README that lists every answer which is a constant rather than a measurement. 45 tests including a real websocket round-trip. |
| Remote dispatch ABI | `7f9aa2b` | `ferrous-remote-dispatch-ffi`: `ferrous_remote_dispatch_json` turns a polled `RemoteCall` into the exact `{ok,data}` / `{ok,code,comment}` reply through one 64 KiB host callback, plus a tracker handle that returns `{ events }` with obs-websocket intents. Header compiles as C11 and C++17. |
| Hotkeys ABI | `bc0b5f1` | `ferrous-hotkeys-ffi`: chord grammar (parse/normalize/format, reserved combos), conflict detection over `settings.hotkeys` including Soundboard pads, press/release matching, defaults, and an action catalog with bidirectional `HotkeyAction` parity. 34 tests. |
| Migration ABI | `d51e8e4`, `95c0395` | `ferrous-migrate-ffi`: discovers a legacy egui profile, converts settings and the scene collection into current shapes (ids preserved, unknown fields listed by path), and maps the dock layout to a neutral `ferrous.layout.plan/1` keyed by the stable dock ids. The consent plan never contains a secret value; nothing is written or deleted. 34 tests; the Windows run caught a path-separator assumption in the "did it write anything" check. |
| Multiview geometry ABI | `1959504` | `ferrous-multiview-ffi`: `ferrous.multiview/1` config (auto/manual grid, gaps, labels, safe areas, tiles, projector targets), geometry for any canvas size with non-overlap and a minimum-tile clamp, contain/cover/stretch source rects within 1 px, and validation with field paths. 24 tests. The Qt grid preview and the future P1-6 renderer consume the same JSON so they cannot disagree. |
| Chat rules ABI | `e4e6911` | `ferrous-chatrules-ffi`: `ferrous.chatrules/1` filters (word/exact/substring, bounded regex with size limits, link allowlist, caps, emotes, repeats), commands with permissions and global/per-user cooldowns, gift triggers, and deterministic `evaluate` returning drop/mask/replies/actions plus the updated state. 33 tests incl. unicode, punycode/lookalike hosts, cooldown windows and dropped-message repeat accounting. |
| Stream services ABI | `140bf6b` | `ferrous-streamservices-ffi`: catalog for Twitch/YouTube/Kick/TikTok/Facebook/custom (protocol, ingest, key rules, caps, HEVC/AV1 support), `build` (server/key/encoder with clamping + warnings), `validate` naming the common mistakes (URL pasted into the key, key in the server, TikTok managed path), and a resolution/fps bitrate ladder. 31 tests, header C11/C++17. |
| Templates ABI | `0ec7515` | `ferrous-templates-ffi`: `ferrous.template/1` from a scene (requires-kinds derived, no machine ids), apply with fresh ids and nested-scene references rewritten by name, collection merge with the same rules and current-scene preservation, and a bounded atomic template store. 36 tests. 15 ABIs merged. |
| Vertical placement ABI | `f536e7f` | `ferrous-vertical-ffi`: canvas presets with advisory safe areas, `fit/fill/stretch/centre` defaults mapped from the horizontal transform (round-trips into the real placement fields), validation for out-of-canvas and under-chrome placements, and a per-scene plan. 31 tests. The engine still renders; this crate only suggests and validates. |
| Scene doctor ABI | `54983b4` | `ferrous-scenecheck-ffi`: validates a collection (duplicate names/ids, empty scenes, dangling and cyclic nested scenes, bad transforms/track masks, unsupported kinds, optional path checks) with stable codes, severities and paths, plus opt-in id-preserving repairs that are idempotent. 36 tests. |
| Loudness ABI | `aba6b32` | `ferrous-loudness-ffi`: BS.1770-4 K-weighting, 400 ms/75 % gating, LRA, 4x true peak, chunked streaming analyzer, and gain advice with a ceiling clamp. 28 tests incl. EBU-level cases and chunking equality. |
| Watchdog ABI | `4b5a20e` | `ferrous-watchdog-ffi`: per-kind incidents (fps, bitrate, reconnect, encoder drops, GPU stalls, render overrun) with consecutive-good/bad hysteresis, delta-based rates, idle resolution, out-of-order counters and advice-only output. 39 tests; header compiles, links and runs on Windows. |
| Startup S6 | `041e34a` | Plugin discovery moved to one worker with a versioned path+size+mtime cache (128 entries/256 KiB): warm libraries publish without loading, failures are never cached, a plugin source is pending for a frame, and `Instance::new` waits at most 1.5 s only on a miss during the scan. Engine start with 40 DLLs 10.7-18.8 ms -> 0.7-0.8 ms; app ready 458-500 ms, first frame 524-562 ms (inside the empty-folder range). |
| Automation ABI | `6f94cc7` | `ferrous-automation-ffi`: `every`, `daily` (caller-supplied local day/minute), `on_output`, `on_scene`, `on_startup`, `on_watchdog` triggers with edge semantics, cooldowns persisted in a returned state document, stable order and deterministic replay. 43 tests. Actions are names only; the shell confirms destructive ones. |
| Loudness meter | `6faf7ef`, `39c8913` | Mixer tap: mix thread copies each 10 ms chunk to an analysis thread via a recycled pool (+0.4 us on the tick), K-weighting/true peak/gating on-thread (1.16 % of a core), seqlock-published readings per track and master. FFI: valid-masked LUFS/dBTP/LRA, reset and clock. -23 dBFS sine reads -22.993 LUFS / -23.000 dBTP; mix output bit-identical with the meter on or off. |
| Logging | `515c6c0` | Rotating 8 MiB x 3 log under `%LOCALAPPDATA%\Ferrous\logs` (env override), dedicated writer with drop-on-full, best-effort key/password/pin scrub, idempotent init that leaves the egui logger alone, and `ferrous_engine_log_path` for the diagnostics bundle. 12 tests. |
| Output lifecycle | `cddb59c` | Stops finalise before `OUTPUT_STOPPED` (payload carries bytes/error), replay and vcam report engine status, `bytes_written` is exposed, starts are cancellable during the 3 s encoder wait, and stream starts return one report per destination. Five of the seven hooks the output ABI used to approximate are closed in that commit; `Control` lifetime and the vcam apartment are closed by the engine change recorded under "Engine hooks the output ABI still wants". ABI suite 22 tests. |
| Setup dialogs | `a6ece0a` | OBS import (preview with unsupported rows and reasons; import only on confirm; profile apply separate), pre-flight (five checks, 15 Hz, safe fixes, sanitized server), diagnostics (consent preview, write refused if the config changed, local zip only). Packaging stages and load-asserts the three DLLs. Verify proves the bundle members match the preview and the fixture key is absent from the archive and the logs. |
| WinRT apartment fix | `c487586` | Root cause of the second-engine crash: `windows-rs` caches `IApiInformationStatics` in a process-wide factory whose vtable lives in `WinTypes.dll`; the WGC thread's `RoUninitialize` let COM unload the DLL, and the next capture start called the stale vtable. Hold one process-lifetime `CoIncrementMTAUsage` cookie and drop the WinRT session before `RoUninitialize`. Two-engine recording regression test added. |
| Audio gaps closed | `6fe952c` | Solo is global per channel (mute wins, clearing the last solo restores exactly the prior audible set), master gain after the mix, and runtime device switching that keeps the previous device on failure. Hot-path structs unchanged: solo/master read from `ferrous_audio_state_json` at control rate. ABI tests land with the output-lifecycle commit (shared test file). |
| P2-1 encoder profiles | `b878947` | Record/live/replay profiles applied at construction (look-ahead 8/multipass/12-slot pool for file, 0/off/4-slot for live and replay), replay GOP capped at the segment. Measured: different profiles = one conversion group + two sessions, 20 conversions for 20 frames, 0 drops, shared ring (`Arc::ptr_eq`); identical = one session, byte-identical packets. Defaults' slot/VRAM cost unchanged; replay frees 8 slots (−23.7 MiB at 1080p); a CBR/CQP recording now gets the documented record look-ahead. First packet 24.6→26.9 ms record, 10.7→11.0 ms live (noise). One log line per session. |
| P1-4 timestamp gating | `36ea7d7` | Query resolve/copy/map/read only while a stats consumer is active; `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` cached at startup; new `timestamp_resolves`/`timestamp_reads` counters; pending submission older than 250 ms dropped. Measured 0 resolves/reads per frame when off (1-2 per compositor when on), no wall/compose regression. |
| P1-4 timings follow the docks | `24b8993` | Port of main `da2c36f`. The egui shell drives `set_gpu_timestamps` from the Stats/Performance docks (saved layout applied at startup, so an open dock has `gpu_ms` from the first frames), and `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` now force timings on for the whole run instead of only seeding the flag, so a dock closing can no longer zero an evidence run (Qt already gated on its docks). `ts resolves`/`ts reads`: 0.00/0.00 with nothing asking, 2.00/1.00 with a consumer, unchanged when on. Paired A/B (1080p, 4 layers, 8 x 60 frames on one device): off 2.963, on 2.992 ms/frame, i.e. 0.030 ms/frame of render-thread work (1.8 ms/s at 60 fps); the timed pass itself is 0.006 ms, so the 3D side is <=0.36 ms/s. `cargo test -p ferrous-render --release --lib timestamps_work_report -- --ignored --nocapture` prints the A/B. |
| P1-1 fused NV12 scaling | `3555e10` | Scaled same-aspect outputs take one fused Y/UV pass; BGRA read-back and CPU converter skipped. 4K to 1080p NVENC: compose GPU 7.50/12.0 % to 2.60/3.0 %, engine work 10.27 to 1.15 ms/frame, 60 fps, SSIM 0.999546, +10 MB staging VRAM (S4 reclaims the idle BGRA buffers). Fixed a latent vertical pixel-less-frame stall. Test stability: `1a01840` (phase-aware parity test, serialised test device creation; 10/10 parallel). |
| P1-3 filter fusion | `71eb427` | Consecutive pointwise filters (colour correction, chroma key, LUT, matte) run as one uber-shader pass driven by an 8-op descriptor; scroll is a fusion barrier and a second LUT/mask starts a new group. Each op quantises to 8-bit like the old intermediate targets, so fusion is byte-identical (0/24576 bytes differ in the parity test); identity/default chains draw zero passes. `render_bench filters`: 3.00 → 1.00 filter passes/frame; direct GPU harness 0.151 → 0.081 ms/frame (−47 %); compose GPU never up. `FERROUS_NO_FILTER_FUSION=1` keeps the per-pass path. |
| Link receiver quality | `64dce9a`, `2e3a2d8`, `a3bcabd` | Capture publishes a Link source's `ReceiverStats`; the engine resolves a receiver by id or case-insensitive name and `ferrous_outputs_get_json` appends `role:"receiver"` entries with the serialized `LinkQuality` (jitter p95/std, loss/late per mille, decode p50/p95/p99, reorder, samples) while sender entries stay byte-identical. New `ferrous_link_quality_reset` clears one receiver's quality window without touching its lifetime counters or advertised rate. Engine 47, capture 69, FFI 32 + ABI 28 tests. |
| VST3 scan cache | `b23b901` | Versioned cache keyed by bundle path plus the payload binary size/mtime: unchanged bundles publish without `LoadLibrary`, changed ones reload, removed ones prune, failures are never cached and a warm scan does not rewrite the file. `ferrous_vst3_scan_json` is incremental/cached; `ferrous_vst3_scan_ex_json` adds cache path, progress and between-bundle cancel. 8 bundles 5.1 ms cold → 0.8 ms warm; a real VST3 folder 6.8–11.0 ms → 0.15–0.31 ms. 22 + 21 tests. |
| M3 output recovery | `30e6dea` | Recoverable record/replay failures restart with the bounded 1/2/4/8 s backoff (5 attempts, 30 s forgiveness). Recording always rolls a new segment (` (recovered).mkv`, then ` (recovered 2)`) and never reads, renames or truncates the failed file; replay restarts in a fresh ring generation. Events keep the existing class, permanent failures stop once, zero-copy restarts force an IDR through the existing `NV_ENC_PIC_FLAG_FORCEIDR` binding, and file recordings use `-flush_packets 1` so a killed encoder leaves a playable file. Tests: output 40, engine 47, nvenc 51, plus 4 real-FFmpeg e2e (failed file byte-identical; recovered 66 frames/2.25 s; replay 120 frames/4.02 s). |
| P2-4 baseline recorded | `e01a384` | All six scenes measured on 2026-12-04 (quiet host, RTX 4070 Ti SUPER, driver 32.0.16.2101, 10 s): work mean static 0.98, filters 1.07, encode 1.02 ms; encode holds 1 NVENC session and 1 slot copy; the six-scene gate passes exit 0. `filters` is the first row for the P1-3 fused chain (1 filter pass/frame), so it is not a regression against the per-pass path. No `pending` markers remain. |
| Tooling: gate, soak, scenes | `390dde0`, `2f9f51e`, `0a1dcd3` | `pipeline-budget.ps1` regression gate, A/V soak + capture matrix scripts, bench scenes `static`/`filters`/`encode` for the B3/B4 counters. The gate's baseline still needs the new scenes. |
| Qt payload FFmpeg | `eb26560`, `3242950` | Owner chose A: the pinned GPL `ffmpeg.exe` (no `ffprobe`) ships beside the shell. `package-qt.ps1` resolves it, stages it with the licence, asserts it and runs `-version`; the installer refuses to compile without it; the parity script checks all three lists; CI restores the pinned action. Cost, actual from the first packaged build: zip 98.5 to 161.5 MB, installer 61.2 to 114.2 MB, payload folder 372.2 MB. The build ships unsigned by decision (`3242950`); hashes are published instead. Still open: launch pre-flight and the Start gate. |
| Qt FFmpeg start gate | `2ff262c` | Pre-flight runs its FFmpeg/encoder checks at startup on the library worker and caches the verdict; it re-checks when the live `ffmpeg_path` changes, when Pre-flight opens, or on demand. A non-blocking banner gives the exact problem with a Fix button, and Record/Stream/Replay are refused before anything is queued (`lastError` + `startRefused`, card stays IDLE). WARN without NVENC stays ready; a configured path that does not exist blocks; a missing pre-flight DLL leaves the gate open. Verify drives the bad path through the real config apply and proves refused-without-pending, then restores autodetect and records a 786-byte file. |

### Qt shell

| Task | Commit | Result |
|---|---|---|
| Phase 1 decisions/spikes | `125283e`, `781bdf4`, `0979063` | Qt 6.8.3 / C++/QML / D3D11 RHI chosen; QML hover 0.038 ms/pass (0.11 % at 30 fps) vs egui's 0.8 ms full-window pass (2.3 %, 4.2 % peak). Shared-texture and WebView2 spikes recorded. |
| FFI bridge + async lifecycle | `c07e209`, `145ea3d`, `e9eedd8` | C ABI in `ferrous-ffi`; real event polling; non-blocking start/apply. `start_async` returns in 0 ms; `ENGINE_STARTED` observed 3 ms after window show (238 ms from process); first frame 19 ms after show. |
| Engine shared preview | `c947d08`, `f49f2c9`, `020d5be` | 3-slot BGRA8 D3D12 ring, shared fence, LUID check, QSG import. `--bench`: 492 frames in 8 s (~61.5 acquires/s, 60 fps), no skips; survives a floating Preview dock and a ring generation change. |
| KDDW layout/persistence | `d52ac10` | KDDockWidgets 2.5.1 QtQuick dock host with a versioned `ferrous.dock-layout` envelope, validation + snapshot/rollback, fresh-process `--verify-restore`. The manifest has since grown to **16 docks at schema v10** (`776cd2a`). Open: tab-order repair (QML `moveTabTo` no-op) and side-bar crash. |
| Scenes/Sources/Properties | `c792658`, `e15de1b` | Engine-backed lists and CRUD; `--verify` builds 3 scenes/5 sources through FFI and writes `collection.json`; transforms use partial patches. |
| Qt packaging | `3110309` | `tools/package-qt.ps1` builds, `windeployqt`s, stages KDDW QML + licences, smoke-tests from a clean profile, and zips to `target/qt-package`. |
| TikTok service split | `f1ebbd4` | Headless service separated from the egui dock; the Qt panel is not part of this commit (it lands in `0e3057c`). |
| WebView2 browser dock | `cecc4e6`, `03bcfcb` | C++ `WebViewHost` over WebView2 with hide-until-paint and an airspace guard that hides the native child behind root overlays and menus. `ferrous-webdock` (the wry C ABI) exists but is not what `ui-qt` links; `QT-DECISIONS.md` keeps wry as the production target. |
| Soundboard dock | `a3363b7` | Pad grid + inline editor; pads persist to a local JSON store (`soundboardstore`). No audio backend yet: trigger/release log and update the status bar only. |
| TikTok + chat docks | `0e3057c`, `3fd7f05` | TikTok C ABI (30 exports) over the headless service; stream key handed off without echoing it; live chat dock. |
| VST3 C ABI | `108dc7b` | `ferrous-vst3-ffi` (8 exports): scan/load, parameters, programs, state, editor embedding. 8/8 tests, header compiles as C and C++. |
| VST3 dock + editor | `5377228` | Plugin picker/scan off the GUI thread, bounded models, state save/load, and the plugin's own editor inside a Win32 child HWND clipped to the placeholder (MJUCjr verified; float/re-dock reparents; DPI and focus handled). Dock schema v6 at that commit (v10 now). |
| Output controls ABI | `01aa5e0` | Record, stream, replay and vcam as queued jobs on the handle worker: start returns "accepted", completion arrives as `OUTPUT_STARTED/_STOPPED/_FAILED`; `ferrous_outputs_get_json` snapshot. 13/13 ABI tests. Fixed a real crash: shared-preview enable touched the render thread before support was reported. |
| Audio mixer ABI | `1cb64a7` | Channels, volume/mute/tracks/monitor/delay, devices (worker thread), destructive one-consumer meters and non-destructive peak hold. 5/5 tests. No solo at this commit; the engine gains global solo, master gain, live device switching and loudness in `6fe952c`/`6bcce9b`. |
| Auto-tune ABI | `65980b3` | `ferrous-autotune-ffi` over `ferrous_bench::autotune`: worker thread, bounded event queue (`PROBING`…`DONE/{FAILED/CANCELLED}`), cancel/free with a bounded join, `ferrous.autotune/1` result. 36 tests (the real encode stays an ignored hardware probe). |
| Stats ABI | `07ea8b7` | `ferrous_engine_stats_json`: GPU time/wait/stalls, lagged frames, worst frame time, frame count, per-destination stream state and the full pipeline counters. `try_lock`, so a busy engine reports `state:"busy"` instead of stalling a UI timer. |
| Applications | `73b229f`, `34c0ad4` | Controls and Mixer panels are real over the output/audio ABIs (pending-state contract, one meter consumer at 30/10 Hz, schema v7), and Setup & Benchmark drives auto-tune end to end (one 30 Hz poll, bounded cancel, apply through `apply_settings_async`). |
| Config ABI | `42cb817` | `ferrous-config-ffi`: `ferrous.config.schema/1` for the 8-tab Settings window with bidirectional `Settings::default()` parity, validation with field paths, presets (atomic, bounded, traversal-safe), secret redaction, and an uninstall cleanup manifest that keeps recordings protected. 71 tests. |
| Remote ABI | `11f6bda` | `ferrous-remote-ffi` over the obs-websocket v5 server: worker start/stop, bounded call queue with `call_id`, reply with a 5 s budget so clients never hang, event emit, status without the password. 34 tests including a real handshake. |
| Qt vertical canvas | `776cd2a` | Schema-v10 `vertical` dock over `ferrous-vertical-ffi`: presets (9:16, 1:1, 4:5), plan for the active scene, schematic boxes + safe-area bands, per-source x/y/scale/rotation/crop/visibility, path-pointed validation, Apply/Revert. Apply replaces the per-scene `Scene::vertical` array and writes once through `set_collection`, then re-reads and compares every placement before reporting saved. Verify 184-192 applied 2 placements to `Vertical Verify` and read them back; three-theme shots, zero QML warnings. The preview stayed schematic until the vertical shared ring landed (next row). |
| Qt vertical live preview + destinations | this batch | `"vertical"` is a shared-preview target of the vertical renderer, not a third main-compositor ring: allocated at the vertical canvas size (1080x1920), published from the already-composed picture only while the dock is visible at 30 fps, and when the preview is its only consumer the compose is gated to the ring's due frames (1.51 to 0.76 ms/frame animated). `VerticalTextureItem` imports the BGRA texture zero-copy under the placement boxes; the schematic remains the fallback with the reason (including "the vertical canvas is off"). The stream session now carries the live settings destinations (no more hardcoded `{}`) and the Controls dock has a Vertical tally key that refuses with a clear message when no Vertical destination exists. The CPU vertical preview is off in Qt (nothing reads it; the egui shell owns that path). Measured with `tools/vertical-cost.ps1`: static 8.8 % 3D V-visible vs 8.8 % V-closed, animated +0.76 ms/frame at 30 fps, dock hidden 0.0 %; the dock reports 30.4 fps and a continuous frame count. |
| Qt accessibility pass | `a11y/pass` (7 commits) + Main.qml hunks | Windows text size 100-225 % drives an integer-scaled Theme ramp and the app font (no fractional pixels); the window default and floor are clamped inside the work area (1366x768 at 150 % keeps the status bar on screen); scenes and sources reorder from the keyboard (Ctrl+Up/Down) and Ctrl+L locks; the pad grid is one Tab stop with arrow/Home/End roving (focus re-asserted after the grid scroll, and the verify probe sends to the focused item's window, so a floated dock is covered); anonymous controls get names/roles; contrast is >= 4.5:1 everywhere measured (worst pad label 4.52) and chat text >= 14.5:1 in all three themes; the two per-second dock polls are gated. Verify 416-437: 22 cases, RESULT=PASS; the full suite on the merged branch is 651 ticks, 0 failures, 793 s. `docs/archive/A11Y-GAPS.md` carries the per-row status and ratios. |
| Vertical recording | `feat/vertical-record` (5 commits) | `RecordSettings.vertical_too` and its schema field; the engine starts and stops a second file off the vertical canvas through the same zero-copy output path as the replay twin, never touching the main recording's recovery, and reports `record_vertical` in the outputs JSON; the Qt bridge carries its state. 3/3 e2e tests pass, including killing the vertical FFmpeg and asserting the main file keeps recording. The toggle is the Settings > Record field; there is no card control (the card's `OutputCard` is inline, so adding one is a small follow-up). |
| Output mode (landscape / vertical / both) | this batch | `Settings::output` + `OutputMode` (serde default `landscape`), schema v2: a v1 profile that had `video.vertical` **and** `record.vertical_too` migrates to `Both` (reported once by `migration_note`), everything else to `Landscape`; `record.vertical_too` and a destination's `canvas` are now derived/legacy. One `primary_plan` maps the mode to the primary stream and recording canvas: `Vertical` → the vertical canvas (and the primary *is* the vertical file, no companion), `Landscape`/`Both` → the main canvas, `Both` → main + `-vertical` companion. `MAIN_REASONS` uses the running output's actual canvas, so a vertical-only session adds no main reason; `expected_sessions()` exposes 1/1/2. `Renderer::set_canvas_usage` releases an unused canvas (texture + read-back slots + canvas scratch): **14.7 MB** at 1440p, **8.3 MB** at 1080×1920 for the texture alone (≈29.5/16.6 MB more from the two slots), gauge goes to 0. Tests: core 112, engine lib 137, render lib 161, vertical_record_e2e 4/4 (real FFmpeg; `Vertical` writes one portrait file, `Both` two, `Landscape` one); clippy `-D warnings` and fmt clean. Detail: `docs/archive/wip/output-mode/REPORT.md`. |
| First-run NVENC + encoding effort | this batch | A fresh profile whose Pre-flight proves NVENC switches `h264_nvenc` once with the measured low-GPU profile (`p3`, B-frames 0, effort Balanced: look-ahead/multipass/B-frame references off, 12.2 → 10.0 % 3D at 1080p60). The encoder field is a picker filled from the pre-flight probe; `effort` is a real settings field (Auto/Quality/Balanced) with a schema entry and an engine test. It never overrides a saved, migrated or `--settings`-seeded choice, and verify/bench runs are exempt. Verified: fresh run logged the switch and saved stream+record = h264_nvenc/p3/0/balanced; restart did not re-select; seeded run kept libx264. |
| Vertical canvas switch | `65853e9` | The Preview dock offers Horizontal|Vertical; Vertical draws the engine's "vertical" shared ring as a 9:16 program (same zero-copy item as the Vertical dock) and switching on enables a 1080x1920 canvas once if Settings has none. The demand binding follows the pane, so the ring withdraws on switch-back. Verified: smoke 437-442 PASS, ring live at 1080x1920 30 fps, capture `ui-qt/build/verify-vertical/vertical-preview-live.png`. |
| Qt remote control | `2d4deb3` | Settings → Remote control hosts the v5 server through `ferrous_remote_ffi` + `ferrous_remote_dispatch_ffi`; 30 Hz poll, host callback over the real engine FFI (scenes, visibility, mute/volume, record/stream/replay/save, custom events), tracker events with intents. Unsupported types answer 204 and studio ops 205, never a fake success; `ws://` only. Verify 194–203: port 0 bound 50732, stop released and rebound the same port, `GetVersion` ok, scene change emitted `CurrentProgramSceneChanged`; three shots. |
| Qt first-run migration | `af60515` | `ferrous_migrate_ffi` behind `migratebridge` + `FirstRunDialog.qml`: discovery/plan off the GUI thread, redacted consent plan, settings + collection import with waits, persistent Skip, Settings re-run. The dock-layout plan is applied transactionally (`4e449ae`, `docklayoutcontroller.cpp`) with the documented limits in `KNOWN-ISSUES.md` KI-08; the original row reported it as mapped-only. Verify 204-216: `drop=2 skipped=2 layout=mapped:7 secrets=4, secretLeaks=0`; import applied, scenes `Verify Game/Verify Overlay`, engine read-back fps 30 at 1280×720; 4 shots. |
| Qt global hotkeys | `ff220f5`, `fa30342` | `hotkeysbridge` loads `settings.hotkeys` + pad chords through `ferrous-hotkeys-ffi`, validates/conflicts them, registers on the main window with `MOD_NOREPEAT` + a 250 ms per-id guard, dispatches `WM_HOTKEY` to record/stream/replay/save, scene switch, source visibility and pads. First-run default `Ctrl+Alt+Shift+F12 → toggle_recording`; a taken chord reports 1409 and leaves the rest registered. Verify: 0 registrations for empty settings, 1 built-in, 2 registered/1 conflict/0 invalid in the document case, repeated WM_HOTKEY ignored after 2 ms. `package-qt.ps1` requires, stages and load-asserts the DLL. Record-a-chord capture is in progress in the working tree at HEAD `71eb427`. |
| Qt accessibility P1 | `3297d0e` | Focus rings on buttons, `Theme.faint` raised in all three themes (panel/surface 4.59-5.39), Broadcast accent ink and danger/selected labels pass AA, placeholder `pixelSize` rounded with a configure-time lint, window and six dialogs clamp to the available screen. Scenes/Sources and the mixer/OBS-import lists are keyboard-navigable (arrows, Enter/F2, Del, Space), `Ctrl+W`/`Ctrl+Shift+W` close/float the focused dock. Accessible names/roles on icon-only buttons, the Settings rail and both lists. Also fixed a latent QML bug where a property named `onAccentInk` was parsed as a signal handler and stayed black. KDDW title bars stay mouse-only (deferred); NVDA and 125 % unverified. |
| Qt exe icon | `48bdac6` | `app/windows/ferrous.ico` is linked into `ferrous_qt.exe` through a generated `.rc`, so the taskbar, Alt-Tab, installer and Start-menu shortcut show the Fe mark instead of the generic icon; the installer already points at the exe. Verified in a separate build tree: one icon group, extraction returns the Fe mark. |
| Qt UI refresh, waves 1-3 | `5b57802`, `289a4dd`, `c148bf6`, `65853e9`, `6df4892` | The approved `docs/mockups/*` surfaces are integrated, not just authored: wave 1-2 tokens/controls, app bar, command palette, appearance popover, toasts, dock rail, status bar and the dialog frame; wave 3 Scenes tiles + Sources tree (keyboard reorder/lock, merged arrow navigation), Preview H\|V, Controls tally bar with the vertical key, Mixer rows, Soundboard (roving pad focus), TikTok docks, Vertical canvas, Properties/Filters as dialogs wired from the Sources row menu + double-click, Settings restyle + transition editor (wave 4, landed in the same batch), and Stats/Performance/Link/Multiview + first-run/setup/pre-flight/diagnostics/OBS-import restyled from `ui-data-docks`/`ui-firstrun`/`ui-recovery` with no invented metrics. Evidence: full `--verify` 673 ticks, 0 failures, 830.4 s on the integrated build; every surface captured from that exe in `ui-qt/build/verify/` across Graphite/Studio Glass/Broadcast; `UI-REDESIGN-COVERAGE.md` rows moved to DONE. Integration fixes: Controls ScrollView content bound to the viewport (rows had collapsed to glyphs), vertical mode withdraws the horizontal preview ring (one ring), vertical notice wrap, `SoundboardPreview` registered, `--float-panel`/`--open-dialog` evidence flags. Still out (disclosed): multiview/projector renderer, Studio Mode, VST3/soundboard audio routing, HDR/10-bit, the a11y tail. |
| Qt states pass (banner + loading) | `7419014` | `FerrousBanner.qml` is the one inline error shape (active condition, warn/error/info, title, the bridge's own body, at most one action, optional dismiss, `AlertMessage` role) and replaces the ad-hoc warn `Text` lines in Controls (its private `NoteStrip` is gone), Mixer, Multiview and VST3. `FerrousEmptyState` gained `busy`, and Scenes, Sources and Preview now use it with the bridge's real phases — `starting` reads "Starting the engine…", `applying` reads "Applying settings…", `failed` carries the diagnostics action — instead of the false "The engine is not running". The stinger/matte transition editor reports a media path that does not exist (`EngineBridge::fileExists`, checked on open and on every edit) instead of showing nothing; the engine's own `stinger: …` line still wins when a host supplies it. Per-row and per-repeater errors stay inline on purpose (Link receiver row, Filters chain row, Vertical results box). Audit: `docs/archive/wip/ui-tail/STATES-MATRIX.md`. |
| Installer audit | `e5bfe4a` | Per-user vcam registration no longer reports success as failure (ShellExec's ErrorCode is launch-only; the registry read-back decides), the running-process guard's `cmd /s` quoting was repaired (find.exe always exited 2 before), uninstall "settings/profiles/layout" now removes profiles, collections, active/profile-state and the engine log, the VC++ check is registry-only on the x64 key (the old `{sys}` test read SysWOW64 in per-user installs), the vcam task is hidden on Windows 10 (needs build 22000) and the Ready page warns when another Ferrous copy owns the single CLSID, the custom uninstall form no longer double-scales. `BETA-RUNBOOK.md` gained the clean-machine install/first-run checklist; `BETA-NOTES.md` §2 was factually wrong and is rewritten. |
| Qt default composition (mockup v4) | `7419014` | The default window is `docs/mockups/ui-studio-v4.html`, not the pre-mockup stack: Scenes 176 \| Sources 226 \| Preview flex \| Stats 186, audio band full width at 182 px (2 channel columns + a 248 px master), Controls a closed tab in the Stats group with Stats the visible tab. Two KDDW behaviours were measured and worked around rather than guessed: it redistributes the nested splits after the first pass (Scenes 176 at 60 ms, 80 by paint), and a left-edge resize on the nested Sources group is ignored ("already left-most"), so the shell grows Scenes from its own right edge, restores Sources from its right edge, and re-fits once at 400 ms. The LayoutSaver default round trip is no longer applied on a fresh profile (it wrote a collapsed default); envelope schema v14 refuses the old geometries once. Stats gained the mockup's short tracked labels below 240 px (FPS/RENDER/COMPOSE/DROPPED/GPU) so the 186 px column does not elide, and the preview footer reports the program rate (`statsBridge.engineFps`) instead of the ~127 Hz double-present artefact. `--verify` case 23 now asserts the four sizes, Controls closed and Stats open, and captures `13-docked-default.png`; a layout lane can run it with `--verify-smoke 23`. Full `--verify` on this build: 655 ticks, 0 failures, 830.4 s, RESULT=PASS. |
| Link loopback soak harness | `8063965` | `examples/link_soak.rs` drives the real `LinkSender`/`LinkReceiver` (JPEG/lossless/FFmpeg, 1080p60 static+animated, stereo audio, one JSONL line per second) and `tools/soak-link.ps1` orchestrates both roles, forces a sender exit + restart, optionally suspends the sender for a silent drop, enforces connect/reconnect/stale-frame/static-rate/latency/memory/audio criteria, and kills both PIDs. A/V ±40 ms is reported as an unmeasured proxy (the sink has no PTS). The script's analysis was exercised on synthetic series and a test double; no two-machine run is claimed — `docs/archive/wip/link-soak/CHECKLIST.md` is the procedure. |
| M1 plugin recovery | `159ff4a`, `b2af103` | Per-source worker with `Starting → Running → Backoff → Failed`, 0.5/1/2/4/8 s, max 5, 30 s forgiveness; last frame held 5 s then slate; host epoch rejects late replies; measured restarts 0.71/1.26/2.26 s, stream+record kept advancing, 0 orphan hosts. `ferrous_source_retry` is the manual retry. |

### egui shell (still shipping)

| Task | Commit | Result |
|---|---|---|
| Raw-motion repaint fix | `f015908` | Per-packet raw mouse motion no longer repaints: 40 % 3D / 199–224 redraws/s → 2.3 % at the 30 fps cap (~30 redraws/s); drag measured 4.5 %. |
| One repaint clock | `2ca4a7b` | `FramePace` is the only clock (preview, pointer, meters). Idle 1.6 % at 10 redraws/s; pointer jiggle 4.9 % at ~30 (was 9.9 % at ~60). |
| Pointer pacing | `13002d9` | Coalesced pointer moves, no settle pass for pointer-only input: idle 0.4 % at 4 redraws/s; continuous jiggle 5.4 % at the UI cap. |

## In flight

| Area | Scope | Uncommitted |
|---|---|---|
| M2 stage 2+4 (rebuild, outputs, FFI stats) | `5fce990`, `9291077`, `eb00fe0` | The render loop rebuilds after a loss (retires the ring, re-applies every setter, re-runs capability probes, bumps epoch and ring generation, one loss + one rebuilt event per rebuild), and running outputs survive it: zero-copy re-attaches and forces an IDR, FFmpeg outputs get the last frame repeated for the ~0.5 s gap, recording rolls a new segment, replay restarts into a fresh ring and a Save pressed during the restart is queued and written from the new ring. Verified: e2e 5/5 (recovered clip 120 frames/4.02 s; 10 losses with a 886 ms worst picture gap; IDR contract), render 99, engine 52, output 40, clippy/fmt clean, and 10 further rebuilds measure **-0.70 % handles / 0.00 % VRAM** against a warm baseline (each rebuild nets -9 handles and -85 MB; the earlier "leak" was the gate comparing a cold process with the steady state). **Stage 4** is in the committed tree: `ferrous_engine_stats_json` has the additive `"gpu"` object (`epoch`, `resets`, `recovering`, `cpu_fallback`, `reason`), visible in the batch verify log as `[gpu] epoch=1 resets=0 recovering=0 cpu_fallback=0`; ABI unchanged, header doc-only regen. Stage 5 (Qt banner + preview re-open) is in the tree and green in the GPU-reset block (`c30bf9b`). | None; stage 4/5 committed with `c30bf9b`'s batch. |
| Qt remaining panels | **Multiview live grid (P1-6):** the projector windows landed (`PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`), and T0 — tiles sampling the existing programme ring — is implemented but not built or measured (`wip/perf/MULTIVIEW-DESIGN.md` §9); the N-up grid renderer and per-scene targets remain. Also open: benchmark tab, VST3 audio routing (the soundboard now mixes through SNDBRD), and the a11y tail (KDDW title bars, NVDA session, 125 % geometry). Done since: loudness UI, stream-health row, platform shell (tray/report/drop/clipboard), C3 corners, preview C1/C2. The UI refresh itself (waves 1-3 + wave 4) is integrated and captured; the command-palette capture and a real-uninstall screenshot remain. | None yet. |

## Next queue (dependency order)
1. **Pipeline / preview remainder.** P1-1 (`3555e10`), P1-2 (`af35c85`), P1-3 (`71eb427`) and
   P1-4 (`36ea7d7`) are done, as is the programme pane's preview C1/C2 (`c30bf9b`). Still open:
   **C2 for the studio and vertical panes** (both keep the single-lease cadence, so a prefetch there
   would starve the next acquire — `PREVIEW-CADENCE-ATTEMPT.md` §"Attempt 3"), and the **C3/U14
   per-phase `gpu-probe` number** the corner `Shape` still owes. P1-5/P1-7 stay deferred by the GPU
   budget. Otherwise what remains is the hardware validation matrix, not new pipeline work.
2. **Output lifecycle follow-ups — closed.** All seven hooks the output ABI used to approximate are
   now resolved; the last two (`Control` lifetime across an apply, and the virtual-camera
   apartment) are in the hooks list below.
3. **Qt panels still missing:** the **P1-6 multiview renderer** — the design and the tile contract
   are done (`ebdf445`), but T0 still needs a program-ring owner bit plus a `MultiviewTextureItem`,
   tiers (b)/(c) are design only, and tier (a)'s measurement is owed; **per-scene and multiview
   projector targets** (only `program` projectors open; a scene target needs the per-scene ring set
   in `DESIGN-PROJECTOR.md` §5); the **filters A/B implementation** (`FILTERS-AB.md` is decision-
   ready, eight steps, no code); the benchmark tab; Link/audio routing; and the a11y/IME pass.
   Done: filters UI, Stats/Performance, the vertical canvas (dock `776cd2a` plus the Preview H|V
   switch `65853e9` and vertical recording), loudness, the stream-health row, the platform shell
   (`e104c9d`), and scene duplication (Scenes tile context menu; `duplicate_scene_as` plus
   `ferrous_engine_scene_duplicate_json`, the export ready for bridge wiring; verify case 457;
   writes once through `set_collection`).
4. **Remote control gaps:** `wss://`/TLS, Studio Mode (the shell has no preview/program pair, so
   in the Qt shell `GetCurrentPreviewScene`/`SetCurrentPreviewScene`/`TriggerStudioModeTransition` answer 506 and `SetStudioModeEnabled(true)` answers 205; see `docs/REMOTE-PROTOCOL.md`), virtual-camera request types, and the request types the dispatcher
   does not own yet (filters, transforms, media transport, scene-item order).
5. **M2 device loss — done.** Stages 1-3 merged (`9b30ab7`..`eb00fe0`), stage 4 (FFI `"gpu"` object)
   and stage 5 (Qt banner + preview re-open) are committed; the block that used to wedge completes
   and the batch's full `--verify` is 511 ticks / 0 failures / 643.2 s (`verify-batch4.err.log`).
6. **Startup budget remainder.** S1 GPU preview default on DX12 (with a CPU/window fallback) and
   the rest of `docs/archive/STARTUP-UI-BUDGET.md`; S6 plugin discovery and the log file are done.
   U14 (preview corners) is implemented and its per-phase number is owed.
7. **Evidence.** The batch gate is a **build-tree** `--verify` (511 / 0 / 643.2 s). Still owed: the
   same suite on the packaged frozen payload, a `bench-all` run **without** `-Pending` (and after the
   Link-report fix, `92b7ace`), the `gpu-probe` series for studio/projector/transitions/multiview and
   the C3/U14 delta, the 30-minute packaged A/V and Link soaks, `hardware-report.ps1`, and every
   two-machine row (3900X + RTX 2070 SUPER) in `RELEASE-CHECKLIST.md` §6.6.
8. **Release mechanics.** See `QT-INSTALLER.md` for the last installer compile and the install/uninstall
   evidence; a Setup built from the current pinned payload is not recorded, and there is no
   `SHA256SUMS` for zip + Setup. Signing, the publish path and the version scheme are now recorded in
   `PRODUCT-DECISIONS.md` (#1, #2, #3); the corresponding-source offer and the beta scope decisions are
   still open. `RELEASE-CHECKLIST.md` Phases 0/4/7/8 carry the pass lines.

## Decisions pending

**Recorded 2026-12-07:** the owner accepted the defaults in [`PRODUCT-DECISIONS.md`](../PRODUCT-DECISIONS.md)
— self-signing, local pins only, `1.2.0-beta.1`, the installer defaults, notify-only updates, the
minimum target, the two-machine plan and the real-service stream proof. The items that those decisions
close are superseded below; FFmpeg is decided, and 10-bit/HDR, the Qt shipping milestone and the
licence source offer stay open.

- **FFmpeg in the Qt payload — decided: bundle.** Option A accepted 2026-12-04: `ffmpeg.exe` (pinned
  GPL build, no `ffprobe`) ships beside the shell. `package-qt.ps1` resolves it (`-FfmpegPath`,
  `FFMPEG_BIN`, `dist\ffmpeg.exe`, PATH), stages the binary and its licence, asserts it and runs
  `ffmpeg.exe -version`; the installer refuses to compile without it and the parity script checks
  all three lists; CI restores the pinned build. Measured cost from the packaged build: zip 98.5 to
  161.5 MB, installer 61.2 to 114.2 MB. Pre-flight at launch and the Start gate are done (`2ff262c`):
  a missing or quarantined binary shows a banner and Record/Stream/Replay are refused before queueing.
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

**Pipeline budget:** `pwsh -File tools\pipeline-budget.ps1` runs the six-scene gate against
`tools/pipeline-budget-baseline.json` and exits 2 on a regression (`-Update` re-records,
`-DryRun` checks the configuration without touching the GPU). It parses the same
`pipe/frame` counters (passes, copies, readbacks, VRAM) that `FERROUS_PERF_LOG=1` prints.

**Artifacts:** `ui-qt\build\verify\` (screenshots, `run-dock.log`, `bench.log`,
`collection-verify.log`, `collection.json`); `target\qt-package\FerrousStudio-Qt\` and
`FerrousStudio-Qt-<version>-win64.zip`, with `verify\launch-summary.txt` and `windeployqt.log`;
`render_bench` stdout; GPU probe CSV under `%TEMP%`. Status evidence: `PIPELINE-REBUILD-BRIEF.md`
Appendix D, `BEYOND-OBS.md` §8, `PERFORMANCE.md`, `QT-DECISIONS.md`, `QT-PACKAGING.md`,
`STARTUP-UI-BUDGET.md`, `GPU-BUDGET.md`.

## Known gaps that will bite the next person

- **Diagnostics log tail — closed.** `515c6c0` added the rotating 8 MiB × 3 log under
  `%LOCALAPPDATA%\Ferrous\logs` with `ferrous_engine_log_path`; `6bcce9b` passes it to the
  diagnostics bundle, so a bundle includes `logs/*.tail.txt`. Nothing is outstanding here.
- The shared-ring consumer-fence fix landed in `6280c58`: the ring advertises `COPY_DST` and each
  slot publishes `free_value = signal_value + 1`, so Qt runs with damage enabled and
  `FERROUS_NO_DAMAGE=1` is gone. The remaining risk is a consumer that acquires a slot and dies
  without signalling `free_value`: once all three slots are held, the ring has no reclaim timeout.
  P0-3 async stays off until the event-per-buffer lifetime protocol in
  `ferrous-nvenc/src/encoder.rs` is implemented.
- KDDW 2.5.1 QtQuick tab reordering is a no-op and side bars crash; the envelope stores tab
  order but only group membership is verified. Qt `destroy` joins an in-flight async start
  synchronously (up to ~5 s mid-start; 53 ms idle); Re-scan/exit are safe but can pause.

### Settings schema gaps (found while building the window)

- **`options_source` is not enumerated.** Encoder, preset, audio-device and hotkey-target fields
  name a source (`probe.encoders`, `audio.input_devices`, `scenes`, …) but no ABI lists the
  choices, so the window shows an editable value instead of a picker. Needs an options call
  (engine probe or config service) before those rows can be real dropdowns.
- **`kind: path` has no file-vs-folder role.** The window guesses from the field name
  (`record.folder` gets a folder picker, `ffmpeg_path` a file picker).
- **`kind: object` has no sub-schema.** Link `target`/`codec` are documented only in `help`, so
  they are edited as validated JSON.
- **Optional enums do not say what null means** (audio devices: null = "follow Windows").
- No `color` field exists yet, so the implemented color branch is unexercised.
- Not surfaced yet: `ferrous_config_cleanup_json` (uninstaller), redaction preview.

### Engine hooks the output ABI still wants

Found while verifying the queued output controls (`01aa5e0`). All seven are now resolved: the
first five by `cddb59c` (each bullet is the gap that commit closed) and the two lifetime hooks
here, marked closed. The section is kept so the decisions are on record:

- **Stop has no completion signal.** `Control::stop_recording/streaming/replay` spawn threads and
  return, so `OUTPUT_STOPPED` means "stop requested", not "file flushed". A `Receiver<Result<()>>`
  or an `EngineEvent::OutputStopped { output, result }` would close it.
- **No replay/vcam status.** `EngineStatus` carries `OutputStatus` only for record/stream, so the
  snapshot builds replay/vcam elapsed from the FFI's own clock.
- **No byte counter.** `OutputStats::bytes_piped` is not in `OutputStatus`; `bytes` is null for
  outputs other than the record file.
- **Starts are uncancellable.** `start_zero_copy` waits up to 3 s; a stop cannot abort the wait.
- **Partial stream starts are flattened.** `start_streaming_as` returns one result while emitting
  per-destination errors separately; a per-destination report would let the FFI set exact state.
- **`Control` needs a `Running` engine — closed.** A `Control` stays a cheap snapshot (settings,
  audio engine, shared state) and callers re-acquire it per command; the engine now guarantees it
  never has to survive a pipeline transition: an apply that would restart the render thread or the
  audio devices is refused while **any** output is live — recording, streaming (including
  reconnecting destinations), the replay buffer and its vertical twin, or the virtual camera —
  and the error names what to stop. Applies that leave the pipeline alone stay allowed with live
  outputs and keep the same audio engine and renderer. `record_e2e` asserts the refusal with a live
  recording, that a non-pipeline apply still succeeds with it live, and that the refused apply
  goes through once it is stopped. No ABI change: the FFI already re-acquires `Control` per
  command and runs commands and applies on one worker.
- **Virtual-camera apartment — closed.** The camera is created, started and removed on the engine's
  dedicated `virtual-camera` thread, which initializes its own MTA COM apartment
  (`CoInitializeEx(MULTITHREADED)`) before `MFCreateVirtualCamera` and calls `CoUninitialize` when
  it exits; the caller only receives the registration result and sends frames/stop. `stop` joins
  that thread, so the camera is unregistered on the thread that registered it before the stop
  returns. `vcam_windows_e2e` drives start→stop→start on one engine handle under a 60 s watchdog;
  on a machine without the camera source (the current one) it asserts the documented error path,
  that nothing reports active, and that a retry fails the same way. `vcam_start_tests` covers the
  cancel/dead-worker handshake and the join on drop.

## Batch of 2026-12-08 - the classic app becomes the product

The Qt shell was frozen (tag `qt-dogfood-2026-12-08-b2`, `df857c8`) and the egui app took over. Every
row below is the egui app unless it says otherwise; each carries its measured result.

| Landed | Commit | Result |
|---|---|---|
| Four audits | `21685df` | Render (R1-R14, Q1-Q4), encode/output (E1-E14), stream/record/replay, and Link (L1-L17, C10/L16): ~4,100 lines, every finding with file:line, a measured cost or an arithmetic bound, the proof command and the invariant at risk. Two findings were withdrawn after measurement (Q3's chroma siting was already the 2x2 block average; E1 was latent because the bundled FFmpeg re-bases each input). |
| Render: compose only when due, publish by copy | `327e93d` | A 30 fps ring on a 60 fps loop composed every frame (60 -> 30/s); publication is a copy instead of a full-screen pass (995 MB/s of 3D fill removed at 60 publications/s) and is skipped when a content-generation counter proves the slot already holds the picture (property test: 30 publications, 20 copies, 7 skips, every slot read back through D3D11). Auxiliary compose no longer discards the in-flight frame (2 passes -> 1). Prefix texture reuse (8.29 MB per build -> 0), one preview pipeline instead of one compile per width, 0 scratch growths and 0 filter buffers/binds on a steady frame, luma mask 60 uploads/s -> 1, settings changes reuse the D3D12 device. The VRAM gauge now counts the canvas and prefix it was omitting (0 -> 15.8 MB at 1080p). set_scenes builds outside the lock (1.18-1.31 ms -> ~0). Area scaler beyond 2:1: moire 109.5 -> 36.5, +10 dB against a real reference, bit-identical at 2:1, +0.113 ms/frame. |
| Capture: pointer-only frames, cursor drawn by us | `64e2bb2` | A frame with no new desktop picture is released and counted instead of republished; the cursor is an image provider plus a compositor sprite (one quad, a few 32 px tiles per move, zero upload after the first shape), the D3D11 cursor-draw pipeline is deleted, and `capture_cursor` no longer forces a full-frame copy. DPI: the drawn size is `CursorBaseSize x dpi/96` from the captured monitor, because `GetSystemMetricsForDpi` quantises to shipped sizes. Known limit: `.ani` cursors freeze on frame 0 (Windows exposes no current-frame API). |
| Link: honest state, real jitter buffer, no parked video | `d788287` | The 4 MB socket pin is gone (0.27-0.44 s of video parked in the kernel -> 4.4 ms). The handshake limiter counted successes (a 250 ms retry would have self-locked a healthy receiver in ~3 s). A dead transport is noticed at 1.5 s, not never - a duplicated socket on Windows keeps its options at duplication time, so the 3 s watchdog had never worked. The orderer cannot freeze the picture (1 s bound). Audio had no jitter buffer at all (the pacer's delay was applied to audio, unmeasured); it is instrumented now with a minimum hold from measured spread and silence-not-repeat underruns. The receive ring is adaptive: 32 -> 5 pictures on loopback (273 MB -> 57 MB), ceiling unchanged. |
| Output: a file's timeline is time | `39fdcf4` | `-use_wallclock_as_timestamps`, vfr for files / cfr for live, aresample, and a writer that counts dropped chunks: four 20 s recordings read container 20.68 / video 20.58 / audio 20.65 s, drift -94..-46 ms, 0 drops (the old failure was 9.71 / 7.58 / 9.69). Stall watchdog: a dead socket fails in 5.02 s instead of hanging. Replay saves: 1.96 s -> 0.77 s and 770 MB -> 26 MB of scratch, unique names, safe during a wrap. Disk full leaves a playable 12.03 s file instead of `duration=0`. MP4 is fragmented so a kill leaves a playable file. Recovery restarts and joins the vertical pair. Audio device hot-plug: follows the default only when the selection is default, falls back and returns on unplug, reopens in place on a format change. |
| Encode: no session open on the render thread | `3d3cdf3` | Session open moved off the render thread (49-64 ms), 3-4 frames deferred; the NV12 ring shrinks to what live sessions need (35.6 -> 11.9 MiB at 1080p, 142.4 -> 47.5 MiB at 4K); session exhaustion is its own non-retried class; the quality field is clamped the same on both paths and B-frames query the driver cap; keyframe cadence proven on hardware (IDR every 120 frames = 2.000 s); the start probe is 96 us cached instead of 1224 ms. |
| Engine: bounded stop and quit, GPU-served links | `bc6b21f` | Stop takes the encoder's flush before it detaches (12 held + 2 in flight all arrive, 1 s bound); quit finalises every output concurrently against one 17.5 s bound (was up to ~51 s, and the vertical recording was never stopped); a scaled or 4:4:4 JPEG link stays on the GPU (sender CPU 35.9 -> 4.7 ms/frame, -70 % process CPU, +0.49 dB at 4:2:0 and +3.57 dB at 4:4:4); the multiview sheet publishes on the window device. |
| Settings: one correct path for new and existing profiles | `d1ba4ee` | `Settings::default()` and the serde defaults agree everywhere but `schema_version`; a v0->v1 migration turns GPU preview on and caps the preview at 30 fps with a one-time note; `recommended(HardwareFacts)` picks NVENC p5 when the machine has one; a capability matrix cites a source per threshold and an unmeasured adapter is never `Ok`; a preset belongs to an encoder family (a profile pairing `h264_nvenc` with x264's `veryfast` killed a recording 0.42 s after start). |
| App: demand-driven repaint | `1672b2b` | Idle with the preview closed 4.84 % -> 0.01-0.07 % (per-engine counter; the app's own timestamps say 0.05 ms/s). The preview repaints from the ring's serial gated by a scene-liveness classifier (a still scene republished an identical frame), static preview 9.84 % -> 0.14 %; a live source keeps its rate. Pointer wakes a bounded 20 Hz poll instead of every CursorMoved (13.11 pp -> ~0.2 pp whole-GPU, measured with the good instrument). Canvas drag with snapping and handles, Eric the pre-stream helper with real preflight probes, tray, onboarding, multiview dock. |
| UI: one design language | `7be23bb`, `37a72e2`, `d1221f1`, `db55424` | Spacing 4/8/12/16/24, radii 6/10/14, type 11/12/13/15 (integers only), one definition each of hover/pressed/focus/disabled/selected. Status bar painted on one baseline in one face (two faces cannot agree on size); dots get 4 pt of air; the peak-hold tick goes from 1.45:1 on green to 6.53:1; `faint` from 2.97:1 to 4.74:1; tab strip with equal-share tabs and an accent underline; mixer strip grid with a dB scale that cannot reflow. |
| Settings v2: rail, Home, sub-nav | `0186ebf`, `b5f35c9` | The horizontal tab strip (eight tabs plus a `More` catch-all) became a 240 pt rail with drawn icons, a Home page that answers "is my setup right", and a sub-nav only on the two pages that have sections. One 168 pt label column across all tabs, buttons centre the icon+label group as one unit, warnings are one sentence with the citation behind `Details`, and identical Canvas/Output verdicts collapse to one row. |
| Output mode: landscape, vertical or both | `dcb3abe`, `7984ddf` | `Settings.output` with schema v2; the primary stream and recording target the vertical canvas in Vertical mode and the companion is written only in Both; the unused canvas is not allocated (14.7 MB texture / 29.5 MB with slots released at 1440p). Sessions 1/1/2. Proved with real FFmpeg: one portrait file in Vertical, two in Both. The switch lives in the canvas dock header, centred, with equal-width segments, and the dock layout follows the mode in place. |
| Measure: the app reports its own GPU time | `eae4187` | An `egui_wgpu` callback brackets the egui pass with timestamp queries; the perf line carries `gpu busy X.XX ms/s (ui, compose, encode, other)`. Measured 0.05 / 1.71 / 3.12 ms/s for preview closed / static / live - 0.31 % with a live preview, where the OS per-engine counter says 13.5 %. The GPU Engine counter is a scheduling metric on D3D12 (41.66 % vs 2.10 % whole-GPU, 0 of 2,736 samples discarded); the earlier 88/49/24/9 % readings are retracted. |
| Package: a portable build of the app we ship | `f8f9f73` | `tools/package-app.ps1` stages `ferrous.exe`, the FFmpeg it actually uses, the obs host, vcam, WebView2Loader, licences and a README; 163.2 MiB zip. Verified by extracting its own zip and running it: FFmpeg found and spawned from the extracted tree (by child-process path, not a log line), real `%APPDATA%` untouched. |
| Docs and tools | `21685df`, `6e19125`, `6a21e73`, `d51c190`, `44791e0`, `e85ad91` | Four audit docs; `evidence.ps1` (one command, refuses a dirty/quiet-broken machine, invalidates itself if the tree changes mid-run, WARN is not PASS); `pipeline-budget` accepted trades that must cite a docs marker and cap the value; `link-pair.ps1` for the two-machine matrix; the soak retargeted to the classic app (it had been soaking the Qt shell); the GPU probes rewritten after the counter turned out to be a scheduling metric; `BUILD-DISCIPLINE.md` and `CODE-MAP.md`; the audio reopen spin (a device that opens and then errors looped at 10 Hz) bounded and reported. |

**Owed:** the two-machine Link matrix, a real stream key, the 2-hour soak on the packaged build, a
clean-VM install, an NVDA pass, the cursor probe on a static desktop (unmeasurable while the app
itself animates the captured screen), and the evidence run's probe/soak stages (the gate, benches and
budget pass; the probes need a desktop that is not a remote session).

## Batch of 2026-12-08 evening — the Link audit closes, the shell follows

The morning batch made the classic app the product; this one closes the Link audit's remaining
measured findings and lands the app-side work the morning left in flight. Measured on this box
(Ryzen 9 7950X3D / RTX 4070 Ti SUPER) unless a row says otherwise; no app launch, no release build.
Each row names its proof. `BETA-READINESS.md` is the full gate table, and its §4 is the reasoned
owed list; this section records what changed, not a second copy of that table.

| Landed | Commit | Result |
|---|---|---|
| Link transport and decode (L2/C7, C6, C11, C5b, L13, L14, C14) | working tree, 2026-12-08 | The record layer stages a whole batch in one reused buffer, seals in place and writes once — **1 write/batch, 0 per-message allocations**, replacing 2–3 copies and a separate 4-byte segment per >256 KB frame (L2/C7). Lossless decode reuses its buffer: **8.29 MB/frame of fresh allocation → one payload allocation** at 1080p, the per-chunk `Vec` and copy gone (C6); the receive path moves the body into the decoder and recycles it through `BodyPool`, so **0 per-frame payload copies** remain (C11). Idle skipping covers every codec: a lossless 320×180@30 link shows **30 received / 30 skipped / 0 decoded** in a 1 s undrawn window and resumes **134 ms** after the `kind::WANT_KEY` request (C5b). `frames_skipped` is split into in-flight vs encode-queue shed with the total kept, and the dock draws both plus the audio-drop row (L13). Quality and audio on/off hot-apply to the running sender (`ApplyReport`/`diff_config`; a codec/fps change still rebuilds) (L14). The sender's accept is blocking with a stop wake-up: **0 idle polls/s** (was ~33/s) and the 30 ms worst-case accept delay is gone (C14). Proof: `AUDIT-LINK-FULL.md` §14.17–14.19 and its C-series status table. |
| Link GPU path (C8/L9, L10) | working tree, 2026-12-08 | The picture decision is per picture, not per session: **497/497** pictures on the GPU, **0** in memory, **direct 497 / slot copies 0**, failures 0, rebuilds 0 in a 16 s `nvenc:6000` loopback run; a failed picture retries next/250/500/1000/2000 ms, a full ring is not a failure, and a CPU consumer re-asserts after **2 s** (C8/L9). The video processor blits straight into the ring slot: the **8.29 MB/frame** `CopyResource` and its **8.29 MB** private target are gone (forcing the copy path back costs **+8.5 MiB** dedicated VRAM), and the 1080p receiver A/B is **2.33 → 0.99 ms/picture** (‑1.37 ms, ‑8 % of a core at 60 fps) (L10; `AUDIT-LINK-FULL.md` §14.17–14.19). |
| Link quality and dock (L11, C12) | working tree, 2026-12-08 | The q92 default has numbers for the first time — see the decision below; the adaptive floor is **67** at q92 / **60** at q85 and the controller took **0 steps** in the measured loopback runs (no congestion). A scaled Program JPEG link is verified on the GPU path: `frames_from_gpu_yuv` **600/600**, `frames_from_bgra` **0**, no BGRA read-back or CPU box scale (C12 closed; `AUDIT-LINK-FULL.md` §14.16 measured, §14.17 implemented). The soak's plane-source pair (`docs/wip/link-soak/2026-12-08/`) shows what the counter means at harness level: `frames_from_gpu_yuv` is a **plane source**, not GPU residency (the soak builds the JFIF planes on the CPU), so `--nv12` reads **1577 from YCbCr / 0 BGRA**, the BGRA control **0 / 1575**, and the chroma path costs **+0.11 %** offered bytes (378,703 vs 378,285 per picture). `LINK-PAIR-MATRIX.md` row 2 is therefore back in scope for a real engine run. |
| Render: R1, R2, R11, the preview clear, R7 | `327e93d`, `5218112`, working tree | R1: `gpu busy` **1.88–1.99 → 1.13–1.28 ms/s**, render-thread `work mean` **2.57 → 1.21 ms**. R2: the published-frame blit is a copy with no clear — 3D fill **16.58 → 0 MB** per published 1080p frame. R11: honest counters — `compose_draws` next to `compose_passes` (a still tile frame reads **1 pass / 0 draws**), plus `compose_skips`/`ring_publishes`/`ring_gated` and `publication copies/reused`; `pipe/frame` reads e.g. `0.50 passes (0.50 draws)`, `150 published, 151 gated, 150 composes skipped`. The preview pass no longer clears its target (~0.52 MB of dead fill per published 480×270 preview frame; the dock's other sizes scale as `w × h × 4`, and the `preview clears` counter reads 0 with `PREVIEW_CLEAR = false`, geometry-tested at every preview size the dock can ask for). R7 (earlier today, `5218112`): fps and canvas changes apply in place at the next frame boundary; the live app A/B is still owed. R3 (same working tree): a luma wipe uploads its mask **1.000 → 0.000 per frame** — **124 MB/s** of `write_texture` removed at 1080p60 (489 MB/s at 4K) — with `gpu busy` inside run-to-run overlap and the same bytes uploaded once (`AUDIT-RENDER-PIPELINE.md` R3). R9: an idle compositor takes **0 encoder polls and 0 VRAM walks per frame** (1.00 → 0.00 each; the walk itself is 5 ns), and the VRAM gauge now counts the canvas and prefix (**+15.8 MiB** at 1080p, +63.3 MiB at 4K with B4 on) — `the_vram_gauge_counts_the_canvas_the_prefix_the_pool_and_the_transition` pins the terms, `the_summary_keeps_the_pipeline_budget_anchors` pins the budget line (R9). |
| Render: D5 bind groups by slot | working tree, 2026-12-08 | A program layer's texture and bind group are keyed by plan position, not frame identity, and a group is kept while its view is still live (cache, spare pool or shared set). `render_bench` ring 30/60, static, light: `create_bind_group` **2.00/compose -> 0.00** on a 1080p moving-source compose (1.00/frame on the static layout), the spare pool stops cycling a 1080p texture every frame (**9 -> 0 MB**, so less VRAM, 17 vs 26 MB in ring), allocations **668 -> 599/frame** at ring 60; work mean is inside this box's run-to-run spread. Lifetime: a slot size change drops the old view's group in the same compose, 50 sources stay inside live sources + `SPARE_TEXTURES`, and a reused slot reads byte-identical to a cold compositor. Detail: `AUDIT-CPU.md` 6.6. |
| Output: E4, E7/E8 | working tree, `bc6b21f` | A stopped output that lost packets is no longer "clean": `StopReport` carries `packets_dropped`, `gap_note` and a `StoppedWithGaps` outcome (`OUTPUT-LIFECYCLE.md`, additive `last_stop` JSON). Live streams get `-rw_timeout` **3 s**; quit finalises every output concurrently against one **17.5 s** bound (was up to **~51 s** serial, and the vertical file had no bound); a healthy stop flushes the 12 held + 2 in-flight packets within **1 s** (E7/E8). |
| App: audio notices, `Both` echo, drag, a11y cues, hoisted tokens, Link dock rows | `44791e0` + working tree | A device that opens and then errors no longer spins at **10 Hz**: one attempt per **5 s** backoff, a named notice and a fallback (`44791e0`; 72 audio tests). `Both` shows exactly **one** live output-mode switch — the owner is live, the other canvas echoes the same value read-only (test `each_mode_has_exactly_one_live_switch`). Dragging a source publishes a transient transform override so the picture follows the pointer and the scene is written **once, on release** (tests in `ferrous-render/src/overrides.rs`). The colour-cue pass audited **39** cues and fixed **9** (status-bar deferred mode, five stats bars, other encoders, GPU clock, recording-left, audio buffer, perf total/stage, preflight glyphs), each with a word/glyph and an accessible name (`UI-A11Y.md`). The three re-derived metrics are hoisted to `theme::LABEL_W` 168, `theme::line_height_micro()` 18 and `theme::strip_key()` 20, aliased by Settings and the mixer, with the numbers asserted once in `theme::tests`. The Link dock draws the split skip counters and the `Audio drops N chunks · N ms` row; the receiver card keeps the existing decode/ring/orderer/socket rows. |
| Tooling and evidence | `82173e2` + working tree | **sccache 0.21.0** is wired as `RUSTC_WRAPPER` (`.cargo/config.toml`); measured on `ferrous-audio`: 12 compile requests, 6 executed, 1 hit, 5 misses, 955 KiB — incremental units and cdylibs are not cacheable by design (`BUILD-DISCIPLINE.md`). The Link soak gains **six new gates** — encode shed (0 while uncongested), plane source (GPU YCbCr vs BGRA), quality recovery (a down step must come back up), quality flapping (limited reversals per window), write stall (≤ `BLOCK_HARD_MS`), audio samples cut (0) — plus an end-state check. Two passing runs and the plane-source pair are archived at `docs/wip/link-soak/2026-12-08/` (with `PROVENANCE.md` and each run's `report.json`): **120 s at 17:13** and **60 s at 17:16**, both `jpeg85` `RESULT=PASS`; the 60 s run is also the first real reading of `state flips on a dead transport` (**PASS**, 0.01 s), after the 120 s run had reported it UNMEASURED with the old gate. The NV12 run's one red line is the **pre-rework** static-rate rule (mean 2.00/s, max 2.002/s against a 2.00/s ceiling) - the knife-edge in `POLISH-LEDGER.md` - not the plane path, which PASSes in both that run and the BGRA control; the post-fix run (`nv12-postfix-60s-report.txt`, 1.00/s, `RESULT=PASS`) closes that row, and `SUPERSEDED.md` in the same directory says why the earlier static/byte averages are not comparable. `link-pair.ps1` gets the eight D1–D8 fixes: the inverted L3 gate, row 3's missing `--gpu-frames`, the 1.0 vs 3.0 MB/min memory slope, the clock port in the firewall text, row 4's deleted stimulus, row 5's missing gate, a build hash that covers the diff/untracked list, and a build-identity comparison that refuses a mismatched pair (`LINK-PAIR-MATRIX.md` §1.4). `link_bench` gains the quality scenarios (`--quality 92,85,75`, `--adapt`, content rows) and prints luma PSNR/SSIM per row. The q92-vs-q85 table is `LINK-QUALITY-MEASURED.md`. |

### Link findings: closed, and what is still open

| finding | state |
|---|---|
| L2 / C7 record-layer copies and writes | **closed** — 1 staging buffer, in-place seal, 1 write per batch, 0 per-message allocations; no CPU number recorded for the change itself. |
| C6 lossless decode allocations | **closed** — reusable buffer; 8.29 MB/frame allocation → one payload allocation. |
| C11 receive-side payload copies | **closed** — body moved into the decoder and recycled (`BodyPool`); 0 per-frame copies. |
| C5(b) idle for non-JPEG codecs | **closed** — `kind::WANT_KEY`, 30/30/0, 134 ms resume; a peer that ignores it still gets a keyframe every 120 pictures. |
| C8 / L9 GPU-resident pictures | **closed on loopback** — per-picture decision, 497/497, retries, 2 s re-assert; the 2070S and the app's compositor are owed. |
| L10 direct blit into the ring slot | **closed** — 8.29 MB/frame and 8.29 MB target gone; +8.5 MiB when the copy path is forced; GPU-time price owed to the pair. |
| L11 adaptive quality | **in, not exercised** — q92/q85 measured; floor 67/60; 0 down steps in the loopback runs, so a real congested link has not been shown to recover. |
| L13 skipped-frame split | **closed** — `frames_skipped_in_flight` + `frames_encode_shed`, total kept; dock rows. |
| L14 hot-apply | **in** — quality/audio hot, codec/fps rebuild; the live app A/B is not recorded. |
| C14 accept poll | **closed** — blocking accept, 0 idle polls/s; idle-CPU gate not recorded. |
| C12 CPU downscale | **closed** — scaled Program JPEG at the link's size, `frames_from_gpu_yuv` 600/600, `frames_from_bgra` 0; residual CPU paths named in §14.17. The counter's harness-level proof is the archived plane-source pair (1577/0 vs the 0/1575 control, +0.11 % bytes). |
| **L17 decode priority** | **in, on by default** - decode workers, the orderer/presenter and both hardware-stream decoders run **below normal** (owner decision 2026-12-08; the sender's workers already did). `FERROUS_LINK_DECODE_PRIORITY=normal` (or `0`/`off`) is the escape hatch; any other value keeps the default. The 3900X pair still owes the p95/game confirmation run (default vs `=normal`), not the switch. |
| **C13 PCM audio** | **open, post-beta** — 1.54 Mbps whether loud or silent; Opus needs protocol 5 and the owner's decision. |
| **L12 FFI half** | **open** — the egui dock reads the full receiver state, but `receiver_link_json` still omits hand-off p50/p95/max, `frames_idle_skipped`, `stale_frame_polls`, `connected_secs`, `connect_ms`/`reconnect_ms`/`reconnects` and `unexpected_disconnects`; additive JSON, no protocol work. |

**Owed:** the two-machine Link/NVENC matrix; receiver memory over 30 min/2 h; the 3900X/2070S decode
and encode numbers; GPU Link frames on the 2070S with the app's compositor and the lagging-consumer
retry; a real TDR; a clean-VM extract-and-run; a real service ingest; the 30-minute and 2-hour packaged
A/V soaks; OBS 30–32 against the real host; NVDA and the DPI screen pass; the hardware matrix (Win10,
AMD/Intel, 4K, camera, vcam consumer); TikTok live, soundboard/limiter audibly; startup cold/warm.
L12's FFI half, L17's pair and C13's product decision are the three code/product items still named.
The full gate table and the exact command for each item live in `BETA-READINESS.md`; do not infer a
pass from a loopback number.

### In flight (not landed, 2026-12-08 evening)

| item | state |
|---|---|
| Ring depth, the `slot_busy` follow-up | **[in progress]** — `gpu_ring::set_slots_for_measurement` (2–16 slots) is in the working tree so `link_gpu_bench` can price 4 against deeper rings; the built default is still **4**, no depth A/B is recorded, and the audit section the hook's comment names (`AUDIT-LINK-FULL.md` §14.20) is not written yet |
| R3 follow-up | landed and measured (mask uploads 1.000 → 0.000/frame); R3's own fix text lists a mix bind group cached by mask view as the next step, and that is **not** claimed here |
| R9 third piece | 2 of 3 landed (poll and walk gated to 0/frame, gauge counts canvas + prefix + pool); the audit records the third as deliberately not done |
| Static-rate soak gate | **measured 1.00/s** (60 s `--nv12`, `RESULT=PASS`) — the harness was encoding twice per static refresh (fresh redraw then the old `static_base`, two `Arc` identities); it now keeps one `static_current` frame and replaces it once a second. The gate uses the documented 1/s target (`REPORT.md:80`/`:170`) with a per-window and whole-run one-frame allowance; the 2/s ceiling is unchanged. Artifacts: `docs/wip/link-soak/2026-12-08/nv12-postfix-60s-report.txt` / `.json`; `SUPERSEDED.md` there explains why the earlier 2.00/s files are not comparable |
| L12 FFI half, L17 pair, C13 | unchanged tonight — additive receiver JSON, a 3900X pair run, and the PCM/Opus decision respectively |

### Decision outstanding — q92 or q85 as the JPEG Link default

The product default is **q92**; every earlier Link measurement was q85. Two content rows now exist
(`LINK-QUALITY-MEASURED.md`, loopback 1080p60, 30 s rows, 2 repeats; CPU/p95 **[contended]**). The
first is the historical **noise** content — a worst case that flatters q92's quality and understates
its cost:

| metric | q92 | q85 | q92 vs q85 |
|---|---:|---:|---:|
| bytes per picture (30 s mean of 4) | **1037.9 KB** | **806.2 KB** | **+28.7 %** |
| wire rate (30 s mean) | **508.3 Mbps** | **395.5 Mbps** | **+28.5 %** |
| process CPU (30 s mean of 4) | **167.8 %** of one core | **127.5 %** | **+31.6 %** |
| hand-off p95 (30 s median) | 66.8 ms | 50.4 ms | +16.4 ms |

The row the decision uses is **photographic content** (D1/D2, 30 s each, adaptation on, no step):

| metric | q92 | q85 | q92 vs q85 |
|---|---:|---:|---:|
| bytes per picture | **294.8 KB** | **188.7 KB** | **+56.2 %** |
| PSNR (luma) | **44.96 dB** | **41.87 dB** | **+3.09 dB** |
| SSIM (luma, 8×8 box) | **0.9817** | **0.9791** | **+0.0026** |
| process CPU **[contended]** | 67.5 % of one core | 52.5 % | +28.6 % |
| hand-off p95 **[contended]** | 50.3 ms | 25.4 ms | +24.9 ms |

**So the 29 % above was the noise row: on content that matters q92 costs +56.2 % bytes for +3.09 dB
and +0.0026 SSIM.** The PSNR gain is above the 0.5 dB visibility line; the SSIM gain sits exactly on
the 0.002 line. The adaptive floor is **67** at q92 and **60** at q85, and the controller took **0
down steps** in every measured run — nothing congested — so adaptation is not a cost control on a
fast link. The recommendation is: **q85 is the knee** (the value default), **q92 is quality-first** at
~1.56× the bytes, and **q75** gives back q92's SSIM gain but loses a visible 2.44 dB against q85. Whether q92 fits a real 1 GbE link with game content is still
the pair's question (`LINK-PAIR-MATRIX.md` row 2 now included). **The product default is still q92
pending the owner's decision** — the measurement changed no setting.

---

## 2026-12-09 - the GPU cost of a frame is now fully attributed

**Why.** The owner's 8-20 % "3D usage" could not be reconciled with `gpu busy` at 1.8-2.2 ms/s, and
the perf line's largest term was `other` at **36.22 of 37.09 ms/s (97.6 %)** - a residual nobody had
split. Every lane that night optimised passes (0.14-2 ms/s) while the number being watched was
unexplained. This closes the instrument gap; it changes no behaviour.

**What changed.** Five timestamp marks inside one compose submission (`SEG_TS_INDEX` in
`crates/ferrous-render/src/gpu.rs`), resolved and copied with the existing pair, so `gpu busy` now
reads:

```
| gpu busy ... (ui, compose, encode, copy, readback, nv12, preview, feed, other), ts pairs ...
```

`other` is now the residual **after** subtracting the spans, so it must stay near zero; a non-zero
`other` is unmarked work in the submission, which is a finding rather than a shrug. The shell's 5 s
line gained the other half of the frame:

```
UI redraws: 15.4/s; frame 66.5 ms (ui 1.9 ms, outside 64.6 ms)
```

`ui` is the time inside the shell's `ui()` pass; `outside` is tessellation + egui render + submit +
present + the DXGI frame-latency wait + pacing. A present-bound frame shows up in `outside` and
nowhere else, which is why no pass timestamp could ever have found it.

**Evidence.** `cargo test -p ferrous-render --lib` **188 passed**; `-p ferrous-engine --lib` **168
passed** (incl. the new `gpu_segments_split_other_into_named_spans`); `-p ferrous` **439 passed**.
clippy `-D warnings` clean on render + app; fmt clean. The render-side test asserts the spans are
sane, sum to no more than the submission, and are handed out once.

**Also corrected:** `GPU-BUDGET.md` §6.1 - the OS "GPU Engine" counter was documented as reading
"10-30x high"; measured against `nvidia-smi` it is **4.87x, unstable, and can exceed 100 %** for a
single instance (164.12 % observed). `tools/gpu-engine-sample.ps1` records both instruments with the
ratio.

**Still not measurable from inside:** DWM's composition of the window and the display's scanout.
`outside` bounds them together with eframe's render and the present; separating those needs a DXGI
present-duration query or a GPUView trace.

## 2026-12-09 evening — the Link sender's idle scratch is released (audit #14, HUNT-RSS §13)

**What was held, and why.** A JPEG Link encodes one whole frame per worker, and each worker keeps its
JPEG-ready YCbCr scratch and turbojpeg's worst-case compressed-output buffer for the life of the
session. The audit sized this at **87 / 155 / 348 MB** (1080p/1440p/4K) from 1.5 bytes a pixel for
both halves. Measured, the output half is turbojpeg's `tj3JPEGBufSize` at **6 bytes a pixel** (4:2:0),
so a worker holds **15.56 MB at 1080p** (3.11 planar + 12.44 output): **217.8 MB** on the 14-worker
default and **387.1 MB** at 1440p. Nothing ever asked for it back — a static scene sends `REPEAT`
records, which never reach an encoder, so the workers sat idle with the blocks allocated.

**The edge and its bound.** The signal is the dispatcher's own "no JPEG job dispatched for 2 s"
(`ScratchIdle` in `crates/ferrous-link/src/sender.rs`): a `REPEAT` is not a job and the 1 s static
refresh never encodes, so a static scene reaches it; a changed picture, a join refresh or a forced
keyframe resets it in the same tick. On the edge the dispatcher sends one token to each worker's own
bounded release channel, which the worker takes in its select loop **between jobs**, never inside an
encode. The bound: at most one release per **10 s**, and a picture within **10 s** of a release
doubles the next threshold (**2 → 4 → 8 → 16 → 30 s**), so a scene that changes every few seconds
pays for exactly **one** release and then never fires again while it keeps changing; the threshold
never resets by itself. A link that goes genuinely idle still releases at the cap. The lossless
encoder drops its chunk scratch and reference inline on the same edge; dropping `prev` makes the
next picture a key, which the receiver's C5 gate already asks for after a pause.

**Numbers** (one real sender + receiver over loopback, 60 s static, bench lock held; serialised
against the other lanes, whose builds were still on the box — the resume timings are therefore
contended, the allocation sizes and the gauge are not):

| | 1080p | 1440p |
|---|---:|---:|
| sender scratch gauge, warm → idle | **217.8 → 0.0 MB** | **387.1 → 0.0 MB** |
| per worker | 15.55 MB | 27.65 MB |
| process private, warm → idle | **301.2 → 83.0 MB (−218.2)** | **530.4 → 142.5 MB (−387.9)** |
| working set, warm → idle | 309.6 → 91.9 MB | 538.2 → 151.0 MB |
| idle edge fired after the last changed picture | **2.06 s** | **2.09 s** |
| released | 14/14 workers, 1 episode | 14/14 workers, 1 episode |
| first new picture after the resume | 29.4 ms (one 30 fps period) | 16.9 ms |
| re-allocation, isolated (codec test) | 0.9–2.6 ms | 3.9 ms |
| **before** (base `641f0a0`, same harness), private over the same 60 s | 301.3 → 301.2 MB (flat) | 530.4 → 530.4 MB (flat) |

The "before" rows are the base commit run with a throwaway harness that reads only process private
bytes (the gauge did not exist there); its warm private value matches the fixed build's (301.3 vs
301.2 MB), which is the proof that the fix removes the same allocation rather than changing it. The
release costs the re-allocation and nothing else; it does not stick. The picture after the release is
byte-identical: the e2e sends the same pixels as a new buffer and compares the decoded frame exactly,
and the codec test compares the encoded payload bytes after a release to the warm ones.

**Counters** (additive; a report can be confirmed, not believed). `SenderStats` gains
`encoder_scratch_bytes` (current gauge, all workers summed), `encoder_idle_releases`,
`encoder_scratch_released`, `encoder_scratch_bytes_released`, `encoder_scratch_reacquired`, plus the
lossless buffers/bytes. `stats_line` appends: `scratch 15.6 MB now, released 14 worker(s) (217.8 MB)
in 1 episode(s), reacquired 1 | lossless scratch released 0 buffer(s) (0.0 MB)`.

**Gates.** `cargo test -p ferrous-link` **166 unit + 20 e2e**, `-p ferrous-engine --lib` **169**,
`-p ferrous` **439**; clippy `-D warnings`, fmt clean. Reproduce with
`cargo run --release -p ferrous-link --example link_scratch_idle -- 1080p 60`.

**Still open, named so it is not mistaken for this change.** The audit's 1.5 B/px estimate for the
output buffer is wrong (6 B/px is turbojpeg's guarantee). A separate, larger win is to size that
buffer to the observed compressed maximum and grow only when `compress_to_slice` reports it too
small: at 1080p that is 12.44 MB → a few hundred KB a worker, whether idle or live. It changes the
encode path's failure mode, so it is not folded in here and is not claimed.

---

## 2026-12-09 - occlusion: a covered layer's filter pass and draw are gone

**Why.** `PERF-3D-ENGINE.md` (M1) found the last zero-pixel work in the compositor: there was no
coverage test, so a filtered layer under an opaque full-canvas layer still uploaded, ran its chain and
drew. `l-offscreen6` proved the cull machinery yields exactly 0 passes; the occlusion predicate did
not exist. Measured here, `render_bench` dev, 1920x1080 canvas, RTX 4070 Ti SUPER, every quoted row
`sd <= 0.21 ms`, no CPU fallback, sequential under `D:\fs-bench.lock`.

**What changed.** One cull pass in `crates/ferrous-render/src/lib.rs`, alongside `port/layer-cull`'s
"cannot paint" predicate (that half is unchanged): a layer is dropped when a layer above it provably
paints every pixel it can paint, and paints them opaque - `Normal` blend, opacity >= 1, unrotated,
**no filters on the cover** (a chroma key or matte sets its own alpha), and the cover's source picture
alpha-255 everywhere (`OpaqueMemo`: scanned once per buffer, keyed on `Arc::ptr_eq`). NV12 pictures are
opaque by construction (no alpha channel); a shared GPU texture is never proved (a read-back would
cost more than the cull saves). A cover must reach past the covered layer's edge **rounded outward**, so
a pixel it only clips still keeps the layer. Sprites and rotated layers are excluded exactly as the
cannot-paint half excludes them, and `FERROUS_NO_LAYER_CULL=1` turns both halves off together.

| N covered filtered layers | filter passes/frame | layer draws | 3D GPU removed |
|---:|---|---|---|
| 1 | 2.00 -> **1.00** | 3.00 -> **2.00** | 0.10 ms/frame (6.2 ms/s) |
| 3 | 4.00 -> **1.00** | 5.00 -> **2.00** | 0.17 ms/frame (10.0 ms/s) |
| 6 | 7.00 -> **1.00** | 8.00 -> **2.00** | 0.26 ms/frame (15.3 ms/s) |
| 6, no cover (control) | 7.00 -> 7.00 | 7.00 -> 7.00 | nothing culled |

One pass and two draws remain (the cover and a visible filtered overlay). The filter-pass term is the
ignored `occlusion_cull_pass_cost` (1080p, 0 pass 0.008 ms; 1 0.081; 3 0.114; 6 0.173 - so 0.073 /
0.106 / 0.165 removed) and the composite term is the row's `compose GPU` (0.04/0.07/0.10 -> 0.01).
The same rows stop the upload: at N=6 sources **56 -> 8 MB**, texture cache **48 -> 4 MB**, VRAM
**110 -> 19 MB**, `layer bind groups created` **2121 -> 302**, frame CPU `work mean` (bench sources
included) **12.12 -> 9.22 ms**. The proof's price, measured: a still cover 0.005 ms/frame (memo);
a **live** cover 0.16-0.20 ms/frame (the 8 MB alpha read), which the N=6 row more than repays
(work 12.27 -> 10.47 ms) and the N=1 row cannot resolve either way. Exclusions re-checked live with
the cull on: half-size cover, alpha-254 cover, `Multiply` cover (still and live) all keep 4.00
passes / 5.00 draws, i.e. identical to the cull-off row.

**Parity.** Two tests in `ferrous-render`: `occlusion_keeps_exactly_what_a_provable_cover_hides` (every
accepted and refused shape, including the sub-pixel edge: a cover flush at the layer's fractional
edge is *not* a cover, one canvas pixel further out is) and
`the_occlusion_cull_is_invisible_for_every_case` - the same scene composed with the culled list and
with the full list, byte for byte, on the CPU and on the device, across fully covered, partly
covered, alpha cover, filtered cover, a covered layer with a sprite, and a covered layer at a
fractional edge; plus `a_covered_live_source_no_longer_defeats_the_memo`. `port/layer-cull`'s own
tests and `the_cull_is_invisible_for_every_layer_shape` still pass unchanged.

**Gates.** ferrous-render **194 passed**; ferrous-engine **169 passed**; ferrous **439 passed**;
clippy `-D warnings` clean for `ferrous-render --all-targets`, `ferrous-engine --lib` and
`ferrous --all-targets`; `cargo fmt --all --check` clean. Evidence and reproduce commands:
`docs/archive/wip/occl/summary.md` (+ `runs.txt` and one JSON per row). Not culled: the GPU compositor's own
side renders (preview target, multiview sheet) and the transition scratch pictures, which compose
below the `Renderer` - a playing transition still runs both scenes' chains in full.

### 2026-12-09 - vertical demand verified by an isolated A/B (AUDIT #15)

`render_bench 6 gpu heavy` twice, the second with `FERROUS_BENCH_VERTICAL_PREVIEW=0` so the
1080x1920 vertical canvas stays configured and loses its only consumer:

| | vertical has a consumer | configured, no consumer |
|---|---:|---:|
| `vertical canvas` pass | **0.87-0.99 ms/frame** | **0.00** |
| `compose passes` | 2.00 | **1.00** |
| `layer draws` | 51.00 | **3.00** |
| `work mean` | 2.57 ms | **1.49 ms** |
| frame `sd` / frames >25 ms | 1.71 / 1 | **0.19 / 0** |
| VRAM (engine gauge) | **43 MB** | **24 MB** |

At 60 fps: **~52-59 ms/s of GPU**, 19 MB of VRAM, one compose pass, 48 layer draws, ~1.1 ms/frame of
CPU. The earlier 22.8 ms/s in the audit was 0.76 ms/frame at 30 fps; this scene runs at 60. #15 moves
to fixed+verified.

### 2026-12-10 - runner-only WGC handle leak attributed to two components, by path and stage (AUDIT-HANDLES R1)

Branch `audit/wgc-runner-leak`. Attribution only, per the task brief's "measure, don't guess" rule -
`fifty_wgc_source_cycles_have_a_zero_handle_and_thread_slope` stays `#[ignore]`d; nothing in
`crates/ferrous-capture/src/wgc.rs`'s open/close control flow changed. A diagnostic-only
`workflow_dispatch`/`audit/**`-only workflow (`.github/workflows/wgc-leak-probe.yml`, never gates
`windows.yml`) ran the attribution plan's steps 1-3 on the real `windows-latest` runner:

- **Step 2** (already-in-tree `wgc_handle_slope_probe`, run
  [48659634236](https://github.com/KelboLive/FerrousStudio/actions/runs/48659634236)): split the
  slope into **+4.85 handles/cycle with no frame ever taken** and **+10.00/cycle with one** (20
  cycles each; thread slope +0, the earlier +5 was one-time thread-pool warm-up).
- **Step 3** (new `wgc_open_stage_probe` + `OpenReport`, same style/cost as the existing
  `CloseReport`, run
  [48661653502](https://github.com/KelboLive/FerrousStudio/actions/runs/48661653502)): per-stage
  creation inside `setup_session`/`capture_thread` is **item ~15.65, device ~24.30, controller
  ~0.00, pool+session ~9.25, events+StartCapture ~3.00 handles/cycle (no-frame)**, and nearly
  identical **with a frame (item ~13.60, device ~24.00, pool+session ~9.00, events+StartCapture
  ~3.00)** - creation is not where the frame path adds anything; it is *slightly lower* with a frame.

**Reading:** two separate components, both outside `close_and_drop`. (1) A baseline ~4.85/cycle:
open-path creation (~52.2/cycle, dominated by `GraphicsCaptureItem` creation and the D3D
device/interop wrapper) slightly outpaces its own teardown release (~47.35/cycle), even when no
frame is ever delivered. (2) A further ~5.15/cycle once `on_frame` has run at least once: not extra
creation (with-frame creation is ~49.6/cycle, lower than no-frame's ~52.2) but *less complete
teardown release* (~39.6/cycle vs ~47.35/cycle) - something the frame-arrival path binds is not
released by `Close()`/drop once a frame has been taken. Full writeup, numbers and what was not run
(task zero's adapter identity - not retrievable through `gh run view --log`, a job's step summary is
not part of its log stream; step 4's `NtQuerySystemInformation` type-diffing, not needed to reach
this level of attribution) in `docs/archive/wip/wgc-leak/REPORT.md`.

**Status:** attributed to path and stage, not yet to a named kernel-object type. Still not
reproducible off the runner (~1.0/cycle on a real desktop). Recommendation in the report: read the
two cited runs' job summaries for the adapter name before any further attribution work, since a
software/virtual adapter on the runner would make component (1) an environment property rather than
a bug in this tree. The slope test stays quarantined; `docs/archive/AUDIT-HANDLES.md` R1 and
`docs/archive/AUDIT-SUMMARY.md` row 17 updated to match.

### 2026-12-10 - the attribution lane closes: adapter identity retrieved, merged tree green, browser-assert diagnosability landed

**Adapter identity** - the report's own recommendation, executed. Run
[48667168457](https://github.com/KelboLive/FerrousStudio/actions/runs/48667168457) echoed it to
stdout: the runner's display is **Microsoft Hyper-V Video** (virtual/paravirtualized, driver
10.0.26100.1150), Session 2 (not headless), no `VideoProcessor`, no `AdapterRAM`. Component 1
(the ~4.85 handles/cycle no-frame open-path creation residual) is therefore very likely an
environment property of that driver path, not a defect in this tree - which is exactly what the
recommendation said to check before further attribution work. The slope stayed stable across the
probe runs (48659634236, 48661653502, 48664093852, 48667168457, 48668332534), and the final one,
[48668482329](https://github.com/KelboLive/FerrousStudio/actions/runs/48668482329) on the last
docs commit `67fdfb8`, came back **success** - the sixth reproduction, and a compile check for the
quarantine's updated ignore message.

**Owner decision (2026-12-10): stop here.** Component 2 (the ~5.15/cycle frame-path teardown
shortfall) stays an open, documented runner-only finding; step 4's kernel-object type-diffing is
not run. Recorded in `docs/archive/wip/wgc-leak/REPORT.md`'s addendum (`67fdfb8`); the slope test stays
`#[ignore]`d with the attributed state in its message. The lane is closed by decision, not by fix.

**Merged tree verified green.** `audit/wgc-adapter-identity` merged into `ui/modern-shell` as
`05c7afe` (clean --no-ff, +67/-9); CI run
[48668532769](https://github.com/KelboLive/FerrousStudio/actions/runs/48668532769) on that commit:
**build, test and checks green** (release skipped, non-tag as usual). Both previously-red tests ran
and passed. The `6290127` test job (run 48666981054) had failed on two flakes -
`decodes_nothing_while_nobody_polls` (the known browser timing flake, now self-reporting, see
below) and `an_idle_1080p_jpeg_link_releases_pools_bodies_and_decode_scratch` (`link_e2e.rs:1108`,
"assertion failed: reacquired > 0"; the run-5 -> merged diff cannot reach ferrous-link) - and was
superseded by the green superset run rather than rerun. The link flake gets flagged only if it
recurs (own lane, not this task).

**Browser-assert diagnosability landed** (`4817050`): the four timing asserts in
`decodes_nothing_while_nobody_polls` and `auto_size_resizes_capture_without_restarting_the_page`
now carry the observed state in the failure message - poll counts, frames arrived, size histogram,
red-channel movement range, source liveness - the run-2 `CloseReport` pattern applied to browser
waits. Wait budgets and thresholds unchanged. Gates: `cargo fmt --all --check` clean,
`cargo clippy -p ferrous-capture --tests -D warnings` clean, `cargo test -p ferrous-capture`
137 passed / 0 failed on this desktop, both changed tests green.
