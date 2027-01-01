# AUDIT — streaming, recording and the replay buffer as one system

Status: **audit only, nothing changed.** Branch `ui/modern-shell` @ `a98b95d`. Written 2026-12-07.
Scope: `crates/ferrous-output/**`, the FFmpeg-facing half of `crates/ferrous-encode/**`, the replay ring,
and the engine's output lifecycle in `crates/ferrous-engine/src/lib.rs`.

Line numbers are the **working tree at audit time**. Other lanes had uncommitted edits in
`crates/ferrous-engine/src/lib.rs` (+75/−3) while this was written; if you diff against `HEAD`, add up
to ~80 lines below `lib.rs:2804` before comparing.

Every claim has a `file:line`. Claims I could not measure are marked **(H)** for hypothesis and carry
the measurement that would settle them. Severity is about the product, not about how hard the fix is:

| Sev | Meaning |
|---|---|
| **S1** | Silent loss or corruption of the thing the user asked for (a recording, a stream, a clip). No error shown. |
| **S2** | User-visible breakage or data at risk under a condition that will happen (a drop, a crash, a save). |
| **S3** | Cost, quality or resilience regression: measurable work, degradation, or an invariant eroding. |
| **S4** | Nits, stale comments, doc drift. |

---

## 0. Evidence used

| ID | Source | What it gives |
|---|---|---|
| **E1** | `D:\soak\b2-30m` (30 min, 12 files, `soak.md:32` **FAIL, worst 51.44 %**) | The gross failure: 20 s requested, 9.71 s and 11.21 s recorded. |
| **E2** | `D:\soak\b2-12m-nvenc` (12 min, 22 files, `soak.md:31` **FAIL, worst 6.26 %**) | The systematic failure: every file 20.1–21.3 s with video short of audio. |
| **E3** | `docs/archive/wip/perf/STREAM-PROBE.md:167-181` | Loopback RTMP: handshake, FLV, H.264, one AAC track, flush on stop. 295 frames in 10.010 s, `first_frame_ms=83`, FLV 7,446,738 B / 10.136 s. |
| **E4** | my `ffprobe` re-read of E1/E2 files (commands in §9.1) | Per-file video frame count, last video PTS, last audio PTS, container duration. This is how the two failure classes were separated. |
| **E5** | `D:\soak\b2-30m\engine\ferrous-studio.log:114-127` | The two FFmpeg spawns (23:48:31Z), then `31.0 / 13.5 / 23.9 / 25.4 / 26.8 fps`, `readbacks 2.00-2.16` per frame, `canvas copies 0.87-1.00`, `sessions 0`. |
| **E6** | `D:\soak\b2-30m\app.stderr.log`, `soak-run.log:6-11` | `record_start -> OK` … 20 s later `record_stop requested` … `Recording saved` ~1.0 s later, per cycle. Confirms the requested window and the stop latency. |
| **E7** | `D:\soak\soak-classic-3c-b` (2026-12-08, 3 cycles, stress run) | **The shipping shell**, not the abandoned one: `target\release\ferrous.exe`, hotkey-driven record + replay, 4/4 recordings inside ±3.8 %, drift 79 ms, 0 audio drops, 6/6 replay clips (two saves in one second → `Replay <epoch>.mp4` + `Replay <epoch> (2).mp4`), all 8.02–8.03 s. |

**Caveat on E1/E2/E5:** they were recorded by the *Qt* shell (`ferrous_qt.exe`), which is not the
binary that ships. The harness now defaults to the classic app (`-Shell classic`,
`target\release\ferrous.exe`, E7) and keeps the Qt path behind `-Shell qt`; the findings above were
all in shared crates (`ferrous-output`, the engine's output lifecycle) or in the engine/FFmpeg path
both shells use, so they apply to the classic app, but the *numbers* in E1/E2/E5 are Qt-shell
numbers and should be re-baselined with the classic run before quoting them again.

The soaks ran the **FFmpeg** path (`libx264`, `-pix_fmt yuv420p`, 1920×1080@60 + 1080×1920@60, two
processes; `E5:114-115`), not the zero-copy NVENC path, even though the profile had
`zero_copy_encoding: true` (`seed-settings.json`): `zero_copy_config` only accepts `*_nvenc`
(`crates/ferrous-engine/src/lib.rs:1868-1872`). Read every finding below against that: the CPU
conversion + x264 path is what shipped in the soak, and it is the path with the worst timeline
behaviour.

---

## 1. Executive summary

The system has **one structural defect that generates most of the others**: an output's timeline is
built from *how many* frames and samples were delivered, not from *when*. Raw video and raw audio go
into FFmpeg over two anonymous pipes with no timestamps (`crates/ferrous-output/src/lib.rs:405-421`),
so FFmpeg stamps them by count. Every frame the render loop skips and every audio chunk the mixer
drops therefore **shortens the recording instead of leaving a gap**, and it does so independently for
video and audio. That is why a 20 s record is 9.71 s of file with 7.58 s of video and 9.69 s of audio
(E1 + E4) — three different "durations" for one recording, and no error anywhere.

Ranked:

| # | Finding | Sev | Measured? |
|---|---|---|---|
| R-1 | Raw pipes have no timestamps: dropped frames/chunks silently shorten the file and desync A/V (20 s → 9.71 s; video 7.58 s vs audio 9.69 s) | **S1** | Yes (E1,E4,E5) |
| X-1 | Audio subscriber drops are **silent and uncounted** (200-chunk ≈ 2 s ring, `try_send` drop). **Fixed:** `audio_chunks_dropped` is counted and published (Phase 1, §X-1); since 2026-12-08 the other loss channel — encoded packets the muxer could not take — is `packets_dropped` with a `gap_note` (E4) | **S1** | Yes (code) + E1/E4 |
| S-2 | A stalled stream has **no watchdog**: `write_all` on FFmpeg's stdin blocks forever, output stays `running`, no reconnect, no event | **S1** — **fixed** §8.1 | Now: 3 s `rw_timeout` + 5 s watchdog, bounded 8-frame queue |
| R-2 | The "owed frames" repayment writes extra frames *after* the fact, invisible to audio, and can stretch a file past its stop; a deficit at stop is simply lost | **S2** — **fixed** §8.0 | Yes (E2 + code) |
| P-1 | A replay save reads `seg%03d.ts` while the segment muxer may be **rewriting the same names** (`-segment_wrap`) → corrupt/duplicated clip | **S2** — **fixed** §8.1 | Snapshot + 188-byte alignment, tested under a real wrap |
| L-2 | On exit, streams are stopped **asynchronously** and FFmpeg children have no job object → orphan `ffmpeg.exe`, unflushed FLV after the shell dies | **S2** — deferred §8.1C | Code |
| R-3 | MP4 (selectable; the **default replay container**) uses `+faststart` (moov written only at close) → a stop that exceeds the 15 s grace is **killed into an unplayable file**; the code comment claims crash-safety it does not have | **S2** — **fixed** §8.1C | Measured: killed faststart MP4 = `moov atom not found`; fragmented plays to 8.000 s |
| C-1 | Stream + record never share an encoder (different `TargetProfile` ⇒ different hash) even with identical settings; a 3rd session for replay | **S3** | Code + E5 `sessions 0` |
| S-5 | NVENC session exhaustion silently falls back to CPU x264 (one `log::warn`) | **S2** *(H)* | No |
| P-2 | Two replay saves in the same wall-clock second write the **same path** (`-y`, no existence check) | **S2** — **fixed** §8.1 | Unit + two-save test |
| L-1 | `Engine::drop` never stops `record_vertical` explicitly; it is finalised later, during `Shared`'s drop | **S2** | Code |
| L-4 | After any record recovery the vertical companion keeps writing the original name and is never restarted; recovered segments are main-only | **S2** — **fixed** §8.1C | Kill test: both recovered, 55 frames / 2.06 s each |
| S-3 | Reconnect = full restart, fixed 5 s, 10 attempts, 30 s probation, no backoff/jitter/partial resume | **S3** | Code |
| C-2 | Two outputs at the same size do **two identical CPU conversions**; two different scaled sizes turn the fused NV12 pass off for both | **S2/S3** | Code + E5 (`readbacks 2.0`) |
| C-3 | The render thread pays a full-canvas BGRA read-back per frame whenever any output needs BGRA (E5: 2.0/frame, 13.5 fps) | **S3** | Yes (E5) |
| C-5 | "Record the stream" (copy the stream's packets into the file) would remove one encoder + conversion + read-back; it is a product decision with real trade-offs | **S2/S3** | Code |
| Q-1 | A live x264 stream still has B-frames: `-tune zerolatency` then `-bf` re-enables them, contradicting the comment | **S3** | Code |
| Q-2 | `-g == -keyint_min` forbids scene-cut IDRs for up to the whole GOP (2 s) | **S3** | Code |
| P-3 | Replay ring: `seconds/2 + 3` segments at **record quality** on the **system drive**, no size cap, doubled with the vertical twin | **S3** | Code |
| L-6 | `is_running()` on the render thread takes the child mutex a stop can hold across `wait()` | **S3** | Code |
| S-6 | The classifier labelled the GPU's concurrent-session limit (`OpenEncodeSessionEx failed: out of memory (10)`) a **device loss**, so the engine retried a limit five times | **S2** — **fixed** §8.2 | Session limit → `session-limit`, not recoverable; device/OOM unchanged |
| R-8 | A full volume lost the muxer's trailer: the file kept its data but reported no duration/index, and a failed replay save left a clip-shaped corpse | **S1/S2** — **fixed** §8.2 | 53.5 MB mkv → `duration=0`; now stops at 16 MB free, 12.03 s, index written |
| R-9 | The FFmpeg-encode replay path emitted `-g 600` for a 5 s segment (the in-process encoder caps at 300), so pieces could start mid-GOP and a clip could open on a non-keyframe | **S2** — **fixed** §8.3 | One shared `replay_keyframe_secs`; args now `-g 300` for replay, `-g 600` for a recording |
| S-7 | The first output start after launch ran the `-thread_queue_size` probe inline (**23 ms cold**, 16 ms warm) | **S3** — **fixed** §8.3 | `prewarm_ffmpeg`: single-flight and cached; first start 3.9 ms vs second 4.0 ms |
| R-10 | A replay save copied the **whole** selection to `%TEMP%` before muxing: 770 MB / 203 ms for a 5-minute ring — slow, and a second place the disk can fill | **S3** — **fixed** §8.3 | Head (oldest 10 s, ~25.7 MB) staged, rest streamed: save 1.96 s → 0.77 s |
| E-14 | A `preset` written for another encoder family (x264's `veryfast` with an NVENC encoder) made **every** NVENC output die 0.42 s after start as `encoder` (non-recoverable): `zero_copy_config` declined the in-process path, and the FFmpeg fallback was built from the same unparseable preset | **S1** — **fixed** §8.4 | Resolved to the encoder's catalog default on both paths, logged + an engine event; M2 stage 3 5/5 again |
The single highest-value fix is R-1 + X-1 in one change (timestamps in, audio gaps filled). It turns
"the recording is wrong and nobody knows" into "the recording is right, or the gap is visible", and it
makes the existing `drift_ms` counter a usable gate.

---

## 2. Streaming

### S-1 (context) — the stream uses the same timestamp-less pipe

`Target::Stream` builds the same raw inputs as a file (`lib.rs:405-421`); only the muxer differs
(`lib.rs:505-520`: `flv` for rtmp(s), `mpegts` for srt/udp, `whip` for http(s), AAC except Opus for
WHIP). So every finding in §3 (R-1) applies to a stream too, with one difference of consequence: a file
is read after the fact, a *live* stream is judged in the moment, so dropped frames are visible as
choppy video *and* the stream drifts behind wall clock permanently (FFmpeg is told 60 fps and fed
fewer frames, so it either duplicates (`-fps_mode cfr`, `lib.rs:450`) to keep 60 fps — the good case —
or, with the encoder behind, buffers and adds latency).

For the **zero-copy** path the picture is partly better: packets carry the compositor's loop tick as
PTS (`lib.rs:5246` `set_encode_pts`, then `es_mux.rs:63-70`), so a frame the *writer* drops leaves a
gap in PTS instead of renumbering the frames after it. But the tick is a loop counter, not wall clock:
when the loop itself is slow (E5's 13.5 fps), the encoded stream compresses exactly like the raw one.
(H: only the raw path is measured; the encoded path's PTS-vs-wall-clock relationship is inferred from
`frame_no`.) The audio input is the raw socket either way, so audio can still collapse (X-1).

**Invariant at risk:** brief §7.1 (render thread never blocks on a network) — see S-2.

### S-2 — **S1 (H)**: no stall detection; a silent network drop freezes the stream indefinitely

**Fixed (2026-12-07):** the live path now has two bounds and a state change — see §8.1. FFmpeg gets
`-rw_timeout 3000000` (3 s of no I/O progress → FFmpeg exits with the network error) and the writer
has a `STALL_BOUND` watchdog (5 s with a write in flight → `Network` failure + child kill), while the
frame queue stays bounded at 8 frames. The finding below is the state before that change.

*Where.* Raw path: the video writer does `stdin.write_all(bytes)` on the output thread
(`lib.rs:970`), then `while video_rx.is_empty() && owed > 0 { stdin.write_all(bytes) }`
(`lib.rs:982-987`). There is no timeout, no byte-rate check, no "no progress from FFmpeg" watchdog.
The only liveness test is `child.try_wait()` in `is_running` (`lib.rs:1183`), i.e. *process* liveness.
`supervise` (render thread, every 500 ms: `lib.rs:6558-6569`) acts only on `!is_running()`
(`lib.rs:8942`).

*What happens on a 2 s drop (H, reasoned from the code).*
- **RST/ENETUNREACH** (a service restart, a firewall rule, a NAT timeout that resets): FFmpeg's socket
  write fails, FFmpeg prints an error and exits. `is_running` goes false within 500 ms, the output is
  retired, `stream_retry` is set with `RECONNECT_DELAY = 5 s` (`lib.rs:2228`, `8960`), and a new
  FFmpeg starts. The service sees a **new** RTMP session. Gap ≈ 5 s + handshake ≈ 6–8 s.
- **Silent drop** (no RST: a lost uplink, a suspended VPN, a half-open TCP): FFmpeg blocks in its
  socket write; FFmpeg's stdin stops draining; our `write_all` blocks forever. `is_running` stays
  true. `supervise` never fires. The output keeps counting `frames_skipped` (`lib.rs:1151-1154`) and
  the UI keeps saying "live" — while nothing leaves the machine. Recovery depends on the OS TCP
  retransmit timeout (minutes), or on the user pressing Stop, which kills FFmpeg at the 15 s grace
  (`lib.rs:527`, `1344-1355`).

*Proof.* Point the probe at a listener, then break the path without closing the socket (suspend the
listener process, or drop the interface) and watch `Engine::status().streaming.frames_written` keep
rising while the receiver's byte count is frozen. The `PacketSink` path already has the right shape
for this: a 750 ms send timeout for live targets (`lib.rs:730-735`) that fails the output with
`FailureClass::Network`. The raw path has no equivalent.

*Fix.* S. A watchdog in the video thread: track "bytes accepted by FFmpeg's stdin" and "FFmpeg's
last progress line" (`stats.muxer_bytes()`, updated from `size=` once a second,
`stats.rs:402-407`); if a live output has had a blocking write for more than ~2 s, or the muxer
counter has not moved for ~3 s while frames are queued, fail the output with `Network` and let M3
reconnect. Do **not** put it on the render thread. This also gives the 750 ms / 2 s numbers one home.

*Invariant at risk:* brief §7.1 and the product promise "it is live".

### S-3 — **S3**: reconnect policy is a fixed hammer

*Where.* `RECONNECT_DELAY = 5 s` (`lib.rs:2228`), `MAX_RECONNECTS = 10` (`lib.rs:1787`), attempts are
counted before the start (`lib.rs:9039`), a success parks the retry at `now + 30 s`
(`lib.rs:9236`) so a re-drop during the first 30 s keeps the same streak (`lib.rs:8962-8970`), a
device rebuild resets the streak to zero and reconnects immediately (`lib.rs:9124-9129`, `8956-8969`).
Keyframe recovery is handled correctly: a restarting zero-copy output asks for an IDR at its first
packet (`lib.rs:9229` → `force_restart_idr`, `lib.rs:6890`), and an FFmpeg restart opens a new encoder
whose first picture is an IDR.

*Consequences.* (a) No exponential backoff or jitter: ten attempts over ~50 s against a service that
rate-limits reconnects gets the key banned. (b) After ten failures the engine gives up **for the rest
of the session** (`lib.rs:9249-9254`) with an event the shell shows as a toast, and there is no
"retry" affordance in the ABI. (c) No partial resume: every reconnect is a new FLV session, so a
service that keeps the old session alive for a while sees two publishers. (d) Detection is only as
fast as `supervise`'s 500 ms tick (`lib.rs:6558`).

*Fix.* S/M: backoff 1/2/4/8/15/30 s capped, a jitter of ±20 %, and don't count attempts while the
previous session lasted > 30 s. M: keep the "give up" but expose it as a state the shell can retry.
*Invariant:* brief §7.2 (bounded queues) is respected; this is product resilience.

### S-4 — **S3**: mux ordering is correct, but the audio/video start is a race

`-map 0:v -map 1:a` (`lib.rs:422-425`), one TCP input per audio track (`lib.rs:411-421`), each with its
own writer thread (`lib.rs:996-1082`). FFmpeg interleaves by DTS, so ordering is fine. What is *not*
anchored is the origin: both raw inputs start at t=0 for their own first byte. The audio thread
buffers everything received before FFmpeg accepts its input (`early`, `lib.rs:1008-1063`, up to 15 s,
`lib.rs:1004`) and replays it, so audio that arrived early is not lost, but the audio timeline's
t=0 is "the first chunk FFmpeg read", which is not guaranteed to be the video's t=0. That is a
systematic sub-second offset, invisible in the file (no reference), and it is *added to* whatever
R-1 produces. Fix belongs with R-1: one wall-clock anchor for both inputs.

### S-5 — **S2 (H)**: NVENC session exhaustion drops silently to CPU x264

`start_output_on` tries the GPU path and, on any error, logs one warning and builds the FFmpeg output
instead (`lib.rs:1951-1961`). Session-limit errors arrive that way (`AttachError::Closed` /
`create()` failing in `session.rs`), so a fourth or fifth output (stream + record + replay + vertical
replay + extras, each a session when their settings differ — see C-1) can silently downgrade one of
them to `libx264` at 1080p60: a large CPU/GPU/latency change with no event, no UI state, and the
stream is the one that suffers. `docs/GPU-BUDGET.md` classifies GPU-busier changes as needs-proof;
this is the mirror image and equally unmeasured.

*Proof.* Start five destinations with distinct bitrates on a 3-session driver and count
`encoding on the GPU inside Ferrous Studio (zero copy)` lines (`lib.rs:2193-2198`) against
`output_pids()` (`lib.rs:2996`); only the ones with a line are on the GPU. *Fix.* S: surface the
fallback as an `EngineEvent::Warning` and a per-output `path: gpu|cpu` field.

---

## 3. Recording

### X-1 — **S1**: audio chunks are dropped silently and never counted

**Fixed in Phase 1 (§8.0):** the mixer counts the loss per subscriber, the output copies it into
`StopReport::audio_chunks_dropped`/`audio_drops`, the writer writes the lost span as silence, and
the soak gates on it. **Second channel closed 2026-12-08 (E4):** a muxer too slow to take *encoded
packets* now counts them too — `StopReport.packets_dropped`, `outcome = stopped-with-gaps` and a
`gap_note` naming the resource — so neither loss is uncounted any more. The finding below is the state
before both changes.

*Where.* `AudioEngine::subscribe_track` gives each output a **200-chunk (~2 s) bounded** channel
(`crates/ferrous-audio/src/lib.rs:953-962`). The mixer's per-tick send drops on a full queue and keeps
the subscription (`crates/ferrous-audio/src/lib.rs:1061-1066`: `Ok(()) | Full(_) => true`) — no
counter, no log, no padding. Only the *resync* path counts drops
(`crates/ferrous-audio/src/lib.rs:1024-1044`, `1084-1090`), so the normal-path loss is invisible even
to `FERROUS_PERF_LOG`. The output side then writes what it received into a timestamp-less `f32le`
socket (`crates/ferrous-output/src/lib.rs:1064-1077`), so a dropped span is not a gap, it is a shorter
track.

*Why it matters more than the ring size suggests.* The consumer stalls whenever FFmpeg stops draining
its audio input, which happens exactly when the muxer is behind (`lib.rs:1064-1077` blocks in
`write_all`). The 2 s slack is consumed, then audio is discarded for as long as the stall lasts. E1/E4
show the result: 9.685 s of audio in a 20 s window.

*Fix.* S: count the drop in the mixer and surface it (`audio_chunks_dropped`), pad with silence to keep
the clock, and let R-1's `aresample=async=1` fill the gap in the file. *Invariant:* brief §7.2 — the queue is
bounded as required; it is the silence about it that is wrong.

### R-1 — **S1**: the recording's timeline is a frame count, so loss silently rewrites the file

**Fixed in Phase 1 (§8.0):** the raw video input is wall-clock timestamped, `vfr`/`cfr` chosen per
target, the audio timeline is kept by writing silence for lost chunks, and the zero-copy path
compensates its own PTS. The measured result is in §8.0. The finding below is the state before that
change.

*Where.* Video: `-f rawvideo -pix_fmt <yuv|bgra> … -framerate <fps> -i pipe:0` (`lib.rs:380-410`),
plus `-fps_mode cfr` (`lib.rs:450`). Audio: `-f f32le -ar 48000 -ac 2 -i tcp://…` (`lib.rs:411-421`).
Neither input has a timestamp; FFmpeg assigns `n/fps` and `samples/48000`.

*Measured (E1 + E4).* `2026-12-07 18-48-31.mkv`, requested 20 s:

| Quantity | Value |
|---|---|
| Container duration (`ffprobe format.duration`) | **9.711 s** |
| Video frames decoded (`-count_frames`) | **456** → 7.60 s at 60 Hz |
| Last video packet PTS | **7.583 s** |
| Last audio packet PTS | **9.685 s** |
| File size | 346,036 B |

All three "durations" disagree. The container reports the audio's; the video ends 2.1 s earlier. The
same run's `18-58-31.mkv` is 11.211 s with 520 frames. The render-loop log for that window is
`31.0 / 13.5 / 23.9 / 25.4 / 26.8 fps` with `work avg` 29–73 ms (`E5:116-127`) — i.e. ~24 fps average,
which is **480 frames per 20 s**, matching the 456 counted. So the video did not "lose" frames in the
writer: the compositor never produced them, and the file was built from what arrived.

*Why the audio lost 10 s too.* X-1: the writer blocks in `sock.write_all` (`lib.rs:1072`) while FFmpeg
is behind, FFmpeg stops draining the socket, and the ~2 s subscriber ring overflows and discards the
rest with no counter (`crates/ferrous-audio/src/lib.rs:1061-1066`). When the writer unblocks it sends
live samples again; with no timestamps the dropped span is simply missing. (H: this is the mechanism;
the code path is exact, the specific 10 s is inferred from the numbers. The X-1 counter proves it in
one soak.)

*What it does to the user.* A 20 s recording is a 9.7 s file whose sound stops matching its picture
after the first stall, and the engine reports `StopStatus::Stopped` (`lib.rs:1404-1412`). The one
counter that would have caught it already exists: `StopReport::drift_ms` (`lifecycle.rs:138-142`,
computed at `stats.rs:185-199`) would read **−2102 ms** for this file. Nothing asserts it, and the
soak does not record it.

*Fix.* S, args only, plus a test:

1. `-use_wallclock_as_timestamps 1` on **both** raw inputs, so a late frame/sample keeps its arrival
   time instead of being renumbered.
2. Keep `-fps_mode cfr` for live targets (a stall becomes a freeze, not a jump) and use
   `-fps_mode vfr` for files (the gap stays a gap and the timeline stays wall-clock faithful).
3. `-af aresample=async=1:min_hard_comp=0.100:first_pts=0` on the audio inputs so a dropped span is
   filled with silence instead of collapsing the track. On the mixer side, X-1's counter and padding
   make the drop visible; a drop then shows up as drift, not as a lie.
4. Gate: fail the soak when `|last_stop.drift_ms| > 100` or `|duration − window| > 2 %`.

*Invariant at risk:* the brief's quality gate "no A/V drift in a 30-minute record" (`docs/archive/PIPELINE-REBUILD-BRIEF.md:632`);
`docs/archive/wip/perf/SOAK-APP.md:119` already gates duration at ±5 % but reads the container, i.e. the audio.
`crates/ferrous-engine/tests/obs_recovery_e2e.rs:650-667` already asserts the *right* thing
("duration tracks the wall clock … frames were lost", 0.8× floor) — it is the only test that does.

### R-2 — **S2**: the "owed frames" mechanism repairs the past after the fact, and loses the present

**Fixed in Phase 1 (§8.0):** the repayment is gone; with wall-clock timestamps a stall is a gap and
FFmpeg holds the last picture, so there is nothing to repay.

*Where.* On a full queue the render loop drops the frame and increments `owed`
(`lib.rs:1149-1154`); the writer repays it only when the queue is empty
(`lib.rs:982-987`), by rewriting the *same bytes* again. `repeat_frame` uses the same lever for a GPU
device gap (`lib.rs:1167-1176`).

*What it gets right.* It keeps a mildly overloaded recording from drifting (that is why most E2 files
are 20.1–20.2 s).

*What it gets wrong.* (a) The repayment is invisible to audio: if the encoder was behind for 3 s and
then recovered, the writer dumps 180 extra frames as fast as the pipe accepts them, so the picture
runs *ahead* of the sound and the file can end past the stop. (b) At a stop, any outstanding `owed` is
dropped: `stop_report` sets `video_closed` and the writer exits when the queue drains
(`lib.rs:867-876`, `1334`), with no final catch-up. (c) Repeating bytes is not free: 1080p60 BGRA is
8.3 MB per copy, and the loop can write them back to back.

*Measured.* E2's two +6 % files (21.25 s / 21.22 s) are **not** this bug: their video is 1261 frames
(21.0 s) and their audio 21.227 s, so drift ≈ −0.2 s and the window really was 21.2 s (the host's
StopRecord arrived late — `E6` has no start timestamp, so this is (H); the discriminator is
`last_stop.drift_ms`, which the soak should record). The defect stands on the code: repayment has no
ceiling and no relation to the audio clock.

*Fix.* Mostly superseded by R-1 (with wall-clock PTS, a skipped frame is a gap, not a debt). Keep
`repeat_frame` for device gaps only, cap its burst, and delete the `owed` path once R-1 lands.
*Invariant:* brief §7.2 (bounded queues) is met, but "bounded" currently means "silently lossy".

### R-3 — **S2**: MP4 is not crash-safe, and `+faststart` fights the stop bound

*Where.* `lib.rs:459-468`: `-flush_packets 1` for every file, then `+faststart` for Mp4/Mov and
`+frag_keyframe+empty_moov+default_base_moof` for FragmentedMp4. The comment above it claims that if
the encoder dies "the file already holds every packet up to that point". The recording default is
**Mkv** (`crates/ferrous-core/src/settings.rs` `RecordSettings::default`), so a recording is exposed
only when the user picks MP4/MOV; the **replay default is MP4** (`ReplaySettings::default`), so every
default clip save pays it.

*Reality.* `-flush_packets 1` flushes *packets*; MP4's `moov` is written when the muxer is closed, and
`+faststart` then rewrites the whole file to move it to the front. Two consequences: (a) a crash or a
kill leaves an `.mp4` with no index — unplayable without a repair tool; (b) a long recording (a 20 min
40 Mbit/s file is ~6 GB) can spend more than the 15 s `STOP_GRACE` (`lib.rs:527`) on that rewrite, so
the stop kills FFmpeg (`lib.rs:1344-1355`, `1365-1368`) and *produces* the unplayable file on a normal
stop. `RecordingFormat::label` is honest about it (`crates/ferrous-core/src/settings.rs:158-163`:
only Mkv and FragmentedMp4 say "crash-safe"); the output crate's comment is not.

*Fix.* S: use `+frag_keyframe+empty_moov+default_base_moof` for plain Mp4 as well (fragmented MP4 is
a valid .mp4), or drop `+faststart` for recordings and keep it for replay clips. Either way, stop
claiming crash-safety for a non-fragmented MP4.

### R-4 — **S2**: flush and close on stop are FFmpeg's, not ours

`stop_report` waits for the child and reads `metadata(path).len()` (`lifecycle.rs:408-424`); there is
no `FlushFileBuffers`/`fsync` anywhere in the crate. On Windows the file is durable once FFmpeg's
handle is closed and the cache manager writes back, so this is acceptable for a normal stop, but a
power loss right after "Recording saved" can still lose the tail. *Fix:* S, optional — a `-flush_packets`
equivalent for the OS is a `File::sync_all` on a handle we do not own; document the exposure instead.

### R-5 — **S2**: disk full is handled well; the report can still lie about it

A full disk makes FFmpeg print `No space left on device`, the video thread's broken pipe records
`Unknown` first (`lib.rs:972-976`), and `upgrade_unknown_failure` re-classifies from FFmpeg's next
line (`stats.rs:427-442`), so the final class is `Disk` and `is_recoverable` refuses to retry
(`recovery.rs:83-123`). The `StopReport` carries the text and `StopStatus::StoppedWithError`
(`lib.rs:1404-1406`), which `OUTPUT-LIFECYCLE.md` already documents as "not retried". Two gaps:
(a) with `frames_written == 0` and an error, the status is `StoppedWithError` — correct — but a
disk-full at *open* (before the first frame) surfaces as a start `Err`, not as a recovery state;
(b) the partial file is left exactly as FFmpeg closed it, which for Mkv is playable and for MP4 is
not (R-3). *Fix:* R-3 covers (b); (a) is fine as is.

### R-6 — **S3**: path collisions are checked, then raced

`recording_path` loops on `path.exists()` (`lib.rs:117-126`) and FFmpeg is started with `-y`
(`lib.rs:359`). Two starts inside the same second (a double click, a hotkey plus the remote) both see
the same free name and the second overwrites the first; the vertical companion is derived from the
main path so it is consistent (`lib.rs:138-150`, `3342-3375`). Starts are not serialised by the
engine (`start_recording`, `lib.rs:3284-3377`). *Fix.* S: reserve the name with
`OpenOptions::new().create_new(true)`, or serialise starts on a mutex. *Invariant:* none; data loss is
possible but needs a race.

### R-7 — **S3**: per-file health is not reported where the failure is decided

`OutputStatus` exposes `frames_skipped` (`lib.rs:869`, `4134`) and `last_stop.drift_ms`, but the soak
(`tools/soak-app.ps1 -MaxRecordDurationDeviationPct 5`) reads only `format.duration`, which is the
audio's duration (R-1). The gate therefore passes a file whose video is 25 % short as long as the
audio is intact, and fails a file whose window was late. *Fix.* S: record `frames`, `frames_skipped`,
`drift_ms`, `speed` per cycle into `soak.json` and gate on drift.

---

## 4. Replay buffer

### P-1 — **S2 (H)**: a save reads segments the muxer is rewriting

**Fixed (2026-12-07):** a save now copies the selected segments into a private snapshot first
(packet-aligning the one the muxer is still appending to) and feeds FFmpeg from the snapshot — see
§8.1. The finding below is the state before that change.

*Where.* The ring is `-f segment -segment_time 2 -segment_wrap <count> -segment_format mpegts`
(`lib.rs:480-504`) writing `seg%03d.ts`. When the count is reached, the segment muxer **wraps** and
reuses `seg000.ts`, `seg001.ts`, … A save lists the directory, sorts by mtime and picks the newest N
(`lib.rs:1446-1457`), then a feeder thread `File::open`s each one and `io::copy`s it into FFmpeg
(`lib.rs:1486-1495`). Nothing coordinates the two.

*Consequence.* If the ring wraps, or the in-progress segment is cut while being read, the clip gets a
truncated segment (the comment at `lib.rs:1488-1489` accepts that: "FFmpeg resyncs on the next one"),
or, worse, a file that was already selected is rewritten *while* it is being copied, producing mixed
content from two different moments. Duration and frame count of the clip are never checked
(`save_replay` returns `Ok(())` if FFmpeg exits 0, `lib.rs:1496-1504`).

*Proof.* With `replay.seconds = 10` (count = 8 → wrap every 16 s), request a save at 15 s and again at
17 s, then compare `ffprobe -count_frames` against `duration × fps`; a mismatch is the race.
*Fix.* S/M: give segments a monotonically increasing index and delete old ones (no `-segment_wrap`),
so a name is never reused; or copy the selected files into a temp snapshot dir (cheap: the ring is at
most `seconds × bitrate`) before the concat. The first is better — it also makes
`save_replay`'s mtime sort unnecessary.

### P-2 — **S2**: two saves in the same second write the same file

**Fixed (2026-12-07):** `ferrous_output::replay_clip_paths` claims a fresh name per save (disk +
in-process), so two saves are two clips and an existing clip is never replaced — see §8.1. The
finding below is the state before that change.

`save_replay_with_completion` names the clip `Replay <seconds-since-epoch>.<ext>` with no existence
check and no counter (`lib.rs:3922-3927`), while `recording_path` does exactly that for recordings
(`lib.rs:117-126`). Two saves in the same second (double click, a hotkey repeat, the remote plus the
button) produce one file, `-y` overwrites (`lib.rs:359`), and the first completion reports "saved" for
a clip that is already gone. The vertical clip has the same problem (`lib.rs:3935-3938`). *Fix.* S: use
`recording_path`'s helper.

### P-3 — **S3**: the ring's cost is unbounded and lands on the system drive

*Size.* `count = ceil(seconds/2) + 3` (`lib.rs:3780`), i.e. 60 s → 33 segments of 2 s, at
`effective_record_encoder()` (`lib.rs:3783`) — **record** quality, not stream. Disk ≈ bitrate × 66 s,
so 8 Mbit/s ≈ 66 MB, 40 Mbit/s ≈ 330 MB, doubled when `replay.vertical_too` is on (`lib.rs:3804-3841`).
RAM cost is flat (segments are files; the only in-memory copy is the encoder's readback), so this is a
disk budget, and there is no cap, warning or free-space precheck.
*Location.* `config_dir()/replay-<pid>` (`lib.rs:3771`) — `%APPDATA%`, i.e. the system drive, not the
recordings folder the user chose.
*Leftovers.* The directory is removed on stop (`lib.rs:3883`), but a crash leaves `replay-<pid>` (and
`-r2`, `.vertical`) behind forever: nothing sweeps them at start (the only code that mentions the name
is the settings migration, `crates/ferrous-core/src/paths.rs:84`, which *skips* them). A 40 Mbit/s +
vertical ring is 660 MB per crash.
*Fix.* S/M: move the ring next to the recordings or to a temp dir with a size precheck; sweep
`replay-*` older than the current pid at start; expose `ReplayBuffer.bytes` in the UI (it already
exists, `lifecycle.rs:181-194`).

### P-4 — **S3**: the clip is not the window the user asked for

The save takes `ceil(seconds/2) + 1` segments (`lib.rs:1456`) and copies them (`-c copy`,
`lib.rs:1471`), so a 60 s request yields 60–62 s *and* starts at the keyframe before the request, up to
a segment early. With `segment_secs = 2` (`lib.rs:1788`) that is up to 2 s of pre-roll, and the
`-bsf:a aac_adtstoasc -movflags +faststart` re-mux (`lib.rs:1472-1477`) adds the MP4 rewrite cost of
R-3 to every clip saved as MP4, which is the replay default (`ReplaySettings::default`). *Fix.* S: trim
with `-ss` on the concatenated stream (still almost free for a stream copy on MPEG-TS), or accept and
document the 2 s pre-roll in the UI.

### P-5 — **S3**: the save blocks nothing in the engine, but it is a second writer

`save_replay` is spawned on its own thread (two, with the vertical twin: `lib.rs:1536-1588`), and it
runs an FFmpeg *process* over the ring files, so it never blocks an output or the render thread. It
does read every selected segment and write a new file on the same volume, concurrently with the ring
writer and any recording. With `-c copy` the CPU cost is small (a few hundred fps of muxing) and the
I/O is ~2× the clip size. *Unmeasured:* the wall time of a save. *Proof:* the engine emits
"Replay saved" (`lib.rs:1578-1581`); time it from the request. *Fix:* none needed; add the number to
the doc.

### P-6 — **S2**: what happens when the ring wraps *during* a save

Covered by P-1 (the clip may mix generations). The additional behaviour: a save that fails only
because a file vanished returns an error and the UI says so (`lib.rs:1583-1585`), so it is at least
not silent. A save requested while the buffer is *restarting* is queued and runs on the new ring after
`1.5 × segment = 3 s` (`lib.rs:1420-1422`), giving up at 25 s (`lib.rs:1440`); the history from before
the restart is gone, and the queued-save event says "your Save is queued" rather than "your history is
gone" (`lib.rs:3963-3965`). *Fix.* S: wording.

### P-7 — **S2/S3**: the vertical companion

`replay.vertical_too` starts a second ring at the vertical canvas size with the same encoder settings
(`lib.rs:3804-3841`), and a save writes both clips (`lib.rs:1547-1572`). It is a full second
Output: another FFmpeg process, another 1080×1920 conversion, another
`seconds × bitrate` of disk, and — because the size differs — a different encoder session (C-1). The
main clip's completion waits for both (`Finaliser::new(result, 1 + vdir.is_some())`,
`lib.rs:1546`), so a slow vertical save delays the toast for the main clip.

---

## 5. Shared costs, and the "record the stream" opportunity

### C-1 — **S3**: stream and record never share an encoder, by construction

*Where.* `zero_copy_config` builds one `Config` and applies the target profile
(`lib.rs:1903-1907`) → `with_profile` (`crates/ferrous-nvenc/src/lib.rs:331-337`): `Record` turns on
look-ahead, multipass and B-frame refs, `Live` turns them off, `Replay` uses the live knobs with a
shorter GOP. The sharing hash covers exactly those knobs
(`crates/ferrous-nvenc/src/share.rs:76-115`), and `attach` refuses a different hash *or* a different
keyframe cadence (`share.rs:569-589`). So:

| Pair | Same session? |
|---|---|
| stream + replay (same bitrate/size/preset, GOP 2 s both) | **yes** — same hash, same cadence |
| stream + record, even with `record.same_as_stream = true` | **no** — `Record` vs `Live` profile |
| record + replay | **no** (profile, and usually GOP) |
| any vertical output vs its program twin | **no** (input/output size in the hash) |

That is **3 sessions** for "stream + record + replay" with the default settings (record is CRF/40 Mbit/s,
stream is CBR/6 Mbit/s, replay follows the record encoder), or 2 when the record encoder matches the
stream (`record.same_as_stream`, or the same bitrate/rate control by hand). Add the vertical twins and
it is 4–6, before destinations. On a driver limited to 3, one of them silently becomes x264 (S-5).
*Measured:* the soak ran `sessions 0` because it was on x264 (E5), so this specific cost is
**unmeasured**; the code path is unambiguous.

*Fix.* S: add an explicit **"record from the stream's encoder"** mode (see C-5) rather than weakening
`Live`/`Record`; and count sessions in the perf line (`sessions` already exists in the pipe counters).

### C-2 — **S2/S3**: two outputs at the same size do two identical CPU conversions

In the FFmpeg path each output owns a `Converter` and converts on its own thread
(`lib.rs:820-823`, `860-963`): a 1080p60 stream and a 1080p60 record convert the same BGRA twice
(~2 × 3.1 MB NV12 output, 8.3 MB input read), and a third time for replay. There is no conversion
group; only the *GPU* NV12 pass is shared, and only when one consumer wants exactly the pass's size
(`needs_bgra_at`, `lib.rs:1285-1287`). Worse, two scaled consumers with **different** sizes make
`plan_nv12` return `Off` (`lib.rs:633-660`) → both fall back to BGRA + CPU conversion, i.e. the fused
pass is used by neither. *Measured indirectly:* E5 `readbacks 2.00/frame`, `canvas copies ~1.0`,
`work avg 41-73 ms` while two x264 recordings run — the render loop fell to 13.5 fps.

*Fix.* M: a per-frame conversion cache keyed by (source id, size, layout) shared by outputs, or fold
the conversion into a single "group" the way the NVENC sessions are grouped. *Invariant:* brief §7.3/§7.4
don't forbid it, but "one program composition feeds all outputs" (brief §7.9) suggests one conversion should
feed all outputs too.

### C-3 — **S3**: the render thread pays the read-back, per consumer size

The push path itself is correct: `push_frame` is `try_send` with a drop counter
(`lib.rs:1144-1157`) and the outputs mutex is held only for the pushes (`lib.rs:6060-6115`). What is
not free is that a BGRA-needing output forces `compositor.set_bgra(true)` (`lib.rs:5208-5215`), i.e. a
full-canvas read-back + fence wait in the render loop, once per frame, and the fused NV12 pass only
helps if the sizes line up. With two FFmpeg outputs the read-back is the measured cost (E5). This is
not "the render thread blocks on an output", but it is the render thread paying for outputs, and it is
the reason the recording is short in E1.

*Fix.* Covered by C-1/C-2 and by the NV12 sizing work (P1-1 follow-up). *Invariant:* brief §7.1 is intact;
brief §7.4 ("read back only what this frame needs") is violated whenever one output could have taken NV12.

### C-4 — **S3**: per-frame allocation in the hot path

`program_outputs()` builds a fresh `Vec` of `&Output` twice per frame (`lib.rs:5158`, `5309`), and
`supervise` allocates `Vec<Restart>`/`Vec<Retired>` every 500 ms (harmless). The brief's §6 gate says
"no new per-frame allocation in the render/encode hot path". *Fix.* S: an `ArrayVec`/stack slice or a
cached smallvec rebuilt only when the output set changes (it already has a change signal: the outputs
lock).

### C-5 — **S2/S3**: "record the stream" — the opportunity and its price

If the stream is a zero-copy NVENC output, its compressed packets are already on the CPU in
`PacketSink` (`lib.rs:2107-2132`) and could be fanned out to a *file* muxer with `-c:v copy`, exactly
as the replay ring shares the stream's session today (`share.rs:3-7`, C-1). That removes, for the
record: one encoder session, one conversion, one BGRA read-back, and the `owed` machinery. It also
makes the file bit-for-bit the stream.

The price, all of it real:
- the file is stream quality (6 Mbit/s CBR for a 1080p60 recording — acceptable for a "same as stream"
  mode, poor for the default);
- the file dies with the stream (a reconnect starts a new encoder, so the recording gets a new segment
  — the M3 machinery already models this, `lib.rs:9288-9338`);
- keyframe cadence: the file would inherit the stream's 2 s GOP; fine for Mkv, worse for editing;
- two muxers must fan out without back-pressuring the encoder — the existing `ConsumerHub` already
  does exactly that with bounded queues and a drop policy (`share.rs:39-47`, `619-644`), so the
  plumbing exists.

*Verdict:* worth an **opt-in** `record.from_stream` setting, not a default. It is the single largest
GPU/CPU saving available on the "stream + record" configuration and it is a product decision
(`docs/archive/PIPELINE-REBUILD-BRIEF.md` D5), not a bug fix.

---

## 6. Quality: what is applied vs what is shown

| Item | Stream | Record | Replay | Source |
|---|---|---|---|---|
| Rate control | settings, live knobs | settings, quality knobs | settings, live knobs | `args.rs:57-290`, `nvenc/lib.rs:331-337` |
| Preset | `-preset` (pN for NVENC, x264 names) | same | same | `args.rs:51-55` |
| GOP | `fps × keyframe_interval_secs` | same | `min(configured, segment × fps)` | `args.rs:48,292`, `nvenc/lib.rs:246-250` |
| Keyframe on scene cut | **no**: `-g` and `-keyint_min` are equal | **no** | forced every segment (`-force_key_frames expr`, `lib.rs:489-492`) | `args.rs:292` |
| B-frames | `-bf <n>` **after** `-tune zerolatency` | `-bf <n>` | profile applies `b_frames` (AV1 ignores) | `args.rs:64-85`; `nvenc/lib.rs:260-267` |
| Look-ahead / multipass | disabled (`-multipass disabled -rc-lookahead 0`) | `qres`/`fullres`, `-rc-lookahead 20 -temporal-aq 1` | disabled | `args.rs:139-157` |
| Chroma / range | fixed NV12 (HW) or yuv420p; BT.709 limited, tagged on both path | same | same | `args.rs:293-305`, `lib.rs:395-404`, `nvenc/encoder.rs:605-630` |
| Audio | AAC (Opus for WHIP), `stream.audio_bitrate_kbps` | AAC, `record.audio_bitrate_kbps` | AAC, **record's** bitrate | `lib.rs:508-513`, `457`, `485` |
| Audio rate | 48 kHz stereo f32 in, no resample | same | same | `lib.rs:411-421` |

### Q-1 — **S3**: a live x264 stream keeps B-frames

`-tune zerolatency` is pushed at `args.rs:65` explicitly to remove reordering ("x264 defaults to a
40-frame lookahead"), then the shared `-bf <b_frames>` at `args.rs:85` re-enables B-frames (default
settings carry `b_frames: 2`, `ferrous-core/src/settings.rs` `streaming_default`). Later options win
in FFmpeg, so a "latency-first" stream carries 1–2 frames of reorder delay that the comment says it
does not. *Fix.* S: for `live`, pass `-bf 0` (or `-b_strategy 0`), or push `-bf` before `-tune` and
document that the tune is not authoritative. *Proof:* `ffprobe` the FLV
(`-show_entries stream=has_b_frames,profile,level`).

### Q-2 — **S3**: no IDR on a scene cut for up to one GOP

`-keyint_min == -g` (`args.rs:292`) means a keyframe may not be placed earlier than the GOP, so the
first frame after a scene cut is a P-frame (up to 2 s of smear with the default 2 s interval). For a
live stream this also delays a viewer's ability to join after a cut. *Fix.* S: `-keyint_min` at
`fps/2` (or omit it) and keep `-g`; the replay ring's `-force_key_frames` already overrides for
segments.

### Q-3 — **S3**: "shown" and "applied" diverge in three places

1. B-frames: `EncoderEffort::Balanced` forces `bframes = 0` regardless of the setting
   (`lib.rs:1917-1924`), which the comment defends as "the setting means what its help says" — but the
   settings pane still shows the user's number.
2. `quality` is clamped to 1..=51 for NVENC and used as `-crf`/`-qp`/`-cq` for x264/AMF/QSV
   (`lib.rs:1875`, `args.rs:82-83`, `129-130`) — the same slider means different things per encoder,
   and the UI has no per-encoder wording.
3. The record profile silently turns on look-ahead and multipass (`args.rs:139-157`), which is the
   right default but is not surfaced anywhere.

*Fix.* S (UI copy), M (a `EncoderSettings::describe_effective()` the shell can render). *Invariant:*
none, but the release checklist's "settings shown vs applied" question can't be answered today.

### Q-4 — **S4**: colour is consistent, and one doc line is stale

All three paths are BT.709 limited: the FFmpeg path tags input and output (`lib.rs:395-404`,
`args.rs:293-305`), the Ferrous conversion path declares it (`lib.rs:396-404`), the NVENC path hard-codes
VUI 709 + limited (`nvenc/encoder.rs:605-630`). `zero_copy_config`'s doc claims a "no HDR" precondition
(`lib.rs:1855`) that the code does not check — harmless today (no HDR field exists in `VideoSettings`),
but it is the kind of comment that becomes a bug. No SSIM/VMAF test covers range/primaries; add one to
`docs/BENCHMARKS.md`'s matrix if a range setting ever lands.

### Q-5 — **S3 (H)**: AAC priming is uncompensated

The audio is AAC with no `-af aresample`/`-initial_padding` handling, and the encoder adds its
1024-sample priming (~21 ms) at the start. Because there is no timestamp anchor (R-1), that offset is
baked into the file and cannot be measured against anything. Once R-1 lands, a `first_pts=0` plus
`aresample=async=1` will make it visible and correctable. (H: unmeasured; the drift counter will show
it.)

### Q-6 — **S3**: GOP phase differs across outputs

Each encoder starts its own GOP at its own first frame, so the stream's 2 s IDRs and the record's 2 s
IDRs are offset by an arbitrary phase; the replay ring additionally forces keyframes on yet another
clock (`lib.rs:489-492`). It matters only for cross-output cutting and for C-5 ("record the stream"
would align them for free). No fix recommended standalone.

---

## 7. Failure and lifecycle

### L-1 — **S2**: `record_vertical` is not stopped by `Engine::drop`

`Engine::drop` takes and stops `replay_vertical`, `replay` and `record` (`lib.rs:4038-4050`) but not
`record_vertical`; that output is finalised when `Shared` is dropped, i.e. after the render thread is
joined, by `Output::drop` → `stop_report` (`lib.rs:1427-1435`). On a normal exit this works (the last
`Arc` drops before the process ends) but it is implicit: it depends on nothing else holding a lease,
and the vertical file is finalised *after* the main file's synchronous stop, seconds apart, so a crash
between them leaves an unfinalised vertical file with no record of why. *Fix.* S: stop it explicitly,
before `record`, and wait.

### L-2 — **S2**: streams are stopped asynchronously; the children are orphans if the process exits

`stop_streaming` takes the outputs and spawns one thread per output that calls `stop_report`
(`lib.rs:3989-4017`); `Engine::drop` calls it and returns (`lib.rs:4037`). The Qt shell does not stop
outputs on exit at all — it relies on `ferrous_engine_destroy` → `Drop for Engine`
(`crates/ferrous-ffi/src/engine.rs:464-491`), and `EngineBridge` only resolves the symbol
(`ui-qt/enginebridge.cpp`, destructor). FFmpeg is launched with `CREATE_NO_WINDOW` and **no job
object** (`crates/ferrous-encode/src/ffmpeg.rs:35-48`), and `std::process::Child` does not kill on
drop. So a stream live at exit leaves `ffmpeg.exe` publishing until it fails, and the service keeps a
zombie session. *Fix.* S: on shutdown, create a kill-on-close job object for every child, and wait for
the stream completions before returning from `ferrous_engine_destroy`. *Proof:* start a loopback
stream, close the app, then `Get-Process ffmpeg`.

### L-3 — **S2**: double stop, cancel, and stop-vs-save are correct — except one hole

Double stop is safe: `stop_lock` serialises and the cached `StopReport` short-circuits the second call
(`lib.rs:1328-1332`, `lifecycle.rs:337-341`). Cancel is safe: `StartCancel` is checked before FFmpeg is
spawned, immediately after, and after a zero-copy attach, and the partial file/segments are removed
only if this call created them (`lib.rs:746-799`, `2144-2179`). The hole: `stop_replay` cancels a
*queued* save (`lib.rs:3862-3864`) but not a *running* one — the running save's files are deleted by
`remove_dir_all` (`lib.rs:3883`) while `save_replay` is reading them, so the clip fails or is
truncated. *Fix.* S: a save holds a lease/counter the stop waits on (or the stop deletes after the
save's completion fires).

### L-4 — **S2**: a failure during a record recovery silently loses the vertical file

`record_vertical` has no recovery (`lib.rs:1389-1393` documents it), and when the main recording ends
for good the vertical companion is stopped (`lib.rs:8911-8935`). But on a *recovery* the main output
restarts as `… (recovered).mkv` (`lib.rs:9288-9338`) and the vertical output is neither stopped nor
restarted — it keeps writing the original name, so after a recovery the main file and the vertical file
cover different time ranges, and the join (`join_finished_recording`) is main-only. *Fix.* M: on a
record restart, derive the vertical path from the recovered base and restart it too; or stop it
explicitly and tell the user.

### L-5 — **S3**: the 17 s bound holds per output, not per session

`STOP_BOUND = 15 s + 2 s` (`lib.rs:527-550`), enforced inside `stop_report` (deadline, hard deadline,
kill, detach; `lib.rs:1337-1396`). A session stop starts this in parallel for every output
(`lib.rs:3989-4017`, `3871-3886`, `3406-3462`), so the shell sees ~17 s regardless of how many outputs
there are. That is right. What can exceed it: the MP4 `faststart` rewrite (R-3) fits inside the 15 s
only for files small enough; and `Engine::drop` runs the record stop synchronously on the caller's
thread (`lib.rs:4046-4050`), so app exit can block ~17 s. *Fix.* S: document the exit block in
`OUTPUT-LIFECYCLE.md`; R-3 removes the faststart cliff.

### L-6 — **S3**: the render thread can take the child mutex

`is_running()` (`lib.rs:1179-1197`) locks `child`; a stop holds the same lock while it calls
`child.kill()` (`lib.rs:1348`) and, in the killed branch, `child.lock().wait()` (`lib.rs:1365-1366`).
`wait()` after `kill()` is normally immediate, but this is precisely the shape brief §7.1 forbids: a render
thread blocked in `supervise` on a mutex an output stop holds. *Fix.* S: read a `running`/`failed`
atomic in the supervisor and let the stop thread be the only caller of `try_wait`.

### L-7 — **S3**: status reads the ring directory under the outputs lock

`Engine::status()` holds `shared.outputs` (`lib.rs:3028`) and `OutputHandle::state()` calls
`replay()` → `std::fs::read_dir` (`lifecycle.rs:386-403`, `444-458`). The render thread's `supervise`
wants the same lock every 500 ms (`lib.rs:8785`). With a 33-segment directory it is microseconds, but
it is filesystem I/O under a lock the render loop takes. *Fix.* S: cache the ring usage when the
segment muxer rolls (or read it on the ABI side, which already runs on a worker).

### L-8 — **S4**: recovery naming and classification are sound

New segment per restart, never appended or overwritten (`recovery.rs:35-67`), bounded 1/2/4/8 s and 5
attempts (`recovery.rs:21-33`), permanent failures (disk full, bad path, unknown encoder) refused
(`recovery.rs:78-132`), device rebuilds not counted and reconnected immediately
(`lib.rs:9124-9129`), replay restarts get a fresh ring generation so no segment is reused
(`recovery.rs:134-144`, `lib.rs:9345-9358`). Nothing to change here; it is the part of the lifecycle
that is already right.

---

## 8. Fix order

Each phase is independently shippable and has its own evidence gate. Size: S < 0.5 day, M 1–2 days,
L 3–5 days.

### 8.0 Phase 0 + Phase 1, implemented (2026-12-07) — what changed and what it measures

Files: `crates/ferrous-output/src/{lib.rs,stats.rs,lifecycle.rs}`,
`crates/ferrous-audio/src/lib.rs`, `tools/soak-app.ps1`, plus the minimum plumbing in
`crates/ferrous-engine/src/lib.rs` (`subscribe_all` and two synthetic `StopReport`s) and
`crates/ferrous-ffi/src/outputs.rs` (one JSON field). No `app/` or `ui-qt/` source was touched.

**1. The timeline comes from time, not count.**

The FFmpeg argument list, before (file output, `libx264`, Ferrous conversion):

```text
-thread_queue_size 1024 -f rawvideo -pix_fmt yuv420p -color_range tv -colorspace bt709 \
  -color_primaries bt709 -color_trc bt709 -video_size 1280x720 -framerate 60 -i pipe:0 \
-thread_queue_size 1024 -f f32le -ar 48000 -ac 2 -i tcp://127.0.0.1:PORT?listen=1 \
-map 0:v -map 1:a -fps_mode cfr -c:v libx264 ...
```

after:

```text
-thread_queue_size 1024 -use_wallclock_as_timestamps 1 -f rawvideo -pix_fmt yuv420p \
  -color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
  -video_size 1280x720 -framerate 60 -i pipe:0 \
-thread_queue_size 1024 -f f32le -ar 48000 -ac 2 -i tcp://127.0.0.1:PORT?listen=1 \
-map 0:v -map 1:a -af aresample=async=1:min_hard_comp=0.100 -fps_mode vfr -c:v libx264 ...
```

Which frame-sync mode, and why:

| Target | `-fps_mode` | Why |
|---|---|---|
| `File` (record, vertical companion) | **`vfr`** | A hole in arrival time stays a hole in the timestamps; a player holds the last frame across it and the file's duration is the real one. CFR would duplicate to fill the hole and change nothing on screen but write more frames. |
| `Stream` | **`cfr`** (unchanged from before) | A live service wants a constant frame rate; a stall becomes a held picture rather than a timestamp jump. |
| `Replay` | **`cfr`** | The ring holds "the last N seconds of wall clock", so the segments must keep a continuous timeline. |
| `Target::*` with `start_encoded` (zero-copy NVENC) | **none** (unchanged) | FFmpeg only copies those packets, so there is nothing to resample; the sink compensates the timeline itself (below). |

Audio is **not** wall-clock timestamped, and this is the one place the audit's sketch was wrong.
Measured: with `-use_wallclock_as_timestamps 1` on the raw `f32le` input, FFmpeg cannot know that
input's start time (a raw demuxer has none), so it leaves the audio on the absolute `av_gettime`
clock (~1.79e9 s) while the video input is shifted to start at 0. The file came out with
`format.duration = 1796703941.798` s and its audio 1.79e9 s away from its video. `-copyts
-start_at_zero` did not fix it (the audio's start time is unknown at open). So the audio keeps its
own contract — *N samples of sound = 10 ms per mixer chunk* — and the **writer** keeps it honest:
when the mixer had to discard chunks for this output (X-1), the writer writes that many 10 ms chunks
of silence once it has caught up with the live edge, which is exactly where the hole belongs.
`aresample=async=1` stays as a safety net against a discontinuity.

The zero-copy path builds its own timestamps (`es_mux`, PTS = the encoder's frame counter), which
also compresses a stall. The output crate now adds the frames a stall would have carried to the
shift of this and every later packet (`gap_frames`), computed from the packet-ready `Instant` the
sink already records, so a gap stays a gap there too and B-frame order is untouched. A healthy
output (packets every `1/fps`) adds nothing.

> Removed on 2027-01-01: the frame counter already skips the frames a stall missed (`frame_no += missed` in the render
> loop), so this counted a stall twice, and every late packet left the video behind the sound for good. Packets now carry the
> moment their picture was taken (`taken`), the sound starts at the first one's (`sound_offset`), and `av_drift_ms` reads
> the times in the file. `picture_and_sound_of_one_moment_stay_together_to_the_end` measures it in a finished file.

`av_drift_ms` had to change with it: it used `frames_written / fps` for raw video, which cannot see
a gap and would report the *fixed* file as drifting. It now uses the wall-clock span between the
first and last frame written (a new `video_span_us` counter) minus `audio_frames / 48000`, which is
what the muxer actually has.

The `owed` repayment mechanism (R-2) is gone: with wall-clock timestamps, re-writing the same bytes
back to back only stamps duplicate instants that `vfr`/`cfr` then drop. `repeat_frame` still pushes
the held picture once (FFmpeg holds it across the gap by itself).

**2. The mixer's silent drops are counted.**

- `ferrous-audio`: a subscriber now owns an `Arc<AtomicU64>`; `deliver()` counts a chunk it cannot
  queue (queue full) instead of dropping it silently, and `subscribe_track_counted` hands the
  counter to the output. The 10 s mixer warning line now also reports the per-window loss.
- `ferrous-output`: `AudioFeed { rx, dropped }` (a `Receiver` still converts with `.into()`),
  `OutputStats::audio_chunks_dropped`, `StopReport::audio_chunks_dropped` and
  `OutputState::audio_chunks_dropped`. The FFI's `last_stop` JSON carries it as `audio_drops`.
- Every finished output now logs one line, which is what the soak reads:

```text
output stop: file D:/.../2026-12-07 23-44-04.mkv status=stopped bytes=238553 frames=1234 \
  skipped=5 elapsed=20.79s drift=-102.2ms audio_drops=0
```

**3. The soak gates on the real thing.** `tools/soak-app.ps1` now:

- probes the **last video packet timestamp** per file (`recording video span`), because the
  container duration is the audio's;
- parses the engine's `output stop:` line and gates `recording drift` (`-MaxRecordDriftMs`, default
  150) and `recording audio drops` (must be 0) over this run's recordings only;
- records `videoSpanSec`, `audioSpanSec`, `videoDeltaPct`, `driftMs`, `audioDrops` per file in
  `soak.json`/`soak.md`, and says which gates are UNMEASURED (old build, no ffprobe) rather than
  inventing a pass.

**4. Tests.**

- `ferrous-output`, `timestamps_are_wall_clock_and_fps_mode_follows_the_target`: the exact argument
  lists for file / live / replay / vertical / zero-copy (input option placement, vfr vs cfr, the
  audio filter, no override on the copy path).
- `ferrous-output`, `a_gap_in_compressed_packets_moves_the_timeline`: `gap_frames` arithmetic
  (none on time, none on a burst, 29 frames for 500 ms at 60 fps, 119 for 2 s, and at 30 fps).
- `ferrous-output`, `a_dropped_second_is_a_gap_not_a_shorter_recording` (real FFmpeg, skipped when
  absent): 4 s of wall clock at 30 fps, one second of video frames dropped mid-run → the file is
  ≥ 3.6 s, the video's last packet ≥ 3.8 s (before the fix: 3.0 s), drift within 150 ms, and a
  mixer drop count of 3 reaches the stop report.
- `ferrous-audio`, `a_full_subscriber_queue_is_counted_and_the_subscription_kept` and
  `a_closed_subscriber_is_not_counted_as_a_drop`.

**5. Measured.** Same shell as the b2-12m run (`ferrous_qt.exe`, 15,519,912 B, sha256 prefix
`83C7A9A092AB2904`), same seed, with only `ferrous_ffi.dll` replaced by the build above.

Quiet 3-minute run (`-Minutes 3 -CycleSeconds 60 -RecordSeconds 20 -RecordEveryCycles 1`), two
record cycles, four files:

| File | Container s | Video s | Audio s | Engine drift ms | Audio drops |
|---|---|---|---|---|---|
| `00-02-26.mkv` | 20.68 | 20.58 | 20.65 | −94.3 | 0 |
| `00-02-26-vertical.mkv` | 20.64 | 20.58 | 20.61 | −45.7 | 0 |
| `00-03-26.mkv` | 20.62 | 20.57 | 20.59 | −51.0 | 0 |
| `00-03-26-vertical.mkv` | 20.62 | 20.58 | 20.59 | −45.8 | 0 |

Worst deltas: container 3.41 %, video span 2.91 %, drift 94.3 ms, drops 0 — all four recording gates
PASS (the run's only FAIL is the harness's pre-existing `setup` gate, which also fails on the b2
runs).

For comparison, the same harness on the old engine: `b2-30m` (`E1`) recorded a *good* file with
video ending at 19.32 s against audio 20.80 s (1.5 s apart) and the bad one at 9.71 s with video
7.58 s; `b2-12m` (`E2`) files were 0.2 s apart but two of them 6 % long.

What the numbers mean:

- Container, video and audio now agree within ~0.1 s on every file (drift −46 to −94 ms), against up
  to 1.5 s of video lag on the old build.
- The ~3.3 % over 20 s is the *window*, not the engine: the engine's own `elapsed` is 20.70–20.83 s
  because the harness's StopRecord reaches the output ~0.7 s after its 20 s timer (the same effect
  that produced the old b2-12m +6 % "failures"). The file tracks the engine's elapsed, which is the
  honest relationship.
- The residual negative drift is the stop sequence: the picture writer exits up to one 50 ms poll
  before the audio writer sees the stop, so the sound is a chunk or two longer than the picture. It
  is bounded and it is why the gate is 150 ms rather than 16.
- The render loop stayed at 59.8–60.2 fps in the pilot run, so neither run reproduced E1's collapse
  to 13.5 fps; the gap mechanism is proved deterministically by the unit test's deliberate 1 s drop
  (4.0 s file instead of 3.0 s). The loaded 30-minute soak is still the end-to-end reproduction.

**6. The gates found a real defect on the loaded run.** A second 6-minute run overlapped a
`cargo test` of the FFI crate. Two files came out 21.60 s / 21.28 s (8.0 % / 6.4 %: the host's
StopRecord was late again under load), drift reached +279 / +320 ms on two others (the audio started
~0.3 s after the picture and lost that span), and the last vertical file reported **78 dropped
chunks** (0.78 s) with a −263 ms drift. That is exactly the class of thing the old gate could not
see: the container still looked fine (20.35 s) while the sound was short. The stop path now drains
the queued audio and fills the gaps before closing, and the writer prepends silence when it can tell
the picture started first; the 0.3 s case is what the 150 ms gate is for. A quiet re-run after that
change is the table above.

Command for the longer soak (the evidence run):

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
pwsh -File tools/soak-app.ps1 -Exe D:\soak\phase1-app\ferrous_qt.exe -Minutes 30 -CycleSeconds 60 `
  -RecordSeconds 20 -RecordEveryCycles 5 -Keep -OutDir D:\soak\phase1-30m
```

(`D:\soak\phase1-app` is the b2-12m shell folder with the new `ferrous_ffi.dll` beside it; copying
`target\release\ferrous_ffi.dll` over a pinned shell's copy is the same thing.)

### 8.1 Second pass (2026-12-08): stream stall watchdog + safe replay saves

**A. The stream stall becomes a state change.**

Before: the video writer called `stdin.write_all` with no bound. When FFmpeg blocked writing a dead
socket, the pipe stopped draining and the writer blocked forever; `is_running()` only looks at the
process, so the output stayed `running`, the UI kept saying "live", and the only exits were the OS's
TCP retransmit timeout (minutes) or a manual Stop (which killed FFmpeg after the 15 s grace).

After, two bounds:

1. **`-rw_timeout 3000000`** (3 s, microseconds) on every live output URL. FFmpeg's own AVIO timeout
   makes a blocked write return an error, so FFmpeg exits with the network error, the pipe breaks,
   and the writer records `FailureClass::Network`.
2. **The writer's `STALL_BOUND` = 5 s watchdog** (`STALL_POLL` 250 ms). It watches
   `write_in_flight` + `last_write_us`; after 5 s with a write in flight it records `Network`, flips
   the lifecycle to `Failed` and kills the child, which unblocks `write_all`. This is the backstop
   for a muxer that is stuck *without* honouring `rw_timeout` (no I/O wait to time out).

Why both: `rw_timeout` is the lever that lets FFmpeg name the error and exit on its own; the watchdog
is the guarantee. The pipe itself cannot carry a deadline — Windows anonymous pipes have no
write timeout, and a non-blocking pipe would need overlapped I/O that the process's stdio does not
expose — so the guarantee has to live on our side.

Numbers:

| | Value |
|---|---|
| Dead socket → failure | `rw_timeout` 3 s fires first, in ≈4 s end to end (measured below); the writer watchdog is the backstop at 5.25 s (measured **5.0 s** in its test) |
| Failure → UI | the supervisor's next 500 ms tick sets `stream_retry`; the shell's `reconnecting` flag goes true, so "reconnecting" within ~5.5 s |
| Reconnect attempt | `RECONNECT_DELAY` = 5 s later, so a new session ≈ 11 s worst case (plus handshake) — versus "never" |
| Buffered at the bound | raw video: **8 frames** (`bounded::<VideoIn>(8)`) = 66 MB at 1080p BGRA / 30 MB at 720p; encoded: **16 packets** ≈ 1.6 MB at 100 KB each. Everything after is dropped by the non-blocking `push_frame` and counted in `frames_skipped`; the queue cannot grow. |
| Render thread | never blocks: `try_send`, so the test kept pushing at 50 fps for the whole 5 s |

The stop report now leads with the recorded cause ("the stream stopped accepting data for 5 s
(connection lost) (FFmpeg exited with …)") instead of replacing it with the exit status.

Test: `a_dead_muxer_surfaces_as_a_network_failure_instead_of_hanging` — a real executable that
ignores its stdin (`ping -n 60`, the closest thing to a dead socket), a live target, and assertions on
the time to failure, the class, the bounded drop count and the report text.

Measured `rw_timeout` itself (no app): a PowerShell TCP listener that **accepts and never reads**, and
`ffmpeg -re -f lavfi -i testsrc -c:v libx264 -rw_timeout 1000000 -f flv tcp://127.0.0.1:1936` failed
the muxer write after **2.6 s** with `Error submitting a packet to the muxer: Error number -138`. So
the timeout really reaches the output's socket write (RTMP rides on the same TCP), and the 3 s value
turns a dead socket into an error in ≈4 s end to end, before the writer watchdog would fire.

Unmeasured: a *real* stream through the new `rw_timeout` (the loopback `stream_probe` run is the
remaining check; the flag can only fire on a write that is already 3 s late, so a healthy stream is
untouched).

**B. Replay saves are atomic and never overwrite.**

Before: `save_replay` fed FFmpeg the ring files directly while the segment muxer appended to the
newest and `-segment_wrap` reused names; the destination was `Replay <seconds>.<ext>` with `-y` and no
existence check, so two saves in one second replaced each other.

After:

- `replay_segments()` picks the newest `want` by **mtime** (under `-segment_wrap` the file name says
  nothing about age).
- `SegmentSnapshot` copies them into `%TEMP%\ferrous-replay-save-<pid>-<ms>-<n>` and **truncates
  every copy to a whole number of 188-byte MPEG-TS packets**. The live segment's half-written packet
  is dropped, so the demuxer never sees a torn packet, and FFmpeg reads only the snapshot: the ring
  may wrap, reuse or delete names meanwhile. The ring keeps a ≥ 2-segment (≥ 4 s) margin between the
  selection and the write head (`count = ceil(s/2)+3`, `want = ceil(s/2)+1`), so a name is not reused
  while it is copied; the snapshot is the second line of defence.
- `replay_clip_paths(folder, format)` names the clip `Replay <unix>.<ext>`, then ` (2)`, ` (3)` …, and
  claims it against the disk **and** an in-process set, so two saves in the same second are two files
  and an existing clip is never replaced. No 0-byte reservation file is left behind.
- The engine's `save_replay_with_completion` takes both paths from that helper (3 lines; the old
  `chrono_like_now` helper is gone).

Tests:

- `a_save_snapshots_closed_and_live_segments_without_reading_a_torn_tail`: a 100-byte tail is
  dropped, every copy is 188-aligned, appending to the source after the copy cannot change what the
  save reads, and a vanished segment is skipped rather than fatal.
- `two_saves_in_the_same_second_get_two_names_and_never_replace_a_clip`.
- `a_save_during_a_ring_wrap_produces_intact_clips`: a real ring (3 × 1 s, wraps every 3 s), two
  saves 4 s in and 0.7 s apart; both clips decode with video and > 1.5 s.
- Engine e2e `record_e2e::replay_buffer_saves_clip` still passes (4.084 s clip from a 4 s ring).

**C. R-3 and L-4 landed (2026-12-08).****R-3 — an MP4 recording survives its own finalise.** Measured on this box with a 10-minute
1080p60 40 Mbit/s recording (3.00 GB, generated once, then remuxed under each flag set):

| Muxer | Total (read 3 GB + write 3 GB) | Δ vs plain | Where the cost is |
|---|---|---|---|
| `+faststart` | 1.77 s | **+0.79 s** (≈0.26 s/GB) | the moov is written at close, then the whole mdat is shifted to make room |
| `+frag_keyframe+empty_moov+default_base_moof` | 1.46 s | +0.48 s | fragment headers written *during* the recording; no post-pass |
| plain (no flag) | 0.98 s | — | the moov is written at close (small), no relocation |

(`-progress` prints `progress=end` only after the trailer — measured at the same instant as the
process exit — so the relocation is inside the total, not a separately visible trailer window.)

A 3 GB file copy on this NVMe takes 0.69 s (4.36 GB/s), so the faststart relocation is throughput
bound and grows with the file: 15 s covers ≈57 GB here (≈3 h at 40 Mbit/s), but on a 500 MB/s disk
a 3 GB mdat takes ≈12 s (read+write), so a 25-minute 40 Mbit/s recording (7.5 GB) would be killed
mid-shift. What "killed" means, measured
directly (320×180 raw → MP4, `-g 30`, process killed 8 s in, the grace expiring):

| Muxer | ffprobe after the kill |
|---|---|
| `+faststart` | exit 1, `moov atom not found`, 786,480 bytes that no player can read |
| fragmented | exit 0, `duration=8.000000`, plays to the moment it stopped |

So the recording path now **fragments MP4 and MOV** (`+frag_keyframe+empty_moov+default_base_moof`)
and `+faststart` is gone from it; replay clips keep it (a clip is a separate short muxer run with no
stop grace, and an upload-ready index is worth it). `STOP_GRACE` stays 15 s: with fragmentation the
trailer is a last fragment, so the bound is a margin rather than a size threshold, and even a kill
inside it now leaves a playable file. What the user sees: an MP4/MOV recording that is stopped,
killed, or runs out of grace is playable up to the last keyframe instead of unreadable; the
trade-off is a fragmented layout (seek by fragment, no single faststart index at the front).

Test: `a_killed_fragmented_mp4_recording_is_still_playable` writes 3 s through the real argument
list, kills the muxer (what the grace expiring does), and asserts the file keeps ≥ 2 s and decodes
video. Copy follow-up (not in this pass, `ferrous-core` is out of scope): `RecordingFormat::Mp4`'s
label still says "crash-safe" only for `FragmentedMp4`.

**L-4 — a record recovery restarts the vertical companion.** `supervise` now stops and finalises the
companion whenever the main recording fails (it must never keep writing a file with no main
counterpart), and `Restart::Record` starts it again beside the recovered main segment:
`X (recovered).mkv` gets `X (recovered)-vertical.mkv`, same settings (the vertical `OutputConfig` is
kept for the session). If the companion cannot start, an explicit error says the main is continuing
without it — the pair is never silently half-dead. Test
`a_record_recovery_restarts_the_vertical_companion_too` kills the main's encoder with `taskkill`
and asserts both are live again with `(recovered)` names and both finalise with real video
(measured: main 55 frames / 2.06 s, vertical 55 frames / 2.06 s).

**L-4b — the recovered pair is joined as a pair (E12).** `join_finished_recording` used to join only
the main segments, so a recovered session ended with `X (joined).mkv` beside two vertical files. The
vertical list is now derived from the main segments (`vertical_segments`: `X.mkv` →
`X-vertical.mkv`, `X (recovered).mkv` → `X (recovered)-vertical.mkv`) and joined into
`X (joined)-vertical.mkv` by the same `join_files` path (probe, compatibility check, concat list,
`-c copy`), with its own progress and "Vertical recording joined" event. Same test asserts two
joined files; measured on a killed pair: main 106 frames / 4.01 s, vertical 140 frames / 5.14 s (the
vertical's first segment was finalised gracefully, so it carries the extra ~1 s the killed main
segment could not be probed for).

**D. Still deferred (the next pass's list).**

| Item | Why it is still open |
|---|---|
| Exit orphans `ffmpeg.exe` (L-2) | Owned by the encode lane (`Engine::drop`/stop path) — deliberately not duplicated here. |
| Replay saves are not driven by the soak | **Closed 2026-12-08:** `tools/soak-app.ps1` now drives the *shipping* classic app by default (`-Shell classic`, `target\release\ferrous.exe`), presses the replay hotkeys (`Ctrl+Alt+Shift+F11` / `F10`), saves twice inside one second, saves once more after the ring wraps, and gates the clips (`replay clips`, `replay save`). Evidence: `D:\soak\soak-classic-3c-b` — 6/6 clips (main + vertical per save), all 8.02–8.03 s, two of them named `Replay <epoch>.mp4` / `Replay <epoch> (2).mp4` from the same second. |
| Save snapshot I/O | A save now copies up to `seconds × bitrate` into `%TEMP%` before muxing (a second write of the clip, on the system drive by default). Fine at 30 s; worth measuring at 5 min. |
| `rw_timeout` against a real service | Untested beyond the args: a loopback `stream_probe` with the flag, then a real key, is the remaining end-to-end check. |

**Commands to accept these two (no app launch):**

```powershell
# R-3: the killed-MP4 proof, and the whole output crate
cargo test -p ferrous-output --lib a_killed_fragmented_mp4 -- --nocapture
cargo test -p ferrous-output

# L-4: one kill of the main encoder, then both outputs must be live again
cargo test -p ferrous-engine --test output_recovery_e2e a_record_recovery_restarts_the_vertical -- --nocapture
cargo test -p ferrous-engine --test output_recovery_e2e

# the device-loss suite the recovery path shares its restart code with (GPU; ~2 min)
cargo test -p ferrous-engine --test device_loss_output_e2e

cargo test -p ferrous-engine --lib
cargo clippy -p ferrous-output -p ferrous-engine --all-targets -- -D warnings
cargo fmt --all -- --check
```

Last run on this box (2026-12-08): output crate 70/70; `output_recovery_e2e` 8/8 (20.6 s);
`device_loss_output_e2e` 5/5 (107.5 s); engine lib 118/118.

**Commands for the replay case** (the soak cannot drive replay; see the table above):

```powershell
cargo test -p ferrous-output --lib replay
cargo test -p ferrous-output --lib a_save_during_a_ring_wrap -- --nocapture
cargo test -p ferrous-engine --test record_e2e replay_buffer_saves_clip -- --nocapture
# manual app check (replay buffer on, press Save twice within one second while it wraps):
pwsh -File tools/soak-app.ps1 -Exe D:\soak\phase1-app\ferrous_qt.exe -Minutes 4 -CycleSeconds 30 `
  -RecordSeconds 20 -RecordEveryCycles 1 -Keep -OutDir D:\soak\replay-manual
```

### 8.2 Session limit and full volumes (2026-12-08)

**A. The session limit is its own class, not a device loss.** The driver reports a full NVENC
session table as out-of-memory (`OpenEncodeSessionEx failed: out of memory (10)`), so
`classify_failure`'s `out of memory` device marker swallowed it, `last_stop.error` carried FFmpeg's
raw text, and `is_recoverable` sent it back into the retry loop. `FailureClass::SessionLimit` now
exists, `classify_failure` asks `ferrous_nvenc::is_session_limit_message` **before** the device arm
(one shared matcher, no duplicated strings), and `is_recoverable` refuses it. The stop message gains
`ferrous_nvenc::SESSION_LIMIT_HINT` ("close another recording or stream…") through
`describe_failure`.

| Message | Class | Retried |
|---|---|---|
| `OpenEncodeSessionEx failed: out of memory (10)` | **session-limit** | **no** |
| `NVENC session limit reached…` / `out of sessions` / `too many concurrent` | **session-limit** | **no** |
| `DXGI_ERROR_DEVICE_REMOVED`, `device lost`, `NVENC: DEVICE_NOT_EXIST` | device | yes |
| generic `out of memory` | device (unchanged) | yes |
| `No space left on device`, `not enough space`, `Permission denied` | disk | no |
| `Connection reset by peer`, `timed out` | network | yes |

**B. A full volume now stops early enough to finalise.** Measured on a 64 MB NTFS VHD (F:), a
320×180 lossless x264 recording:

| | Before the guard | After the guard |
|---|---|---|
| Where it stopped | 53.5 MB written, **81.9 kB free** | 40.0 MB written, **14.9 MB free** (floor 16 MB) |
| Trailer | FFmpeg's `Error closing file: No space left on device`; **`format.duration = 0`** (data there, no index) | written; the file probes at **12.03 s** |
| Message | raw FFmpeg text | `not enough space on the recording volume (14.9 MB free): … — F:\…\full.mkv (13.6 MB free)` |
| Class / retry | disk / no (message-based) | **disk / no**, and the guard says so itself |

The guard (`LOW_SPACE_FLOOR = 16 MB`, `LOW_SPACE_POLL = 2 s` with a 100 ms wake so Stop is prompt)
watches `Target::File` outputs only: below the floor it records a `Disk` failure naming the free
space, closes the video/audio inputs, and lets FFmpeg write the trailer. The file is finalised and
playable up to the last packet, and the class plus the "not enough space" message keep the recovery
loop out of it.

**C. A replay save onto a full volume fails loudly and leaves nothing behind.** On failure the save
now removes the clip it claimed (a fresh name, never a user's file), and the error names the
destination and the free space. Measured on the same full VHD: `saving replay failed for
F:\clip.mkv: … No space left on device … 0 B free on that volume; the partial clip was removed, the
replay buffer is untouched` — no clip left, the ring byte-identical.

Tests: `a_session_limit_is_its_own_class_and_never_a_device_loss` (stats) and
`a_session_limit_is_never_retried` (recovery) plus the neighbour assertions; `describe_failure`'s
per-class table; `a_failed_replay_save_names_the_path_and_leaves_the_ring_alone`; and the opt-in
`tests/full_volume.rs` (`FERROUS_FULL_VOLUME=<dir>`), which is where the measurements above come from.

Still open: the floor is a constant, so a recording whose Cues index would exceed 16 MB (many hours
at a 1–2 s GOP) could still lose it; make the floor proportional to the file size if a long
recording ever meets it.

### 8.3 Replay GOP, the FFmpeg probe, and the save's staging copy (2026-12-08)

**A. The replay GOP is capped at the segment on both encode paths.** The in-process encoder already
did this (`ferrous_nvenc::Config::replay_defaults_for_segment` →
`min(keyframe_interval_frames, fps × segment_secs)`), but the FFmpeg-encode replay path passed the
UI's interval straight through: `-g 600 -keyint_min 600` for 10 s at 60 fps over a **5 s** segment.
`-keyint_min` at 600 is also what could forbid the keyframes `-force_key_frames` needs at the
boundaries, so a piece could start mid-GOP and a saved clip could open on a non-keyframe.

`ferrous_output::replay_keyframe_secs(configured, segment)` is now the one rule — the interval,
clamped to `[1, segment]` — and `build_args` applies it to a copy of the encoder settings only for
`Target::Replay` (the encode lane's `video_args` deliberately stays uncapped; its own test says the
cap belongs here). Measured argument lists at 60 fps:

| Target | Configured | Emitted before | Emitted now |
|---|---|---|---|
| Replay, 5 s segment | 10 s | `-g 600 -keyint_min 600` | **`-g 300 -keyint_min 300`** |
| Replay, 5 s segment | 2 s | `-g 120 -keyint_min 120` | `-g 120` (short interval kept) |
| Recording | 10 s | `-g 600` | `-g 600` (unchanged) |

Test: `a_replay_gop_is_capped_at_the_segment_and_a_recording_is_not` (the emitted args plus the
function's edges). The zero-copy path (`-c:v copy`) is untouched: its keyframes come from the NVENC
session's replay profile, which already caps.

**B. `prewarm_ffmpeg` moves the one-off probe off the first start.** `Output::start` ran
`probe_input_queue_option` inline (one `ffmpeg` process: `-thread_queue_size` is an input option on
some builds and a muxer option on others). It is now `pub fn prewarm_ffmpeg(&Path)`, single-flight
and cached by FFmpeg path (the same shape as `ferrous_encode::cached_probe`): a second call, or
eight threads calling it at once, takes one lock and spawns nothing. `start_with` still calls the
same function, so a caller that forgets is only as slow as before, never wrong.

The one line `Engine::start` needs, right after `drop(ferrous_encode::probe_async(&ffmpeg));`:

```rust
ferrous_output::prewarm_ffmpeg(&ffmpeg);
```

Measured (`tests/prewarm.rs`, its own process so the probe is cold, best of three starts):

| | Measured |
|---|---|
| Cold probe (`prewarm_ffmpeg`) | **27.1 ms** (35.5 ms on another run; the lane measured 23 ms cold / 16 ms warm) |
| First output start after it | **3.9 ms** |
| Second output start | **4.0 ms** |
| Margin (first − second) | **0 ns**, against the asserted 50 ms |

If the launch path cannot absorb the probe's ~25 ms itself, `std::thread::spawn` around that line is
safe (the single-flight makes the output's inline call wait for the same answer).

**C. A replay save stages only the head of the selection.** The save used to copy every selected
segment into `%TEMP%` and feed the copies. Why a copy at all: the ring keeps recording, and a full
ring replaces its **oldest** segment next — exactly where a chronological read starts. But only the
head is exposed to that: overwriting the segment `i` places past the head needs `i × segment_secs`
of recording, while the save consumes a segment in `segment_bytes / throughput` on the same volume
that just wrote it. So `REPLAY_STAGE_SECS = 10` stages the oldest 10 s and the rest is read from the
ring in order (`SegmentSnapshot::inputs`, `SaveInput`). Newest-segment growth is allowed; a
streamed segment that was replaced (shorter than planned, or a different length/mtime and not the
newest) fails the save loudly and removes the clip rather than splice in another minute of
recording (`still_planned`).

Measured on a **5-minute ring** — 150 × 2 s MPEG-TS segments, 770 MB, 1280×720p60 at 20 Mbit/s —
saved to one 300 s MKV on this box:

| | Whole-selection snapshot | Head-only staging + streaming |
|---|---|---|
| Copied to `%TEMP%` | **770 MB** in **203 ms** (3.8 GB/s) | **~25.7 MB** (the oldest 10 s) |
| Save wall time | **1.96 s** | **0.77 s** (2.5× faster) |
| Temp volume requirement | 770 MB free | ~26 MB free |
| Clip | 750.6 MB, plays | 750.6 MB, plays |

Decision: **(a)**, with the copy kept for the head only — the head is the one part the ring can
reach first, so it is also the only part that genuinely needs a private copy. `tools/soak-app.ps1`
needs no change: its 8 s replay save is entirely inside the 10 s head, so the soak sees the same
(staged) behaviour as before.

Tests: `a_long_replay_save_stages_only_the_head_of_the_selection`,
`a_replaced_ring_segment_is_not_mistaken_for_the_planned_one`,
`a_save_snapshots_closed_and_live_segments_without_reading_a_torn_tail` (updated), the end-to-end
`saved_replay_has_no_gaps_between_segments` (now 10 s from a 13 s ring, so its last segment is
streamed), and the opt-in `tests/replay_save_cost.rs` (`FERROUS_REPLAY_RING=<ring>`), which is where
the table comes from.

Still open: the guard turns a wrap under a save into a loud failure, so a save slower than the
recording rate loses that attempt (the user retries). The measured save is 250× faster than the
ring's write rate, so this is a watchdog, not a path anyone should meet.

### 8.4 A preset from another encoder family killed every NVENC output (2026-12-08)

**Symptom.** `device_loss_output_e2e` failed three tests: both recording-through-losses cases timed
out waiting for `Recording saved` (the whole test is 50.0 s, 40 s of it that wait) and the replay case
reached Save with "the replay buffer isn't running". The record folder was **empty**: no `.mkv`, no
`ffmpeg.exe`. So it was not a segment that failed to roll and not a stop that failed to report —
there was never an output.

**Cause (the recovery path was never reached).** `zero_copy_config` gained a gate that resolves the
preset through `ferrous_encode::preset_number` and **declines the in-process path** when it does not
parse (`preset_number("h264_nvenc", "veryfast") == None`). The harness — like a settings file
written before an encoder switch — pairs an NVENC encoder with x264's default `veryfast`. Declining
is fine on its own, but the fallback then built `-c:v h264_nvenc -preset veryfast`, which FFmpeg
rejects: `Unable to parse "preset" option value "veryfast"` → `Error opening output files: Invalid
argument`. The output died **0.42 s after start**, classified `encoder` (non-recoverable), so there
was nothing to roll and no `Recording saved`; the replay ring's bounded restarts all died the same
way until Save had no buffer left. (`git diff crates/ferrous-engine/src/lib.rs` shows the gate
replacing the old `unwrap_or(5)`; `start ok: … exists=false` then the error event, measured.)

**Fix.** `resolve_preset_for_encoder` runs at the top of `start_output_on`, the one funnel for every
start (record, replay, vertical, stream, extras). If the configured preset is not one the selected
encoder lists in `ferrous-encode`'s catalog, it is replaced by that encoder's catalog default **for
both paths** — logged and reported as an engine event, never silently. A preset the encoder *does*
list is passed through untouched, so `preset_number`'s "never substitute one the user chose" rule
stands; a preset from another family cannot apply to this encoder at all, so its only possible
meaning is that encoder's default.

| Encoder | Configured | Starts with |
|---|---|---|
| `h264_nvenc` / `hevc_nvenc` | `veryfast`, `medium` | `p5` (catalog default) |
| `libx264` / `libx265` | `p5` | `veryfast` / `fast` |
| `h264_amf` | `veryfast` | `quality` |
| `h264_d3d12va` (no preset list) | `veryfast` | cleared (no `-preset`) |
| any | its own name, `p7`, or empty | unchanged |

**Verified.** The three reported tests pass; the suite is 5/5 (106 s), `output_recovery_e2e` 8/8,
engine lib 129/129 (including `a_preset_from_another_encoder_family_becomes_this_encoders_default`),
output crate 78/78, clippy and fmt clean. Measured in the suite: one restart per forced loss, worst
picture gap 612 ms over ten losses, replay clip 3.97 s queued during the restart.

**Not changed, and why:** `supervise`'s companion stop/restart and the replay restart were
suspected, but they were never reached (no output existed to fail). They stay covered by
`a_record_recovery_restarts_the_vertical_companion_too`,
`replay_restarts_from_a_clean_ring_after_a_failure` and the ten-loss run.

**Still open (outside these files):** `ferrous-core` / the shell should rewrite `preset` when the
encoder changes so a stale pair is never written; until then this correction is the safety net.

### Phase 0 — make the failure measurable (no product change) — **S**, half a day

**Status: DONE (2026-12-07) together with Phase 1; see §8.0 for the measurement.**

1. Soak JSON: add per recording `frames_written`, `frames_skipped`, `last_stop.drift_ms`,
   `last_stop.status`, `bytes_output`, `speed` (`tools/soak-app.ps1`, the fields already exist in the
   ABI — `docs/archive/wip/ui-parity/OUTPUT-LIFECYCLE.md` §1). Gate: `|drift| ≤ 100 ms`.
2. Add the audio-drop counter (`OutputStats`) and the muxer-stall duration to the perf line, so the
   next soak proves or kills R-1's mechanism and S-2's silence.
3. Record a baseline with the current build (one run is enough):

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
pwsh -File tools/soak-app.ps1 -Exe ui-qt\build\ferrous_qt.exe -Minutes 15 -CycleSeconds 60 `
  -RecordSeconds 20 -RecordEveryCycles 1 -StreamPreset loopback -Keep
```

### Phase 1 — stop the silent loss (R-1, R-2, X-1, R-7) — **S/M**, 1–2 days

**Status: DONE (2026-12-07); measured in §8.0.**

Edit `OutputConfig`/`build_args_for` only:
- `-use_wallclock_as_timestamps 1` on the video and every audio input (`lib.rs:390-421`);
- `-fps_mode cfr` for `Target::Stream`/`Replay`, `vfr` for `Target::File` (`lib.rs:449-453`);
- `-af aresample=async=1:min_hard_comp=0.100:first_pts=0` on audio inputs;
- count audio drops in `ferrous-audio`'s mix loop (the silent `Full(_) => true` at
  `crates/ferrous-audio/src/lib.rs:1061-1066`) and expose them;
- delete the `owed` repayment for file outputs once the timestamps hold (`lib.rs:982-987`).

Gate — this is the acceptance test for the whole audit:

```powershell
cargo test -p ferrous-output
cargo test -p ferrous-engine --test record_e2e
cargo test -p ferrous-engine --test obs_recovery_e2e
# then the same soak as Phase 0; every file must be within 2 % and |drift| <= 100 ms
```

### Phase 2 — stream resilience (S-2, S-3, S-5) — **S/M**, 1–2 days

- stdin/muxer watchdog for live outputs (fail with `Network`, let M3 reconnect);
- backoff 1/2/4/8/15/30 with ±20 % jitter, streak reset after 30 s live;
- an `EngineEvent::Warning` + per-output `path: gpu|cpu` when the GPU encoder falls back.

Gate:

```powershell
# terminal 1: ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
cargo run --release -p ferrous-engine --example stream_probe -- `
  --url rtmp://127.0.0.1:1935/live/test --seconds 45 --encoder h264_nvenc --out-json stream-drop.json
# at t=10 s kill the listener: Stop-Process -Name ffmpeg  (then restart it so the reconnect has a receiver)
# PASS: reconnects >= 1, the gap between the listener's two sessions < 8 s, the engine logs one
#       "Stream disconnected" and one "Stream reconnected", no more than one attempt per 5 s
```

### Phase 3 — replay correctness (P-1, P-2, P-3, L-3) — **S/M**, 1 day

- no `-segment_wrap`: monotonic segment index, delete older files (also removes the mtime sort);
- name clips with `recording_path` (collision-safe);
- a save lease that `stop_replay` honours;
- move the ring out of `%APPDATA%` or precheck free space; sweep stale `replay-*` at start.

Gate:

```powershell
# replay.seconds = 10 => 8 segments => wrap every 16 s
# start replay, wait 15 s, Save; wait 2 s, Save again (same second is the P-2 case)
ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames `
  -show_entries format=duration -of default=nw=1 "Replay <stamp>.<ext>"
# PASS: two distinct files, frames ≈ duration x fps, no segment-boundary hitch
```

### Phase 4 — lifecycle and exit (L-1, L-2, L-4, L-5, L-6, L-7) — **S/M**, 1–2 days

- kill-on-close job object for every FFmpeg child; wait for stream completions in
  `ferrous_engine_destroy`;
- stop `record_vertical` explicitly, before `record`;
- restart the vertical companion on a record recovery (or stop it and say so);
- the supervisor reads an atomic instead of locking the child mutex;
- status caches the ring usage.

Gate:

```powershell
pwsh -File tools/soak-app.ps1 -Minutes 2 -CycleSeconds 30 -StreamPreset loopback -Keep
# close the app with the stream live, then:
Get-Process ffmpeg -ErrorAction SilentlyContinue   # must be empty
```

### Phase 5 — sharing and quality (C-1, C-2, C-5, Q-1, Q-2, Q-3) — **M/L**, 3–5 days

- opt-in `record.from_stream` (C-5) using the existing `ConsumerHub` fan-out;
- a conversion cache so equal-size outputs convert once (C-2);
- `-bf 0`/`-b_strategy 0` for live, `-keyint_min fps/2` (Q-1, Q-2);
- `describe_effective()` for the settings pane (Q-3).

Gate: `pwsh -File tools/pipeline-budget.ps1` before/after (GPU-BUDGET needs the numbers), plus a
`ffprobe` of a stream and a record for `has_b_frames`, `profile`, `color_range`, `nb_frames / duration`.

### Phase 6 — default container decision (R-3) — **S**

Either fragment plain MP4 or drop `+faststart` for recordings; one product line in the Settings help.

---

## 9. How to prove each claim (commands)

### 9.1 Per-file truth (used for R-1/R-2)

```powershell
# frames, container duration
ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames `
  -show_entries format=duration -of default=nw=1 "<file>"
# last video packet PTS (display span), last audio packet PTS
ffprobe -v error -select_streams v:0 -show_entries packet=pts_time -of csv=p=0 "<file>" | Select-Object -Last 1
ffprobe -v error -select_streams a:0 -show_entries packet=pts_time -of csv=p=0 "<file>" | Select-Object -Last 1
# the drift the engine itself computed: read last_stop.drift_ms from the ABI (outputs_json)
```

Interpretation: `container duration == max(audio, video)`. If `video span ≪ audio span`, R-1 is
present. If `video span ≈ audio span ≈ window`, the file is faithful and any ±% is the harness's
window (R-2's alternative reading).

### 9.2 Stream start/flush (E3)

```powershell
# terminal 1
ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
# terminal 2
cargo run --release -p ferrous-engine --example stream_probe -- `
  --url rtmp://127.0.0.1:1935/live/test --seconds 15 --encoder h264_nvenc --out-json stream-proof.json
ffprobe -v error -show_entries format=format_name,duration `
  -show_entries stream=codec_name,codec_type,width,height,avg_frame_rate -of default=nw=1 out.flv
```

### 9.3 The zero-copy / sharing path

```powershell
# count sessions actually opened, and which outputs got one
Select-String -Path "$env:LOCALAPPDATA\Ferrous\logs\ferrous-studio.log" -Pattern "zero copy|profile|gop"
# then, with stream+record+replay on:
#   count the "encoding on the GPU inside Ferrous Studio (zero copy)" lines: 3 with the default
#   record/stream split (record, stream, replay), 2 when the record encoder matches the stream.
#   A "GPU encoder not used" warn = S-5.
```

### 9.4 Regression suite (unchanged, from CLAUDE.md)

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
pwsh -File tools/pipeline-budget.ps1
```

---

## 10. Open questions (to settle with measurement, not opinion)

1. **R-1's audio mechanism.** Settled in §8.0: a wall-clock-stamped raw audio input cannot be
   aligned with the video (FFmpeg leaves it on an absolute clock), so the audio timeline is kept by
   the writer (silence for lost chunks) and the counter is what proves the loss. The 6-minute run
   reported 0 drops; the loaded 30-minute run is what should exercise it.
2. **R-2's +6 % files.** Settled for the measured run: the engine's own `elapsed` is 20.70–20.83 s
   for the harness's 20 s request, so the window is the host's timer plus the remote round trip, and
   the file tracks the window within ~1 %. The soak's ±5 % covers it; a drift failure now points at
   the engine instead.
3. **S-2's silent-drop window.** Settled by construction (§8.1): `-rw_timeout` 3 s, writer watchdog
   5 s, then `reconnecting`. The remaining check is a real service/network (the probe's loopback
   listener accepts immediately, so it never tests back-pressure).
4. **P-1's real exposure.** The wrap interval is `segment_secs × count` (66 s at 60 s of history); a
   save takes ~2–5 s, so the odds of a wrap during a save are low but not zero, and a 10 s ring
   (16 s wrap) makes it routine. Needs the deliberate test in Phase 3.
5. **Session count on this GPU.** The driver limit is 8 on current consumer drivers, 3 on some
   older/locked ones. `start_zero_copy`'s fallback makes it invisible; count the log lines.
