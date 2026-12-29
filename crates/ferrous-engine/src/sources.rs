//! Source synchronization and output management.
//!
//! This module contains functions for synchronizing sources with the scene,
//! managing source environments, and handling output recovery and joining.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::Sender;
use ferrous_core::{SceneCollection, SourceConfig, VideoFrame};
use parking_lot::Mutex;

use crate::*;

pub(crate) fn notice_sink(events: &Sender<EngineEvent>) -> ferrous_capture::NoticeSink {
    let events = events.clone();
    Arc::new(move |n: ferrous_capture::SourceNotice| {
        let _ = events.try_send(match n {
            ferrous_capture::SourceNotice::Info(m) => EngineEvent::Info(m),
            ferrous_capture::SourceNotice::Error(m) => EngineEvent::Error(m),
        });
    })
}

pub(crate) struct SourceEnv {
    fps: u32,
    ffmpeg: PathBuf,
    mixer: Arc<Mixer>,
    /// Where a source's own notices (a restarted plugin host) go, as engine events.
    events: Sender<EngineEvent>,
    /// Scene items the UI asked to retry; drained here, on the render thread.
    retry: Arc<Mutex<HashSet<u64>>>,
    /// Running Link receivers by scene item id, so the UI thread can read their quality window.
    link_receivers: Arc<Mutex<LinkReceivers>>,
    /// The program canvas (base resolution), for resolving vertical layouts.
    canvas: (u32, u32),
    /// The vertical canvas, when one is configured.
    vertical_canvas: Option<(u32, u32)>,
}

/// The page size an auto-sized browser item is laid out at (its configured viewport), following a
/// Source Clone to the original item.
pub(crate) fn auto_browser_native(
    item: &ferrous_core::SceneItem,
    all: Option<&SceneCollection>,
) -> Option<(u32, u32)> {
    let source = match &item.source {
        SourceConfig::Clone { source } => {
            &all?
                .scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == *source)?
                .source
        }
        source => source,
    };
    match source {
        SourceConfig::Browser {
            width,
            height,
            auto_size: true,
            ..
        } => Some(((*width).clamp(16, 3840), (*height).clamp(16, 2160))),
        _ => None,
    }
}

/// The transform to hand the compositor for `frame`. An auto-sized browser captures fewer pixels
/// than its page's viewport, so scale and crop are mapped back into the page's own pixels: the
/// picture lands exactly where the full-size capture did.
pub(crate) fn transform_for_frame(
    item: &ferrous_core::SceneItem,
    frame: &VideoFrame,
    all: Option<&SceneCollection>,
    t: ferrous_core::Transform,
) -> ferrous_core::Transform {
    let Some((nw, nh)) = auto_browser_native(item, all) else {
        return t;
    };
    if frame.width == 0
        || frame.height == 0
        || (frame.width, frame.height) == (nw.max(1), nh.max(1))
    {
        return t;
    }
    let (kx, ky) = (
        nw as f32 / frame.width as f32,
        nh as f32 / frame.height as f32,
    );
    // The item's crop is in page pixels; the frame has fewer, so map it down too.
    let crop = [
        (t.crop[0] as f32 / kx).round() as u32,
        (t.crop[1] as f32 / ky).round() as u32,
        (t.crop[2] as f32 / kx).round() as u32,
        (t.crop[3] as f32 / ky).round() as u32,
    ];
    ferrous_core::Transform {
        scale_x: t.scale_x * kx,
        scale_y: t.scale_y * ky,
        crop,
        ..t
    }
}

/// The scale a browser item is shown at: the larger of its program and vertical placements.
pub(crate) fn shown_scale(
    item: &ferrous_core::SceneItem,
    group: &ferrous_core::GroupState,
    scene: &ferrous_core::Scene,
    env: &SourceEnv,
) -> (f32, f32) {
    // A grouped item sits inside its group(s): their uniform scale multiplies its own.
    let t = if group.grouped {
        group.map.apply(&item.transform)
    } else {
        item.transform
    };
    let mut scale = (t.scale_x, t.scale_y);
    if let Some(vc) = env.vertical_canvas {
        let (vt, _) = scene.vertical_layout_in(item, group, vc, env.canvas);
        scale.0 = scale.0.max(vt.scale_x);
        scale.1 = scale.1.max(vt.scale_y);
    }
    scale
}

/// The capture size for every auto-sized browser, keyed by its item id. A Source Clone shares the
/// original's capture, so the largest placement of any clone (and of the original) decides it: a
/// big clone must not end up upscaling a capture sized for a small original.
pub(crate) fn auto_capture_sizes(
    scenes: &SceneCollection,
    env: &SourceEnv,
) -> HashMap<u64, (u32, u32)> {
    let mut max_scale: HashMap<u64, (f32, f32)> = HashMap::new();
    let mut native: HashMap<u64, (u32, u32)> = HashMap::new();
    let browsers: HashMap<u64, &SourceConfig> = scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.items)
        .filter_map(|item| {
            matches!(
                item.source,
                SourceConfig::Browser {
                    auto_size: true,
                    ..
                }
            )
            .then_some((item.id, &item.source))
        })
        .collect();
    for scene in &scenes.scenes {
        for (item, group) in scene.walk() {
            let (id, source) = match &item.source {
                SourceConfig::Clone { source } => {
                    let Some(original) = browsers.get(source) else {
                        continue;
                    };
                    (*source, *original)
                }
                source @ SourceConfig::Browser {
                    auto_size: true, ..
                } => (item.id, source),
                _ => continue,
            };
            let SourceConfig::Browser { width, height, .. } = source else {
                continue;
            };
            native.insert(id, ((*width).clamp(16, 3840), (*height).clamp(16, 2160)));
            let scale = shown_scale(item, &group, scene, env);
            let e = max_scale.entry(id).or_insert((0.0, 0.0));
            e.0 = e.0.max(scale.0);
            e.1 = e.1.max(scale.1);
        }
    }
    native
        .into_iter()
        .map(|(id, size)| {
            let scale = max_scale.get(&id).copied().unwrap_or((1.0, 1.0));
            (id, ferrous_core::scene::browser_capture_size(size, scale))
        })
        .collect()
}

/// Starts a source, auto-sizing browsers through their live capture handle.
pub(crate) fn start_config_source(
    config: &SourceConfig,
    ctx: &ferrous_capture::SourceContext,
    auto_capture: Option<(u32, u32)>,
) -> StartResult {
    if let SourceConfig::Browser {
        url,
        width,
        height,
        fps,
        css,
        auto_size: true,
        gpu_path,
    } = config
    {
        let fps = if ctx.fps > 0 {
            (*fps).min(ctx.fps)
        } else {
            *fps
        };
        let capture = auto_capture.unwrap_or((*width, *height));
        let (source, size) = ferrous_capture::browser::BrowserSource::start_auto(
            url,
            (*width, *height),
            capture,
            fps,
            css,
            *gpu_path,
        )?;
        return Ok(LaunchedSource {
            source: Box::new(source.on_canvas(ctx.fps)),
            capture: Some(size),
        });
    }
    Ok(LaunchedSource {
        source: ferrous_capture::create_source(config, ctx)?,
        capture: None,
    })
}

/// Finds the scene item `query` names (by id or case-insensitive name) and the running receiver
/// published for it.
#[cfg(test)]
pub(crate) fn resolve_link_receiver<'a>(
    scenes: &'a SceneCollection,
    receivers: &LinkReceivers,
    query: &str,
) -> Result<(&'a ferrous_core::SceneItem, Arc<dyn LinkQualitySource>), LinkQualityError> {
    let query = query.trim();
    let by_id = query.parse::<u64>().ok();
    let item = scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.items)
        .find(|item| by_id.is_some_and(|id| item.id == id) || item.name.eq_ignore_ascii_case(query))
        .ok_or_else(|| LinkQualityError::UnknownSource(query.to_string()))?;
    if !matches!(item.source, SourceConfig::LinkReceiver { .. }) {
        return Err(LinkQualityError::NotALinkReceiver(item.name.clone()));
    }
    let stats = receivers
        .get(&item.id)
        .cloned()
        .ok_or_else(|| LinkQualityError::NotRunning(item.name.clone()))?;
    Ok((item, stats))
}

/// One Link receiver's snapshot for the UI: the item identity plus the live state and the quality
/// window right now.
pub(crate) fn link_receiver_quality_of(
    item: &ferrous_core::SceneItem,
    stats: &dyn LinkQualitySource,
) -> LinkReceiverQuality {
    LinkReceiverQuality {
        id: item.id,
        name: item.name.clone(),
        sender: match &item.source {
            SourceConfig::LinkReceiver { sender, .. } => sender.clone(),
            _ => String::new(),
        },
        state: stats.state(),
        quality: stats.quality(),
    }
}

/// Publishes (or clears) the receiver handle for one scene item after a source sync pass. Holding a
/// source's stats keeps no source it doesn't already own alive: `ReceiverStats` is an `Arc` the
/// receiver shares with its thread, and a cleared entry is dropped here.
pub(crate) fn publish_link_receiver(env: &SourceEnv, id: u64, source: Option<&dyn Source>) {
    let stats = source.and_then(Source::link_receiver_stats);
    let mut receivers = env.link_receivers.lock();
    match stats {
        Some(stats) => {
            let stats: Arc<dyn LinkQualitySource> = stats;
            receivers.insert(id, stats);
        }
        None => {
            receivers.remove(&id);
        }
    }
}

/// Compatibility wrapper for tests: a caller that does not distinguish audio-only visibility treats
/// every shown item as video (the pre-finding-5 behaviour). The render loop calls
/// [`sync_sources_with_video`] with the precise set.
#[cfg(test)]
pub(crate) fn sync_sources(
    cache: &mut HashMap<u64, CachedSource>,
    scenes: &SceneCollection,
    env: &SourceEnv,
    shown: &HashSet<u64>,
) -> bool {
    sync_sources_with_video(cache, scenes, env, shown, shown)
}

/// Creates, recreates and drops sources so the cache matches every item in
/// every scene. Sources stay warm across scene switches, like OBS.
pub(crate) fn sync_sources_with_video(
    cache: &mut HashMap<u64, CachedSource>,
    scenes: &SceneCollection,
    env: &SourceEnv,
    shown: &HashSet<u64>,
    video: &HashSet<u64>,
) -> bool {
    let mut resumed = false;
    // A retry the UI asked for: the source restarts itself (a plugin host that gave up), so the
    // engine neither drops nor recreates it and the held picture survives.
    let retry: Vec<u64> = env.retry.lock().drain().collect();
    for id in retry {
        if let Some(s) = cache.get_mut(&id).and_then(|c| c.source.as_mut()) {
            if s.retry() {
                log::info!("source {id}: retry requested");
            }
        }
    }
    // What the groups above a member do to its fader and mute (empty when there are no groups).
    let group_audio = scenes.group_audio();
    let mut wanted: HashMap<u64, &ferrous_core::SceneItem> = HashMap::new();
    for scene in &scenes.scenes {
        for item in &scene.items {
            wanted.insert(item.id, item);
        }
    }
    // Sources (and filter chains) can take hundreds of milliseconds to drop; do it off the render
    // thread, like failed outputs.
    let mut retired_sources: Vec<Box<dyn Source>> = Vec::new();
    let mut retired_entries: Vec<CachedSource> = Vec::new();
    let auto_sizes = auto_capture_sizes(scenes, env);
    let gone: Vec<u64> = cache
        .keys()
        .filter(|id| !wanted.contains_key(id))
        .copied()
        .collect();
    for id in gone {
        if let Some(c) = cache.remove(&id) {
            env.link_receivers.lock().remove(&id);
            retired_entries.push(c);
        }
    }
    for (id, item) in wanted {
        let config = &item.source;
        let auto_capture = auto_sizes.get(&id).copied();
        let entry = cache.entry(id).or_insert_with(|| {
            let filters = ferrous_render::filters::VideoFilterChain::default();
            // FILTERS-AB: the A/B chain is a second chain on this item (its own LUT cache, so the
            // two plans never alternate a single one-entry cache), and it shares the applied
            // chain's background-removal model: one ONNX worker per item, never two.
            let mut filters_preview = ferrous_render::filters::VideoFilterChain::default();
            filters_preview.set_matte_share(filters.matte_share());
            CachedSource {
                config: config.clone(),
                source: None,
                capture: None,
                last_attempt: Instant::now() - Duration::from_secs(60),
                error: None,
                size: (0, 0),
                audio: None,
                audio_applied: None,
                filters,
                filters_preview,
                filter_error: None,
                perf: SourcePerf::default(),
                acc: (0.0, 0.0, 0.0, false),
                idle_since: None,
                starting: None,
                shown: None,
                #[cfg(windows)]
                cursor: None,
                frame_serial: None,
                cursor_key: None,
                activity: ferrous_capture::SourceActivity::VISIBLE,
            }
        });
        // Sources nobody can see stop after a grace period (and don't start). A monitored source
        // is needed even off-canvas: monitoring is what keeps it audible (and OBS keeps such a
        // source active too), so it must not sleep after `IDLE_GRACE`.
        let needed = item.keep_running
            || shown.contains(&id)
            || item.audio_monitor != 0
            || matches!(
                config,
                SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group
            );
        let sleeping = if needed {
            entry.idle_since = None;
            false
        } else {
            let since = *entry.idle_since.get_or_insert_with(Instant::now);
            since.elapsed() >= IDLE_GRACE
        };
        // What this item's video/audio needs, before any start: a source created below is told the
        // current state at the end of this pass (AUDIT-CAPTURE finding 5).
        let activity = source_activity(item, video.contains(&id), shown.contains(&id));
        if sleeping {
            entry.starting = None;
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                log::debug!("source {id} ({}) idle, stopped", item.name);
                retired_sources.push(s);
            }
            // Release the mixer channel too: otherwise its filters keep processing silence forever.
            entry.audio = None;
            entry.audio_applied = None;
            entry.config = config.clone();
            env.link_receivers.lock().remove(&id);
            continue;
        }
        if entry.config != *config {
            // Some sources (OBS plugins, browser pages) take new settings without a restart.
            let updated = entry.source.as_mut().is_some_and(|s| s.update(config));
            entry.config = config.clone();
            if !updated {
                entry.capture = None;
                if let Some(s) = entry.source.take() {
                    retired_sources.push(s);
                }
                entry.starting = None;
                entry.last_attempt = Instant::now() - Duration::from_secs(60);
            }
        }
        let dead = entry.source.as_ref().is_some_and(|s| !s.is_alive());
        if dead {
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                retired_sources.push(s);
            }
        }
        // The item was resized (or the vertical layout changed): take the new capture size while
        // the page keeps running, its layout and state untouched.
        if let (Some(size), Some(capture)) = (auto_capture, &entry.capture) {
            capture.set(size.0, size.1);
        }
        if matches!(
            config,
            SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group
        ) {
            continue; // composed by the engine itself (a group draws nothing of its own)
        }
        // A plugin the background scan hasn't published yet is *pending*, not broken: leave the
        // source alone for a frame (the scan publishes as it loads, so this normally lasts no
        // longer than the first few frames) instead of failing with "isn't installed".
        if let SourceConfig::Plugin { plugin, .. } = config {
            if ferrous_plugins::awaiting(plugin) {
                continue;
            }
        }
        // A start on a helper thread: take its result once it's there.
        if let Some(p) = &entry.starting {
            match p.rx.try_recv() {
                Ok(res) => {
                    let p = entry.starting.take().expect("checked above");
                    if p.config == *config {
                        finish_start(entry, item, res, p.channel, &env.events);
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => entry.starting = None,
            }
        }
        // Not yet seen: wait to be shown rather than starting it.
        if entry.source.is_none()
            && entry.starting.is_none()
            && needed
            && entry.last_attempt.elapsed() >= Duration::from_secs(2)
        {
            entry.last_attempt = Instant::now();
            let has_audio = may_have_audio(config);
            let channel = has_audio.then(|| {
                env.mixer
                    .source_channel(&format!("source-{id}"), &item.name)
            });
            let sink: Option<ferrous_capture::AudioSink> = channel.clone().map(|c| {
                let f: ferrous_capture::AudioSink =
                    Arc::new(move |samples: &[f32]| c.push(samples));
                f
            });
            let ctx = ferrous_capture::SourceContext {
                ffmpeg: env.ffmpeg.clone(),
                audio: sink,
                item_id: id,
                fps: env.fps,
                notice: Some(notice_sink(&env.events)),
            };
            if starts_instantly(config) {
                let res = start_config_source(config, &ctx, auto_capture);
                finish_start(entry, item, res, channel, &env.events);
            } else {
                let (tx, rx) = crossbeam_channel::bounded::<StartResult>(1);
                let cfg = config.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("start source {id}"))
                    .spawn(move || {
                        // Nobody waiting any more: the source is dropped here.
                        let _ = tx.send(start_config_source(&cfg, &ctx, auto_capture));
                    });
                match spawned {
                    Ok(_) => {
                        entry.starting = Some(PendingStart {
                            config: config.clone(),
                            channel,
                            rx,
                        })
                    }
                    Err(e) => finish_start(entry, item, Err(e.into()), channel, &env.events),
                }
            }
        }
        if entry.activity != activity {
            let previous = entry.activity;
            entry.activity = activity;
            if activity.video && !previous.video {
                // A video resume must compose once even if the source's own serial would not move
                // (a source that had no frame to publish while hidden).
                resumed = true;
            }
        }
        if let Some(s) = entry.source.as_mut() {
            s.set_activity(activity);
        }
        if let Some(ch) = &entry.audio {
            ch.filters.lock().set(&item.audio_filters);
            // Apply the item's audio block only when it changed since the last pass: a channel-only
            // edit then sticks, while a collection reload/import/undo still reaches the channel.
            let block = AudioBlock::of(item).through_groups(group_audio.get(&id));
            if entry.audio_applied != Some(block) {
                block.apply(ch);
                entry.audio_applied = Some(block);
            }
            if *ch.name.lock() != item.name {
                *ch.name.lock() = item.name.clone();
            }
        }
        // A running link receiver's quality is published for the UI thread; any other source (and a
        // link receiver that stopped) clears its entry.
        publish_link_receiver(env, id, entry.source.as_deref());
    }
    if !retired_sources.is_empty() || !retired_entries.is_empty() {
        let _ = std::thread::Builder::new()
            .name("source-stop".into())
            .spawn(move || {
                // Filter chains and sources may join threads or kill helper processes.
                drop(retired_entries);
                for s in retired_sources {
                    drop(s);
                }
            });
    }
    resumed
}

/// Puts a newly started source (or its error) in place.
pub(crate) fn finish_start(
    entry: &mut CachedSource,
    item: &ferrous_core::SceneItem,
    res: StartResult,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    events: &Sender<EngineEvent>,
) {
    match res {
        Ok(started) => {
            entry.source = Some(started.source);
            entry.capture = started.capture;
            entry.error = None;
            if let Some(ch) = &channel {
                ch.set_volume(item.audio_volume);
                ch.set_muted(item.audio_muted);
            }
            entry.audio = channel;
            // A (re)started source re-applies the whole item block on the next pass, not just the
            // volume/mute set here (which avoids a full-volume blip before that pass).
            entry.audio_applied = None;
        }
        Err(e) => {
            let text = e.to_string();
            // Only a change of text is reported: the 2 s retry of a missing device must not raise
            // one event per attempt. The text stays `ferrous_source_info`'s, prefixed with the
            // source name so a toast says which one. Plugin hosts already report "attempt N/5"
            // through their own notice channel, so a failing plugin is not duplicated here.
            if entry.error.as_deref() != Some(text.as_str()) {
                log::warn!("source {}: {e}", item.id);
                let plugin = matches!(
                    item.source,
                    ferrous_core::SourceConfig::Plugin { .. }
                        | ferrous_core::SourceConfig::ObsPlugin { .. }
                );
                if !plugin {
                    let _ = events.try_send(EngineEvent::Error(format!("{}: {text}", item.name)));
                }
            }
            entry.error = Some(text);
        }
    }
}

/// The failure an output recorded, with the existing class taxonomy, and a fallback message when
/// FFmpeg exited without saying anything.
pub(crate) fn output_failure(out: &Output, fallback: &str) -> ferrous_output::OutputFailure {
    out.failure().unwrap_or(ferrous_output::OutputFailure {
        class: ferrous_output::FailureClass::Unknown,
        message: out.stats.error().unwrap_or_else(|| fallback.to_string()),
    })
}

pub(crate) fn output_kind_label(kind: OutputKind) -> &'static str {
    match kind {
        OutputKind::Record => "Recording",
        OutputKind::Replay => "Replay buffer",
        OutputKind::ReplayVertical => "Vertical replay buffer",
    }
}

/// E12: the stop report after a successful join describes the file the user actually has — the
/// `… (joined)` file — instead of the last recovered segment.
///
/// Only the *file totals* change: `bytes_written`, `frames_written` and `elapsed` come from the
/// joined file (its size on disk, the summed video packets a `-c copy` keeps, and the media length).
/// `status`, `error` and E4's `packets_dropped`/`gap_note` keep their meaning: they describe how the
/// recording ended, and a stop that failed or lost packets still says so.
///
/// The per-segment view is not lost: every original segment is left on disk unchanged (the join
/// never modifies them), and the join event names how many there were. This report deliberately
/// does not sum the segments' reports — only the last segment's report is stored, so the joined
/// totals are the honest figure, and the segment files are the per-segment record.
pub(crate) fn joined_stop_report(
    last_segment: &StopReport,
    joined: &ferrous_output::JoinOutcome,
) -> StopReport {
    StopReport {
        bytes_written: joined.bytes,
        frames_written: joined.frames,
        elapsed: Duration::from_secs_f64(joined.duration_secs),
        ..last_segment.clone()
    }
}

/// Writes the joined totals into the stored terminal report (the main recording, or the vertical
/// companion). Returns the updated report when one was stored, so the caller can re-emit the
/// terminal event; `None` means the output failed for good before a final stop (no report to fix).
pub(crate) fn apply_joined_totals(
    outputs: &Mutex<Outputs>,
    vertical: bool,
    joined: &ferrous_output::JoinOutcome,
) -> Option<StopReport> {
    let mut o = outputs.lock();
    let slot = if vertical {
        &mut o.record_vertical_last_stop
    } else {
        &mut o.record_last_stop
    };
    let updated = slot.as_ref().map(|last| joined_stop_report(last, joined));
    if let Some(report) = &updated {
        *slot = Some(report.clone());
    }
    updated
}

/// Joins a finished recording's recovered segments into `… (joined).mkv` (the M3 follow-up).
///
/// Runs on a helper thread only: it probes whole files and copies them with FFmpeg's concat
/// demuxer, so it must never touch the render thread. Progress and completion are events; every
/// original segment is left exactly as it was, and a failed join leaves them as the answer.
///
/// On success the stored `last_stop` is rewritten to describe the joined file (E12) and the terminal
/// event is re-emitted, so a shell that polls after the join shows the joined bytes/frames rather
/// than the last segment's.
pub(crate) fn join_finished_recording(shared: &Shared, target: RecordJoinTarget) {
    let events = &shared.events;
    if !target.enabled {
        return;
    }
    let segments = ferrous_output::recording_segments(&target.base);
    if segments.len() < 2 {
        return; // a normal stop: one segment, nothing to join
    }
    let output = ferrous_output::joined_recording_path(&target.base);
    let _ = events.try_send(EngineEvent::Info(format!(
        "Joining {} recording segments into {}…",
        segments.len(),
        output.display()
    )));
    let mut reported = 0u8;
    let mut progress = |percent: u8| {
        if percent >= 100 || percent >= reported.saturating_add(10) {
            reported = percent;
            let _ = events.try_send(EngineEvent::Info(format!(
                "Joining recovered recording: {percent}%"
            )));
        }
    };
    match ferrous_output::join_recording_segments(&target.ffmpeg, &target.base, &mut progress) {
        Ok(Some(joined)) => {
            // The file the user has is the joined one: replace the stored report's totals and
            // re-emit its terminal event when the stop itself was clean (E12).
            if let Some(report) = apply_joined_totals(&shared.outputs, false, &joined) {
                if report.is_ok() {
                    let _ = events.try_send(saved_event(
                        format!("Recording saved: {}", joined.output.display()),
                        &report,
                    ));
                }
            }
            let _ = events.try_send(EngineEvent::Info(format!(
                "Recording joined: {} ({} segments, {} frames, {}) — the stop report now describes \
                 this file; the originals were kept",
                joined.output.display(),
                joined.segments.len(),
                joined.frames,
                joined.bytes
            )));
        }
        Ok(None) => {}
        Err(error) => {
            let _ = events.try_send(EngineEvent::Error(format!(
                "Recording join failed: {error}"
            )));
        }
    }
    // The vertical companion is joined too: a recovered pair should end as one 9:16 file, not as a
    // joined main beside two vertical segments. The list is derived from the main segments (see
    // `vertical_segments`), so the configured vertical path only says whether one existed.
    if target.vertical_base.is_some() {
        let mut reported = 0u8;
        let mut progress = |percent: u8| {
            if percent >= 100 || percent >= reported.saturating_add(20) {
                reported = percent;
                let _ = events.try_send(EngineEvent::Info(format!(
                    "Joining recovered vertical recording: {percent}%"
                )));
            }
        };
        match ferrous_output::join_vertical_segments(&target.ffmpeg, &target.base, &mut progress) {
            Ok(Some(joined)) => {
                if let Some(report) = apply_joined_totals(&shared.outputs, true, &joined) {
                    if report.is_ok() {
                        let _ = events.try_send(saved_event(
                            format!("Vertical recording saved: {}", joined.output.display()),
                            &report,
                        ));
                    }
                }
                let _ = events.try_send(EngineEvent::Info(format!(
                    "Vertical recording joined: {} ({} segments, {} frames, {}) — the stop report \
                     now describes this file; the originals were kept",
                    joined.output.display(),
                    joined.segments.len(),
                    joined.frames,
                    joined.bytes
                )));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = events.try_send(EngineEvent::Error(format!(
                    "Vertical recording join failed: {error}"
                )));
            }
        }
    }
}

/// Decides whether a failed record/replay output gets a bounded restart, and sends the one event
/// that explains the decision. `previous` is the recovery the failed output came from, when it was
/// itself a restart (attempts then continue and the replay generation advances).
pub(crate) fn plan_recovery(
    shared: &Shared,
    previous: Option<OutputRecovery>,
    kind: OutputKind,
    cfg: OutputConfig,
    failure: ferrous_output::OutputFailure,
    now: Instant,
) -> Option<OutputRecovery> {
    let label = output_kind_label(kind);
    // A device rebuild is not the output's fault: restart now, as a fresh streak.
    let rebuilt = rebuild_caused(&failure.message);
    // A recovered output that survived its healthy window starts a fresh streak.
    let prior = previous.filter(|p| p.healthy_at.is_none_or(|t| now < t));
    let attempts = if rebuilt {
        0
    } else {
        prior.as_ref().map_or(0, |p| p.attempts)
    };
    if !rebuilt && !ferrous_output::is_recoverable(&failure) {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped ({}): {} - not restarting",
            failure.class, failure.message
        )));
        return None;
    }
    // The GPU's concurrent-session limit is a configuration failure wearing a device error's
    // clothes (`ferrous_output` classifies the driver's "out of memory (10)" as `device`). Retrying
    // opens another session that fails the same way, one, two, four and eight seconds apart, while
    // the cause is simply that something else already holds the sessions. Name the cause and the fix
    // and stop (E6).
    if let Some(hint) = permanent_refusal(&failure, rebuilt) {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped: the GPU's NVENC session limit is reached - {hint} - not restarting"
        )));
        return None;
    }
    if !rebuilt && attempts >= ferrous_output::MAX_OUTPUT_RECOVERIES {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped ({}): {} — gave up after {attempts} recovery attempts",
            failure.class, failure.message
        )));
        return None;
    }
    let delay = if rebuilt {
        Duration::ZERO
    } else {
        ferrous_output::recovery_delay(attempts + 1)
    };
    let _ = shared.events.try_send(EngineEvent::Error(format!(
        "{label} stopped ({}): {} — restarting in {:.0} s (attempt {}/{})",
        failure.class,
        failure.message,
        delay.as_secs_f64(),
        attempts + 1,
        ferrous_output::MAX_OUTPUT_RECOVERIES
    )));
    Some(OutputRecovery {
        cfg,
        // The generation the failed output used was 1 for the original buffer; the restart writes
        // into the next one.
        generation: prior.as_ref().map_or(2, |p| p.generation + 1),
        attempts,
        at: now + delay,
        starting: false,
        healthy_at: None,
        failure,
    })
}
