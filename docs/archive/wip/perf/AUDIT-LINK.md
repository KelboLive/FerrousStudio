# Ferrous Link — performance and polish audit (read-only)

Branch `ui/modern-shell`, 2026-12-07. Nothing outside this file was written; no `cargo`, `cmake`,
`ferrous_qt.exe` or soak was run, so every number below is either the baseline you supplied, a number
taken from `docs/archive/wip/link-soak/REPORT.md`, or an **estimate labelled as one**. Candidates are judged
against the code as it is today, not against the two older audits.

**Status (2026-12-08): superseded.** `AUDIT-LINK-FULL.md` extends this file with L1–L17, and its §2
table is the live status for C1–C14; the C-series prose below is the 2026-12-07 state. Fixed since it
was written: **C6** (the lossless decoder decompresses into a reused buffer, `codec.rs:456-481`, and
the per-chunk `Vec` is gone), **C7 + L2** (one staging buffer, in-place seal, one write per batch —
`protocol.rs::MessageWriter`), **C11's receive-side copy** (`receiver.rs:3684` moves the body to the
decoder and the `BodyPool` recycles it), **C12** (L3/§14.16, noted inline below) and **C14** (blocking
accept with a stop wake-up, `sender.rs:1302-1305`, `:2253-2256`). The C6/C7/C11/C14 rows in the status
table below still read their 2026-12-07 state; that table belongs to this audit's owner.

**Baseline (given, recent 2-minute `jpeg85` loopback soak):** picture latency p50 **24 ms**, p95
**30 ms**, max **31 ms** (limits p95 250 / max 500), 0 unexpected disconnects, audio **0.96×** nominal,
receiver memory and send-queue depth **UNMEASURED** by the harness's 2-minute rule. The earlier
`8063965` run in `REPORT.md:100` measured p50 25 / p95 31 / max 35 with `late 523‰` (pre-L5: that
counter read ~0.7 on a healthy link until 2026-12-07, `AUDIT-LINK-FULL` §14.3), `decode p50
11.04 ms`, `recv->display p50 34.26 ms`, reconnect 1.89 s.

A note on reading order: there is **no `docs/PLAN-LINK*.md`** in this tree. The link documents are
`docs/LINK_PROTOCOL_V4.md` (handshake), `docs/LINK_THREAT_MODEL.md`, `docs/archive/wip/link-protocol/AUDIT.md`
(behaviour/cost) and `docs/archive/wip/link-reliability/AUDIT.md` (failure modes), plus
`docs/wip/link-soak/{REPORT,CHECKLIST}.md`. Many findings from the two audits are **already fixed** in
the code (audio delay line, client cap, handshake limiter, 2 s queue budget, send-time stamp,
timeline clear on disconnect); this document does not re-raise them.

Files read: `crates/ferrous-link/src/{lib,sender,receiver,protocol,codec,timing,quality,discovery,
native,mfdec,gpu_ring,ts,tsdemux}.rs`, `crates/ferrous-link/examples/{link_soak,link_bench,
codec_stages}.rs`, `tools/soak-link.ps1`, `crates/ferrous-ffi/src/outputs.rs` (receiver/sender JSON),
`crates/ferrous-core/src/frame.rs` (`VideoFrame`/`FramePool`). Encode/render crates were left to the
other lane.

---

## 0. Measurement caveats that apply to every candidate

These are not excuses, they are the reasons several "problems" turn out to be metric artefacts.

1. **The loopback runs the encoder and the decoder on one box.** 16 JPEG encode workers
   (`sender.rs:547`) plus up to 8 decode workers (`receiver.rs:1577-1582`) compete for the same
   cores and memory bandwidth as the harness. `decode p50 11 ms` is *not* a turbojpeg number for a
   quiet core; it is recv→decode **including JPEG job-queue wait** (see C3 and the `codec_stages`
   baseline in §3). Do not tune decode from a loopback run.
2. **`latency_ms` is an estimate of the pacer's due time, not the moment the picture was handed
   over.** `receiver.rs:1693-1697` computes `shown_wall = now + (due - ready)` at push time. The
   consumer picks the picture up on its next tick, so the true hand-off is later by 0…1 tick
   (mean ~8 ms at 60 Hz). The soak enforces its 250/500 ms bound on this value sampled **once a
   second** (`tools/soak-link.ps1:713,762-788`).
3. **The audio criterion's denominator includes the forced-kill downtime.** `soak-link.ps1` computes
   audio from the **first** `connected` event to the last state line; the sender is killed at t=48 s
   and the receiver displays nothing for ~3 s. That alone is ~2.5 % of a 2-minute run. C1.
4. **The soak samples the receiver's state at 1 Hz**, while `Timeline` is polled at 60 Hz. p95 over
   ~120 samples of a once-a-second snapshot is a weak p95. For latency work, read the
   `recv_to_display` and `decode` percentiles from the 5 s `FERROUS_PERF_LOG` line instead
   (`receiver.rs:289-298`), which aggregates 512/300 samples.
5. **`thread::sleep` on Windows** (harness sender at `link_soak.rs:518-523`, receiver at `:712-716`,
   audio tick at `receiver.rs:786,949`) quantises to the current timer resolution. The engine's render
   loop has its own waitable-timer discipline; do not transfer harness jitter into pipeline numbers.

---

## 1. Ranked candidates

Rank = (value ÷ effort × confidence). Class: **L** latency, **T** throughput/CPU, **M** memory,
**O** observability/polish. Every item has file:line, a command, a threshold and a falsifier.

### C1 — The 0.96× audio number is a harness artefact; audio is probably fine
*moves: audio samples ratio / "audio gap" credibility (not a real audio metric yet)* — **O**, S

**Today.** `tools/soak-link.ps1` (the "audio reached the sink" block) takes
`$audioFirst = first event == "connected"`, `$a1 = $lastState.audio_samples`, and divides by
`span * 48000 * 2` over **wall time**, while `audio_samples` only advances while the receiver is
connected. In the recorded run (`REPORT.md:107`) the sender was killed at t=48.0 s and the receiver's
first new picture came 3.00 s after the restart (`REPORT.md:95`), i.e. ~2.5 % of a 122.47 s span is
downtime that cannot produce samples. Add the session-end queue drain (≤400 ms per session,
`receiver.rs:780`) and 0.96 is what you would *expect*; it is not evidence of lost audio.

**Direction/size.** Fix the denominator: sum the `connected`→`disconnected` intervals from the
receiver's own event lines (they already exist, `link_soak.rs:667-690`) and divide by that. Expect
the ratio to move to 0.995–1.000. If it does not, C9 has real drops to show.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10` (10 min, no kill, `jpeg85`):
acceptance **ratio ≥ 0.995** over the summed connected span. A run with `-KillAtSec 60` must give
the same ratio as one without. **Falsifier:** with the denominator fixed the ratio is < 0.99 — then
audio really is being dropped and C9's counter is the next step.

**Risk.** None to pixels/audio/protocol (a PowerShell arithmetic change). Does not change what is
recorded in `report.txt`'s raw fields.

---

### C2 — `SenderStats` still has no per-client queue depth, so the brief's own metric stays UNMEASURED
*moves: send-queue depth (bytes), and separates "sender backlog" from "receiver backlog"* — **O**, S

**Today.** `SenderStats` (`sender.rs:37-55`) has counters only (`frames_dropped`, `frames_skipped`,
`bytes_sent`, `kbps`). The per-client backlog lives in a local `Arc<AtomicU64>` created at
`sender.rs:1140`, incremented in `broadcast`/`broadcast_stream` (`:223`, `:273`), decremented when the
writer *takes* a message (`:1164`), and never published. `REPORT.md:180-186` already asks for exactly
this. The per-client **video** deque depth (`VIDEO_QUEUE = 3`, `sender.rs:131`) is likewise invisible.

**Cost of the gap.** The only enforced proxy is latency, and latency cannot say *which* side is
behind: a receiver that is slow to decode and a sender that is 4 MB deep in its socket buffer look
identical from `latency_ms`. It also hides the fact that the honest bound is not the 2 s
`queue_budget` (`sender.rs:110-121`) but `queue_budget + SO_SNDBUF + peer SO_RCVBUF`, i.e. up to
~8 MB of kernel buffering (`protocol.rs:114-119`) that the app never counts.

**Direction/size.** Publish `queue_bytes` (sum over clients, and max per client), `video_depth`, and
the number of budget cuts; read them into the soak JSONL and `sender_link_json`
(`ferrous-ffi/src/outputs.rs:817-833`, which also does not carry `frames_static_skipped` or
`frames_from_gpu_yuv`). No behaviour change.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -Width 1280 -Height 720 -Fps 30` plus a
receiver that is deliberately starved: start a CPU-heavy load, or run the two roles by hand so the
receiver gets `--display-fps 10` (the script hardcodes `--display-fps 60`, `soak-link.ps1:444`). Sample
`queue_bytes` at 1 Hz. Acceptance: p95 `queue_bytes` ≤ 2× the largest frame, no monotonic growth over
10 min, and a budget cut shows `queued > budget` in the same line. **Falsifier:** `queue_bytes` stays
0 while latency climbs → the backlog is receiver-side (decode job queue / timeline), so C4 is not the
cause and C3/C6 are the next suspects.

**Risk.** None (additive JSON). Any FFI change is additive; `ferrous.h` needs a doc-only regen.

---

### C3 — The enforced latency criterion under-reads true hand-off latency by ~8 ms and is sampled 1/s
*moves: p50/p95/max latency (correctness of the number, then the number itself)* — **O**, M

**Today.** `receiver.rs:1693-1697` stores `lat = (now + due - ready) + offset - ts`: the time the
pacer *intended* to show the picture. `Timeline::take_due` hands it out on the consumer's next tick
(`receiver.rs:404-432`), and nothing records that instant. The soak then samples `latency_ms` once a
second (`soak-link.ps1:713,777`). The size of the error is visible in the recorded run:
`latency_ms` p50 25 ms vs `recv->display p50 34.26 ms` (`REPORT.md:100,108-110`) — ~9 ms, i.e. more
than half a frame, exactly one poll interval.

**Direction/size.** Two additive fields: `last_frame_handoff_us` (stamped in `record_displayed`,
`receiver.rs:223-252`, already has `displayed_us`) and a derived `age_ms = displayed_us - due_us` —
this also turns "late" into a distribution instead of a boolean. Then have the soak enforce on the
per-picture series (or on `recv_to_display` p95 from the perf log) rather than a 1 Hz snapshot.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10` with `$env:FERROUS_PERF_LOG=1`:
report the two side by side and move the enforced p95/max bound onto the **hand-off** series
(acceptance: hand-off age p95 ≤ 250 ms, max ≤ 500 ms), keeping `latency_ms` as the "scheduled" number.
**Falsifier:** the two agree within 1 ms on this box — then the consumer poll is tighter than assumed
and C3 is a doc/field addition only, not a criterion change.

**Risk.** None to pixels/audio; the wire is untouched. Adds two atomics per displayed picture.

---

### C4 — A sustained encode overload parks the picture ~0.5–1 s late instead of shedding to live
*moves: latency p95 under load, and `frames_skipped` (from "climbing forever" to "shedding")* — **L**, S

**Today.** The JPEG path queues into `bounded(workers * 2)` (`sender.rs:548-549`) and the dispatcher
**blocks** on `job_tx.send` when it is full (`sender.rs:639`). `push_frame` only skips when the
1-slot channel in front is full (`sender.rs:1028-1032`). Once every worker is slower than real time,
the job queue sits permanently full, every frame waits behind up to `2 × workers` others, and
`push_frame` skips *new* frames — so the delay through the encoder settles at roughly
`2 × workers ÷ achieved_fps` (16 workers at ~30 fps ≈ **1 s**; 4 workers at 30 fps ≈ 0.25–0.5 s) and
stays there, with the receiver showing a stable, old picture. Nothing drops a **stale** job.

This is the sender-side twin of the per-client video deque (`VIDEO_QUEUE = 3`, newest wins,
`sender.rs:284-325`), which already does the right thing.

**Direction/size.** Do the same here: cap the job queue at 2–3 frames and drop the **oldest** queued
job (counting `frames_skipped`) rather than letting the queue age. Expected: under overload, latency
p95 falls from ~500–1000 ms to < 100 ms while `frames_skipped` rises; no change at nominal load.

**Measurement.** Force the overload: `pwsh -File tools/soak-link.ps1 -Minutes 2 -Width 3840
-Height 2160 -Fps 60 -Codec jpeg85` on this box (or `-Fps 120` at 1080p), watching the 1 Hz lines.
Acceptance: latency p95 ≤ 150 ms and `frames_skipped` > 0 in every second where the encoder is over
budget. **Falsifier:** the 4K run holds p95 < 60 ms with `frames_skipped = 0` — the encoder has enough
headroom on this CPU and the candidate is theoretical; re-test only after the loopback stops sharing
cores (caveat 1).

**Risk.** Drops frames that would have been shown, so it changes *which* frames are displayed under
load, never at nominal load. No protocol change.

---

### C5 — A Link source that nobody draws keeps 32 decoded pictures (≈265 MB) and decodes 60/s
*moves: receiver working set (MB), receiver CPU% — an "idle stays idle" case* — **M/T**, M

**Today.** `TIMELINE_MAX = 32` (`receiver.rs:340`) and `Timeline::push` drops the oldest only when the
queue is longer than that (`receiver.rs:367-388`). Nothing knows whether a consumer is polling.
Decode workers keep producing and the presenter keeps pushing at the advertised rate
(`receiver.rs:1660-1699`). A 1080p BGRA picture is 8.29 MB, so a Link source that is not on screen
(an inactive scene, a hidden dock, a Source target not composited) holds **≈265 MB** and burns a
decode per frame to throw it away. NV12 (hardware) is 3.11 MB → ≈100 MB. The comment at
`receiver.rs:336-339` acknowledges the "nobody is taking frames" case but caps it rather than
stopping it.

**Direction/size.** Track the time of the last `take_due` call; if it is older than ~1 s, keep at most
2 pictures (one current + one for the first poll after it comes back) instead of 32, and let the
presenter drop (still counting `frames_dropped`) without queueing. Expected: **−200 MB** on a 1080p
BGRA link that is not being drawn, and a lower steady-state `frames_dropped` churn. When the source
comes back, at most one frame is lost.

**Measurement.** Needs a harness capability that does not exist yet: a receiver that stops polling.
Either a `--poll-hz 0 --poll-resume-sec 20` flag in `link_soak`, or a `receiver` unit test that
pushes 200 frames into a `Timeline` with no `take_due` and asserts the queue length and the retained
bytes. Acceptance: retained pictures ≤ 2 after 1 s without a poll; working set
(`Get-Process … | Select WorkingSet64`) ≤ 100 MB above the idle baseline with the source un-drawn.
**Falsifier:** the compositor polls even for sources not in the active scene — then the queue never
grows and the memory is already bounded in practice (verify with `FERROUS_LINK_STATS` left on and
`frames_dropped` staying at 0).

**Risk.** A picture could be missing for one tick when a source is re-shown (it already can be, up to
150 ms). No pixel/audio/protocol change.

**Measured tool (C4/C5).** `tools/link-idle-check.ps1` drives both measurements without a build. It
starts only `link_soak.exe` (no `ferrous_qt`), takes a free port and its own state paths, and
resolves the receiver's pid from the process command line (this run's `--state` path plus
`--role receiver`), so a soak from another lane on the same box is never sampled.

```powershell
pwsh -File tools/link-idle-check.ps1                                     # C5 idle: 40 s, pause at 15 s for 10 s
pwsh -File tools/link-idle-check.ps1 -Mode overload                      # C4: 2 min at 1080p120
pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd  # C4: 2 min at 3840x2160@60
pwsh -File tools/link-idle-check.ps1 -DryRun                             # argv only, nothing executed
```

The flags are the harness's own (`Opts::parse`, `crates/ferrous-link/examples/link_soak.rs:192-299`;
there is no `--help`, an unknown argument exits 2): `--role sender|receiver --port --target --state
--codec --seconds --display-fps --pause-poll-at --pause-poll-for` (plus `--width/--height/--fps`).

`-Mode idle` (default) runs the sender for `-Seconds` (40) and the receiver for `-Seconds 5` with
`--pause-poll-at 15 --pause-poll-for 10`:

| Gate | Threshold | Falsifier (a FAIL means) |
|---|---|---|
| idle skips rise | `frames_idle_skipped` increases during the pause | the receive loop never took the idle path, so an un-drawn source still decodes every picture |
| decode flat while paused | `abs(frames_decoded delta) <= 1` from pause+2 s to resume | decode workers kept producing for nobody (C5 is not fixed) |
| picture after resume | a decoded frame / new picture within 1 s of `poll_resumed` (+0.1 s for the 1 Hz series) | the source stays black after the consumer returns |
| stale frame polls | final `stale_frame_polls == 0` | a picture outlived the link during the pause |
| working set release | WorkingSet64 drops >= 100 MB from the 10 s pre-pause peak | **PASS or UNMEASURED, never FAIL**: the OS/`FramePool` may hold the released pages; the idle skips are the evidence that the ring was released |

`frames_received` is reported beside `frames_decoded`: it keeps rising while decoding is flat, which
is what proves the pause is consumer-side rather than a dead socket. `audio_chunks_dropped` in the
same window is reported for C9 but not gated here.

`-Mode overload` runs `tools/soak-link.ps1 -Minutes 2 -Fps 120 -Keep` (or `-Width 3840 -Height 2160
-Fps 60`) and reads its `report.json`:

| Gate | Threshold | Falsifier |
|---|---|---|
| hand-off p95 | < 150 ms PASS, 150-250 ms WARN, >= 250 ms FAIL | the sender backlog is visible to the receiver (C4 not fixed) |
| hand-off max | < 500 ms | one picture was parked for half a second |
| send-queue budget | the soak's "send-queue depth" check is PASS | the app-level queue budget was exceeded |
| frames_skipped | > 0, read from the kept `sender-*.jsonl` (`report.json` has no such number) | the source never outran the encoder, so the drop path was not exercised — use `-OverloadPreset uhd` |
| no unexpected disconnect | the soak's check is PASS | the overload killed the link instead of shedding frames |

The soak's animated encode-rate criterion is expected to read FAIL/UNMEASURED here (the source is
deliberately faster than the encoder) and is printed as INFO, never enforced. The soak's `RESULT`
and exit code are recorded but do not decide this check.

Both modes write `idle.json` / `overload.json` (schema `ferrous.link-idle-check` v1): `mode`, `run`,
`thresholds`, `checks[]` (`name`/`status`/`detail`), the `numbers` behind each gate, `verdict` and
`exitCode` (0 pass, 1 a gate failed, 2 setup). Raw JSONL and logs are kept on a failure and with
`-Keep`, removed on a pass.

**What still needs a second machine.** The working-set drop is only trustworthy on an idle OS, and
the 100 MB release can be masked by page retention here (hence UNMEASURED). The overload hand-off is
a loopback number with the encoder and the decoder sharing the box's cores (caveat 1), so C4's 150 ms
target has to be repeated on the `CHECKLIST.md` pair with a real NIC before it is claimed.

---

### C6 — Lossless decode allocates and zero-fills 8.3 MB per frame (the JPEG and stream paths pool)
*moves: receiver CPU% and decode p95 on lossless links* — **T**, M

**Fixed 2026-12-08.** `LosslessDecoder` decompresses into a buffer that only grows (`codec.rs:456-460`),
chunk by chunk with `lz4_flex::block::decompress_into` (`codec.rs:476-481`), so the per-chunk `Vec` and
its copy are gone. The one allocation left is the picture the caller keeps (`codec.rs:497`), which is the
payload itself, not overhead. The 2026-12-07 description below is kept as the reason.

**Before.** `LosslessDecoder::decode` does `let mut out = vec![0u8; total];` per frame
(`codec.rs:389`) — a fresh 8.29 MB allocation that the OS must zero and first-touch — while
`JpegDecoder` uses `ferrous_core::FramePool` (`codec.rs:226-238`) and the stream decoder does the same
(`receiver.rs:1099-1107`). On top of that, `lz4_flex::decompress_size_prepended` allocates a fresh
`Vec` per chunk (`codec.rs:403`, 16 chunks per 1080p frame ≈ 518 KB each), then the result is XORed
into `out` and dropped.

**Direction/size.** Use a `FramePool` for `out` and `lz4_flex::block::decompress_into` into a reused
per-chunk scratch. Expected: ~500 MB/s of allocation/zero-fill and 16 allocs/frame removed at
1080p60. Order of magnitude: 0.5–1.5 ms/frame of CPU on the receive PC (page faults dominate a fresh
8 MB buffer); that is a visible fraction of the 11 ms recv→decode in the loopback and a plausible
cause of decode-p95 spikes on a lossless link.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec lossless` with
`$env:FERROUS_PERF_LOG=1` on the receiver; sample `decode p50/p95/p99` and the process CPU time
(`Get-Process … | Select CPU`, delta/second). Acceptance: decode p50 **−15 % or more** and p99 **−25 %
or more**, with `frames_decoded` and pixel equality unchanged (the existing
`lossless_is_exact_and_deltas_are_small` test is the guard). **Falsifier:** p50 moves < 5 % — then the
XOR/LZ4 work dominates and the allocation was noise.

**Risk.** Pixels must stay byte-exact; `codec.rs:497-513` plus the frozen-encoder byte tests already
pin that. No protocol change.

---

### C7 — With a PIN, every message is copied two extra times per direction (and once more by `BufWriter`)
*moves: sender and receiver CPU% on encrypted links (the shipping configuration)* — **T**, M

**Fixed 2026-12-08.** `MessageWriter::send` reserves the 4-byte length in one staging buffer, copies the
body in **once**, and `Cipher::seal_region` seals it in place and appends the tag (`protocol.rs:271-286`,
`:128-152`); a frame's records leave in one `write_all`. `Cipher::open` decrypts the read buffer in
place (`protocol.rs:154-167`). There is no `BufWriter` and no per-message flush. Tests:
`seal_and_open_happen_in_place_and_refuse_short_records`, `one_frame_of_messages_costs_one_write`,
`a_large_sealed_record_goes_out_whole_in_one_write_and_unchanged` (`protocol.rs:668-850`). The
description below is the 2026-12-07 state.

**Before.**
* Send: `MessageWriter::send` seals `body.to_vec()` (`protocol.rs:138`) and `Cipher::seal` returns a
  **new** `Vec` from `aead.encrypt` (`protocol.rs:91-99`) — two allocations and a full-frame copy for
  every message, per client. Then `write_raw` writes the length and the sealed body into a
  `BufWriter::with_capacity(256 * 1024)` that is **flushed after every message**
  (`protocol.rs:132,144`): for anything under 256 KB (a 1080p q85 frame, every audio chunk) std
  copies it into the buffer first, so a third copy. For messages over 256 KB the buffer is bypassed.
* Receive: `Cipher::open(raw)` (`receiver.rs:1745`) decrypts into a new `Vec` (`protocol.rs:101-109`),
  so the read buffer and the plaintext both exist per frame.

At 1080p60 q85 (~150–250 KB/frame) that is ~0.5–1 MB/frame/client of extra memcpy on the send side
and 0.2 MB/frame on the receive side, plus 4–6 allocations/frame. Memcpy at ~10 GB/s makes this
~50–100 µs/frame — real but small; the allocation churn and the cache pollution matter more than the
bytes.

**Direction/size.** `ChaCha20Poly1305::encrypt_in_place_detached` on a `Vec` that already has room
for the 16-byte tag (write `[len][kind][payload]` into one buffer, seal in place, write once), and
`decrypt_in_place_detached` on the read buffer. Drop the `BufWriter` (it is a no-op cost with a flush
per message) or keep it and stop flushing per message. Expected: sender CPU **−3 to −6 %** on a PIN
link at 1080p60, receiver **−1 to −3 %**.

**Measurement.** Two 10-minute soaks, `-Pin 1234`, same box, same build, one before and one after:
`pwsh -File tools/soak-link.ps1 -Minutes 10 -Pin 1234` with `$env:FERROUS_PERF_LOG=1`. Sample total
process CPU seconds for sender and receiver over the run (`Get-Process`), and `kbps`/`bytes_sent`
(must be identical). Acceptance: ≥ 3 % sender CPU reduction, byte-identical wire (the existing
`seal_open_roundtrip_and_wrong_pin` plus a pinned-bytes test), zero change to `latency_ms`.
**Falsifier:** CPU moves < 1 % — then the JPEG/LZ4 work dominates and this is not worth the churn.

**Risk.** Touches the record layer, so it needs the AEAD tests plus a two-sided run (the nonce counter
must still advance in lockstep on both sides, including the plaintext path's `counter += 1`,
`protocol.rs:141`). No wire-format change, so **no protocol bump**; but it must not ship without the
new round-trip and a PIN soak.

---

### C8 — One exhausted GPU ring disables GPU-resident pictures for the rest of the session
*moves: receiver CPU% (a 3.1 MB/frame read-back + Map/Unmap appears), and frame latency variance* — **T/O**, S

**Today.** `mfdec.rs:224-233`: when `Ring::publish` returns `None` — which happens whenever all 4
slots are still referenced (`gpu_ring.rs:205-212`, `231-233`; a consumer holding `Timeline.current`
plus 2–3 queued pictures is enough) — the decoder sets `gpu_failed = true` **permanently** and falls
back to `CopySubresourceRegion` + `Map` + a per-row CPU copy of NV12 (`mfdec.rs:259-281`). A single
hiccup (a slow render tick, a scene switch, a paused source, a driver reset) therefore costs the CPU
read-back for the remaining hours of the session. The setting is off by default, so this is not on the
critical path today, but it silently undoes the feature for anyone who turns it on.

**Direction/size.** Make the fallback *temporary*: count consecutive `None`s and retry the shared
path every N pictures (or every 1 s); keep the memory path as the fallback while slots are busy. No
change to what is drawn (both paths produce the same picture; the video-processor path is
BT.709-limited like the compositor's own conversion, per `mfdec.rs:365-370`).

**Measurement.** Hardware link with GPU-resident pictures **on**. Neither the soak example nor the
script enables them today (`link_soak.rs` never calls `ferrous_link::set_gpu_frames`), so this needs a
`--gpu-frames` flag in the example (or the engine's "Keep Link pictures on the GPU" setting in a Qt
run): `pwsh -File tools/soak-link.ps1 -Minutes 2 -Codec nvenc:6000`, with the receiver's consumer
stalled for 2 s (`-SuspendSec` suspends the *sender* only, so pause the receiver process by hand).
Sample the receiver's CPU seconds/s before, during and after the stall. Acceptance: after the stall
the CPU rate returns to within 5 % of the pre-stall value within 1 s, and the log shows exactly one
fallback message.
**Falsifier:** the ring never exhausts in a normal run (4 slots, ≤2 pictures held) — then this is a
guard only, and it should be a counter, not a retry.

**Risk.** GPU-busier by definition when re-enabled? No: it returns to the *already-approved* path;
`GPU-BUDGET.md` is not affected because no pass is added. Pixels unchanged.

---

### C9 — Audio: the drop counter exists but is invisible; the only real loss mechanism under load is the 0.67 s cap
*moves: audio gap (chunks/min), and the ability to attribute one* — **O** first, then **T**, S

**Today.** `AudioLine.dropped` is incremented on overflow and on an out-of-range due time
(`receiver.rs:898,914`) and read **only** in `Drop`, at `log::debug` (`receiver.rs:928-934`) — invisible
at default log level, absent from `ReceiverStats`, absent from the FFI. The bounds are 400 ms of span
and 64 000 interleaved samples ≈ **0.67 s** (`receiver.rs:780-783`). The release thread is a plain
`thread::Builder` (`receiver.rs:839-841`) at normal priority, while 8 decode workers also run at
normal priority; the encoder workers are *lowered* to background priority (`sender.rs:653`) but the
receiver's decoders are not. If the scheduler starves `link-audio` for > 0.67 s the queue drops whole
chunks (a 20 ms hole each) — that is the only mechanism that can lose audio on a healthy sink.

**Drift is *not* a problem at this scale (judged, not assumed).** Audio is scheduled as
`ts + base + delay` on the receiver's monotonic clock (`receiver.rs:874-892`) against a sink that
consumes at its own device rate; a 50 ppm crystal mismatch needs ~2 h (400 ms ÷ 50 µs/s) to consume
the 400 ms span, after which one 20 ms chunk is dropped and the line re-anchors. That is inaudible
and bounded — do **not** add a resampler for this. The thing that is missing is the counter that
tells you it happened.

**Direction/size.** Add `audio_chunks_dropped`, `audio_queue_ms` (span of the queue) and
`audio_chunks_played` to `ReceiverStats`/`receiver_link_json`; optionally raise `link-audio` above
normal priority (and/or set the decode workers to background priority, matching the sender). Expected:
0 unexplained drops on a quiet box, and a non-zero counter that explains any future gap.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10` with 16 JPEG workers already running
(the loopback does this): acceptance **audio_chunks_dropped = 0** and `audio_queue_ms` p95 < 250 ms
over 10 min; then repeat under an artificial load (`-Width 3840 -Height 2160`) and accept drops
**only** if `audio_queue_ms` is pinned at 400 ms. **Falsifier:** the counter stays 0 in every run —
then the 0.96 is entirely C1 and this is observability only.

**Risk.** Scheduling priority changes can starve video; do it in the measurement run first, not by
default. No pixel/audio content change, no protocol change.

---

### C10 — Reconnect is a flat 2 s sleep, so a returned sender waits up to 2 s
*moves: reconnect time (currently 1.89 s against a 3 s limit)* — **L**, S

**Today.** `receiver.rs:657-662`: after every failed/short session, `for _ in 0..20 {
sleep(100 ms) }` — a fixed 2 s poll, no jitter, no fast path, and `resolve()` runs a fresh
`discovered()` scan each attempt (`receiver.rs:643`, `resolve` at `:448-468`). The soak enforces
reconnect ≤ 3 s (`soak-link.ps1:93`) and measured 1.89 s (`REPORT.md:94`), i.e. the fixed sleep is
most of the number.

**Direction/size.** 250 ms between attempts for the first ~10 s (a sender restart, a settings apply,
a cable replug all resolve in that window), then back off to 2 s; add ±10 % jitter. Expected:
reconnect p95 ≤ 1.0 s with no change to the disconnect-clear time (that is the 3 s silence deadline,
unchanged).

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 10 -KillAtSec 120` (script restarts the
sender) and the `-SuspendSec 8` variant: acceptance **reconnect ≤ 1.5 s** (from the restarted
sender's `listening` line to the receiver's `connected` line) and **no increase in failed handshake
log lines**. Note the rate limit (`receiver.rs:524-526`, 12 per 10 s per IP) only counts attempts
that *reach* the sender, so refused connections do not trip it — but a **wrong PIN** retried every
250 ms would now hit "too many pairing attempts" in ~3 s instead of ~24 s, so the fast window must
end after ~10 s or apply only to `ConnectionRefused`/unreachable errors.
**Falsifier:** the reconnect time is unchanged because the sender side (accept loop, handshake) is
the cost, not the sleep — check `sender.rs:486` (C14) before changing anything.

**Risk.** Faster polling on a dead target is more CPU/network churn; the backoff must be there or a
laptop left pointed at a powered-off PC wakes 4×/s forever. No protocol change.

---

### C11 — Per-frame payload copies on both ends (and one of them is documented as removed)
*moves: CPU% (small); fixes a stale claim in PERFORMANCE.md* — **T**, M

**Fixed 2026-12-08 (receive half).** The body read off the socket is the buffer that moves to the
decoder (`receiver.rs:3684`, no `to_vec`) and `BodyPool` recycles it into the next read, so
`PERFORMANCE.md:85-90` is now true — the copy it said was removed is removed, twice over. The encode
half is unchanged where it is inherent: the JPEG encoder compresses into its own buffer (`codec.rs:152-155`)
and one payload `Vec` is built per frame for the fan-out. The description below is the 2026-12-07 state.

**Before.**
* Receive: `let job = (seq, arrived, p.to_vec());` (`receiver.rs:1775`) copies the whole payload out
  of the message `Vec` it was just read into. `docs/archive/PERFORMANCE.md:85-87` states this copy was
  removed ("the decrypted message body is moved to the decoder … instead of copying the payload into
  a new `Vec`"); the code still copies.
* Send JPEG: `JpegEncoder::encode` copies the compressed bytes into a payload `Vec`
  (`codec.rs:20-25,157`) and the worker then copies that into a message frame
  (`sender.rs:576`, `protocol.rs:226-231`) — two full-payload copies per frame before the fan-out.
* Hardware stream: `StreamSink::write` copies every chunk (`receiver.rs:1265`) and
  `NativeDecoder::write_at` copies it again (`native.rs:92-96`).

**Direction/size.** Receive: carry `(Arc<Vec<u8>>, offset)` or move the body and slice it (a decoder
already takes `&[u8]`). Send: have `frame()`/`payload()` write into one buffer with the header
reserved, so the JPEG is compressed once into the buffer that goes on the wire. Expected: ~20–40 µs
per frame at 1080p (≈0.2 % of a frame) and 2–4 fewer allocations/frame; **not** a headline win —
worth doing when the file is already open for C7, not on its own.

**Measurement.** Same as C7 (10-minute `jpeg85` run, sender+receiver CPU seconds), plus the
`recv_to_decode` p95 from the perf log. Acceptance: any measurable CPU reduction with identical
`kbps`/`bytes_sent` and identical decoded pixels (SSIM/VMAF not needed: the bits on the wire must be
byte-identical). **Falsifier:** CPU unchanged (expected, at this size) — then only correct the doc.

**Risk.** The wire bytes must not change; the decoder must still see the 16-byte header. No protocol
bump.

---

### C12 — A Link at a different size than the canvas pays a CPU box-downscale inside every JPEG worker
*moves: sender CPU% (up to ~1 core at 1080p→720p60)* — **T**, cross-lane — **closed 2026-12-08**

**Status.** Fixed by L3 (AUDIT-LINK-FULL §14.16) and verified against this tree in
AUDIT-LINK-FULL §14.17: the compositor's JFIF pass writes the Link's own size and chroma layout, and
the sender takes those planes by length, so `codec::scale` is no longer on the scaled-JPEG hot path
(`frames_from_gpu_yuv` 600/600, `frames_from_bgra` 0). It still runs for a non-Program link target,
when a video consumer takes the frame's single NV12 pass, for two JPEG links at different sizes, for
the 4:4:4 side of a mixed set, and with `FERROUS_LINK_GPU_YUV=0`.

**Today.** `codec::scale` (`codec.rs:51-87`) is a float-per-pixel box filter using `rayon`, and the
JPEG worker calls it per frame when the frame size differs from the link size
(`sender.rs:572`); lossless does the same (`sender.rs:673`). A 720p Link from a 1080p canvas reads
8.3 MB and writes 3.7 MB per frame, on every worker that happens to take a job, i.e. nested rayon
inside an already-parallel pool. The engine can produce the JFIF YCbCr at the target size instead
(the other lane's `set_nv12_size` work), which would make this path free.

**Direction/size.** Prefer the engine's sized YCbCr read-back for scaled JPEG links and delete the
CPU path from the hot loop (keep `scale` for lossless and for the rare mismatch). Expected: the
1080p→720p JPEG sender drops by roughly one core's worth of memcpy/filter work, and the
`frames_from_gpu_yuv` counter (already in `SenderStats`, `sender.rs:54`) starts moving on scaled
links.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 5 -Width 1280 -Height 720` vs
`-Width 1920 -Height 1080`, same content: acceptance **≥ 15 % lower sender CPU seconds** at 720p and
`frames_from_gpu_yuv` > 0. **Falsifier:** the engine cannot produce JFIF at a non-canvas size without
a read-back (check with the render lane) — then the CPU filter is the cheapest option and this
becomes a documentation note.

**Risk.** Pixels: a different downscale kernel changes the picture (box filter vs GPU bilinear), so
this needs an SSIM check against the current path, not just a CPU number. It crosses into
`ferrous-engine`/`ferrous-render`, i.e. the other lane's files — coordinate before touching.

---

### C13 — Uncompressed PCM is 1.54 Mbps and dominates a static JPEG link
*moves: bandwidth (kbps) — a product decision* — **T**, post-beta

**Today.** `push_audio` sends 16-bit PCM at 48 kHz stereo continuously (`sender.rs:1036-1051`,
`AUDIO_BYTES_PER_SEC` at `:100`): **192 KB/s = 1.54 Mbps**, whether the track is silent or not. On a
static 1080p JPEG link (one encode/s at ~150 KB ≈ 1.2 Mbps) audio is > 50 % of the traffic and the
largest single message stream through the AEAD. Already noted as a post-beta item by the protocol
audit (§13); it is listed here because it is the only *throughput* number in the pipeline that is
obviously out of line, and because any future Opus work needs the audio path (C9) instrumented first.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 2 -Codec jpeg85` with a **static-only**
scene, so the video cost is ~1 encode/s. The script has no static-only switch; either add
`-StaticSecs`/`-AnimatedSecs` to it (the example already accepts `--static-secs`/`--animated-secs`,
`link_soak.rs:241-252`) or drive the two roles by hand with `--static-secs 600 --animated-secs 0`.
Acceptance is a *decision*, not a number — record `kbps` for video-only and audio-only (silence vs the
440 Hz tone) and decide whether 1.54 Mbps is acceptable for the beta. **Falsifier:** if a static
link's `kbps` is dominated by something else, re-measure before designing Opus.

**Risk.** Opus changes the audio (lossy) and the wire format → protocol/Hello change and a version
bump. Silence-skipping alone is wire-compatible but changes what the peer sees (it already handles a
gap as silence, `receiver.rs:793-799`), so it could ship alone. Do not do it without the owner.

---

### C14 — The accept loop polls every 30 ms, so an idle sender wakes 33×/s and a connect can wait 30 ms
*moves: idle CPU/wakeups; connect time (−30 ms worst case)* — **O**, S

**Today.** `sender.rs:424-490`: the listener is non-blocking (`sender.rs:376`) and `accept()` is
retried with `thread::sleep(30 ms)` on `WouldBlock` (`:486`). One sender therefore wakes ~33×/s
forever, even with zero receivers, and the worst-case accept latency is 30 ms (visible as part of the
1.00 s "connect" number). The beacon thread is separate and cheap (10 × 100 ms, `:515-520`).

**Direction/size.** 250 ms poll while nobody is connected (the accept latency then rides on the
receiver's retry, C10), or a blocking accept plus a self-connect wake on `stop`. Expected: 33 → 4
wakes/s and no measurable connect regression once C10 lands.

**Measurement.** `pwsh -File tools/soak-link.ps1 -Minutes 2` (connect time) plus `Get-Process` CPU
seconds for a sender that is started with **no receiver** for 60 s (a plain `link_soak --role sender
--seconds 60`): acceptance connect ≤ 1.2 s and idle CPU < 0.05 s per 60 s. **Falsifier:** the wakeups
cost nothing measurable (< 0.01 s/min) — then leave it alone; the 30 ms is inside the noise.

**Risk.** A longer poll adds latency to a *first* connection; do it together with C10 or not at all.

---

## 2. Examined and judged correct — do not "optimise" these

| Thing | Where | Why it is right |
|---|---|---|
| **One encode, Arc fan-out, per-client newest-wins video slot** | `sender.rs:204-231`, `284-325`, `1131-1145` | The payload is encoded once and shared (`Arc<Vec<u8>>`); only the *pointer* is cloned per client. The 3-deep deque drops the oldest waiting picture, which is exactly what keeps a slow receiver's latency bounded. Adding per-client encodes or a deeper queue trades bandwidth/CPU for lag. Protected by the soak's static/animated encode-rate and latency criteria. |
| **Deliberate one-frame + adaptive jitter hold** | `receiver.rs:1323-1425` (pacer), `985-1046` (`PlayOut`), `MAX_DELAY_US` 150 ms | This is the ~16.7 ms that dominates the 24 ms p50. It exists to turn a bursty socket/decode into an even cadence; deleting it lowers p50 on a perfect LAN and makes the picture judder and drop on anything real. Only shrink it with a *measured* drop/judder comparison (the soak's `frames_dropped`, `late_permille`, `jitter_ms_p95`). |
| **The last picture must not outlive the connection** | `receiver.rs:396-402` (`Timeline::clear`), called at `:1971`; test `a_disconnected_link_does_not_keep_the_last_picture` `:2004-2023` | Keeping the frame to "avoid a black flash" on reconnect is the frozen-stream failure. Protected by the soak's `stale_frame_polls` criterion (`REPORT.md:71`, `link_soak.rs:694-701`) — a regression fails the run, so never relax that counter to make a reconnect look smoother. |

Also worth protecting, less likely to be touched: the receive-path measurement is deliberately
lock-free and allocation-free (`timing.rs:129-158`, `quality.rs:293-304`) and can be switched off with
`FERROUS_LINK_STATS=0` (`receiver.rs:179-194`); the lossless delta chain is single-worker by design
(`receiver.rs:1577-1582`); and `set_nodelay(true)` on both sides plus the "length and body in one
write" rule (`protocol.rs:112-160`) are why a 17-byte `REPEAT` does not wait for a delayed ACK.

---

## 3. First measurements (in this order, ~45 min total)

Run one at a time on an otherwise idle box; `link_soak` is not `ferrous_qt`, so the single-instance
lock in `docs/QT-CI.md` does not apply, but the ports (47778/47777) do.

```powershell
# 1. A baseline long enough for the harness's own rules (memory enforced, 600 latency samples).
pwsh -File tools/soak-link.ps1 -Minutes 10

# 2. The shipping (encrypted) path, to size C7. Same box, same content.
pwsh -File tools/soak-link.ps1 -Minutes 10 -Pin 1234

# 3. Lossless, to size C6 (allocation per frame).
pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec lossless

# 4. The hardware path (needs ffmpeg on PATH): the 1 s static refresh and C11's stream copies
#    (C8 needs the example's --gpu-frames flag first, which does not exist yet).
pwsh -File tools/soak-link.ps1 -Minutes 2 -Codec x264:6000

# 5. Single-core codec cost, so "decode p50 11 ms" can be split into work vs queue wait.
cargo run --release -p ferrous-link --example codec_stages
```

For 1–4 add `$env:FERROUS_PERF_LOG = "1"` (the receiver's 5 s line has the 512-sample percentiles,
which the once-a-second JSONL cannot give you), and keep the `report.txt` each run writes. While a run
is live, `Get-Process link_soak | Select Id,CPU,WorkingSet64` gives both processes' CPU seconds and
memory; tell the sender from the receiver with
`(Get-CimInstance Win32_Process -Filter "Name='link_soak.exe'").CommandLine`. For run 1 record the
receiver's CPU seconds before and after (the difference ÷ seconds is the number C6/C7/C11 move).

**Acceptance thresholds for the first pass (no code change yet):**

| # | Metric | Where | Pass | Investigate if |
|---|---|---|---|---|
| 1 | picture latency p50/p95/max | soak line + perf log | p95 ≤ 60 ms, max ≤ 120 ms | p95 > 60 ms on loopback |
| 1 | receiver memory slope | soak ("receiver memory") | ≤ 3 MB/min, start≈end | any straight line |
| 1 | `late_permille` / `frames_dropped` | soak quality / counters | late ≤ 200 ‰, drops ≤ 0.5 %/s | late > 500 ‰ — record it as loopback contention (caveat 1), not a code fault, until a two-PC run repeats it |
| 2 | sender+receiver CPU seconds vs run 1 | `Get-Process` | +8 % max (AEAD is real work) | +20 % → C7 is bigger than estimated |
| 3 | decode p50/p95/p99 | perf log | p50 ≤ 12 ms, p99 ≤ 30 ms | p99 > 50 ms → C6 |
| 4 | `frames_static_skipped`, kbps stability | sender JSONL | skips ≈ fps−1 per static second, kbps ±20 % | skips 0 (hop back to FFmpeg path) or kbps sawtooth |
| 5 | 1080p q90 encode/decode per core | stdout | record only (no threshold) | decode > 8 ms → the 11 ms is queue wait, see C4 |

If run 1's p95 is inside 60 ms, C4 and C5's latency half are theoretical on this hardware and C1/C2/C3
(fix the metrics) become the next task, not a pipeline change. If run 1's memory slope is flat, C5
needs the "consumer stops polling" harness flag before it can be judged at all — say so rather than
claiming a number.

---

## 4. Doc claims that no longer match the code (polish, not ranked)

* `docs/archive/PERFORMANCE.md:85-87` — "no second copy of the received payload … moved to the decoder".
  `receiver.rs:1775` still does `p.to_vec()`. Either C11 or correct the paragraph.
* `docs/archive/PERFORMANCE.md:81-84` — "it now checks `is_full()` first". `sender.rs:1028-1032` calls
  `try_send((frame.clone(), protocol::now_us()))` directly; the clone is Arc bumps, so the paragraph
  overstates both the previous and the current cost. Correct the wording either way.
* `docs/archive/wip/link-soak/REPORT.md:180-186` asks for `queue_bytes`; still absent (C2).
* `ferrous-ffi/src/outputs.rs:817-833` — `sender_link_json` carries neither `frames_static_skipped`
  nor `frames_from_gpu_yuv`, so the Qt Link card cannot show the two numbers that prove the static
  and GPU-YCbCr paths are working (both exist in `SenderStats`, `sender.rs:48,54`).
* `docs/archive/PERFORMANCE.md:117` says JPEG uses "up to 14 workers"; `sender.rs:547` is
  `software_worker_count(16)` and `receiver.rs:1577-1582` uses
  `available_parallelism/2` clamped 2–8. Record the real local numbers in the doc rather than a
  fixed count.

## 5. Open questions this audit cannot answer without two machines

1. Does the **sender's kernel buffer** (4 MB, `protocol.rs:114-119`) dominate latency on Wi-Fi or a
   100 Mbps switch? On loopback it is invisible; the app-level budget only covers what the app
   queues (C2). Measure on the `CHECKLIST.md` pair with a shaped link before resizing `SO_SNDBUF`.
2. Is `decode p50 11 ms` real work or queue wait? `codec_stages` (command 5) answers it for one core;
   a two-PC run answers it for the receive PC.
3. Does a Link source that is **not in the active scene** still get polled by the compositor? That
   decides whether C5 is a 265 MB bug or a guard. Answer by watching `frames_dropped` and the working
   set with such a source configured (no harness change needed for the observation, only for the
   assertion).

---

## 6. Published telemetry (implemented 2026-12-07)

The docks can now bind both Link halves. The sender list is `Engine::link_stats()`, the receiver
list is `Engine::link_receivers()`; `Engine::link_telemetry()` returns the pair in one call. The
FFI `link` array and the egui Stats dock are separate lanes; the names and units below are what a
consumer should read (no re-derivation).

### Sender — `SenderStats` (`Engine::link_stats()`, elements are `LinkSenderStats` = name/port/stats)

| field | unit | meaning |
|---|---|---|
| `queue_budget_bytes` | bytes | the ordered-queue cap this Link runs with (`queue_budget(cfg)`); `queue_bytes` above it cuts a client (`queue_cuts`) |
| `codec()` → `SenderCodec.kind` | `CodecKind` | `Jpeg`, `Lossless` or `Stream` (hardware MPEG-TS); `None` before `start` |
| `codec()` → `.full_chroma` | bool | JPEG 4:4:4 instead of 4:2:0; false for other kinds |
| `codec()` → `.width`, `.height` | pixels | the size actually sent on the wire (not the canvas) |
| `codec()` → `.fps` | frames/s | the frame rate advertised in the handshake |
| `codec_kind` / `full_chroma` / `width` / `height` / `fps` | raw atomics | the same facts behind `codec()` (`codec_kind` is 1/2/3, 0 = not published) |

### Receiver — `LinkReceiverState.state` (`Engine::link_receivers()` / `link_telemetry()`)

| field | unit | meaning |
|---|---|---|
| `handoff_ms_p50`, `handoff_ms_p95`, `handoff_ms_max` | ms (f32) | end-to-end picture latency at the consumer's actual poll (`ReceiverStats::handoff_latency`), newest 512 pictures; 0 before the first picture |
| `frames_dropped` | count | pictures discarded before display (decode failure, decoder backlog, superseded) — already published |
| `frames_idle_skipped` | count | of those, pictures dropped without decoding because nobody drew the source (C5) |
| `stale_frame_polls` | count | polls handed the same picture serial as the previous poll (no new picture due); normal when the consumer polls faster than the link, a burst after a disconnect means a picture outlived the link |
| `connected_secs` | seconds | how long the current session has been up; 0 while disconnected |
| `connect_ms` | ms | latest attempt start (resolve + TCP + handshake) → first message; excludes the retry interval |
| `reconnect_ms` | ms | previous session end → latest session's first message; includes the fixed 2 s retry interval; 0 until the first reconnect |
| `reconnects` | count | successful connections after the first one |
| `unexpected_disconnects` | count | sessions that had reached a live session (first message) and ended while the receiver was not being stopped (sender restart, cable pull, watchdog) |

The app's `StatsInput.links` is sender-only today. To show the receiver half it should call
`Engine::link_telemetry()` and add a `Vec<LinkReceiverQuality>` (read `.state` for the fields above,
`.quality` for jitter/loss/late/decode); `StatsInput.links` itself can stay the `link_stats()` list and
also read `queue_budget_bytes` / `stats.codec()` from each `SenderStats`.

