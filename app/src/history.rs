//! Undo and redo for scene edits: snapshots of the scene collection, taken
//! once an edit has settled (button released, field left), so dragging a
//! source or a slider is one step, not hundreds.
//!
//! **Ownership.** The live collection stays `Vec<Scene>`: every caller keeps
//! its `&mut Scene`, and no global `Arc` refactor is needed. A history entry
//! stores a `skeleton` (the collection-level fields, no scenes) plus
//! `Vec<Arc<Scene>>` built by *deep-cloning every scene that differs from the
//! previous entry*. The clones are private to the history: a later mutation of
//! the live `Scene` cannot reach them, and nothing ever calls `Arc::get_mut` /
//! `make_mut` on a stored scene. Restoring a step materialises the Arcs back
//! into a plain `SceneCollection` (one deep clone, only on undo/redo).

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrous_core::{Scene, SceneCollection, SceneItem};

const LIMIT: usize = 100;
/// Accounted-byte ceiling for every retained entry (`undo` + `redo` + `base`). The oldest undo
/// steps are evicted first; if the undo stack is empty, the farthest redo steps follow. It is a
/// backstop for a plugin state larger than a sane session, not the primary limit: with per-scene
/// sharing a 100-step, 499-item history is under 1 MB.
const BYTE_LIMIT: usize = 32 * 1024 * 1024;
/// How often the collection is compared with the last snapshot.
const CHECK_EVERY: Duration = Duration::from_millis(150);

/// The faders that are not in a scene (desktop sound, the microphone, a GoXLR's channels): each
/// channel's id, name and volume.
pub type Faders = Vec<(String, String, f32)>;

/// Undo/redo history of scene collections and faders.
pub struct History {
    /// The faders as they are now; see [`History::note_faders`].
    faders: Faders,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    base: Snapshot,
    checked: Instant,
    /// The accounted-byte ceiling; a field so a test can force the eviction path.
    byte_limit: usize,
    evicted: u64,
}

/// One retained edit: the cheap collection-level state plus shared, immutable scenes.
struct Snapshot {
    /// Empty `scenes`, but carries `current`, the id cursor, the collection transition and the
    /// schema marker (`SceneCollection::skeleton`).
    skeleton: SceneCollection,
    scenes: Vec<Arc<Scene>>,
    faders: Faders,
}

impl Snapshot {
    /// Build a snapshot from the live collection, reusing the previous entry's `Arc` for every
    /// scene that is deeply equal. Comparison is by index: a scene inserted/removed/reordered
    /// clones the scenes from that point on, which is correct (and one rare step).
    fn from_collection(
        now: &SceneCollection,
        faders: &Faders,
        previous: Option<&Snapshot>,
    ) -> Self {
        let scenes = now
            .scenes
            .iter()
            .enumerate()
            .map(|(i, scene)| match previous.and_then(|p| p.scenes.get(i)) {
                Some(shared) if shared.as_ref() == scene => Arc::clone(shared),
                _ => Arc::new(scene.clone()),
            })
            .collect();
        Self {
            skeleton: now.skeleton(),
            scenes,
            faders: faders.clone(),
        }
    }

    /// A real collection for `History::undo`/`redo` to install. `next_id`, the collection
    /// transition and the schema marker come from the skeleton; the scenes are deep-cloned so
    /// the next live edit cannot touch this snapshot.
    fn materialize(&self) -> SceneCollection {
        let mut c = self.skeleton.clone();
        c.scenes = self.scenes.iter().map(|s| s.as_ref().clone()).collect();
        c
    }
}

/// Which scene is live isn't an edit, so it isn't compared or undone.
fn same(now: &SceneCollection, base: &Snapshot) -> bool {
    now.transition == base.skeleton.transition
        && now.scenes.len() == base.scenes.len()
        && now
            .scenes
            .iter()
            .zip(&base.scenes)
            .all(|(live, saved)| live == saved.as_ref())
}

/// [`same`], apart from what is muted.
fn same_but_mutes(now: &SceneCollection, base: &Snapshot) -> bool {
    now.transition == base.skeleton.transition
        && now.scenes.len() == base.scenes.len()
        && now.scenes.iter().zip(&base.scenes).all(|(live, saved)| {
            if live == saved.as_ref() {
                return true;
            }
            let mut live = live.clone();
            for (a, b) in live.items.iter_mut().zip(&saved.items) {
                a.audio_muted = b.audio_muted;
            }
            live == **saved
        })
}

fn same_faders(a: &Faders, b: &Faders) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.0 == b.0 && (a.2 - b.2).abs() < 1e-4)
}

/// The edit that made `new` out of `old`, in words that follow "Undo" and "Undid".
fn describe(old: &Snapshot, new: &Snapshot) -> String {
    let moved =
        |(a, b): &(&(String, String, f32), &(String, String, f32))| (a.2 - b.2).abs() > 1e-4;
    if let Some((a, _)) = old.faders.iter().zip(&new.faders).find(moved) {
        return format!("the volume of “{}”", a.1);
    }
    if old.skeleton.transition != new.skeleton.transition {
        return "the transition change".into();
    }
    let missing = |from: &Snapshot, other: &Snapshot| {
        from.scenes
            .iter()
            .find(|s| !other.scenes.iter().any(|o| o.name == s.name))
            .map(|s| s.name.clone())
    };
    match old.scenes.len().cmp(&new.scenes.len()) {
        std::cmp::Ordering::Less => {
            let name = missing(new, old).unwrap_or_default();
            return format!("adding the scene “{name}”");
        }
        std::cmp::Ordering::Greater => {
            let name = missing(old, new).unwrap_or_default();
            return format!("deleting the scene “{name}”");
        }
        std::cmp::Ordering::Equal => {}
    }
    let changed: Vec<(&Scene, &Scene)> = old
        .scenes
        .iter()
        .zip(&new.scenes)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| (a.as_ref(), b.as_ref()))
        .collect();
    let [(a, b)] = changed[..] else {
        return if missing(old, new).is_none() {
            "moving a scene".into()
        } else {
            "the last change".into()
        };
    };
    if a.name != b.name {
        return format!("renaming the scene “{}”", a.name);
    }
    let what = describe_items(&a.items, &b.items);
    // Somewhere else than on the canvas, nothing would seem to happen.
    if new.scenes.len() > 1 {
        format!("{what} in “{}”", b.name)
    } else {
        what
    }
}

fn describe_items(old: &[SceneItem], new: &[SceneItem]) -> String {
    let only = |a: &[SceneItem], b: &[SceneItem]| -> Vec<String> {
        a.iter()
            .filter(|i| !b.iter().any(|o| o.id == i.id))
            .map(|i| i.name.clone())
            .collect()
    };
    for (verb, names) in [("adding", only(new, old)), ("removing", only(old, new))] {
        match &names[..] {
            [] => {}
            [one] => return format!("{verb} “{one}”"),
            many => return format!("{verb} {} sources", many.len()),
        }
    }
    let changed: Vec<(&SceneItem, &SceneItem)> = old
        .iter()
        .filter_map(|a| new.iter().find(|b| b.id == a.id).map(|b| (a, b)))
        .filter(|(a, b)| a != b)
        .collect();
    let [(a, b)] = changed[..] else {
        return if changed.is_empty() {
            "the change of order".into()
        } else {
            format!("the change to {} sources", changed.len())
        };
    };
    let name = &b.name;
    if a.name != b.name {
        format!("renaming “{}”", a.name)
    } else if a.visible != b.visible {
        let verb = if b.visible { "showing" } else { "hiding" };
        format!("{verb} “{name}”")
    } else if a.locked != b.locked {
        let verb = if b.locked { "locking" } else { "unlocking" };
        format!("{verb} “{name}”")
    } else if a.transform != b.transform {
        format!("moving “{name}”")
    } else if a.audio_volume != b.audio_volume {
        format!("the volume of “{name}”")
    } else if a.video_filters != b.video_filters || a.audio_filters != b.audio_filters {
        format!("the filters of “{name}”")
    } else {
        format!("the change to “{name}”")
    }
}

impl History {
    /// Creates history seeded with the current collection.
    pub fn new(now: &SceneCollection) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            base: Snapshot::from_collection(now, &Faders::new(), None),
            faders: Faders::new(),
            checked: Instant::now(),
            byte_limit: BYTE_LIMIT,
            evicted: 0,
        }
    }

    /// Forgets everything (a different collection was loaded).
    pub fn reset(&mut self, now: &SceneCollection) {
        self.undo.clear();
        self.redo.clear();
        self.base = Snapshot::from_collection(now, &self.faders, None);
        self.evicted = 0;
    }

    /// The faders outside the scenes, before [`Self::observe`], [`Self::undo`] or [`Self::redo`].
    /// A channel seen for the first time, or gone, is not an edit.
    pub fn note_faders(&mut self, now: Faders) {
        let ids = |f: &Faders| f.iter().map(|(id, ..)| id.clone()).collect::<Vec<_>>();
        if ids(&now) != ids(&self.base.faders) {
            self.base.faders.clone_from(&now);
        }
        self.faders = now;
    }

    /// Where the last undo or redo put the faders.
    pub fn faders(&self) -> &Faders {
        &self.base.faders
    }

    fn unchanged(&self, now: &SceneCollection) -> bool {
        same(now, &self.base) && same_faders(&self.faders, &self.base.faders)
    }

    /// Takes the live state as the newest step. Muting is not one: it is done while on air, by
    /// hotkeys too, and an undo must never put a microphone back on.
    fn settle(&mut self, now: &SceneCollection) {
        if self.unchanged(now) {
            return;
        }
        let step =
            !same_but_mutes(now, &self.base) || !same_faders(&self.faders, &self.base.faders);
        let next = Snapshot::from_collection(now, &self.faders, Some(&self.base));
        let old = std::mem::replace(&mut self.base, next);
        if step {
            self.undo.push(old);
            if self.undo.len() > LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.trim();
        }
    }

    /// What an undo would take back, to follow "Undo": "hiding “Webcam”".
    pub fn undo_label(&self) -> Option<String> {
        self.undo.last().map(|old| describe(old, &self.base))
    }

    /// What a redo would do again.
    pub fn redo_label(&self) -> Option<String> {
        self.redo.last().map(|next| describe(&self.base, next))
    }

    /// Whether [`Self::observe`] would look now.
    pub fn due(&self) -> bool {
        self.checked.elapsed() >= CHECK_EVERY
    }

    /// Call every frame. `busy` while the user is still dragging or typing.
    pub fn observe(&mut self, now: &SceneCollection, busy: bool) {
        if busy || self.checked.elapsed() < CHECK_EVERY {
            return;
        }
        self.checked = Instant::now();
        self.settle(now);
    }

    /// Whether an undo step is available.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether a redo step is available.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Restores the previous snapshot into `now`, keeping the live scene.
    pub fn undo(&mut self, now: &mut SceneCollection) -> bool {
        // A change made a moment ago may not be a step yet: it is the one to take back.
        self.settle(now);
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.step(now, prev, true)
    }

    /// Restores the next snapshot into `now`.
    pub fn redo(&mut self, now: &mut SceneCollection) -> bool {
        self.settle(now);
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.step(now, next, false)
    }

    fn step(&mut self, now: &mut SceneCollection, target: Snapshot, undoing: bool) -> bool {
        let from = std::mem::replace(&mut self.base, target);
        if undoing {
            &mut self.redo
        } else {
            &mut self.undo
        }
        .push(from);
        let mut target = self.base.materialize();
        // What is muted stays muted, and the other way round.
        let muted: std::collections::HashMap<u64, bool> = now
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .map(|i| (i.id, i.audio_muted))
            .collect();
        for item in target.scenes.iter_mut().flat_map(|s| &mut s.items) {
            if let Some(m) = muted.get(&item.id) {
                item.audio_muted = *m;
            }
        }
        let live = now.current;
        *now = target;
        now.current = live.min(now.scenes.len().saturating_sub(1));
        self.trim();
        true
    }

    /// Accounted bytes of every retained entry, counting each shared scene allocation once.
    ///
    /// This is the number the byte cap uses and the tests assert. It is not RSS: it counts the
    /// payload (`capacity`) plus the inline struct/Arc-header/pointer-vector costs, so it stays
    /// deterministic across allocators.
    pub fn accounted_bytes(&self) -> usize {
        let mut seen: HashSet<*const Scene> = HashSet::new();
        let mut total = 0usize;
        let mut add = |s: &Snapshot| {
            total += size_of::<Snapshot>()
                + s.scenes.capacity() * size_of::<Arc<Scene>>()
                + s.skeleton.transition.heap_bytes()
                + s.faders
                    .iter()
                    .map(|f| f.0.capacity() + f.1.capacity() + size_of_val(f))
                    .sum::<usize>();
            for scene in &s.scenes {
                if seen.insert(Arc::as_ptr(scene)) {
                    total += size_of::<Scene>() + 2 * size_of::<usize>() + scene.heap_bytes();
                }
            }
        };
        add(&self.base);
        for s in &self.undo {
            add(s);
        }
        for s in &self.redo {
            add(s);
        }
        total
    }

    /// How many edits the byte cap has evicted in this session.
    pub fn evicted_steps(&self) -> u64 {
        self.evicted
    }

    /// A sentence for the shell when the cap has fired: what was lost and what is left.
    pub fn evicted_note(&self) -> Option<String> {
        (self.evicted > 0).then(|| {
            format!(
                "Undo history trimmed: the oldest {} edit(s) were dropped to keep it under {} MB; \
                 undo now reaches back {} step(s).",
                self.evicted,
                self.byte_limit / (1024 * 1024),
                self.undo.len()
            )
        })
    }

    /// Enforce the byte cap after every change to the retained set. One huge plugin state can
    /// exceed the cap by itself; the current state (`base`) is never dropped, so the cap can only
    /// bound the history around it.
    fn trim(&mut self) {
        if self.accounted_bytes() <= self.byte_limit {
            return;
        }
        let mut evicted = 0usize;
        while self.accounted_bytes() > self.byte_limit && !self.undo.is_empty() {
            self.undo.remove(0);
            evicted += 1;
        }
        while self.accounted_bytes() > self.byte_limit && !self.redo.is_empty() {
            self.redo.remove(0);
            evicted += 1;
        }
        if evicted > 0 {
            self.evicted += evicted as u64;
            log::warn!(
                "undo history: evicted {evicted} oldest step(s) to stay under {} MB (now {} step(s))",
                self.byte_limit / (1024 * 1024),
                self.undo.len()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::{Scene, SourceConfig};

    fn settle(h: &mut History, c: &SceneCollection) {
        h.checked -= CHECK_EVERY;
        h.observe(c, false);
    }

    /// A project with `items` colour sources spread over scenes of five, the shape of the
    /// measured 499-item audit project.
    fn project(items: usize) -> SceneCollection {
        let scenes = items.div_ceil(5).max(1);
        let mut c = SceneCollection::default();
        c.scenes = (0..scenes)
            .map(|i| Scene::new(format!("Scene {i}")))
            .collect();
        for i in 0..items {
            c.add_item_to(
                i % scenes,
                format!("Source {i}"),
                SourceConfig::Color {
                    bgra: [0; 4],
                    width: 4,
                    height: 4,
                },
            );
        }
        c
    }

    fn same_collection(a: &SceneCollection, b: &SceneCollection) -> bool {
        a.scenes == b.scenes && a.transition == b.transition
    }

    #[test]
    fn edits_undo_and_redo_in_order_and_keep_the_live_scene() {
        let mut c = SceneCollection::default();
        let mut h = History::new(&c);
        let n = c.scenes[0].items.len();
        c.add_item_to(
            0,
            "a",
            SourceConfig::Color {
                bgra: [0; 4],
                width: 4,
                height: 4,
            },
        );
        settle(&mut h, &c);
        c.add_item_to(
            0,
            "b",
            SourceConfig::Color {
                bgra: [0; 4],
                width: 4,
                height: 4,
            },
        );
        settle(&mut h, &c);
        assert!(h.can_undo() && !h.can_redo());
        assert!(h.undo(&mut c));
        assert_eq!(c.scenes[0].items.len(), n + 1);
        assert!(h.undo(&mut c));
        assert_eq!(c.scenes[0].items.len(), n);
        assert!(!h.undo(&mut c));
        assert!(h.redo(&mut c) && h.redo(&mut c));
        assert_eq!(c.scenes[0].items.len(), n + 2);
        assert!(!h.can_redo());
    }

    #[test]
    fn a_busy_edit_is_one_step_and_a_new_edit_clears_redo() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(
            0,
            "a",
            SourceConfig::Color {
                bgra: [0; 4],
                width: 4,
                height: 4,
            },
        );
        let mut h = History::new(&c);
        for x in 0..50 {
            c.scenes[0].items.last_mut().unwrap().transform.x = x as f32;
            h.checked -= CHECK_EVERY;
            h.observe(&c, true); // still dragging
        }
        assert!(!h.can_undo());
        settle(&mut h, &c);
        assert_eq!(h.undo.len(), 1);
        h.undo(&mut c);
        assert_eq!(c.scenes[0].items.last().unwrap().transform.x, 0.0);
        assert!(h.can_redo());
        c.scenes[0].items.retain(|i| i.id != id);
        settle(&mut h, &c);
        assert!(!h.can_redo());
    }

    /// An edit is taken back at once, not after the history has looked at it.
    #[test]
    fn an_edit_made_a_moment_ago_is_the_one_undone() {
        let mut c = project(2);
        let mut h = History::new(&c);
        c.scenes[0].items[0].visible = false;
        assert!(h.undo(&mut c), "with nothing before it");
        assert!(c.scenes[0].items[0].visible);
        c.scenes[0].items[0].visible = false;
        settle(&mut h, &c);
        c.scenes[0].items[1].visible = false;
        assert!(h.undo(&mut c));
        assert!(!c.scenes[0].items[0].visible && c.scenes[0].items[1].visible);
    }

    /// Muting is no step, and an undo leaves it as it is.
    #[test]
    fn an_undo_never_unmutes() {
        let mut c = project(1);
        let mut h = History::new(&c);
        c.scenes[0].items[0].audio_muted = true;
        settle(&mut h, &c);
        assert!(!h.can_undo());
        c.scenes[0].items[0].visible = false;
        settle(&mut h, &c);
        c.scenes[0].items[0].audio_muted = false;
        settle(&mut h, &c);
        c.scenes[0].items[0].audio_muted = true;
        assert!(h.undo(&mut c));
        assert!(c.scenes[0].items[0].visible && c.scenes[0].items[0].audio_muted);
        settle(&mut h, &c);
        assert!(h.can_redo(), "the mute that stayed is not a new edit");
    }

    #[test]
    fn a_fader_outside_the_scenes_is_undone_and_named() {
        let fader = |v| vec![("mic".to_string(), "Mic/Aux".to_string(), v)];
        let mut c = project(1);
        let mut h = History::new(&c);
        h.note_faders(fader(1.0));
        settle(&mut h, &c);
        assert!(!h.can_undo(), "seeing a channel is not an edit");
        h.note_faders(fader(0.5));
        settle(&mut h, &c);
        assert_eq!(h.undo_label().as_deref(), Some("the volume of “Mic/Aux”"));
        assert!(h.undo(&mut c));
        assert_eq!(h.faders()[0].2, 1.0);
        h.note_faders(fader(1.0));
        assert!(h.redo(&mut c));
        assert_eq!(h.faders()[0].2, 0.5);
    }

    #[test]
    fn an_undo_says_what_it_takes_back() {
        type Edit = fn(&mut SceneCollection);
        let edits: [(Edit, &str); 6] = [
            (
                |c| c.scenes[0].items[0].visible = false,
                "hiding “Source 0” in “Scene 0”",
            ),
            (
                |c| c.scenes[1].items[0].transform.x = 9.0,
                "moving “Source 1” in “Scene 1”",
            ),
            (
                |c| c.scenes[0].items[0].audio_volume = 0.3,
                "the volume of “Source 0” in “Scene 0”",
            ),
            (
                |c| drop(c.scenes[0].items.remove(1)),
                "removing “Source 2” in “Scene 0”",
            ),
            (|c| drop(c.scenes.remove(1)), "deleting the scene “Scene 1”"),
            (|c| c.transition.duration_ms += 50, "the transition change"),
        ];
        for (edit, words) in edits {
            let mut c = project(10);
            let mut h = History::new(&c);
            edit(&mut c);
            settle(&mut h, &c);
            assert_eq!(h.undo_label().as_deref(), Some(words));
            assert!(h.undo(&mut c));
            assert_eq!(h.redo_label().as_deref(), Some(words));
        }
    }

    #[test]
    fn switching_scenes_is_not_an_edit() {
        let mut c = SceneCollection::default();
        c.scenes.push(ferrous_core::Scene::new("B"));
        let mut h = History::new(&c);
        c.current = 1;
        settle(&mut h, &c);
        assert!(!h.can_undo());
    }

    /// The ownership rule, asserted as deep equality: mutating the live scene after a snapshot
    /// must not change what that snapshot restores.
    #[test]
    fn a_later_live_mutation_never_reaches_an_older_snapshot() {
        let mut c = project(10);
        let mut h = History::new(&c);
        c.scenes[0].items[0].name = "first edit".into();
        settle(&mut h, &c);
        let saved = h.undo[0].materialize();
        let saved_name = saved.scenes[0].items[0].name.clone();
        assert_eq!(saved_name, "Source 0");

        c.scenes[0].items[0].name = "second edit".into();
        c.scenes[0].items[0].transform.x = 123.0;
        let old = h.undo[0].materialize();
        assert_eq!(old.scenes[0].items[0].name, saved_name);
        assert_eq!(old.scenes[0].items[0].transform.x, 0.0);
        assert_ne!(old.scenes[0], c.scenes[0]);
    }

    /// 100 retained steps at 100 items must fit the COW budget, not the full-snapshot one.
    #[test]
    fn one_hundred_steps_at_one_hundred_items_stay_inside_the_cow_budget() {
        let mut c = project(100);
        let mut h = History::new(&c);
        for i in 1..=100 {
            c.scenes[0].items[0].transform.x = i as f32;
            settle(&mut h, &c);
        }
        assert_eq!(h.undo.len(), 100);
        let bytes = h.accounted_bytes();
        assert!(
            bytes > 100_000,
            "the test must measure real payload: {bytes}"
        );
        assert!(
            bytes < 2 * 1024 * 1024,
            "COW history should stay well under 2 MB at 100 items, got {bytes}"
        );
        assert!(h.evicted_steps() == 0, "the 32 MB cap must not fire here");
    }

    #[test]
    fn undo_and_redo_restore_an_added_removed_and_reordered_scene() {
        let mut c = project(10);
        let mut h = History::new(&c);
        let s0 = c.clone();

        c.scenes.push(Scene::new("Bonus"));
        settle(&mut h, &c);
        let s1 = c.clone();

        c.scenes.remove(0);
        settle(&mut h, &c);
        let s2 = c.clone();

        c.scenes.swap(0, 1);
        settle(&mut h, &c);
        let s3 = c.clone();

        assert!(h.undo(&mut c));
        assert!(same_collection(&c, &s2));
        assert!(h.undo(&mut c));
        assert!(same_collection(&c, &s1));
        assert!(h.undo(&mut c));
        assert!(same_collection(&c, &s0));
        assert!(!h.can_undo());

        assert!(h.redo(&mut c));
        assert!(same_collection(&c, &s1));
        assert!(h.redo(&mut c));
        assert!(same_collection(&c, &s2));
        assert!(h.redo(&mut c));
        assert!(same_collection(&c, &s3));
        assert!(!h.can_redo());
    }

    #[test]
    fn the_byte_cap_evicts_the_oldest_steps_and_reports_it() {
        let mut c = project(20);
        let mut h = History::new(&c);
        h.byte_limit = 1; // force the cap on every entry
        for i in 1..=5 {
            c.scenes[0].items[0].transform.x = i as f32;
            settle(&mut h, &c);
        }
        assert!(h.evicted_steps() > 0);
        assert!(h.undo.len() < 5, "{:?}", h.undo.len());
        let note = h.evicted_note().expect("the shell is told");
        assert!(
            note.contains("trimmed") && note.contains("dropped"),
            "{note}"
        );
    }
}
