# Plugin isolation and device-loss recovery (B10)

Status: design, 2026-12-03. First milestone is M1 (crash recovery, no GPU work).
Read with `BEYOND-OBS.md` B10 and `PIPELINE-REBUILD-BRIEF.md` §7.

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
- Blocker: the process-wide `WINDOW_DEVICE` is shared with the Qt/FFI preview; teardown and epoch
  must cross `ferrous-ffi` and `ui-qt` so the UI re-opens the new generation.
- Test hook: debug-only `FERROUS_FORCE_DEVICE_LOSS=N` (destroy/fire the callback on frame N);
  assert generations increment, events fire, outputs continue or roll a new segment, VRAM/handles
  return to baseline over 10 cycles.

### M3 — output restart with keyframe

- Record/replay currently stop permanently on failure; give them the same bounded retry/backoff as
  stream, never overwrite a segment, classify device/network/disk in the event.
- Zero-copy outputs restart with a forced IDR; `ferrous-output` needs an explicit keyframe control
  for surviving FFmpeg outputs (today only a compile-time `-force_key_frames`).
- Decision needed: recording segments on recovery vs ≤keyint wait.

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
- Outputs: stream already reconnects (5 s); add record/replay with backoff.
- Plugin host: M1 backoff; reset after 30 s healthy.
- Never block the render thread; bounded queues; fences not sleeps.

## Known blockers / decisions

- Cross-crate window-device ownership for M2.
- NVENC sessions cannot survive device removal; recording segments on recovery.
- OBS host supports 30–32 only; 33+ needs a rebuilt host.
- One host process per source (correct blast radius; restart reloads plugins in seconds).
