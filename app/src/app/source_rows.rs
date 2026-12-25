//! The Sources list as a tree: which rows it has, and where a dragged row lands.

use super::*;
use ferrous_core::Scene;

/// How far a group's members are set in.
pub(super) const INDENT: f32 = 18.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Row {
    pub id: u64,
    pub parent: Option<u64>,
    pub depth: usize,
    /// A group, and whether it is open.
    pub group: Option<bool>,
    /// Every group above it is visible.
    pub shown: bool,
}

/// The rows from the top of the list down: the front source first, a group's members under it.
pub(super) fn rows(scene: &Scene) -> Vec<Row> {
    let states = scene.group_states();
    let parent = |i: usize| scene.items[i].parent.filter(|_| states[i].grouped);
    let mut out = Vec::with_capacity(scene.items.len());
    // (item, depth), the next row on top.
    let mut stack: Vec<(usize, usize)> = (0..scene.items.len())
        .filter(|i| parent(*i).is_none())
        .map(|i| (i, 0))
        .collect();
    while let Some((i, depth)) = stack.pop() {
        let item = &scene.items[i];
        let group = matches!(item.source, SourceConfig::Group).then_some(!item.collapsed);
        out.push(Row {
            id: item.id,
            parent: parent(i),
            depth,
            group,
            shown: states[i].visible,
        });
        if group == Some(true) {
            let inside = (0..scene.items.len()).filter(|m| parent(*m) == Some(item.id));
            stack.extend(inside.map(|m| (m, depth + 1)));
        }
    }
    out
}

/// Rows being dragged. Sideways movement from where they were taken says how deep they go.
pub(super) struct RowDrag {
    /// Empty for the frame it starts on, until the selection has settled.
    pub ids: Vec<u64>,
    pub from_x: f32,
    pub depth: usize,
}

/// Where dragged rows would go if they were let go now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Drop {
    /// In front of `behind` (`None`: at the back) inside `parent`; the mark is under row `after`
    /// (`None`: above the first), `depth` steps in.
    Between {
        parent: Option<u64>,
        behind: Option<u64>,
        after: Option<usize>,
        depth: usize,
    },
    /// Into a group, in front of its members.
    Into { group: u64, row: usize },
}

/// `y` is in rows from the top of the list (2.5 is the middle of the third row), `x` in steps in.
pub(super) fn drop_at(rows: &[Row], y: f32, x: f32) -> Option<Drop> {
    if rows.is_empty() {
        return None;
    }
    let row = (y.max(0.0) as usize).min(rows.len() - 1);
    let within = y - row as f32;
    if rows[row].group.is_some() && (0.25..0.75).contains(&within) {
        return Some(Drop::Into {
            group: rows[row].id,
            row,
        });
    }
    let gap = if within < 0.5 { row } else { row + 1 };
    let below = rows.get(gap);
    let above = gap.checked_sub(1).map(|i| rows[i]);
    // Under the last member of a group the spot belongs to the group or to what comes after it:
    // how far in the pointer is says which.
    let mut depth = below.map_or(0, |r| r.depth);
    if let Some(mut inner) = above.filter(|a| a.depth > depth) {
        let want = (x.max(0.0).round() as usize).clamp(depth, inner.depth);
        if want > depth {
            while inner.depth > want {
                let up = rows.iter().find(|r| Some(r.id) == inner.parent)?;
                inner = *up;
            }
            depth = want;
            return Some(Drop::Between {
                parent: inner.parent,
                behind: None,
                after: Some(gap - 1),
                depth,
            });
        }
    }
    Some(Drop::Between {
        parent: below.and_then(|r| r.parent),
        behind: below.map(|r| r.id),
        after: gap.checked_sub(1),
        depth,
    })
}

impl FerrousApp {
    /// While rows are being dragged: shows where they would go, and puts them there on release.
    pub(super) fn drag_rows(&mut self, ui: &mut egui::Ui, rows: &[Row], list: Rect, height: f32) {
        let Some(drag) = &self.row_drag else {
            return;
        };
        let (ids, from_x, depth) = (drag.ids.clone(), drag.from_x, drag.depth);
        let (pointer, down, esc) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.any_down(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc {
            self.row_drag = None;
            return;
        }
        let Some(p) = pointer else { return };
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let clip = ui.clip_rect();
        // Near the ends of a long list it scrolls along.
        let push = if p.y < clip.top() + 18.0 {
            6.0
        } else if p.y > clip.bottom() - 18.0 {
            -6.0
        } else {
            0.0
        };
        if push != 0.0 && down {
            ui.scroll_with_delta(Vec2::new(0.0, push));
            ui.ctx().request_repaint();
        }
        let spot = clip
            .expand2(Vec2::new(24.0, 24.0))
            .contains(p)
            .then(|| {
                drop_at(
                    rows,
                    (p.y - list.top()) / height,
                    depth as f32 + (p.x - from_x) / INDENT,
                )
            })
            .flatten();
        let accent = theme::accent();
        match spot {
            Some(Drop::Into { row, .. }) => {
                let r = Rect::from_min_size(
                    Pos2::new(list.left(), list.top() + row as f32 * height),
                    Vec2::new(list.width(), height),
                );
                ui.painter().rect_stroke(
                    r.shrink(1.0),
                    theme::radius_control(),
                    Stroke::new(2.0, accent),
                    StrokeKind::Inside,
                );
            }
            Some(Drop::Between { after, depth, .. }) => {
                let y = list.top() + after.map_or(0.0, |a| (a + 1) as f32) * height;
                let x = list.left() + 20.0 + depth as f32 * INDENT;
                ui.painter().circle_filled(Pos2::new(x, y), 3.5, accent);
                ui.painter()
                    .hline(x..=list.right() - 4.0, y, Stroke::new(2.0, accent));
            }
            None => {}
        }
        // What is being dragged, beside the pointer.
        let name = match &ids[..] {
            [one] => self
                .edit_scene()
                .items
                .iter()
                .find(|i| i.id == *one)
                .map_or(String::new(), |i| i.name.clone()),
            many => format!("{} sources", many.len()),
        };
        let tip = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("source_row_drag"),
        ));
        let galley = tip.layout_no_wrap(name, theme::font_ui(theme::TYPE_BODY), theme::text());
        let at = Rect::from_min_size(
            p + Vec2::new(14.0, 8.0),
            galley.size() + Vec2::new(20.0, 12.0),
        );
        tip.rect_filled(at, 7.0, theme::surface());
        tip.rect_stroke(
            at,
            7.0,
            Stroke::new(1.0, theme::border()),
            StrokeKind::Inside,
        );
        tip.galley(at.min + Vec2::new(10.0, 6.0), galley, theme::text());

        if down {
            return;
        }
        self.row_drag = None;
        let scene = self.edit_index();
        let placed = match spot {
            Some(Drop::Into { group, .. }) => {
                let front = self.scenes.siblings(scene, Some(group)).last().copied();
                self.scenes.place_items(scene, &ids, Some(group), front)
            }
            Some(Drop::Between { parent, behind, .. }) => {
                self.scenes.place_items(scene, &ids, parent, behind)
            }
            None => Ok(()),
        };
        if placed.is_err() {
            self.toast("A group can't go inside itself.", true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// front, [G: a, b], back
    fn list() -> Vec<Row> {
        let row = |id, parent, depth, group| Row {
            id,
            parent,
            depth,
            group,
            shown: true,
        };
        vec![
            row(1, None, 0, None),
            row(9, None, 0, Some(true)),
            row(2, Some(9), 1, None),
            row(3, Some(9), 1, None),
            row(4, None, 0, None),
        ]
    }

    fn between(y: f32, x: f32) -> (Option<u64>, Option<u64>, usize) {
        match drop_at(&list(), y, x) {
            Some(Drop::Between {
                parent,
                behind,
                depth,
                ..
            }) => (parent, behind, depth),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_row_lands_in_front_of_the_one_below_the_mark() {
        assert_eq!(between(-1.0, 0.0), (None, Some(1), 0));
        assert_eq!(between(0.9, 0.0), (None, Some(9), 0));
        // Between the group's name and its first member, and between members: inside.
        assert_eq!(between(1.9, 0.0), (Some(9), Some(2), 1));
        assert_eq!(between(2.9, 0.0), (Some(9), Some(3), 1));
        // Under everything: at the back.
        assert_eq!(between(40.0, 0.0), (None, None, 0));
    }

    #[test]
    fn under_the_last_member_the_indent_decides() {
        assert_eq!(between(3.8, 0.0), (None, Some(4), 0));
        assert_eq!(between(3.8, 1.2), (Some(9), None, 1));
    }

    #[test]
    fn the_middle_of_a_group_is_into_it() {
        assert_eq!(
            drop_at(&list(), 1.5, 0.0),
            Some(Drop::Into { group: 9, row: 1 })
        );
        assert!(matches!(
            drop_at(&list(), 0.5, 0.0),
            Some(Drop::Between { .. })
        ));
        assert_eq!(drop_at(&[], 1.0, 0.0), None);
    }

    #[test]
    fn rows_follow_the_groups_and_a_closed_one_hides_its_members() {
        use ferrous_core::SceneCollection;
        let mut c = SceneCollection::default();
        c.scenes[0].items.clear();
        let color = || SourceConfig::Color {
            bgra: [0; 4],
            width: 4,
            height: 4,
        };
        let ids: Vec<u64> = ["back", "b", "a", "front"]
            .iter()
            .map(|n| c.add_item_to(0, *n, color()))
            .collect();
        let g = c.group_items(0, &ids[1..3]).unwrap();
        let order = |c: &SceneCollection| -> Vec<(u64, usize)> {
            rows(&c.scenes[0]).iter().map(|r| (r.id, r.depth)).collect()
        };
        assert_eq!(
            order(&c),
            vec![(ids[3], 0), (g, 0), (ids[2], 1), (ids[1], 1), (ids[0], 0)]
        );
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == g)
            .unwrap()
            .collapsed = true;
        assert_eq!(order(&c), vec![(ids[3], 0), (g, 0), (ids[0], 0)]);
    }
}
