//! The local preview copy: a preview-sized RGBA read-back (and the window-device texture) drawn
//! alongside the full composition for the UI.
//!
//! Split out of gpu.rs so the preview feature lives in one place. [GpuCompositor::set_preview_width]
//! asks for a copy, [GpuCompositor::take_preview] / [GpuCompositor::window_preview] hand it back, and
//! [GpuCompositor::ensure_preview_pass] builds the pass (its pipeline is reused across widths). The two
//! helpers the compose path calls - preview_size and nsure_preview_pass - are pub(super); the rest
//! are pub (engine-facing). Pure code motion out of gpu.rs.

use super::*;

impl GpuCompositor {
    /// Draw a preview-sized RGBA copy at most this wide (keeping the aspect) with the next
    /// compositions, read back instead of the full picture for the UI. `None` stops it.
    pub fn set_preview_width(&mut self, width: Option<u32>) {
        self.preview_width = width;
    }

    /// The preview copy that came back with the last collected frame, if any.
    pub fn take_preview(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.last_preview.take()
    }

    /// On the window's device: the texture the last composition drew the preview into, as (texture,
    /// generation). The texture is plain RGBA8 (sRGB-encoded values, as egui's own textures), for the window to sample directly.
    pub fn window_preview(&self) -> Option<(wgpu::Texture, u64)> {
        if !self.preview_drawn {
            return None;
        }
        self.preview_pass
            .as_ref()
            .map(|p| (p.tex.clone(), self.preview_generation))
    }

    /// Whether a preview texture of `width` exists from an earlier composition: an unchanged scene
    /// can reuse it instead of composing again.
    pub fn has_preview_width(&self, width: u32) -> bool {
        self.preview_pass.as_ref().is_some_and(|p| p.w == width)
    }

    pub(super) fn preview_size(&self) -> Option<(u32, u32)> {
        let pw = self.preview_width?.clamp(16, self.width.max(16));
        let pw = pw.min(self.width);
        let ph =
            ((u64::from(self.height) * u64::from(pw)) / u64::from(self.width.max(1))).max(1) as u32;
        Some((pw, ph))
    }

    /// Makes `preview_pass` the pass for `pw x ph`.
    ///
    /// The pipeline is built once and reused for every width (R6 of `AUDIT-RENDER-PIPELINE.md`): it
    /// depends on the shader, the bindings and the target format, not on the pass's size. A resize
    /// therefore allocates a texture and a bind group, never a pipeline — and it survives
    /// [`Self::reconfigure`], which drops only the pass.
    pub(super) fn ensure_preview_pass(&mut self, pw: u32, ph: u32) {
        if self
            .preview_pass
            .as_ref()
            .is_some_and(|p| (p.w, p.h) == (pw, ph))
        {
            return;
        }
        let format = wgpu::TextureFormat::Rgba8Unorm;
        if self
            .preview_pipeline
            .as_ref()
            .is_none_or(|p| p.format != format)
        {
            self.preview_pipeline = Some(PreviewPipeline::new(&self.device, format));
            self.pipe.preview_pipelines_created += 1;
        }
        let pipeline = self.preview_pipeline.as_ref().expect("made above");
        self.preview_pass = Some(PreviewPass::new(
            &self.device,
            pipeline,
            self.canvas(),
            pw,
            ph,
        ));
        self.pipe.preview_targets_created += 1;
        self.preview_generation = next_window_preview_generation();
    }
}
