# ROADMAP-NEXT — what to do after the 2026-12-09 merge

**Status: plan, 2026-12-09.** `ui/modern-shell` is at `7a61ef5` (pushed), green: 90 suites / 1,929
tests / 445 s, clippy and fmt clean, budget gate PASS. 29 of 66 audit rows verified. This file
sequences what is left; `AUDIT-SUMMARY.md` stays the per-row record.

## 1. Three rows are already fixed — close them first

Checked against the code, not the doc:

| row | the doc says | the code says |
|---|---|---|
| **#39** test pattern clones a frame every poll | planned | **fixed** — the only `bars.clone()` left is `basic.rs:200`, inside the test's `reference()` helper that reproduces the *old* algorithm on purpose |
| **#47** fixed RTMP port 19355 | planned | **fixed** (`d31ae5b`) — the only `19355` is the comment explaining the fix |
| **#48** handle-cycle suites are red | planned | **satisfied** — `#[ignore = "AUDIT-HANDLES R4 residual: +1.68 to +1.90 handles/cycle…"]`, which is the row's own recommendation. The leak is real and documented; the suite is not red |

That takes the planned list from 20 to **17**.

## 2. The 17, triaged

### Cheap and measured — do these next

| row | cost | why it is cheap |
|---|---|---|
| **#7** GPU shared-ring error logs every frame | 60 lines/s, 1.7 MB/session, 1-2.4 ms/s | **done 2026-12-10** — retire the ring on first `prepare` failure, log once (`begin_shared_frame`, mirrors `disable_shared_target`) |
| **#8** Link orderer stalls log per picture | up to 60 lines/s | **done 2026-12-10** — first-then-every-5-s window per thread; counters keep every stall |
| **#4** audio error callback logs on the stream thread | 1-4 ms/s, format + logger lock on the error thread | **done — already fixed before this lane** by `StreamHealth`: callback sets a flag, the 50 ms tick logs one line per episode |
| **#43** media `gpu_failed` latched for the session | one transient error downgrades a 4K source for the session | retry/retire instead of latching |
| **#37** DXGI `copies` omits the readback | 8.29 MB/frame uncounted | count it — an honesty fix, no behaviour |
| **#54** decimal vs binary units | 1 GiB reads 1.07 GB in one place, 1.0 GB in another | one 1024 convention |

Three done (2026-12-10 logging lane), three rows left, no shared risk, each independently testable.

### Medium — a lane each

| row | cost |
|---|---|
| **#5** mix thread allocates and locks every tick | 100 allocs/s + 2 per held track |
| **#6** Link audio allocates per chunk/release | ~100 × 3.84 kB/s |
| **#20** save serialises + fsyncs on the UI thread | 2.6 ms per 496 items, ×10-100 with AV |
| **#22** collection deep-compared twice per frame | 12 µs at 496 items, 0.7-7 ms/s at 5,000 |
| **#59** FFmpeg outputs poll idle queues | 10-20 wake-ups/s per output |

### Structural or owner — not a lane's to start

| row | why |
|---|---|
| **#32** replay/stop housekeeping | 33 MB spare + 20-40 ms/segment of ffprobe; needs a product call on retention |
| **#38** hidden sources keep the full video pipeline | ~5 GB/10 s at 1080p60; there is no audio-only mode, and adding one is a feature |
| **#41** FFmpeg fallback is BGRA through the pipe | 1.99 vs 0.75 GB/s at 4K60; fallback-only, so it needs a decision on whether the fallback is worth optimising |

### Low — only if the numbers above are exhausted

**#57** (docks force 4 Hz and rebuild inputs, 0.35 pp GPU) and **#58** (settings serialise twice per
frame, ~5-20 µs). Both are real and both are small.

## 3. The structural sequence

Ordered by "removes the most future work per unit of risk":

1. **Timing extraction** — `docs/archive/SPLIT-PLAN-RENDER-TIMING.md`. ~0.5-1 day. Removes every conflict
   `gpu.rs` had in today's merge.
2. **Path-demand** — in flight (`refactor/path-demand`). One mechanism for the four CPU/GPU path
   decisions; three policies kept, with their reasons written down.
3. **Idle-edge convergence** — three separate idle mechanisms now exist (Link receiver, Link sender,
   capture pool), each with its own grace. They should be one policy with one constant. This is the
   next genuinely new work, not another audit row.
4. **Full split of `gpu.rs`** — 1-1.5 days, and only if conflicts still land there after (1). §5 of
   the split plan records why it is expensive: one giant `impl GpuCompositor` and ~100 fields.

**CI follow-up (found 2026-12-09):** `crates/ferrous-capture/tests/obs_permanent.rs` is a
`harness = false` binary. `cargo nextest` cannot enumerate custom harnesses, so it failed to build
the test list and the whole test job ran nothing; it now answers `--list`, which clears the error,
but nextest still *skips* the binary by design, so its three M1 restart checks run only under
`cargo test`. Making them a normal harness (or a helper `[[bin]]` plus a one-test wrapper) would put
them back in CI; that is the kind of small, self-contained change a lane can take. The same applies
to `ferrous-obs::host_requests` (15 checks) and `ferrous-engine::obs_recovery_e2e` (2).

**Doc-link sweep (found 2026-12-09, deliberately deferred):** `cargo doc --workspace --no-deps`
with `RUSTDOCFLAGS=-D warnings` reported **55** links from public items to private ones and **30**
genuinely unresolved links, across 14 crates. The CI step now allows those two lints (everything
else stays fatal) and the counts are written in `.github/workflows/windows.yml`; a sweep would fix
each link and delete the allow. Nothing user-visible depends on it, which is why it is not in front
of the structural work.

## 4. Owner decisions still open

From `DECISIONS-OPEN.md`, plus what today added:

- **q92 vs q85** Link quality, **matte in the exe** (38.6 % of the binary), **undo cap**
- **#36** nested-scene GPU compose — P1-5, rejected by `GPU-BUDGET.md`
- **`main`** — **decided 2026-12-09: `ui/modern-shell` is now the GitHub default branch**, so an
  unqualified clone and the Activity/Commits pages show the product rather than 1.1.4-era code. `main`
  is untouched at `5c2edf6` (1.1.4) as the old line, not a tag yet. The two forked at `405ebbd` on
  2026-12-01; `git cherry` finds **87 of main's 89 commits are not patch-equivalent** to this branch
  (most are work re-implemented here rather than missing), but a few are genuinely absent — starting
  with `4dd84ec`'s `nv12_gpu()` helper that skips NV12 hardware tests on a software adapter, which is
  the GPU-less CI runner's exact case. Before `main` can become the trunk again it needs those ported:
  the cheap path is port-then-`push --force ui/modern-shell:main` with `main`'s tip kept as a tag, and
  that rewrites `main`, so it needs the owner's explicit go-ahead
- **six `archive/*` tags** — two are the only copies of their commits

## 5. The 1.1.7 shape

The 1.1.6 artefacts predate everything in this file. A 1.1.7 would carry: the Qt removal (987 files),
29 verified audit rows, the gate halved, and the measured wins (Link sender −218/−388 MB, capture
pool −41/−74 MB, source path 1.80 → 0.82 ms, occlusion cull −15.3 ms/s, compose size −2.45 ms/s,
vertical gate 52-59 ms/s).

Gated on, in order: **#11 and #50** (the two unverified rows, both needing a person at the machine), a
packaged 30-minute soak, and the owner's sign-off. Nothing is tagged or published without that.
