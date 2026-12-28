# egui-wgpu (Ferrous fork)

This is a copy of the `egui-wgpu` 0.38.1 crate source (<https://crates.io/crates/egui-wgpu>),
vendored so Ferrous can carry one small patch.

## Patch

`winit::set_after_present` takes a function that `winit::Painter` calls with the viewport and queue
after presenting a window. Ferrous uses root viewport presents to pace preview repaints and uses
the queue for `ferrous_render::settle`.

`Cargo.toml` allows `unreachable_code`, which upstream has without its
`windows-present-above-child-windows` feature. Changes are marked `Ferrous patch` in the source.
