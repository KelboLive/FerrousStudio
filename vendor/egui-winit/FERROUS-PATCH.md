# egui-winit (Ferrous fork)

This is an unmodified copy of the `egui-winit` 0.37.0 crate source
(<https://crates.io/crates/egui-winit>), vendored so Ferrous can carry one small patch.

## Patch

eframe repaints the whole window for every `WindowEvent::CursorMoved`. On a 240 Hz desktop a
still Ferrous window costs about 20 % GPU while the mouse is over it, purely from redraws at the
pointer's event rate.

`src/lib.rs` now coalesces pointer-move repaints to one per 16 ms (`POINTER_REPAINT_INTERVAL`),
which keeps hover feedback at 60 Hz. A held mouse button (a drag) still repaints immediately, so
sliders and selections keep up with the pointer.

The gate withholds the move from egui rather than delivering it and then suppressing the repaint:
the newest position is kept in `pending_pointer_pos` and injected by `take_egui_input` when the
next frame is due. Only the latest position matters for hover, so nothing is lost, and the event
cannot wake egui ahead of the cap. Held buttons are tracked in a bitmask
(`button_bit`/`pointer_buttons_down`) so any combination of buttons counts as a drag; upstream
only maintained `any_pointer_button_down` for simulated touch. The delayed repaint is requested
for `self.viewport_id`, so it cannot repaint a different viewport.

The changes are marked with `Ferrous patch` comments and covered by
`ferrous_tests::pointer_moves_coalesce_but_drags_do_not`. The companion `egui` patch (skipping the
extra settle pass for pointer-only input) is in [`../egui/FERROUS-PATCH.md`](../egui/FERROUS-PATCH.md).

Everything else is upstream. Re-vendoring a newer egui-winit means re-applying those edits; the
`cargo test -p egui-winit` suite checks the gate.

## Licence

`egui-winit` is dual-licensed under MIT or Apache-2.0; both texts are next to this file
(`LICENSE-MIT`, `LICENSE-APACHE`). Copyright (c) 2018-2021 Emil Ernerfeldt and the egui
contributors.
