# Hunt: Ferrous patches to vendored crates

**Read-only. No vendor edits.** The tree vendors exactly two crates, `vendor/egui` and
`vendor/egui-winit`, both 0.37.0 and selected through `[patch.crates-io]` in the root `Cargo.toml`
(comment at `Cargo.toml:131-137`). A pristine 0.37.0 copy is available in the local cargo registry,
so the diffs below are against the published crate, not against memory. Each vendor folder has a
`FERROUS-PATCH.md`; the code carries `Ferrous patch` comments.

Six functional hunks across the two crates, plus two vendored docs and the manifest patch.

## Patch table

Ranked by residual cost/risk (largest first).

| # | Patch (file:line) | What it changes | Why / without it | Cost | Still needed? | Action |
|---:|---|---|---|---|---|---|
| 1 | `vendor/egui/src/containers/tooltip.rs:420-431` (worked example) | While the pointer is **not still** over a tooltipped widget, upstream calls `request_repaint()`; the fork waits `request_repaint_after_secs(1/60)` and returns. | Upstream's immediate request redrew the window on every pass while the pointer travelled over any tooltipped widget. The fork tries to cap it at 60 Hz. | **Re-arms a 16.7 ms deadline on every pass.** It overrides `FramePace` (`ui.max_fps`, including a 30 fps cap) for as long as the pointer moves over a tooltip. A full-window repaint measured ~1.6 ms GPU, so 60 fps costs ~96 ms/s (~9.6 % 3D) versus the app's 30 fps cap; on a 240 Hz desktop this is the remaining 60 Hz floor. | **No — the patch is the defect.** With `egui_winit::set_pointer_wake` installed (`app/src/app/mod.rs:410`), the app already samples pointer motion at its own cap and the normal hover/tooltip timer (`tooltip.rs:317,440`) schedules the still-delay. The 16.7 request only forces extra frames. | **Fix differently:** delete this branch (or gate it on "no pointer wake hook installed") and verify the tooltip still appears after the pointer stops. Do not replace it with upstream's immediate request. |
| 2 | `vendor/egui-winit/src/lib.rs:80-160, 500-560, 940-1000` (gate + `pending_pointer_pos`) | `CursorMoved` no longer returns `repaint: true`; it stores the newest position, calls an optional app wake hook, or uses a 16 ms fallback timer. | Upstream repaints the whole window for every `CursorMoved`: 240 Hz pointer ≈ 240 full-window passes/s, measured **20.1 % 3D** while moving vs **1.0 %** still (`RUN-HANDOFF.md:124-137`). | With the app hook: one pointer frame per app frame; residual measured **4.9 %** during pointer jiggle at 30 fps, **1.6 %** after stopping. Without a hook the fallback is 60 Hz. | **Yes.** Upstream 0.37 still has the per-event repaint; no newer upstream version is vendored. | **Keep.** Upstreamable as an opt-in pointer gate; re-apply on re-vendor. |
| 3 | `vendor/egui-winit/src/lib.rs:960-1000` (`pending_mouse_motion`) | Raw `DeviceEvent::MouseMotion` deltas (≈1000 Hz gaming mice) are accumulated and delivered as one `MouseMoved` per frame instead of one event + repaint per packet. | A real mouse measured **0.5 % → 40 % 3D / 199–224 redraws/s** (`RUN-HANDOFF.md:162-171`); synthetic `SetCursorPos` missed it. | Accumulation is two `Vec2` adds per packet; one event per frame. The visible cost is the app frame cap (4.5 % during a drag in the measured profile), not the patch. | **Yes.** Upstream still emits one event per raw packet. | **Keep.** Upstreamable; the current raw-path test must stay. |
| 4 | `vendor/egui/src/input_state/mod.rs:671-690` (`wants_repaint_after`) | A pass whose only unconsumed input is `PointerMoved`/`MouseMoved` no longer asks for egui's extra "settle" pass. | The extra pass redrew the whole window a second time at the pointer rate (~200 passes/s with only the winit gate). Buttons/keys/wheel/file drops still settle. | Saves one full pass per pointer frame; residual cost is zero when the pointer is still. | **Yes**, unless upstream fixes the settle rule. | **Keep.** Upstreamable. |
| 5 | `vendor/egui-winit/src/lib.rs:1015-1090` (`pointer_buttons_down`, release without position) | Tracks a bitmask of held buttons, clears it even when a release arrives with no pointer position, and drops a pending move when a button event carries a newer position. | The gate must know a drag is held even outside the window; upstream only maintained `any_pointer_button_down` for simulated touch. Without it, a release outside the window could leave the gate thinking a drag is active, and a queued move could apply after a click at the new position. | One `u8` mask per event; no per-frame allocation. Behaviour difference: a drag is buffered to the next app frame when a wake hook is installed (measured 17 % → ~4.5 % drag). | **Yes**, for correctness of the drag gate. | **Keep.** Part of the same upstreamable patch. |
| 6 | `vendor/egui/src/containers/scene.rs:90` (`<f32>::EPSILON` vs `f32::EPSILON`) | One token: the qualified associated-constant spelling. | The vendored doc says it makes clippy pass; `f32::EPSILON` is not deprecated and both are the same value. | None: same constant, no codegen difference. | **No.** It is a no-op divergence. | **Drop on re-vendor** (use upstream's line). Do not edit vendor for this alone. |
| 7 | `vendor/*/FERROUS-PATCH.md` | Documents the fork and the re-vendor obligation. | Without it, the next re-vendor silently drops the fixes. | None at runtime. | **Yes.** | Keep. |
| 8 | Root `Cargo.toml:131-137` `[patch.crates-io]` | Selects both vendored crates. | Required while the patches exist. | Build graph uses path crates; no extra runtime cost. | **Yes** while any patch is kept. | Keep. Revisit when patches are upstreamed. |

## Recommendation per patch

- **Tooltip (1): fix differently.** The app hook is the only clock; this branch defeats it. Remove
  the 16.7 ms re-arm and rely on `FramePace` + the existing tooltip delay timers. Verify: move over a
  tooltipped widget at a 30 fps cap, confirm two frames per 33 ms (not 60), and the tooltip still
  appears after the still delay. If the vendor must remain usable without the app hook, add a
  `pointer_wake_installed()` query in `egui-winit` and take the 16 ms branch only when it is absent
  (that is a vendor API change, not a one-liner).
- **egui-winit gate/wake/raw motion/button mask (2,3,5): keep.** They are the measured 20–40 %
  pointer fixes, upstreamable, and guarded by `ferrous_tests::pointer_moves_coalesce_but_drags_do_not`.
  Re-apply on re-vendor.
- **egui settle skip (4): keep.** Upstreamable; the exact upstream condition remains in 0.37.0.
- **scene epsilon (6): drop.** No behaviour, unnecessary divergence.
- **Manifest/docs (7,8): keep** while any patch remains.

## Coordination and verification

- No vendor file was changed. The tooltip removal is **not** a one-line no-op: it changes repaint
  behaviour and must be verified with the build/tests, so it is a recommendation, not an applied
  edit. The scene epsilon change is the only provable no-op, but editing vendor for it has no value.
- No build, test, clippy or fmt was run for this report.
