//! Transient per-item placement for a canvas gesture in progress.
//!
//! A canvas drag is commit-on-release: the scene is written once, at the end of the gesture, so the
//! history and the dirty flag stay clean. Without something else, the picture would therefore stand
//! still for the whole drag and only jump when the button comes up. This map is that something: the
//! shell publishes the draft [`Transform`] for the item being dragged, the compositor draws it
//! instead of the item's own, and the entry is dropped when the gesture ends.
//!
//! It is **not** part of the document. Nothing here reaches the scene, the history, the autosave or
//! a saved project: the collection the engine holds is only ever read, and the map lives beside it.
//!
//! ## Cost
//!
//! A composition looks up one entry per visible item ([`TransformOverrides::get`]): one hash of a
//! `(canvas, id)` pair against a map that is empty outside a drag (`HashMap::get` on an empty map
//! still hashes, so a frame without a drag pays a hash per item and nothing else). No allocation
//! happens on the compose path: the map is built by the shell, swapped into the engine as an `Arc`
//! and read by the render thread, exactly like the scene collection.
//!
//! ## Memo interaction
//!
//! No cache key changes. Both caches in the renderer key on the **composed layer set**, which
//! already carries the transform: the scene memo compares `Layer::transform` (`Memo::matches`, and
//! `inputs_of` records it) and the static prefix compares the whole transform
//! (`PrefixLayerKey::matches`). An override that moves an item therefore gives a *different* key —
//! a memo miss and, if the moved item is inside the cached prefix, a prefix rebuild — and clearing
//! it gives the scene's key back, so the picture returns to the cached frame. In other words a drag
//! costs what the same scene would cost if the scene itself were being written every frame (a real
//! compose per frame, the prefix rebuilt while the moved item is part of it), which is the price of
//! the picture following the pointer and the thing the old live write paid too — without its
//! history and autosave churn.
//!
//! The one thing the memo does need is a nudge when the map *changes*: a memo hit draws nothing and
//! re-publishes no window texture, so the shell would keep the previous picture. The engine forces
//! one draw per [`TransformOverrides::generation`] change (see `render_loop`).
//!
//! ## Lifetime
//!
//! The shell publishes every UI frame while the gesture is live (a still pointer still refreshes
//! it), and removes the entry on release and on Escape. As a backstop for anything that skips those
//! paths — a panic inside a frame, a gesture whose pane stopped being drawn — an entry older than
//! [`OVERRIDE_TTL`] is inert: [`TransformOverrides::prune`] drops it and the render loop prunes the
//! map once per frame before composing. The engine also clears the whole map when the scene
//! collection actually changes (scene switch, item removal, undo, load) and when a render loop
//! starts (a device rebuild), so an override can never outlive the drag that made it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ferrous_core::Transform;

use crate::CanvasTarget;

/// How long an entry stays live without being refreshed. The shell refreshes every UI frame during
/// a gesture, so this only expires what nothing is driving any more (an abandoned drag).
pub const OVERRIDE_TTL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
struct Entry {
    transform: Transform,
    /// When the shell last published it.
    refreshed: Instant,
}

/// Per-item placements the compositor draws instead of the item's own, keyed by the canvas they
/// belong to and the item id. See the module documentation for the lifetime and the cost.
#[derive(Clone, Debug, Default)]
pub struct TransformOverrides {
    entries: HashMap<(CanvasTarget, u64), Entry>,
    /// Bumped whenever what the compositor would draw from this map changes, so the render loop can
    /// force one real draw (a memo hit would otherwise leave the window preview on the old picture).
    generation: u64,
}

impl TransformOverrides {
    /// Creates an empty override map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Which revision of the map this is. Compare with the last one a caller used; a difference
    /// means the composed picture changed even if a memo would serve the new layer set.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether no overrides are live.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of live overrides.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The override for `id` on `target`, if one is live. The one call a composition makes per
    /// visible item; it does not read the clock (the caller prunes once per frame).
    pub fn get(&self, target: CanvasTarget, id: u64) -> Option<Transform> {
        self.entries.get(&(target, id)).map(|e| e.transform)
    }

    /// Publishes (or refreshes) the draft transform for `id` on `target`.
    ///
    /// An unchanged transform only refreshes the entry's clock, so a pointer held still costs no
    /// forced draw. Expired entries are dropped on the way, so a shell that only ever publishes
    /// cannot grow the map past the items it is actually dragging.
    pub fn set(&mut self, target: CanvasTarget, id: u64, transform: Transform, now: Instant) {
        self.prune(now);
        if let Some(e) = self.entries.get_mut(&(target, id)) {
            if e.transform == transform {
                e.refreshed = now;
                return;
            }
        }
        self.entries.insert(
            (target, id),
            Entry {
                transform,
                refreshed: now,
            },
        );
        self.generation += 1;
    }

    /// Drops one item's override (a gesture ended on that item).
    pub fn remove(&mut self, target: CanvasTarget, id: u64) {
        if self.entries.remove(&(target, id)).is_some() {
            self.generation += 1;
        }
    }

    /// Drops every override (the scene changed under a drag, or a render loop is starting).
    pub fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.entries.clear();
            self.generation += 1;
        }
    }

    /// Drops entries nothing has refreshed within [`OVERRIDE_TTL`]. Returns whether anything went,
    /// in which case the generation moved with it. One `retain` over the live entries, no
    /// allocation.
    pub fn prune(&mut self, now: Instant) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let before = self.entries.len();
        self.entries
            .retain(|_, e| now.saturating_duration_since(e.refreshed) < OVERRIDE_TTL);
        let dropped = self.entries.len() != before;
        if dropped {
            self.generation += 1;
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::Transform;

    fn at(x: f32, y: f32) -> Transform {
        Transform {
            x,
            y,
            ..Transform::default()
        }
    }

    #[test]
    fn an_override_is_only_seen_on_its_own_canvas_and_item() {
        let now = Instant::now();
        let mut o = TransformOverrides::new();
        o.set(CanvasTarget::Program, 7, at(100.0, 20.0), now);

        assert_eq!(o.get(CanvasTarget::Program, 7), Some(at(100.0, 20.0)));
        assert_eq!(o.get(CanvasTarget::Vertical, 7), None, "other canvas");
        assert_eq!(o.get(CanvasTarget::Program, 8), None, "other item");

        o.set(CanvasTarget::Vertical, 7, at(5.0, 6.0), now);
        assert_eq!(o.get(CanvasTarget::Program, 7), Some(at(100.0, 20.0)));
        assert_eq!(o.get(CanvasTarget::Vertical, 7), Some(at(5.0, 6.0)));
        assert_eq!(o.len(), 2);
    }

    #[test]
    fn setting_then_clearing_a_scene_leaves_no_override() {
        let now = Instant::now();
        let mut o = TransformOverrides::new();
        assert!(o.is_empty());
        let gen = o.generation();

        o.set(CanvasTarget::Program, 1, at(10.0, 0.0), now);
        assert_eq!(o.get(CanvasTarget::Program, 1), Some(at(10.0, 0.0)));
        assert_ne!(o.generation(), gen, "a new placement asks for one draw");

        o.remove(CanvasTarget::Program, 1);
        assert!(o.is_empty());
        assert_eq!(o.get(CanvasTarget::Program, 1), None, "back to the scene");
        assert_ne!(o.generation(), gen + 1, "the removal asks for another draw");

        // Removing what is not there changes nothing (no forced draw for a no-op).
        let after = o.generation();
        o.remove(CanvasTarget::Program, 1);
        assert_eq!(o.generation(), after);
    }

    #[test]
    fn an_unchanged_transform_refreshes_without_a_forced_draw() {
        let t0 = Instant::now();
        let mut o = TransformOverrides::new();
        o.set(CanvasTarget::Program, 3, at(1.0, 2.0), t0);
        let gen = o.generation();

        o.set(
            CanvasTarget::Program,
            3,
            at(1.0, 2.0),
            t0 + OVERRIDE_TTL / 2,
        );
        assert_eq!(o.generation(), gen, "the picture did not change");
        // …but the clock did move: well past the original stamp it is still live.
        o.prune(t0 + OVERRIDE_TTL - Duration::from_millis(1));
        assert_eq!(o.get(CanvasTarget::Program, 3), Some(at(1.0, 2.0)));

        o.set(CanvasTarget::Program, 3, at(2.0, 2.0), t0 + OVERRIDE_TTL);
        assert_eq!(o.generation(), gen + 1, "a move asks for a draw");
    }

    #[test]
    fn an_abandoned_override_expires_without_anyone_clearing_it() {
        let t0 = Instant::now();
        let mut o = TransformOverrides::new();
        o.set(CanvasTarget::Program, 9, at(30.0, 40.0), t0);
        let gen = o.generation();

        assert!(!o.prune(t0 + OVERRIDE_TTL / 2), "still being dragged");
        assert_eq!(o.get(CanvasTarget::Program, 9), Some(at(30.0, 40.0)));

        assert!(o.prune(t0 + OVERRIDE_TTL), "one second with nobody driving");
        assert_eq!(o.get(CanvasTarget::Program, 9), None);
        assert!(o.is_empty());
        assert_eq!(o.generation(), gen + 1, "the drop asks for a draw");
    }

    #[test]
    fn a_long_drag_does_not_accumulate_entries() {
        let t0 = Instant::now();
        let mut o = TransformOverrides::new();
        // One gesture per second for an hour, never cleared: each new drag starts after the last
        // one expired, so the map holds one entry at a time (the `set` prunes on the way in).
        for i in 0..3600u64 {
            let now = t0 + Duration::from_millis(i * 1500);
            o.set(CanvasTarget::Program, 100 + i, at(i as f32, 0.0), now);
            assert_eq!(o.len(), 1, "drag {i}");
        }
    }

    #[test]
    fn clearing_a_map_with_nothing_in_it_is_not_a_draw() {
        let mut o = TransformOverrides::new();
        let gen = o.generation();
        o.clear();
        assert_eq!(o.generation(), gen);
    }
}
