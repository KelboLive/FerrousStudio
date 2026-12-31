//! Scene groups: flat containers (`docs/archive/DESIGN-SCENE-GROUPS.md`).
//!
//! A group is an ordinary [`SceneItem`] whose source is [`SourceConfig::Group`]; its members are the
//! items of the **same scene** whose `parent` is the group's id. `Scene::items` stays the flat list,
//! so `locate`, the mixer, filters, audio, the vertical canvas and the FFI keep working unchanged.
//!
//! # What a group does (v1)
//!
//! * **Draw order.** A group draws nothing. Its members are drawn as a block at the group's
//!   position in the list, in the order they appear in the list; groups inside groups expand in
//!   place. A hidden group draws none of its members.
//! * **Placement.** Member placements are relative to the group: a member at `(x, y)` with scale
//!   `s` in a group at `(gx, gy)` with scale `g` is drawn at `(gx + g·x, gy + g·y)` with scale
//!   `g·s` ([`GroupMap`]). Nested groups compose the same way.
//! * **Visibility** multiplies down the chain, and a member keeps its own flag, so showing a group
//!   again restores exactly what each member had.
//! * **Audio.** A group's `audio_volume` multiplies into its members' faders and its `audio_muted`
//!   mutes them ([`GroupState`]); the group has no channel of its own.
//!
//! # Why a group transform is only position + uniform scale
//!
//! The layer pipeline draws a layer from an axis-aligned scale, a rotation about the layer's own
//! centre and a top-left position. Composing a parent with a child stays **exactly** in that shape
//! only when the parent's scale is uniform and the parent adds no rotation: a uniform scale and a
//! translation commute with the child's rotation about its centre. A non-uniform parent scale with a
//! rotated child, a parent rotation, crop or blend would need a full 2x3 matrix per layer (a new
//! uniform and a shader change), or a pre-rendered texture per group (a new pass and a full-canvas
//! composition every frame, which `GPU-BUDGET.md` forbids). So a group carries **no** rotation, crop,
//! non-uniform scale, blend, opacity below 1, filters or show/hide animation, and
//! [`SceneCollection::validate_groups`] refuses them with the path of the field, instead of
//! drawing something different from what was asked.
//!
//! # Schema
//!
//! A document is **version 1** until a group exists and **version 2** after
//! ([`SceneCollection::required_schema_version`]); the `schema_version` key is omitted at 1, so a
//! collection without groups is saved byte-for-byte as before. A build that predates groups cannot
//! read a version 2 file: serde fails on the unknown `"kind":"group"` and the **whole** collection
//! is refused (never a partial load). The way back is to ungroup (delete the groups) in a build that
//! has them, which writes version 1 again, or to restore the `.json.bak` the save kept.
//!
//! # Cycles
//!
//! `parent` is a single link into a flat list, and [`SceneCollection::set_parent`] refuses a group
//! that would become its own descendant, so a cycle cannot be made through the API. A hand-edited
//! cycle is repaired at load ([`SceneCollection::repair_groups`]) and, if one still reaches the
//! renderer, [`Scene::walk`] stops at [`MAX_GROUP_DEPTH`] and treats the items on it as top level.

use std::collections::HashMap;

use crate::scene::{BlendMode, Scene, SceneCollection, SceneItem, SourceConfig, Transform};

/// The newest document schema this build reads and writes.
pub const SCHEMA_VERSION: u32 = 2;

/// The deepest group-in-group chain: a deeper tree is a validation error, not silent truncation.
pub const MAX_GROUP_DEPTH: usize = 16;

pub(crate) fn schema_v1() -> u32 {
    1
}

pub(crate) fn is_v1(v: &u32) -> bool {
    *v <= 1
}

/// Refuses a document written by a newer schema, with a message naming both versions.
pub(crate) fn check_schema_version(text: &str) -> anyhow::Result<()> {
    #[derive(serde::Deserialize)]
    struct Peek {
        #[serde(default)]
        schema_version: Option<serde_json::Value>,
    }
    let peek: Peek = serde_json::from_str(text)?;
    if let Some(v) = peek.schema_version {
        match v.as_u64() {
            Some(n) if (1..=SCHEMA_VERSION as u64).contains(&n) => {}
            Some(n) => anyhow::bail!(
                "this collection is schema version {n}; this build reads up to version \
                 {SCHEMA_VERSION}. It was written by a newer Ferrous Studio and was left untouched"
            ),
            None => anyhow::bail!("schema_version must be a whole number, got {v}"),
        }
    }
    Ok(())
}

/// A group's effect on one coordinate system: `p -> (x, y) + scale * p`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupMap {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

impl GroupMap {
    /// The identity group map: origin at (0, 0), scale 1.0.
    pub const IDENTITY: GroupMap = GroupMap {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
    };

    /// The map a group item defines: its position and uniform scale.
    pub fn of(group: &SceneItem) -> Self {
        let t = &group.transform;
        Self {
            x: t.x,
            y: t.y,
            scale: t.scale_x,
        }
    }

    /// `self` applied after `inner` (a member group's map under this group's).
    pub fn compose(self, inner: GroupMap) -> GroupMap {
        GroupMap {
            x: self.x + self.scale * inner.x,
            y: self.y + self.scale * inner.y,
            scale: self.scale * inner.scale,
        }
    }

    /// A member's placement in the group's parent space. Only position and scale change: the
    /// member's crop, rotation (about its own centre), opacity and blend are exactly as authored.
    pub fn apply(&self, t: &Transform) -> Transform {
        Transform {
            x: self.x + self.scale * t.x,
            y: self.y + self.scale * t.y,
            scale_x: t.scale_x * self.scale,
            scale_y: t.scale_y * self.scale,
            ..*t
        }
    }

    /// The placement a member needs inside this group to appear at `t` in the parent space.
    pub fn unapply(&self, t: &Transform) -> Transform {
        if !self.scale.is_finite() || self.scale == 0.0 {
            // Load validation rejects such groups; an in-memory zero scale has no inverse.
            return *t;
        }
        Transform {
            x: (t.x - self.x) / self.scale,
            y: (t.y - self.y) / self.scale,
            scale_x: t.scale_x / self.scale,
            scale_y: t.scale_y / self.scale,
            ..*t
        }
    }
}

/// What a member's ancestors do to it: placement, visibility and audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupState {
    pub map: GroupMap,
    /// Every ancestor is visible.
    pub visible: bool,
    /// Product of the ancestors' faders.
    pub volume: f32,
    /// Any ancestor is muted.
    pub muted: bool,
    /// The item has a valid parent.
    pub grouped: bool,
}

impl GroupState {
    /// A top-level item: nothing above it.
    pub const NONE: GroupState = GroupState {
        map: GroupMap::IDENTITY,
        visible: true,
        volume: 1.0,
        muted: false,
        grouped: false,
    };

    /// The state of the members of `group`, given the state of the group itself.
    fn below(self, group: &SceneItem) -> GroupState {
        GroupState {
            map: self.map.compose(GroupMap::of(group)),
            visible: self.visible && group.visible,
            volume: self.volume * group.audio_volume,
            muted: self.muted || group.audio_muted,
            grouped: true,
        }
    }
}

fn is_group(item: &SceneItem) -> bool {
    matches!(item.source, SourceConfig::Group)
}

impl Scene {
    /// Whether the scene has any group (the only case where `parent` means anything).
    pub fn has_groups(&self) -> bool {
        self.items.iter().any(is_group)
    }

    /// For every item, in list order, the state of its ancestors ([`GroupState::NONE`] for a
    /// top-level item). An item whose `parent` is missing, is not a group, or sits on a cycle or a
    /// chain deeper than [`MAX_GROUP_DEPTH`] is treated as top level at that point, so the answer is
    /// always defined. Iterative: a 5 000-item scene cannot overflow the stack.
    pub fn group_states(&self) -> Vec<GroupState> {
        let n = self.items.len();
        let index: HashMap<u64, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.id, i))
            .collect();
        let valid_parent = |i: usize| {
            self.items[i]
                .parent
                .and_then(|p| index.get(&p).copied())
                .filter(|&p| p != i && is_group(&self.items[p]))
        };
        let mut memo: Vec<Option<GroupState>> = vec![None; n];
        let mut path: Vec<usize> = Vec::new();
        for start in 0..n {
            if memo[start].is_some() {
                continue;
            }
            // Walk up to a resolved ancestor or the top, noting the path (item, parent, ...).
            path.clear();
            let mut at = start;
            let mut known: Option<usize> = None;
            loop {
                path.push(at);
                match valid_parent(at) {
                    Some(p) if path.len() < MAX_GROUP_DEPTH && !path.contains(&p) => {
                        if memo[p].is_some() {
                            known = Some(p);
                            break;
                        }
                        at = p;
                    }
                    _ => break,
                }
            }
            // Resolve from the top of the path down: `above` is the state the item gets.
            let mut above = match known {
                Some(p) => memo[p].unwrap_or(GroupState::NONE).below(&self.items[p]),
                None => GroupState::NONE,
            };
            for &i in path.iter().rev() {
                memo[i] = Some(above);
                above = above.below(&self.items[i]);
            }
        }
        memo.into_iter()
            .map(|s| s.unwrap_or(GroupState::NONE))
            .collect()
    }

    /// [`Self::group_states`] for the item at `at` alone.
    pub fn group_state(&self, at: usize) -> GroupState {
        match self.items.get(at).and_then(|i| i.parent) {
            None => GroupState::NONE,
            Some(_) => self.group_states()[at],
        }
    }

    /// The items to draw, in draw order, with what their groups do to them: groups expand in place
    /// into their members (list order) and are never yielded themselves, and the members of a
    /// hidden group, or of a group inside a hidden group, are not yielded at all. A member's **own**
    /// `visible` flag is left for the caller (a hidden member still plays its hide animation).
    ///
    /// A scene without groups (almost every scene) iterates `items` as is: no allocation, the same
    /// order, [`GroupState::NONE`] for every item.
    pub fn walk(&self) -> SceneWalk<'_> {
        if !self.has_groups() {
            return SceneWalk::Flat(self.items.iter());
        }
        let states = self.group_states();
        let index: HashMap<u64, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.id, i))
            .collect();
        // Members by group index, in list order. Only items the state pass accepted are members.
        let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut roots: Vec<usize> = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            match (states[i].grouped, item.parent.and_then(|p| index.get(&p))) {
                (true, Some(&g)) => members.entry(g).or_default().push(i),
                _ => roots.push(i),
            }
        }
        let mut out: Vec<(&SceneItem, GroupState)> = Vec::with_capacity(self.items.len());
        // (group index, next member position); the explicit stack is the depth guard's partner.
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for &r in &roots {
            let item = &self.items[r];
            if !is_group(item) {
                out.push((item, states[r]));
                continue;
            }
            if !states[r].below(item).visible {
                continue;
            }
            stack.push((r, 0));
            while let Some(&(g, pos)) = stack.last() {
                let Some(&m) = members.get(&g).and_then(|v| v.get(pos)) else {
                    stack.pop();
                    continue;
                };
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let member = &self.items[m];
                if is_group(member) {
                    if states[m].below(member).visible && stack.len() < MAX_GROUP_DEPTH {
                        stack.push((m, 0));
                    }
                } else {
                    out.push((member, states[m]));
                }
            }
        }
        SceneWalk::Ordered(out.into_iter())
    }

    /// [`Scene::vertical_layout`] for an item that may be in a group. A member follows its group
    /// on the vertical canvas: its main-canvas placement composed through its groups, then
    /// auto-fitted like any item without a vertical placement. A member with its own vertical
    /// placement keeps it (a group itself has none: it has no picture to place).
    pub fn vertical_layout_in(
        &self,
        item: &SceneItem,
        state: &GroupState,
        canvas: (u32, u32),
        main: (u32, u32),
    ) -> (Transform, bool) {
        // A member placed by hand on the vertical canvas stays where it was put: that canvas is its
        // own layout, and grouping for the main one must not undo it.
        if !state.grouped || self.vertical.iter().any(|p| p.item_id == item.id) {
            return self.vertical_layout(item, canvas, main);
        }
        let t = state.map.apply(&item.transform);
        (crate::scene::auto_vertical(&t, canvas, main), item.visible)
    }
}

/// The items of a scene in draw order; see [`Scene::walk`].
pub enum SceneWalk<'a> {
    Flat(std::slice::Iter<'a, SceneItem>),
    Ordered(std::vec::IntoIter<(&'a SceneItem, GroupState)>),
}

impl<'a> Iterator for SceneWalk<'a> {
    type Item = (&'a SceneItem, GroupState);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            SceneWalk::Flat(it) => it.next().map(|i| (i, GroupState::NONE)),
            SceneWalk::Ordered(it) => it.next(),
        }
    }
}

/// Why a group may not carry a field (the v1 restrictions), or `Ok` when it is allowed.
fn group_restrictions(item: &SceneItem) -> Result<(), String> {
    let t = &item.transform;
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0);
    let reason = |field: &str, why: String| Err(format!("{field}: {why}"));
    if !t.x.is_finite() || !t.y.is_finite() {
        return reason("transform.x/y", "position must be finite".into());
    }
    if !t.scale_x.is_finite() || !t.scale_y.is_finite() || t.scale_x <= 0.0 || t.scale_y <= 0.0 {
        return reason(
            "transform.scale_x/scale_y",
            "a group's scale must be a positive, finite number".into(),
        );
    }
    if !near(t.scale_x, t.scale_y) {
        return reason(
            "transform.scale_x/scale_y",
            format!(
                "{} and {} differ; a group may only scale uniformly (a non-uniform scale cannot be composed with a rotated member by the layer pipeline)",
                t.scale_x, t.scale_y
            ),
        );
    }
    if t.crop != [0; 4] {
        return reason(
            "transform.crop",
            "a group has no picture to crop; crop its members".into(),
        );
    }
    if t.rotation != 0.0 {
        return reason(
            "transform.rotation",
            "a group cannot rotate in this version (position and uniform scale only)".into(),
        );
    }
    if t.flip_x || t.flip_y {
        return reason(
            "transform.flip_x/flip_y",
            "a group has no picture to flip; flip its members".into(),
        );
    }
    if !near(t.opacity, 1.0) {
        return reason(
            "transform.opacity",
            "a group has no picture to fade; set opacity on its members".into(),
        );
    }
    if t.blend != BlendMode::Normal {
        return reason(
            "transform.blend",
            "a group has no picture to blend; set the blend on its members".into(),
        );
    }
    if !item.video_filters.is_empty() {
        return reason(
            "video_filters",
            "a group has no picture to filter; filter its members".into(),
        );
    }
    if !item.audio_filters.is_empty() {
        return reason(
            "audio_filters",
            "a group has no audio channel; filter its members".into(),
        );
    }
    if item.audio_tracks != 1 || item.audio_monitor != 0 || item.audio_sync_ms != 0 {
        return reason(
            "audio_tracks/audio_monitor/audio_sync_ms",
            "a group has no audio channel; only audio_volume and audio_muted apply, to its members"
                .into(),
        );
    }
    if item.audio_balance != 0.0 {
        return reason(
            "audio_balance",
            "a group has no audio channel; only audio_volume and audio_muted apply, to its members"
                .into(),
        );
    }
    if !item.audio_volume.is_finite() || !(0.0..=2.0).contains(&item.audio_volume) {
        return reason("audio_volume", "must be between 0.0 and 2.0".into());
    }
    if item.show_transition.is_some() || item.hide_transition.is_some() {
        return reason(
            "show_transition/hide_transition",
            "a group's members snap with it; animate the members".into(),
        );
    }
    if item.pending_layout.is_some() {
        return reason(
            "pending_layout",
            "a group has no source size to resolve".into(),
        );
    }
    Ok(())
}

impl SceneCollection {
    /// 2 while any scene has a [`SourceConfig::Group`], otherwise 1.
    pub fn required_schema_version(&self) -> u32 {
        if self.scenes.iter().any(Scene::has_groups) {
            2
        } else {
            1
        }
    }

    /// Sets `schema_version` to [`Self::required_schema_version`]. Every writer calls this (the
    /// FFI after each mutation, `load`), so the field is never stale.
    pub fn sync_schema_version(&mut self) {
        self.schema_version = self.required_schema_version();
    }

    /// Fixes group links a document cannot honour, returning one note per fix: a `parent` that is
    /// missing, is itself, is not a group item of the same scene, or sits on a cycle or deeper than
    /// [`MAX_GROUP_DEPTH`] becomes top level (the item is kept); a vertical placement of a group is
    /// dropped (a group has no picture to place). Never removes an
    /// item, never invents one.
    pub fn repair_groups(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        for (si, scene) in self.scenes.iter_mut().enumerate() {
            let ids: HashMap<u64, bool> = scene.items.iter().map(|i| (i.id, is_group(i))).collect();
            for item in &mut scene.items {
                if let Some(p) = item.parent {
                    let ok = p != item.id && ids.get(&p).copied().unwrap_or(false);
                    if !ok {
                        notes.push(format!(
                            "scenes[{si}] item {} \"{}\": parent {p} is not a group of this scene; \
                             it is now top level",
                            item.id, item.name
                        ));
                        item.parent = None;
                    }
                }
            }
            // Cycles and over-deep chains: cut the item where the walk goes wrong.
            loop {
                let by_id: HashMap<u64, Option<u64>> =
                    scene.items.iter().map(|i| (i.id, i.parent)).collect();
                let bad = scene.items.iter().find(|i| {
                    let mut at = i.parent;
                    let mut steps = 0;
                    while let Some(p) = at {
                        steps += 1;
                        if steps > MAX_GROUP_DEPTH || p == i.id {
                            return true;
                        }
                        at = by_id.get(&p).copied().flatten();
                    }
                    false
                });
                let Some(bad) = bad.map(|i| i.id) else { break };
                if let Some(item) = scene.items.iter_mut().find(|i| i.id == bad) {
                    notes.push(format!(
                        "scenes[{si}] item {} \"{}\": its group chain loops or is deeper than \
                         {MAX_GROUP_DEPTH}; it is now top level",
                        item.id, item.name
                    ));
                    item.parent = None;
                }
            }
            let grouped: Vec<u64> = scene
                .items
                .iter()
                .filter(|i| is_group(i))
                .map(|i| i.id)
                .collect();
            let before = scene.vertical.len();
            scene.vertical.retain(|p| !grouped.contains(&p.item_id));
            if scene.vertical.len() != before {
                notes.push(format!(
                    "scenes[{si}]: dropped {} vertical placement(s) of groups",
                    before - scene.vertical.len()
                ));
            }
        }
        notes
    }

    /// Checks the whole collection against the group rules, returning the first violation with its
    /// path (`scenes[i] "name", item id "name": field: reason`). `Ok` when there are no groups.
    ///
    /// Structure: every `parent` is a group item of the same scene, no chain loops or is deeper than
    /// [`MAX_GROUP_DEPTH`]. Restrictions: a group is position + uniform scale only (see the module
    /// documentation). Vertical placements may not name a group, and a clone may not
    /// point at a group.
    pub fn validate_groups(&self) -> Result<(), String> {
        let any = self
            .scenes
            .iter()
            .any(|s| s.items.iter().any(|i| i.parent.is_some() || is_group(i)));
        if !any {
            return Ok(());
        }
        let group_ids: Vec<u64> = self
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().filter(|i| is_group(i)).map(|i| i.id))
            .collect();
        for (si, scene) in self.scenes.iter().enumerate() {
            let at = |item: &SceneItem| {
                format!(
                    "scenes[{si}] \"{}\", item {} \"{}\"",
                    scene.name, item.id, item.name
                )
            };
            let by_id: HashMap<u64, &SceneItem> = scene.items.iter().map(|i| (i.id, i)).collect();
            for item in &scene.items {
                if let Some(p) = item.parent {
                    match by_id.get(&p) {
                        None => {
                            return Err(format!(
                                "{}: parent: item {p} is not in this scene (a group's members must \
                                 be in the group's scene)",
                                at(item)
                            ));
                        }
                        Some(g) if !is_group(g) => {
                            return Err(format!(
                                "{}: parent: item {p} (\"{}\") is not a group",
                                at(item),
                                g.name
                            ));
                        }
                        Some(_) if p == item.id => {
                            return Err(format!(
                                "{}: parent: an item cannot be its own parent",
                                at(item)
                            ));
                        }
                        Some(_) => {}
                    }
                    // Walk up: a loop or too many levels.
                    let (mut cur, mut steps) = (item.parent, 0usize);
                    while let Some(c) = cur {
                        steps += 1;
                        if c == item.id {
                            return Err(format!(
                                "{}: parent: the group chain loops back to the item (a group \
                                 cannot be inside itself)",
                                at(item)
                            ));
                        }
                        if steps > MAX_GROUP_DEPTH {
                            return Err(format!(
                                "{}: parent: groups are nested more than {MAX_GROUP_DEPTH} deep",
                                at(item)
                            ));
                        }
                        cur = by_id.get(&c).and_then(|g| g.parent);
                    }
                }
                if is_group(item) {
                    group_restrictions(item).map_err(|e| format!("{}: {e}", at(item)))?;
                }
                if let SourceConfig::Clone { source } = &item.source {
                    if group_ids.contains(source) {
                        return Err(format!(
                            "{}: source: a clone cannot show a group (a group has no picture); \
                             clone one of its members",
                            at(item)
                        ));
                    }
                }
            }
            for p in &scene.vertical {
                if let Some(item) = by_id.get(&p.item_id) {
                    if is_group(item) {
                        return Err(format!(
                            "{}: vertical placement: a group has no picture to place; place its \
                             members",
                            at(item)
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether putting `child` inside `group` (items of scene `scene`) would make a group its own
    /// descendant: `group` is `child` or sits under it.
    pub fn would_cycle_group(&self, scene: usize, group: u64, child: u64) -> bool {
        let Some(scene) = self.scenes.get(scene) else {
            return false;
        };
        let by_id: HashMap<u64, Option<u64>> =
            scene.items.iter().map(|i| (i.id, i.parent)).collect();
        let (mut cur, mut steps) = (Some(group), 0usize);
        while let Some(c) = cur {
            if c == child {
                return true;
            }
            steps += 1;
            if steps > scene.items.len() {
                return true; // an existing loop: refuse to extend it
            }
            cur = by_id.get(&c).copied().flatten();
        }
        false
    }

    /// The ids of everything under `id` in its scene (members, their members, ...), list order
    /// within a level. Empty for a non-group.
    pub fn descendants(&self, id: u64) -> Vec<u64> {
        let Some((si, _)) = self.locate(id) else {
            return Vec::new();
        };
        let items = &self.scenes[si].items;
        let mut out = Vec::new();
        let mut frontier = vec![id];
        while let Some(g) = frontier.pop() {
            for item in items.iter().filter(|i| i.parent == Some(g)) {
                if !out.contains(&item.id) && out.len() <= items.len() {
                    out.push(item.id);
                    frontier.push(item.id);
                }
            }
        }
        out
    }

    /// Moves item `id` into group `parent` (`None` = top level).
    ///
    /// With `keep_visual` the item's own placement is rewritten so it **appears where it did**
    /// (dragging a member out of a moved or scaled group must not make it jump); without it the
    /// placement is kept as is and now means "relative to the new group". Refuses (nothing
    /// changes): an unknown item, a parent that is not a group of the same scene, an item inside
    /// itself or its own descendant, and a chain that would pass [`MAX_GROUP_DEPTH`].
    pub fn set_parent(
        &mut self,
        id: u64,
        parent: Option<u64>,
        keep_visual: bool,
    ) -> Result<(), String> {
        let (si, ii) = self
            .locate(id)
            .ok_or_else(|| format!("source id {id} was not found"))?;
        let scene = &self.scenes[si];
        if let Some(g) = parent {
            if g == id {
                return Err(format!("item {id} cannot be its own parent"));
            }
            let Some(gi) = scene.items.iter().position(|i| i.id == g) else {
                return Err(format!(
                    "group {g} is not an item of scene \"{}\"; a group's members must be in its scene",
                    scene.name
                ));
            };
            if !is_group(&scene.items[gi]) {
                return Err(format!(
                    "item {g} (\"{}\") is not a group",
                    scene.items[gi].name
                ));
            }
            if self.would_cycle_group(si, g, id) {
                return Err(format!(
                    "moving item {id} into group {g} would put a group inside itself"
                ));
            }
            let depth_above = self.depth_of(si, g) + 1; // ancestors the item would have
            let below = self.height_of(si, id);
            if depth_above + below > MAX_GROUP_DEPTH {
                return Err(format!(
                    "groups may be nested at most {MAX_GROUP_DEPTH} deep; this move would make {}",
                    depth_above + below
                ));
            }
        }
        let scene = &self.scenes[si];
        let states = scene.group_states();
        let old_state = states[ii];
        let new_state = match parent {
            Some(g) => {
                let gi = scene.items.iter().position(|i| i.id == g).unwrap_or(0);
                states[gi].below(&scene.items[gi])
            }
            None => GroupState::NONE,
        };
        let scene = &mut self.scenes[si];
        if keep_visual {
            let absolute = old_state.map.apply(&scene.items[ii].transform);
            scene.items[ii].transform = new_state.map.unapply(&absolute);
        }
        scene.items[ii].parent = parent;
        self.sync_schema_version();
        Ok(())
    }

    /// `ids` without the ones that already come along inside another of them, in list order.
    pub fn outermost(&self, scene: usize, ids: &[u64]) -> Vec<u64> {
        let Some(scene) = self.scenes.get(scene) else {
            return Vec::new();
        };
        let parent: HashMap<u64, Option<u64>> =
            scene.items.iter().map(|i| (i.id, i.parent)).collect();
        let inside = |id: u64| {
            let mut at = parent.get(&id).copied().flatten();
            for _ in 0..MAX_GROUP_DEPTH {
                match at {
                    Some(p) if ids.contains(&p) => return true,
                    Some(p) => at = parent.get(&p).copied().flatten(),
                    None => break,
                }
            }
            false
        };
        scene
            .items
            .iter()
            .map(|i| i.id)
            .filter(|id| ids.contains(id) && !inside(*id))
            .collect()
    }

    /// The members of `parent` (`None`: the top level) in draw order, the back one first.
    pub fn siblings(&self, scene: usize, parent: Option<u64>) -> Vec<u64> {
        self.scenes.get(scene).map_or(Vec::new(), |s| {
            s.items
                .iter()
                .filter(|i| i.parent == parent)
                .map(|i| i.id)
                .collect()
        })
    }

    /// Puts `ids` together into `parent`, directly in front of its member `behind` (`None`: at the
    /// very back), keeping their order and where they appear on the canvas. All or nothing.
    pub fn place_items(
        &mut self,
        scene: usize,
        ids: &[u64],
        parent: Option<u64>,
        behind: Option<u64>,
    ) -> Result<(), String> {
        let ids = self.outermost(scene, ids);
        if ids.is_empty() {
            return Ok(());
        }
        // The nearest member behind the gap that is not itself moving.
        let order = self.siblings(scene, parent);
        let behind = behind.and_then(|b| {
            let at = order.iter().position(|i| *i == b)?;
            order[..=at]
                .iter()
                .rev()
                .find(|i| !ids.contains(i))
                .copied()
        });
        let mut trial = self.clone();
        for id in &ids {
            let same = trial.scenes[scene]
                .items
                .iter()
                .any(|i| i.id == *id && i.parent == parent);
            if !same {
                trial.set_parent(*id, parent, true)?;
            }
        }
        let items = &mut trial.scenes[scene].items;
        let mut moved = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(at) = items.iter().position(|i| i.id == *id) {
                moved.push(items.remove(at));
            }
        }
        let at = match behind {
            Some(b) => items.iter().position(|i| i.id == b).map_or(0, |i| i + 1),
            None => items
                .iter()
                .position(|i| i.parent == parent)
                .unwrap_or(items.len()),
        };
        items.splice(at..at, moved);
        *self = trial;
        Ok(())
    }

    /// Makes a group of `ids` where the front one was. Nothing moves on either canvas. Returns the
    /// group's id.
    pub fn group_items(&mut self, scene: usize, ids: &[u64]) -> Result<u64, String> {
        let ids = self.outermost(scene, ids);
        let Some(front) = ids.last().copied() else {
            return Err("nothing is selected".into());
        };
        let parent_of = |id: u64| {
            self.scenes[scene]
                .items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| i.parent)
        };
        // Sources from different groups meet at the top level.
        let parent = parent_of(front).filter(|p| ids.iter().all(|i| parent_of(*i) == Some(*p)));
        let mut trial = self.clone();
        let taken = |n: &str| self.scenes[scene].items.iter().any(|i| i.name == n);
        let name = std::iter::once("Group".to_string())
            .chain((2..).map(|k| format!("Group {k}")))
            .find(|n| !taken(n))
            .unwrap_or_default();
        let group = trial.add_item_to(scene, name, SourceConfig::Group);
        // Where the front source stands, seen from the group's own level.
        let order = trial.siblings(scene, parent);
        let mut top = front;
        while let Some(p) = parent_of(top).filter(|_| !order.contains(&top)) {
            top = p;
        }
        trial.place_items(scene, &[group], parent, Some(top))?;
        trial.place_items(scene, &ids, Some(group), None)?;
        trial.sync_schema_version();
        *self = trial;
        Ok(group)
    }

    /// Takes a group apart: its members stay where they are, in its place in the list. Returns
    /// them.
    pub fn ungroup(&mut self, group: u64) -> Result<Vec<u64>, String> {
        let (scene, at) = self
            .locate(group)
            .ok_or_else(|| format!("source id {group} was not found"))?;
        let item = &self.scenes[scene].items[at];
        if !is_group(item) {
            return Err(format!("\"{}\" is not a group", item.name));
        }
        let (parent, visible) = (item.parent, item.visible);
        let members = self.siblings(scene, Some(group));
        let mut trial = self.clone();
        trial.place_items(scene, &members, parent, Some(group))?;
        for i in &mut trial.scenes[scene].items {
            // A hidden group must not flash its members onto the stream.
            if members.contains(&i.id) {
                i.visible &= visible;
            }
        }
        trial.remove_item(group);
        *self = trial;
        Ok(members)
    }

    /// Removes `id`; a group takes its members (and theirs) with it, as in OBS. Returns every id
    /// removed (the item first), or `None` for an unknown id. Their vertical placements go too.
    pub fn remove_item(&mut self, id: u64) -> Option<Vec<u64>> {
        let (si, _) = self.locate(id)?;
        let mut gone = vec![id];
        gone.extend(self.descendants(id));
        let scene = &mut self.scenes[si];
        scene.items.retain(|i| !gone.contains(&i.id));
        scene.vertical.retain(|p| !gone.contains(&p.item_id));
        self.sync_schema_version();
        Some(gone)
    }

    /// For every grouped item whose groups change its audio, `(volume, muted)` of the groups above
    /// it, keyed by item id. Empty (and allocation-free) when no scene has a group.
    pub fn group_audio(&self) -> HashMap<u64, (f32, bool)> {
        let mut out = HashMap::new();
        for scene in self.scenes.iter().filter(|s| s.has_groups()) {
            for (item, state) in scene.items.iter().zip(scene.group_states()) {
                if state.grouped && (state.volume != 1.0 || state.muted) {
                    out.insert(item.id, (state.volume, state.muted));
                }
            }
        }
        out
    }

    /// Ancestors of `id` in scene `si`.
    fn depth_of(&self, si: usize, id: u64) -> usize {
        let items = &self.scenes[si].items;
        let (mut cur, mut n) = (items.iter().find(|i| i.id == id).and_then(|i| i.parent), 0);
        while let Some(c) = cur {
            n += 1;
            if n > items.len() {
                break;
            }
            cur = items.iter().find(|i| i.id == c).and_then(|i| i.parent);
        }
        n
    }

    /// Levels of members below `id` (0 for an item with no members).
    fn height_of(&self, si: usize, id: u64) -> usize {
        let items = &self.scenes[si].items;
        let mut level = vec![id];
        let mut h = 0;
        while !level.is_empty() && h <= items.len() {
            let next: Vec<u64> = items
                .iter()
                .filter(|i| i.parent.is_some_and(|p| level.contains(&p)))
                .map(|i| i.id)
                .collect();
            if next.is_empty() {
                break;
            }
            h += 1;
            level = next;
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{ScaleFilter, SceneCollection};

    fn color() -> SourceConfig {
        SourceConfig::Color {
            bgra: [10, 20, 30, 255],
            width: 8,
            height: 8,
        }
    }

    /// A one-scene collection with a group at (100, 50) scaled 2, holding two members.
    fn grouped() -> (SceneCollection, u64, u64, u64) {
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let group = c.add_item_to(0, "G", SourceConfig::Group);
        let a = c.add_item_to(0, "A", color());
        let b = c.add_item_to(0, "B", color());
        let s = &mut c.scenes[0];
        s.items[0].transform.x = 100.0;
        s.items[0].transform.y = 50.0;
        s.items[0].transform.scale_x = 2.0;
        s.items[0].transform.scale_y = 2.0;
        s.items[1].transform.x = 10.0;
        s.items[1].transform.y = 20.0;
        s.items[1].transform.scale_x = 0.5;
        s.items[1].transform.scale_y = 0.5;
        s.items[1].parent = Some(group);
        s.items[2].transform.x = 4.0;
        s.items[2].parent = Some(group);
        c.sync_schema_version();
        (c, group, a, b)
    }

    fn ids(scene: &Scene) -> Vec<u64> {
        scene.walk().map(|(i, _)| i.id).collect()
    }

    #[test]
    fn a_member_is_placed_relative_to_its_group_and_nested_groups_compose() {
        let (mut c, group, a, _) = grouped();
        let scene = &c.scenes[0];
        let (item, state) = scene.walk().find(|(i, _)| i.id == a).unwrap();
        let t = state.map.apply(&item.transform);
        // (100 + 2*10, 50 + 2*20), scale 2 * 0.5.
        assert_eq!((t.x, t.y, t.scale_x, t.scale_y), (120.0, 90.0, 1.0, 1.0));
        // A group inside the group: the inner map composes under the outer one.
        let inner = c.add_item_to(0, "inner", SourceConfig::Group);
        c.set_parent(inner, Some(group), false).unwrap();
        let s = &mut c.scenes[0];
        let k = s.items.iter().position(|i| i.id == inner).unwrap();
        s.items[k].transform.x = 5.0;
        s.items[k].transform.scale_x = 4.0;
        s.items[k].transform.scale_y = 4.0;
        let leaf = c.add_item_to(0, "leaf", color());
        c.set_parent(leaf, Some(inner), false).unwrap();
        let scene = &c.scenes[0];
        let (item, state) = scene.walk().find(|(i, _)| i.id == leaf).unwrap();
        let t = state.map.apply(&item.transform);
        // inner under outer: x = 100 + 2*5 = 110, scale 8; leaf at 0: x = 110, scale 8.
        assert_eq!((t.x, t.scale_x), (110.0, 8.0));
    }

    #[test]
    fn only_position_and_scale_change_when_a_member_is_composed() {
        let map = GroupMap {
            x: 7.0,
            y: 9.0,
            scale: 2.0,
        };
        let t = Transform {
            crop: [1, 2, 3, 4],
            opacity: 0.25,
            rotation: 30.0,
            scale_filter: ScaleFilter::Point,
            blend: BlendMode::Screen,
            ..Transform::default()
        };
        let m = map.apply(&t);
        assert_eq!(
            (m.crop, m.opacity, m.rotation, m.scale_filter, m.blend),
            (t.crop, t.opacity, t.rotation, t.scale_filter, t.blend)
        );
        // And unapply is its inverse for the exactly representable case.
        assert_eq!(map.unapply(&m), t);
    }

    #[test]
    fn a_group_draws_its_members_as_a_block_at_its_own_position() {
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let below = c.add_item_to(0, "below", color());
        let group = c.add_item_to(0, "G", SourceConfig::Group);
        let m1 = c.add_item_to(0, "m1", color());
        let above = c.add_item_to(0, "above", color());
        let m2 = c.add_item_to(0, "m2", color());
        c.set_parent(m1, Some(group), true).unwrap();
        c.set_parent(m2, Some(group), true).unwrap();
        // m2 is last in the list but belongs to the group, so it draws with the group's block,
        // before `above`; the group row itself is never drawn.
        assert_eq!(ids(&c.scenes[0]), vec![below, m1, m2, above]);
    }

    #[test]
    fn hiding_a_group_hides_members_without_touching_their_flags() {
        let (mut c, group, a, b) = grouped();
        c.scenes[0].items[2].visible = false; // B hidden on its own
        assert_eq!(ids(&c.scenes[0]), vec![a, b]);
        c.scenes[0].items[0].visible = false;
        assert!(ids(&c.scenes[0]).is_empty());
        c.scenes[0].items[0].visible = true;
        // Exactly the previous per-member state is back.
        let back: Vec<_> = c.scenes[0].walk().map(|(i, _)| (i.id, i.visible)).collect();
        assert_eq!(back, vec![(a, true), (b, false)]);
        let _ = group;
    }

    #[test]
    fn visibility_and_audio_multiply_down_the_chain() {
        let (mut c, group, a, _) = grouped();
        let inner = c.add_item_to(0, "inner", SourceConfig::Group);
        c.set_parent(inner, Some(group), false).unwrap();
        let leaf = c.add_item_to(0, "leaf", color());
        c.set_parent(leaf, Some(inner), false).unwrap();
        let k =
            |c: &SceneCollection, id| c.scenes[0].items.iter().position(|i| i.id == id).unwrap();
        let (gi, ii) = (k(&c, group), k(&c, inner));
        c.scenes[0].items[gi].audio_volume = 0.5;
        c.scenes[0].items[ii].audio_volume = 0.5;
        let li = k(&c, leaf);
        let s = c.scenes[0].group_states();
        assert_eq!(s[li].volume, 0.25);
        assert!(!s[li].muted && s[li].visible);
        c.scenes[0].items[gi].audio_muted = true;
        let s = c.scenes[0].group_states();
        assert!(s[li].muted && s[k(&c, a)].muted);
        // A top-level item is untouched.
        let top = c.add_item_to(0, "top", color());
        assert_eq!(c.scenes[0].group_states()[k(&c, top)], GroupState::NONE);
    }

    #[test]
    fn a_group_cannot_contain_itself_by_any_sequence_of_moves() {
        // The list is flat and `parent` is one link, so the only way to a cycle is `set_parent`
        // closing a loop. Try every pair, then a long pseudo-random sequence of moves, and check
        // after every step that the collection still validates and every walk terminates.
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let gs: Vec<u64> = (0..6)
            .map(|k| c.add_item_to(0, format!("g{k}"), SourceConfig::Group))
            .collect();
        let leaf = c.add_item_to(0, "leaf", color());
        assert!(c.set_parent(gs[0], Some(gs[0]), false).is_err());
        c.set_parent(gs[1], Some(gs[0]), false).unwrap();
        assert!(
            c.set_parent(gs[0], Some(gs[1]), false).is_err(),
            "A in B in A"
        );
        c.set_parent(gs[2], Some(gs[1]), false).unwrap();
        assert!(
            c.set_parent(gs[0], Some(gs[2]), false).is_err(),
            "A in C in B in A"
        );
        let mut seed = 0x1234_5678u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        let all: Vec<u64> = gs.iter().copied().chain([leaf]).collect();
        for _ in 0..4000 {
            let child = all[next() % all.len()];
            let parent = match next() % 4 {
                0 => None,
                _ => Some(gs[next() % gs.len()]),
            };
            let _ = c.set_parent(child, parent, next() % 2 == 0);
            c.validate_groups()
                .expect("every accepted move leaves a valid tree");
            let s = &c.scenes[0];
            assert!(s.walk().count() <= s.items.len());
            let states = s.group_states();
            assert_eq!(states.len(), s.items.len());
        }
    }

    #[test]
    fn a_hand_edited_cycle_is_repaired_at_load_and_never_loops_the_walk() {
        let (mut c, group, a, b) = grouped();
        // group in A, A in group: a loop through a non-group is also wrong.
        c.scenes[0].items[0].parent = Some(c.scenes[0].items[0].id);
        c.scenes[0].items[1].parent = Some(999);
        let inner = c.add_item_to(0, "x", SourceConfig::Group);
        let inner2 = c.add_item_to(0, "y", SourceConfig::Group);
        let k =
            |c: &SceneCollection, id| c.scenes[0].items.iter().position(|i| i.id == id).unwrap();
        let (ki, k2) = (k(&c, inner), k(&c, inner2));
        c.scenes[0].items[ki].parent = Some(inner2);
        c.scenes[0].items[k2].parent = Some(inner);
        // The renderer's walk survives the broken document as is ...
        assert!(c.scenes[0].walk().count() <= c.scenes[0].items.len());
        // ... and a load repairs it into a valid one, keeping every item.
        let n = c.scenes[0].items.len();
        let notes = c.repair_groups();
        assert!(notes.len() >= 3, "{notes:?}");
        assert_eq!(c.scenes[0].items.len(), n);
        assert!(c.validate_groups().is_ok());
        let _ = (group, a, b);
    }

    #[test]
    fn set_parent_keeps_the_picture_where_it_was() {
        let (mut c, group, a, _) = grouped();
        let absolute = |c: &SceneCollection, id| {
            let (i, st) = c.scenes[0].walk().find(|(i, _)| i.id == id).unwrap();
            st.map.apply(&i.transform)
        };
        let before = absolute(&c, a);
        c.set_parent(a, None, true).unwrap();
        assert_eq!(
            absolute(&c, a),
            before,
            "dragging a member out must not move it"
        );
        c.set_parent(a, Some(group), true).unwrap();
        assert_eq!(absolute(&c, a), before, "and back in");
        // Without keep_visual the placement is reinterpreted, which is the documented difference.
        c.set_parent(a, None, false).unwrap();
        assert_ne!(absolute(&c, a), before);
    }

    #[test]
    fn set_parent_refuses_what_it_cannot_honour() {
        let (mut c, group, a, _) = grouped();
        assert!(c
            .set_parent(a, Some(a), false)
            .unwrap_err()
            .contains("own parent"));
        assert!(c
            .set_parent(group, Some(a), false)
            .unwrap_err()
            .contains("not a group"));
        assert!(c
            .set_parent(a, Some(4242), false)
            .unwrap_err()
            .contains("not an item of scene"));
        assert!(c
            .set_parent(4242, None, false)
            .unwrap_err()
            .contains("not found"));
        // Another scene's group is not a parent.
        c.add_scene("Two");
        let other = c.add_item_to(1, "G2", SourceConfig::Group);
        assert!(c.set_parent(a, Some(other), false).is_err());
        // Depth: a member may have at most MAX_GROUP_DEPTH ancestors.
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let mut prev: Option<u64> = None;
        for k in 0..MAX_GROUP_DEPTH {
            let g = c.add_item_to(0, format!("g{k}"), SourceConfig::Group);
            c.set_parent(g, prev, false).unwrap();
            prev = Some(g);
        }
        let leaf = c.add_item_to(0, "leaf", color());
        c.set_parent(leaf, prev, false).unwrap(); // 16 ancestors: the limit
        let one_more = c.add_item_to(0, "one more", SourceConfig::Group);
        c.set_parent(one_more, prev, false).unwrap();
        let too_deep = c.add_item_to(0, "too deep", color());
        assert!(c
            .set_parent(too_deep, Some(one_more), false)
            .unwrap_err()
            .contains("at most"));
        // Moving a whole subtree counts its height too.
        let lone = c.add_item_to(0, "lone", SourceConfig::Group);
        let lone_leaf = c.add_item_to(0, "lone leaf", color());
        c.set_parent(lone_leaf, Some(lone), false).unwrap();
        assert!(c.set_parent(lone, Some(one_more), false).is_err());
        assert!(c.validate_groups().is_ok());
    }

    #[test]
    fn removing_a_group_removes_its_members() {
        let (mut c, group, a, b) = grouped();
        let top = c.add_item_to(0, "top", color());
        let gone = c.remove_item(group).unwrap();
        assert_eq!(gone, vec![group, a, b]);
        assert_eq!(
            c.scenes[0].items.iter().map(|i| i.id).collect::<Vec<_>>(),
            vec![top]
        );
        assert_eq!(c.schema_version, 1, "no group left: back to version 1");
    }

    fn err_of(mutate: impl FnOnce(&mut SceneItem)) -> String {
        let (mut c, ..) = grouped();
        mutate(&mut c.scenes[0].items[0]);
        c.validate_groups().unwrap_err()
    }

    #[test]
    fn the_v1_restrictions_are_refused_with_the_path_of_the_field() {
        assert!(grouped().0.validate_groups().is_ok());
        let e = err_of(|g| g.transform.scale_x = 3.0);
        assert!(
            e.starts_with("scenes[0] \"Scene\", item 2 \"G\": transform.scale_x/scale_y:"),
            "{e}"
        );
        assert!(e.contains("uniformly"), "{e}");
        assert!(err_of(|g| g.transform.crop = [1, 0, 0, 0]).contains("transform.crop"));
        assert!(err_of(|g| g.transform.rotation = 5.0).contains("transform.rotation"));
        assert!(err_of(|g| g.transform.opacity = 0.5).contains("transform.opacity"));
        assert!(err_of(|g| g.transform.blend = BlendMode::Screen).contains("transform.blend"));
        assert!(err_of(|g| g.transform.scale_x = 0.0).contains("positive"));
        assert!(err_of(|g| g.audio_tracks = 3).contains("audio_tracks"));
        assert!(err_of(|g| g.audio_balance = 0.5).contains("audio_balance"));
        assert!(err_of(|g| g.audio_volume = 3.0).contains("audio_volume"));
        assert!(err_of(|g| g.video_filters = vec![crate::filters::Filter {
            enabled: true,
            filter: crate::filters::VideoFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100
            },
        }])
        .contains("video_filters"));
        // Volume and mute are allowed: they apply to the members.
        let (mut c, ..) = grouped();
        c.scenes[0].items[0].audio_volume = 0.3;
        c.scenes[0].items[0].audio_muted = true;
        assert!(c.validate_groups().is_ok());
    }

    #[test]
    fn structure_errors_name_the_item_and_a_clone_or_vertical_placement_of_a_group_is_refused() {
        let (mut c, group, a, _) = grouped();
        c.scenes[0].items[1].parent = Some(a);
        assert!(c.validate_groups().unwrap_err().contains("is not a group"));
        c.scenes[0].items[1].parent = Some(group);
        let clone = c.add_item_to(0, "clone", SourceConfig::Clone { source: group });
        assert!(c
            .validate_groups()
            .unwrap_err()
            .contains("clone cannot show a group"));
        c.scenes[0].items.retain(|i| i.id != clone);
        c.scenes[0].vertical.push(crate::scene::VerticalPlacement {
            item_id: group,
            visible: true,
            transform: Transform::default(),
        });
        assert!(c
            .validate_groups()
            .unwrap_err()
            .contains("vertical placement"));
        assert!(!c.repair_groups().is_empty());
        assert!(c.validate_groups().is_ok());
        assert!(
            c.duplicate_item(0, group).is_none(),
            "a group is not duplicated as a clone"
        );
    }

    /// (id, where it appears) for every item that is not a group, in draw order.
    fn seen(c: &SceneCollection) -> Vec<(u64, Transform)> {
        c.scenes[0]
            .walk()
            .map(|(i, g)| (i.id, g.map.apply(&i.transform)))
            .collect()
    }

    fn row(n: usize) -> (SceneCollection, Vec<u64>) {
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let ids = (0..n)
            .map(|k| {
                let id = c.add_item_to(0, format!("s{k}"), color());
                c.scenes[0].items[k].transform.x = 10.0 * k as f32;
                id
            })
            .collect();
        (c, ids)
    }

    #[test]
    fn grouping_and_ungrouping_change_nothing_on_screen() {
        let (mut c, ids) = row(4);
        c.scenes[0]
            .vertical_placement_mut(ids[2], (1080, 1920), (1920, 1080))
            .unwrap()
            .transform
            .x = 77.0;
        let before = seen(&c);
        // Next to each other, so the order stays too.
        let g = c.group_items(0, &[ids[2], ids[1]]).unwrap();
        assert!(c.validate_groups().is_ok());
        assert_eq!(seen(&c), before);
        assert_eq!(c.siblings(0, None), vec![ids[0], g, ids[3]]);
        assert_eq!(c.siblings(0, Some(g)), vec![ids[1], ids[2]]);
        // Moved and scaled as one, then taken apart where it now is.
        let item = c.scenes[0].items.iter_mut().find(|i| i.id == g).unwrap();
        (
            item.transform.x,
            item.transform.scale_x,
            item.transform.scale_y,
        ) = (100.0, 2.0, 2.0);
        let moved = seen(&c);
        assert_eq!(c.ungroup(g).unwrap(), vec![ids[1], ids[2]]);
        assert_eq!(seen(&c), moved);
        assert_eq!(c.siblings(0, None), ids);
        assert_eq!(c.scenes[0].vertical[0].transform.x, 77.0, "kept throughout");
        assert_eq!(c.schema_version, 1);
    }

    #[test]
    fn a_group_goes_where_its_front_source_was() {
        let (mut c, ids) = row(4);
        let g = c.group_items(0, &[ids[0], ids[2]]).unwrap();
        assert_eq!(c.siblings(0, None), vec![ids[1], g, ids[3]]);
        // A group with a loose source: a group in a group.
        let outer = c.group_items(0, &[g, ids[3], ids[0]]).unwrap();
        assert_eq!(c.siblings(0, None), vec![ids[1], outer]);
        assert_eq!(c.siblings(0, Some(outer)), vec![g, ids[3]]);
        assert_eq!(c.siblings(0, Some(g)), vec![ids[0], ids[2]]);
        // Members of one group make a group inside it.
        let inner = c.group_items(0, &[ids[0], ids[2]]).unwrap();
        assert_eq!(c.siblings(0, Some(g)), vec![inner]);
        assert!(c.validate_groups().is_ok());
    }

    #[test]
    fn sources_move_together_in_the_list_and_into_groups() {
        let (mut c, ids) = row(5);
        c.place_items(0, &[ids[3], ids[0]], None, Some(ids[1]))
            .unwrap();
        assert_eq!(
            c.siblings(0, None),
            vec![ids[1], ids[0], ids[3], ids[2], ids[4]]
        );
        c.place_items(0, &[ids[4]], None, None).unwrap();
        assert_eq!(c.siblings(0, None)[0], ids[4]);
        // Dropped right in front of itself: nothing happens.
        let before = c.clone();
        c.place_items(0, &[ids[0]], None, Some(ids[0])).unwrap();
        assert_eq!(c, before);
        let g = c.group_items(0, &[ids[1]]).unwrap();
        c.place_items(0, &[ids[2], ids[3]], Some(g), Some(ids[1]))
            .unwrap();
        assert_eq!(c.siblings(0, Some(g)), vec![ids[1], ids[3], ids[2]]);
        // A group cannot go inside itself, and a refusal leaves everything alone.
        let before = c.clone();
        assert!(c.place_items(0, &[ids[4], g], Some(g), None).is_err());
        assert_eq!(c, before);
    }

    #[test]
    fn taking_a_hidden_group_apart_keeps_its_members_hidden() {
        let (mut c, ids) = row(2);
        let g = c.group_items(0, &ids).unwrap();
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == g)
            .unwrap()
            .visible = false;
        c.ungroup(g).unwrap();
        assert!(c.scenes[0].items.iter().all(|i| !i.visible));
    }

    #[test]
    fn on_the_vertical_canvas_a_member_follows_its_group_and_a_top_level_item_is_unchanged() {
        let (mut c, _, a, _) = grouped();
        let top = c.add_item_to(0, "top", color());
        let scene = &c.scenes[0];
        let (canvas, main) = ((1080, 1920), (1920, 1080));
        let states = scene.group_states();
        let k = |id| scene.items.iter().position(|i| i.id == id).unwrap();
        // Top level: exactly vertical_layout.
        let t = &scene.items[k(top)];
        assert_eq!(
            scene.vertical_layout_in(t, &states[k(top)], canvas, main),
            scene.vertical_layout(t, canvas, main)
        );
        // Member: the composed main placement, auto-fitted.
        let m = &scene.items[k(a)];
        let (vt, visible) = scene.vertical_layout_in(m, &states[k(a)], canvas, main);
        let composed = states[k(a)].map.apply(&m.transform);
        assert_eq!(vt, crate::scene::auto_vertical(&composed, canvas, main));
        assert!(visible);
        // Its first edit there starts from that, and from then on the place is its own.
        let at = k(a);
        let p = c.scenes[0].vertical_placement_mut(a, canvas, main).unwrap();
        assert_eq!(p.transform, vt);
        p.transform.x = 5.0;
        let scene = &c.scenes[0];
        let got = scene.vertical_layout_in(&scene.items[at], &states[at], canvas, main);
        assert_eq!(got.0.x, 5.0);
        assert!(c.validate_groups().is_ok());
    }

    #[test]
    fn schema_version_is_1_without_groups_2_with_and_a_v1_file_saves_unchanged() {
        let plain = SceneCollection::default();
        assert_eq!(plain.required_schema_version(), 1);
        let text = plain.to_json_pretty().unwrap();
        assert!(
            !text.contains("schema_version"),
            "a v1 document is written as before"
        );
        assert_eq!(text, serde_json::to_string_pretty(&plain).unwrap());
        let (c, ..) = grouped();
        assert_eq!(c.required_schema_version(), 2);
        let text = c.to_json_pretty().unwrap();
        assert!(text.contains("\"schema_version\": 2"));
        assert!(text.contains("\"kind\": \"group\""));
    }

    #[test]
    fn a_v2_document_round_trips_through_save_and_load() {
        let dir = std::env::temp_dir().join("ferrous-groups-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut c, group, a, _) = grouped();
        let inner = c.add_item_to(0, "inner", SourceConfig::Group);
        c.set_parent(inner, Some(group), false).unwrap();
        let k = c.scenes[0]
            .items
            .iter()
            .position(|i| i.id == inner)
            .unwrap();
        c.scenes[0].items[k].collapsed = true;
        let leaf = c.add_item_to(0, "leaf", color());
        c.set_parent(leaf, Some(inner), false).unwrap();
        let nested = c.add_scene("Nested");
        c.add_item_to(
            0,
            "nest",
            SourceConfig::Scene {
                name: "Nested".into(),
            },
        );
        let clone = c.add_item_to(0, "clone", SourceConfig::Clone { source: a });
        let _ = (nested, clone);
        c.sync_schema_version();
        let path = dir.join("v2.json");
        c.save(&path).unwrap();
        let back = SceneCollection::load(&path).unwrap();
        assert_eq!(
            back, c,
            "ids, order, parents, collapse state and version all survive"
        );
        assert_eq!(back.schema_version, 2);
        // The .bak holds the previous save.
        c.scenes[0].items[0].name = "renamed".into();
        c.save(&path).unwrap();
        let bak = SceneCollection::load(&dir.join("v2.json.bak")).unwrap();
        assert_eq!(bak.scenes[0].items[0].name, "G");
    }

    #[test]
    fn a_v1_document_loads_as_version_1_and_is_saved_as_version_1() {
        let dir = std::env::temp_dir().join("ferrous-groups-v1");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = serde_json::to_string_pretty(&SceneCollection::default()).unwrap();
        assert!(!old.contains("schema_version") && !old.contains("parent"));
        let path = dir.join("v1.json");
        std::fs::write(&path, &old).unwrap();
        let c = SceneCollection::load(&path).unwrap();
        assert_eq!(c.schema_version, 1);
        c.save(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            old,
            "saved back byte for byte"
        );
        // Adding a group is what moves it to version 2.
        let mut c = c;
        c.add_item_to(0, "G", SourceConfig::Group);
        c.sync_schema_version();
        assert_eq!(c.schema_version, 2);
    }

    #[test]
    fn a_newer_schema_is_refused_by_name_and_a_bad_one_is_a_clear_error() {
        let mut v: serde_json::Value = serde_json::to_value(SceneCollection::default()).unwrap();
        v["schema_version"] = 99.into();
        // Make the rest unparseable by this build too: the version error must still win.
        v["scenes"][0]["items"][0]["source"] = serde_json::json!({"kind": "hologram"});
        let e = SceneCollection::from_json_str(&v.to_string())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("schema version 99") && e.contains("up to version 2"),
            "{e}"
        );
        v["schema_version"] = "two".into();
        assert!(SceneCollection::from_json_str(&v.to_string())
            .unwrap_err()
            .to_string()
            .contains("whole number"));
        v["schema_version"] = 0.into();
        assert!(SceneCollection::from_json_str(&v.to_string()).is_err());
    }

    #[test]
    fn a_document_with_a_broken_group_is_a_deterministic_error_not_a_partial_load() {
        let (c, ..) = grouped();
        let mut v: serde_json::Value = serde_json::to_value(&c).unwrap();
        v["scenes"][0]["items"][0]["transform"]["scale_x"] = 3.0.into();
        let e = SceneCollection::from_json_str(&v.to_string())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("scenes[0]") && e.contains("transform.scale_x/scale_y"),
            "{e}"
        );
        // A dangling parent is repaired (item kept), not fatal.
        let mut v: serde_json::Value = serde_json::to_value(&c).unwrap();
        v["scenes"][0]["items"][1]["parent"] = 777.into();
        let loaded = SceneCollection::from_json_str(&v.to_string()).unwrap();
        assert_eq!(loaded.scenes[0].items[1].parent, None);
        assert_eq!(loaded.scenes[0].items.len(), c.scenes[0].items.len());
    }

    #[test]
    fn duplicating_a_scene_remaps_parents_and_pasting_clears_them() {
        let (mut c, group, a, _) = grouped();
        let at = c.duplicate_scene(0).unwrap();
        let copy = &c.scenes[at];
        let new_group = copy
            .items
            .iter()
            .find(|i| matches!(i.source, SourceConfig::Group))
            .unwrap();
        assert_ne!(new_group.id, group);
        assert!(copy
            .items
            .iter()
            .filter(|i| i.parent.is_some())
            .all(|i| i.parent == Some(new_group.id)));
        assert!(c.validate_groups().is_ok());
        let item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == a)
            .unwrap()
            .clone();
        let pasted = c.paste_item(1.min(c.scenes.len() - 1), &item, false);
        let p = c
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .find(|i| i.id == pasted)
            .unwrap();
        assert_eq!(p.parent, None);
    }

    #[test]
    fn walking_a_very_large_flat_scene_allocates_nothing_and_a_large_group_is_iterative() {
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        for k in 0..5000 {
            c.add_item_to(0, format!("i{k}"), color());
        }
        assert!(matches!(c.scenes[0].walk(), SceneWalk::Flat(_)));
        let g = c.add_item_to(0, "G", SourceConfig::Group);
        for item in c.scenes[0].items.iter_mut().filter(|i| i.id != g) {
            item.parent = Some(g);
        }
        assert_eq!(c.scenes[0].walk().count(), 5000);
        assert!(c.validate_groups().is_ok());
    }
}
