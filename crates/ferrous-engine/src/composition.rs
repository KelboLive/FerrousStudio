//! Scene composition, transitions, and filters.
//!
//! This module contains functions for composing scenes (nested scenes, multiview,
//! transitions, filters), including scene layer management, cursor handling,
//! and filter processing.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use ferrous_core::{SceneCollection, SourceConfig, VideoFrame};
use ferrous_render::Layer;

use crate::*;

pub(crate) struct ActiveTransition {
    from: ferrous_core::Scene,
    /// The outgoing scene's index in the collection, for the state readout.
    from_index: usize,
    cfg: ferrous_core::Transition,
    /// The rendered frame the switch happened on; progress is `render_frame - start_frame` over
    /// `duration_frames` (drawn frames, not wall clock and not missed deadlines).
    start_frame: u64,
    duration_frames: u32,
    stinger: Option<StingerClip>,
}

/// Has the picture a luma wipe follows made before the transition that needs it: working one out, or
/// reading one from a file, takes longer than a frame.
#[derive(Default)]
pub(crate) struct WipeMaps {
    made: Vec<(String, Option<PathBuf>, (u32, u32))>,
}

impl WipeMaps {
    fn want(&mut self, scenes: &SceneCollection, size: (u32, u32)) {
        let used = scenes.scenes.iter().filter_map(|s| s.transition.as_ref());
        let mut all = Vec::new();
        for t in used.chain([&scenes.transition]) {
            if let ferrous_core::TransitionKind::Luma { wipe, image, .. } = &t.kind {
                let key = (wipe.clone(), image.clone(), size);
                if !all.contains(&key) {
                    all.push(key);
                }
            }
        }
        let new: Vec<_> = all
            .iter()
            .filter(|k| !self.made.contains(k))
            .cloned()
            .collect();
        self.made = all;
        if new.is_empty() {
            return;
        }
        let _ = thread::Builder::new().name("wipes".into()).spawn(move || {
            for (wipe, image, (w, h)) in new {
                ferrous_render::transitions::luma_map(&wipe, image.as_deref(), w, h);
            }
        });
    }
}

/// The video of a stinger or a matte. It is opened and closed on threads of its own: opening a file
/// asks Windows or FFmpeg about it, and either way round it can take longer than a frame.
pub(crate) struct StingerClip {
    source: Option<Box<dyn Source>>,
    opening: Option<Receiver<Box<dyn Source>>>,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    since: Instant,
}

impl StingerClip {
    /// How long the outgoing scene waits for the first picture before the transition runs without it.
    const PATIENCE: Duration = Duration::from_millis(1500);

    fn open(
        path: &Path,
        ffmpeg: &Path,
        fps: u32,
        channel: Option<Arc<ferrous_audio::AudioChannel>>,
    ) -> Self {
        let audio: Option<ferrous_capture::AudioSink> = channel.clone().map(|c| {
            let sink: ferrous_capture::AudioSink = Arc::new(move |samples: &[f32]| c.push(samples));
            sink
        });
        let (tx, rx) = crossbeam_channel::bounded(1);
        let config = SourceConfig::Media {
            input: path.display().to_string(),
            looping: false,
            hw_decode: true,
        };
        let ctx = ferrous_capture::SourceContext {
            ffmpeg: ffmpeg.to_path_buf(),
            audio,
            item_id: 0,
            fps,
            notice: None,
        };
        let spawned = thread::Builder::new()
            .name("stinger".into())
            .spawn(
                move || match ferrous_capture::create_source(&config, &ctx) {
                    // The transition may be over by now: the source is then closed here.
                    Ok(source) => drop(tx.send(source)),
                    Err(e) => log::warn!("stinger: {e}"),
                },
            );
        if let Err(e) = &spawned {
            log::warn!("stinger: {e}");
        }
        Self {
            source: None,
            opening: spawned.is_ok().then_some(rx),
            channel,
            since: Instant::now(),
        }
    }

    fn latest_frame(&mut self) -> Option<VideoFrame> {
        if let Some(rx) = &self.opening {
            match rx.try_recv() {
                Ok(source) => {
                    self.source = Some(source);
                    self.opening = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.opening = None,
            }
        }
        self.source.as_mut()?.latest_frame()
    }

    /// Nothing to show yet, but there will be.
    fn waiting(&mut self) -> bool {
        self.latest_frame().is_none()
            && (self.opening.is_some() || self.source.as_ref().is_some_and(|s| s.is_alive()))
            && self.since.elapsed() < Self::PATIENCE
    }
}

impl Drop for StingerClip {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            let channel = self.channel.take();
            let from = channel.as_ref().map_or(0.0, |c| c.volume());
            // If no thread can be had the closure is dropped here, and the source with it.
            let _ = thread::Builder::new()
                .name("stinger-stop".into())
                .spawn(move || {
                    // A sound longer than the transition fades instead of being cut off.
                    if let Some(ch) = channel {
                        for step in (0..10).rev() {
                            ch.set_volume(from * step as f32 / 10.0);
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                    drop(source);
                });
        }
    }
}

/// A frame waiting for its source's video filters.
pub(crate) struct FilterJob<'a> {
    slot: usize,
    id: u64,
    frame: VideoFrame,
    filters: &'a ferrous_core::filters::VideoFilters,
    /// Run on the item's A/B chain (FILTERS-AB's staged filters) instead of its applied chain. The
    /// two chains have separate LUT caches and share one background-removal model.
    preview: bool,
}

/// Runs each job's filter chain. With several filtered sources in a scene the
/// chains run side by side (each source has its own state), instead of one
/// after another on the render thread. Returns `(slot, filtered frame)`.
pub(crate) fn run_filters(
    cache: &mut HashMap<u64, CachedSource>,
    jobs: Vec<FilterJob<'_>>,
) -> Vec<(usize, VideoFrame)> {
    use rayon::prelude::*;
    fn one(
        c: &mut CachedSource,
        frame: VideoFrame,
        filters: &ferrous_core::filters::VideoFilters,
        preview: bool,
    ) -> VideoFrame {
        let t = Instant::now();
        let chain = if preview {
            &mut c.filters_preview
        } else {
            &mut c.filters
        };
        let (out, err) = chain.apply(frame, filters);
        if !preview {
            // The item's reported filter error is its applied chain's: a staged chain that cannot
            // load a LUT is the pane's business, not the document's.
            c.filter_error = err;
        }
        c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
        out
    }
    if jobs.len() < 2 {
        return jobs
            .into_iter()
            .filter_map(|j| {
                cache
                    .get_mut(&j.id)
                    .map(|c| (j.slot, one(c, j.frame, j.filters, j.preview)))
            })
            .collect();
    }
    let mut refs: HashMap<u64, &mut CachedSource> = cache
        .iter_mut()
        .filter(|(id, _)| jobs.iter().any(|j| j.id == **id))
        .map(|(k, v)| (*k, v))
        .collect();
    let work: Vec<_> = jobs
        .into_iter()
        .filter_map(|j| {
            refs.remove(&j.id)
                .map(|c| (j.slot, c, j.frame, j.filters, j.preview))
        })
        .collect();
    work.into_par_iter()
        .map(|(slot, c, frame, filters, preview)| (slot, one(c, frame, filters, preview)))
        .collect()
}

/// How deep nested scenes may draw, as the number of nested compositions under the top-level
/// scene: levels 1..=[`MAX_NESTING`]+1 are drawn, so a chain of five scenes shows its whole
/// picture and a sixth scene draws nothing. A deeper (or cyclic) path is reported once by
/// [`NestWarnings`] instead of silently becoming an empty layer.
const MAX_NESTING: usize = 4;

/// The nested-scene walk's one-off diagnostics.
///
/// `compose_nested` runs every frame, so a truncation is remembered by its path and reported once
/// (as an engine event and a log line) instead of 60 times a second. The render loop clears the set
/// when the collection changes, so a user who reintroduces a deep path is told again.
#[derive(Default)]
pub(crate) struct NestWarnings {
    events: Option<Sender<EngineEvent>>,
    reported: HashSet<String>,
}

impl NestWarnings {
    fn with_events(events: Sender<EngineEvent>) -> Self {
        Self {
            events: Some(events),
            reported: HashSet::new(),
        }
    }

    /// Reports a path that the depth cap cut, unless it was already reported.
    ///
    /// `depth` is the composition depth the target would have had; `path` is the scene names from
    /// the top-level scene to `from` (`target` is appended here).
    fn truncated(&mut self, from: &str, target: &str, depth: usize, path: &[&str]) {
        let mut chain = String::new();
        for name in path.iter().chain(std::iter::once(&target)) {
            if !chain.is_empty() {
                chain.push_str(" -> ");
            }
            chain.push_str(name);
        }
        if !self.reported.insert(chain.clone()) {
            return;
        }
        let message = format!(
            "scene \"{from}\" nests \"{target}\" at nesting depth {depth}, past the limit of \
             {MAX_NESTING} nested scenes: that layer draws nothing (path: {chain})"
        );
        log::warn!("{message}");
        if let Some(events) = &self.events {
            let _ = events.try_send(EngineEvent::Error(format!("Nested scenes: {message}")));
        }
    }
}

/// The CPU fallback for a transition: the existing two-compose + CPU blend. Chosen per frame (not
/// once at start), so a compositor that fell back to the CPU mid-transition still gets a picture.
///
/// The GPU path in `compose_transition` is preferred whenever the compositor is on the GPU; this
/// function is what runs on the CPU compositor and when the mix pipeline could not be made.
#[allow(clippy::too_many_arguments)]
pub(crate) fn blend_transition_cpu(
    kind: &ferrous_core::TransitionKind,
    from: &VideoFrame,
    to: &VideoFrame,
    p: f32,
    elapsed_ms: u64,
    stinger: &mut Option<StingerClip>,
    compositor: &mut Renderer,
    base: (u32, u32),
) -> VideoFrame {
    match kind {
        ferrous_core::TransitionKind::Stinger { cut_point_ms, .. } => {
            let under = if elapsed_ms < u64::from(*cut_point_ms) {
                from
            } else {
                to
            };
            match stinger.as_mut().and_then(|s| s.latest_frame()) {
                Some(sf) => {
                    let tf = ferrous_core::Transform::fit_to(sf.width, sf.height, base.0, base.1)
                        .scaled(base, compositor.size());
                    compositor.compose(&[
                        Layer {
                            frame: under,
                            transform: ferrous_core::Transform::default(),
                            filters: &[],
                        },
                        Layer {
                            frame: &sf,
                            transform: tf,
                            filters: &[],
                        },
                    ])
                }
                None => under.clone(),
            }
        }
        ferrous_core::TransitionKind::Matte { layout, invert, .. } => {
            match stinger.as_mut().and_then(|s| s.latest_frame()) {
                Some(sf) => {
                    let (picture, matte) = ferrous_render::transitions::split_matte(&sf, *layout);
                    let mixed = ferrous_render::transitions::matte_mix(from, to, &matte, *invert);
                    match picture {
                        Some(pic) => {
                            let tf = ferrous_core::Transform::fit_to(
                                pic.width, pic.height, base.0, base.1,
                            )
                            .scaled(base, compositor.size());
                            compositor.compose(&[
                                Layer {
                                    frame: &mixed,
                                    transform: ferrous_core::Transform::default(),
                                    filters: &[],
                                },
                                Layer {
                                    frame: &pic,
                                    transform: tf,
                                    filters: &[],
                                },
                            ])
                        }
                        None => mixed,
                    }
                }
                // Until the video's first frame arrives, hold the outgoing scene.
                None => from.clone(),
            }
        }
        kind => ferrous_render::transitions::apply(kind, from, to, p),
    }
}

/// One scene's layers, gathered (sampled, filtered, planned) but not composed. The frames live in
/// the struct, so [`Self::layers`] can hand the compositor a borrow of all of them.
pub(crate) struct SceneLayers {
    slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )>,
    /// The item each slot came from, in the same order (per-source cost attribution).
    ids: Vec<u64>,
    /// Per slot: sprites drawn over that slot's layer (the cursor overlay), in slot order.
    sprites: Vec<Vec<ferrous_render::Sprite>>,
}

/// The transform that puts `drawn`, a picture of the whole `canvas` made at another size, where `t`
/// puts one made at the canvas's own size.
pub(crate) fn whole_canvas(
    mut t: ferrous_core::Transform,
    canvas: (u32, u32),
    drawn: (u32, u32),
) -> ferrous_core::Transform {
    if drawn == canvas || drawn.0 == 0 || drawn.1 == 0 {
        return t;
    }
    let (x, y) = (
        canvas.0 as f32 / drawn.0 as f32,
        canvas.1 as f32 / drawn.1 as f32,
    );
    t.scale_x *= x;
    t.scale_y *= y;
    let [l, top, right, bottom] = t.crop;
    let cut = |v: u32, by: f32| (v as f32 / by).round() as u32;
    t.crop = [cut(l, x), cut(top, y), cut(right, x), cut(bottom, y)];
    t
}

/// Whether a nested scene can be drawn in place: its sources go straight onto the outer canvas and
/// the picture comes out the same as composing the inner scene on its own first.
///
/// That holds when the outer item only moves and scales it evenly (no crop, turn, flip, filter,
/// opacity or blending mode of its own), every inner source blends normally (blending into a
/// transparent picture first is only the same for "over"), and nothing shows that the inner scene's
/// edge would have cut off. The last is always so for a scene that fills the canvas, which is how
/// they are mostly used. `inner_canvas` is the inner scene's own space, `outer` the canvas `placed`
/// is in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draws_in_place(
    inner: &ferrous_core::Scene,
    all: &SceneCollection,
    cache: &HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
    placed: &ferrous_core::Transform,
    inner_canvas: (u32, u32),
    outer: (u32, u32),
    depth: usize,
) -> bool {
    let plain = placed.crop == [0; 4]
        && placed.opacity >= 1.0
        && !placed.is_rotated()
        && !placed.flip_x
        && !placed.flip_y
        && placed.blend == ferrous_core::BlendMode::default()
        && placed.scale_x > 0.0
        && (placed.scale_x - placed.scale_y).abs() < 1e-5
        && !item.video_filters.iter().any(|f| f.enabled);
    if !plain || depth >= MAX_NESTING {
        return false;
    }
    let (iw, ih) = (inner_canvas.0 as f32, inner_canvas.1 as f32);
    // Half a pixel of rounding hides nothing anybody can see.
    let slack = 0.5;
    let fills = placed.x <= slack
        && placed.y <= slack
        && placed.x + iw * placed.scale_x >= outer.0 as f32 - slack
        && placed.y + ih * placed.scale_y >= outer.1 as f32 - slack;
    inner.walk().all(|(i, group)| {
        let hidden = !i.visible
            && cache
                .get(&i.id)
                .is_none_or(|c| i.hide_transition.is_none() || c.shown.is_none());
        if hidden {
            return true;
        }
        if i.transform.blend != ferrous_core::BlendMode::default() {
            return false;
        }
        let t = if group.grouped {
            group.map.apply(&i.transform)
        } else {
            i.transform
        };
        if let SourceConfig::Scene { name } = &i.source {
            // Its own picture would be made on the CPU: no gain, and a second edge to respect.
            let Some(next) = all.scenes.iter().find(|s| s.name == *name) else {
                return true;
            };
            return *name != inner.name
                && i.show_transition.is_none()
                && i.hide_transition.is_none()
                && draws_in_place(
                    next,
                    all,
                    cache,
                    i,
                    &t,
                    inner_canvas,
                    inner_canvas,
                    depth + 1,
                );
        }
        if fills {
            return true;
        }
        // The size is known from the last picture; before the first one, take the safe way. A
        // show or hide animation may move it over the edge.
        let Some((w, h)) = cache.get(&i.id).map(|c| c.size).filter(|s| s.0 > 0) else {
            return false;
        };
        if i.show_transition.is_some() || i.hide_transition.is_some() {
            return false;
        }
        let (l, top, right, bottom) = t.bounds(w, h);
        l >= -slack && top >= -slack && right <= iw + slack && bottom <= ih + slack
    })
}

impl SceneLayers {
    /// The layers were gathered on their own and now follow `by` others.
    fn shift_sprites(&mut self, by: usize) {
        for s in self.sprites.iter_mut().flatten() {
            s.after += by;
        }
    }

    fn layers(&self) -> Vec<Layer<'_>> {
        self.slots
            .iter()
            .map(|(frame, transform, plan)| Layer {
                frame,
                transform: *transform,
                filters: plan,
            })
            .collect()
    }

    /// Every slot's sprites flattened, each already naming the layer it draws after.
    fn sprites(&self) -> Vec<ferrous_render::Sprite> {
        self.sprites.iter().flatten().cloned().collect()
    }
}

/// Composes a scene by gathering its layers and handing them to the compositor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_nested<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> VideoFrame {
    let gathered = scene_layers(
        scene, all, cache, compositor, depth, path, warnings, None, overrides,
    );
    let layers = gathered.layers();
    if depth > 0 {
        compositor.compose_transparent(&layers)
    } else {
        let sprites = gathered.sprites();
        let out = compositor.compose_timed_sprites(&layers, &sprites);
        attribute(cache, &gathered.ids, &out);
        out.frame
    }
}

/// FILTERS-AB: one item in the scene is planned from the *staged* chain — the one the filters pane
/// is editing — instead of the applied document, using the item's second filter chain.
///
/// That second chain is not a second model: it plans against the applied chain's background-removal
/// model (one worker, one mask per item) and keeps its own LUT cache, so the program and the pane
/// never alternate one cache between two files.
pub(crate) struct PreviewOverride<'a> {
    /// The item the pane is comparing (it is the only filtered item in the one-item scene).
    item_id: u64,
    /// The staged chain. Empty on the original side: A is the item with no plan at all.
    filters: &'a ferrous_core::filters::VideoFilters,
    /// What the plan came out as. An omitted step (a LUT that did not load, a model without a mask
    /// yet) is a stale picture for the caller, not a silent one.
    plan: Vec<ferrous_render::filters::GpuFilter>,
    /// The plan's own error, when it had one.
    note: Option<String>,
}

/// Samples, filters and plans one scene's visible items without composing them. Split from
/// [`compose_nested`] so a caller can hand the same layers to another target (studio mode's preview
/// ring, or FILTERS-AB's one-item picture) instead of the compositor's next frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scene_layers<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    preview: Option<&mut PreviewOverride<'_>>,
    overrides: &ferrous_render::TransformOverrides,
) -> SceneLayers {
    scene_layers_at(
        scene, all, cache, compositor, depth, path, warnings, preview, overrides, None,
    )
}

/// [`scene_layers`] for a scene drawn in place inside another one: `place` maps this scene's space
/// to the outer canvas (see [`draws_in_place`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn scene_layers_at<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    mut preview: Option<&mut PreviewOverride<'_>>,
    overrides: &ferrous_render::TransformOverrides,
    place: Option<GroupMap>,
) -> SceneLayers {
    path.push(scene.name.as_str());
    // One slot per drawn item, in order; filtered frames are dropped into
    // their slots once every chain has run.
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut sprite_sets: Vec<Vec<ferrous_render::Sprite>> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    // Groups expand in place into their members (a scene without one iterates `items` as is).
    for (item, group) in scene.walk() {
        // Shown or hidden with a transition: still drawn while it plays, with its animated transform.
        let Some(transform) = presence(cache, item) else {
            continue;
        };
        // A canvas gesture in progress draws where the pointer is: the shell's transient override
        // replaces the item's own transform (the scene is untouched until the gesture commits).
        let transform = overrides
            .get(ferrous_render::CanvasTarget::Program, item.id)
            .unwrap_or(transform);
        // A member sits inside its group(s): position and uniform scale compose exactly, so this is
        // the same layer as an item placed there by hand. No pass, texture or copy is added.
        let transform = if group.grouped {
            group.map.apply(&transform)
        } else {
            transform
        };
        // Inside another scene: where that one puts it.
        let transform = place.map_or(transform, |p| p.apply(&transform));
        let placed = transform;
        // Item layouts are authored on the base canvas. When P0-6 composes below base, move the
        // placement into the smaller space; crop/rotation/opacity/blend stay untouched.
        let transform = compositor.scale_transform(transform);
        // FILTERS-AB: this item's chain is the staged one when the pane asks for it.
        let mut staged = match preview.as_mut() {
            Some(p) if p.item_id == item.id => Some(&mut **p),
            _ => None,
        };
        let filters: &ferrous_core::filters::VideoFilters =
            staged.as_ref().map_or(&item.video_filters, |p| p.filters);
        if let (SourceConfig::Scene { name }, Some(all)) = (&item.source, all) {
            let inner = all.scenes.iter().find(|s| s.name == *name);
            if let Some(inner) = inner.filter(|_| depth < MAX_NESTING && *name != scene.name) {
                // This scene's own space, which an inner scene shares.
                let canvas = compositor.nested_size();
                // Within a scene that is itself drawn in place, the whole chain was checked already.
                if staged.is_none()
                    && (place.is_some()
                        || draws_in_place(inner, all, cache, item, &placed, canvas, canvas, depth))
                {
                    // As OBS does it: the inner scene's sources are drawn right here, on the GPU,
                    // with no picture of their own in between.
                    let map = GroupMap {
                        x: placed.x,
                        y: placed.y,
                        scale: placed.scale_x,
                    };
                    let mut gathered = scene_layers_at(
                        inner,
                        Some(all),
                        cache,
                        compositor,
                        depth + 1,
                        path,
                        warnings,
                        None,
                        overrides,
                        Some(map),
                    );
                    if let Some(c) = cache.get_mut(&item.id) {
                        c.size = canvas;
                        c.filter_error = None;
                    }
                    gathered.shift_sprites(slots.len());
                    slots.append(&mut gathered.slots);
                    sprite_sets.append(&mut gathered.sprites);
                    ids.append(&mut gathered.ids);
                    continue;
                }
                let f = compose_nested(
                    inner,
                    Some(all),
                    cache,
                    compositor,
                    depth + 1,
                    path,
                    warnings,
                    overrides,
                );
                // Drawn at the size this canvas is composed at, which can be below the size the
                // scene is laid out on: it still fills the same place.
                let transform = whole_canvas(transform, canvas, (f.width, f.height));
                if let Some(c) = cache.get_mut(&item.id) {
                    c.size = canvas;
                }
                // A nested scene is composed on the CPU (see `compose_transparent`), so its own
                // filter chain runs here, exactly like a normal layer on the CPU compositor. It
                // adds no GPU pass, which `GPU-BUDGET.md` requires.
                if filters.iter().any(|f| f.enabled) {
                    jobs.push(FilterJob {
                        slot: slots.len(),
                        id: item.id,
                        frame: f.to_bgra(),
                        filters,
                        preview: staged.is_some(),
                    });
                } else if let Some(c) = cache.get_mut(&item.id) {
                    c.filter_error = None;
                }
                slots.push((f, transform, Vec::new()));
                sprite_sets.push(Vec::new());
                ids.push(item.id);
            } else if inner.is_some() && depth >= MAX_NESTING && *name != scene.name {
                // The cap cut this layer: say so once per path instead of drawing nothing silently.
                warnings.truncated(scene.name.as_str(), name, depth + 1, path);
            }
            continue;
        }
        let t = Instant::now();
        // A nested scene that cannot be drawn in place composes on the CPU, so only the top level
        // and what is drawn straight into it may take GPU-resident frames.
        let gpu = (depth == 0 || place.is_some())
            && (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
            && gpu_resident_ok(filters);
        let mut latest = item_frame_with(cache, item, gpu);
        if latest
            .as_ref()
            .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
        {
            latest = item_frame_with(cache, item, false);
        }
        if let Some(c) = cache.get_mut(&item.id) {
            if let Some(f) = latest {
                // An auto-sized browser's frame is smaller than its page: report and draw it at
                // the page's own size, so hit-testing, transitions and the picture all agree
                // with what the viewer saw before the capture was shrunk.
                let native = auto_browser_native(item, all);
                c.size = native.unwrap_or((f.width, f.height));
                let mut plan = Vec::new();
                if filters.iter().any(|f| f.enabled) {
                    // On the GPU the filters run as passes over the layer's texture; a chain with a
                    // plugin (CPU only), or the CPU compositor, filters the frame here instead.
                    let planned = if compositor.is_gpu() {
                        match staged.as_mut() {
                            Some(p) => {
                                let planned = c.filters_preview.plan(&f, filters);
                                if let Some((steps, err)) = &planned {
                                    p.plan.extend(steps.iter().cloned());
                                    p.note = err.clone();
                                }
                                planned
                            }
                            None => c.filters.plan(&f, filters),
                        }
                    } else {
                        None
                    };
                    match planned {
                        Some((p, err)) => {
                            if staged.is_none() {
                                c.filter_error = err;
                            }
                            plan = p;
                        }
                        None => jobs.push(FilterJob {
                            slot: slots.len(),
                            id: item.id,
                            frame: f.to_bgra(),
                            filters,
                            preview: staged.is_some(),
                        }),
                    }
                } else if staged.is_none() {
                    c.filter_error = None;
                }
                // The pointer is an overlay the compositor draws, not part of the captured picture:
                // it is read on the capture's pointer-only ticks too, so it keeps moving on a
                // static desktop. Only sources that do not bake it in (DXGI) return one.
                let cursor_sprites = cursor_sprite(c, &f, &transform, slots.len())
                    .into_iter()
                    .collect::<Vec<_>>();
                let draw_t = transform_for_frame(item, &f, all, transform);
                slots.push((f, draw_t, plan));
                sprite_sets.push(cursor_sprites);
                ids.push(item.id);
            }
            c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
            c.acc.3 = true;
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    path.pop();
    SceneLayers {
        slots,
        ids,
        sprites: sprite_sets,
    }
}

/// Builds a source's cursor sprite for one composition, or `None` for a source that bakes the
/// cursor in (WGC) or has no visible pointer.
///
/// The image is rebuilt only when the capture hands over a different shape (it `Arc`s one image
/// per shape), so a moving cursor reuses the same frame and therefore the same compositor texture.
#[cfg(windows)]
pub(crate) fn cursor_sprite(
    c: &mut CachedSource,
    frame: &VideoFrame,
    transform: &ferrous_core::Transform,
    after: usize,
) -> Option<ferrous_render::Sprite> {
    let overlay = c.source.as_ref()?.cursor_overlay()?;
    let placement = cursor_transform(transform, (frame.width, frame.height), &overlay)?;
    let image = overlay.image;
    let reuse = c
        .cursor
        .as_ref()
        .is_some_and(|(cached, _)| std::sync::Arc::ptr_eq(cached, &image));
    if !reuse {
        if image.width == 0 || image.height == 0 {
            return None;
        }
        c.cursor = Some((
            image.clone(),
            VideoFrame::new(image.width, image.height, image.pixels.clone()),
        ));
    }
    let (_, cursor) = c.cursor.as_ref()?;
    Some(ferrous_render::Sprite {
        after,
        frame: cursor.clone(),
        transform: placement,
        invert: image.invert,
    })
}

/// No capture off Windows hands over a cursor.
#[cfg(not(windows))]
pub(crate) fn cursor_sprite(
    _: &mut CachedSource,
    _: &VideoFrame,
    _: &ferrous_core::Transform,
    _: usize,
) -> Option<ferrous_render::Sprite> {
    None
}

/// Where a cursor overlay lands on the canvas for a source at `transform`, or `None` when it is
/// outside the source's visible (cropped) area.
///
/// `overlay.position` is the hotspot in desktop pixels and `overlay.origin` the capture's top-left,
/// both physical. The image is clipped to the source's crop (so a pointer half off a cropped source
/// shows only its visible part), scaled with the source, and — when the source is rotated — rotated
/// about the same centre as the source. The result is an ordinary sprite transform: a small quad
/// over the source's frame, never part of the captured picture.
#[cfg(windows)]
pub(crate) fn cursor_transform(
    transform: &ferrous_core::Transform,
    frame: (u32, u32),
    overlay: &ferrous_capture::CursorOverlay,
) -> Option<ferrous_core::Transform> {
    let image = &overlay.image;
    let iw = i64::from(image.width);
    let ih = i64::from(image.height);
    if iw == 0 || ih == 0 {
        return None;
    }
    let [cl, ct, cr, cb] = transform.crop;
    let src_w = frame.0.saturating_sub(cl + cr);
    let src_h = frame.1.saturating_sub(ct + cb);
    if src_w == 0 || src_h == 0 || transform.scale_x <= 0.0 || transform.scale_y <= 0.0 {
        return None;
    }
    // The image's top-left in source (capture) pixels, then the part of it inside the crop.
    let sx =
        i64::from(overlay.position.0) - i64::from(overlay.origin.0) - i64::from(image.hotspot.0);
    let sy =
        i64::from(overlay.position.1) - i64::from(overlay.origin.1) - i64::from(image.hotspot.1);
    let left = (i64::from(cl) - sx).clamp(0, iw);
    let top = (i64::from(ct) - sy).clamp(0, ih);
    let right = ((sx + iw) - (i64::from(cl) + i64::from(src_w))).clamp(0, iw);
    let bottom = ((sy + ih) - (i64::from(ct) + i64::from(src_h))).clamp(0, ih);
    let vis_w = iw - left - right;
    let vis_h = ih - top - bottom;
    if vis_w <= 0 || vis_h <= 0 {
        return None;
    }
    let t = transform;
    let w = vis_w as f32 * t.scale_x;
    let h = vis_h as f32 * t.scale_y;
    // The pointer keeps its own shape on a flipped source; only its place is mirrored.
    let (mut ox, mut oy) = (
        ((sx + left) as f32 - cl as f32) * t.scale_x,
        ((sy + top) as f32 - ct as f32) * t.scale_y,
    );
    if t.flip_x {
        ox = src_w as f32 * t.scale_x - ox - w;
    }
    if t.flip_y {
        oy = src_h as f32 * t.scale_y - oy - h;
    }
    let (px, py) = (t.x + ox, t.y + oy);
    let (x, y) = if t.is_rotated() {
        // Rotate the sprite's centre about the source box's centre, exactly as the source's own
        // corners rotate; the quad carries the source's rotation about its own centre.
        let (bx, by) = (
            t.x + src_w as f32 * t.scale_x / 2.0,
            t.y + src_h as f32 * t.scale_y / 2.0,
        );
        let (c, s) = t.rotation_cs();
        let dx = px + w / 2.0 - bx;
        let dy = py + h / 2.0 - by;
        (
            bx + dx * c - dy * s - w / 2.0,
            by + dx * s + dy * c - h / 2.0,
        )
    } else {
        (px, py)
    };
    Some(ferrous_core::Transform {
        x,
        y,
        scale_x: t.scale_x,
        scale_y: t.scale_y,
        crop: [left as u32, top as u32, right as u32, bottom as u32],
        opacity: t.opacity,
        rotation: t.rotation,
        flip_x: false,
        flip_y: false,
        // A pointer is pixel art: nearest sampling keeps it crisp when the source is scaled.
        scale_filter: ferrous_core::ScaleFilter::Point,
        blend: ferrous_core::BlendMode::Normal,
    })
}

/// FILTERS-AB: the size of an item's newest frame, for the one-item scene's fit.
///
/// [`CachedSource::size`] is only set by a composition, and the compared item may live in a scene
/// nothing composes (the bench's second scene, an off-air source): the source's own newest frame is
/// then the answer. A clone reads its original's size.
pub(crate) fn item_frame_size(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<(u32, u32)> {
    let id = match &item.source {
        SourceConfig::Clone { source } => *source,
        _ => item.id,
    };
    let c = cache.get_mut(&id)?;
    if c.size.0 > 0 && c.size.1 > 0 {
        return Some(c.size);
    }
    c.source
        .as_mut()
        .and_then(|s| s.latest_frame())
        .map(|f| (f.width, f.height))
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// Multiview tier (b): the item ids the grid's tiles name, so `sync_sources` keeps their sources
/// running even when their scene is not on air. A scene tile contributes its first drawable item.
pub(crate) fn tile_item_ids(scenes: &SceneCollection, grid: &MultiviewGrid) -> Vec<u64> {
    let mut ids = Vec::with_capacity(grid.tiles.len());
    for tile in &grid.tiles {
        if let Some(item) = tile_item(scenes, &tile.source) {
            ids.push(item.id);
        }
    }
    ids
}

/// Multiview tier (b): the item a tile names: an item by id, or the first drawable item of a scene.
pub(crate) fn tile_item<'a>(
    scenes: &'a SceneCollection,
    source: &MultiviewTileSource,
) -> Option<&'a ferrous_core::SceneItem> {
    match source {
        MultiviewTileSource::Item(id) => scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter())
            .find(|i| i.id == *id),
        MultiviewTileSource::Scene(name) => scenes
            .scenes
            .iter()
            .find(|s| s.name == *name)
            // `walk` expands groups and skips the members of a hidden one, so the first entry is
            // the first item the scene would draw.
            .and_then(|s| s.walk().next().map(|(item, _)| item)),
    }
}

/// Multiview tier (b): a cell's rectangle in the sheet, from its row-major index. The shell derives
/// each tile's uv from the same arithmetic (cell `index`, `columns` per row, tile size).
pub(crate) fn tile_cell(index: u32, columns: u32, rows: u32, tile: (u32, u32)) -> Option<[u32; 4]> {
    if columns == 0 || rows == 0 || index >= columns * rows {
        return None;
    }
    let column = index % columns;
    let row = index / columns;
    Some([column * tile.0, row * tile.1, tile.0, tile.1])
}

/// One tile's gathered picture, kept alive until the sheet is composed.
pub(crate) struct TileGathered {
    index: u32,
    cell: [u32; 4],
    serial: u64,
    layers: SceneLayers,
}

/// What one sheet compose produced.
pub(crate) struct GridOutcome {
    preview: Option<SharedPreview>,
    /// Tiles whose source resolved to a frame (the rest are waiting for one).
    served: u32,
    /// Why a tile is missing, or why nothing composed.
    reason: Option<String>,
}

/// Multiview tier (b): composes one picture per tile at tile size into the sheet ring.
///
/// Every tile is the item it names **alone**, fitted to its cell in the sheet's own pixels (the
/// `compose_filter_ab` shape, widened from one item to N and given a size), so the sheet pass never
/// composes at canvas size and the programme's compose is untouched. A tile whose source has no
/// frame yet is counted out instead of being drawn black-as-if-live.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_multiview_grid(
    scenes: &SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    grid: &MultiviewGrid,
    sheet: (u32, u32),
    serials: &mut HashMap<u32, (MultiviewTileSource, u64)>,
    warnings: &mut NestWarnings,
) -> GridOutcome {
    let mut outcome = GridOutcome {
        preview: None,
        served: 0,
        reason: None,
    };
    let columns = grid.columns.max(1);
    let rows = grid.rows.max(1);
    let tile = (sheet.0 / columns, sheet.1 / rows);
    if tile.0 < 16 || tile.1 < 16 {
        outcome.reason = Some(format!(
            "a {}x{} tile picture is too small to compose",
            tile.0, tile.1
        ));
        return outcome;
    }
    let mut gathered: Vec<TileGathered> = Vec::with_capacity(grid.tiles.len());
    // The tile pictures are authored in the sheet's pixels: this is not a base-canvas layout, so
    // `scale_transform` (P0-6) must leave them alone.
    compositor.set_sheet_space(true);
    for request in &grid.tiles {
        let Some(cell) = tile_cell(request.index, columns, rows, tile) else {
            outcome.reason = Some(format!("tile {} has no cell in the grid", request.index));
            continue;
        };
        let Some(item) = tile_item(scenes, &request.source) else {
            outcome.reason = Some(match &request.source {
                MultiviewTileSource::Item(id) => format!("item {id} is not on any scene"),
                MultiviewTileSource::Scene(name) => format!("scene \"{name}\" has no item"),
            });
            continue;
        };
        // A nested scene is composed at canvas size by the engine, which is tier (c)'s shape: it
        // must not leak into the tile path (it would be a canvas compose per tile).
        if matches!(
            item.source,
            SourceConfig::Scene { .. } | SourceConfig::Group
        ) {
            continue;
        }
        let Some((sw, sh)) = item_frame_size(cache, item) else {
            outcome.reason = Some("waiting for the first frame".to_string());
            continue;
        };
        if sw == 0 || sh == 0 {
            continue;
        }
        // The item alone, fitted to its cell: the item's own placement is not the tile's (a tile
        // shows the source, not its position on some scene).
        let (cw, ch) = (tile.0 as f32, tile.1 as f32);
        let (sx, sy) = match request.fit {
            MultiviewFit::Contain => {
                let f = (cw / sw as f32).min(ch / sh as f32);
                (f, f)
            }
            MultiviewFit::Cover => {
                let f = (cw / sw as f32).max(ch / sh as f32);
                (f, f)
            }
            MultiviewFit::Stretch => (cw / sw as f32, ch / sh as f32),
        };
        let mut alone = item.clone();
        alone.visible = true;
        alone.transform = ferrous_core::Transform {
            x: cell[0] as f32 + (cw - sw as f32 * sx) / 2.0,
            y: cell[1] as f32 + (ch - sh as f32 * sy) / 2.0,
            scale_x: sx,
            scale_y: sy,
            ..Default::default()
        };
        let scene = ferrous_core::Scene {
            name: String::new(),
            items: vec![alone],
            vertical: Vec::new(),
            transition: None,
        };
        // Per-tile serial: the caller's serial plus a generation that moves when the tile starts
        // naming a different source, so a swap redraws even if the layers happened to compare equal.
        let entry = serials
            .entry(request.index)
            .or_insert_with(|| (request.source.clone(), 0u64));
        if entry.0 != request.source {
            *entry = (request.source.clone(), entry.1.wrapping_add(1));
        }
        let serial = request.serial.wrapping_add(entry.1);
        let layers = scene_layers(
            &scene,
            Some(scenes),
            cache,
            compositor,
            0,
            &mut Vec::new(),
            warnings,
            None,
            // A tile shows one source by itself: a canvas gesture has nothing to say about it.
            &ferrous_render::TransformOverrides::new(),
        );
        if layers.slots.is_empty() {
            continue;
        }
        gathered.push(TileGathered {
            index: request.index,
            cell,
            serial,
            layers,
        });
    }
    compositor.set_sheet_space(false);
    outcome.served = gathered.len() as u32;
    if gathered.is_empty() {
        return outcome;
    }
    let layers: Vec<Vec<Layer<'_>>> = gathered.iter().map(|t| t.layers.layers()).collect();
    let tiles: Vec<ferrous_render::MultiviewTile<'_>> = gathered
        .iter()
        .zip(&layers)
        .map(|(tile, layers)| ferrous_render::MultiviewTile {
            index: tile.index,
            cell: tile.cell,
            serial: tile.serial,
            layers,
        })
        .collect();
    outcome.preview = compositor.compose_multiview_sheet(&tiles);
    outcome
}

/// FILTERS-AB: composes the requested item **alone** into the preview target — the pane's "before"
/// (no chain) or "after" (the staged chain) picture — and reports whether that picture really is the
/// requested chain's result.
///
/// Route A of `docs/archive/wip/ui-parity/FILTERS-AB.md`: one item, forced visible, scaled to fit the canvas
/// from the top-left (the source-projector shape), into the existing preview ring through the side
/// render. No read-back, no fourth target, nothing on the program's path. The pane scales the ring
/// to fit, so both sides are the same picture at the same scale and position.
///
/// A chain the GPU path cannot plan (a plugin) or a step it had to omit (a LUT that did not load, a
/// background-removal model without a mask yet) makes the status `stale` with the reason: the caller
/// must badge it, never present it as the new chain's result.
pub(crate) fn compose_filter_ab(
    shared: &Shared,
    scenes: &SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    warnings: &mut NestWarnings,
    request: &FilterPreview,
    base: (u32, u32),
) -> FilterPreviewStatus {
    let mut status = FilterPreviewStatus {
        item_id: request.item_id,
        side: request.side,
        serial: request.serial,
        active: true,
        stale: false,
        reason: None,
    };
    let item = scenes
        .scenes
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|i| i.id == request.item_id);
    let Some(item) = item else {
        status.active = false;
        status.stale = true;
        status.reason = Some("the selected source is not on any scene".to_string());
        return status;
    };
    // The frame's size gives the fit that keeps the source's aspect; no frame, nothing to show.
    let size = item_frame_size(cache, item);
    let Some((sw, sh)) = size else {
        status.stale = true;
        status.reason = Some("waiting for the first frame".to_string());
        return status;
    };
    let none: ferrous_core::filters::VideoFilters = Vec::new();
    let chain: &ferrous_core::filters::VideoFilters = match request.side {
        FilterPreviewSide::Original => &none,
        FilterPreviewSide::Filtered => &request.chain,
    };
    // A plugin step only exists on the CPU path. The pane shows the reason instead of a picture
    // that would take the render thread's time every published frame (FILTERS-AB §4.4).
    let runnable = !chain.iter().any(|f| {
        f.enabled && matches!(f.filter, ferrous_core::filters::VideoFilter::Plugin { .. })
    });
    if !runnable {
        status.stale = true;
        status.reason =
            Some("this chain runs on the CPU (a plugin step); no live comparison".to_string());
    }
    let layer_filters: &ferrous_core::filters::VideoFilters = if runnable { chain } else { &none };
    let fit = (base.0 as f32 / sw as f32)
        .min(base.1 as f32 / sh as f32)
        .min(1.0);
    let mut alone = item.clone();
    alone.visible = true;
    alone.transform = ferrous_core::Transform {
        scale_x: fit,
        scale_y: fit,
        ..Default::default()
    };
    let scene = ferrous_core::Scene {
        name: String::new(),
        items: vec![alone],
        vertical: Vec::new(),
        transition: None,
    };
    let mut preview_item = PreviewOverride {
        item_id: request.item_id,
        filters: layer_filters,
        plan: Vec::new(),
        note: None,
    };
    let gathered = scene_layers(
        &scene,
        Some(scenes),
        cache,
        compositor,
        0,
        &mut Vec::new(),
        warnings,
        Some(&mut preview_item),
        // FILTERS-AB's one-item picture is its own target, not a canvas being dragged on.
        &ferrous_render::TransformOverrides::new(),
    );
    let layers = gathered.layers();
    match compositor.compose_to_target_serial(CanvasTarget::Preview, &layers, request.serial) {
        Ok(Some(preview)) => publish_shared_preview(shared, CanvasTarget::Preview, preview),
        Ok(None) => {
            status.active = false;
            status.stale = true;
            status.reason = Some("the preview target has no live ring".to_string());
            return status;
        }
        Err(error) => {
            log::warn!("filters A/B compose failed: {error:#}");
            status.active = false;
            status.stale = true;
            status.reason = Some(format!("the preview compose failed: {error:#}"));
            return status;
        }
    }
    if status.reason.is_some() {
        // A plugin chain: the picture is the item without it, already marked stale above.
        return status;
    }
    if let Some(note) = preview_item.note {
        status.stale = true;
        status.reason = Some(note);
        return status;
    }
    let wants_matte = chain.iter().any(|f| {
        f.enabled
            && matches!(
                f.filter,
                ferrous_core::filters::VideoFilter::BackgroundRemoval { .. }
            )
    });
    let has_matte = preview_item
        .plan
        .iter()
        .any(|step| matches!(step, ferrous_render::filters::GpuFilter::Matte { .. }));
    if wants_matte && !has_matte {
        status.stale = true;
        status.reason = Some(
            "the background-removal model is still loading; A and B are identical for now"
                .to_string(),
        );
    }
    status
}

/// Where to draw an item this frame, or `None` when it's hidden. Tracks when its visibility last
/// changed so its show / hide transition can play (the first sighting never animates).
pub(crate) fn presence(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<ferrous_core::Transform> {
    let plain = item.visible.then_some(item.transform);
    let Some(c) = cache.get_mut(&item.id) else {
        return plain;
    };
    let since = match c.shown {
        Some((v, at)) if v == item.visible => at,
        prev => {
            let at = if prev.is_none() {
                Instant::now() - Duration::from_secs(3600)
            } else {
                Instant::now()
            };
            c.shown = Some((item.visible, at));
            at
        }
    };
    let Some(tr) = (if item.visible {
        item.show_transition
    } else {
        item.hide_transition
    }) else {
        return plain;
    };
    let p = since.elapsed().as_secs_f32() * 1000.0 / tr.ms.max(1) as f32;
    if p >= 1.0 {
        return plain;
    }
    let shown = if item.visible { p } else { 1.0 - p };
    Some(tr.apply(&item.transform, shown, c.size))
}

/// An item's newest raw frame. A clone reads its original's frame; cloning a
/// clone (or yourself) shows nothing, which also rules out cycles.
#[cfg(test)]
pub(crate) fn item_frame(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<VideoFrame> {
    item_frame_with(cache, item, false)
}

/// Whether the GPU compositor can run all of an item's filters without the picture on the CPU
/// (plugins and background removal read pixels, so they need CPU frames).
pub(crate) fn gpu_resident_ok(filters: &ferrous_core::filters::VideoFilters) -> bool {
    use ferrous_core::filters::VideoFilter;
    !filters.iter().any(|f| {
        f.enabled
            && matches!(
                f.filter,
                VideoFilter::Plugin { .. } | VideoFilter::BackgroundRemoval { .. }
            )
    })
}

/// [`item_frame`], preferring a frame that lives only on the GPU when `gpu` is set and the source has one.
pub(crate) fn item_frame_with(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
    gpu: bool,
) -> Option<VideoFrame> {
    let id = match &item.source {
        SourceConfig::Clone { source } => {
            if *source == item.id || matches!(cache.get(source)?.config, SourceConfig::Clone { .. })
            {
                return None;
            }
            *source
        }
        _ => item.id,
    };
    let src = cache.get_mut(&id)?.source.as_mut()?;
    if gpu {
        if let Some(f) = src.latest_gpu_frame() {
            return Some(f);
        }
    }
    src.latest_frame()
}

/// Whether any cached source produced a new picture since the last call, or cannot say.
///
/// This is the cheap half of the static gate: a source that reuses its frame buffer on an unchanged
/// picture (`frame_serial` unchanged) does not force a compose. A source that cannot answer returns
/// `None`, which is treated as changed every frame — conservative, never a frozen picture.
pub(crate) fn sources_new_picture(cache: &mut HashMap<u64, CachedSource>) -> bool {
    let mut changed = false;
    for c in cache.values_mut() {
        // Only a source on screen can change the picture. A hidden one that is kept running (or
        // that cannot tell) must not hold the scene awake; showing it again draws by itself
        // (`visibility_changed`).
        if !c.activity.video {
            continue;
        }
        let (serial, cursor) = {
            let Some(src) = c.source.as_mut() else {
                continue;
            };
            src.poll();
            (src.frame_serial(), cursor_key(&**src))
        };
        if serial.is_none() || serial != c.frame_serial {
            changed = true;
            c.frame_serial = serial;
        }
        if cursor != c.cursor_key {
            changed = true;
            c.cursor_key = cursor;
        }
    }
    changed
}

pub(crate) fn cursor_key(src: &dyn ferrous_capture::Source) -> Option<(i32, i32, i32, i32, usize)> {
    #[cfg(windows)]
    {
        src.cursor_overlay().map(|o| {
            (
                o.position.0,
                o.position.1,
                o.origin.0,
                o.origin.1,
                Arc::as_ptr(&o.image) as usize,
            )
        })
    }
    #[cfg(not(windows))]
    {
        let _ = src;
        None
    }
}

/// Whether any item in the collection is inside a show/hide transition. Those animate by time, not
/// by a source frame, so the static gate must keep composing while one runs.
pub(crate) fn presence_animating(
    scenes: &SceneCollection,
    cache: &HashMap<u64, CachedSource>,
) -> bool {
    scenes
        .scenes
        .iter()
        .flat_map(|scene| scene.items.iter())
        .any(|item| {
            let Some(c) = cache.get(&item.id) else {
                return false;
            };
            let Some((visible, at)) = c.shown else {
                return false;
            };
            if visible != item.visible {
                return true;
            }
            let transition = if item.visible {
                item.show_transition
            } else {
                item.hide_transition
            };
            transition.is_some_and(|tr| at.elapsed().as_millis() < u128::from(tr.ms))
        })
}

/// Whether a source on screen has a filter whose result changes while the source's own picture does
/// not: a scroll moves by time, a background mask arrives after the picture it belongs to, and a
/// plugin may do anything. The still-scene gate must keep composing for them.
pub(crate) fn filters_animating(
    scenes: &SceneCollection,
    cache: &HashMap<u64, CachedSource>,
) -> bool {
    use ferrous_core::filters::VideoFilter;
    scenes
        .scenes
        .iter()
        .flat_map(|scene| scene.items.iter())
        .filter(|item| cache.get(&item.id).is_some_and(|c| c.activity.video))
        .flat_map(|item| item.video_filters.iter())
        .any(|f| {
            f.enabled
                && match &f.filter {
                    VideoFilter::Scroll { speed_x, speed_y } => *speed_x != 0.0 || *speed_y != 0.0,
                    VideoFilter::BackgroundRemoval { .. } | VideoFilter::Plugin { .. } => true,
                    VideoFilter::ChromaKey { .. }
                    | VideoFilter::ColorCorrection { .. }
                    | VideoFilter::Lut { .. } => false,
                }
        })
}

/// Adds a composition's per-layer costs to each item's frame accumulator.
pub(crate) fn attribute(
    cache: &mut HashMap<u64, CachedSource>,
    ids: &[u64],
    out: &ferrous_render::Composed,
) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(c) = cache.get_mut(id) {
            c.acc.1 += out.cpu_ms.get(i).copied().unwrap_or(0.0);
            c.acc.2 += out.gpu_ms.get(i).copied().unwrap_or(0.0);
        }
    }
}

/// Composes a scene on the vertical canvas using its vertical layout.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_vertical<'a>(
    scene: &'a ferrous_core::Scene,
    all: &'a SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    canvas: (u32, u32),
    main: (u32, u32),
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> VideoFrame {
    let gathered = vertical_layers(
        scene, all, cache, compositor, canvas, main, warnings, overrides,
    );
    let out = compositor.compose_timed_sprites(&gathered.layers(), &gathered.sprites());
    attribute(cache, &gathered.ids, &out);
    out.frame
}

/// The layers of a scene's vertical layout, without composing them (a transition mixes two sets).
#[allow(clippy::too_many_arguments)]
pub(crate) fn vertical_layers<'a>(
    scene: &'a ferrous_core::Scene,
    all: &'a SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    canvas: (u32, u32),
    main: (u32, u32),
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> SceneLayers {
    // An inner scene is the wide picture it is everywhere else, not one cut to this canvas.
    compositor.set_nested_size(main);
    // The vertical scene is a scene the user sees as the top level, so it starts the nesting path.
    let mut path = vec![scene.name.as_str()];
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut sprite_sets: Vec<Vec<ferrous_render::Sprite>> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    for (item, group) in scene.walk() {
        let nested = matches!(item.source, SourceConfig::Scene { .. });
        if let SourceConfig::Scene { name } = &item.source {
            let (t, visible) = scene.vertical_layout_in(item, &group, canvas, main);
            let t = overrides
                .get(ferrous_render::CanvasTarget::Vertical, item.id)
                .unwrap_or(t);
            let inner = all
                .scenes
                .iter()
                .find(|s| s.name == *name && s.name != scene.name);
            if let Some(inner) = inner.filter(|inner| {
                visible && draws_in_place(inner, all, cache, item, &t, main, canvas, 0)
            }) {
                let map = GroupMap {
                    x: t.x,
                    y: t.y,
                    scale: t.scale_x,
                };
                let mut gathered = scene_layers_at(
                    inner,
                    Some(all),
                    cache,
                    compositor,
                    1,
                    &mut path,
                    warnings,
                    None,
                    &ferrous_render::TransformOverrides::new(),
                    Some(map),
                );
                if let Some(c) = cache.get_mut(&item.id) {
                    c.size = main;
                    c.filter_error = None;
                }
                gathered.shift_sprites(slots.len());
                slots.append(&mut gathered.slots);
                sprite_sets.append(&mut gathered.sprites);
                ids.append(&mut gathered.ids);
                continue;
            }
        }
        let frame = if let SourceConfig::Scene { name } = &item.source {
            all.scenes
                .iter()
                .find(|s| s.name == *name && s.name != scene.name)
                .map(|inner| {
                    compose_nested(
                        inner,
                        Some(all),
                        cache,
                        compositor,
                        1,
                        &mut path,
                        warnings,
                        overrides,
                    )
                })
        } else {
            let gpu = (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
                && gpu_resident_ok(&item.video_filters);
            let mut f = item_frame_with(cache, item, gpu);
            if f.as_ref()
                .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
            {
                f = item_frame_with(cache, item, false);
            }
            f
        };
        let Some(f) = frame else { continue };
        // The size the UI hit-tests with and OBS-imported layouts resolve against. The main canvas
        // records it too, but it isn't composed while only the vertical canvas is on screen.
        // Auto-sized browser frames are smaller than the page, so report the page's size.
        let native = auto_browser_native(item, Some(all));
        if let Some(c) = cache.get_mut(&item.id) {
            c.size = if nested {
                main
            } else {
                native.unwrap_or((f.width, f.height))
            };
        }
        let (t, visible) = scene.vertical_layout_in(item, &group, canvas, main);
        if visible {
            // A gesture on the vertical pane carries its own canvas: the override is expressed in
            // this canvas's space, so it replaces the resolved vertical placement (and only for an
            // item the vertical layout draws at all — an override never makes a hidden one appear).
            let t = overrides
                .get(ferrous_render::CanvasTarget::Vertical, item.id)
                .unwrap_or(t);
            // The canvas may be composed smaller than it is laid out.
            let t = compositor.scale_transform(t);
            let t = if nested {
                whole_canvas(t, main, (f.width, f.height))
            } else {
                t
            };
            let mut plan = Vec::new();
            if item.video_filters.iter().any(|f| f.enabled) {
                // A nested scene's frame was composed on the CPU and is filtered on the CPU too,
                // like its main-canvas counterpart; that keeps the vertical path's GPU passes flat.
                let planned = if compositor.is_gpu() && !nested {
                    cache.get_mut(&item.id).and_then(|c| {
                        c.filters
                            .plan(&f, &item.video_filters)
                            .map(|(p, err)| (c, p, err))
                    })
                } else {
                    None
                };
                match planned {
                    Some((c, p, err)) => {
                        c.filter_error = err;
                        plan = p;
                    }
                    None => jobs.push(FilterJob {
                        slot: slots.len(),
                        id: item.id,
                        frame: f.to_bgra(),
                        filters: &item.video_filters,
                        preview: false,
                    }),
                }
            } else if let Some(c) = cache.get_mut(&item.id) {
                c.filter_error = None;
            }
            let cursor = cache
                .get_mut(&item.id)
                .and_then(|c| cursor_sprite(c, &f, &t, slots.len()))
                .into_iter()
                .collect::<Vec<_>>();
            let draw_t = transform_for_frame(item, &f, Some(all), t);
            slots.push((f, draw_t, plan));
            sprite_sets.push(cursor);
            ids.push(item.id);
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    SceneLayers {
        slots,
        ids,
        sprites: sprite_sets,
    }
}
