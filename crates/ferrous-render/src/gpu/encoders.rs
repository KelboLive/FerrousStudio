//! The in-process encoder subsystem: attaching outputs to NVENC conversion groups, ticking and
//! feeding the encoders each frame, and polling their stats.
//!
//! Split out of `gpu.rs` so the encoder lifecycle lives in one place. These methods manage the
//! `encoders` ring and `encode_pts`; the NV12 draw dispatch (`encode`) and the encoder *types*
//! (`EncoderGroupKey`, `EncoderGroupOptions`, `EncoderAttachment`, ...) stay in `gpu.rs` - the types
//! are engine-facing and the draw path owns `encode`. Four private helpers are widened to
//! `pub(super)` because `record` (gpu.rs) calls `feed_encoders` and `take_pipeline_counters`
//! (gpu/perf.rs) calls `poll_encoder_stats`, `retain_live_encoder_groups` and `encoder_session_count`.
//! Pure code motion out of `gpu.rs`.

use super::*;

impl GpuCompositor {
    /// Marks the next composition as the program picture for output frame `pts` (or none).
    pub fn set_encode_pts(&mut self, pts: Option<u64>) {
        self.encode_pts = pts;
    }

    /// Attaches an output to a conversion group (B1/P0-1/P0-2).
    ///
    /// The group is chosen by what the picture needs ([`EncoderGroupKey`] + the output size,
    /// format and colour), so two outputs at the same size always share **one** BGRA slot set and
    /// **one** BGRA→NV12 conversion per frame. Within the group the output joins a running session
    /// when its encoding settings match (D5), otherwise a new session is opened on the same NV12
    /// ring. Either way the output gets its own bounded packet queue.
    ///
    /// Only on Windows with the D3D12 backend and an NVIDIA GPU; the error says why otherwise.
    pub fn add_encoder(
        &mut self,
        config: ferrous_nvenc::Config,
        options: EncoderGroupOptions,
    ) -> anyhow::Result<EncoderAttachment> {
        #[cfg(windows)]
        {
            use ferrous_nvenc::fabric::{ConversionKey, Conversions};
            use ferrous_nvenc::session::{GroupOptions, SessionGroup};
            use ferrous_nvenc::share::AttachOptions;

            anyhow::ensure!(self.shared_ok, "the compositor isn't on Direct3D 12");
            anyhow::ensure!(
                config.input == (self.width, self.height),
                "encoder input must be the canvas size"
            );
            let key = EncoderGroupKey::bgra(self.width, self.height);
            let conversion = ConversionKey::nv12(config.input, config.output);
            let attach_options = AttachOptions::new()
                .with_queue_capacity(options.queue_capacity)
                .with_overflow(options.overflow)
                .with_dynamic_bitrate(options.dynamic_bitrate);

            // 1. A conversion group already exists for this picture: join a session of it, or open
            //    a second session on the same shared NV12 ring when the encoding identity differs.
            if let Some(gi) = self
                .encoders
                .iter()
                .position(|g| g.key == key && g.conversion == conversion)
            {
                // 1a. Join a session whose encoding identity matches (P0-1). `group_accepts` is the
                //     cheap predicate; `attach_consumer` re-checks it and owns the final say.
                for si in 0..self.encoders[gi].sessions.len() {
                    let g = &self.encoders[gi];
                    let s = &g.sessions[si];
                    if !group_accepts(g.key, s.session.config(), s.hold_static, &config, options) {
                        if s.session.is_alive() {
                            // Say why two outputs of the same size did not share: the next person
                            // looking at a "2 sessions" log needs the hash and the reason.
                            log::info!(
                                "GPU encoder group {:#x} not reused for {:#x}: {}",
                                s.session.config_hash().raw(),
                                ferrous_nvenc::share::ConfigHash::of(&config).raw(),
                                if options.dynamic_bitrate {
                                    "the output changes bitrate while running"
                                } else if options.hold_static != s.hold_static {
                                    "hold-static behaviour differs"
                                } else if config.keyframe_interval_frames
                                    != s.session.config().keyframe_interval_frames
                                {
                                    "the keyframe cadence differs"
                                } else {
                                    "the encoding settings differ"
                                }
                            );
                        }
                        continue;
                    }
                    if !s.session.is_alive() {
                        continue;
                    }
                    match s.session.attach_consumer(&config, attach_options) {
                        Ok(consumer) => {
                            let consumers = s.session.consumer_count();
                            // A muxer that starts mid-GOP needs an IDR to decode; the next picture
                            // is made one for the whole session (the existing outputs see one
                            // extra IDR).
                            if consumers > 1 {
                                consumer.request_keyframe();
                            }
                            let hash = s.session.config_hash().raw();
                            let sessions = g.sessions.len();
                            log::info!(
                                "GPU encoder group {:#x}: attached output ({} consumers, sharing one {}x{} session and one conversion with {} session(s))",
                                hash,
                                consumers,
                                conversion.input.0,
                                conversion.input.1,
                                sessions
                            );
                            return Ok(EncoderAttachment {
                                key,
                                config_hash: hash,
                                stats: s.stats.clone(),
                                consumer,
                                session_consumers: consumers,
                                shared: true,
                                slot_shared: self.slot_shared,
                            });
                        }
                        // The session cannot serve this output (cadence, hash, closed): open
                        // another one on the group's ring below.
                        Err(e) => log::info!("encoder session not reused: {e}"),
                    }
                }

                // 1b. Same picture, different encoding identity: a second session reads the same
                //     conversions. This is B1's stream + record case when their profiles differ.
                let ring = Arc::clone(&self.encoders[gi].ring);
                let session = SessionGroup::new_on_ring(
                    ring,
                    config,
                    options.hold_static,
                    GroupOptions { idle_grace: None },
                )?;
                // `group_accepts` refuses to let anything join a dynamic-bitrate output, so the
                // flag is not passed here: it is alone by construction.
                let consumer = session.attach(attach_options.with_dynamic_bitrate(false))?;
                let hash = session.config_hash().raw();
                let stats = session
                    .stats()
                    .ok_or_else(|| anyhow::anyhow!("the encoder has no stats"))?;
                let nv12_pool = session.config().input_pool_size() as u64;
                self.encoders[gi].sessions.push(EncoderSession {
                    session,
                    hold_static: options.hold_static,
                    nv12_pool,
                    stats: stats.clone(),
                    seen: EncoderProgress::default(),
                });
                log::info!(
                    "GPU encoder group ({}x{} -> {}x{}): opened a second session {:#x} on the shared NV12 ring; one conversion now feeds {} sessions",
                    conversion.input.0,
                    conversion.input.1,
                    conversion.output.0,
                    conversion.output.1,
                    hash,
                    self.encoders[gi].sessions.len()
                );
                return Ok(EncoderAttachment {
                    key,
                    config_hash: hash,
                    stats,
                    consumer,
                    session_consumers: 1,
                    shared: false,
                    slot_shared: self.slot_shared,
                });
            }

            // 2. A new conversion group: one BGRA slot set, one ring, one session to start.
            // SAFETY: the hal device is borrowed only while the ring and the encoder are created;
            // the group keeps its own references to everything it shares with this device.
            let ring = unsafe {
                let hal = self
                    .device
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .ok_or_else(|| anyhow::anyhow!("not a D3D12 device"))?;
                Conversions::new(
                    hal.raw_device(),
                    conversion,
                    config.fps,
                    config.input_pool_size(),
                )?
            };
            let ready = ring.ready_fence();
            let size = wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            };
            let desc = wgpu::TextureDescriptor {
                label: Some("encoder slot"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                // D1-B composes into a slot, so the wrapper needs a render-target usage. The
                // underlying D3D11 texture is already a render target (the video processor reads
                // it); off by default because it is part of the measured experiment.
                usage: wgpu::TextureUsages::COPY_DST
                    | if self.slot_shared {
                        // D1-B: composed into (RENDER_ATTACHMENT) and read back by the test's parity
                        // check (COPY_SRC).
                        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
                    } else {
                        wgpu::TextureUsages::empty()
                    },
                view_formats: &[],
                texture_binding_view_dimension: None,
            };
            let hal_usage = if self.slot_shared {
                // The first recorded use is the composite render pass that draws into the slot.
                wgpu::TextureUses::COLOR_TARGET
            } else {
                wgpu::TextureUses::COPY_DST
            };
            let slots: Vec<wgpu::Texture> = ring
                .bg_resources()
                .iter()
                .map(|r| {
                    // SAFETY: a BGRA texture of the canvas size, kept alive by the ring (and by the
                    // extra reference given to wgpu here).
                    unsafe {
                        let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                            r.clone(),
                            wgpu::TextureFormat::Bgra8Unorm,
                            wgpu::TextureDimension::D2,
                            size,
                            1,
                            1,
                            None,
                        );
                        self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                            hal_tex, &desc, hal_usage,
                            // The ring's BG resources are created with a clear value, so their
                            // contents are valid; without this, wgpu's lazy clear fails against
                            // `clear_mode: None`.
                            true,
                        )
                    }
                })
                .collect();
            let slot_views: Vec<wgpu::TextureView> = if self.slot_shared {
                slots
                    .iter()
                    .map(|t| t.create_view(&Default::default()))
                    .collect()
            } else {
                Vec::new()
            };
            let session = SessionGroup::new_on_ring(
                Arc::clone(&ring),
                config,
                options.hold_static,
                GroupOptions { idle_grace: None },
            )?;
            // The session starts with no consumer; attach this output before the first frame.
            let consumer = session.attach(attach_options.with_dynamic_bitrate(false))?;
            let hash = session.config_hash().raw();
            let stats = session
                .stats()
                .ok_or_else(|| anyhow::anyhow!("the encoder has no stats"))?;
            let nv12_pool = session.config().input_pool_size() as u64;
            log::info!(
                "GPU encoder group ({}x{} -> {}x{}): opened session {:#x} with {} ring slot(s){}",
                conversion.input.0,
                conversion.input.1,
                conversion.output.0,
                conversion.output.1,
                hash,
                ring.depth(),
                if self.slot_shared {
                    ", composing into the slot (D1-B)"
                } else {
                    ""
                }
            );
            self.encoders.push(EncoderGroup {
                key,
                conversion,
                ring,
                slots,
                slot_views,
                ready,
                sessions: vec![EncoderSession {
                    session,
                    hold_static: options.hold_static,
                    nv12_pool,
                    stats: stats.clone(),
                    seen: EncoderProgress::default(),
                }],
                seen_conversions: 0,
                seen_dropped: 0,
                seen_stalled: 0,
            });
            Ok(EncoderAttachment {
                key,
                config_hash: hash,
                stats,
                consumer,
                session_consumers: 1,
                shared: false,
                slot_shared: self.slot_shared,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (config, options);
            anyhow::bail!("in-process hardware encoding is only available on Windows")
        }
    }

    /// Once per output frame, after the program picture: repeats the last picture for sessions that
    /// didn't get a new one, and drops sessions/groups that have ended.
    pub fn encoders_tick(&mut self, pts: u64) {
        #[cfg(windows)]
        {
            for g in &mut self.encoders {
                for s in &g.sessions {
                    s.session.tick(pts);
                }
            }
            // Every 5 s at 60 fps: what each session has done, so a stream that looks wrong can be
            // told apart (frames repeated or skipped, no bytes coming out) from the log.
            if pts > 0 && pts.is_multiple_of(300) {
                use std::sync::atomic::Ordering::Relaxed;
                self.poll_encoder_stats();
                for g in &self.encoders {
                    for s in &g.sessions {
                        let st = &s.stats;
                        log::info!(
                            "GPU encoder session {:#x} ({} consumer(s)): {}x{} -> {}x{}: {} frames encoded, {} repeated, {} held, {} skipped, {} KB out ({} NV12 inputs, {} conversions so far, {} refused by a full session queue)",
                            s.session.config_hash().raw(),
                            s.session.consumer_count(),
                            g.conversion.input.0,
                            g.conversion.input.1,
                            g.conversion.output.0,
                            g.conversion.output.1,
                            st.frames.load(Relaxed),
                            st.repeats.load(Relaxed),
                            st.idle.load(Relaxed),
                            st.skipped.load(Relaxed),
                            st.bytes.load(Relaxed) / 1024,
                            s.nv12_pool,
                            g.ring.conversions(),
                            g.ring.feed_refused()
                        );
                    }
                }
            }
            self.retain_live_encoder_groups();
            // R9: the poll itself is the counter take's job (`take_pipeline_counters` runs later in
            // the same frame and folds in the same deltas), so doing it here too walked every
            // session twice per encoding frame. The 5 s log above still polls for its own print.
        }
        #[cfg(not(windows))]
        let _ = pts;
    }

    /// Drops sessions whose encoder has ended (last consumer detached, output failed, encoder
    /// error), then groups with no sessions left.
    ///
    /// The worker thread has already exited when a session is dead, so `SessionGroup::drop` joins a
    /// finished thread and does not block the render thread. The group's ring is dropped with it;
    /// its conversion thread was told to stop and exits promptly.
    #[cfg(windows)]
    pub(super) fn retain_live_encoder_groups(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        for g in &mut self.encoders {
            g.sessions.retain(|s| {
                let alive = s.session.is_alive();
                if !alive {
                    log::info!(
                        "GPU encoder session {:#x} stopped ({} frames, {} repeated, {} skipped)",
                        s.session.config_hash().raw(),
                        s.stats.frames.load(Relaxed),
                        s.stats.repeats.load(Relaxed),
                        s.stats.skipped.load(Relaxed)
                    );
                }
                alive
            });
        }
        self.encoders.retain(|g| {
            let live = !g.sessions.is_empty();
            if !live {
                log::info!(
                    "GPU encoder conversion group ({}x{} -> {}x{}) closed after {} conversion(s), {} dropped, {} refused",
                    g.conversion.input.0,
                    g.conversion.input.1,
                    g.conversion.output.0,
                    g.conversion.output.1,
                    g.ring.conversions(),
                    g.ring.dropped(),
                    g.ring.feed_refused()
                );
            }
            live
        });
    }

    /// Makes the next picture of every session that holds static frames an IDR, so a receiver that
    /// joins while the scene is unchanged gets a fresh keyframe immediately.
    pub fn force_link_keyframes(&self) {
        #[cfg(windows)]
        for g in &self.encoders {
            for s in &g.sessions {
                if s.hold_static {
                    s.session.force_keyframe();
                }
            }
        }
    }

    /// Pictures the in-process encoders had to leave out so far, because the graphics card did not
    /// get to them in time. Falls when a session ends.
    pub fn encoder_skipped(&self) -> u64 {
        #[cfg(windows)]
        return self
            .encoders
            .iter()
            .flat_map(|g| &g.sessions)
            .map(|s| s.stats.skipped.load(std::sync::atomic::Ordering::Relaxed))
            .sum();
        #[cfg(not(windows))]
        0
    }

    /// Conversion groups currently encoding: at least one live session with an output attached.
    ///
    /// A group whose last output detached is on its way out; it must not keep the canvas composing.
    pub fn encoder_count(&self) -> usize {
        #[cfg(windows)]
        return self.encoders.iter().filter(|g| g.has_consumers()).count();
        #[cfg(not(windows))]
        0
    }

    /// Live sessions across all conversion groups (a gauge for the counters).
    #[cfg(windows)]
    pub(super) fn encoder_session_count(&self) -> usize {
        self.encoders
            .iter()
            .map(|g| g.live_sessions())
            .sum::<usize>()
    }

    /// Copies the canvas into each group's next free BGRA slot (in `enc`, before it is submitted)
    /// and stages the one fence signal the group's conversion waits for.
    ///
    /// One copy and one signal per conversion group, no matter how many sessions or outputs are
    /// attached (P0-2 / D1-A). In the D1-B prototype the current frame may already have been composed
    /// into a group's slot; that group only gets its fence and submit.
    #[cfg(windows)]
    pub(super) fn feed_encoders(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
    ) -> Vec<(usize, ferrous_nvenc::fabric::Pending, u64)> {
        let Some(pts) = self.encode_pts.take() else {
            return Vec::new();
        };
        let prepared = self.slot_compose.take();
        // Clone the handle (cheap) before the encoders are borrowed mutably below.
        let canvas = self.target.clone();
        let Some(canvas) = canvas else {
            return Vec::new();
        };
        let mut fed = Vec::new();
        let size = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        };
        for (k, g) in self.encoders.iter_mut().enumerate() {
            // A group whose last output detached is closing: copying into it would be wasted work
            // (and its sinks already told the workers to stop).
            if !g.has_consumers() {
                continue;
            }
            let direct = match prepared {
                Some((group, pending)) if group == k => Some(pending),
                _ => None,
            };
            let Some(p) = direct.or_else(|| g.ring.begin()) else {
                continue;
            };
            if direct.is_none() {
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &canvas,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &g.slots[p.slot],
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    size,
                );
                self.pipe.canvas_copies += 1;
                self.pipe.encoder_slot_copies += 1;
            } else {
                // The picture is already in the slot: the composite pass drew it there.
                self.pipe.encoder_direct_composes += 1;
            }
            // SAFETY: staging a signal on wgpu's own D3D12 queue for its next submit (ours, right
            // after). One signal covers the group's single conversion, hence every session.
            unsafe {
                if let Some(q) = self.queue.as_hal::<wgpu::hal::api::Dx12>() {
                    q.add_signal_fence(g.ready.clone(), p.value);
                }
            }
            // One picture, one conversion, N encodes.
            self.pipe.encoder_conversions += 1;
            self.pipe.encode_submits += g.live_sessions() as u64;
            fed.push((k, p, pts));
        }
        fed
    }

    /// Folds the encoder threads' counters into [`Self::pipe`]. Deltas, so a poll in `encoders_tick`
    /// and a later one in `take_pipeline_counters` don't count the same picture twice.
    #[cfg(windows)]
    pub(super) fn poll_encoder_stats(&mut self) {
        // R9: nothing attached, nothing to sweep. Both callers (the counter take, and the periodic
        // log tick every 300 frames) reach this with an empty list on an idle compositor.
        if self.encoders.is_empty() {
            return;
        }
        self.pipe.encoder_polls += 1;
        use std::sync::atomic::Ordering::Relaxed;
        for g in &mut self.encoders {
            let conversions = g.ring.conversions();
            let dropped = g.ring.dropped();
            let stalled = g.ring.stalled();
            self.pipe.video_processor_blits += conversions.saturating_sub(g.seen_conversions);
            self.pipe.encoder_dropped_frames += dropped.saturating_sub(g.seen_dropped);
            // A frame the ring could not take is one the render thread left out, exactly like a
            // busy encoder slot in the pre-B1 path.
            self.pipe.skipped_frames += stalled.saturating_sub(g.seen_stalled);
            g.seen_conversions = conversions;
            g.seen_dropped = dropped;
            g.seen_stalled = stalled;
            for s in &mut g.sessions {
                let repeats = s.stats.repeats.load(Relaxed);
                let idle = s.stats.idle.load(Relaxed);
                let skipped = s.stats.skipped.load(Relaxed);
                self.pipe.frame_repeats += repeats.saturating_sub(s.seen.repeats);
                // A repeat re-encodes the same NV12 slot: no copy. The counter stays in the
                // pipeline report so a regression that reintroduces one is visible.
                self.pipe.idle_holds += idle.saturating_sub(s.seen.idle);
                self.pipe.skipped_frames += skipped.saturating_sub(s.seen.skipped);
                s.seen = EncoderProgress {
                    repeats,
                    idle,
                    skipped,
                };
            }
        }
    }
}
