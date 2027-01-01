# Plugin isolation and device-loss recovery (B10)

Status: design, 2026-12-03. First milestone is M1 (crash recovery, no GPU work).
Read with `BEYOND-OBS.md` B10 and `PIPELINE-REBUILD-BRIEF.md` §7.

> **Status (2026-12-09): M1–M3 landed; M4 is the only milestone still design-only.** M1's backoff
> state machine is `crates/ferrous-capture/src/obs.rs` (`State::Backoff`), M2's rebuild is
> `publish_device_loss`/`rebuild_compositors` in `crates/ferrous-engine/src/lib.rs`, and M3's
> segment recovery is `recovered_recording_path` (`crates/ferrous-output/src/recovery.rs`). The M1
> and M3 results are recorded below; M2's are in `DEVICE-OWNERSHIP.md` §10–§12. M4 (shared-texture
> plugin frames) has no code — `BEYOND-OBS.md` B6/D7 still calls it open.

## Premise correction

The OBS plugin host is **already out-of-process**: `ferrous-obs::Host::spawn` launches
`ferrous-obs-host.exe` per `ObsSource`. A plugin crash today does not take Ferrous down. The real
gaps are recovery, user feedback, the CPU frame path and device-loss recovery.

- Control: JSON lines over child stdin/stdout (`crates/ferrous-obs/src/protocol.rs`).
- Video/audio: CPU BGRA + f32 over loopback TCP (`crates/ferrous-obs/src/lib.rs`); the host renders
  a libobs texrender, stages/`Map`s it, unpremultiplies on the CPU and sends a `Vec<u8>`.
- Detection already exists (`Host::is_alive`, engine polls every 250 ms); restart is immediate and
  unbounded, the registry is not republished, and the source is black while `Starting`.

## Milestones

### M1 — plugin-host crash recovery (no GPU work, do first)

Files: `crates/ferrous-capture/src/obs.rs`, `crates/ferrous-obs/src/lib.rs`,
`crates/ferrous-engine/src/lib.rs` (event/state only).

- Backoff state: `Starting -> Running -> Backoff{attempt, until} -> Failed`, exponential
  0.5/1/2/4/8 s, max 5 attempts, reset after 30 s healthy, manual Retry after `Failed`.
- Republish `ferrous_obs::registry()` on every successful start (today only once).
- Hold the last `VideoFrame` for up to 5 s while restarting (CFR preserved), then an offline
  placeholder; emit `EngineEvent::Info/Error` and `source_info` with attempt N/5.
- Host epoch/`source_id` in `Reply::Created`; ignore late replies from a dead host.
- Do not restart on intentional `Drop` (stopping flag).
- Acceptance: kill the host during stream+record; picture holds, a new host starts within 5 s,
  stream/record keep advancing, an event is drained, no orphan hosts, attempts bounded; repeat 3×.

**M1 result (2026-12-03, uncommitted).** Implemented in `crates/ferrous-capture/src/obs.rs`
(state machine, hold/slate), `crates/ferrous-obs/src/lib.rs` (host epoch, dead-on-arrival guard,
bounded media accept), `crates/ferrous-engine/src/lib.rs` (`source_info` status, `retry_source`,
source notices → `EngineEvent`), plus one line in `tools/obs-host` (echo the epoch in `Created`).
`SourceContext.notice` and `Source::status`/`Source::retry` are the capture-crate glue.

Measured by `cargo test -p ferrous-engine --test obs_recovery_e2e` (stand-in host process, CPU
renderer, 320×240@30, MKV record + UDP stream; one run):

| What | Measured |
|---|---|
| Kill the host ×3, mid stream+record | replacement host in 0.71 / 1.26 / 2.26 s (attempts 1/2/3: the observed latency is the 0.5/1/2 s backoff, not luck) |
| Picture holds | 71 / 124 / 223 preview samples during the restarts, 0 missing, 0 slate (the last frame is repeated, not blanked) |
| Stream + record advance | counters advanced across every restart (record 1→19→57→126, stream 1→18→56→125); steady 30.0 / 30.0 fps; recording 6.43 s for a 6.40 s run (CFR, no gap) |
| Events | one `EngineEvent::Error` (crash, "attempt N/5") and one `Info` (restarted) per round, drained |
| Retry budget | 5 restarts in 17.6 s (0.5+1+2+4+8 s), then `Failed`; no further spawns; slate after the 5 s hold; `retry_source` had the stand-in host in 0.29 s (a real libobs host takes seconds to load plugins) |
| Late replies | a foreign-epoch `Created` is rejected; a host that answers and exits is retried, not kept |
| No orphans | 14 hosts over the run, 0 left running after drop |

No GPU measurement: M1 adds no pass, texture or readback (a held frame is an `Arc` bump, and the
CPU frame path copies once per poll exactly as before).

Manual check with the real host (needs OBS 30–32; the e2e in `obs_plugin_e2e.rs` skips otherwise):
start stream+record on a scene with one OBS plugin source, then from a second terminal
`Stop-Process -Id (Get-Process ferrous-obs-host).Id -Force`. Expect the last picture to freeze,
`source_info` to read "OBS plugin host restarting (attempt 1/5)", a new host PID in Task Manager,
and both outputs' frame counters to keep climbing (`ffprobe -count_frames` on the recording shows no
gap). Repeat within 30 s to see 1/2/4/8 s; a crash after a healthy minute starts at 0.5 s again.

Open follow-ups: `ferrous-ffi` needs `ferrous_source_retry(id)` for the UI's Retry button (the
engine has `Engine::retry_source`); `Reply::Created.source_id` is 0 for hosts built before this
change, so the epoch is only checked against hosts that echo it.

### M2 — device-loss detection and rebuild

- Detect: `wgpu::Device::set_device_lost_callback` + uncaptured errors on every device (compositor,
  window device, UI/FFI); `ID3D12Device/ID3D11Device::GetDeviceRemovedReason`; NVENC
  `DEVICE_NOT_EXIST/INVALID_DEVICE`. Promote N consecutive 3 s stalls to recovery.
- Rebuild in the render loop: `Option<Renderer>`, new compositor, clear device-bound shared/fence
  maps, recreate the shared-preview ring with a new generation, recreate preview texture and bump
  `preview_generation`, drop NVENC sessions/GPU encoders, restart zero-copy outputs, force Link
  keyframes.
- Recovery mode: keep the last CPU/window frame on screen, repeat frames to CPU outputs for ~5 s,
  then fall back to the CPU compositor if the GPU never returns; show “GPU reset — recovering”.
- Ownership, the epoch and the staged plan are in `docs/DEVICE-OWNERSHIP.md`. Correction to the
  earlier blocker note: `WINDOW_DEVICE` is lent only by the egui shell; `ferrous-ffi`/Qt never share
  it, and the Qt preview re-opens the compositor's shared ring by generation.
- Test hook: debug-only `FERROUS_FORCE_DEVICE_LOSS=N` (destroy/fire the callback on frame N);
  assert generations increment, events fire, outputs continue or roll a new segment, VRAM/handles
  return to baseline over 10 cycles.

### M3 — output restart with keyframe

- Record/replay currently stop permanently on failure; give them the same bounded retry/backoff as
  stream, never overwrite a segment, classify device/network/disk in the event.
- Zero-copy outputs restart with a forced IDR; `ferrous-output` needs an explicit keyframe control
  for surviving FFmpeg outputs (today only a compile-time `-force_key_frames`).
- Decision needed: recording segments on recovery vs ≤keyint wait.

**M3 result (2026-12-04, uncommitted).** The owner's decision is implemented: a recoverable failure
restarts into a **new segment**, never an append or overwrite.

- **Record.** The failed output is retired off the render thread and its file is not touched again.
  Restarts use the existing 1/2/4/8 s backoff (bounded: 5 attempts), reset after 30 s healthy.
  Each attempt writes `… (recovered).mkv`, then `… (recovered 2).mkv`, …; the name comes from the
  originally configured path (`ferrous_output::recovered_recording_path` skips anything already on
  disk, including a partial file from a failed start). `EngineStatus.recording_path` and the event
  carry the real path. File recordings now pass `-flush_packets 1`, so a hard-killed FFmpeg leaves
  the packets it already produced instead of an empty buffer.
- **Replay.** A restart opens a fresh generation directory (`replay-<pid>-r2`, …) and removes the
  old ring only after its FFmpeg exited: a new segment is inherent to a ring, and no old segment is
  reused. `save_replay` during the gap reports "restarting" instead of a stale clip.
- **Stream.** Unchanged reconnect logic; a restarted zero-copy output calls
  `Output::request_keyframe()` after it is live. The zero-copy path now installs a
  `KeyframeControl` built from `Consumer::keyframe_handle()`, so the request reaches the shared
  session's `SessionControl::force_keyframe` (`NV_ENC_PIC_FLAG_FORCEIDR`, already wrapped in
  `ferrous-nvenc`; no new binding was needed). The FFmpeg-process path needs none: its new process
  starts on an IDR.
- **Classification.** The event reuses `FailureClass` (device/network/disk/encoder/unknown). The
  call-site "stalled pipe" hint now loses to a precise FFmpeg message (a missing encoder named in
  "Error opening output files: Encoder not found" is `Encoder`, not `Disk`), and a file pipe that
  dies without a message is `Unknown` rather than `Disk`. `is_recoverable` stops once for bad paths,
  full disks and unsupported codecs; unknown/device/network/transient-disk/re-init encoder failures
  retry, bounded.

Measured by `cargo test -p ferrous-engine --test output_recovery_e2e` (real engine + real FFmpeg,
failure = `taskkill /F` of that output's process, serial run):

| What | Measured |
|---|---|
| Record failure → recovery | 1.46 s for attempt 1 (1 s step), 2.57 s for attempt 2 (2 s step); names `… (recovered).mkv` / `… (recovered 2).mkv`; events name both paths |
| Failed file preserved | snapshot taken after the failure is byte-identical after both recoveries; `-flush_packets 1` left 789 bytes in the hard-killed segment |
| Recovered segment valid | `ffprobe -count_frames`: 66 frames, 2.25 s, no parse error (stopped gracefully) |
| Replay restart | one event with the class; new ring clip saved and probed: 120 frames, 4.02 s |
| Non-recoverable | unknown encoder: exactly one `Recording stopped (encoder) … not restarting`, no process, no recovered file, no retry after 4 s |
| IDR | `Output::request_keyframe` forwards to the installed encoder control (1 call, counter 1); `Consumer::keyframe_handle` reaches `force_keyframe` after the consumer moved to its drain thread |

No GPU measurement: M3 adds no pass, texture or read-back. The recovery path only runs after a
failure; in steady state it is the same push/queue code. §7 holds: restarts run off the render
thread, the outputs lock is never held across a start, queues/attempts are bounded, and the failed
file is never read back or copied.

Deferred: a UI banner for "recovering" beyond `OutputStatus.reconnecting`/`recording_path`,
retrying a **stopped-by-policy** recording from the UI, and the real NVENC hardware run of the
forced IDR (the encoder-side `force_keyframe`/FORCEIDR path is asserted without a GPU, and the next
hardware session will show the first packet after a restart is an IDR).

**M3 follow-up — joining recovered segments (2026-12-04, uncommitted).** On the **final** stop (the
user's Stop, or the engine giving up after the bounded attempts) a recording with more than one
segment is joined into `… (joined).mkv` beside them by
`ferrous_output::join_recording_segments` (`crates/ferrous-output/src/join.rs`).

- **Naming.** `base (joined).mkv`, then `… (joined 2).mkv` when that name is taken; a previous join
  or the user's own file is never overwritten. The segments are the base file plus every
  `… (recovered).mkv` / `… (recovered N).mkv` for that base; a gap in the numbering is not a reason
  to drop a segment.
- **Command.** `ffmpeg -hide_banner -loglevel error -nostdin -nostats -progress pipe:1 -f concat
  -safe 0 -i <list> -map 0 -c copy [-movflags +faststart for mp4/mov] [-f <muxer>] <out>`. The list
  lives in `%TEMP%` (removed afterwards) and gives every file an explicit `duration` from the last
  packet's end: a hard-killed Matroska segment has no cues and can declare a wrong (or no) duration,
  which made the demuxer offset the next segment and leave a hole of minutes. Nothing is
  re-encoded; `-map 0` keeps every audio track.
- **Compatibility.** Every segment is probed with `ffprobe` (streams: codec/profile/level/size/
  pix_fmt/colour/field order/aspect, audio rate/channels/layout, and the video extradata — SPS/PPS).
  Any difference, an unreadable segment, or one without pictures refuses the **whole** join and
  reports the segment and the first difference. A sound track that is still empty is let through (a recording that
  died in its first seconds): that piece is silent, and the next one is in step. A failed join removes only its partial output; every
  original stays byte-identical and is the answer.
- **Where.** After `Output::stop()` on the recording finaliser thread, or on a `recording-join`
  helper thread when the engine itself gave up — never the render thread. Events: "Joining N
  recording segments into …", 10 % progress steps, "Recording joined: <path> (N segments) — the
  originals were kept", or "Recording join failed: <segment> …".
- **Setting.** `record.join_recovered_segments` (JSON, default `true`); off leaves the segments as
  they are. Recordings only: the replay ring is never joined (`save_replay` already concatenates its
  segments).
- **Tests.** `cargo test -p ferrous-output join::`: naming; three segments join to the same frame
  count and the summed duration (±1 frame); a hard-killed segment joins with no gap; originals are
  byte-identical; a mismatched codec and a corrupt segment refuse and name the file. `cargo test -p
  ferrous-engine --test output_recovery_e2e` (one run; the frame total matches exactly, the
  duration varies by a few ms): kill → recover ×2 → stop gives one joined file with the 380 frames /
  12.71 s of its three segments (sum 12.69 s), the two hard-killed originals are byte-identical; the
  setting off writes two files with no join event; a header-only segment reports `Recording join
  failed: … could not be read`.

### M4 — shared-texture plugin frames

- Host owns a shareable D3D11 texture + shared fence; libobs textures are not shareable, so
  `CopyResource` into it on the graphics thread once, `CreateSharedHandle`, publish a GPU frame.
- Ferrous opens it on the compositor device (same LUID) and composites as a GPU-only layer; audio
  stays CPU. Measure `engtype_Copy`; if it rises, keep the Stage-1 shared-memory ring.
- Stage 1 (cheap, optional): replace the TCP socket with a 2–3 slot named shared-memory ring using
  the existing `(MediaHeader, Vec<u8>)` seam; keeps the protocol and TCP fallback.

## Watchdogs

- Render thread: heartbeat atomic per loop; panic/`is_finished` detection; stop+join with timeout;
  respawn max 3/60 s with 1/2/4 s backoff.
- Outputs: stream reconnects (5 s); record/replay restart with 1/2/4/8 s backoff into a new
  segment/ring (M3, done).
- Plugin host: M1 backoff; reset after 30 s healthy.
- Never block the render thread; bounded queues; fences not sleeps.

## Known blockers / decisions

- Window-device ownership for M2: designed in `docs/DEVICE-OWNERSHIP.md` (stage 0); stages 1-5 open.
- NVENC sessions cannot survive device removal; recording segments on recovery.
- OBS host supports 30–32 only; 33+ needs a rebuilt host.
- One host process per source (correct blast radius; restart reloads plugins in seconds).
