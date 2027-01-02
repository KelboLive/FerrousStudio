# Device ownership and device-loss recovery (M2)

**Status: built, and in every release since 1.2.** This page is the design and the record of building it, kept as it was
written. It describes the app before the change, and the Qt window, `ferrous-ffi` and `ui-qt` it mentions were removed on
2026-12-09. For how it works today, read the code named here:

> The rebuild path is in the engine —
> `publish_device_loss` and `rebuild_compositors` in `crates/ferrous-engine/src/lib.rs`,
> and the `EngineStatus` fields `gpu_recovering`/`gpu_resets` — with the
> zero-copy/output-survival test `crates/ferrous-engine/tests/device_loss_output_e2e.rs`. Stage 5
> (the Qt banner) went with the shell, and §9's follow-ups (`GetDeviceRemovedReason`, NVENC error
> classification) are still open — no symbol for them in the tree. §9–§12 below are the branch
> records for those stages, kept as written.

## 1. What the tree did when this was written *(verified at `b7b2f13`)*

1. **`WINDOW_DEVICE` is egui-only.** `ferrous_render::share_window_device` has exactly one caller,
   `app/src/app/mod.rs::share_window_device`, which lends eframe's wgpu device (adapter, device, queue)
   to compositors created afterwards, only on DX12 and only with *GPU preview* on. `ferrous-ffi` and
   `ui-qt` never call it. The brief and `PLUGIN-ISOLATION.md` describe it as shared by the compositor,
   `ferrous-ffi` and the Qt preview; that is not what the code does.
2. **In the Qt shell the compositor owns its device.** `GpuCompositor::new` falls through to
   `new_on(.., DX12)` (its own `wgpu::Instance`/adapter/device, label `ferrous-compositor`). The Qt
   preview does not share it: it opens the compositor's D3D12 shared-canvas ring by handle after
   checking the LUID (`ferrous_preview_shared_acquire`).
3. **There is more than one compositor device.** `render_loop` builds the program `Renderer`
   (`lib.rs` ~3156) and, when a vertical canvas is configured, a second `Renderer` (~3208). Each
   `Renderer::new` without a lent window device creates its own wgpu device.
4. **Other device-bound state outside wgpu:** the capture D3D11 devices (`ferrous-capture/dxgi.rs`,
   `mfmedia.rs`), the Link decoder device (`ferrous-link/mfdec.rs`), and the NVENC fabric's own D3D11
   device created *by LUID* (`ferrous-nvenc/fabric.rs::create_device`), which opens the compositor's
   shared handles. These are separate devices; they are not lost when the compositor's device is, but
   everything they hold that came from the compositor (shared textures, fences, encoder groups) is.
5. **A generation counter already exists.** `SHARED_PREVIEW_GENERATION` (`gpu.rs`) is a process-wide
   monotonic counter; each ring creation takes the next value, `Engine::acquire_shared_preview` /
   `release_shared_preview` lease a generation, and `RETIRED_SHARED_RINGS` keeps a retired ring alive
   while a consumer still holds a lease. Consumers already learn of a new generation by acquiring
   again; what is missing is any *producer* that creates a new one because the device died.
6. **Detection today is stalls only.** `abandon()` counts a GPU wait that exceeded `GPU_WAIT_LIMIT`
   (3 s) as a dropped frame (`stalls` in a row, `stalls_total`), emits an `EngineEvent::Error` at 1 and
   3 in a row, and feeds black frames to the outputs. Nothing calls `set_device_lost_callback`; the only
   `on_uncaptured_error` is egui's, and it **panics** on any error except the resize race.
7. **No render-thread respawn exists.** The watchdog table in `PLUGIN-ISOLATION.md` lists it; the engine
   has only `supervise()` (outputs). A render-thread panic ends rendering for the process.
8. wgpu is 30.0.2: `Device::set_device_lost_callback(impl Fn(DeviceLostReason, String) + Send + 'static)`
   (fires **once** per device, including for `Device::destroy()`), `Device::on_uncaptured_error`
   (one handler per device; setting replaces the previous one), and `Device::destroy()`.

## 2. Who creates, who may destroy

| Device | Created by | Destroyed/dropped by | Lent to |
| --- | --- | --- | --- |
| eframe window device (egui shell) | eframe | eframe, at exit | compositor, via `WINDOW_DEVICE` (clone of the handles) |
| Program compositor device | `GpuCompositor::new_on`, in `render_loop` | the render thread, when its `Renderer` is dropped | nobody; Qt/NVENC open its *shared resources* by handle + LUID |
| Vertical compositor device | same, second `Renderer` | the render thread | nobody |
| NVENC fabric D3D11 device | `ferrous-nvenc` per encoder group | the group, on drop | nobody |
| Capture / Link-decode D3D11 devices | their threads | their threads | nobody |

Rules:

1. **Only the render thread creates or drops a compositor device.** Detection may run anywhere (wgpu
   calls the lost-callback from its own thread), but it only *records* the loss; it never tears
   anything down.
2. **Nobody but the owner calls `Device::destroy()`.** The one exception is the debug hook in §5.
3. **A lent window device is never rebuilt by the engine.** If eframe's device is lost, the window itself
   is broken (egui's surface is on that device) and only the app can recover it. The engine's job is to
   stop depending on it: on a lost window device the compositor is rebuilt on a **device of its own**
   and `WINDOW_DEVICE` is cleared (`share_window_device(None)`), so the CPU/own-device preview path
   takes over. Rebuilding the egui window is out of scope; the egui shell is told and may restart.
4. **Handles that cross a boundary are leases.** A consumer holds a ring generation only through
   `acquire`/`release`. Teardown never waits for a lease: it retires the ring into
   `RETIRED_SHARED_RINGS` (already the mechanism) and the consumer's next `acquire` returns the new
   generation. That is what keeps the render thread from ever blocking on the UI.

## 3. The epoch

One value says "everything you opened from the device before this is dead".

- **Name and type:** `DeviceEpoch(u64)`, process-wide, starts at 1, never decreases. It is seeded from and
  numerically equal to the new shared-preview ring generation, so the Qt side needs no second counter:
  *a new preview generation is the epoch change*. (A rebuild on the CPU compositor bumps the epoch too,
  with no ring behind it.)
- **Published by** the render thread only, after a rebuild has finished and the new device is live, with
  `Release` ordering into `Shared.device_epoch: AtomicU64`, plus a `status.gpu_recovering: bool` that is
  true from the moment a loss is recorded until the publish.
- **Recorded (not published) by** detectors into `DeviceHealth { lost: AtomicBool, reason: Mutex<String>,
  lost_at }`, one per device. The render loop reads `lost` once per frame (one relaxed atomic load; the
  frame never blocks).
- **Observed by:**
  - the engine's outputs, which read the epoch when they attach and restart on a change;
  - `ferrous_engine_stats_json`, which adds `gpu: { epoch, recovering, resets, last_reset_ms, reason }`;
  - the event stream: `EngineEvent::GpuReset { epoch_old, reason }` when a loss is confirmed and
    `EngineEvent::GpuRecovered { epoch, took_ms, cpu_fallback }` after the publish;
  - the Qt preview, which already polls `acquire`: it re-opens when the generation it holds is not the
    latest. **FFI addition (additive):** no new codes are needed. `ferrous_preview_shared_acquire` keeps
    returning its existing not-ready result (`FERROUS_E_AGAIN`/`BUSY`, as before the first frame) while
    there is no live ring, and stats JSON carries `gpu.recovering`, so the UI can tell "recovering" from
    "unsupported". Stage 4 confirms the exact code against the header comment before relying on it.

## 4. Detection and the rebuild

**Loss is confirmed when any of:**

1. the wgpu lost-callback fires on a compositor device (reason ≠ `Destroyed` unless the debug hook did it);
2. an uncaptured error whose text identifies device removal (`DXGI_ERROR_DEVICE_REMOVED/RESET/HUNG`)
   arrives on a compositor device (the handler sets `lost`, it does not panic; non-loss errors keep their
   current behaviour per device);
3. `abandon()` has run N times in a row (proposal: **N = 3**, i.e. nine seconds, on top of the existing
   1-in-a-row and 3-in-a-row events) *and* `GetDeviceRemovedReason` on the HAL device is not `S_OK`; a pure
   stall with a healthy device stays a stall;
4. NVENC reports `NV_ENC_ERR_DEVICE_NOT_EXIST` / `INVALID_DEVICE` / `ENCODER_NOT_INITIALIZED` after a
   previously good session (recorded as a loss of the *encoder group*, which on its own restarts the
   outputs, not the compositor, unless 1–3 also hold).

**Rebuild, in the render loop, between two frames:**

1. record `recovering = true`, emit `GpuReset`, keep the last published frame on screen and keep the
   frame clock running;
2. retire the shared ring into `RETIRED_SHARED_RINGS` and drop device-bound maps (shared textures,
   fences, B3/B4 caches, encoder groups, NVENC sessions); this is `drop(old Renderer)` plus clearing the
   few statics, never a wait;
3. create the new `Renderer` (same size, same settings), **re-applying every setter the loop calls on the
   compositor** (`set_nv12`, `set_bgra`, `set_pipelined`, `set_preview_width`, `set_nv12_size/filter`,
   shared-preview enable, …) from the loop's own state, so there is one rebuild path and not two;
4. re-run the capability probes done at start (`takes_gpu_frames`, `set_gpu_capture`, `set_gpu_frames`,
   `ferrous_output::set_gpu_nv12`) because the answers can change with a new adapter;
5. bump the epoch (the new ring's generation), restart zero-copy outputs with a forced IDR, force Link
   keyframes, emit `GpuRecovered`.

**If creation fails, or the device is lost again within 30 s more than 3 times:** fall back to the CPU
compositor (`Renderer::new(.., prefer_gpu = false)`), epoch still bumps, `GpuRecovered { cpu_fallback }`.
While rebuilding, CPU outputs are fed the **repeat of the last frame** for up to ~5 s, then black as
today.

**Recording across a rebuild** is M3's open decision (roll a new segment vs wait for the next keyframe).
This note does not choose; stage 3 implements whichever the owner picks, and until then a lost-device
rebuild stops zero-copy outputs the way a failure does today.

## 5. Test hook

`FERROUS_FORCE_DEVICE_LOSS=N`, compiled only with `debug_assertions` (or a `device-loss-hook` feature in
release test builds, never in a shipped build): on render frame N the loop calls `Device::destroy()` on the
program compositor's device. That exercises the real path, because wgpu then fires the lost-callback with
reason `Destroyed`, which the hook marks as expected. `FERROUS_FORCE_DEVICE_LOSS=N,M` repeats every M
frames after N, for the 10-cycle run.

## 6. What the UI does

- **Qt:** on `GpuReset` / `gpu.recovering` show the banner "GPU reset — recovering"; keep drawing the last
  frame (the old ring stays alive through its lease); on a new generation, `release` the old one, `acquire`
  the new one, re-open the shared texture, hide the banner. If recovery ended in CPU fallback, show the
  "using CPU" notice already used for a missing GPU. *(Qt edits wait for the `ui-qt` lock; the Rust side is
  built so they are the only remaining step.)*
- **egui:** shows the same banner from the same status field; on a lost *window* device it offers a restart,
  per §2 rule 3.
- **Never auto-restart an output from the UI because of a reset.** The engine restarts only what it
  already owned and was running.

## 7. Stages and acceptance

| Stage | Content | Needs | Acceptance |
| --- | --- | --- | --- |
| 0 | this note | — | reviewed |
| 1 | `DeviceHealth`, lost-callback and uncaptured-error handler on every compositor device, `GetDeviceRemovedReason` probe, `FERROUS_FORCE_DEVICE_LOSS`, status/stats fields, `GpuReset` event; **no rebuild yet** | Rust only | unit tests on the state machine; on the PC, the hook fires the callback on frame N, the event arrives, the loop keeps running on a dead device without panicking or blocking (frame time unchanged within noise) |
| 2 | rebuild path in the render loop, epoch publish, ring regeneration, device-bound state cleared (**on `m2/stage2`; see §10**) | Rust only | 10 forced cycles: VRAM (`gpu-probe.ps1`) and handle count (Process Explorer / `Get-Process`.HandleCount) return to the pre-test baseline ±2 %; epoch increments by one per cycle; preview generation increments |
| 3 | outputs: zero-copy restart with forced IDR, Link keyframes, CPU repeat/fallback; M3 decision applied (**on `m2/stage3`; see §11**) | owner decision on segments (taken: M3) | recording continues or rolls a new, valid segment (`ffprobe`); stream stays up or reconnects within the existing backoff |
| 4 | FFI: epoch in stats JSON, busy code during recovery; header regenerated | Rust + `check.bat` | `ferrous-ffi` ABI tests; header compiles as C11/C++17 |
| 5 | Qt: banner and re-open of the new generation | **`ui-qt` lock released** | `--verify` exit 0, zero QML warnings; preview re-opens after each of 10 forced cycles |

Every stage keeps the §7 invariants: the render thread never waits on a lease, a UI call, a lock held by
another thread across a GPU call, or `sleep`; queues stay bounded; idle stays idle; the encoder remains on
the compositor's LUID; the CPU compositor remains the fallback.

## 8. Risks and open points

- **Only one lost-callback and one uncaptured-error handler per wgpu device.** On the lent window device
  the handlers belong to egui_wgpu/eframe; installing ours replaces theirs. Stage 1 chains: our handler
  stores the loss and then calls the previous behaviour (the existing resize filter + panic policy).
- **One callback slot per device:** the callback is `Fn`, set per device, so after a rebuild the new device gets
  a new callback and the old device's is dropped with it; `DeviceHealth::id` tells them apart if a late call
  arrives from a retired device.
- **D3D12 debug layer:** `DEVICE_CREATION_LOCK` documents that device creation races the debug layer in
  tests. A rebuild happens on the render thread while capture threads may create D3D11 devices; the
  debug layer is process-global, so stage 2 must be run in a debug build at least once to catch this.
- **NVENC cannot survive removal of the device it was fed from** (`PLUGIN-ISOLATION.md`). Sessions are
  dropped and re-created, so a rebuild costs one forced keyframe and a short encoder gap at best.
- **No render-thread respawn exists.** A panic during rebuild is not recoverable by this design; the
  rebuild must be written panic-free (`catch_unwind` around stage 2 → CPU fallback).
- **Hardware coverage:** a forced `destroy()` is not a TDR. Stage 2 acceptance includes at least one real
  TDR on the PC (for example a deliberately long-running GPU workload that trips the 2 s Windows timeout) before the hook result is trusted.

## 9. Stage 1 status (branch `m2/stage1`)

Written and compile-checked in a Linux sandbox against wgpu 30.0.2 and the `x86_64-pc-windows-gnu` target
(`cargo check` and `clippy`, no new warnings). **Not built or run on Windows yet.**

- `ferrous-render/src/health.rs`: `DeviceHealth` (atomic `is_lost`, first loss wins, report taken once),
  `is_device_removal(text)`, `ForceLoss` (`FERROUS_FORCE_DEVICE_LOSS=N[,M]`, debug builds only), and
  `install()` which hooks the lost callback on every compositor device and the uncaptured-error handler
  on devices the compositor owns. A lent window device keeps its app-owned error handler (only the lost
  callback is set there). On an owned device every error that is not a removal still logs and panics
  exactly as wgpu's default does.
- `GpuCompositor::device_health()` / `force_device_loss()`, `Renderer::device_health()` / `force_device_loss()`.
- Render loop: one atomic load per frame; on a loss it sets `EngineStatus.gpu_device_lost` and
  `gpu_loss_reason` and sends one `EngineEvent::Error`. Nothing is rebuilt: the loss is reported, the
  loop keeps running.
- Verified in the sandbox: 7 unit tests on the state machine, including a real wgpu device whose
  `destroy()` reaches the health record through the lost callback.
- **Not in stage 1:** the `GetDeviceRemovedReason` probe on stall runs (needs the D3D12 HAL on Windows),
  the NVENC error classification, the vertical compositor's own health (it is a second `Renderer`; only the
  program compositor is watched), and the FFI/stats fields (stage 4).
- **Acceptance still to run on the PC:** `FERROUS_FORCE_DEVICE_LOSS=300 ferrous.exe`: the event arrives
  once, `gpu_device_lost` turns true, and the loop neither panics nor stalls. What wgpu reports for calls
  on a destroyed device is the open question: any error text that does not match `is_device_removal` still
  panics in the owned-device handler, which would show up as a crash here and tell us what to add.

## 10. Stage 2: the rebuild (branch `m2/stage2`)

Decisions taken for this stage (owner, 2026-12-04):

- **Any compositor device loss rebuilds both renderers** (program and vertical) and bumps the epoch once,
  so "one epoch means everything you opened is dead" stays true. The loop watches both devices.
- **CPU fallback:** creation fails (including "only a software adapter"), or the device is lost more than 3
  times within 30 s (`RebuildPolicy`) -> `Renderer::new(.., prefer_gpu = false)` for both canvases, for the
  rest of the session. The epoch still bumps.
- **Recording across a rebuild** is M3's policy (new segment, never overwrite, restart with backoff). Stage 3
  wires zero-copy outputs to the new epoch; stage 2 adds no second restart mechanism.

How it works:

1. `LossGuard` (health.rs) is checked at the top of every loop iteration (one atomic load per device). While
   any watched device is lost the loop makes no call on it.
2. In that held iteration, between two frames: publish the loss (`gpu_device_lost`, `gpu_recovering`, one
   `Error` event), ask `RebuildPolicy` for GPU or CPU, `rebuild_compositors` (stop lending the window device
   if the compositor used it; drop both old renderers, which retires the shared-preview ring into
   `RETIRED_SHARED_RINGS` and releases the device-bound state; build the new ones from the old base sizes),
   `probe_compositor` (the same helper the start uses: renderer description, shared-preview support,
   `set_gpu_capture`, `set_gpu_frames`, `set_gpu_nv12`, `set_nv12`), re-arm the guard on the new devices,
   `applied_shared = None`, bump the epoch, publish the recovered event, `continue`.
3. Every other setter the loop applies to the compositor (`set_bgra`, `set_pipelined`, `set_preview_width`,
   `set_nv12_size/filter`, `set_canvas_size`, `set_encode_pts`, shared-preview live, transitions) is already
   applied each frame from the loop's own state, so the new compositor picks them up on the next frame:
   there is one path, and the rebuild has no list of setters to keep in step.
4. Nothing waits: the old ring is retired, never waited for; there is no sleep in the held or rebuild path.

Differences from the design above, and why:

- **Epoch** is `EngineStatus.gpu_epoch`, its own counter (1 at start, +1 per rebuild), not numerically equal
  to the ring generation: the generation also moves on ordinary preview toggles and resizes, so equality
  could not hold. A rebuild always advances both; the Qt side keeps re-opening on a generation change.
- **Events** are `Error` (loss; CPU fallback) and `Info` (rebuilt) with stable wording, plus status fields
  `gpu_epoch`, `gpu_recovering`, `gpu_resets`, `gpu_cpu_fallback`. Typed `GpuReset`/`GpuRecovered` variants
  would break the exhaustive match in `ferrous-ffi/src/events.rs`, which is stage 4's.
- `gpu_device_lost` is now true from the loss until the rebuild has finished (it was "until restart" in
  stage 1).
- The 3-in-30 s rule would trip during ten forced cycles closer than ~10 s, so debug builds read
  `FERROUS_REBUILD_STORM=<seconds>,<max>` (the probe sets `1,3` unless given).

Probe: `FERROUS_FORCE_DEVICE_LOSS=N,M cargo run -p ferrous-engine --example device_loss_probe` runs
`PROBE_CYCLES` (default 10) forced cycles with the shared preview on and checks, per cycle, that the epoch
moves by exactly one, the ring generation advances, the engine is neither lost nor recovering nor on the CPU,
and frames keep flowing; and, over the run, one loss event and one rebuilt event per cycle. It prints
`PROBE-BASELINE` / `PROBE-AFTER` with the pid and pauses `PROBE_HOLD_SECS` (15) for VRAM and handle sampling.

Not in stage 2: outputs (stage 3), FFI/stats JSON (stage 4), Qt (stage 5), `GetDeviceRemovedReason` and NVENC
error classification (still stage 1 follow-ups), and health tracking of the lent window device's own error
handler (the egui shell keeps its panic-on-error policy).

## 11. Stage 3: outputs survive a rebuild (branch `m2/stage3`)

M3 owns failure restart, backoff, segment naming and the IDR request; stage 3 only makes a rebuild look to
M3 like the failure it is. There is **no second restart mechanism**.

**Why a rebuild had to be told to M3.** When the old compositor is dropped, the encoder group behind a
zero-copy output ends and the output's drain thread leaves with `Disconnected`. The output's own FFmpeg
muxer keeps running, because the output still holds its packet queue open: nothing marks it failed, so
`supervise` never sees it and it would sit "recording" with no packets. The rebuild therefore fails it.

Sequence, on the render thread, in the held iteration after the new compositors are live (the order matters):

1. publish `gpu_epoch + 1` in the status (before any output is touched);
2. `fail_encoded_outputs`: every output with an in-process encoder (record, stream, replay, vertical
   replay, extra destinations) is failed with class `device` and a message that starts `GPU device
   rebuilt`; the shared encoder leases are cleared (those sessions are all dead);
3. `repeat_last_frames`: every **FFmpeg-process** output gets the last published picture repeated over the
   frames nobody produced (below);
4. if any Link sender encodes in process, a helper thread restarts those senders (below);
5. the supervisor is due at once, and `publish_gpu_recovered` reports the gap, the outputs restarted and
   the frames repeated.

Then M3 does what it already does, on its own thread:

| Output | What M3 does (unchanged) | What the rebuild changes |
| --- | --- | --- |
| Recording | retires the failed output (its FFmpeg finalises the segment, never touched again), `recovered_recording_path` gives the next free `(recovered N)` name, restart attached to the new compositor, `request_keyframe()` right after | restart delay 0 instead of 1/2/4/8 s; does not use up the 5 attempts |
| Replay (and vertical) | a fresh generation directory, a clean ring | same two changes; Save during the gap says "restarting" (M3's own refusal) |
| Stream, extra destinations | `RECONNECT_DELAY` reconnect with `request_keyframe()` | delay 0, attempts reset |

The status reports `reconnecting` for these while they are down, exactly as for any M3 restart, and
`LiveOutputs` already counts a retry as live, so the apply guards neither refuse nor miss it.

**IDR path.** `start_zero_copy` installs `Consumer::keyframe_handle()` as the output's keyframe control;
`restart()` calls `out.request_keyframe()` straight after a zero-copy start (M3). A new session also opens
with an IDR. Nothing waits for a natural keyframe.

**FFmpeg-process outputs (CPU frames).** The rebuild is synchronous on the render thread, so those outputs
get no picture for its duration and the frame clock catches up afterwards (`frame_no` jumps by the missed
frames, counted in `lagged`). `Output::repeat_frame(last, n)` fills the gap: one picture goes through the
queue and `n - 1` are *owed*, which the video thread repays by writing the same bytes again (the existing
back-pressure mechanism), so no frame is copied or allocated. `n` is the frames missed, capped at **5 s**;
beyond that the output has no video for the rest of the gap. The picture is the last BGRA (or NV12) frame the
loop gave the outputs (`last_cpu_frame`; the vertical canvas has its own). The CPU repeats arrive after the
rebuild, not during it; the file's timeline is the same, since FFmpeg stamps raw frames by count.

**CPU fallback.** If stage 2 fell back to the CPU compositor, a restarted output asks for an in-process
encoder, `add_gpu_encoder` refuses on a CPU compositor, and `start_output_on` encodes through FFmpeg from
CPU frames as it does today. The recovered segment is a normal FFmpeg recording; the event and
`gpu_cpu_fallback` say CPU.

**Link senders.** Only those whose Hardware codec runs in process: `restart_gpu_links` stops them
(returning the port) and starts them again from the same settings on a helper thread, because the new
sender asks the render thread for a session. FFmpeg-encoded links are untouched. Once re-attached the loop
forces a Link keyframe the way it does when a receiver connects (`link_keyframe_due`), and a new session's
first picture is an IDR anyway.

**A start that raced the rebuild.** `EncoderRequest` replies carry the device epoch the session opened
under; `start_zero_copy` compares it with the status epoch after the output is up and fails itself if
they differ, so M3 restarts it on the new compositor. A residual window of a few milliseconds remains
between that check and the output being stored; closing it needs a packet watchdog, which this stage does
not add.

Status fields added: `gpu_gap_ms` (time since the last picture reached the outputs), `gpu_outputs_restarted`,
`gpu_frames_repeated`. The recovered event reads "…rebuilt in N ms (K output(s) restarting, M frame(s)
repeated)".

Not in stage 3: the FFI/stats JSON (stage 4), Qt (stage 5), a live-ingest stream test (no ingest in the
harness: the test asserts the restart contract and the IDR call; an RTMP/SRT receiver would add the
reconnect and the first-packet-is-IDR check), and any change to M3's own policy.

**Acceptance** is `crates/ferrous-engine/tests/device_loss_output_e2e.rs` (debug only; Windows with a GPU,
NVENC for the zero-copy cases; it prints `SKIP` otherwise) plus the unit tests in `ferrous-engine`. It prints
every rebuild's gap, outputs restarted and frames repeated: those lines are where the observed gap budget
comes from.

## 12. Stage 2 fix: what a rebuild must release (branch `m2/stage3-fix`)

Stage 2's resource acceptance failed: 11 well-spaced forced rebuilds grew dedicated VRAM 614.8 to
1024.8 MB (~37 MB each) and handles 1050 to 1166 (~10 each) with no preview lease held. Two causes were
found by reading the code and wgpu-core 30's source; neither was measured with a profiler, so the probe's
own gate (below) is what confirms the fix.

1. **A destroyed wgpu device frees nothing until it is polled.** `Device::destroy()` only marks the
   device invalid. The release of its textures and buffers, and of what its in-flight submissions
   hold (the shared-preview ring, canvases, read-back and conversion targets), happens in the next
   `maintain` (a `poll`) on that device with an empty queue, and the destruction it schedules is
   processed by the poll after that. The old compositor was dropped right after the loss without a
   further poll, so each rebuild kept one dead device's memory and its shared NT handles.
   `GpuCompositor::teardown_after_loss` now runs `destroy()` (a no-op when already destroyed) and two
   polls on the rebuild path, waiting at most 250 ms for the queue; a lent window device is never
   destroyed or polled (egui owns it).
2. **The engine's published-preview hold pinned the old ring while it was retired.**
   `PublishedSharedPreview` takes a lease on the generation it publishes. `rebuild_compositors` retired
   the ring with that lease still held, so the keeper retained it until a later prune. The rebuild now
   drops the publication first (a consumer that acquired the generation keeps its own lease), and the
   keeper is pruned whenever a lease ends (`release_shared_preview`), a generation is replaced
   (`publish_shared_preview`) or a ring is disabled, so a loss storm cannot accumulate rings.

The rebuild logs one line per rebuild: `GPU rebuild retire: N retired shared ring(s) kept [...]; device
teardown: main {...}, vertical {...}` (each ring's generation and `users`; whether the teardown polled,
how it ended and how long it took). With no consumer lease the list is empty. Epoch and rebuild
semantics are unchanged.

`device_loss_probe` now measures itself: at `PROBE-BASELINE` and `PROBE-AFTER` it reads this process's
handle count and its dedicated VRAM (DXGI `QueryVideoMemoryInfo`, local segment) and fails with exit
code 9 unless both are within 2 % of the baseline, printing both sets of numbers and the retired rings
still kept. Run it as `PROBE_HOLD_SECS=0 PROBE_CYCLES=10 FERROUS_FORCE_DEVICE_LOSS=60,90` and as
`PROBE_HOLD_SECS=3 PROBE_CYCLES=10 FERROUS_FORCE_DEVICE_LOSS=60,400`.

### 12.1 Round 2: the device-level leak that remained, the IDR contract and the queued replay save

The first fix freed the ring (`retired_rings=[]`), but 11 rebuilds still grew dedicated VRAM
198.4 -> 356.4 MB (~14 MB each) and handles 672 -> 1132. That is device-level, and it is not yet
explained, so this round adds the instrumentation rather than another guess:

- Each rebuild prints `GPU rebuild resources, <phase>: handles=.. threads=.. vram=.. MB (phase +h handles,
  +t threads, +v MB)` for: before the teardown poll, after it, after the old compositors are dropped,
  after the retired rings are pruned and after the new compositors exist, then a whole-rebuild line (the
  log always; stderr when `FERROUS_REBUILD_TRACE` is set, which the probe sets). A phase whose delta is
  not close to zero or negative is where the memory stays; "after new compositors created" growing from
  one rebuild to the next is a leak in what `Renderer::new` creates.
- `FERROUS_REBUILD_EXPERIMENT=shared-instance` creates every compositor from one process-wide wgpu
  `Instance` (a new `Instance` per rebuild loads the DXGI factory, the debug layer and the shader
  compiler). It is off by default; run the probe both ways.
- `WGPU_DEBUG=0 WGPU_VALIDATION=0` run the probe without the D3D12 debug layer. The loss hook only exists
  in debug builds, so a leak that disappears here is the layer's bookkeeping, not ours.
- `teardown_after_loss` already runs `destroy()` and two polls on the old device (a lost device is
  released by the poll, not by `destroy()`); its `poll_result` is in the `GPU rebuild retire:` line.
- The probe reads handles, threads and VRAM itself (`ferrous_render::process_usage`) and keeps its 2 %
  gate.

**`request_keyframe` on a stopped output.** The contract is unchanged and tested: a stopped or failed
output returns `NotRunning` and forwards nothing (its encoder session died with the device; an intent
cannot be queued for a session that will not return). A restart never asks the dead output: it starts a
*new* output on the new compositor's session and asks that one (`force_restart_idr`, used by the record,
stream, extra-stream and replay restarts), which forwards `FORCEIDR` to the session so a restart that
joins a session mid-GOP still opens on an IDR. The e2e test now checks both halves.

**Save during a replay restart is queued.** `Control::save_replay_with_completion` while the replay
buffer is restarting returns at once with the clip's path and a completion, and emits an Info event. The
supervisor runs the save when the restarted ring has filled for `QUEUED_SAVE_SETTLE` (3 s, so the first
segment exists), or cancels it ("the replay buffer could not be restarted" / "was stopped") with an Error
event and an `Err` on the completion. One save can be queued at a time; a second press is refused with a
clear message.
