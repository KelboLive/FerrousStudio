//! Ferrous Link management.
//!
//! This module contains functions for managing Ferrous Link connections,
//! including starting/stopping links, applying link settings, and handling
//! link encoder failures.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_audio::AudioEngine;
use ferrous_core::Settings;

use crate::*;

pub(crate) struct ActiveLink {
    pub(crate) cfg: ferrous_core::LinkOutputSettings,
    pub(crate) sender: Arc<ferrous_link::LinkSender>,
    /// The shared GPU encoder consumer this link drains, when its Hardware codec runs in process.
    /// (Held only for its Drop: releasing it detaches the consumer.)
    pub(crate) _encoder_lease: Option<EncoderLease>,
    /// Link frames per second and the canvas rate they are sampled from. The push is driven by
    /// `frame_no`, not wall-clock elapsed time, so a slow tick cannot silently skip a 16.7 ms slot.
    pub(crate) fps: u32,
    pub(crate) canvas_fps: u32,
    pub(crate) last_due: u64,
    pub(crate) audio_stop: Arc<AtomicBool>,
}

impl Drop for ActiveLink {
    fn drop(&mut self) {
        self.audio_stop.store(true, Ordering::Relaxed);
    }
}

/// Shuts senders down completely, so a restarted link gets its own port back. Each link's audio thread
/// holds a reference to its sender and lets go within ~100 ms of being told to stop; starting the new
/// sender before that found the port still taken and moved to the next one, so receivers had to be
/// pointed at a new port after every settings change.
fn stop_links(old: Vec<ActiveLink>) {
    let deadline = Instant::now() + Duration::from_millis(500);
    for l in old {
        let sender = l.sender.clone();
        drop(l); // signals its audio thread to stop
        while Arc::strong_count(&sender) > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        drop(sender); // the last reference: closes the listener and records the port as just released
    }
}

/// A Link's resolved frame rate: its own setting capped to the canvas rate, and 0 means "the canvas".
pub(crate) fn link_fps(
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
) -> u32 {
    if cfg.fps == 0 {
        v.fps
    } else {
        cfg.fps.min(v.fps)
    }
}

/// A Link's resolved wire size: 0 = the canvas, and both axes made even for the encoders.
fn link_size(
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
) -> (u32, u32) {
    if cfg.width == 0 || cfg.height == 0 {
        (v.base_width, v.base_height)
    } else {
        (cfg.width & !1, cfg.height & !1)
    }
}

/// The sender config a Link's settings describe at start. The engine may later change
/// `external_stream` (a GPU-encoded Hardware link); that is the engine's choice, not a setting, so a
/// hot apply keeps the live value.
pub(crate) fn link_sender_config(
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> ferrous_link::sender::SenderConfig {
    let (width, height) = link_size(cfg, v);
    ferrous_link::sender::SenderConfig {
        name: cfg.name.clone(),
        codec: cfg.codec.clone(),
        width,
        height,
        fps: link_fps(cfg, v),
        port: cfg.port,
        pin: cfg.pin.clone(),
        audio: cfg.audio,
        ffmpeg: ffmpeg.to_path_buf(),
        external_stream: false,
    }
}

/// One Link's mixer feed: a track subscription pumped into the sender until `stop` is set. Returning
/// the flag is what lets a live audio on/off start and end the feed (AUDIT-LINK-FULL L14).
fn spawn_link_audio_feed(
    audio: &AudioEngine,
    sender: &Arc<ferrous_link::LinkSender>,
    track: usize,
) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let rx = audio.subscribe_track(track);
    let (s, st) = (sender.clone(), stop.clone());
    thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
                s.push_audio(&chunk);
            }
        }
    });
    stop
}

/// Starts one Ferrous Link output (its sender, in-process GPU encoder when it can, and audio feed).
/// Waits for the render thread when it asks for a GPU encoder, so it must not run on that thread.
fn start_active_link(
    shared: &Shared,
    audio: &AudioEngine,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
    cfg: &ferrous_core::LinkOutputSettings,
) -> Option<ActiveLink> {
    let fps = link_fps(cfg, v);
    let sc = link_sender_config(cfg, v, ffmpeg);
    match start_link_sender(shared, sc, cfg, v) {
        Ok((sender, encoder_lease)) => {
            let sender = Arc::new(sender);
            let audio_stop = if cfg.audio {
                spawn_link_audio_feed(audio, &sender, cfg.audio_track)
            } else {
                Arc::new(AtomicBool::new(false))
            };
            let _ = shared.events.try_send(EngineEvent::Info(format!(
                "Ferrous Link \"{}\" ready on port {}",
                cfg.name, sender.port
            )));
            Some(ActiveLink {
                cfg: cfg.clone(),
                sender,
                _encoder_lease: encoder_lease,
                fps: fps.max(1),
                canvas_fps: v.fps.max(1),
                last_due: u64::MAX,
                audio_stop,
            })
        }
        Err(e) => {
            let _ = shared.events.try_send(EngineEvent::Error(format!(
                "Ferrous Link \"{}\" failed: {e}",
                cfg.name
            )));
            None
        }
    }
}

/// The fields the engine owns that a [`ferrous_link::sender::SenderConfig`] cannot carry: the target
/// scene/source (the push path and the GPU-encoder choice are built from it), the mixer track
/// subscription, and the resolved frame rate the cadence uses. A change to any of them restarts the
/// Link; everything else is the sender's own diff.
fn link_rebuild_reason(
    link: &ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    fps: u32,
) -> Option<&'static str> {
    if link.cfg.target != cfg.target {
        return Some(
            "the target scene/source is fixed when the Link starts (and decides whether the GPU \
             encoder can be used)",
        );
    }
    if link.cfg.audio_track != cfg.audio_track {
        return Some("the mixer track subscription is created when the Link starts");
    }
    if link.fps != fps.max(1) {
        return Some(
            "the resolved frame rate changed; the receiver's frame period comes from the Hello",
        );
    }
    None
}

/// Applies a new settings value to one **running** Link (AUDIT-LINK-FULL L14).
///
/// `None` means it was absorbed in place: the sender keeps every receiver connected (quality and
/// audio are hot), and the engine's own per-frame bookkeeping is updated. `Some(reason)` means this
/// Link must be stopped and started again; `reason` names the first field that cannot change under
/// live receivers and is what the caller logs.
pub(crate) fn apply_link_settings(
    link: &mut ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> Option<String> {
    let fps = link_fps(cfg, v);
    if let Some(reason) = link_rebuild_reason(link, cfg, fps) {
        return Some(reason.to_string());
    }
    // Start from what the live sender is actually running (the engine chose `external_stream` for a
    // GPU-encoded Hardware link) and overlay only the settings fields.
    let mut next = link.sender.config();
    next.name = cfg.name.clone();
    next.codec = cfg.codec.clone();
    let (width, height) = link_size(cfg, v);
    next.width = width;
    next.height = height;
    next.fps = fps;
    next.port = cfg.port;
    next.pin = cfg.pin.clone();
    next.audio = cfg.audio;
    next.ffmpeg = ffmpeg.to_path_buf();
    let report = link.sender.apply(&next);
    if report.needs_rebuild() {
        return Some(report.summary());
    }
    link.cfg = cfg.clone();
    link.fps = fps.max(1);
    link.canvas_fps = v.fps.max(1);
    // The cadence changed meaning: push on the next frame rather than waiting for a due tick that may
    // already have passed.
    link.last_due = u64::MAX;
    None
}

/// The engine half of a hot audio on/off (L14): the sender's gate is already updated by
/// [`apply_link_settings`], but a feed has to exist for anything to arrive. Off stops the pump; on
/// starts a subscription to the same track (`audio_track` itself is a rebuild).
fn hot_apply_link_audio(
    audio: &AudioEngine,
    link: &mut ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    was_audio: bool,
) {
    if was_audio == cfg.audio {
        return;
    }
    if cfg.audio {
        link.audio_stop = spawn_link_audio_feed(audio, &link.sender, cfg.audio_track);
    } else {
        link.audio_stop.store(true, Ordering::Relaxed);
        // A fresh flag so a later enable starts clean; the old feed only watches the old one.
        link.audio_stop = Arc::new(AtomicBool::new(true));
    }
}

/// Starts/stops Ferrous Link outputs to match the settings.
///
/// A settings apply pairs each configured Link with the sender that was running it and calls
/// [`ferrous_link::sender::LinkSender::apply`]: a quality or audio change is absorbed in place and
/// **no receiver reconnects**. Only a Link whose diff names a session fact (codec, size, fps, port,
/// PIN, name, encoder source) or an engine-owned field ([`link_rebuild_reason`]) is stopped and
/// started again. `force_restart` keeps the old behaviour for a replaced render/audio pipeline: every
/// sender is rebuilt on the new one.
pub(crate) fn sync_links(
    shared: &Shared,
    audio: &AudioEngine,
    settings: &Settings,
    force_restart: bool,
) {
    let ffmpeg = ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path);
    let enabled: Vec<&ferrous_core::LinkOutputSettings> =
        settings.links.iter().filter(|l| l.enabled).collect();
    // Take the running senders out of the shared list (the render thread must not hold it while a
    // start waits for it). Old links that no configured Link claims are stopped below.
    let mut old = std::mem::take(&mut *shared.links.lock()).into_iter();
    let mut slots: Vec<Option<ActiveLink>> = (0..enabled.len()).map(|_| None).collect();
    let mut to_stop: Vec<ActiveLink> = Vec::new();
    let mut to_start: Vec<(usize, ferrous_core::LinkOutputSettings)> = Vec::new();
    for (i, cfg) in enabled.iter().enumerate() {
        let Some(mut link) = old.next() else {
            to_start.push((i, (*cfg).clone()));
            continue;
        };
        let reason = if force_restart {
            Some("the render/audio pipeline was replaced".to_string())
        } else {
            let was_audio = link.cfg.audio;
            let reason = apply_link_settings(&mut link, cfg, &settings.video, &ffmpeg);
            if reason.is_none() {
                hot_apply_link_audio(audio, &mut link, cfg, was_audio);
            }
            reason
        };
        match reason {
            None => slots[i] = Some(link),
            Some(reason) => {
                // The sender logged any of its own fields (a codec change, and so on); this names the
                // Link and covers the fields only the engine can see (target, track, resolved fps).
                log::warn!(
                    "Ferrous Link \"{}\": restarting the sender ({reason}), so its receivers reconnect",
                    cfg.name
                );
                to_stop.push(link);
                to_start.push((i, (*cfg).clone()));
            }
        }
    }
    // A Link that was removed or disabled is stopped too.
    to_stop.extend(old);
    // Stop and start outside the lock: a stop waits for the audio feed (up to 500 ms) and a start may
    // wait for the render thread.
    stop_links(to_stop);
    for (i, cfg) in to_start {
        if let Some(link) = start_active_link(shared, audio, &settings.video, &ffmpeg, &cfg) {
            slots[i] = Some(link);
        }
    }
    *shared.links.lock() = slots.into_iter().flatten().collect();
}

/// After a device rebuild: restarts the Link senders whose encoder ran in process (their session died
/// with the old device) on the same settings and port, leaving FFmpeg-encoded links alone. The new
/// sender asks the render thread for a session on the new compositor, so a CPU fallback degrades to
/// the FFmpeg encoder exactly as a Link started on the CPU compositor does. Returns how many links
/// were restarted.
fn restart_gpu_links(
    shared: &Shared,
    audio: &AudioEngine,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> usize {
    let gpu: Vec<ActiveLink> = {
        let mut links = shared.links.lock();
        let (gpu, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut *links)
            .into_iter()
            .partition(|l| l._encoder_lease.is_some());
        *links = keep;
        gpu
    };
    if gpu.is_empty() {
        return 0;
    }
    let cfgs: Vec<_> = gpu.iter().map(|l| l.cfg.clone()).collect();
    stop_links(gpu);
    let started: Vec<ActiveLink> = cfgs
        .iter()
        .filter_map(|cfg| start_active_link(shared, audio, v, ffmpeg, cfg))
        .collect();
    let n = started.len();
    shared.links.lock().extend(started);
    n
}

/// Runs [`restart_gpu_links`] on a helper thread (it waits for the render thread, which called this).
/// One at a time: a second rebuild while one runs makes it go round once more.
pub(crate) fn spawn_link_restart(
    shared: &Arc<Shared>,
    audio: &Arc<AudioEngine>,
    video: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) {
    if shared.links_busy.swap(true, Ordering::AcqRel) {
        shared.links_again.store(true, Ordering::Release);
        return;
    }
    let (shared_t, audio, video, ffmpeg) = (
        shared.clone(),
        audio.clone(),
        video.clone(),
        ffmpeg.to_path_buf(),
    );
    let spawned = thread::Builder::new()
        .name("link-restart".into())
        .spawn(move || {
            loop {
                if restart_gpu_links(&shared_t, &audio, &video, &ffmpeg) > 0 {
                    shared_t.link_keyframe_due.store(true, Ordering::Relaxed);
                }
                if !shared_t.links_again.swap(false, Ordering::AcqRel) {
                    break;
                }
            }
            shared_t.links_busy.store(false, Ordering::Release);
        });
    if let Err(e) = spawned {
        shared.links_busy.store(false, Ordering::Release);
        log::warn!("link restart thread: {e}");
    }
}

/// Which encoders ended on their own while a Link was using them.
///
/// The first time may be the graphics card being reset, so the Link simply starts again. Twice in
/// a minute means this encoder does not work here: Links then use FFmpeg until the app restarts.
#[derive(Default)]
pub(crate) struct LinkEncoderFailures(HashMap<String, (Instant, bool)>);

impl LinkEncoderFailures {
    const SOON: Duration = Duration::from_secs(60);

    /// Notes a failure; `true` when the encoder is now given up on.
    pub(crate) fn note(&mut self, encoder: &str, now: Instant) -> bool {
        let entry = self.0.get_mut(encoder);
        let off = entry.is_some_and(|(at, off)| {
            *off |= now.duration_since(*at) < Self::SOON;
            *at = now;
            *off
        });
        self.0.insert(encoder.to_owned(), (now, off));
        off
    }

    pub(crate) fn given_up(&self, encoder: &str) -> bool {
        self.0.get(encoder).is_some_and(|(_, off)| *off)
    }
}

/// Finds Links whose in-process encoder ended although nobody stopped it, and notes it. `true` when
/// there was one, so the Links on such encoders have to be started again.
pub(crate) fn note_dead_link_encoders(shared: &Shared, now: Instant) -> bool {
    let dead: Vec<(String, String)> = shared
        .links
        .lock()
        .iter()
        .filter(|l| {
            l._encoder_lease.as_ref().is_some_and(|lease| {
                let ended =
                    lease.done.load(Ordering::Acquire) && !lease.stop.load(Ordering::Relaxed);
                // Marked as stopped, so it is noted once however long the restart takes.
                lease.stop.store(
                    ended || lease.stop.load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                ended
            })
        })
        .filter_map(|l| match &l.cfg.codec {
            ferrous_core::LinkCodec::Hardware { encoder, .. } => {
                Some((l.cfg.name.trim().to_owned(), encoder.clone()))
            }
            _ => None,
        })
        .collect();
    for (name, encoder) in &dead {
        let off = shared.link_encoder_failures.lock().note(encoder, now);
        log::warn!(
            "Ferrous Link \"{name}\": the built-in {encoder} encoder stopped; starting it again{}",
            if off { " with FFmpeg" } else { "" }
        );
        if off {
            let _ = shared.events.try_send(EngineEvent::Info(format!(
                "Ferrous Link \"{name}\" now encodes with FFmpeg: the built-in encoder stopped twice"
            )));
        }
    }
    !dead.is_empty()
}

/// Notices when a game leaves the encoders so little of the graphics card that pictures go missing.
#[derive(Default)]
pub(crate) struct StarvedWatch {
    skipped: u64,
    since: Option<Instant>,
    /// Checks in a row that were bad.
    bad: u32,
    said: Option<Instant>,
}

impl StarvedWatch {
    const EVERY: Duration = Duration::from_secs(5);
    const AGAIN: Duration = Duration::from_secs(15 * 60);

    /// `skipped` is the running total. `true` when it is time to tell the user: more than one
    /// picture in twenty missing for ten seconds, and not told within the last quarter of an hour.
    pub(crate) fn step(&mut self, skipped: u64, fps: u32, now: Instant) -> bool {
        let Some(since) = self.since else {
            (self.since, self.skipped) = (Some(now), skipped);
            return false;
        };
        let secs = now.duration_since(since);
        if secs < Self::EVERY {
            return false;
        }
        // A session that ended takes its count with it.
        let missing = skipped.saturating_sub(self.skipped) as f32 / secs.as_secs_f32();
        (self.since, self.skipped) = (Some(now), skipped);
        self.bad = if missing > fps as f32 / 20.0 {
            self.bad + 1
        } else {
            0
        };
        let tell = self.bad >= 2 && self.said.is_none_or(|at| now - at >= Self::AGAIN);
        if tell {
            self.said = Some(now);
        }
        tell
    }
}

/// What to say then. The setting is only worth naming while it is off.
pub(crate) fn starved_message(goes_first: bool) -> String {
    let fix = if goes_first {
        "Limit your game's frame rate to leave some room."
    } else {
        "In Settings, Video, turn on \"Let Ferrous Studio go first on the graphics card\", or limit \
         your game's frame rate."
    };
    format!("Your video is skipping pictures: a game is using the whole graphics card. {fix}")
}

/// Starts a link's sender. A Hardware link of the program picture with an NVIDIA encoder is fed by an
/// in-process GPU encoder straight from the canvas (no read-back, no FFmpeg on this PC), the way
/// recording is; anything else, or any failure starting that, uses the FFmpeg encoder.
fn start_link_sender(
    shared: &Shared,
    mut sc: ferrous_link::sender::SenderConfig,
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
) -> anyhow::Result<(ferrous_link::LinkSender, Option<EncoderLease>)> {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Rate, TargetProfile};
    let gpu = match &cfg.codec {
        ferrous_core::LinkCodec::Hardware {
            encoder,
            bitrate_kbps,
            preset,
        } if v.zero_copy_encoding
            && v.renderer != ferrous_core::RendererMode::Cpu
            && matches!(cfg.target, ferrous_core::LinkSourceTarget::Program)
            && sc.fps == v.fps
            && !shared.link_encoder_failures.lock().given_up(encoder) =>
        {
            let codec = match encoder.as_str() {
                "h264_nvenc" => Some(Codec::H264),
                "hevc_nvenc" => Some(Codec::Hevc),
                _ => None,
            };
            codec.map(|codec| {
                Config {
                    codec,
                    input: (v.base_width, v.base_height),
                    output: (sc.width & !1, sc.height & !1),
                    fps: sc.fps.max(1),
                    // Variable bitrate around the target.
                    rate: Rate::Vbr((*bitrate_kbps).max(1000)),
                    // p6: cleaner detail at the same bitrate; NVENC runs on its own engine, so the
                    // game's frame rate is unaffected.
                    preset: (*preset).clamp(1, 7),
                    // A keyframe every 2 s: fewer bitrate pulses; a new receiver waits at most 2 s
                    // to join.
                    keyframe_interval_frames: sc.fps.max(1) * 2,
                    // A link is live: each frame leaves as soon as it is encoded.
                    lookahead: false,
                    multipass: false,
                    bframes: 0,
                    b_ref: false,
                }
                .with_profile(TargetProfile::Live, 0)
            })
        }
        _ => None,
    };
    if let Some(config) = gpu {
        sc.external_stream = true;
        let sender = ferrous_link::LinkSender::start(sc.clone())?;
        let input = sender.stream_input().expect("external stream requested");
        let kind = if config.codec == Codec::Hevc {
            ferrous_output::es_mux::EsKind::Hevc
        } else {
            ferrous_output::es_mux::EsKind::H264
        };
        let mut mux = ferrous_output::es_mux::EsMux::new(kind, config.fps, config.output);
        let sink: DrainSink = Box::new(move |p| {
            let data = p.data();
            let mut buf = Vec::with_capacity(data.len() + data.len() / 180 * 8 + 1024);
            mux.frame(data, p.pts, p.dts, p.keyframe, &mut buf);
            match input.send_timeout(buf, Duration::from_millis(500)) {
                Ok(()) => true,
                // A stalled receiver; it rejoins at a keyframe.
                Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => true,
                Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
            }
        });
        let options = ferrous_render::EncoderGroupOptions::new(true)
            .with_queue_capacity(8)
            .with_overflow(ferrous_render::ferrous_nvenc::share::OverflowPolicy::DropOldest);
        let (reply, rx) = crossbeam_channel::bounded(1);
        shared.encoder_requests.lock().push(EncoderRequest {
            vertical: false,
            config,
            options,
            cancel: StartCancel::new(),
            reply,
        });
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok((attachment, _epoch))) => {
                log::info!(
                    "Ferrous Link \"{}\": encoding on the GPU inside Ferrous Studio (zero copy, {} consumer(s) on the session)",
                    cfg.name,
                    attachment.session_consumers
                );
                let (stop, done) =
                    spawn_packet_drain(attachment, sink, cfg.name.clone(), DropWatch::default());
                // The lease travels with the link: dropping the ActiveLink detaches this consumer.
                return Ok((
                    sender,
                    Some(EncoderLease {
                        kind: EncoderKind::Link,
                        stop,
                        done,
                    }),
                ));
            }
            Ok(Err(e)) => log::warn!(
                "Ferrous Link \"{}\": GPU encoder not used ({e}); using FFmpeg",
                cfg.name
            ),
            Err(_) => log::warn!(
                "Ferrous Link \"{}\": GPU encoder didn't start in time; using FFmpeg",
                cfg.name
            ),
        }
        // Free the port before starting again on the FFmpeg path.
        drop(sender);
        sc.external_stream = false;
    }
    Ok((ferrous_link::LinkSender::start(sc)?, None))
}
