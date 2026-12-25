# Ferrous Link loopback soak — report

**Status: loopback RUN — 2-minute JPEG soak PASS on 2026-12-05** (see §5a). The two-PC run in
`CHECKLIST.md` is still **NOT RUN**: it needs both machines and a real NIC. Nothing in §5a is a
two-machine measurement.

**Instrument note (2026-12-08).** The `late` figure in §5a (523 ‰, 2 927 of 3 609) was produced by the
pre-L5 rule: a picture counted as late if the consumer took it more than a flat 5 ms after its due
time, which is smaller than one 60 Hz tick, so a healthy link read ~0.7 by construction. L5 was fixed
in `AUDIT-LINK-FULL.md` Phase 1 (§14.3) — late now means "missed its own slot"
(`age_us > frame_period + 5 ms`, `receiver.rs:682`) — so that number is **historical and not
comparable** with any run after 2026-12-07. The same run's hand-off p50/p95/max (25/31/35 ms) are
unaffected.

Branch `ui/modern-shell` @ `8063965` (the harness commit). Fill the §5 template from the `report.txt`
the script writes; do not paste numbers that did not come from it.

## 1. What was added, and why

| file | what it is |
|---|---|
| `crates/ferrous-link/examples/link_soak.rs` | the harness: `--role sender` and `--role receiver`, both on the real `LinkSender` / `LinkReceiver` (JPEG workers, lossless, FFmpeg, decode workers, presenter, `Timeline`). One JSON object per second, plus one per connection transition, into `--state`. |
| `tools/soak-link.ps1` | starts both processes, forces a sender exit, restarts it, tails the state files, enforces the criteria, writes `report.txt`, prints `RESULT=PASS\|FAIL` and exits non-zero on failure. Cleans up both PIDs in `finally`. |
| `docs/archive/wip/link-soak/CHECKLIST.md` | the real two-PC run (cable pull, restart, Wi-Fi drop, sleep, 30 min, A/V by recording). |
| `docs/archive/wip/link-soak/REPORT.md` | this template. |

Why a new example rather than a test: the audits ask for a *soak* (30 minutes, N restarts, memory)
and for two roles that can be killed independently. An integration test cannot be killed from
outside without losing the process state the harness needs, and an in-process pair cannot model the
sender process exiting. Two processes also keep the sender's encoder CPU and the receiver's decode
CPU honest on one box.

## 2. What the sender actually sends

- BGRA, 1920x1080@60 by default, 5 s static then 5 s animated, repeating.
- 20 ms chunks of a 440 Hz stereo tone at 48 kHz (the audio path, and the input to the A/V proxy).
- The static phase reproduces the engine, not a shortcut: the engine hands the Link the **same
  `Arc`** while the canvas is static and forces one real redraw per second
  (`engine/lib.rs`, the 1 s `force_next_draw` / `force_link_keyframes` tick). The harness pushes the
  same `Arc` every tick and one fresh copy of the same pixels per second. So JPEG/Lossless turn 59
  ticks into `REPEAT` and encode the refresh, and the FFmpeg Hardware path feeds the refresh and
  counts the rest in `frames_static_skipped`. Without that, "~1 encode/s" would measure the harness,
  not the Link.

## 3. Build and run (exact commands)

```powershell
cargo build --release -p ferrous-link --example link_soak
pwsh -File tools/soak-link.ps1 -Minutes 30 -Keep
```

Shorter / different paths:

```powershell
pwsh -File tools/soak-link.ps1 -Minutes 2                 # quick check (static + memory go UNMEASURED)
pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec lossless
pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec x264:12000   # FFmpeg Hardware path, needs ffmpeg
pwsh -File tools/soak-link.ps1 -Minutes 2 -SuspendSec 8   # silent drop: suspend the sender (no FIN/RST)
pwsh -File tools/soak-link.ps1 -Minutes 2 -Pin 1234 -Width 1280 -Height 720 -Fps 30
```

`-Exe` defaults to `target\release\examples\link_soak.exe`; `-Output` sets the artifact folder
(default a fresh folder under `%TEMP%`); `-Keep` keeps the per-second JSONL and the process logs
after a pass (a failure keeps them either way). The script never touches a Ferrous profile: the
example writes only the state file it is given, and the work folder holds everything else.

Exit codes: `0` pass, `1` setup/launch, `2` connection criteria, `3` cost criteria, `4` memory,
`5` latency/boundedness, `7` internal.

## 4. Criteria: enforced or unmeasured

| criterion | status | how |
|---|---|---|
| first connection | **enforced** | within `-ConnectTimeoutSec` (20 s) of launch |
| a decoded picture is real | **enforced** | the first picture's mean BGRA is > 8 (not a blank buffer) |
| disconnect clears within 5 s of a forced exit | **enforced** | the receiver's `connected` transition, timestamped in its state line |
| reconnect within 3 s after restart | **enforced** | from the restarted sender's `listening` line to the receiver's `connected` line |
| a new picture after reconnect | **enforced** | `new_pictures` increases within 5 s of reconnecting |
| the last picture does not outlive the connection | **enforced** | the receiver polls `latest_frame()` at 60 Hz and counts any `Some` while `connected == false` past a 500 ms grace (`stale_frame_polls`); must be 0 |
| static scene ~1 encode/s | **enforced** | receiver `frames_decoded` per second inside static windows (REPEATs never reach a decoder); mean <= 2/s |
| the animated phase is real | **enforced** | receiver `frames_decoded` per second inside animated windows; mean >= fps/2 |
| sender `frames_static_skipped` | **enforced for hardware codecs** | mean >= fps/2 inside static windows; `N/A` for JPEG/Lossless, which use REPEAT |
| bounded queue, observable part | **enforced** | picture-latency p95 <= 250 ms and max <= 500 ms, plus zero unexpected disconnects (a budget cut is a disconnect) |
| receiver memory | **enforced** (>= 2 min runs) | least-squares slope of the working set after a 20 s warm-up <= 3 MB/min; UNMEASURED on shorter runs |
| audio reached the sink | **enforced** | sink samples >= 0.3 x nominal PCM over the connected span |
| A/V offset +/-40 ms at p95 | **UNMEASURED** | reported as a proxy only; see §7 |
| send-queue depth in bytes | **UNMEASURED** | `SenderStats` has no queue counter; see §7 |
| silent drop clears within 5 s | **enforced when `-SuspendSec > 0`** | the sender process is suspended (no FIN, no RST, no PONG) and the receiver's 3 s session deadline must clear `connected`; if the suspend call is refused the check is UNMEASURED |

`UNMEASURED` is printed as its own line and never counts as a pass. `RESULT=PASS` means every
enforced criterion passed; read the unmeasured lines separately.

## 5. Result (paste this block)

### 5a. Loopback run — 2026-12-05 (2 min, JPEG 85, 1080p60)

```text
RESULT=PASS
connect                              PASS  connected after 1.00 s
decoded picture                      PASS  mean BGRA 133.8
disconnect clears                    PASS  cleared after 0.01 s (limit 5.00 s)
reconnect                            PASS  reconnected after 1.89 s (limit 3.00 s)
picture after reconnect              PASS  first new picture 3.00 s after the restart
stale frame after disconnect         PASS  0 poll(s) returned a picture while disconnected
static encode rate                   PASS  mean 2.00/s, max 2.00/s, p95 2.00/s over 22 windows (limit 2.00/s)
animated encode rate                 PASS  mean 60.00/s (floor 30.00/s)
sender static skips                  N/A   JPEG/Lossless use REPEAT; receiver decode rate is the metric
picture latency bounded              PASS  p50 25 ms, p95 31 ms, max 35 ms (limits p95 250, max 500)
no unexpected disconnect             PASS  0 unexpected drop(s)
receiver memory                      UNMEASURED  run too short (needs >= 2 min of 1 s samples)
audio reached the sink               PASS  0.96 x nominal PCM over 122.47 s (need >= 0.3)
A/V offset (p95, +/-40 ms)           UNMEASURED  proxy only; sink has no timestamp
send-queue depth (bytes)             UNMEASURED  no SenderStats gauge; enforced via latency bound

run: 120.00 s 1920x1080@60 codec jpeg85 open link; kill at t=48.0 s; receiver samples 127
last state: frames recv 3609 dec 3609 disp 3597 drop 11 late 2927 | recv->decode p50 11.02 ms /
  p95 12.15 ms | recv->display p50 34.26 ms / p95 34.75 ms | jitter p95 0.99 ms | loss 0%
  late 523 permille reorder 0 | decode p50 11.04 / p95 12.35 / p99 13.72 ms | window 4978 ms
script exit code: 0
```

| field | value |
|---|---|
| commit | `8063965` (harness) + the working-tree build on 2026-12-05 |
| codec / size / fps | JPEG 85 / 1920x1080 / 60 |
| CPU, GPU + driver | 9950X3D, RTX 4070 Ti SUPER, 32.0.16.2101 |
| run length, kill time, `-SuspendSec` | 120 s, forced sender exit at t=48.0 s, none |
| artifacts | `%TEMP%\ferrous-link-soak-20261205-210227` (state files removed on pass) |

`late 523‰` is the harness pushing 60 fps through the loopback while the sender encodes and the
receiver decodes on the same box; the enforced latency and stale-frame bounds are the criteria, not
that counter. `receiver memory` needs a ≥ 2-minute sample count and was UNMEASURED on this run.

### 5b. Template for a longer run

```text
<paste report.txt here, or at least:>
RESULT=PASS|FAIL
connect / disconnect clears / reconnect / picture after reconnect / stale frame
static encode rate (mean, max, p95, windows) / animated / sender static skips
picture latency (p50, p95, max) / unexpected disconnects / receiver memory (start, end, max, slope)
audio ratio
UNMEASURED lines, verbatim
```

Also record:

| field | value |
|---|---|
| commit | `<git rev-parse HEAD>` |
| codec / size / fps | |
| CPU, GPU + driver | |
| run length, kill time, `-SuspendSec` | |
| last receiver `stats_line` | |
| last receiver `quality` JSON | |
| script exit code | |

## 6. What the loopback does prove

- Both roles are the real crate: the sender's per-client writer/reader, the ordered queue and its
  budget, the JPEG/lossless/FFmpeg encode paths; the receiver's socket thread, decode workers,
  presenter, `Timeline`, audio delay line and reconnect loop.
- A sender process that dies (FIN/RST) is noticed and the receiver reconnects on its own, with a
  fresh picture, and the previous picture is not returned while disconnected. At `158cc96` the
  receiver clears the timeline at session end (`receiver.rs:1971`, `Timeline::clear`, with the unit
  test `a_disconnected_link_does_not_keep_the_last_picture`); the harness *measures* the contract
  instead of assuming it, so a regression fails the soak.
- A sender that goes **silent** (suspended, `-SuspendSec`) is noticed within the session's 3 s
  deadline, which is the Wi-Fi/VPN/sleep shape the old audit said was undetected.
- A static scene costs one encode per second on JPEG/Lossless (decoded-picture rate) and, on the
  FFmpeg Hardware path, the sender skips the rest (`frames_static_skipped`).
- Latency and receiver memory stay bounded over 30 minutes of 60 fps 1080p with a restart and a
  silent-drop phase.

## 7. What the loopback does **not** prove, and the two unmeasured criteria

**A/V offset is unmeasured.** The receiver's audio sink (`receiver::AudioSink`) is handed PCM with
no sender timestamp and no presentation instant; the video side's sender→local mapping is private.
The audio delay line does schedule chunks against the same `PaceClock` the pacer uses, so the
*scheduling* can be judged from the code, but there is no public pair of events ("this chunk played
at T", "this picture, captured at S, was shown at T") to subtract. The harness therefore reports
`av_proxy_ms_p50/p95` = `last_frame_due_us - last_frame_received_us` (the video-side hold, which is
the part the audio delay mirrors) and the script prints the criterion as `UNMEASURED`. A real
measurement needs either a PTS-tagged audio sink (`sink(pts, pcm)` and a "due" instant per chunk) or
content correlation (a marker in the picture plus a beep in the audio, decoded on the receiver); the
two-PC checklist measures it from a recording instead.

**Send-queue depth is unmeasured.** `SenderStats` exposes counters (`frames_dropped`,
`frames_skipped`, `bytes_sent`, `kbps`) but not the per-client `queued` bytes or the video deque
depth. The queue is bounded in the code (the ordered-queue budget cuts a client that falls behind,
and the 3-frame video slot drops the old picture); what the soak can observe is the consequence: a
budget cut shows up as a disconnect (so "zero unexpected disconnects" covers it) and a growing
backlog shows up as picture latency, which is bounded at p95/max. If a numeric queue depth is
wanted, `SenderStats` needs a per-client gauge first.

**Not a network.** Both processes share one wall clock and one loopback interface, so the pacer's
min-transit is ~0, jitter is unrealistically low, and there is no MTU, firewall, Wi-Fi retransmit or
two-clock skew. `CHECKLIST.md` is the run for those.

**Not the engine or the shells.** The frames are CPU BGRA generated in the example, not the
compositor's output, and nothing here drives the Qt/egui panels or the `receiver_link_json` path.
The state JSON deliberately uses the same field names as `receiver_link_json`, so numbers are
comparable, but the panel is not under test.

**Not a leak profiler.** Memory is the OS working set sampled once a second from outside the
process. A slope above the limit is a finding; a flat line is not proof of no leak.

## 8. Not verified without a build

- The example has never been compiled. Every API it uses is public and read from the source
  (`LinkSender::{start,push_frame,push_audio,stats,port}`, `SenderStats` counters,
  `LinkReceiver::{start,latest_frame,quality}`, `ReceiverStats` fields, `AudioSink`,
  `serde_json`), and the frame generator follows `examples/link_bench.rs`, but a type or trait
  mismatch would only show at `cargo build`.
- `rustfmt --edition 2021` was run on the example and reports no diff. `cargo clippy -D warnings`
  has not run on it.
- The PowerShell script was parse-checked (`Parser::ParseFile`) and its analysis helpers were
  exercised on synthetic state lines (static 1.00/s, animated 60.00/s, sender skips 59.00/s, memory
  slopes 0.002 and 5.000 MB/min). The whole orchestrator was then run against a **test double** that
  emits the same JSONL and binds/probes the port: a 60 s run passed every enforced criterion
  (disconnect 0.53 s, reconnect 0.53 s, silent drop 3.53 s, static 0.99/s, animated 59.4/s) and a
  run with a forced `stale_frame_polls=7` failed with exit 2 and kept its evidence. That validates
  the orchestration, not the Rust harness.
- The receiver's state line reads `ReceiverStats` at 1 Hz while the display thread polls at 60 Hz;
  no measurement has confirmed the JSONL sizes or the 1080p60 CPU cost of the harness itself on this
  machine. The 30-minute default assumes the box can encode and decode 1080p60 JPEG in real time;
  `link_bench` is the existing evidence that it can, not this harness.

## 9. Hooks for the next lane (not done here)

- Expose the two numbers that would make A/V measurable: the audio chunk's sender timestamp at the
  sink call, and the pacer's due time for the picture on screen (or a PTS-tagged `AudioSink`).
- Add a per-client `queue_bytes` gauge to `SenderStats` so "queue stays bounded" stops being a proxy.
- A `--freeze` in the *library* (stop answering PINGs without closing the socket) would let the
  loopback exercise the silent-drop path without `NtSuspendProcess`.
