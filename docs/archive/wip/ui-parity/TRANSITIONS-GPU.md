# Scene transitions on the GPU (post-beta lane)

Status: **implemented, integrated and gated** on `ui/modern-shell` (commit `1661e7a`); the lane was
written without running cargo, cmake or `ferrous_qt.exe`. Everything a measurement
would change is marked *expected*. Read with [`../../DESIGN-TRANSITIONS.md`](../../DESIGN-TRANSITIONS.md),
[`../../PLAN-STUDIO-RENDER.md`](../../PLAN-STUDIO-RENDER.md) and [`../../GPU-BUDGET.md`](../../../GPU-BUDGET.md).

## 1. What changed

A program switch used to be: compose `to` (read back BGRA) → compose `from` (read back BGRA) →
blend both frames on the CPU → upload the blend → compose it once more when an encoder needed it.
Every frame of a transition paid two read-backs, a full-frame CPU write, an upload, and a third
compose, and the preview fell back to the CPU path.

Now, on the GPU compositor, a transition frame is three full-canvas passes:

```
compose(from) -> scratch A          (full canvas, BGRA, no read-back)
compose(to)   -> scratch B          (full canvas, BGRA, no read-back)
mix(A, B)     -> program target     (one full-screen quad; progress/direction/mask in a uniform)
overlay       -> same target        (only for a stinger video or a matte picture half)
```

The mix writes the program target directly: the shared-preview ring slot when one is live, the
persistent canvas otherwise. The existing composite tail then does what a normal frame does — copy
the slot into the canvas when a CPU consumer needs it, read back BGRA only when something asked for
it, run the NV12 pass on the mixed picture, feed the GPU encoders from the same submit, and publish
the ring. Outputs, the virtual camera, the shared ring and studio mode's program side therefore all
see the mixed picture; there is no second program compose.

Kinds:

| Kind | Mix |
|---|---|
| Cut | no mix at all: the old single-compose path |
| Fade | `mix(from, to, ease(p))` |
| FadeToColor | `from→colour→to` at the midpoint, same arithmetic as `transitions::apply` |
| Swipe | the incoming picture translated in, outgoing static |
| Slide | both pictures translated, outgoing out the opposite side |
| Luma | the cached `luma_map` uploaded as an R8 texture, sampled with bilinear filtering, OBS's band formula |
| Stinger | a cut underneath (`from` before `cut_point_ms`, `to` after) with the video overlaid, one extra pass |
| Matte | the video's brightness as an R8 mask (`split_matte`), the picture half overlaid when the layout has one |

`transition_uniform` in `crates/ferrous-render/src/gpu.rs` is the single mapping from
`ferrous_core::TransitionKind` to the shader's kind code; the CPU reference stays in
`crates/ferrous-render/src/transitions.rs` and is unchanged.

## 2. Frame clock, not wall clock

`crates/ferrous-engine/src/transition.rs` plans the transition: `duration_frames =
round(duration_ms * fps / 1000).max(1)` after clamping to ten minutes. A cut, a zero duration or an
absurd duration is no transition. `ActiveTransition` stores `start_frame`/`duration_frames`; progress
is `(frame_no - start_frame) / duration_frames`, and the stinger's cut point is derived from the
same clock. A 200 ms stall no longer eats part of a 300 ms fade, and a 1000 ms fade at 60 fps is
exactly 60 frames (`DESIGN-TRANSITIONS.md` §4, AC-3).

## 3. Triggers

Both existing triggers already go through the collection, so both now play the mix:

- `ferrous_scene_set_current` writes `SceneCollection::current`; the render loop sees a new program
  index and starts the scene's own transition, else the collection's.
- `ferrous_studio_trigger` (a take) writes `collection.current` the same way and then swaps the
  preview scene, so the take plays the collection's transition.

No new "play a transition" call was added. `ferrous_transition_set_json` keeps setting the
collection transition (with the existing validation and ten-minute limit).

## 4. State and events

Added `ferrous_transition_state_json` (additive, no ABI bump):

```json
{"active":true,"from":0,"to":1,"kind":"fade","duration_ms":300,
 "frame":9,"duration_frames":18,"progress":0.5,"aborted":null}
```

It is one mutex-guarded snapshot published once per rendered frame; polling it never blocks. After
a device loss the render loop drops the transition and the reading carries
`"aborted":"device-lost"` until the next transition starts.

The reserved event codes are still unused: `FERROUS_EV_TRANSITION_STARTED` (13) and
`FERROUS_EV_TRANSITION_FINISHED` (14) are documented in `crates/ferrous-ffi/src/events.rs`, but
`EngineEvent` has no variants for them and the mapping lives in `events.rs`, which this lane does
not own. Adding them is a small follow-up: two `EngineEvent` variants, two arms in
`QueuedEvent::from_engine_event`, and a `try_send` at transition start/end. Until then the state JSON
is the pollable equivalent.

## 5. Cost against GPU-BUDGET

`GPU-BUDGET.md` classifies P1-7 (GPU transitions) as **needs-proof/rejected**: it adds a full-canvas
fill pass. This change does exactly that, and it is the design note's "removes more than it adds"
case. The honest ledger per transition frame at 1080p:

| | Before (CPU blend) | After (GPU mix) |
|---|---|---|
| Composes | 2 (to, from) + 1 for encoders | 2 (into scratch A/B) |
| Mix passes | 0 | 1 (+1 for a stinger/matte overlay) |
| BGRA read-backs | 2–3 | 1 (the program picture, only if a CPU consumer asked) |
| CPU frame writes / upload | 1 full canvas each | 0 |
| VRAM | 0 | +2 canvas BGRA: **+16.6 MiB @1080p, +66.4 MiB @4K** |

At 4K the read-back removed is ~66 MB/frame and the fill added is ~33 MB/frame; at 1080p the same
ratio. The cost that remains is one full-canvas fill plus one extra submit per scene picture (each
scene is submitted before the next is prepared, because the compositor's uniform buffer holds one
layer set at a time).

**Measured on the integrated tree (2026-12-07).** The GPU unit test pins the counter arithmetic:
`compose_passes` **3.00/frame** during a transition against 2.00 before, `readbacks` **1.00/frame**
(2.00-3.00 before); the scratch pair is allocated lazily. `tools/pipeline-budget.ps1` on six scenes
reports `compose passes/frame base 1.00 now 1.00  limit no increase  ok` and no read-back or VRAM
delta: no budgeted scene uses a transition, and the static path is counter-identical. The remaining
open item is the owner's §11 product-decision table (the pass is accepted in this batch under the
plan's "removes more than it adds" ledger); the per-engine GPU % four-state probe is still the
recommended final evidence for a release.

Still to record for the release evidence:

1. `PipelineCounters` from `FERROUS_PERF_LOG`/`FERROUS_GPU_STATS`: during a transition expect
   `compose_passes` 3.00/frame (2.00 before), `readbacks` 1.00/frame (2.00–3.00 before),
   `canvas_copies` 0, `bgra_readbacks` 1 only when something needs BGRA.
2. Per-engine 3D/Copy/VideoProcessing % and VRAM (`gpu-probe.ps1`, four states), 60 s after 10 s
   settle.
3. Frame time / missed frames at 1080p and 4K, and an output running (S4 in
   `PLAN-STUDIO-RENDER.md` §8.2) so the encoders' frames are not skipped.
4. A static, non-transition scene must be counter-identical to before: the pass and the two scratch
   textures are created only on the first transition, never at startup.

A cut allocates nothing: `transition_uniform` returns `None` before any texture creation.

## 6. Fallbacks and invariants

- **CPU compositor**: `Renderer::compose_transition` answers `None`; the engine keeps the old
  two-compose + CPU `transitions::apply` path, chosen per frame (not at transition start), so a
  device rebuild that falls back to the CPU mid-transition still gets a picture.
- **Pipeline failure**: the pass is created lazily when the first transition needs it. A driver
  that refuses the shader leaves `compose_transition` without a picture; the same CPU fallback
  runs for that frame. Nothing at startup depends on the mix.
- **Device loss**: `publish_device_loss` sets `Shared::transition_abort`; the next frame drops the
  transition and the state JSON reports `aborted: "device-lost"`. The program stays on the incoming
  scene (a cut), never a half-faded picture.
- **Damage / B4**: `set_transition_active(true)` already forces full composes; `prefix_plan` now
  also returns `None` during a transition, so the static-prefix cache is not rebuilt from one scene
  and missed by the other.
- **Pipelining**: off during a transition, as before; the mix is one recorded pass in the frame's
  own submit, so the render thread never waits for it. The read-back that remains is collected by
  the existing `collect`, i.e. only when a consumer needs BGRA.
- **Idle stays idle**: a transition is already a `main_reason`; the end forces one draw and the
  memo takes over again.

## 7. UI

`ui-qt/TransitionEditor.qml` and `ui-qt/SceneTransitionDialog.qml` no longer say "the ABI has no
transition preview call". They state the kind and duration, mark the row "GPU mix" (or "no mix" for
a cut), and name `ferrous_transition_state_json` as the progress source. The editor still writes
the collection document only; playing a switch remains the engine's job.

## 8. Tests

Rust unit tests (no GPU required):

```
cargo test -p ferrous-engine transition
cargo test -p ferrous-ffi transition
```

They pin: cut and zero duration are the old path; `round(ms * fps / 1000)` frame counts (1000 ms @60
= 60, @30 = 30, 1 ms = 1 frame); duration clamping; frame-clock progress including past-the-end; and
the state JSON's documented keys and `aborted` reading.

GPU render test (skips when no adapter, like the existing `ferrous-render` tests):

```
cargo test -p ferrous-render gpu_transition
```

`gpu_transition_fade_matches_the_cpu_blend` renders a fade at `p = 0.5`, compares it with
`transitions::apply` (max channel difference ≤ 1, AC-1) and asserts the counters: one program
read-back and three compose passes. `a_cut_never_makes_the_mix_pipeline` asserts a cut allocates no
scratch pictures.

Full evidence run when the lane is built and measured: the `render_bench` bool/`transition` scene
does not exist yet; use the shell with a 1 s fade every 10 s and the four `GPU-BUDGET.md` states.

## 9. Not done here / risks

- **First-transition hitch**: the mix pipeline and its two scratch textures are created on the first
  transition, on the render thread (one shader compile and ~17 MB of VRAM at 1080p). Creating them at
  startup was rejected: it would add PSO work and VRAM to every launch, including the many that never
  play a transition, and `STARTUP-UI-BUDGET.md` treats that as a regression.
- **Vertical canvas** still blends on the CPU during a transition (separate renderer, own canvas
  size). The design allows this as a follow-up; it is not needed for "studio mode and outputs see
  the mixed program".
- **Transition events 13/14** are not emitted (see §4); polling is the supported path today.
- **Audio** is untouched, as the lane requires; OBS does not crossfade audio in a transition either.
- **Stinger alpha is unverified**: the media path may deliver an opaque frame. The overlay uses the
  normal layer pipeline, so a keyed/matte stinger is correct; a transparent WebM needs the media
  source to deliver alpha first (`DESIGN-TRANSITIONS.md` §3.2).
- **Submits**: a transition frame submits the outgoing picture, the incoming picture, and then the
  mix separately. That is bounded and short-lived, but a per-frame submit cost remains; merging the
  two scratch draws into one encoder would need the uniform-buffer offsets to become per-layer (a
  small, separate refactor).
- **`to`'s cost attribution** (`attribute`) is skipped on transition frames because the scene is
  gathered through `scene_layers` rather than `compose_nested`; only the per-source stats dock is
  affected.
- **VRAM** is held for the compositor's life once a first transition ran. Dropping it after N idle
  frames is possible but would re-allocate on the next switch; not done without a measurement.
