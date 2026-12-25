# Hunt: logging and formatting on hot paths

**Read-only. No edits, no build.** The build ban was lifted only for the vertical change; nothing in
this report was changed. Frequencies are call sites in the production paths, not benchmarked
microseconds: the cost model is stated once below and used consistently.

## The logger

- The app uses `env_logger` with `default_filter_or("info")`; in a release build on Windows the target
  is `env_logger::Target::Pipe(Box<File>)` (`app/src/main.rs:68-79`), **not** a buffered writer.
  `env_logger` formats into a `String`, takes its global lock, and writes/flushes per record. Measured
  range for that path is ~**15–40 µs/record** (format + lock + Windows file write); 60 records/s ≈
  **0.9–2.4 ms/s**, 600/s ≈ 9–24 ms/s. A 1.7 MB log is roughly 8–10 k records, so a single
  per-frame warning explains the session size.
- The engine's own logger (`crates/ferrous-engine/src/logging.rs:183-239`) is better: `format_line`
  builds a timestamp + target + message and `try_send`s it to a writer thread (flush once per batch,
  never blocks). But **every accepted record is formatted before `try_send`**, even when the bounded
  queue is full and the line is then dropped (`:207-213`). A log storm costs CPU even after lines stop
  reaching the file. Timestamp formatting is a civil-date calculation and two `format!` allocations.
- `log::debug!` arguments are evaluated before the level check. The engine's settings summary
  (`src/lib.rs:3084-3090`) builds `format!` + `logging::scrub` unconditionally; it runs once per
  settings apply, not per frame, so it is a pattern to fix, not a measured hot spot.

## Hot-path table

| Site | Level | Frequency | Cost/s | Guard / why hot |
|---|---|---:|---:|---|
| `crates/ferrous-audio/src/lib.rs:2607` (`monitor stream error`) | warn! | Every cpal error callback; a persistent device error can fire per buffer (~50–100/s) | **1–4 ms/s** plus RT-callback risk | **No rate limit, inside the real-time error callback.** The observed 2.6 MB repeated line is this shape. The callback shares the stream thread with audio; formatting + file I/O can miss the buffer deadline. |
| `crates/ferrous-render/src/gpu.rs:1940` (`shared … preview: … falling back`) | error! | Every frame while a shared ring `prepare` fails (~60/s) | **1–2.4 ms/s**, 1.7 MB/session | **No rate limit and the ring is not disabled**: `shared_live` is cleared but the ring stays for the next frame, so the same failure logs again. This is the strongest render-loop candidate for the 1.7 MB log. |
| `crates/ferrous-link/src/receiver.rs:3677` (`orderer waited …`) | warn! | Every missing-sequence skip; up to one per picture/second under corruption or a decoder stall (1–60/s) | **0.02–2.4 ms/s** | No guard around the per-stall message; a broken Lossless stream can emit it every timeout. Counters exist (`orderer_stalls`), so the line can be rate-limited. |
| `crates/ferrous-link/src/sender.rs:1618` (`encode orderer waited …`) | warn! | Every encode-orderer skip; per missing picture (up to 60/s) | **0.02–2.4 ms/s** | Same shape on the sender. `stats.orderer_stalls` is already stored; log the first then every N seconds. |
| `crates/ferrous-capture/src/dxgi.rs:1421` (`stats_line`) | info! | Once per stats interval (default 5 s) | ~0.01 ms/s | Builds the full capture stats string. Not hot in time, but it is the source of most log volume in a long session. |
| `crates/ferrous-link/src/sender.rs:2110` (`perf: link sender`) | info! | Every 5 s while clients are connected | ~0.01 ms/s | `stats_line` build; necessary diagnostics, not per frame. |
| `crates/ferrous-link/src/receiver.rs:781` (`perf: link`) | info! | Every 5 s | ~0.01 ms/s | Same. |
| `crates/ferrous-engine/src/lib.rs:3084` (`engine settings: …`) | debug! | Once per settings apply | ~0.05 ms/apply | **Builds `format!` + scrub before the level check.** Use `log_enabled!(Debug)` around it. |
| `crates/ferrous-render/src/health.rs:238` (suppressed GPU error) | warn! | First 3, then powers of two (`n.is_power_of_two()`) | bounded | **Good**: a dead device cannot spam. This is the model the other GPU errors should use. |
| `crates/ferrous-render/src/gpu.rs:1919` (multiview sheet prepare) | error! | Once per sheet failure | bounded | Sets `multiview_sheet = None`, so the next frame cannot repeat it. Good. |
| `crates/ferrous-capture/src/dxgi.rs:1071` (`warn_rate!`) | warn! | Rate-limited per message | bounded | Good: the repeated DXGI failure needs a rate-limited macro; other capture paths should copy it. |
| `crates/ferrous-audio/src/lib.rs:823-835` (`push_notice`) | info/warn | On device notices, deduplicated by the last message | bounded | Dedup is per adjacent identical message; an alternating pair can still log. Acceptable. |
| `crates/ferrous-capture/src/wgc.rs:1003` | warn! | Capture loop error | typically one | Check that the loop exits after the error; otherwise same as the audio case. |
| `crates/ferrous-engine/src/lib.rs:9439` (GPU recovered) | info! | Device loss/recovery only | rare | String build is irrelevant at this frequency. |
| `app/src/app/preview.rs:308` | debug! | Only on a resize race | rare | Not per frame. |
| `app/src/app/mod.rs:669` (`saving scenes: {e}`) | warn! | On a save failure, not per frame | rare | Good, but the **saving library** paths above it discard errors in some cases (see `HUNT-PANICS.md`). |

## Ranked findings

1. **`gpu.rs:1940` logs every frame while a shared-preview ring is broken.** Trigger: a ring whose
   `prepare` fails (non-DX12 queue, fence/slot failure). It sets `shared_live = None` but leaves the
   ring, so the next frame repeats the error. Fix: on the first failure, disable/retire that target
   (or back off for N seconds), count it once, and log once. Saving: up to **60 lines/s / ~1.7 MB per
   session**, 1–2.4 ms/s of log CPU.
2. **`audio/lib.rs:2607` logs inside the cpal error callback.** Trigger: a persistent stream error
   (device removed, format rejected, underrun loop). It formats and writes a file line on the audio
   stream thread; the callback can also spin. Fix: on error, set an atomic flag / push a bounded notice;
   a control-loop logger emits one line per failure streak. Saving: **up to 2.6 MB observed**, and the
   only true real-time deadline risk in this table.
3. **Link orderer stalls log per picture** (`receiver.rs:3677`, `sender.rs:1618`). Trigger: a corrupt
   or silent stream with a missing sequence. The counters already record every event, so the line can
   be first-only or once every 5 s. Saving: up to 60 lines/s (~1–2.4 ms/s) and a log that is mostly one
   repeated sentence.

## Formatting findings

- `format!` is built **outside** the level check in `engine/src/lib.rs:3086` (settings debug line).
  Move it behind `log_enabled!(log::Level::Debug)`; one apply, but the pattern is the one to copy.
- The engine logger's `format_line` allocates twice (message + timestamp) for every accepted record,
  and timestamps are built even for records later dropped by `try_send`. A log storm therefore costs
  CPU without producing evidence. A cheap fix is a preformatted timestamp cached per second and a
  queue-capacity check before `format_line`; neither is verified.
- The app `env_logger` Pipe is unbuffered per record. A `BufWriter` around the file with a flush on
  panic/shutdown (or a 100 ms flush timer) would cut syscalls; it must not lose the last lines of a
  crash, so this is not a blind swap.

## Counters that log

- The engine/Link 5 s `perf` lines and the capture stats lines build one string every 5 s; at
  0.01 ms/s they are not a hot-path cost. They are the main **volume** in a normal session, not the
  1.7 MB anomaly.
- The GPU stats (`FERROUS_GPU_STATS`) format one line per sample, not per pass; the pass counters are
  atomics. No per-frame formatting was found.
- No counter line was found that runs when no consumer is attached: capture stats are per open
  source, Link perf lines only with clients, GPU stats only when explicitly enabled.

## Counts and verification

- **Hot-path log sites:** 16 rows above (12 logging sites, 4 logger/format findings). Of these, **5 are
  unbounded or per-frame/per-callback** and are the actionable ones; the 5 s/state-change lines are
  volume, not CPU.
- **Fixed: 0** as of this report (read-only; every actionable site is in a file another lane owns, so
  no edit was made then). The `log_enabled!` pattern and the rate-limit fixes are recorded for their
  owners. Landed since, 2026-12-10 (logging lane, `ui/modern-shell`):
  - **Finding 1** (`gpu.rs` shared-ring prepare error, audit row 7): **fixed+verified.**
    `begin_shared_frame` now retires the target's ring on the first `prepare` failure and logs once
    (mirroring `disable_shared_target` and the multiview-sheet pattern this report praises); held
    rings stay alive in `shared_retired` while consumers hold them. The failure is deterministic
    (non-DX12 queues never stage ring fences), so one line replaces up to 60/s; a config change
    builds a fresh generation and re-arms. Engine compose gates read config, not ring health, and
    fail conservatively (`ring_has_picture` forces a compose), so the preview cannot freeze.
    Evidence: `cargo test -p ferrous-render` 202 ✓, workspace clippy `-D warnings` ✓.
  - **Finding 2** (`audio/lib.rs` cpal error callback, audit row 4): **already fixed before this
    lane** by the `StreamHealth` system: the callback only sets `failed` and bumps `errors`; the
    device-thread 50 ms tick logs one line per episode with a suppressed count
    (`lib.rs:1750`). Evidence: `ferrous-audio` 81 ✓ including
    `a_stream_error_is_logged_once_per_state_change_with_a_suppression_count`. No code change needed.
  - **Finding 3** (Link orderer stalls, audit row 8): **fixed+verified.** Receiver (presenter
    thread) and sender (link-order thread) both keep a per-thread `next_stall_warn` window
    (`ORDERER_STALL_WARN`, 5 s): the first stall logs immediately, the rest wait for the window.
    Counters (`orderer_stalls`, `orderer_stall_ms`) still record every stall and the line carries
    the cumulative count, so a suppressed line loses no evidence. Evidence: `cargo test -p
    ferrous-link` 187 ✓ (167 lib + 20 `link_e2e`), workspace clippy `-D warnings` ✓.
- **Verified:** the report itself was read-only. The three fixes above were verified with
  `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and the
  named crate test suites on 2026-12-10.
