use super::*;

/// With *GPU preview* on, lends the window's GPU device to the compositor (before the engine starts),
/// so the preview is drawn where the window shows it. Only on DX12 on Windows, where capture sharing
/// and in-process encoding work; otherwise the compositor keeps its own device.
pub(super) fn share_window_device(cc: &eframe::CreationContext<'_>, settings: &Settings) {
    let wanted = settings.video.gpu_preview && settings.video.renderer != ferrous_core::RendererMode::Cpu;
    let Some(rs) = cc.wgpu_render_state.as_ref().filter(|_| wanted) else {
        ferrous_render::share_window_device(None);
        return;
    };
    let backend = rs.adapter.get_info().backend;
    if cfg!(windows) && backend != ferrous_render::wgpu::Backend::Dx12 {
        log::info!("GPU preview: the window draws with {backend:?}, not DX12; keeping the usual preview");
        ferrous_render::share_window_device(None);
        return;
    }
    // Resizing the window waits for the GPU to go idle and fails if another thread submitted work
    // meanwhile, which the compositor on this device does every frame. That failure is harmless
    // (the surface is reconfigured on a later frame) but wgpu's default handler panics on every
    // error, so this one is only logged; any other error still stops as before.
    rs.device.on_uncaptured_error(std::sync::Arc::new(|e: ferrous_render::wgpu::Error| {
        let text = e.to_string();
        if text.contains("come idle") {
            log::debug!("window resize raced the compositor; retrying on a later frame");
            return;
        }
        panic!("wgpu error: {text}");
    }));
    ferrous_render::share_window_device(Some((rs.adapter.clone(), rs.device.clone(), rs.queue.clone())));
}

/// Registers (or re-points, after a size change) a compositor texture with egui so the window can
/// draw it. Plain RGBA8, like egui's own textures: egui does its gamma handling itself, and an sRGB
/// view would decode the values a second time and darken the picture.
pub(super) fn register_window_preview(
    rs: &eframe::egui_wgpu::RenderState,
    wp: Option<ferrous_engine::WindowPreview>,
    slot: &mut Option<(u64, egui::TextureId)>,
) {
    let Some(wp) = wp else { return };
    if slot.is_some_and(|(g, _)| g == wp.generation) {
        return;
    }
    let view = wp.texture.create_view(&Default::default());
    let mut r = rs.renderer.write();
    let id = match *slot {
        Some((_, id)) => {
            r.update_egui_texture_from_wgpu_texture(&rs.device, &view, ferrous_render::wgpu::FilterMode::Linear, id);
            id
        }
        None => r.register_native_texture(&rs.device, &view, ferrous_render::wgpu::FilterMode::Linear),
    };
    *slot = Some((wp.generation, id));
}
