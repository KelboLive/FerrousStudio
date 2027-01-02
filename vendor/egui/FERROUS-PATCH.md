# egui (Ferrous fork)

This is a copy of the `egui` 0.38.1 crate source (<https://crates.io/crates/egui>), vendored so
Ferrous can carry one small patch. The tree was taken from the published crate; the extra
`tests/drop_zone.rs` is upstream's own test file, kept so the declared test target still builds.

## Patch

`src/input_state/mod.rs`, `InputState::wants_repaint_after`: when the only input left in a pass is
pointer motion (`PointerMoved` or raw `MouseMoved`), egui no longer asks for its extra "settle"
pass.

egui schedules a second pass whenever a pass begins with unconsumed input, because the widgets
that consume it may have changed the layout. Pointer motion cannot change layout, and the
vendored `egui-winit` already caps pointer repaints and re-sends the newest position, so the extra
pass just redrew the whole window a second time at the pointer rate. Motion measured ~200
full-window passes/s with only the `egui-winit` gate; with this change it settles at Ferrous's own
60 fps UI cap. Button, key, wheel and file-drop events still get the settle pass.

The same vendored tree also carries a one-token fix in `src/containers/scene.rs`
(`<f32>::EPSILON` instead of the deprecated `f32::EPSILON`) so `cargo clippy -D warnings` passes
against the patched crate.

`src/containers/tooltip.rs` no longer asks for a 16 ms frame on every pass while the pointer moves
over a widget with a tooltip. `egui-winit`'s pointer gate and the app's `FramePace` wake hook are the
only pointer clock; this branch schedules **one** repaint at `tooltip_delay` so the tooltip appears
after the pointer has been still for the configured delay. Without that wake a very low-frame-rate
or fully idle app could miss the moment the pointer stops. Re-arming 16.7 ms per pass pinned the
window at 60 fps and overrode a lower `ui.max_fps` cap whenever a tooltip was hovered.

`src/theme/default_style.rs`: a text field's style no longer sets `align2`. It was `LEFT_TOP`, which
overrode the widget's own default, so the text of every one-line field taller than its line sat at
the top of the box. `kit::tests::text_sits_in_the_middle_of_its_box` covers it.

`src/containers/menu.rs`, `menu_style`: menu rows keep 8 points either side of their words, not 2, so
the words of a lit row don't touch its edge.

`src/context.rs`, `src/containers/area.rs`: fades and slides ask for a frame every 8 ms instead of as soon
as possible, so they are smooth without drawing 240 times a second on a fast display. Menus also slide the
last 6 points into place while they fade in.

`src/context.rs`, `Context::set_repaint_floor`: a repaint request never starts a pass sooner than this after
the last one started. Animations ask for the next frame at once and rely on presenting to wait for the
display; where it did not, the window drew 500 to 670 times a second. Input still draws at once.

The change is marked with a `Ferrous patch` comment. Re-vendoring a newer egui means re-applying
that edit and re-checking the pointer-cost measurement in `docs/archive/RUN-HANDOFF.md`.

## Licence

`egui` is dual-licensed under MIT or Apache-2.0; both texts are next to this file (`LICENSE-MIT`,
`LICENSE-APACHE`). Copyright (c) 2018-2021 Emil Ernerfeldt and the egui contributors.
