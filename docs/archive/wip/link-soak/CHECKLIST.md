# Ferrous Link soak — two-PC run checklist

Status: **not run** in this lane (no hardware, no build). This is the real-network companion to
`tools/soak-link.ps1`, which only runs both roles on one machine. Nothing here is claimed as
measured; every row says what to read and what would fail.

The loopback cannot show: a real NIC or Wi-Fi link (retransmission, MTU, firewall), two independent
clocks (the pacer's min-transit is ~0 on loopback), OS scheduling on the receiving PC, or a device
that disappears without closing its socket. These are exactly the failures in
`docs/archive/wip/link-protocol/AUDIT.md` §1/§4 and `docs/archive/wip/link-reliability/AUDIT.md` §8, so this run is
the one that counts.

## 0. What to run it against

| | Sender PC | Receiver PC |
|---|---|---|
| build | the same commit as the receiver (Link protocol v4 refuses a mismatch) | same |
| content | a real capture: a game or a test pattern, 1920x1080@60 | — |
| link | JPEG q85 first (no FFmpeg needed), then Lossless, then Hardware `h264_nvenc` | — |
| network | wired gigabit if possible; repeat the Wi-Fi rows on Wi-Fi | same subnet |

Record before anything else, on both PCs:

```powershell
git rev-parse HEAD
Get-CimInstance Win32_VideoController | Select-Object Name, DriverVersion
Get-NetAdapter | Select-Object Name, LinkSpeed, MediaType
[System.Environment]::OSVersion.VersionString
```

One sender only, one receiver only (the Link sender accepts several receivers but this checklist is
about *one* pair), and no other Ferrous instance on either PC (a second copy takes UDP 47777 and can
make a name-based target fail on one of the two).

## 1. Configure (sender PC)

`Settings -> Outputs -> Ferrous Link` (or the Qt Link panel):

- name: `soak-sender`, port: `47778` (leave 0 only if you accept the auto-port shift; a receiver
  configured by bare IP always dials 47778 and will not follow it)
- codec: JPEG, quality 85, full chroma off
- size 1920x1080, fps 60, audio on, **PIN set** (the open link is plaintext and unauthenticated)

On the receiver PC add a Link source pointing at `soak-sender` or the sender's IPv4 address, same
PIN. Confirm one picture before starting the clock.

## 2. Instrumentation (do this before the 30 minutes)

Both PCs, in a PowerShell window (the release builds are GUI-subsystem apps; redirecting stderr still
captures their log lines):

```powershell
$env:FERROUS_PERF_LOG = "1"        # the receiver's 5 s stats line
$env:FERROUS_LINK_STATS = "1"      # receive-path timing (default on; 0 turns it off)
$env:FERROUS_GPU_STATS = "1"       # sender: what the GPU is doing
$env:FERROUS_CAPTURE_STATS = "1"   # sender: capture cadence
# start the app with its stderr going to a file, e.g.:
Start-Process .\ferrous_qt.exe -RedirectStandardError .\link-receiver.log
```

Keep visible on the receiver: the Link panel (connected / error / fps / kbps / rtt / latency /
jitter p95 / loss ‰ / late ‰ / decode p50-p95-p99 / window). Keep visible on the sender: its Link
card (clients / frames sent / dropped / skipped / kbps) and Task Manager -> Details with **Working
set** and **Commit size** columns for both `ferrous*.exe` processes.

The panel numbers are the ones the FFI exposes (`receiver_link_json`): `connected`, `error`, `fps`,
`kbps`, `rtt_ms`, `latency_ms`, `frames_dropped`, `frames_late`, `decode_errors` and the
`receiver_quality` window. The soak harness writes the same field names into its JSONL, so a value
seen here can be compared with a loopback run directly.

## 3. The 30-minute script

| t | do this | must happen | read / fail if |
|---|---|---|---|
| 0:00–0:05 | static content (pause the game, or a solid test pattern) | one real encode/s on JPEG/Lossless; the receiver's `frames_decoded` advances ~1/s while its `frames` stays at ~60/s (REPEATs) | sender GPU/encoder near idle between refreshes; `kbps` ≈ the single JPEG + audio (~2–3 Mbps). Fail if the encoder is busy every frame |
| 0:05–0:10 | motion | `frames_decoded` ≈ 60/s, `jitter p95` small, `loss ‰` 0 (TCP) | `late ‰` near 0, `decode p50/p95` steady |
| 0:10 | **pull the sender's Ethernet cable for 10 s**, then replug | receiver `connected=false` within **5 s** (the session's 3 s silence deadline), the program shows no Link picture (not the last frame), the panel shows an error; on replug it reconnects within a few seconds and a **new** picture appears | fail if the last frame stays on screen, if `connected` never clears, or if the picture returns without a reconnect (`error`/window does not change) |
| 0:12 | **restart the sender app** (close, reopen with the same settings) | receiver reconnects **within 3 s of the sender listening again**; program shows a new picture | fail if the receiver keeps the stale picture or needs a manual source toggle |
| 0:15 | **disable the sender's Wi-Fi adapter for 15 s** (skip on wired) | same as the cable pull; watch for a longer retransmit tail | fail if `connected` clears but the picture is still composited, or if the reconnect takes > 3 s after the link is back |
| 0:18 | **sleep the receiver for 30 s** (or the sender) | on wake, the receiver reconnects by itself; no duplicate or stale frame | fail if a manual restart is needed |
| 0:20–0:25 | static again | as 0:00–0:05 | — |
| 0:25 | change the sender canvas to 1280x720 and back (settings apply) | the Link restarts; the receiver rejoins at the new size and comes back after the second change | fail if the receiver keeps the old size or never returns |
| 0:30 | stop | clean stop, no ffmpeg.exe left on either PC | `Get-Process ffmpeg` empty |

Run the whole table once per codec you care about. Hardware is the one with `frames_static_skipped`:
on the FFmpeg path a still scene must show that counter climbing (~fps-1 per second) and `kbps`
staying near the bitrate, while the receiver holds one picture. If the in-process zero-copy encoder
is running instead, the same "one encode per second" shows up in the GPU probe as one IDR/s and an
otherwise idle Video Encode engine.

## 4. A/V sync (the number the API cannot give you)

Nothing in `ReceiverStats` or the FFI reports an A/V offset: the receiver's audio sink receives PCM
with no timestamp and no presentation instant (`receiver::AudioSink`), and the video frame clock is
private. The audio delay line does schedule chunks against the pacer's clock, but the harness cannot
observe *when a chunk played* against *which picture*. So measure it outside the app:

1. On the sender, play a clapper board or a 1 kHz beep with a visible flash (a phone app, or a
   generated WAV + a full-screen flash clip) for two minutes.
2. Record 60 s of the receiver's program output (or point a 60 fps phone camera at the speaker and
   the screen).
3. In an editor, measure the audio onset vs the video frame for 10 events; report the median and the
   p95 of |offset|.

Pass: |offset| p95 <= 40 ms. Fail: any single event > 80 ms, or a drift across the clip (the pacer
delay changing without the audio following it).

For reference, the loopback harness reports the video-side hold
(`last_frame_due_us - last_frame_received_us`) as a *proxy* only, and prints the criterion as
`UNMEASURED`; see `REPORT.md`.

## 5. Pass criteria (same numbers as the loopback, plus the panel's own)

- disconnect clears within **5 s** of the sender going away (cable, Wi-Fi, sleep, restart);
- reconnect within **3 s** of the sender listening again;
- no stale picture: the program output never shows the previous Link picture after `connected` has
  been false for more than 0.5 s;
- static scene: ~1 encode/s (receiver `frames_decoded`, or the sender's `frames_static_skipped` on the
  FFmpeg Hardware path);
- `loss_permille` = 0 over TCP; `late_permille` near 0 on a wired link (post-L5: it counts pictures
  that missed their own slot, so up to ~20 ‰ is a healthy run; before 2026-12-07 the same counter read
  ~500 on a healthy link and must not be compared across that date);
- `latency_ms` p95 bounded (the loopback uses 250 ms; a WAN-ish link will be worse — record what it
  is, do not silently widen the number);
- neither process's working set grows monotonically over the 30 minutes (compare the 0/5/10/.../30
  minute readings; a few MB of allocator noise is not growth, a straight line is).

## 6. Evidence to keep (this is what makes the run repeatable)

- the two log files around each event (`perf: link ...` lines, `link lost:`, `a receiver fell
  behind`, `stopped reading`, `too many pairing attempts`, `the sender's clock stepped back`);
- a screenshot of both panels at 0, 10 (during the disconnect), 10+reconnect, 18, 30 minutes;
- Task Manager working-set numbers at the 5-minute marks;
- the A/V measurement (clip + the measured offsets);
- `git rev-parse HEAD` and the GPU driver version from §0.

## 7. What each symptom means

| symptom | first thing to read |
|---|---|
| frozen picture, panel still green | `connected` + `error`; the audit's T1 contract (the last frame must not outlive the session). If the picture stays, that is a bug regardless of the panel |
| the Link keeps encoding with nobody watching | sender `clients`; a ghost client keeps `has_clients()` true (audit finding 1). The sender should log the disconnect |
| a slow receiver shows 10+ s old pictures | sender warning `a receiver fell behind the live stream` (the ordered-queue budget); `latency_ms` climbing before the cut |
| still picture costs a full encode | receiver `frames_decoded` ≈ 60/s during static, or `frames_static_skipped` not moving on a Hardware link (the FFmpeg fallback) |
| lip sync drifts after a bad minute | `latency_ms` and the A/V measurement: the pacer's delay is the audio's delay, so a rising pacer is a rising skew if the audio line is not following |
| reconnect storms / wrong "check the output is enabled" | the receiver's `error` text and the sender's port; a second link output can move the port while an IP-only receiver still dials 47778 |
