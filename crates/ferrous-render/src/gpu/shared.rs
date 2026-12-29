//! The shared canvas-target ring API: the public surface for enabling, routing and querying the
//! rings that a window's compositor publishes into (program, studio preview, vertical).
//!
//! Split out of gpu.rs so the shared-ring configuration lives in one place. These methods manage
//! shared_rings / shared_last / shared_live / shared_retired; the compose path stages a slot
//! with begin_shared_frame and draws into it (those stay in gpu.rs next to their callers). Every
//! method here is pub (engine-facing) and the intra-block calls stay within this module, so no
//! visibility is widened. Pure code motion out of gpu.rs.

use super::*;

impl GpuCompositor {
    /// Whether this compositor can host the shareable preview: a Direct3D 12 wgpu device.
    pub fn shared_preview_supported(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            if unsafe { self.device.as_hal::<wgpu::hal::api::Dx12>() }.is_some() {
                return Ok(());
            }
            Err("the compositor is not on Direct3D 12".into())
        }
        #[cfg(not(windows))]
        {
            Err("shared preview requires Direct3D 12 on Windows".into())
        }
    }

    /// Creates the 3-slot shared ring for `target` at the compositor's canvas size, with one
    /// consumer (the shape every existing caller uses). Existing rings for that target are retired
    /// until their consumer releases the generation.
    pub fn enable_shared_target(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
    ) -> anyhow::Result<()> {
        self.enable_shared_target_for(target, format, 1)
    }

    /// [`Self::enable_shared_target`] with a consumer count (`1..=4`): every consumer of the same
    /// generation gets its own fence per slot. `1` is byte-for-byte today's protocol.
    ///
    /// The ring is allocated at *this* compositor's canvas size, so enable
    /// [`CanvasTarget::Vertical`] on the vertical renderer only: it composes the vertical canvas.
    pub fn enable_shared_target_for(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        #[cfg(windows)]
        {
            self.shared_preview_supported()
                .map_err(anyhow::Error::msg)?;
            let generation = SHARED_PREVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
            let ring = SharedCanvasRing::new(
                &self.device,
                (self.width, self.height),
                format,
                generation,
                consumers,
            )?;
            if let Some(old) = self.shared_rings[target.index()].take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            prune_retired_rings();
            self.shared_rings[target.index()] = Some(TargetRing {
                ring,
                content: [None; RING_SIZE],
            });
            self.shared_last[target.index()] = None;
            // B4: a new generation holds no preview picture yet, so the memo must not reuse the old
            // ring's publication.
            self.side_memo[target.index()] = None;
            if self.shared_live == Some(target) {
                self.shared_live = None;
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (target, format, consumers);
            anyhow::bail!("shared preview requires Direct3D 12 on Windows")
        }
    }

    /// Stops composing into `target`'s ring. A ring a consumer still holds stays alive.
    pub fn disable_shared_target(&mut self, target: CanvasTarget) {
        #[cfg(windows)]
        {
            if let Some(old) = self.shared_rings[target.index()].take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            // B4: nothing is published for this target any more, so nothing is reusable either.
            self.side_memo[target.index()] = None;
        }
        self.shared_last[target.index()] = None;
        if self.shared_live == Some(target) {
            self.shared_live = None;
        }
    }

    /// Stops publishing the program target (the old single-target API).
    pub fn disable_shared_preview(&mut self) {
        self.disable_shared_target(CanvasTarget::Program);
    }

    /// Enables the program ring (the old single-target API).
    pub fn enable_shared_preview(&mut self, format: SharedPreviewFormat) -> anyhow::Result<()> {
        self.enable_shared_target(CanvasTarget::Program, format)
    }

    /// Routes the next composition to the program ring (the old single-target API).
    pub fn set_shared_preview_live(&mut self, on: bool) {
        self.set_shared_target_live(on.then_some(CanvasTarget::Program));
    }

    /// Whether the next composition goes to `Some(target)`'s ring (or the private canvas for
    /// `None`). A target without a ring is refused, so the caller keeps the private path.
    pub fn set_shared_target_live(&mut self, target: Option<CanvasTarget>) {
        #[cfg(windows)]
        {
            self.shared_live = target.filter(|t| self.shared_rings[t.index()].is_some());
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            self.shared_live = None;
        }
    }

    /// Whether the next composition is destined for `target`'s ring.
    pub fn shared_target_live(&self, target: CanvasTarget) -> bool {
        self.shared_live == Some(target)
    }

    /// Whether the next composition is destined for a shared ring of any target (program, studio
    /// preview or vertical). A live ring must draw every composition: a memo hit would skip the
    /// submit the ring's consumer waits on, so `Renderer` turns the memo off while this is true.
    pub fn shared_preview_live(&self) -> bool {
        self.shared_live.is_some()
    }

    /// Metadata of the last slot submitted to `target`'s ring.
    pub fn shared_target(&self, target: CanvasTarget) -> Option<SharedPreview> {
        self.shared_last[target.index()].clone()
    }

    /// Metadata of the last program slot (the old single-target API).
    pub fn shared_preview(&self) -> Option<SharedPreview> {
        self.shared_target(CanvasTarget::Program)
    }

    /// VRAM held by `target`'s ring, if enabled (three canvases).
    pub fn shared_target_vram(&self, target: CanvasTarget) -> Option<u64> {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .map(|r| r.ring.vram_bytes())
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            None
        }
    }

    /// VRAM held by the program ring, if enabled (the old single-target API).
    pub fn shared_preview_vram(&self) -> Option<u64> {
        self.shared_target_vram(CanvasTarget::Program)
    }

    /// Consumers `target`'s ring serves per generation (0 when it has no ring).
    pub fn shared_target_consumers(&self, target: CanvasTarget) -> usize {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .map(|r| r.ring.consumers())
                .unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            0
        }
    }

    /// Whether a window currently holds `target`'s ring. The engine's own publication hold does
    /// not count: a target nobody displays must not compose.
    pub fn shared_target_held(&self, target: CanvasTarget) -> bool {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .is_some_and(|r| r.ring.is_held())
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            false
        }
    }
}
