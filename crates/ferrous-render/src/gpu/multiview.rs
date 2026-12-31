//! The multiview grid's sheet ring: the public surface for enabling, composing and querying the
//! sheet that the multiview grid publishes into, plus its prepare helper.
//!
//! Split out of `gpu.rs` so the sheet-ring feature lives in one place. These methods manage
//! `multiview_sheet` / `multiview_sheet_timing` / `last_multiview_sheet_gpu_ms`; the sheet's timing
//! is collected by `record_scratch` and the cells are drawn by `record_side_cells`, which stay in
//! `gpu.rs` next to the rest of the record path. Every method here is `pub` (engine-facing) or
//! called only from within this module, so no visibility is widened. Pure code motion out of
//! `gpu.rs`.

use super::*;

impl GpuCompositor {
    /// Enables the multiview grid's sheet ring at `size` (`columns * tile_w` by `rows * tile_h`),
    /// with `consumers` fences per generation (the grid item takes one).
    ///
    /// This is **not** a [`CanvasTarget`]: the ring is allocated at a size this compositor does not
    /// compose at, it is filled by [`Self::compose_multiview_sheet`] and nothing else, and it never
    /// appears in `shared_preview_cfg` — so it cannot make the programme compose at the base size
    /// (`force_base`), which is the trap the thumbnail carousel in `ferrous-engine` falls into
    /// (`MULTIVIEW-DESIGN.md` 1.2).
    pub fn enable_multiview_sheet(
        &mut self,
        size: (u32, u32),
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(size.0 > 0 && size.1 > 0, "tile sheet size must be non-zero");
        #[cfg(windows)]
        {
            self.shared_preview_supported()
                .map_err(anyhow::Error::msg)?;
            let generation = SHARED_PREVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
            let ring = SharedCanvasRing::new(&self.device, size, format, generation, consumers)?;
            if let Some(old) = self.multiview_sheet.take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            prune_retired_rings();
            self.multiview_sheet = Some(TileSheet {
                ring,
                size,
                memo: Vec::new(),
                last: None,
                last_ms: None,
                drawn: 0,
            });
            self.last_multiview_sheet_gpu_ms = None;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (size, format, consumers);
            anyhow::bail!("shared preview requires Direct3D 12 on Windows")
        }
    }

    /// Stops composing the multiview sheet. A ring a consumer still holds stays alive.
    pub fn disable_multiview_sheet(&mut self) {
        #[cfg(windows)]
        {
            if let Some(old) = self.multiview_sheet.take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
        }
        self.last_multiview_sheet_gpu_ms = None;
    }

    /// The sheet size the grid's ring is allocated at (`None` when it has no ring).
    pub fn multiview_sheet_size(&self) -> Option<(u32, u32)> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map(|s| s.size)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Metadata of the last slot published into the sheet ring.
    pub fn multiview_sheet(&self) -> Option<SharedPreview> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().and_then(|s| s.last.clone())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// On the window's own device (see [`share_window_device`]): the slot the sheet last published,
    /// as a texture the window samples directly, and the generation to register it under. No
    /// read-back and no copy — the ring's canvases are built on the device the window draws with.
    ///
    /// `None` on a compositor with a device of its own (there is nothing the window can sample),
    /// before the sheet has published, and once the grid is withdrawn.
    ///
    /// The generation moves when the **slot** does: the ring rotates three canvases, so the window
    /// re-points its texture on the publishes that land in a different slot
    /// (`register_window_preview`'s rule). A still sheet publishes nothing, so the texture, the
    /// generation and the serial all stand until a cell actually changes.
    pub fn window_multiview_sheet(&self) -> Option<(wgpu::Texture, u64)> {
        #[cfg(windows)]
        {
            if !self.on_window {
                return None;
            }
            let sheet = self.multiview_sheet.as_ref()?;
            let published = sheet.last.as_ref()?;
            let slot = usize::try_from(published.slot).ok()?;
            if slot >= published.ring_size as usize {
                return None;
            }
            Some((
                sheet.ring.slot_texture(slot).clone(),
                // Unique per (ring, slot): the ring's generation is process-unique and the slot
                // is 0..3, so 4 is a wide enough stride to keep every pair distinct.
                published
                    .generation
                    .wrapping_mul(4)
                    .wrapping_add(u64::from(published.slot)),
            ))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Whether a window currently holds the sheet ring (the engine's publication hold does not count).
    pub fn multiview_sheet_held(&self) -> bool {
        #[cfg(windows)]
        {
            self.multiview_sheet
                .as_ref()
                .is_some_and(|s| s.ring.is_held())
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Consumers the sheet ring serves per generation (0 when it has no ring).
    pub fn multiview_sheet_consumers(&self) -> usize {
        #[cfg(windows)]
        {
            self.multiview_sheet
                .as_ref()
                .map(|s| s.ring.consumers())
                .unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// VRAM held by the sheet ring (three canvases at the sheet size).
    pub fn multiview_sheet_vram(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map(|s| s.ring.vram_bytes())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// GPU time of the last multiview sheet compose that could be read (milliseconds). It is the
    /// **whole pass** — the cells drawn together — so a per-tile figure divides it by
    /// [`Self::multiview_sheet_drawn`].
    pub fn last_multiview_sheet_gpu_ms(&self) -> Option<f32> {
        self.last_multiview_sheet_gpu_ms
    }

    /// How many cells the last sheet publish drew (0 when every cell was reused, or when the call
    /// reused the previous publication).
    pub fn multiview_sheet_drawn(&self) -> u32 {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map_or(0, |s| s.drawn)
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// Composes `tiles` into the sheet ring and publishes it, as a side render: no read-back, no
    /// damage plan, no prefix cache, no encoder slot, and nothing on the programme's path.
    ///
    /// Every tile whose layers or serial changed since it was last drawn **into the selected slot**
    /// is redrawn; a tile whose memo still describes that slot keeps its pixels, so a still tile
    /// costs nothing (B4's memo, per cell). One prepare writes one layer table, one render pass
    /// draws the due cells with a scissor each, and one submit publishes the slot — so a frame that
    /// draws all nine tiles is still one pass, and `compose passes` rises by one, not by nine.
    ///
    /// Returns `None` when the sheet has no ring (CPU backend, not enabled, or a ring that failed).
    pub fn compose_multiview_sheet(
        &mut self,
        tiles: &[MultiviewTile<'_>],
    ) -> Option<SharedPreview> {
        #[cfg(windows)]
        {
            let (generation, next, next_free) = {
                let sheet = self.multiview_sheet.as_ref()?;
                (
                    sheet.ring.generation(),
                    sheet.ring.next_index(),
                    sheet.ring.next_is_free(),
                )
            };
            // The cells a slot holds are remembered per slot: the ring rotates three canvases, and a
            // cell drawn into slot 0 is *not* in slot 1 until it is drawn there. A memo is reusable
            // when it describes the same cell, in the same slot, from the same generation, serial
            // and layer inputs.
            let reusable = |sheet: &TileSheet, slot: usize, tile: &MultiviewTile<'_>| {
                sheet.memo.iter().any(|memo| {
                    memo.slot == slot
                        && memo.index == tile.index
                        && memo.cell == tile.cell
                        && memo.generation == generation
                        && memo.serial == tile.serial
                        && crate::same_inputs(&memo.inputs, tile.layers)
                })
            };
            if let Some(sheet) = self.multiview_sheet.as_mut() {
                sheet
                    .memo
                    .retain(|memo| tiles.iter().any(|tile| tile.index == memo.index));
                // Nothing to do at all: the slot `prepare` would take already holds every tile, so
                // the previous publication stands unchanged (no submit, no fence, no pass). Only
                // safe while that slot is free, i.e. while `prepare` is certain to take it.
                if next_free
                    && sheet.last.is_some()
                    && tiles.iter().all(|tile| reusable(sheet, next, tile))
                {
                    self.side_held.clear();
                    sheet.drawn = 0;
                    return sheet.last.clone();
                }
            }
            let slot = self.begin_sheet_frame()?;
            // Which of the chosen slot's cells are stale?
            let dirty: Vec<usize> = {
                let sheet = self.multiview_sheet.as_ref()?;
                tiles
                    .iter()
                    .enumerate()
                    .filter(|(_, tile)| !reusable(sheet, slot, tile))
                    .map(|(i, _)| i)
                    .collect()
            };
            let view = self.multiview_sheet.as_ref()?.ring.slot_view(slot).clone();
            if dirty.is_empty() {
                // The slot already holds every tile: publish it as is. The submit is still needed
                // because the ring staged this slot's fence signal on it.
                #[cfg(windows)]
                if let Some(sheet) = self.multiview_sheet.as_mut() {
                    let _ = sheet.ring.guard_before_submit(&self.queue, slot);
                }
                let _ = self.queue.submit([self
                    .device
                    .create_command_encoder(&Default::default())
                    .finish()]);
                settle(&self.queue);
                if let Some(sheet) = self.multiview_sheet.as_mut() {
                    let published = sheet.ring.publish(slot);
                    sheet.last = Some(published.clone());
                    sheet.drawn = 0;
                    return Some(published);
                }
                return None;
            }
            // One flat layer list for every due cell; `cells` keeps one (rect, range) per cell so the
            // pass can scissor each cell and the layer indices stay meaningful after `prepare` drops
            // the layers that would draw nothing.
            let mut flat: Vec<Layer<'_>> = Vec::new();
            let mut ranges: Vec<([u32; 4], std::ops::Range<usize>)> = Vec::new();
            let mut cell_of_layer: Vec<usize> = Vec::new();
            for &i in &dirty {
                let tile = &tiles[i];
                let at = ranges.len();
                let start = flat.len();
                for layer in tile.layers {
                    flat.push(Layer {
                        frame: layer.frame,
                        transform: layer.transform,
                        filters: layer.filters,
                    });
                    cell_of_layer.push(at);
                }
                ranges.push((tile.cell, start..flat.len()));
            }
            let size = self.multiview_sheet.as_ref()?.size;
            let (groups, index_of) = self.prepare_sheet(&flat, size);
            // Rebuild the cells against the groups that survived: `prepare` drops a layer whose
            // frame, size or scale would draw nothing, so group order matches `index_of`. A cell
            // whose layers all dropped still gets an entry (an empty range): it is repainted to
            // black instead of keeping the previous picture.
            let cells: Vec<([u32; 4], std::ops::Range<usize>)> = {
                let mut out: Vec<([u32; 4], std::ops::Range<usize>)> = Vec::new();
                let mut group_at = 0usize;
                for (k, (rect, _)) in ranges.iter().enumerate() {
                    let start = group_at;
                    while group_at < index_of.len() && cell_of_layer[index_of[group_at]] == k {
                        group_at += 1;
                    }
                    out.push((*rect, start..group_at));
                }
                out
            };
            self.record_side_cells(&groups, &cells, &view, Some(SideGuard::Sheet(slot)));
            self.scratch.groups = groups;
            self.scratch.inputs = index_of;
            let published = self.multiview_sheet.as_mut()?.ring.publish(slot);
            {
                let sheet = self.multiview_sheet.as_mut()?;
                sheet.last = Some(published.clone());
                sheet.drawn = cells.len() as u32;
                for &i in &dirty {
                    let tile = &tiles[i];
                    sheet
                        .memo
                        .retain(|memo| !(memo.slot == slot && memo.index == tile.index));
                    sheet.memo.push(TileMemo {
                        slot,
                        index: tile.index,
                        cell: tile.cell,
                        serial: tile.serial,
                        generation,
                        inputs: crate::inputs_of(tile.layers),
                    });
                }
            }
            self.last_multiview_sheet_gpu_ms = self
                .multiview_sheet
                .as_ref()
                .and_then(|sheet| sheet.last_ms);
            Some(published)
        }
        #[cfg(not(windows))]
        {
            let _ = tiles;
            None
        }
    }

    /// Picks and stages the sheet ring's next slot before a submit.
    #[cfg(windows)]
    fn begin_sheet_frame(&mut self) -> Option<usize> {
        let Self {
            multiview_sheet,
            queue,
            ..
        } = self;
        let sheet = multiview_sheet.as_mut()?;
        match sheet.ring.prepare(queue) {
            Ok(slot) => Some(slot),
            Err(error) => {
                log::error!("multiview sheet: {error:#}; the grid keeps the schematic");
                *multiview_sheet = None;
                None
            }
        }
    }

    /// [`Self::prepare_side`] for the multiview sheet: the layers are authored in the sheet's own
    /// pixels, so the layer table is built against `canvas` (the sheet) instead of this
    /// compositor's canvas. Returns the input layer index of every group it produced, so a caller
    /// that draws several regions of one sheet can map groups back to their cells.
    fn prepare_sheet(
        &mut self,
        layers: &[Layer<'_>],
        canvas: (u32, u32),
    ) -> (Vec<DrawnLayer>, Vec<usize>) {
        self.sheet_held.clear();
        self.sheet_preparing = true;
        let (groups, _draw_prefix, index_of) = self.prepare_mode(layers, &[], true, false, canvas);
        self.sheet_preparing = false;
        (groups, index_of)
    }
}
