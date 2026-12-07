# STREAM-PROBE — live-ingest evidence

`crates/ferrous-engine/examples/stream_probe.rs` streams the engine's test pattern to a real
RTMP/RTMPS/SRT receiver and reports what the engine's own output stats saw. It exists because the
release checklist has no evidence of a stream reaching a receiver: the e2e tests push FLV/MPEG-TS at
raw `tcp://`/`udp://` listeners (muxer and reconnect coverage, no RTMP handshake), and nothing
anywhere opens an RTMP(S) or SRT session with a real receiver.

It is a probe, not a test harness: it needs a receiver, it uses the machine's real GPU/CPU encoder,
and it exits non-zero when the stream does not start, writes no frame, does not stop cleanly, or (on
a run of 3 s or more) never muxes a packet.

## Prerequisites

- FFmpeg that `ferrous_encode::ffmpeg::locate` finds: an `ffmpeg.exe` beside the example binary, or
  one on `PATH`.
- A receiver. The local listener below is enough for the container/handshake/encode path; a real
  service key is the only way to test the service's own ingest.
- Only one `ferrous_qt` may run at a time, but `stream_probe` is a plain example binary and takes no
  instance lock. It does open the real audio devices unless `--no-audio` is given, so do not run it
  alongside another capture session on the same PC; on a machine with no audio endpoints (or one
  where opening the mic is unwanted), pass `--no-audio`.

## Local listener: the two commands

Terminal 1 — an RTMP listener that writes what it receives to `out.flv`:

```bat
ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
```

Terminal 2 — the probe (release profile: a debug compositor/encoder is not the shipping path):

```bat
cargo run --release -p ferrous-engine --example stream_probe -- ^
  --url rtmp://127.0.0.1:1935/live/test --seconds 15
```

The probe prints the same two commands at the end of every run.

The default `--config-dir` is a fresh `%TEMP%\ferrous-stream-probe-<pid>` directory. Nothing is read
from or written to `%APPDATA%\Ferrous Studio`; the engine's plugin cache and any stray replay
directory land in that temp folder, which can be deleted after the run.

## What PASS looks like

Exit code 0 and these lines (numbers vary):

```text
STREAM-PROBE: config_dir=C:\Users\...\Temp\ferrous-stream-probe-12345 (...)
STREAM-PROBE: destination=rtmp://127.0.0.1:1935/live/**** (encoder=libx264, 1280x720@30, 15 s)
STREAM-PROBE: a stream output is attached; waiting for the first frame
STREAM-PROBE: first frame handed to the output after 420 ms
STREAM-PROBE: started=true first_frame_ms=420 seconds_streamed=15.002 frames=450 bytes=... kbps=6000.0 stop_result=ok reconnects=0
STREAM-PROBE: PASS (15.0 s, 450 frames, ... bytes, 6000.0 kbps, first frame 420 ms)
```

`frames` should be about `seconds × fps` (450 for 15 s at 30 fps; a low count points at the encoder
or a slow machine, `frames_skipped` is not part of this summary). `bytes` is the engine's
`OutputStatus::bytes_written`: for a `libx264`/NVENC-via-FFmpeg stream that is the raw frame data
written to FFmpeg's stdin, not the bytes on the wire, so it is much larger than the stream. The wire
rate is `kbps`, the peak FFmpeg reported in its 1 s progress line (default 6000 for `libx264` CBR).
A non-zero `kbps` is also the delivery check: FFmpeg computes it from muxed output, so `kbps=0`
while frames were written means the receiver never accepted enough of the stream to mux (exit 8 on
runs of 3 s or more).

Then check the receiver's file, which is the actual ingest proof:

```bat
ffprobe -v error -show_entries format=format_name,duration:stream=codec_name,codec_type,width,height,avg_frame_rate -of default=nw=1 out.flv
```

Pass requires an `flv` container with an `h264` video stream (or `hevc` when `--encoder hevc_nvenc`
was accepted) at the requested size/rate, an `aac` audio stream, and roughly the requested duration.
Play it (`ffplay out.flv`) if the pixels matter; the probe only proves the stream is produced and
muxed.

`stop_result=ok` means the sending FFmpeg was closed and its packets were flushed; the listener
finalises `out.flv` when the connection ends, so give it a moment before ffprobe/ffplay. `reconnects`
stays 0 on a healthy run.

## A real service key

Use the URL the service gives you, unchanged. The probe splits the last path segment off as the
stream key and hands the pair to the engine exactly as the Settings > Stream UI does
(`server = rtmp://…/app`, `key = KEY`, joined by `ferrous_output::stream_url`):

```bat
cargo run --release -p ferrous-engine --example stream_probe -- ^
  --url rtmps://live.example.com/app/live_123456_abcdef --seconds 30 --out-json stream-proof.json
```

- The key is printed masked (`…/****`); error text comes from FFmpeg's stderr, which the engine
  scrubs of the key before it reaches the event stream.
- Use a throwaway key or an unlisted/private stream: anything streamed here is public on that
  service.
- The service's own dashboard/health page is the authority on whether it accepted the stream. The
  probe can only report what the engine and the local FFmpeg process saw.
- `--out-json` writes the measured result (and `exit_code`) for a release runbook. The parent
  directory must exist.
- `srt://host:port?streamid=KEY` is accepted too; the key is carried as `streamid` and the other
  query parameters stay on the server URL. A listener for that is
  `ffmpeg -i "srt://127.0.0.1:9000?mode=listener" -c copy out.ts` (needs an FFmpeg built with
  libsrt), and the probe URL is `srt://127.0.0.1:9000`.

## What a loopback listener proves — and does not

It proves the engine's stream start builds the right FFmpeg/GPU encoder path, that the container
(FLV for RTMP(S), MPEG-TS for SRT) is legal for that codec, that the handshake completes with a real
receiver, that frames and audio are muxed, and that the stop flushes the file. That is the part of
live ingest this repository can test without a service account.

It does **not** prove packet delivery over the internet: DNS, NAT, firewalls, TLS certificates
(`rtmps://`), the service's ingest authentication, its bitrate/codec/keyframe rules, its reconnection
tolerance, or the latency/jitter of a real network. The loopback listener also accepts immediately,
so it never exercises back-pressure from a slow or rejecting receiver.

## What the probe cannot exercise

- **Delivery, not acknowledgement.** `frames_written` counts frames handed to FFmpeg's encoder input
  (or submitted to the in-process NVENC drain), and `bytes_written` the bytes written to that pipe.
  A TCP/FLV buffer can hold them after the probe counts them; only the receiver's file (or the
  service dashboard) shows they arrived.
- **Auto-reconnect.** If a stream drops, the engine retries every 5 s up to 10 times and the probe
  reports `reconnects` and the error text, but it cannot force a drop. The 30 s "survived a while"
  probation after a reconnect is longer than a typical probe run and is not asserted here.
- **The stop contract on a dead connection.** If FFmpeg already exited, `stop_streaming` has nothing
  left to flush; this probe only sees the normal stop path on a live connection.
- **Bitrate changes and keyframe requests.** Neither is exposed as a probe command, and the stream
  settings are static for the run.
- **Audio capture.** `--no-audio` disables the desktop/mic devices, but the engine always maps one
  audio track for a stream (`audio_tracks: vec![stream.audio_track]`), so the FLV still carries a
  silent AAC track. That is the shipping behaviour, not a probe shortcut; a receiver that rejects
  audio entirely is not modelled.

## Options

| Option | Meaning |
| --- | --- |
| `--url <url>` | Required. `rtmp://`, `rtmps://` or `srt://`; last path segment is the key (SRT: `streamid=`). |
| `--seconds <n>` | Streaming window after the start returns (default 15). |
| `--encoder <name>` | `libx264` (default), `h264_nvenc`, `hevc_nvenc`. |
| `--width/--height <n>` | Canvas and encoder size (default 1280x720; must be even and ≥16). |
| `--fps <n>` | Frame rate (default 30; 1..=240). |
| `--config-dir <path>` | Isolated settings folder; default a fresh temp directory. |
| `--out-json <path>` | Write the result as JSON. |
| `--no-audio` | Do not open the desktop/mic devices (silent AAC track remains). |

Exit codes: `0` pass, `2` bad arguments, `3` the stream never started, `4` no frame was handed to
it, `5` the stop failed or did not complete, `6` the JSON result could not be written, `7` the engine
never rendered a frame, `8` frames were written but FFmpeg never reported muxing (the receiver did
not accept the stream; only enforced for runs of 3 s or more, since FFmpeg reports bitrate once a
second and a short run can finish before its first progress line).

## API and stats used

- Destination: `settings.stream.server` / `settings.stream.key` (split as above), consumed by
  `Control::start_streaming_report`, which builds `Target::Stream { url: ferrous_output::stream_url(server, key) }`.
- Start/stop: `Engine::start_streaming()`, `Engine::stop_streaming() -> StopCompletion`
  (`crossbeam_channel::Receiver<anyhow::Result<()>>`, waited on for 30 s). `stop_result` is one token
  (`ok` / `error` / `no-completion` / `not-started`) with the text on a separate `stop_error` line and
  in the JSON's `stop_detail`. Engine events (`drain_events`) supply the FFmpeg/encoder error text.
- Numbers: `Engine::status().streaming` (`OutputStatus`): `frames_written`, `bytes_written`,
  `bitrate_kbps`, plus `Engine::is_streaming()` for the started state and `pipeline_frames` for the
  warm-up.

## Measured 2026-12-07 (local listener)

`ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy ferrous-listen.flv` and
`stream_probe --url rtmp://127.0.0.1:1935/live/test --seconds 10 --encoder libx264
--width 1280 --height 720 --fps 30` produced:

- probe: `started=true first_frame_ms=83 seconds_streamed=10.010 frames=295
  bytes=407808000 kbps=5913.0 stop_result=ok reconnects=0` -> **PASS**;
- listener: exit 0, `ferrous-listen.flv` **7,446,738 bytes**, ffprobe duration **10.136 s**,
  **h264 1280x720, avg_frame_rate 30/1**, plus one AAC track.

That proves the RTMP handshake, FLV muxing, H.264 encode and the start/stop/flush path end to end on
loopback. It does not prove internet transport, a service's auth/key rules, or that a real CDN
accepted the stream; a real service key is the next step. The raw `bytes` figure is engine-to-FFmpeg
frame bytes (NV12), not wire bytes; the FLV size is the wire/delivery evidence.
