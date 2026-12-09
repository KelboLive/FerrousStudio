# Capture visibility: when video work runs, and what stops

Fix for AUDIT-CAPTURE finding 5. The rule is one sentence: **the engine tells each source whether
it needs the picture and whether it needs the audio; a hidden source stops the video path, and an
audio-monitored source keeps audio while dropping video.** The 10 s idle grace stays as the safety
net; it is no longer the mechanism that stops video.

Status: implemented in the working tree on 2026-12-08. The capture crate compiles and its unit
suite passes (119 passed, 11 ignored), including the new gate test. The engine wiring compiles
(`cargo check -p ferrous-engine`) and the engine lib suite passes (168 passed, 0 failed), including
the new `sync_sources` activity test. The full `cargo test -p ferrous-engine` is blocked by another
lane's in-flight `tests/record_e2e.rs` (a 5-tuple/2-tuple audio-monitor mismatch), which is not this
change. Real DXGI/WGC copy counters cannot be sampled on this headless/RDP session. See §6.

---

## 1. States

`SourceActivity { video, audio }` is computed per item in `sync_sources_with_video`
(`crates/ferrous-engine/src/lib.rs`). `video` is membership of `video_items_for`; `audio` is
`shown || item.audio_monitor != 0`. `shown` is a superset of `video` and includes the existing
"audio-capable item off canvas" clause, so the audio path keeps exactly the sources the engine
already decided must run for sound; video is the narrower set that is actually drawn.

| State | Why the source runs | Video pipeline | Audio pipeline | What "stop" means | Resume bound |
|---|---|---|---|---|---|
| **On-canvas visible** (program / vertical, item drawn) | The picture is on air | **run** at the source rate (canvas cap) | **run** (the program mix may need it) | — | — |
| **Transition, outgoing scene** (`from`) | The transition is mixing the old scene | **run** at the source rate | **run** | — | — |
| **Studio scene** | Studio mode's program | **run** | **run** | — | — |
| **Multiview tile** | The grid shows it | **run** at the tile rate (the engine composes the tile; capture is capped by the canvas, not the tile) | may run (`shown`; see §5) | — | — |
| **Link target** (scene or named source) | The Link sends it | **run** at the Link rate (the engine publishes the link target) | may run (conservative; see §5) | — | — |
| **Filter A/B preview** | The A/B pane shows it | **run** | may run (conservative) | — | — |
| **Hidden, audio-monitored** | The user hears it | **stop** | **run** | DXGI/WGC stop video work; MF media **deselects the video stream** so it stops decoding, keeping audio; camera stops its NV12 copy; the last video frame is cleared | next video sample ≤ one source frame interval + decode |
| **Hidden, `keep_running`** | A re-show must be instant | **stop** | **stop** unless also monitored | The source stays alive/device open, but parks video (DXGI waits on the gate, WGC skips CPU/copy, media pauses the reader, camera drops samples before the copy) | DXGI ≤ one acquire interval; WGC the next compose (held picture kept current); media the pause point; camera the next sample |
| **Hidden, neither** | Nothing is using it; the 10 s grace may drop it | **stop** | **stop** | Same as `keep_running`, then `IDLE_GRACE` drops the source entirely | same as above, until dropped |
| **Browser hidden** | Existing per-source idle | **stop** after 1 s unpolled (already) | n/a | `Page.stopScreencast`; frames acked/dropped | next poll / snapshot |
| **Link hidden** | Receiver's C5 idle | **stop** when unpolled (already) | audio continues | receiver idle gate | C5's ≤1 s picture on resume |
| **OBS / FFmpeg fallback hidden** | Transport owns the pipeline | **not gated yet** | not gated | stops only at the 10 s grace | §5 residual |

`keep_running` does not turn video back on. It keeps the **source object** alive; the picture is
reacquired on show.

---

## 2. Engine wiring

- `shown_items_for` is unchanged: it is the "source must run" set and includes audio-only items.
- `video_items_for` is new: the subset drawn by a canvas, studio, transition, Link target,
  multiview tile or filter preview. It deliberately omits the "visible item that may have audio"
  clause.
- `sync_sources_with_video` applies `set_activity` to every cached source on every sync (4 Hz, or
  immediately on a collection/canvas change). The gate is idempotent, so a repeated state costs a
  flag compare.
- A video `false -> true` transition returns `resumed`; the render loop ORs it into
  `visibility_changed`, which disables the static compose skip for that frame. A resumed source
  therefore composes once even if its own `frame_serial` did not move while hidden.
- The 10 s `IDLE_GRACE` and its "needed" rules are untouched. The new gate acts in ≤250 ms; the
  grace is only teardown.

`Source::set_activity` is a default no-op on the trait, so sources whose video and audio cannot be
separated keep working unchanged.

---

## 3. Per-source stop/resume

| Source | Stop | Copy rate hidden | Resume | Stale-frame rule |
|---|---|---|---|---|
| **DXGI display** | The capture thread waits on `ActivityGate::wait_for_video`; releases any held/acquired frame, clears `latest`/`latest_gpu`, resets the "have a picture" rule. The duplication stays open (no device rebuild). | **0** `CopyResource`/s | Woken by `set_activity`; next `AcquireNextFrame` takes a fresh image because `reset_picture` makes the first frame unconditional. ≤ one acquire interval + the 3 ms wait. | Pre-hide frame cleared; the first frame after resume is a real desktop present. |
| **WGC display/window/game** | The session stays open (API delivery continues), but `on_frame` publishes only the newest **held** surface (0 copies), skips the CPU readback and skips the copy fallback. | **0** (counter prints 0) | `latest_gpu` was kept current while hidden; the forced compose after the resume shows it immediately. If only the CPU path is used, the next delivered frame refills it. | The held picture is updated while hidden, so a change during the hide is already in `latest_gpu`; a static window's last picture is the current picture. |
| **MF media** | Hidden + audio-monitored: `SetStreamSelection(video, false)` stops video decoding; audio keeps reading. Hidden + unmonitored: the reader loop waits on the wake condvar and does not call `ReadSample`; no decode, no conversion, no readback. Frames are cleared on resume (unless the file has finished). | **0** GPU/CPU copy/s (no `VideoProcessorBlt`, no staging, no `to_bgra`) | Audio-only: reselect video; the reader continues at the audio position; the next sample republishes. Paused: continue from the pause point. ≤ one source frame interval + decode. | The pre-hide frame is cleared on resume; the first new sample is drawn. An ended file keeps its final picture. |
| **MF camera** | The device/reader stays open; samples are dropped **before** `copy_nv12` (`pacer.reset()`), so no plane copy and no publish. | **0** 3.11 MB copies/s at 1080p | Next sample after the gate reopens; `pacer.reset` accepts it immediately. ≤ one camera frame (~33 ms at 30 fps). | `latest` and the BGRA cache are cleared on hide; the first new sample is current. |
| **Browser** | Existing 1 s unpolled idle (`Page.stopScreencast`). No change. | 0 decode/s while stopped | Next poll restarts the screencast and takes a snapshot. | Chromium repaints on resume. |
| **Colour / image / text / test pattern** | No background work; the engine simply does not poll them when hidden. | 0 | next poll | static/A personal frame. |
| **Link** | Receiver C5 idle (not touched). | 0 capture-side | C5 | receiver's rule. |
| **OBS plugin** | Not gated: the host keeps rendering and sending; the source keeps reading. | 1 copy/frame until the 10 s grace | 10 s grace restarts the source | §5 residual. |
| **FFmpeg fallback** | Not gated: the child keeps decoding and writing BGRA to the pipe. | 1 copy/frame until the 10 s grace | 10 s grace | §5 residual. |
| **In-process plugin** | Not gated (plugin-defined). | plugin-defined | 10 s grace | §5 residual. |

---

## 4. The copy-rate and resume numbers

**Automated (new, runs without hardware):**
`crates/ferrous-capture/src/activity.rs` models a capture thread with a per-millisecond copy counter
and an audio counter, driven by the exact `ActivityGate` the sources use. `cargo test -p
ferrous-capture --lib activity:: -- --nocapture` printed (two runs, 27 and 28 copies in the sample
window):

```
activity gate: 28 copies before hide, 28 after 40 ms hidden, resumed in 1.5021ms; audio ticks 52 -> 79
```

- visible: ~27-28 copies in the sample window (a 1 ms loop);
- audio-only hidden: **0** new copies over 40 ms, audio **+27** ticks;
- video resume: **1.5 ms**;
- hidden/unmonitored: copies and audio both stop (asserted after a 40 ms settle).

This is a synthetic counter, not a real DXGI/WGC copy, but it is the same gate and the same
transition the sources wait on. The full capture lib suite is `119 passed; 0 failed; 11 ignored`.

**Real capture counters (not runnable in this session):**
- DXGI prints `acquired 0/s, published 0/s, copies 0.0/frame, path none` while parked; the copy
  counter is the ring `CopyResource` count.
- WGC prints `delivered N/s, accepted N/s, copies 0.0/frame, path held` while hidden on the held
  path; it still receives frames but does no copy.
- MF media prints `gpu_frames 0/s, readbacks 0/s, path none`; no conversion or readback counter
  moves.
- The camera has no stats line; its hidden cost is the absence of `copy_nv12` (3.11 MB at 1080p).

The WGC held-path 0-copy result from the audit (`accepted 3, held 3, copies 0, held max 2`) still
applies to the held path; this change adds the hidden gate on top, it does not alter that path.
DXGI live behaviour cannot be sampled here (headless/RDP: `DuplicateOutput1` returns
`0x887A0004`).

**Resume bound, stated:**
- Engine decision: applied at the next sync (≤250 ms in the worst case; immediate on a scene,
  visibility or canvas change because those force a sync).
- DXGI: ≤ one acquire interval (16.7 ms at 60, 33.3 ms at 30) + 3 ms.
- WGC: 0 for the held picture (kept current); the first compose tick. CPU path: one delivered frame.
- MF media: ≤ one source frame interval + decode; paused playback resumes at the pause point.
- Camera: ≤ one device frame (33 ms at 30 fps).
- Browser: the existing 1 s idle + snapshot.

---

## 5. Residuals / not fixed here

1. **FFmpeg fallback and OBS transport.** Both own a single video+audio stream (FFmpeg's
   rawvideo pipe, the OBS host's TCP). Dropping video without disturbing audio needs a transport
   change (`-vn` + restart, or a host pause command), not a flag. They stop at the 10 s grace. The
   MF media path (the primary one) and the camera-with-audio fallback's audio are the important
   cases; the FFmpeg camera path is the remaining gap.
2. **Conservative audio for multiview/Link/filter-only sources.** `audio = shown` keeps the audio
   path for a source the engine already keeps running. For a source drawn *only* as a tile/Link/
   preview, that is a small extra decode for media; a second `audio_items_for` set can remove it if
   measured.
3. **Media audio-only video decode on a reader that ignores stream deselection.** If
   `SetStreamSelection(video, false)` fails, the loop still drops video samples before any
   conversion/readback/publication (the fallback gate); the decoder work remains, the copy rate is
   0.
4. **Camera keeps the device open while hidden** and MF still decodes the dropped samples. The copy
   and the publication stop (the expensive part); a full camera close would make a re-show a
   device open.
5. **WGC keeps the capture session delivering while hidden** on the held path. It is 0 copies; the
   cost is the Windows frame handoff, not app memory traffic. Stopping the session would make a
   re-show a session open (and the open/close handle slope is the capture lane's R1 residual).
6. **The 4 Hz sync.** A source hidden by a canvas-use change gets the gate on the same frame
   (`last_sync` is reset); a source changed only by a 250 ms timer can run up to 250 ms longer. The
   video stop is not on a per-frame clock by design; the 10 s grace is unchanged.

---

## 6. Verification status

| Check | Result |
|---|---|
| `cargo check -p ferrous-capture` | **passes** (2026-12-08) |
| `cargo test -p ferrous-capture --lib` | **119 passed, 0 failed, 11 ignored** |
| `activity::hidden_source_stops_video_while_audio_only_keeps_audio` | **passes**; 0 copies hidden, audio kept, resume 1.5 ms |
| `activity::a_resume_bumps_the_generation_and_waiters_wake` | **passes** |
| `cargo check -p ferrous-engine` | **passes** |
| `cargo test -p ferrous-engine --lib` | **168 passed, 0 failed** (includes the two new activity/`sync_sources` tests) |
| `cargo test -p ferrous-engine --test handle_cycles` | **passes by default: 1 ignored** (R4 residual is manual-only, see below) |
| manual `--ignored` handle run | **passes**: +95 over 50 cycles (**+1.900/cycle**), allowed **2.0/cycle + 2**; threads +0 |
| `cargo test -p ferrous-engine` (all targets) | **blocked by another lane's `tests/record_e2e.rs:1100`** (5-tuple vs 2-tuple audio-monitor shape). My files compile; this is not my test. |
| DXGI/WGC live copy counters | **not sampled**: headless/RDP (DXGI unsupported, WGC 4 frames/60 s). |

The code changes are:
- `crates/ferrous-capture/src/activity.rs` (new gate + tests)
- `crates/ferrous-capture/src/lib.rs` (module, `SourceActivity`, `Source::set_activity`)
- `crates/ferrous-capture/src/dxgi.rs` (park/resume, clear, reset picture)
- `crates/ferrous-capture/src/wgc.rs` (hidden held-only path, clear CPU)
- `crates/ferrous-capture/src/mfcam.rs` (drop before NV12 copy, clear)
- `crates/ferrous-capture/src/mfmedia.rs` (pause or deselect video, clear)
- `crates/ferrous-engine/src/lib.rs` (`video_items_for`, `source_activity`, activity apply,
  forced resume compose, `CachedSource.activity`, tests)
- `crates/ferrous-engine/tests/handle_cycles.rs` (R4 allowance, separate task)

No change in `app/`, `ferrous-render`, `ferrous-output`, `ferrous-audio`, `ferrous-link`.

---

## 7. The idle hand-back of the CPU read-back pool (2026-12-09, AUDIT-SUMMARY #25b)

The gate above stops the *work*; this stops the *memory*. A source that reads pictures back to the
CPU owns a `ferrous_core::FramePool` of up to six BGRA pictures plus a staging texture — **58.1 MB at
1080p, 103.2 MB at 1440p, 232.3 MB at 4K per source** — and used to hold all of it for the life of
the source, whether or not anything was captured.

* **Owner and signal.** The pool belongs to the capture worker (`Readback` in `dxgi.rs` and `wgc.rs`;
  the WGC HDR branch's tone-map pool too). Its idle signal is its own last read-back, recorded in
  `crate::pool::CpuPool::take`.
* **The edge.** `crate::pool::IDLE_AFTER` = 1 s, the same threshold the Link receiver's pools use.
  It is checked on every capture tick (DXGI always ticks, including acquire timeouts), on every frame
  callback (WGC), and — because a still or minimized window delivers **no frame at all** — on a 500 ms
  thread timer the WGC capture thread owns (`SetTimer`; WM_TIMER only fires when the queue is empty).
* **Trim, not destroy.** One picture is kept, so the first frame after the pause reuses it and
  allocates nothing; the staging texture is kept (it is the mechanism, one picture). Nothing about
  the session, the device or the source object changes: no restart, no new duplication.
* **Visibility.** The stats line gains `cpu pool N pics / X MB` and, once anything has been given
  back, `idle released N pics (X MB) in N` (`FERROUS_CAPTURE_STATS=1`). The same numbers are on the
  source for the tests (`cpu_pool()`).

Measured with the new `#[ignore]` hardware tests (WGC window source at 1920×1080 and 2560×1440,
`FERROUS_CAPTURE_STATS=1`, 60 s at the edge, the engine's 5-picture consumer modelled):

| | 1080p | 1440p |
|---|---|---|
| pool + staging, warm | **58.1 MB** (6 pics + staging) | **103.2 MB** (6 + staging) |
| pool + staging, 60 s idle | **16.6 MB** (1 + staging) | **29.5 MB** (1 + staging) |
| released (exact) | **41.5 MB** (5 pics) | **73.7 MB** (5 pics) |
| process private bytes | **175.6 → 134.2 MB** | **221.8 → 147.8 MB** |
| resume to the first frame | 0.0–13.5 ms | 6.0–9.5 ms |
| static window, no frames at all | 58.1 → 16.6 MB, resume 9.2 ms | — |

Before the edge the pool is untouched (400 ms hidden: still six pictures — the old behaviour).
The resumed picture is the window's *current* content, every pixel below the animation strip, so the
recycled buffer is fully rewritten and no stale row can show; the capture thread id is unchanged and
`delivered == accepted` (no dropped picture). DXGI desktop duplication cannot be sampled on this box
(`0x887A0004`), so the DXGI half is the same `CpuPool` measured through WGC, and its test skips with
that reason. The pool's own bytes are exact; private bytes also carry the allocator's own variance.
