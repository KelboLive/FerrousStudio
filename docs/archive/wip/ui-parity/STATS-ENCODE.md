# Stats ENCODE readout (lane L3)

Written 2026-12-07 on `ui/modern-shell` for the Stats cluster in
`docs/mockups/ui-studio-v4.html` (`.st` / `.stline`: ENCODE 0.8 ms above COMPOSE / DROPPED / VRAM).
Nothing here was built or run from the authoring session (no `cargo`, `cmake` or `ferrous_qt.exe`).

## 1. The number

`ferrous_engine_stats_json` gains a top-level `"encode_ms"`:

```json
"encode_ms": 0.84,   // a running output is encoding
"encode_ms": null    // no output running (or none has submitted a frame yet)
```

It is an **EMA of the time one frame spends being submitted to its encoder**, measured with a
monotonic clock (`Instant`) on the thread that owns the submission, smoothed with the same 0.1
weight the engine already uses for `render_ms` (~10 frames to converge). One float multiply-add and
two relaxed atomics per frame; no GPU query, no read-back, no extra pass
([`GPU-BUDGET.md`](../../../GPU-BUDGET.md) §2 "Allowed — GPU-lowering or GPU-neutral": instrumentation
only).

### What it measures, per path

| Path (default / when) | What is timed | What it includes | What it excludes |
|---|---|---|---|
| Zero-copy NVENC — `VideoSettings::zero_copy_encoding` on (the default) with an `*_nvenc` encoder on the GPU renderer | `nvEncEncodePicture` in `ferrous-nvenc`'s session worker: just before the call to just after the submission has made room for the next bitstream | the driver call plus, when the bitstream pool is full, the collection of the oldest in-flight picture (the moment the driver finished it and its packet was handed to the output, which can block briefly on the muxer queue) | the compositor's NV12 conversion / fence wait (that is render work, already in compose/NV12 counters), FFmpeg's mux and network |
| FFmpeg-owned encoder — software encoders, CPU renderer, custom FFmpeg args, `zero_copy_encoding` off | `stdin.write_all(bytes)` on the output's video thread: the frame going into FFmpeg's encoder input | the pipe write and any back-pressure FFmpeg's input queue exerts | the BGRA→YUV conversion done just before it, FFmpeg's own scale/encode/mux/network |

The FFmpeg path has no single call where the encode itself happens (it is inside another process),
so the tightest call this crate owns is instrumented and reported as the encoder-input submission
time. On a healthy box that number is small (a pipe write into FFmpeg's `-thread_queue_size 1024`
input queue) — it is a real measurement, not the mockup's 0.8 ms, and the panel must not pretend
otherwise.

### Which output is reported

`Engine::status()` takes the **worst (largest) `encode_ms` among the running outputs** (record,
vertical record, stream, replay, vertical replay, extra stream destinations). One number, and it is
the encoder most likely to drop a frame. `None` when nothing is running, so the readout prints a
dash rather than a stale number from a stopped output.

### Frames / pipeline semantics

* `encode_ms` is a **gauge** (EMA of one frame), not a counter, so it does not appear in `pipeline`
  and is not divided by `frames`. The pipeline counters keep their existing frame-denominator
  semantics (`pipeline_frames`, `encode_submits`, …) unchanged.
* The EMA advances once per **written frame** for FFmpeg outputs (`frames_written`) and once per
  **encoded picture** for zero-copy NVENC (including repeats of a static picture, which are real
  submissions). It is therefore "per submitted frame", not "per composed frame"; a repeat is
  counted exactly like a fresh picture.
* The zero-copy path copies the NVENC session's own EMA into the output's stats once per compressed
  packet (`OutputStats::set_encode_ms`, a gauge copy — it is not smoothed twice). The value is
  per session, so two outputs sharing a session report the same submission cost, which is what the
  shared session actually pays.

## 2. Threading and cost

* FFmpeg path: one `Instant::now()` pair per frame on the output's own video thread, next to the
  write it already blocked on. Nothing on the render thread, nothing on the mixer.
* NVENC path: same, on the session's worker thread, which already owns the driver call.
* Reading: `Engine::status()` reads a few relaxed atomics while it already holds the outputs lock.
  It calls `is_running()` for the same outputs `output_status()` already checked.
* No new GPU work, no readback, no allocation on any frame path.

## 3. Files

| File | Change |
|---|---|
| `crates/ferrous-output/src/stats.rs` | `OutputStats::record_encode_submit` (EMA), `set_encode_ms` (gauge copy), `encode_ms()` (None until a sample); unit tests for the EMA / 0 ms / None behaviour |
| `crates/ferrous-output/src/lib.rs` | times the `stdin.write_all` of a composed frame into FFmpeg's encoder input on the output video thread |
| `crates/ferrous-nvenc/src/lib.rs` | `Stats::record_encode` / `encode_ms` (EMA, sample guard) + unit test |
| `crates/ferrous-nvenc/src/encoder.rs` | `Worker::encode` wraps the submission (`submit`) and records its duration |
| `crates/ferrous-engine/src/lib.rs` | `EngineStatus::encode_ms`; `status()` reports the worst running output; `start_zero_copy` copies the session EMA into the output's stats per packet (the sink is now built after the attachment so it can hold it) |
| `ui-qt/statsbridge.cpp` | parses `encode_ms`, carries it in `encoderInfo`, adds the `encode` row (Encoder group) and its text; `n/a` when there is no output |
| `ui-qt/StatsPanel.qml` | the existing ENCODE row uses the real value; `—` while nothing encodes; hidden only by "Choose statistics" |
| `crates/ferrous-ffi/src/engine.rs` | **one line**: `"encode_ms": status.encode_ms` in `ferrous_engine_stats_json` — unavoidable, the JSON is assembled there; no new export and no change to `ferrous-ffi/src/lib.rs` |

## 4. How to verify

```powershell
cargo test -p ferrous-output encode          # EMA / None / gauge-copy unit tests
cargo test -p ferrous-nvenc encode           # NVENC session EMA unit test
cargo test --workspace                       # no ABI-test regressions (the key is additive)
cargo clippy --workspace --all-targets -- -D warnings
```

Then, with an output running (`FERROUS_PERF_LOG=1` optional):

1. Stats dock, default 186 px column: ENCODE shows a number in ms while recording/streaming and
   `—` after Stop (it must not keep the last number).
2. Compare with the pipeline budget run (`pwsh -File tools/pipeline-budget.ps1`): GPU 3D/Copy/
   VideoEncode and frame time must be unchanged by the instrumentation (it adds no GPU work).

## 5. Risks

* **The FFmpeg number is not "the encode".** It is the encoder-input submission; with FFmpeg owning
  the encoder the encode happens in another process and cannot be timed from here without touching
  FFmpeg. Documented per call site; do not relabel it as GPU encode time in the UI.
* **NVENC includes collection.** When the bitstream pool is full the timed region waits for the
  oldest picture and hands its packet to the output, so a stalled muxer can push `encode_ms` up.
  That is the encoder thread's real per-picture cost (it is what limits its throughput), but it is
  not pure drive-encode time.
* **Worst-of-running-outputs.** With several outputs the single number follows the slowest encoder;
  a fast output is not shown separately. Splitting the readout per output is a later decision.
* **Copy timing lives in `start_zero_copy`.** The sink had to be built after the encoder attachment
  is obtained (it needs `attachment.stats`); the ordering change is mechanical but it is in the start
  path, so a review of that hunk is worth more than of the timing itself.
* The EMA is per output; a restart starts a fresh EMA (first frame seeds it), so the readout can
  jump for a moment right after an output starts.
