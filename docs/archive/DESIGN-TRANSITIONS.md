# Design: scene transitions on the GPU

**Status:** design note, no code changed. Written against the working tree at HEAD `44e382c` (the engine
file was being edited concurrently for M2; line numbers are from that tree, and the symbol names in each
sentence are the stable anchor if a line has drifted).
**Scope:** where a transition lives in the compositor, the transition types worth doing first, how the
render loop drives progress, audio, the FFI/Qt shape, and device loss mid-transition.
**Read with:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) §6/§7,
[`GPU-BUDGET.md`](../GPU-BUDGET.md), [`DEVICE-OWNERSHIP.md`](../DEVICE-OWNERSHIP.md),
[`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md).

---

## 1. What exists today (verified in this tree)

### 1.1 The model already has every transition OBS has

`ferrous_core::scene::TransitionKind` (`crates/ferrous-core/src/scene.rs:883-923`) covers `Cut`,
`Fade`, `FadeToColor`, `Swipe`, `Slide`, `Stinger { path, cut_point_ms }`,
`Matte { path, layout, invert }` and `Luma { wipe, image, softness, invert }`; a `Transition` is
`{ kind, duration_ms }` (`:996-1008`). It is set per collection (`SceneCollection::transition`,
`:1011-1021`, default **Fade / 300 ms** via `:996-1008`, `:1029`) and optionally per scene (`Scene::transition: Option<Transition>`,
`:802`). The collection JSON therefore already carries a transition, and
`ferrous_engine_collection_json` returns it.

### 1.2 The engine already plays it, on every program change

The render loop keeps `last_program: Option<(usize, Arc<SceneCollection>)>` and, when the program index
changes, starts an `ActiveTransition { from, cfg, start, stinger }` using
`scenes[current].transition` if set, else `scenes.transition`; `Cut` and `duration_ms == 0` skip it
(`crates/ferrous-engine/src/lib.rs:3856-3905`). A `Stinger`/`Matte` video is opened **inline on the
render thread** at that moment (`lib.rs:3870-3901`, `create_source(Media { hw_decode: true })`), so a
stinger start blocks the render thread while the media source initialises.

> **Correction to the task premise.** "The shell has cuts only" is not what the code does. The Qt
> shell's scene click goes to `ferrous_scene_set_current` (`ui-qt/ScenesPanel.qml:71-79` →
> `ui-qt/enginebridge.cpp:2115-2125` → `crates/ferrous-ffi/src/scenes.rs:396-432`), which only writes
> `collection.current`; the engine then starts the collection's transition — **Fade / 300 ms** unless the
> saved collection says `cut`. What the Qt shell actually lacks is (a) any way to *choose* the
> transition, (b) a studio trigger, and (c) a transition path that does not cost a second full compose
> plus a CPU blend. `docs/REMOTE-PROTOCOL.md:501` ("an immediate cut") contradicts this code path and
> should be corrected with a pixel test (see §11, AC-6). I did not run the shell to see the fade; this is
> a code-path reading of the three files above.

### 1.3 The blend is a CPU frame copy

Per frame while `transition.is_some()`:

1. the incoming scene is composed normally (`lib.rs:4236-4243`);
2. the outgoing scene is composed again from `ActiveTransition::from` (`lib.rs:4276-4277`);
3. `ferrous_render::transitions::apply` (or `matte_mix`/`luma_mix`) blends the two **BGRA buffers on the
   CPU** (`crates/ferrous-render/src/transitions.rs:17-27`, `79-121`, `181-215`, `221-256`), allocating a
   full canvas per frame (`transitions.rs:19-20`) and running rayon over it;
4. for a stinger/matte the blended frame is uploaded and composed again as a layer under the stinger
   video (`lib.rs:4278-4355`); when encoding, the blended frame is re-composed once more so the GPU
   encoders get it (`lib.rs:4363-4371`).

Progress is wall-clock: `p = start.elapsed() / duration_ms` (`lib.rs:4263-4265`), independent of the
video clock and of dropped frames.

### 1.4 What a transition switches off (the cost)

While a transition runs the loop deliberately leaves the fast paths:

| Fast path | Why it is off | Where |
|---|---|---|
| Pipelined read-back | the CPU blend needs *this* frame now | `lib.rs:3912-3914`, `4006` |
| Damage tiles (B3) | the CPU blend sees both pictures | `gpu.rs:1005-1009`, `4127-4132` |
| Fused NV12 output scale (P1-1) | the outputs get the blended canvas, not `to` | `lib.rs:3986-3989` |
| GPU preview publishing | the texture holds `to`, not the blend | `lib.rs:4633` |

So a transition is: **2 composes + 2 BGRA read-backs** (one per scene compose) **+ a full-frame CPU
blend + 1 upload per frame**, and a third compose when an encoder consumes the blend. The render thread
waits on the GPU for both read-backs every frame (`compose_into`, `ferrous-render/src/lib.rs:563-567`,
because pipelining is off), and the preview falls back to the CPU down-scale path
(`lib.rs:4645-4649`). The vertical canvas blends the same way (`lib.rs:4442-4461`).
`GPU-BUDGET.md:106` classifies the *GPU* replacement (P1-7) as needs-proof/rejected; it does not bless
the current CPU path, which breaks three §7 invariants (§10).

### 1.5 FFI and Qt

There is **no transition export**: `crates/ferrous-ffi/include/ferrous.h` has no `ferrous_transition_*`
and no program-scene-with-transition call. The only control points are the whole-collection JSON
(`ferrous_engine_set_collection`) and `ferrous_scene_set_current` (which cannot express a transition).
The Qt shell has no transition UI at all (`docs/QT-UI-INVENTORY.md:71`), and the remote `transition`
host op is refused (`ui-qt/remotebridge.cpp:1279-1285`); `TriggerStudioModeTransition` never gets that
far because the dispatcher's studio gate answers 506 first (`crates/ferrous-remote-dispatch/src/dispatch.rs:217-220`).

---

## 2. What OBS does

From the audit in the brief (§Appendix A, `frontend/OBSBasic_Preview.cpp`, `libobs/obs-transitions`,
`libobs/obs-scene.c`), summarised here; **not re-verified in this repository** (no OBS checkout is
vendored):

- A transition is a *source* with `start`/`render`/`stop` callbacks and a progress value; `obs_scene`
  renders the incoming scene into one texrender and the outgoing scene into another, and the transition
  shader samples both in a final pass into the program target. Nothing returns to the CPU.
- The frontend drives progress from the video frame clock (`obs_transition_start` + `tick`), so a
  transition is a fixed number of output frames, not a wall-clock animation.
- OBS does **not** crossfade audio in a transition: audio follows source activation
  (`obs_source_activate`), and a scene switch changes which sources are active. Stinger audio exists
  only because a stinger plugin adds its own media source.
- Types OBS ships: cut, fade, fade-to-colour, swipe, slide, luma wipe, stinger, track matte.

Two consequences for us: (1) the reference implementation is two scene renders + one mix pass, which is
*cheaper* than our CPU blend, and (2) "audio crossfade" is **not** an OBS parity requirement — it is a
quality decision we get to make.

---

## 3. Where a transition sits in the compositor

### 3.1 The shape

A transition is a **third compose target** in the program compositor, not a CPU frame operation:

```
frame N:  compose(from, A)                 # outgoing scene -> texture A (canvas size)
          compose(to,   B)                 # incoming scene -> texture B (canvas size)
          mix(A, B, program)               # full-screen pass, progress uniform
  (stinger) draw(from|to by cut point) + overlay(stinger frame with alpha) -> program
```

`mix` is one fragment pass sampling A and B with `(kind, progress, direction, softness, invert)`;
`fade` is `lerp(A,B,p)`, `slide/swipe` sample A and B with a translated uv, `luma/matte` sample a mask
texture. The uniform set is the same `scene_transition` uniform OBS uses, so a user's `.luma`/`.png`
maps work unchanged — `transitions.rs::luma_map` already generates/caches the built-in wipes at canvas
size (`transitions.rs:258-309`) and can upload that cache as a texture the first time a wipe is used.

Two variants, both valid:

| Variant | Passes per frame | VRAM | Notes |
|---|---|---|---|
| **A. Two textures + mix** (recommended) | 2 composes + 1 mix | +1 canvas texture (A) | All kinds uniform; layer shaders untouched; CPU fallback keeps the current code |
| B. "Second scene over the first" | 2 composes (second one masked) | 0 extra | Needs a mask variant of the layer shader and per-layer alpha for every wipe kind; no blending between the two scenes' items; not worth it |

Recommend **A**. It costs exactly the fill of one full-canvas pass and one canvas texture, and removes:
two frame read-backs (one per scene compose), one CPU frame allocation + blend, one upload, and one
re-composition for the encoders. At 4K that is ~66 MB/frame of read-back and ~33 MB/frame of CPU writes
removed for ~33 MB/frame of GPU fill added; at 1080p the same ratio. **This is the GPU-BUDGET
"removes more than it adds" case, but it is a new pass and must be measured (§11) and decided by the
owner before merge.**

The program target is the shared-preview ring slot when the ring is live, so the mix writes straight
into the texture Qt samples — no extra hand-off and no change to the ring protocol
(`crates/ferrous-render/src/shared.rs:538-599`).

### 3.2 Order of work

Phase 1 (parity-critical):

1. **Fade** — the collection default; one `lerp` and the progress uniform.
2. **Slide / Swipe** — same shader, uv translation; prove the transform parity against
   `transitions.rs:30-76` (`slide` moves both pictures, `swipe` only the incoming).
3. **Stinger video** — an overlaid frame with alpha after the cut point. Two parts:
   - **preload**: the media source must be created off the render thread, like `sync_sources` does
     (`lib.rs:6092-6097`), and cached by path. Today it is created inline (`lib.rs:3878`) — a real
     render-thread block and a §7 violation.
   - **alpha**: the stinger frame is composed as an ordinary layer over the mix (as today,
     `lib.rs:4297-4307`), so a frame with an alpha channel blends for free. Whether the media source
     actually delivers alpha is **unverified**: the media path (`ferrous-capture` `mfmedia.rs`,
     `ffsource.rs`) has no alpha/WebM-VP9-alpha handling in this tree, so a `.webm` stinger may arrive
     opaque. Either add the alpha plane to the media source's contract (check it with a known
     transparent file first) or document that stingers must be matte/keyed (the `Matte` kind already
     solves that case). Do not assume alpha; test it before promising it.

Phase 2: `luma` (mask texture), `matte` (`split_matte` + the mask). `fade_to_color` comes free with the
mix (it is a lerp against a solid), so it ships in phase 1. Phase 3: per-scene transitions and item
show/hide transitions (`ItemTransition`, `scene.rs:622-624`) — both already model-side; they need the
same mix pass, not new UI.

---

## 4. How the render loop drives progress without blocking

Rules:

1. **Frame-clock progress, not wall clock.** `progress = (frame_no - first_frame) as f32 /
   duration_frames`, where `duration_frames = round(duration_ms * fps / 1000).max(1)`. The transition
   ends on exactly that frame. This matches OBS, makes the transition duration true in the output
   timeline, and means a 200 ms stall does not eat part of the blend (today the wall clock keeps
   running through a stall, so the transition gets fewer frames or is cut short: `lib.rs:4265`).
2. **No CPU read-back while the mix pass exists.** The loop keeps `program_pipelined` on during a
   transition (`lib.rs:3912-3914` becomes `transition.is_none() || transition_on_gpu`), so the render
   thread never waits on the mix. If an output needs BGRA, the normal pipelined read-back covers it.
3. **Damage stays off; the B4 prefix is neutralised for the duration.** `set_transition_active(true)`
   keeps its current meaning (`gpu.rs:1005-1009`). The static prefix is keyed on the previous frame's
   layers (`gpu.rs:4215-4249`), so alternating two scenes gives it nothing to reuse and both composes
   are full — that is the cost priced in §3.1, and the same cost OBS pays. Do not try to "fix" it by
   caching both scenes' prefixes in the same slot; that would need two prefix caches.
4. **The NV12 fuse may stay on.** With the mix writing the program target, the NV12 pass can run on the
   *blended* target exactly as on a normal frame, so `nv12_fuse` no longer needs
   `transition.is_none()` (`lib.rs:3989`). Verify `Nv12Plan::Scaled` writes the same pixels as the
   canvas path during a transition.
5. **Idle stays idle.** A transition is a reason to compose (`main_reasons`, `lib.rs:4091-4105`); when it
   ends, `force_next_draw` publishes the finished scene once (`lib.rs:4267-4272`) and the memo takes
   over again.
6. **No new queue.** The mix is recorded into the frame's existing submit; the ring fence already covers
   "the consumer may sample this slot" (`shared.rs:540-577`). No per-transition channel, no thread.

### 4.1 The transition state (needed by the UI and the remote host)

Publish a small snapshot from the render thread, one mutex-guarded struct like `EngineStatus`:

```rust
pub struct TransitionState {
    pub active: bool,
    pub from: usize, pub to: usize,
    pub kind: &'static str,
    pub frame: u64, pub duration_frames: u32,
    pub progress: f32,
    pub aborted: Option<&'static str>, // "device-lost", "source-failed"
}
```

Polled, never awaited; `aborted` is how §8 reaches the UI.

---

## 5. Audio

### 5.1 What exists

Every audio-producing source gets its own mixer channel `source-{id}` (`lib.rs:6069-6078`,
`ferrous-audio/src/lib.rs:386-404`). During a transition both scenes' sources are kept alive and
running (`shown_items_for(..., transition.from, ...)`, `lib.rs:3843-3851`), so for the transition's
duration the mixer sums **both** scenes' audio. Nothing fades: a scene switch that drops a source cuts
its audio at the frame boundary (a click risk on any non-zero-crossing cut) and a source that only
exists in the incoming scene starts at full gain.

### 5.2 Proposed

- Add `transition_gain` to `AudioChannel`: an `AtomicU32` (f32 bits) multiplier applied after the fader
  and before the meter, composing with `duck` and solo (`ferrous-audio/src/lib.rs:141-215`). The audio
  callback only does one atomic load and a multiply — no lock, no allocation, no log.
- The render thread sets it once per transition frame (not per audio callback) from the same
  frame-clock progress:
  - item in `from` only → `1 - p`;
  - item in `to` only → `p`;
  - item in both (same id) → `1`;
  - `cut` → no ramp at all (`1`/`0` immediately).
- No ramp for sources with no audio and no ramp for the desktop/application channels (they are not
  scene-scoped).
- A 5 ms smoothing on the **final** jump (transition abort, device loss, `cut`) so a hard cut cannot
  click; the ramp itself is already smooth over ≥ 1 frame.
- Reset every `transition_gain` to `1` when no transition is active, so a failed transition cannot leave
  a channel silent (the classic "scene 2 is muted forever" bug).

This is a **product decision**, not OBS parity: OBS has no audio crossfade. Recommendation: on by
default for transitions ≥ 150 ms, exposed as `Transition.audio_fade` (serde default `true`, additive) so
it can be turned off without a new ABI version. It must not touch `volume`, `muted` or solo, and the
mixer UI's fader must not jump during a transition (the meters may follow the fade; that is the point).

---

## 6. FFI

### 6.1 Missing exports (nothing to reuse)

| Need | Status |
|---|---|
| set the program scene *with* a transition | missing; `ferrous_scene_set_current` writes `current` only (`crates/ferrous-ffi/src/scenes.rs:403-432`) |
| read transition progress / result | missing |
| transition events | missing (`EngineEvent` has only `Info`/`Error`; `crates/ferrous-ffi/src/events.rs` reserves no transition kind) |
| set the collection transition without rewriting the collection | missing (only whole-collection JSON) |

### 6.2 Proposed additions (additive, `struct_size`-guarded, no ABI bump)

The program-switch call is the `set_program_scene(transition)` this design needs; the C name follows the
header's existing `ferrous_scene_*` family.

```c
/* Program switch with an explicit transition.
   transition_json: NULL -> the collection's transition; otherwise
   {"kind":"fade","duration_ms":300} / {"kind":"cut"} / {"kind":"slide","direction":"left"} /
   {"kind":"stinger","path":"...","cut_point_ms":800} / {"kind":"luma","wipe":"clock",
   "softness":0.1,"invert":false}. Unknown kinds/fields are FERROUS_E_INVALID with a message. */
FerrousCode ferrous_scene_set_program(struct FerrousEngine *handle, uint32_t index,
                                      const char *transition_json);

/* 1 when a transition is playing, plus the snapshot above. Cheap, pollable at the event rate. */
FerrousCode ferrous_transition_state_json(struct FerrousEngine *handle, char **out);

#define FERROUS_EV_TRANSITION_STARTED 13
#define FERROUS_EV_TRANSITION_FINISHED 14 /* payload: {"aborted":null|"device-lost"|...} */
```

`ferrous_scene_set_current(index)` stays as `set_program(index, NULL)` so the remote host and older
shells keep working. The transition JSON is validated by the FFI (the same serde model), never by the
render thread.

`EngineEvent` gains `TransitionStarted/Finished`, mapped 1:1 to the new kinds, exactly like
`OutputStarted` is mapped today (`crates/ferrous-ffi/src/events.rs:175-204`).

---

## 7. Qt UI

- **Controls dock**, under Studio Mode (`ui-qt/ControlsPanel.qml`): a `Transition` row with kind combo,
  duration spin (0–5000 ms), and the kind-specific options (direction, colour, stinger path, luma
  wipe/softness/invert). Writes the collection transition through a new
  `engineBridge.setCollectionTransition(json)` (a patched whole-collection set, the same path vertical
  Apply uses) or the new `set_program` call for a one-off.
- **Scenes panel**: a scene click calls `setActiveScene` today (`ScenesPanel.qml:77`). With
  `ferrous_scene_set_program` it passes the current transition, so the picker applies to the next click.
  No change to the click itself.
- **Preview dock**: a 2 px progress bar under the video, driven by `ferrous_transition_state_json` at
  the event poll (30 Hz) — not a per-frame QML timer; it must not add paints when idle. The shared
  texture already shows the blend, so no second preview path is needed.
- **Studio mode**: the "Transition" button is the same call with `preview_scene` as the index
  (see [`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md)).
- **Remote**: `TriggerStudioModeTransition` finally becomes reachable; the `transition` host op stops
  being a 205 (`ui-qt/remotebridge.cpp:1279-1285`).

---

## 8. Device loss mid-transition

What the tree does today on a loss: the loop stops all GPU work, rebuilds both compositors between
frames, bumps the epoch, restarts outputs and continues (`lib.rs:3656-3720`, `DEVICE-OWNERSHIP.md:92-130`).
A transition is a loop-local `Option<ActiveTransition>` and is **not** cleared, so after the rebuild the
loop would keep composing `from` (a scene whose cached source frames may belong to the dead device;
`compose_nested` then asks the source for a CPU frame, `lib.rs:5611-5616`, which a GPU-only source may not
produce) and keep using a stinger source whose frames were created on the old LUID.

Proposed rule (design, not code):

1. On the first lost frame, **abort** the transition: `transition = None`, publish
   `TransitionState { active: false, aborted: "device-lost" }` and `FERROUS_EV_TRANSITION_FINISHED`,
   and leave the program on the incoming scene. Rationale: the mix's `from` texture died with the
   device, the stinger decoder is untrusted, and a half-faded picture is worse than a cut.
2. Keep the last composed frame on screen; the shared ring is retired, not freed, and Qt keeps its
   lease until it re-acquires the new generation (`shared.rs:72-110`, `enginepreviewsource.cpp:141-197`).
   The UI therefore sees the pre-loss frame, then the program picture — no black flash.
3. Drop the stinger source; preload it again only when the next transition starts (off-thread, §3.2).
4. Audio: jump every `transition_gain` to its target with the 5 ms smoothing; never leave a channel at a
   partial gain.
5. Never replay the aborted transition automatically. The owner may re-trigger it; the engine must not
   invent a second switch.
6. If recovery ends in the CPU compositor (`gpu_cpu_fallback`), transitions still work — the existing
   CPU blend path is the fallback (§9) — but they must be selected per frame, not once at start.

Acceptance for this path is in §10 (AC-5).

---

## 9. Fallbacks

- **CPU compositor**: keep `transitions::apply` exactly as it is. The loop chooses `mix_gpu` vs
  `apply` from `compositor.is_gpu()` per transition frame, not at start, so a rebuild mid-transition
  lands on the CPU path rather than a dead GPU one.
- **Compositor without the mix pipeline** (e.g. a driver/PSO failure at first use): catch the
  pipeline-creation error, log once, and use the CPU path for that transition; the next transition
  retries. Never fail the frame.
- **Vertical canvas**: the same mix into the vertical compositor's target, with the vertical canvas's
  own progress (already wired at `lib.rs:4442-4461`).

---

## 10. Invariants and what would violate them

| §7 invariant | How this design keeps it | What would violate it |
|---|---|---|
| Render thread never blocks | mix is one recorded pass; no read-back; stinger preload is off-thread | inline `create_source` (today), `compose_into` on either side, waiting for the stinger's first frame |
| Bounded queues | nothing new queued; state is a single snapshot | a per-frame transition job queue |
| Fences, not sleeps | the ring slot's signal/free pair already brackets the mix | a sleep to "let the GPU finish" before the next compose |
| Read back only what is needed | BGRA only when an output/vcam needs it, as today | reading back the blend to feed the preview when the ring is live |
| Idle stays idle | transition is a `main_reason`; memo resumes at the end | keeping `force_next_draw` on after the transition |
| GPU preview stays on the GPU | mix writes into the ring slot | reverting the preview to the CPU path during a transition (today, `lib.rs:4633`) |
| Same-LUID encoder | mix is on the compositor's device; encoders attach to the canvas | a second device for the transition textures |
| CPU fallback still matches | per-frame `is_gpu()` choice, same `apply()` code | a GPU-only transition path with no parity test |
| One composition feeds all outputs | the mix result is the program picture for every output | composing `to` separately for encoders (today, `lib.rs:4363-4371`) |
| Capture copies only accepted frames | untouched | — |

---

## 11. Acceptance test

**AC-1 — visual parity (automated).** New test in `ferrous-render`: for every `TransitionKind`, render
`mix(A,B,p)` on the GPU and `apply(kind,A,B,p)` on the CPU for p ∈ {0, 0.25, 0.5, 0.75, 1} at 640×360
and 1920×1080. Assert max channel difference ≤ 1 for fade/fade-to-colour (rounding order may differ by
1 LSB), and for slide/swipe that the edge is within 1 px of the CPU reference. Luma/matte compare
against the cached map (`transitions.rs:271-309`) with max diff ≤ 1.

**AC-2 — no read-back, pipelining on (counter test).** `render_bench` gains a `transition` scene.
During the transition `PipelineCounters.readbacks` must not increase (unless the scene has an FFmpeg
output), `pipe_frames`/passes show 1 mix pass per frame, and `lagged_frames == 0` at 60 fps for
1080p and 4K canvases.

**AC-3 — frame-clock duration.** A 1000 ms transition at 60 fps is active for exactly 60 frames
(±1 for the start frame), at 30 fps for 30; a forced 200 ms stall in the middle does not extend the
frame count (`FERROUS_PERF_LOG` + `transition_state_json.frame`).

**AC-4 — audio.** `cargo test -p ferrous-audio` gains a ramp test; `ferrous-engine` gains a test that a
scene switch ramps `source-{id}` gains 1→0 and 0→1 and restores 1 afterwards. Manual: a 1 kHz tone on
each scene, a 300 ms fade, no click (record the output and check max sample-to-sample delta at the
switch is below the ramp's own maximum step).

**AC-5 — device loss.** `FERROUS_FORCE_DEVICE_LOSS` on the middle frame of a transition, 10 cycles: no
panic, `TransitionState.aborted == "device-lost"` for that cycle, the next switch transitions again,
epoch +1 per cycle, VRAM back to baseline ±2 % (`tools/gpu-probe.ps1`), and the preview re-opens a new
generation each time.

**AC-6 — the Qt shell actually shows the collection transition.** With the collection at
`{"kind":"fade","duration_ms":300}`, a scene click in the Qt shell must produce a blended frame (shared
ring) for ~300 ms; with `{"kind":"cut"}` no blend. This also settles the `REMOTE-PROTOCOL.md:501` claim.

**Measurement protocol** (GPU-BUDGET §3, four states, 60 s): idle preview on/off, a typical scene, and
the same scene with a 1 s fade every 10 s; record per-engine 3D/Copy %, VRAM, frame time and missed
frames before/after. Put the table in the PR.

---

## 12. Effort (agent-hours, estimate)

| Work package | Hours | Notes |
|---|---|---|
| Mix pass + uniform/PSO + bind groups in `gpu.rs` | 14–18 | fade, slide/swipe, fade-to-colour in one shader |
| Engine wiring: frame-clock progress, per-frame GPU/CPU choice, remove the extra encoder compose | 10–14 | touches `lib.rs` 3881/3955/4006/4332 |
| Stinger preload + cache + alpha layer + off-thread start | 10–14 | the biggest correctness win |
| Luma/matte mask upload + cache reuse | 8–10 | reuses `luma_map` |
| Audio `transition_gain` (audio + engine + tests) | 10–14 | includes the smoothing and the reset rule |
| FFI: `set_program`, state JSON, 2 events, header, ABI tests | 6–8 | additive |
| Qt: transition picker, progress bar, scene click, studio button | 10–14 | `ControlsPanel.qml`, `ScenesPanel.qml`, `PreviewPanel.qml` |
| Device-loss abort + fallback + tests | 5–7 | |
| Parity/bench/audio/device-loss tests and the measurement table | 10–14 | AC-1..AC-6 |
| **Total** | **83–113** | ~2.5–3 agent-weeks at 35 h |

Against the parity matrix: its S-08 (20–32 h) is the transition picker and storage only; it does not
count the GPU mix pass, the stinger preload, the audio ramp, the device-loss path or the measurements
that dominate this total. S-08 is the first slice of this design, not a different plan.

Deferred, not counted: item show/hide transitions on the GPU, HDR/10-bit, per-scene transition UI
polish, transition preview thumbnails.

---

## 13. Open questions

1. **Owner decision required:** is a GPU transition pass approved under `GPU-BUDGET.md`? The design
   removes a read-back, a CPU frame write and a re-compose and adds one full-canvas fill pass; that is
   the "removes more than it adds" exception, and it needs the §11 table. If rejected, the fallback is
   "keep the CPU blend, remove allocations, and keep pipelining on by blending the *previous* frame"
   (cheaper, one frame of extra transition latency) — decide before starting.
2. Does the mix need to run in the **vertical** compositor too, or may the vertical canvas cut during a
   transition? Today it blends (`lib.rs:4442-4461`); a second mix pass per frame at 1080×1920 is real.
3. Stinger audio: `create_source` is called with `audio: None` (`lib.rs:3886`), so a stinger video with
   audio is silent today. Is stinger audio in scope? (OBS gets it from the plugin's own media source.)
4. Does the stinger's `cut_point_ms` define the audio switch point too? (Proposal: yes, audio follows
   the cut, the visual mix follows the progress.)
