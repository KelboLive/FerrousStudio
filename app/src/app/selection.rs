//! Which sources are selected, and what happens to several of them, or a group, as one.
//!
//! `selected` stays the main one: what the Properties dock shows and the keys start from. `multi`
//! holds the whole selection when there is more than one; it only counts while the main one is in
//! it, so code that simply picks another source never leaves a stale rest behind.

use super::sources::SourceAction;
use super::*;
use ferrous_core::SceneItem;
use ferrous_core::{GroupMap, GroupState};

/// A source as a canvas shows it: id, locked (itself or by a group), picture size, placement.
pub(super) type Placed = (u64, bool, (u32, u32), Transform);

/// What the grips on a canvas are around: one source, or a box around several.
#[derive(Clone)]
pub(super) struct Target {
    /// The selected sources and groups, without those that come along inside another.
    pub ids: Vec<u64>,
    /// Every picture that moves with them.
    pub leaves: Vec<Placed>,
    pub locked: bool,
    pub src: (u32, u32),
    pub t: Transform,
    /// Several sources or a group: moved and scaled as one, never stretched, turned or cropped.
    pub set: bool,
}

/// The keys held with this frame's click. They come with the click itself: when a frame is late,
/// Ctrl may already be up again by the time it is drawn.
pub(super) fn click_modifiers(i: &egui::InputState) -> egui::Modifiers {
    i.events
        .iter()
        .rev()
        .find_map(|e| match e {
            egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or(i.modifiers)
}

/// The box around some placed sources.
pub(super) fn around(leaves: &[Placed]) -> Option<Rect> {
    leaves
        .iter()
        .map(|(_, _, src, t)| {
            let (x0, y0, x1, y1) = t.bounds(src.0, src.1);
            Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1))
        })
        .reduce(Rect::union)
}

/// What takes a box from `from` to `to`, for everything inside it.
pub(super) fn map_between(from: &Transform, to: &Transform) -> GroupMap {
    let scale = to.scale_x / from.scale_x;
    GroupMap {
        x: to.x - from.x * scale,
        y: to.y - from.y * scale,
        scale,
    }
}

/// Whether `id` is held still: locked itself, or inside a group that is locked. A locked group holds
/// its members still, so a member picked straight from the list is locked too, exactly as the canvas
/// shows it (`placed_items` marks a member of a locked group as locked).
pub(super) fn locked_deep_in(items: &[SceneItem], id: u64) -> bool {
    let mut at = id;
    for _ in 0..ferrous_core::groups::MAX_GROUP_DEPTH.saturating_add(1) {
        let Some(item) = items.iter().find(|i| i.id == at) else {
            return false;
        };
        // Its own lock always counts; above it, only a locked group holds its members still.
        if item.locked && (at == id || matches!(item.source, SourceConfig::Group)) {
            return true;
        }
        match item.parent {
            Some(p) => at = p,
            None => break,
        }
    }
    false
}

impl FerrousApp {
    pub(super) fn is_group(&self, id: u64) -> bool {
        self.edit_scene()
            .items
            .iter()
            .any(|i| i.id == id && matches!(i.source, SourceConfig::Group))
    }

    fn parent_of(&self, id: u64) -> Option<u64> {
        self.edit_scene().items.iter().find(|i| i.id == id)?.parent
    }

    /// Whether `id` is locked on the canvas: by its own lock, or by a group locked above it. The
    /// canvas shows a member of a locked group as locked, so selecting it must not slip past that.
    fn locked_deep(&self, id: u64) -> bool {
        locked_deep_in(&self.edit_scene().items, id)
    }

    /// Everything selected, in list order.
    pub(super) fn selection(&self) -> Vec<u64> {
        let Some(main) = self.selected else {
            return Vec::new();
        };
        if !self.multi.contains(&main) {
            return vec![main];
        }
        self.edit_scene()
            .items
            .iter()
            .map(|i| i.id)
            .filter(|id| self.multi.contains(id))
            .collect()
    }

    pub(super) fn is_selected(&self, id: u64) -> bool {
        self.selected == Some(id)
            || (self.multi.contains(&id) && self.selected.is_some_and(|m| self.multi.contains(&m)))
    }

    pub(super) fn select_only(&mut self, id: Option<u64>) {
        self.multi.clear();
        self.selected = id;
        self.select_from = id;
    }

    /// Selects exactly `ids`; the last one is the main one.
    pub(super) fn select_all(&mut self, ids: Vec<u64>) {
        self.selected = ids.last().copied();
        self.multi = if ids.len() > 1 { ids } else { Vec::new() };
    }

    /// Ctrl+click: in or out of the selection.
    pub(super) fn toggle_selected(&mut self, id: u64) {
        let mut ids = self.selection();
        if ids.contains(&id) {
            ids.retain(|i| *i != id);
        } else {
            ids.push(id);
        }
        self.select_all(ids);
        self.select_from = Some(id);
    }

    /// Shift+click in the list: everything from the last plain click to `id`.
    pub(super) fn select_through(&mut self, rows: &[u64], id: u64) {
        let at = |id: u64| rows.iter().position(|r| *r == id);
        let from = self.select_from.or(self.selected).and_then(at);
        let (Some(a), Some(b)) = (from, at(id)) else {
            self.select_only(Some(id));
            return;
        };
        let mut ids = rows[a.min(b)..=a.max(b)].to_vec();
        ids.retain(|i| *i != id);
        ids.push(id);
        self.select_all(ids);
    }

    pub(super) fn group_state_of(&self, item: &SceneItem) -> GroupState {
        let scene = self.edit_scene();
        if item.parent.is_none() {
            return GroupState::NONE;
        }
        scene
            .items
            .iter()
            .position(|i| i.id == item.id)
            .map_or(GroupState::NONE, |at| scene.group_state(at))
    }

    /// The pictures a canvas shows, the front one first.
    pub(super) fn placed_items(&self, vert: bool) -> Vec<Placed> {
        let scene = self.edit_scene();
        let locked_groups: Vec<u64> = scene
            .items
            .iter()
            .filter(|i| i.locked && matches!(i.source, SourceConfig::Group))
            .flat_map(|g| self.scenes.descendants(g.id))
            .collect();
        let mut out: Vec<Placed> = scene
            .walk()
            .filter_map(|(i, _)| {
                let (size, _) = self.engine.source_info(i.id)?;
                if size.0 == 0 {
                    return None;
                }
                // A nested scene that holds only audio (OBS imports often have one) is canvas-sized
                // but shows nothing: clicks must reach the sources under it, not select it.
                if let SourceConfig::Scene { name } = &i.source {
                    if self.scene_shows_nothing(name, 0) {
                        return None;
                    }
                }
                let (t, visible) = self.layout_of(vert, i, size);
                visible.then_some((i.id, i.locked || locked_groups.contains(&i.id), size, t))
            })
            .collect();
        out.reverse();
        out
    }

    /// The non-group sources `id` stands for: itself, or everything inside it.
    fn sources_in(&self, id: u64) -> Vec<u64> {
        if !self.is_group(id) {
            return vec![id];
        }
        let inside = self.scenes.descendants(id);
        inside.into_iter().filter(|i| !self.is_group(*i)).collect()
    }

    /// What the canvas `vert` has selected, if any of it can be shown there.
    pub(super) fn target_on(&self, vert: bool) -> Option<Target> {
        let mut ids = self.scenes.outermost(self.edit_index(), &self.selection());
        if let ([id], false) = (&ids[..], ids.iter().any(|i| self.is_group(*i))) {
            let item = self.edit_scene().items.iter().find(|i| i.id == *id)?;
            let (src, _) = self.engine.source_info(*id)?;
            let (t, _) = self.layout_of(vert, item, src);
            if src.0 == 0 || src.1 == 0 {
                return None;
            }
            // Locked by itself or by a group above it, as the canvas shows it.
            let locked = self.locked_deep(*id);
            return Some(Target {
                leaves: vec![(*id, locked, src, t)],
                locked,
                src,
                t,
                set: false,
                ids,
            });
        }
        // Locked ones stay behind when the rest moves; all locked is a locked selection. A member of
        // a locked group counts as locked, so picking it from the list does not slip past the group.
        let locked = ids.iter().all(|i| self.locked_deep(*i));
        if !locked {
            ids.retain(|i| !self.locked_deep(*i));
        }
        let inside: Vec<u64> = ids.iter().flat_map(|i| self.sources_in(*i)).collect();
        let leaves: Vec<Placed> = self
            .placed_items(vert)
            .into_iter()
            .filter(|p| inside.contains(&p.0))
            .collect();
        let b = around(&leaves)?;
        // The box as if it were one picture, so the ordinary move and resize work on it.
        let src = (
            (b.width().round() as u32).max(1),
            (b.height().round() as u32).max(1),
        );
        let t = Transform {
            x: b.min.x,
            y: b.min.y,
            scale_x: b.width() / src.0 as f32,
            scale_y: b.height() / src.1 as f32,
            ..Default::default()
        };
        Some(Target {
            ids,
            leaves,
            locked,
            src,
            t,
            set: true,
        })
    }

    /// Moves and scales `ids` by `map` on one canvas, as one edit. On the main canvas a group moves
    /// itself and its members follow; on the vertical one each member has its own place.
    pub(super) fn map_items(&mut self, vert: bool, ids: &[u64], map: GroupMap) {
        for id in ids {
            let each = if vert {
                self.sources_in(*id)
            } else {
                vec![*id]
            };
            for id in each {
                self.set_layout(vert, id, (0, 0), |t| *t = map.apply(t));
            }
        }
    }

    /// The source or group a click on the picture of `leaf` means: the whole group, unless the
    /// selection is already inside it.
    pub(super) fn level_of(&self, leaf: u64) -> u64 {
        let mut entered = Vec::new();
        let mut at = self.selected.and_then(|id| self.parent_of(id));
        while let Some(p) = at.filter(|p| !entered.contains(p)) {
            entered.push(p);
            at = self.parent_of(p);
        }
        let mut cur = leaf;
        for _ in 0..ferrous_core::groups::MAX_GROUP_DEPTH {
            match self.parent_of(cur).filter(|p| !entered.contains(p)) {
                Some(p) => cur = p,
                None => break,
            }
        }
        cur
    }

    /// One level further in from `level` towards `leaf`: a double click opens a group.
    pub(super) fn level_inside(&self, leaf: u64, level: u64) -> u64 {
        let mut cur = leaf;
        for _ in 0..ferrous_core::groups::MAX_GROUP_DEPTH {
            match self.parent_of(cur) {
                Some(p) if p != level => cur = p,
                Some(_) => return cur,
                None => break,
            }
        }
        level
    }

    pub(super) fn group_selection(&mut self) {
        let scene = self.edit_index();
        match self.scenes.group_items(scene, &self.selection()) {
            Ok(id) => {
                self.select_only(Some(id));
                // Named straight away, as a new scene is.
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_default();
                self.rename = Some(Rename::Item(id, name));
            }
            Err(e) => self.toast(format!("Couldn't group these: {e}"), true),
        }
    }

    pub(super) fn ungroup(&mut self, id: u64) {
        match self.scenes.ungroup(id) {
            Ok(members) => {
                self.select_from = members.last().copied();
                self.select_all(members);
            }
            Err(e) => self.toast(e, true),
        }
    }

    /// Runs a menu choice on everything selected when `id` is part of a larger selection.
    pub(super) fn source_action(&mut self, id: u64, action: SourceAction, vert: bool) {
        use SourceAction as A;
        match action {
            A::Group => {
                if !self.is_selected(id) {
                    self.select_only(Some(id));
                }
                return self.group_selection();
            }
            A::Ungroup => return self.ungroup(id),
            A::EditTransform => {
                if !self.is_selected(id) {
                    self.select_only(Some(id));
                }
                self.transform_win = true;
                return;
            }
            _ => {}
        }
        let many = self.is_selected(id) && self.selection().len() > 1;
        // One source is meant whatever else is selected.
        let single = matches!(
            action,
            A::Properties
                | A::Filters
                | A::Rename
                | A::Copy
                | A::PasteReference
                | A::PasteDuplicate
                | A::CropView
                | A::Projector
                | A::Screenshot
                | A::ResizeOutput
                | A::AddSource(_)
        );
        if !many || single {
            if single && many {
                self.select_only(Some(id));
            }
            return self.source_action_one(id, action, vert);
        }
        let scene = self.edit_index();
        let ids = self.scenes.outermost(scene, &self.selection());
        let kept = (self.selected, self.multi.clone());
        match action {
            A::Remove => {
                let n = ids.len();
                for id in &ids {
                    self.forget_source(*id);
                    self.scenes.remove_item(*id);
                }
                self.select_only(None);
                self.toast_undo(format!("Removed {n} sources"));
                return;
            }
            // Together, not each its own way: after one press they all show, or none does.
            A::ToggleVisible => {
                let on = !self.shown_on(vert, id);
                for id in &ids {
                    self.show_on(vert, *id, on);
                }
            }
            A::ToggleLock => {
                let on = !self.item_mut(id).is_some_and(|i| i.locked);
                for id in &ids {
                    if let Some(i) = self.item_mut(*id) {
                        i.locked = on;
                    }
                }
            }
            A::MoveUp => self.step_items(&ids, 1),
            A::MoveDown => self.step_items(&ids, -1),
            A::MoveTop | A::MoveBottom => {
                // From the back forwards (or the other way), so they keep their own order.
                let order: Vec<u64> = if action == A::MoveTop {
                    ids
                } else {
                    ids.into_iter().rev().collect()
                };
                for id in order {
                    self.source_action_one(id, action, vert);
                }
            }
            A::CenterOnScreen | A::CenterHorizontally | A::CenterVertically => {
                self.place_as_one(action, vert)
            }
            _ => {
                for id in ids {
                    self.source_action_one(id, action, vert);
                }
            }
        }
        (self.selected, self.multi) = kept;
    }

    /// Fit or center a group, or several sources, by the box around them.
    pub(super) fn place_as_one(&mut self, action: SourceAction, vert: bool) {
        let Some(target) = self.target_on(vert) else {
            return;
        };
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or_else(|| self.canvas_size())
        } else {
            self.canvas_size()
        };
        let (w, h) = target.t.output_size(target.src.0, target.src.1);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let k = if action == SourceAction::FitToScreen {
            (cw / w).min(ch / h)
        } else {
            1.0
        };
        let mut to = target.t;
        (to.scale_x, to.scale_y) = (to.scale_x * k, to.scale_y * k);
        if action != SourceAction::CenterVertically {
            to.x = (cw - w * k) / 2.0;
        }
        if action != SourceAction::CenterHorizontally {
            to.y = (ch - h * k) / 2.0;
        }
        self.map_items(vert, &target.ids, map_between(&target.t, &to));
    }

    /// Whether a source shows on a canvas by its own eye; a group on the vertical canvas shows
    /// while any of its members does.
    pub(super) fn shown_on(&self, vert: bool, id: u64) -> bool {
        let Some(item) = self.edit_scene().items.iter().find(|i| i.id == id) else {
            return false;
        };
        if !vert {
            return item.visible;
        }
        if self.is_group(id) {
            return item.visible
                && self
                    .sources_in(id)
                    .into_iter()
                    .any(|i| self.shown_on(true, i));
        }
        self.layout_of(true, item, (0, 0)).1
    }

    pub(super) fn show_on(&mut self, vert: bool, id: u64, on: bool) {
        if !vert {
            if let Some(i) = self.item_mut(id) {
                i.visible = on;
            }
            return;
        }
        let Some((w, h)) = self.vertical_size() else {
            return;
        };
        let (mw, mh) = self.canvas_size();
        for id in self.sources_in(id) {
            if let Some(p) = self.edit_scene_mut().vertical_placement_mut(
                id,
                (w as u32, h as u32),
                (mw as u32, mh as u32),
            ) {
                p.visible = on;
            }
        }
    }

    /// Moves sources one place up (`1`) or down (`-1`) among their neighbours, as a block.
    pub(super) fn step_items(&mut self, ids: &[u64], dir: i32) {
        let scene = self.edit_index();
        let ids = self.scenes.outermost(scene, ids);
        let Some(first) = ids.first() else { return };
        let parent = self.parent_of(*first);
        // Neighbours only have an order within one group.
        if !ids.iter().all(|i| self.parent_of(*i) == parent) {
            return;
        }
        let order = self.scenes.siblings(scene, parent);
        let at = |id: &u64| order.iter().position(|o| o == id);
        let (Some(lo), Some(hi)) = (
            ids.iter().filter_map(at).min(),
            ids.iter().filter_map(at).max(),
        ) else {
            return;
        };
        let behind = if dir > 0 {
            match order.get(hi + 1) {
                Some(next) => Some(*next),
                None => return,
            }
        } else {
            match lo {
                0 => return,
                1 => None,
                n => Some(order[n - 2]),
            }
        };
        if let Err(e) = self.scenes.place_items(scene, &ids, parent, behind) {
            self.toast(e, true);
        }
    }

    /// Closes the windows that were showing a source that is going away.
    pub(super) fn forget_source(&mut self, id: u64) {
        let gone: Vec<u64> = std::iter::once(id)
            .chain(self.scenes.descendants(id))
            .collect();
        for slot in [&mut self.props_win, &mut self.filters_win] {
            if slot.is_some_and(|s| gone.contains(&s)) {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_takes_everything_inside_along() {
        let leaf = |x: f32, y: f32, s: f32| -> Placed {
            let t = Transform {
                x,
                y,
                scale_x: s,
                scale_y: s,
                ..Default::default()
            };
            (1, false, (100, 50), t)
        };
        let set = [leaf(10.0, 10.0, 1.0), leaf(200.0, 100.0, 2.0)];
        let b = around(&set).unwrap();
        assert_eq!(
            (b.min, b.max),
            (Pos2::new(10.0, 10.0), Pos2::new(400.0, 200.0))
        );
        let from = Transform {
            x: b.min.x,
            y: b.min.y,
            ..Default::default()
        };
        let to = Transform {
            x: 0.0,
            y: 5.0,
            scale_x: 0.5,
            scale_y: 0.5,
            ..Default::default()
        };
        let map = map_between(&from, &to);
        let moved: Vec<Placed> = set
            .iter()
            .map(|(i, l, s, t)| (*i, *l, *s, map.apply(t)))
            .collect();
        let after = around(&moved).unwrap();
        assert_eq!(after.min, Pos2::new(0.0, 5.0));
        assert_eq!(after.size(), b.size() * 0.5);
        assert_eq!(moved[1].3.scale_x, 1.0);
    }

    /// A member picked straight from the list is locked when its group is, exactly as the canvas
    /// shows it: selecting the member instead of the group does not bypass the group's lock.
    #[test]
    fn a_member_of_a_locked_group_is_locked() {
        let mut scenes = ferrous_core::SceneCollection::default();
        let group = scenes.add_item_to(0, "G", SourceConfig::Group);
        let member = scenes.add_item_to(0, "M", SourceConfig::Clone { source: 1 });
        scenes.set_parent(member, Some(group), false).unwrap();
        scenes.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == group)
            .unwrap()
            .locked = true;
        assert!(
            locked_deep_in(&scenes.scenes[0].items, member),
            "a member of a locked group is locked"
        );
        assert!(locked_deep_in(&scenes.scenes[0].items, group));
        scenes.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == group)
            .unwrap()
            .locked = false;
        assert!(
            !locked_deep_in(&scenes.scenes[0].items, member),
            "unlocking the group frees its member"
        );
    }
}
