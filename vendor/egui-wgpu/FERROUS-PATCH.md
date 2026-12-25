# egui-wgpu (Ferrous fork)

This is a copy of the `egui-wgpu` 0.38.1 crate source (<https://crates.io/crates/egui-wgpu>),
vendored so Ferrous can carry one patch.

## Patch

On the Windows 11 test PC (RTX 4070 Ti SUPER, hardware GPU scheduling on), Task Manager reported
15% GPU for a minimal window presented by Direct3D 12 and 0.3% for the same drawing presented by a
Direct3D 11 swap chain, while the card itself did almost nothing in both.

`winit::show_through_d3d11(true)`, called before the first window, makes `winit::Painter` draw each
window into a texture shared with Direct3D 11 and present that from a Direct3D 11 swap chain
(`src/winit/present11.rs`). It is off by default and does nothing except on Windows with DX12.

- The wgpu surface of such a window is created but never configured, because a window can have only
  one flip-model swap chain.
- A shared fence orders drawing and copying on the GPU. The cost is one copy per window update.
- Transparent windows, and windows for which any step fails, use the wgpu surface as upstream does.
  A failure is logged once per window.
- A screenshot frame is drawn to its own texture and not shown; the painter asks for another frame.
- Presents wait for vertical sync, whatever `SurfaceConfig::present_mode` says.

`Cargo.toml` makes the `windows` dependency non-optional and adds the Direct3D features. Changes are
marked `Ferrous patch` in the source.

To check it: start Ferrous with `FERROUS_D3D11_WINDOW=1`; the log says `window shown through Direct3D
11`.
