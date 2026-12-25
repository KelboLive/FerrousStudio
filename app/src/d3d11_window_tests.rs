//! `FERROUS_D3D11_WINDOW`: a real window, drawn with Direct3D 12 and shown through Direct3D 11.
//! Windows' software adapter is enough, so this also runs on build machines without a graphics card.

use std::num::NonZeroU32;
use std::sync::Arc;

use eframe::egui::{self, ViewportId};
use eframe::egui_wgpu::winit::{show_through_d3d11, Painter};
use egui_winit::winit;
use winit::platform::windows::EventLoopBuilderExtWindows as _;

fn paint(
    painter: &mut Painter,
    window: &Arc<winit::window::Window>,
    screenshots: Vec<egui::ScreenshotCallback>,
) {
    painter.paint_and_update_textures(
        ViewportId::ROOT,
        1.0,
        [0.2, 0.4, 0.6, 1.0],
        &[],
        &mut Default::default(),
        screenshots,
        window,
    );
}

#[test]
fn a_window_is_shown_through_direct3d_11_and_survives_resizing_and_a_screenshot() {
    let events = winit::event_loop::EventLoop::builder()
        .with_any_thread(true)
        .build()
        .expect("event loop");
    #[allow(deprecated)] // The replacement needs a running event loop.
    let window = events
        .create_window(
            winit::window::Window::default_attributes()
                .with_inner_size(winit::dpi::PhysicalSize::new(640, 360)),
        )
        .expect("window");
    let window = Arc::new(window);

    show_through_d3d11(true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut painter = runtime.block_on(Painter::new(
        egui::Context::default(),
        crate::wgpu_options(),
        false,
        Default::default(),
    ));
    runtime
        .block_on(painter.set_window(ViewportId::ROOT, Some(window.clone())))
        .expect("a graphics device");
    let shown = |painter: &Painter| painter.is_shown_through_d3d11(ViewportId::ROOT);
    assert!(shown(&painter), "the window fell back to the usual path");

    for _ in 0..10 {
        paint(&mut painter, &window, Vec::new());
    }
    assert!(shown(&painter), "showing a frame failed");

    for (width, height) in [(900, 500), (320, 200), (901, 333)] {
        painter.on_window_resized(
            ViewportId::ROOT,
            NonZeroU32::new(width).unwrap(),
            NonZeroU32::new(height).unwrap(),
        );
        for _ in 0..4 {
            paint(&mut painter, &window, Vec::new());
        }
        assert!(shown(&painter), "resizing to {width}x{height} failed");
    }

    let (sent, screenshot) = std::sync::mpsc::channel();
    let callback = egui::ScreenshotCallback::new(move |image| _ = sent.send(image));
    paint(&mut painter, &window, vec![callback]);
    paint(&mut painter, &window, Vec::new());
    assert!(shown(&painter), "a screenshot broke it");

    // Nothing was left broken on the device: the GPU finishes everything it was given.
    let state = painter.render_state().unwrap();
    state
        .device
        .poll(eframe::wgpu::PollType::wait_indefinitely())
        .expect("the graphics card finished the work");

    let image = screenshot
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the screenshot arrived");
    assert_eq!(image.size(), [901, 333]);
    let [r, g, b, _] = image.pixels()[901 * 100 + 50].to_array();
    assert!(
        r < g && g < b,
        "not the colour that was painted: {r} {g} {b}"
    );
}
