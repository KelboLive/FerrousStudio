# D1-B in the measured 1080p60 recording: why the slot copy still runs

Read-only investigation, 2026-12-05. Branch `ui/modern-shell`. Sources: `crates/ferrous-render/src/gpu.rs`
(clean in the working tree), `crates/ferrous-engine/src/lib.rs`, `ui-qt/sharedpreviewcontroller.cpp`,
`ui-qt/Main.qml`, `docs/archive/PIPELINE-REBUILD-BRIEF.md`, `docs/GPU-BUDGET.md`, and the earlier WIP notes
(`docs/archive/wip/copies/ANALYSIS.md`, `docs/archive/wip/pane-slot/DESIGN.md`, `docs/archive/wip/gpu/MATRIX.md`).

Measured state analysed here: 1080p60 in-process NVENC recording, preview pane occluded/withdrawn (no ring
consumer), 3D **10.5 % avg / 15.0 % max** (p4) and **9.0 / 15.1 %** (p1), VideoEncode 6.0 / 3.3 %,
`compose passes 0.85`, `layer draws 0.85`, `canvas copies 0.88`, `slot copies 0.84`, `nv12 passes 0.00`,
`readbacks 0`, and **0 direct composes**.

## TL;DR

- The frame in that run is encoder-only: no BGRA read-back, no NV12 pass, no CPU preview, no transition,
  one encoder group. **Every runtime gate in `begin_slot_compose` is satisfied.**
- There are two independent gates that can still be false, and "occluded" and "withdrawn" are *not* the
  same state:
  1. **`slot_shared`** (`gpu.rs:4730`) — the D1-B prototype switch read **once** from
     `FERROUS_ENCODER_SLOT_SHARED` at compositor construction (`gpu.rs:756-758`, `:3016`). Unset ⇒
     false ⇒ `begin_slot_compose` returns `None` and `feed_encoders` always copies (`gpu.rs:1612-1629`).
     This is false in **every default launch**.
  2. **`shared_live.is_some()`** (`gpu.rs:4731`) — the program preview ring is still *requested*.
     **A covered (occluded) window is still `visible` and `Windowed`**, so `paneVisible` stays true
     (`Main.qml:505`), the shell keeps the ring requested (`sharedpreviewcontroller.cpp:147-159`), and
     `shared_on` stays true (`engine lib.rs:4577-4580`). "No consumer" does not withdraw the request:
     the engine deliberately does not test `shared_target_held` for the Program target
     (`engine lib.rs:4396-4405`). This gate is false iff the pane was merely occluded rather than
     closed/tabbed away.
- If the pane was **withdrawn** (closed dock or non-current tab → `setPaneVisible(false)`), gate 2 is
  clear and gate 1 is the only blocker: make `slot_shared` default-on. If the window was only
  **covered**, both are false: that also needs the ring write to become lease-aware (§3.2), which is the
  risky half (measured 6 fps latch precedent, `engine lib.rs:4403-4405`).
- Expected 3D saving once engaged: **≈ 4.2–6.6 pp**, point estimate **−5 pp** at 1080p60 (§5).

---

## 1. Every condition that selects `direct` / D1-B, in execution order

`direct` is not decided in `feed_encoders`; that function only *consumes* a decision made by `record`
(the `slot_compose` tuple). The full chain:

| # | Site | Condition | Set / produced by | If false |
|---|---|---|---|---|
| 1 | `gpu.rs:3016`, `:756-758` | `slot_shared` | `slot_shared_enabled()` = `FERROUS_ENCODER_SLOT_SHARED` env, read at construction | slots are wrapped `COPY_DST`-only and **`slot_views` is empty** (`:1351-1369`, `:1391-1398`) → D1-B impossible for the life of the process |
| 2 | `gpu.rs:4040-4051` | tile pre-clear: `slot_shared && encode_pts.is_some() && !want_bgra && preview_size().is_none() && encoders.len()==1 && encoders[0].has_consumers()` → `tile.tile = false; tile.wanted = false` | `prepare_mode`, before the B3 counters | a D1-B frame would reuse rotated-slot history (wrong picture) |
| 3 | `gpu.rs:1159-1161`, engine `:4334-4339` | `!want_bgra` | `program_bgra = outputs_bgra ‖ links_bgra ‖ jpeg_needs_bgra ‖ transition.is_some() ‖ studio_on` → `Renderer::set_bgra` (`render/lib.rs:352`, applied `:632`) | BGRA read-back reads `self.target` (`gpu.rs:4916-4935`) → would read the *previous* canvas |
| 4 | `gpu.rs:910-916`, engine `:4333`, `:4226-4228` | `preview_size().is_none()` | `set_preview_width(preview_soon.then_some(pcfg.width))`; `preview_soon = pcfg.enabled && pcfg.main && (preview_due ‖ pipelined next-frame)`; `pcfg.main` defaults true (`engine lib.rs:135`) | `PreviewPass` samples `self.target` (`gpu.rs:4946-4988`) → preview shows the previous frame |
| 5 | `gpu.rs:1164-1166`, engine `:4368-4371` | `encode_pts.is_some()` | `if encoding && !in_transition { set_encode_pts(Some(frame_no)) }`; cleared at `:4603` after the program compose | no encoder feed this frame → no slot to compose into |
| 6 | `gpu.rs:1015-1019`, engine `:4576-4580` | `shared_live.is_none()` | `set_shared_preview_live(shared_on)`; `shared_on = program_ring_due && applied_shared[Program].is_some() && supported`; the request comes from the shell | the program ring would not be written/published this frame → the pane latches on a stale slot |
| 7 | `gpu.rs:4757`, engine `:4320` | `!want_nv12` (`record`'s `nv12 = want_nv12 && ensure_nv12()`) | `set_nv12(video_nv12 || jfif)`; the NVENC B1 ring consumes the BGRA slot, so this is off for an in-process NVENC record | `Nv12Pass` samples `self.target` (`:4686-4694`) → FFmpeg/CPU output gets a stale frame |
| 8 | `gpu.rs:4726-4749` | the conjunction at `:4730-4736` **plus** `encoders.len() == 1`; then `g.has_consumers()`, `!g.slot_views.is_empty()`, `g.ring.begin()?` (a free slot) | — | returns `None` → `record` draws into `self.target`, `feed_encoders` copies |
| 9 | `gpu.rs:4768`, `:4789-4805` | `slot_target = begin_slot_compose(nv12)`; on `Some` the composite view is `encoders[group].slot_views[pending.slot]` and `self.slot_compose = Some(...)` | `record` | `composed_to_slot = false`; `canvas_fresh` handling differs (`:4871-4874`) |
| 10 | `gpu.rs:1592`, `:1605-1608` | `prepared: Option<(usize, Pending)>` (`self.slot_compose.take()`) matches the group index | `feed_encoders` | falls back to `g.ring.begin()` + `copy_texture_to_texture` (`:1609-1629`) |
| 11 | `gpu.rs:1630-1633` | — | — | on `direct`: **only** `add_signal_fence` and `encoder_direct_composes += 1`; no `canvas_copies`, no `encoder_slot_copies` |
| 12 | `gpu.rs:4783-4788` | `tile_mode`, `compose_to_canvas = tile_mode ‖ (tile.wanted && shared_live.is_some())` | `prepare_mode`/`damage_plan` | not a D1-B selector; it is why the two predicates must agree (a tile frame with a live ring composes to canvas and blits) |
| 13 | `gpu.rs:4774-4775` | `target_needed = want_bgra ‖ nv12 ‖ preview ‖ encode_pts.is_some()` | `record` | not a D1-B selector either; it decides the ring copy-out and `canvas_fresh` |
| 14 | `gpu.rs:4776-4804` | `shared_texture` is only `Some` on the non-direct ring branch | `begin_shared_frame` | orthogonal to D1-B (D1-B forces the ring off by gate 6) |
| 15 | B4 `gpu.rs:4002-4028`, `:4826-4833` | prefix hit/build | `prefix_plan` | orthogonal: the cached prefix quad is still drawn, into the slot on a D1-B frame |

B3 is *not* a blocker — D1-B clears the tile plan (`gpu.rs:4746-4747` in `begin_slot_compose`, plus the
pre-clear in `prepare_mode`) because a rotating slot has no last-frame history to preserve. The real B3
issue is the reverse: the pre-clear does **not** test `shared_live`, so with the flag on and the ring live
it drops tiling *and* still copies (`docs/archive/wip/copies/ANALYSIS.md:169-172`).

## 2. Which condition is false in the measured run

### 2.1 The evidence chain (what the counters settle)

| Counter in the measured line | Rules out |
|---|---|
| `readbacks 0` (`bgra 0`) | `want_bgra` (gate 3) **and** the CPU preview (gate 4): both increment `pipe.readbacks` (`gpu.rs:5052-5061`); the preview has no read-back only when the compositor shares the shell's window device (`:4946-4962`), and `share_window_device` is **only** called by the egui app (`app/src/app.rs:422`, `:8322`), never by the Qt shell's engine process |
| `nv12 passes 0.00` | `want_nv12` (gate 7) |
| `slot copies 0.84 > 0` | `encode_pts` was `Some` that frame: `feed_encoders` returns early without it (`gpu.rs:1589-1591`) |
| one conversion group (log: "1 groups") | `encoders.len() != 1` (gate 8) and `has_consumers` (it was encoding) |
| `0 direct` | gate 1 (`slot_shared`) and/or gate 6 (`shared_live`); nothing else is left |

What the counters do **not** settle: whether the ring is live. With a withdrawn ring the frame is
compose-into-canvas + feed copy (both counted) → `canvas copies 1.00`, `slot copies 1.00` per compose. With
a live ring and no tiles it is compose-into-ring-slot (uncounted copy-out at `gpu.rs:4878-4892`) + feed copy
(counted) → the same `canvas copies 1.00`, `slot copies 1.00`. `0.88 / 0.84` fits both. Only the log does
(§2.3).

### 2.2 The two candidate gates, and the candidate table

**Gate 1 — `slot_shared`.** Set at construction from `slot_shared_enabled()`, opt-in by environment only:

```rust
// gpu.rs:752-758
fn slot_shared_enabled() -> bool {
    std::env::var("FERROUS_ENCODER_SLOT_SHARED").is_ok_and(|v| !v.is_empty() && v != "0")
}
```

With the variable unset the group is created with `COPY_DST`-only slots and no `slot_views`
(`gpu.rs:1351-1398`), so `begin_slot_compose`'s first term is false and `direct` is never `Some`. That is
not a runtime state that flips; it is a launch flag — which is why the pipeline counters look perfectly
normal while D1-B is never taken. The repo's own DESIGN says hiding the pane makes D1-B legal *only* with
this flag and a withdrawn ring (`docs/archive/wip/pane-slot/DESIGN.md:214`).

**Gate 2 — `shared_live`.** A covered window is still on screen as far as Qt/QML is concerned:

- `Main.qml:494-506`: `paneVisible = previewPanel.visible && root.visible && root.visibility !== Window.Minimized`.
  Occlusion (another window covering it) changes none of those; only closing the dock, tabbing the
  Preview away, hiding the window or minimising does.
- `SharedPreviewController::setPaneVisible` only acts on a **change** (`sharedpreviewcontroller.cpp:149-151`);
  it keeps the ring requested while `visible` (`:159`), and `applyCpuPreview(m_paneVisible && !ringIsSource())`
  keeps the CPU preview off because `ringIsSource()` is still true (`:194-203`, `:479`).
- Engine: `shared_on = program_ring_due && applied_shared[Program].is_some() && supported`
  (`engine lib.rs:4577-4580`) → `set_shared_preview_live(true)` → `shared_live = Some(Program)`
  (`gpu.rs:1015-1019`).
- The engine does **not** consult `shared_target_held(Program)` — that was tried and removed because a
  per-Qt-frame lease gap latched the preview at the keep-alive rate (measured 6 fps); the request is the
  demand signal (`engine lib.rs:4396-4405`). So "no consumer" is expected while occluded, and the ring
  keeps being written for nobody.

Candidate table (the question's list):

| Candidate | Branch / state | Signature if it is the blocker |
|---|---|---|
| **preview ring enabled** | `shared_live = Some(Program)` ← `shared_on` (`engine lib.rs:4577-4580`) ← request kept while `paneVisible` (`Main.qml:505`, `sharedpreviewcontroller.cpp:159`) | log `pane shown | ring requested` (`sharedpreviewcontroller.cpp:186-188`) while nothing paints; `canvas copies` ≈ 1.0/compose (ring write is the uncounted copy-out, so counters alone do not separate it) |
| **preview ring withdrawn** | `setPaneVisible(false)` → `setEnabled(false)` → ring disabled (`sharedpreviewcontroller.cpp:153-159`, `engine lib.rs:4554-4559`) → `shared_live = None` | then gate 2 is clear and gate 1 is the blocker |
| CPU preview (`main_due`) | `pcfg.main` (default **true**, `engine lib.rs:135`) → `preview_soon` (`:4226-4228`) → `set_preview_width` (`:4333`) → `preview_size()` | `readbacks` rises by 1/frame (`gpu.rs:5057-5061`); the shell re-enables it only while `m_paneVisible && !ringIsSource()` (`sharedpreviewcontroller.cpp:479`; unsupported/LUID mismatch make `ringIsSource()` false, `:194-203`) |
| `program_bgra` | `:4334-4339`: vcam due, a CPU output, JPEG link, transition, studio | `readbacks (bgra)` > 0 |
| vertical canvas | a *separate* `GpuCompositor` (`engine lib.rs:4063-4066`); D1-B is evaluated per compositor | only the vertical output's own group; the program compositor's counters are unaffected |
| `in_transition` | sets `program_bgra` true (`:4337`) and `transition_active` (`:4348`), and `encode_pts` is not set during it (`:4369`) | `readbacks (bgra)` > 0 and no encoder feed |
| damage / tile mode | not a blocker; it is *cleared* by D1-B (`gpu.rs:4746-4747`) | `layer draws` would be ~0.66 on tile-safe scenes; measured 0.85 means full composes already |

### 2.3 Verdict and the one-line discriminator

- **Withdrawn pane (closed dock / non-current tab / minimised):** the only false term is `slot_shared`.
- **Occluded window (covered, pane still the current tab):** `slot_shared` **and** `shared_live` are false.

Both are decided by two lines the app already logs:

1. `GPU encoder group (...) opened session ... , composing into the slot (D1-B)` — `gpu.rs:1412-1425`.
   Present ⇒ `slot_shared` is true; absent ⇒ it is false and nothing else matters yet.
2. `[shared-preview] pane hidden|shown | ring requested|withdrawn` — `sharedpreviewcontroller.cpp:186-188`.
   `shown | requested` with nothing painting is the occluded state, and it keeps `shared_live` set.

`0 direct` with line 1 present and line 2 showing `withdrawn` is not reachable from this source, so those
two lines are a complete discriminator.

## 3. Minimal change that makes D1-B engage for a plain record

### 3.1 Required in every case: `slot_shared` default-on

Two hunks in `crates/ferrous-render/src/gpu.rs`. The first flips the launch gate; the second keeps the
pane-visible copy path's B3 tiling intact (without it, defaulting the flag on silently turns
`layer draws 0.66 → 1.00` on every pane-visible recording while still copying).

```diff
@@ gpu.rs:752-758
 /// D1-B prototype switch: compose straight into the group's slot instead of copying the canvas.
 ///
-/// Off by default. Enabling it changes where a frame is drawn (and disables B3 tile reuse for the
-/// frames it draws), so it is a measured experiment, not a shipped default.
+/// On by default: the composite pass draws into the group's BGRA slot and `feed_encoders` only
+/// signals the fence. `FERROUS_ENCODER_SLOT_SHARED=0` restores the copy-only slots for A/B.
 fn slot_shared_enabled() -> bool {
-    std::env::var("FERROUS_ENCODER_SLOT_SHARED").is_ok_and(|v| !v.is_empty() && v != "0")
+    !std::env::var("FERROUS_ENCODER_SLOT_SHARED").is_ok_and(|v| v.is_empty() || v == "0")
 }
```

```diff
@@ gpu.rs:4037-4051
         // D1-B: a frame that will be composed into a rotating encoder slot cannot reuse tiles (the
         // slot does not hold last frame's picture), so it is a full compose. Decided here, where the
         // damage counters are, even if the slot turns out to be busy and the copy path is used.
         #[cfg(windows)]
         if !side
             && self.slot_shared
+            // Same predicate as `begin_slot_compose`: with a live ring the frame goes to the copy
+            // path, so B3 must keep its tiles instead of being dropped for nothing.
+            && self.shared_live.is_none()
             && self.encode_pts.is_some()
             && !self.want_bgra
             && self.preview_size().is_none()
             && self.encoders.len() == 1
             && self.encoders[0].has_consumers()
         {
             tile.tile = false;
             tile.wanted = false;
         }
```

No new path, no new surface, no FFI, no engine edit: `slot_views`, the `RENDER_ATTACHMENT` usage and
`hal_usage = COLOR_TARGET` already exist behind the flag (`gpu.rs:1351-1369`, `:1391-1398`), and
`record`/`feed_encoders` already implement the direct branch.

### 3.2 Only if the pane was occluded (ring still requested): make ring liveness lease-aware

The condition that must change is not in the renderer: it is what the engine calls "live" for the program
ring. Today it is "requested" (`engine lib.rs:4577-4580`). The smallest form that keeps the preview
correct is the `ring_write_due` policy already specified in `docs/archive/wip/gpu/MATRIX.md:103-111`: a held ring
writes every frame, an unheld ring writes on a keep-alive (1 Hz), and a 2-frame lease grace keeps a
flickering per-Qt-frame lease smooth.

```diff
@@ engine lib.rs:4576-4580
+        // A ring nobody holds does not need the canvas every frame: write it on a keep-alive so a
+        // returning pane can always acquire, and let D1-B use the other frames. `held` alone is not
+        // enough - a per-Qt-frame lease gap would latch the preview at the keep-alive rate
+        // (measured 6 fps), hence the grace frames.
+        let ring_held = compositor.shared_target_held(CanvasTarget::Program);
+        program_unheld_frames = if ring_held { 0 } else { program_unheld_frames.saturating_add(1) };
+        let ring_keepalive_due = program_unheld_frames == 0
+            || program_unheld_frames >= u64::from(fps.max(1));
         let program_ring_due = target_due(CanvasTarget::Program);
         let shared_on = program_ring_due
             && applied_shared[CanvasTarget::Program.index()].is_some()
-            && shared.shared_preview_support.lock().supported;
+            && shared.shared_preview_support.lock().supported
+            && ring_keepalive_due;
         compositor.set_shared_preview_live(shared_on);
```

(`program_unheld_frames` is one new `u64` in the render loop; `RING_LEASE_GRACE_FRAMES = 2` is the
existing idea from MATRIX §5, applied by counting `ring_held == false` only after the grace. The tile
pre-clear from §3.1 already mirrors `shared_live`, so the keep-alive frame keeps B3 and composes into the
canvas + blits into the ring; the D1-B frames are full composes.)

This half is the risky one and should be measured with the pane **genuinely painting** (MATRIX's
`FERROUS_KEEP_RING` bench — the `FERROUS_RING_UNHELD_HZ` half it used to name has no reader in the
code and was removed from MATRIX 5 on 2026-12-08), because it changes the preview cadence contract, not
just where the encoder picture is drawn.

### What must stay false / true in either variant

`begin_slot_compose`'s remaining terms must **not** be relaxed:

- `shared_live.is_none()` — a ring that will be **written/published this frame** (held, or keep-alive due)
  must keep the canvas write; composing into the encoder slot skips `blit_canvas_to`/publish, so the pane
  would latch on a stale slot.
- `!want_bgra` — vcam on a send frame, a CPU/FFmpeg output, a JPEG link, a transition and studio mode all
  read `self.target` (`gpu.rs:4916-4935`); a rotating slot has no history.
- `preview_size().is_none()` — `PreviewPass` samples `self.target` (`gpu.rs:4946-4988`).
- `!want_nv12` — `Nv12Pass` samples `self.target` (`gpu.rs:4686-4694`); a fused/scaled NV12 frame for
  FFmpeg would otherwise be one frame stale.
- `encoders.len() == 1` — with two groups (stream + record with different profiles) `feed_encoders` would
  copy from a `self.target` that this frame never updated → one output one frame behind.
- `g.has_consumers()` / `slot_views` / `g.ring.begin()` — an output that detached between `prepare` and
  `record`, or a busy slot, must fall back to the copy path.
- Projectors/Link source scenes/multiview are side renders (`compose_side`/`compose_to_target`) and never
  read this canvas, so they do not block D1-B — but they must not be made to read the private canvas
  while it is stale either (they don't today).

Unchanged: B3-off for direct frames, the encoder fence signal (`gpu.rs:1634-1640`), the one conversion per
group (`:1641-1644`), and `canvas_fresh = false` after a direct frame (`:4871-4874`), which forces the next
tile-mode frame to full-compose.

## 4. Does D1-B change the recording's pixels?

**Expected: no — but the repo has not yet proven it for arbitrary frames.**

- The composite pass is the same pass: same pipelines, bind groups, draw order, load op (`Clear` black) and
  size/format (BGRA8); only the attachment differs (`gpu.rs:4790-4845`). The video processor then reads the
  same slot it read before (`ferrous-nvenc::fabric`), so the NV12 the encoder sees should be identical bit
  for bit, and NVENC is deterministic for identical NV12 + config.
- The existing test is `hardware_slot_shared_composes_without_a_copy` (`gpu.rs:8995-9071`, `#[ignore]`):
  20 frames, asserts `encoder_direct_composes == compose_passes` (20/20), `encoder_slot_copies == 0`,
  `canvas_copies == 0`, prints packets, and reads **all three slots** back (`read_group_slot`) checking
  they hold the composed picture.
- Caveat: that fixture is a **solid colour** (`gpu.rs:9020`, expected at `:9060`). It proves the direct
  compose lands in the slot, not byte parity against the copy path for real content.
  `docs/archive/wip/pane-slot/DESIGN.md:336-342` already specifies the missing test: a moving gradient composed on
  both paths and compared exactly; plus the encoded-output check (same clip, SSIM 1.000000 / VMAF 100, and
  byte-identical packets, which P0-2 used as its parity evidence, `REBUILD-PROGRESS.md:47`).

Counters that must move in the measured run (per frame, pane withdrawn, one group):

| Counter (pipe summary field) | before | after |
|---|---|---|
| `slot copies` (`encoder_slot_copies`, `gpu.rs:1629`) | **0.84** (1.00 per compose) | **0.00** |
| `encoder direct composes` (printed as `N direct`, `gpu.rs:1632`) | **0.00** | **0.84** (1.00 per compose) |
| `canvas copies` (`gpu.rs:1628`) | **0.88** (the same feed copy — with no ring it is the only canvas copy) | **0.00** |
| `compose passes` / `layer draws` | 0.85 / 0.85 | 0.85 / 0.85 (this scene is already full-compose; a tile-safe scene would go 0.66 → 1.00 by design) |
| `vp blits`, conversions, encode submits | 0.84 each | unchanged |
| `readbacks` | 0 | 0 |

If `slot copies` stays 1.00 after the flip, D1-B did not engage: check the group-open line (§2.3) and
`direct` in the same pipe line.

## 5. Expected saving and risk

### 5.1 Estimate at 1080p60 on the 4070 Ti SUPER

The removed work is one 1920×1080 BGRA8 `CopyTextureRegion` (8.29 MB read + 8.29 MB write) from the private
canvas into the group's shared slot — the measured **0.86 ms/frame**.

- 3D busy time is 10.5 % of 16.67 ms = **1.75 ms/frame**; removing 0.86 ms is **−5.2 pp** → ~5.3 %.
- On the max rows (15.0 % = 2.50 ms) → ~1.64 ms → **~9.8 % max**.
- The calibrated estimate in `docs/archive/wip/copies/ANALYSIS.md:296` for this hand-off is 0.8–1.1 ms, i.e.
  **−4.8…−6.6 pp**; with the 0.86 ms figure that is **−4.2…−5.5 pp**. Quote **≈ −5 pp, range −4…−6.5**.

Caveats that decide which end:

- This is a **per-transaction** cost, not bandwidth: 16.6 MB at 672 GB/s is 25 µs, 30–40× less than the
  measured 0.86 ms (`copies/ANALYSIS.md:270-274`). It is the cross-device shared-surface hand-off and the
  transition on an `ALLOW_SIMULTANEOUS_ACCESS` allocation. A faster card will not remove it; the 4070 Ti
  SUPER numbers should reproduce on the same class of adapter.
- The direct compose writes into that same shared allocation instead of the private canvas. If the
  render-target transition on the shared surface costs anything, the net is 0.5–0.8 ms, i.e. −3…−5 pp.
  The prototype's "0.966 ms" is CPU wall time per `compose_into`, **not** GPU time, so it does not settle
  this; only `gpu-probe`/`gpu-probe -Launch` on the same scene does.
- VideoEncode (6.0 / 3.3 %) should be unchanged (same NV12, same session). The `Copy` engine should drop by
  the transaction, but it was not reported here.

GPU-BUDGET classification: this is the "removes copies" column (same bucket as P0-2, `GPU-BUDGET.md:70`),
so it is allowed — but §1/§3 still require a per-engine before/after in the four states (idle off, idle on,
active, encoding) and flat-or-lower VRAM. VRAM is flat: the three BGRA slots already exist; only the wgpu
usage flags and three texture views are added.

### 5.2 Risk to the preview / consistency rules

1. **Preview ring visible/held** — must keep the ring write (§3). Otherwise the program ring is not published
   that frame; the consumer can only acquire a newly published slot, so the pane freezes or falls back
   (`docs/archive/wip/gpu/MATRIX.md:46-51` is the measured precedent for composing for nobody).
2. **Preview fallback / CPU preview** — keep `preview_size` false. A fallback that turns the CPU preview on
   (unsupported ring, LUID mismatch, `sharedpreviewcontroller.cpp:463-479`) must get the private canvas,
   not a rotating slot.
3. **vcam / CPU encoder / JPEG link / transition / studio** — keep `want_bgra`, and keep `want_nv12` for the
   FFmpeg path. Both read `self.target`.
4. **Two groups** (stream+record with different profiles) — keep `encoders.len() == 1`; otherwise the second
   output copies a canvas that this frame did not write.
5. **B3** — D1-B frames are full composes by design; on a scene where tiling saves fill (a webcam over a
   static 1440p background), `layer draws` rises to 1.00. In the measured run it is already 0.85, so the
   trade is free here; it must be re-measured on a tiling scene (`render_bench ... heavy` with the flag),
   because the copy saving and the fill increase can partially cancel.
6. **Slot reuse / liveness** — the render thread never waits: `begin()` returns `None` when every slot is
   busy and the frame takes the copy path (`feed_encoders:1609`). A consumer that detaches between `record`
   and `feed_encoders` wastes one compose (`:1599-1604`), never blocks.
7. **Mixed path on the same slots** — with the flag on, a slot can be a render target on one frame and a copy
   destination on the next (pane visible, vcam, two groups). `hal_usage` starts at `COLOR_TARGET`
   (`gpu.rs:1364-1369`); wgpu transitions it for the copy, but this mixed use is a test, not an assumption
   (`docs/archive/wip/pane-slot/DESIGN.md:366-368`).
8. **Idle/static** — a memo hit returns before `record` (`render/lib.rs:595-616`), so `encode_pts` is left
   set; `feed_encoders` takes it (`gpu.rs:1589`) and copies the unchanged canvas, or repeats the last NV12.
   Check `frame_repeats` is unchanged after the flip. Note the memo is skipped whenever the program ring is
   live (`render/lib.rs:597-598`).

## 6. Why it is gated today (brief and budget)

- `PIPELINE-REBUILD-BRIEF.md:176-177` (D1): ship **A** (one copy per group), **prototype B behind a flag**,
  do not attempt C. That is what the tree does: D1-A shipped (`a2eab59`), D1-B exists behind
  `FERROUS_ENCODER_SLOT_SHARED`.
- Status log, `PIPELINE-REBUILD-BRIEF.md:729` (P0-2): "D1-B flag (`FERROUS_ENCODER_SLOT_SHARED=1`) composes
  into the slot: 20/20 direct, 0 copies, 0.966 ms, slot parity; **not default** (single group, no
  preview/B3)." `REBUILD-PROGRESS.md:47` repeats it.
- `PIPELINE-REBUILD-BRIEF.md:756-757` (B3/B4 status): B3 keeps a persistent canvas plus tile reuse, B4
  caches the static bottom run. A rotating encoder slot can serve neither, so D1-B deliberately drops B3
  for the frames it draws — the reason the flag stayed opt-in until B3's cost was weighed against the copy
  saving.
- `docs/GPU-BUDGET.md:3-9, 43-85`: any copy removal is allowed only with a same-scene before/after on every
  engine, and VRAM flat; `:112-113` requires a wanted-but-unproven item to default off. D1-B has
  parity/counter evidence but no per-engine 3D/Copy/VideoProcessing before/after at 1080p60 yet — that is
  the missing proof, not a design objection.

## 7. How to verify without changing code

1. Start the packaged shell with `FERROUS_ENCODER_SLOT_SHARED=1`, pane closed, record 1080p60; expect the
   group-open line with "(D1-B)" and `slot copies 0.00`, `encoder direct composes 1.00`, `canvas copies 0.00`.
2. Repeat with the pane open but the window covered (or `FERROUS_KEEP_RING=1` while hidden). If `direct`
   stays 0.00 while the ring is live, gate 2 is the blocker and §3.2 is needed.
3. `FERROUS_PERF_LOG=1 FERROUS_GPU_STATS=1` plus `tools/gpu-probe.ps1 -Launch` in the four GPU-BUDGET
   states, same scene, flag on vs off; compare 3D / Copy / VideoProcessing / VideoEncode and VRAM.
4. Pixel parity: same 30 s clip both ways; SSIM/VMAF, and packet hashes if NVENC is deterministic on this
   driver. Add the moving-gradient `read_group_slot` parity test from `pane-slot/DESIGN.md:341-342` before
   this becomes the default.
5. The tiling regression: `render_bench ... heavy` with the flag on, checking `layer draws` and the main
   canvas GPU per pass.

---

**One sentence:** In a default launch D1-B is off because `slot_shared` is an opt-in environment flag read
once at construction (`gpu.rs:756-758`, `:3016`, tested at `:4730`); with that flag on, the only gate that
can still be false in this state is `shared_live` (`gpu.rs:4731`), which stays `Some` while the window is
merely *occluded* because the shell only withdraws the ring when the pane is closed/tabbed away/minimised
(`Main.qml:505`, `sharedpreviewcontroller.cpp:147-159`) and the engine treats the request, not a lease, as
demand (`engine lib.rs:4396-4405`).
