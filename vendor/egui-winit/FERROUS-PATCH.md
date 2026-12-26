# egui-winit (Ferrous fork)

This is a copy of the `egui-winit` 0.38.1 crate source (<https://crates.io/crates/egui-winit>),
vendored so Ferrous can carry one small patch.

## Patch

eframe repaints the whole window for every `WindowEvent::CursorMoved`. On a 240 Hz desktop a
still Ferrous window costs about 20 % GPU while the mouse is over it, purely from redraws at the
pointer's event rate.

`src/lib.rs` no longer repaints for each move. The newest position is kept in
`pending_pointer_pos` and injected by `take_egui_input` on the next frame; only the latest position
matters for hover, so nothing is lost. Held buttons are tracked in a bitmask
(`button_bit`/`pointer_buttons_down`) so any combination of buttons counts as a drag; upstream only
maintained `any_pointer_button_down` for simulated touch. With the app hook installed, a drag is
buffered like any other move and delivered on the next frame, so holding the button does not
redraw the window per event; without a hook a drag still repaints immediately.

By default the gate runs its own timer, one repaint per `POINTER_REPAINT_INTERVAL` (16 ms, settable
through `set_pointer_repaint_interval`). Ferrous installs `set_pointer_wake`, an app hook: the gate
then asks the app for the next frame instead. That matters because the app's cap and the gate's
timer are independent clocks; two 30 Hz timers half a frame apart repaint at 60 Hz. With the hook,
`FramePace` is the only clock, and the pointer frame lands on the app's normal deadline. The hook
also carries a viewport-independent request, so the fallback timer is the only path that needs
`request_repaint_after_for`.

The changes are marked with `Ferrous patch` comments and covered by
`ferrous_tests::pointer_moves_coalesce_but_drags_do_not`. Raw mouse motion
(`DeviceEvent::MouseMotion`) is accumulated in `pending_mouse_motion` and delivered as one
`MouseMoved` per frame on the app clock; previously each ~1000 Hz packet asked for a repaint, which
cost ~40 % GPU while a gaming mouse moved. The companion `egui` patch (skipping the extra settle
pass for pointer-only input, including `MouseMoved`) is in
[`../egui/FERROUS-PATCH.md`](../egui/FERROUS-PATCH.md).

`window_settings.rs` keeps the last normal size and place when the window is saved while minimized.
Windows reports a minimized window as 0x0 at (-32000, -32000), and the next start opened that small.

Everything else is upstream. Re-vendoring a newer egui-winit means re-applying those edits; the
`cargo test -p egui-winit` suite checks the gate.

## Licence

`egui-winit` is dual-licensed under MIT or Apache-2.0; both texts are next to this file
(`LICENSE-MIT`, `LICENSE-APACHE`). Copyright (c) 2018-2021 Emil Ernerfeldt and the egui
contributors.
