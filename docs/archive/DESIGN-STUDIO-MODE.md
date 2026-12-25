# Design: studio mode (preview / program pair)

**Status:** design note, no code changed. Written against the working tree at HEAD `44e382c` (the engine
file was being edited concurrently for M2; line numbers are from that tree, and the symbol names in each
sentence are the stable anchor if a line has drifted).
**Scope:** the second canvas (or second publication), scene routing, the preview widget, the transition
trigger, remote-control impact, and the GPU cost with an honest measured/unmeasured statement.
**Read with:** [`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md), [`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md),
[`GPU-BUDGET.md`](../GPU-BUDGET.md), [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) §7.

---

## 1. What exists today (verified in this tree)

### 1.1 The engine already has a preview scene, as a CPU frame

- `Shared.studio_scene: Mutex<Option<usize>>` and `Shared.studio_preview: Mutex<Option<Arc<PreviewFrame>>>`
  (`crates/ferrous-engine/src/lib.rs:1263-1265`); `Engine::set_studio_scene(Option<usize>)`
  (`:1983-1986`) and `Engine::studio_preview()` (`:2014-2016`). Studio mode is "on" when the option is
  `Some`.
- The loop composes the studio scene **after** the program picture, at the compositor's current size,
  and publishes it through `PreviewWorker` at `preview_cfg.width` with a CPU down-scale
  (`lib.rs:4651-4673`, worker at `:3333-3377`, `preview_rgba` at `ferrous-render/src/lib.rs:1242-1289`).
  The `PreviewFrame` is RGBA on the CPU.
- The vertical canvas does not use a ring: it publishes through
  `window_vertical_preview`/`vertical_preview` (`lib.rs:4486-4515`); only the **program** canvas is
  published through the shareable D3D12 ring (`Engine::set_shared_preview` doc,
  `lib.rs:1918-1931`; only one ring, `gpu.rs:2402-2404`).

### 1.2 What studio mode costs the program today

`studio_on` is a `main_reason` and forces the base compose size (`lib.rs:4090-4105`, `4105`); it also
disables pipelined read-back for the program (`lib.rs:3912-3914`) and forces BGRA for the program
(`lib.rs:4029-4034`). So while studio mode is on:

- the program picture is composed, read back as BGRA and waited on **every frame** even if nothing
  consumes the pixels (no output, no preview due);
- the studio scene is composed again at base size and read back as BGRA, then CPU-downscaled;
- the GPU NV12 conversion still runs, but with pipelining off the render thread waits for it every
  frame (`compositor.set_pipelined(false)`, `lib.rs:4037`).

This is exactly `PERFORMANCE-AUDIT.md:77-79` and `STARTUP-UI-BUDGET.md:351-359` (U11): "studio mode
composes and reads back two full canvases per frame". It is an existing regression, not a new cost.

### 1.3 The Qt shell also pays for a preview it never reads

The Qt shell never calls `ferrous_preview_set_config` (grep of `ui-qt`: no reference), so the engine's
defaults apply: `enabled`, `main`, `vertical`, 1280/720 (`lib.rs:128-139`, used at `:1765`). With
`max_fps == 0` the divisor is 1 (`lib.rs:3799-3800`), so `preview_due` is true on **every** frame: the
program compose adds a 1280-wide preview pass, the engine reads it back as BGRA
(`compose_timed` needs BGRA when a preview is set and the device is not the window's,
`ferrous-render/src/lib.rs:488`, `lib.rs:4026-4028`, `4220`) and publishes a `PreviewFrame` plus a
`frame_notify` wake-up (`lib.rs:4631-4649`). The Qt preview pane displays the shared ring and never reads
that frame. A live shared ring also bypasses the memo (`ferrous-render/src/lib.rs:502-523`), so this is
not saved by a static scene: it is a per-frame read-back for as long as the shell is open. That is a
second per-frame read-back — a §7 "read back only what this frame needs" defect the studio design
removes, not just a studio-mode cost.

> It also means the engine has no way today to say "the UI gets its program picture from the ring, stop
> making CPU previews" other than the FFI call the shell does not make. The interim fix needs no new ABI:
> `ferrous_preview_set_config({main:0, vertical:0})` while the ring is live turns the CPU preview off
> (`crates/ferrous-ffi/src/preview.rs:131-138`, `enabled = main || vertical`), and the Qt shell's vertical
> dock is schematic so it loses nothing. The durable fix is the target-aware publication in §3.2, which
> moves the vertical and studio panes to rings too.

### 1.4 FFI and Qt

- **No studio exports.** `crates/ferrous-ffi/include/ferrous.h` has no `ferrous_studio_*`;
  `FerrousPreviewConfig` carries preview sizing plus `main`/`vertical` canvas flags only
  (`crates/ferrous-ffi/src/preview.rs:24-40`), and only the program canvas can be published to a ring
  (`preview.rs:189-266`).
- **The Qt shell has no studio mode.** `ui-qt/remotebridge.cpp:1240-1247` reports
  `{enabled:false, preview:null}` as a fact and `:1279-1285` refuses `set_studio_mode`,
  `set_preview_scene` and `transition` with the 205 message. No QML or C++ code mentions studio *mode*
  or a preview scene; the only `studio` matches in `ui-qt` are the Studio Glass palette
  (`ui-qt/Theme.qml:77`, `ui-qt/Main.qml:411`) and the remote bridge.
- **The egui shell does have it**: `app/src/app/mod.rs:1427` (`set_studio_scene(studio_mode.then(edit_index))`),
  the preview texture at `:993`, the two-up UI at `:5550-5601`, and `HotkeyAction::Transition`
  (`:3439-3442`) which sets `scenes.current = studio_scene`.
- **Remote control**: the dispatcher has full studio semantics — `GetStudioModeEnabled`,
  `SetStudioModeEnabled`, `GetCurrentPreviewScene`, `SetCurrentPreviewScene`,
  `TriggerStudioModeTransition` (`crates/ferrous-remote-dispatch/src/dispatch.rs:197-245`) — but the
  dispatcher's gate answers **506 "studio mode is off"** for the three preview/transition requests
  (`dispatch.rs:217-220`) before the host is asked, and the Qt host refuses `true` with **205**
  (`remotebridge.cpp:1279-1285`). `docs/REMOTE-PROTOCOL.md:234-235, 280-283, 343-345` documents that as
  the current contract.

---

## 2. What OBS does

From `frontend/OBSBasic_Preview.cpp` and the frontend's studio-mode handling (audit reference in
`PIPELINE-REBUILD-BRIEF.md` §Appendix A; **not re-verified in this repository**):

- Studio mode keeps two scene references: **program** (feeds outputs) and **preview** (feeds the UI).
  Both are rendered every frame the UI draws.
- The preview render is a separate, UI-sized render, not the program render scaled down: OBS's libobs
  exposes a preview texture path (`render_preview_texture`) so a large program canvas is not composed
  at full size just to fill a 500 px widget.
- `TriggerStudioModeTransition` swaps preview→program **through the configured transition** (the same
  transition object as a normal scene switch); the preview slot then keeps the old program scene, so
  studio mode can be used to prepare the next scene.
- Turning studio mode on initialises preview = program. Turning it off leaves the program as it is.
- Remote clients get `GetStudioModeEnabled`, `GetCurrentPreviewScene`, `SetCurrentPreviewScene`,
  `SetStudioModeEnabled`, `TriggerStudioModeTransition`, plus the `StudioModeStateChanged` and
  `CurrentPreviewSceneChanged` events.

---

## 3. Shape: one compositor, two publications

### 3.1 Two targets: what is viable

A `Renderer` has exactly one canvas size at a time (`ferrous-render/src/lib.rs:51-83`, `233-248`), and
`set_canvas_size` **fails while an in-process encoder or the shared ring is attached** (`:226-248`).
Composing the preview scene into the program compositor at preview size would therefore require a
resize per preview tick, dropping the memo and the buffer pool each time. That is not viable.

Two viable shapes:

| Shape | Compose | Read-back | VRAM | New device |
|---|---|---|---|---|
| **A. One compositor, second publication** (recommended phase 1) | 1 base-size compose of the preview scene, only on `preview_due` | none (writes into a ring slot) | 3 × canvas | no |
| B. Second `Renderer` at preview size | 1 preview-size compose (≈0.44× the pixels at 1280×720 vs a 1080p canvas, ≈0.11× vs 4K) | none | 3 × preview | yes (a wgpu device; `DEVICE-OWNERSHIP.md:14-20`) |

Recommend **A** now, **B** only if a 4K measurement shows the base-size fill dominates (§6). A is
smaller, needs no extra device/PSO work, and fixes the two things that actually hurt today: the
per-frame read-back and the loss of pipelining.

### 3.2 The publication ring must become a set

`GpuCompositor` owns exactly one `shared_ring: Option<SharedCanvasRing>` (`gpu.rs:2402-2404`), and
`set_shared_preview_live(bool)` selects "the next composition goes to the ring"
(`gpu.rs:918-933`). Studio mode, the vertical canvas and projectors all need a *second* ring. The common
prerequisite for this note, [`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md) and the vertical-preview
follow-up is:

1. Replace the single field with a small map keyed by a **canvas target**:
   `enum CanvasTarget { Program, Preview, Vertical, Projector(u32) }`
   (`gpu.rs`; no engine ABI change).
2. `record()` takes the target for this composition instead of a bool
   (`gpu.rs:4429`, `4449-4461`); the ring for that target is prepared/signalled/published exactly as
   today (`shared.rs:538-599`).
3. Each ring keeps its own generation and 3 slots; a retired ring is still pruned by the existing
   `RETIRED_SHARED_RINGS` lease mechanism (`shared.rs:72-110`, `Engine::release_shared_preview`
   `lib.rs:1969-1987`).
4. When **more than one window** shows the same target (studio preview + a preview projector), the
   fence protocol needs a consumer count. Proposed additive change, `struct_size`-guarded:

```c
typedef struct { uint32_t struct_size, width, height, format;
                 uint32_t consumers;          /* 0/1 = today; N = N windows */
                 uint32_t reserved; } FerrousSharedPreviewConfig;

/* out gains: uint32_t consumer_index; uint32_t consumers;
   free_value becomes signal_value + consumers; consumer k signals
   signal_value + 1 + k, and the producer waits for signal_value + consumers. */
typedef struct { /* … existing fields … */
                 uint32_t consumer_index, consumers; } FerrousSharedPreview;
```

   With `consumers == 1` every value is identical to today, so old shells and the current Qt consumer
   are unaffected. Liveness rule: a consumer that has not released a generation for 500 ms is evicted
   (N drops, a new generation is published, the UI re-acquires) so a hung window cannot stall the
   producer's staged GPU wait forever. This is the §7 "no unbounded back-pressure" rule applied to a
   fence.

5. `ferrous_preview_shared_enable` gains a target: `ferrous_preview_shared_enable_target(handle,
   const char *target /* "program" | "preview" | "vertical" */, const config *)`, and
   `ferrous_preview_shared_acquire_target(handle, const char *target, out)`. The old calls remain as
   `"program"`.

   Each target also needs its **own due rate**: today the studio preview is gated on `preview_due`,
   which comes from `preview_cfg` — the *CPU* preview config (`lib.rs:3799-3800`, `4654`). Since the Qt
   shell turns the CPU preview off (§1.3), the ring publication must be gated on the studio pane's own
   rate (default 30, the same value the UI draws at), not on `preview_cfg.enabled`. Otherwise the fix in
   §1.3 would silence the studio preview.

### 3.3 The virtual camera and encoders are untouched

The program picture is still the only one that feeds outputs (`program_outputs`, `lib.rs:1151-1153`);
the preview canvas never reaches an encoder. That keeps §7 rule 9 ("one program composition feeds all
outputs") intact.

---

## 4. Scene routing

| Action | Engine call | Effect |
|---|---|---|
| enable studio | `set_studio_scene(Some(current))` | preview starts at the program scene; the preview compose starts |
| select preview scene | `set_studio_scene(Some(i))` | only the preview compose changes; the program is untouched |
| trigger (take) | `ferrous_scene_set_program(preview, transition)` | the program switches through the transition; preview keeps the previous program (OBS behaviour) |
| disable studio | `set_studio_scene(None)` | the preview compose and its ring stop; the program is unchanged |

The preview index must survive a disable/enable round trip. The engine's `Option<usize>` loses it; do
not add engine state for it — the shell already owns `studio_scene: usize` in the egui case
(`app/src/app/mod.rs:507`). Recommendation: the Qt shell keeps `studioPreview: int` in QML and calls
`set_studio_scene` with it, so the engine stays stateless about "off but remembered". This avoids an
ABI change for `enabled` + `preview` and keeps one source of truth.

Scene routing today has one trap to preserve: the engine starts a transition for **any** program change
(`lib.rs:3857-3874`), including a remote `SetCurrentProgramScene`. Studio mode must not special-case
that; a program change in studio mode and outside it take the same path.

---

## 5. The preview widget

- The Preview dock (`ui-qt/PreviewPanel.qml`) becomes a two-up when studio mode is on, mirroring the
  egui layout (`app/src/app/preview.rs:529-550`): **PREVIEW | transition button + kind | PROGRAM**. PROGRAM is the
  existing `TextureItem` + `SharedPreviewController`; PREVIEW is a second `TextureItem` bound to a
  second `EnginePreviewSource` configured with `target: "preview"`.
- Both surfaces are QML textures, so popups, tooltips, rounded clipping and the airspace guard all keep
  working (the reason the shared texture beat the child HWND, `docs/QT-DECISIONS.md:27-44`).
- The transition button is disabled while `transition_state_json.active` (or while the engine reports
  `busy`), and the preview pane shows a thin tally border with the preview scene's name.
- Layout: keep one dock with a `SplitView` rather than adding a second KDDW dock. Two docks would let a
  user float the preview separately, but it doubles the layout surface for no gain; the two-up matches
  the egui shell. (Optional: a "preview in its own window" toggle later, which is the projector work in
  [`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md).)
- The preview pane must be **absent, not black**, when the engine reports the preview ring unsupported
  (a pre-DX12 fallback): show the existing "using CPU / unsupported" notice and keep the program pane
  live.

---

## 6. FFI (proposed, additive)

```c
/* Studio state as JSON: {"studioModeEnabled":bool,"preview":<index|null>,
                          "previewName":<string|null>,"program":<index>,"programName":<string>} */
FerrousCode ferrous_studio_state_json(struct FerrousEngine *handle, char **out);

/* Enable/disable. Enabling sets preview = current (OBS). Disabling keeps the program. */
FerrousCode ferrous_studio_set_enabled(struct FerrousEngine *handle, uint8_t enabled);

/* Preview scene selection. FERROUS_E_INVALID for an out-of-range index. */
FerrousCode ferrous_studio_set_preview(struct FerrousEngine *handle, uint32_t index);

/* Take the preview to program through `transition_json` (NULL = the collection transition).
   Refused with FERROUS_E_INVALID when studio mode is off or a transition is already playing. */
FerrousCode ferrous_studio_trigger(struct FerrousEngine *handle, const char *transition_json);
```

`ferrous_studio_trigger` is `ferrous_scene_set_program(preview, transition_json)` from
[`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md) §6.2 plus the studio guard; implement it once. Also
add the target-aware preview calls from §3.2. ABI version does not change (all additive, all
`struct_size`/null-guarded).

Missing today, for the record: every one of these. There is no studio entry point in
`crates/ferrous-ffi/include/ferrous.h` at `44e382c`, and `ferrous_preview_set_config`'s `main`/`vertical`
flags cannot express a preview canvas (`preview.rs:24-40`).

---

## 7. Remote-control impact

| Request | Today | With studio mode |
|---|---|---|
| `GetStudioModeEnabled` | 100 `{studioModeEnabled:false}` (`dispatch.rs:239`, host fact) | 100 `{studioModeEnabled:true/false}` |
| `SetStudioModeEnabled(true)` | **205** from the Qt host (`remotebridge.cpp:1279-1285`) | 100; emits `StudioModeStateChanged` |
| `GetCurrentPreviewScene` | **506** (`dispatch.rs:217-220`) | 100 `{sceneName}` |
| `SetCurrentPreviewScene` | **506** | 100; emits the new preview-scene event |
| `TriggerStudioModeTransition` | **506** | 100; the program changes through the configured transition |
| `GetCurrentProgramScene` | 100 | 100 (unchanged) |

The three 506s are the task's "three requests that answer 506 today"; they become 100s because
`host.studio().enabled` stops being constant `false`. Two follow-ups fall out of this and are easy to
miss:

1. **`CurrentPreviewSceneChanged` does not exist** in the dispatcher's event set
   (`crates/ferrous-remote-dispatch/src/events.rs` has 10 constructors: program scene, record, stream,
   replay state/saved, vcam, mute, volume, studio, custom — no preview-scene event). OBS clients follow
   the preview from that event; add it (intent Scenes) in the same change, or a client will show a stale
   preview name.
2. **`StudioModeStateChanged` becomes reachable** — it is already implemented (`events.rs:146-152`) and
   the tracker emits it on change (`events.rs:250-251`); the Qt host just needs to return the real state
   so the tracker sees the transition. `docs/REMOTE-PROTOCOL.md:438, 462` must be updated (it currently
   documents both as unreachable).

Also update `docs/REMOTE-PROTOCOL.md:499-501` ("no studio mode", "immediate cut") and
`ui-qt/remotebridge.cpp`'s refusal text in the same change.

---

## 8. GPU cost

### 8.1 Statement

**Unmeasured as of this note.** Numbers below are arithmetic; the protocol in `GPU-BUDGET.md` §3 must
be run before merge (AC-4). Nothing in this design is allowed to land on arithmetic alone.

Assumptions: BGRA8 canvas, 60 fps program, preview at `preview_cfg.width` (the shell uses ~1280 px
today; the ring is allocated at canvas size in shape A).

| Item | Shape A today | Proposed A | Proposed B |
|---|---|---|---|
| Program compose | every frame, base, + BGRA read-back, pipelining off | only when a consumer is due, pipelining on | same as proposed A |
| Preview compose | every frame (inside `preview_due`, base size) + BGRA read-back + CPU down-scale | `preview_due` only (≤ 30 fps default), base size, written into a ring slot | `preview_due` only, preview size |
| Read-backs | 2 × canvas per frame while studio is on; plus a preview-width read-back every frame in the Qt shell (§1.3) | 0 (shared ring) or 1 when an output/vcam needs BGRA | 0 |
| VRAM | 0 extra | 3 × canvas BGRA: 23.7 MiB @1080p, 42.2 MiB @1440p, 94.9 MiB @4K | 3 × preview BGRA: 10.6 MiB @1280×720 |

Direction of travel: the preview compose is the one **new** GPU work (one scene compose per preview
tick). Everything else in the table is a removal (read-backs, CPU down-scale, the program's lost
pipelining). At 1080p the added fill is one 1080p compose at 30 fps ≈ half a 60 fps compose's worth per
second; at 4K it is 4× that, which is why shape B exists.

`GPU-BUDGET.md:66` lists U9–U12 as allowed (they remove read-backs/conversions) and `:106` rejects new
always-on passes. This design is **needs-proof with a product decision**: studio mode is a feature the
Qt shell is missing, so its cost is a feature cost, and the removals are the reason it can be accepted.
Do not describe it as an optimisation.

### 8.2 How to measure

1. `pwsh -File tools/gpu-probe.ps1 -Launch` with studio off, then on, on the same scene: per-engine 3D /
   Copy / VideoProcessing %, VRAM, frame time, missed frames (60 s after a 10 s settle).
2. `FERROUS_PERF_LOG=1` during a studio-on session: the `pipe/frame` line must show the read-back count
   drop to 0 and the program `pipelined` flag stay on; `passes` rises by the preview compose.
3. `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu heavy` with a studio scene
   (new bench flag) — no lagged frames.
4. A 4K canvas run to decide A vs B for the owner.

---

## 9. Invariants and what would violate them

| §7 invariant | How this design keeps it | What would violate it |
|---|---|---|
| Render thread never blocks | preview publish is a ring write; no read-back on the hot path | keeping the BGRA read-back + CPU down-scale "for the egui shell" on the Qt path |
| Bounded queues | one slot per target, overwritten; one snapshot struct | a queue of preview frames |
| Fences, not sleeps | ring signal/free per slot; the eviction rule bounds the wait | waiting on a consumer without an eviction path |
| Read back only what is needed | program BGRA only when an output/vcam needs it (existing `plan_nv12` logic); the shell tells the engine the UI reads the ring and the CPU preview stops | forcing BGRA whenever studio is on (today, `lib.rs:4033`); leaving the unused preview read-back on (§1.3) |
| Idle stays idle | preview compose only on `preview_due` **and** studio on; ring not published when off | composing the preview forever after a disable |
| GPU preview stays on the GPU | both panes are ring textures | falling back to the CPU frame because the second ring was not built |
| Same-LUID encoder | preview never reaches an encoder | publishing the preview canvas to an output |
| CPU fallback still matches | CPU compositor composes the preview scene and uses `PreviewWorker`; the Qt pane hides the texture and shows the notice | a preview-only path that assumes the ring |
| One composition feeds all outputs | `program_outputs` unchanged | a second program render for the preview |
| Capture copies only accepted frames | untouched | — |

---

## 10. Acceptance test

**AC-1 — studio round trip.** Enable → `state_json` reports `{studioModeEnabled:true, preview:<current>}`;
select another scene → the preview pane changes and the program stays; trigger → the program changes,
the preview keeps the old program; disable → the preview pane disappears and the program is unchanged.
Verified in `--verify` with screenshots of both panes.

**AC-2 — remote.** A v5 client: `SetStudioModeEnabled(true)` → 100 and a `StudioModeStateChanged`
event; `GetCurrentPreviewScene` → 100 with the preview name; `SetCurrentPreviewScene` → 100; then
`TriggerStudioModeTransition` → 100 and `CurrentProgramSceneChanged`. The three 506s are gone; the
`SetStudioModeEnabled(true)` 205 is gone.

**AC-3 — cost/counters.** With the ring live and `preview_set_config({main:0})`, the program's preview
read-back is 0 per frame (`PipelineCounters.readbacks`); while studio is on, `pipelining` stays on
(`program_pipelined == true`) and the preview compose happens only on preview-due frames (count `passes`
over 60 frames ≈ 30, not 60, at a 30 fps preview cap).

**AC-4 — GPU budget table.** Before/after per `GPU-BUDGET.md` §3 in the four states; 4K included; the
table goes in the PR and in the task's Result line. If any engine rises and nothing falls, revert to the
read-back path and re-measure (the design is expected to *fall* on Copy/CPU).

**AC-5 — device loss.** `FERROUS_FORCE_DEVICE_LOSS` with studio on: the preview ring regenerates, the
pane re-acquires (epoch change), no second device leak, VRAM returns to baseline ±2 % over 10 cycles.

**AC-6 — CPU fallback.** Force the CPU compositor (`RendererMode::Cpu`): studio mode still routes
scenes and triggers transitions, the preview pane shows the CPU frame path with the notice, and no
`ferrous_preview_shared_*` calls are made.

---

## 11. Effort (agent-hours, estimate)

| Work package | Hours | Depends on |
|---|---|---|
| Multi-target ring set in `GpuCompositor` + `record()` target + retire/prune | 14–18 | — |
| Preview publication (engine: compose at `preview_due`, write the slot, publish, no read-back) | 8–12 | ring set |
| Consumer-count ring protocol + eviction + ABI fields + tests | 10–14 | ring set (only needed for >1 window) |
| Program path: pipelining on, BGRA only when needed, studio gating (U11 fix) | 8–10 | preview publication |
| FFI: `studio_state_json`, `set_enabled`, `set_preview`, `trigger`, target-aware preview calls | 8–10 | transitions FFI (`set_program`) |
| Qt: preview pane + second engine preview source + transition button + state polling + `preview_set_config(main:0)` while the ring is live | 14–18 | FFI |
| Remote: host ops, `CurrentPreviewSceneChanged`, doc updates | 6–8 | FFI |
| `--verify` cases, measurements, doc updates | 8–10 | all |
| **Total** | **76–100** | ~2–3 agent-weeks |

Against the parity matrix: S-10 (50–80 h) excludes the multi-target ring (14–18 h) and the
consumer-count protocol (10–14 h) that this note counts because studio mode cannot be built without
them; adding those two packages lands inside this total. They are shared with the projector work, so
they are paid once.

Not counted: shape B (a second `Renderer` at preview size, +10–14 h) and a floating studio preview
window (that is the projector work).

---

## 12. Open questions

1. **Owner decision:** is studio mode in scope for the Qt beta (it is in egui today)? The cost is one
   scene compose per preview tick plus 3 × canvas VRAM; the win is the U11 read-back removal and the
   three 506s.
2. Shape A vs B at 4K — measure before choosing; do not guess.
3. Does the preview pane need its own transition picker, or does it use the collection transition
   (recommended: collection transition; the picker lives in Controls, see
   [`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md) §7)?
4. Should a *preview projector* (a window showing the preview canvas) be allowed? It is the same ring
   with `consumers = 2`; decide with the projector work.
