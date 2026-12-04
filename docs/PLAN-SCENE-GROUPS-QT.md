# Scene groups: what landed, and the Qt tree that has not

**Status:** the model, the engine composition and the FFI are **implemented and verified**
(`feat/scene-groups`, `9573fd0`, based on the merged tree at `4003ade`). The Qt half is **not
written** — this file is its plan. Read with [DESIGN-SCENE-GROUPS.md](DESIGN-SCENE-GROUPS.md) (the
design of record, including §9's status log, which records where the code deliberately refused what
§3.2 allowed) and [DESIGN-SOURCE-EDITOR.md](DESIGN-SOURCE-EDITOR.md) (the generated form and pickers
this must extend).

## 1. What exists now

| Piece | Where | State |
|---|---|---|
| `SourceConfig::Group`, `SceneItem::parent`, `SceneItem::collapsed` | `crates/ferrous-core/src/scene.rs` | done |
| `Scene::walk()` / `group_states()` — flat expansion, nested compose, hidden groups, depth 16 | `crates/ferrous-core/src/groups.rs` | done |
| `set_parent`, `remove_item`, `descendants`, `repair_groups`, `validate_groups`, `group_audio` | `crates/ferrous-core/src/groups.rs` | done |
| `schema_version` (1 or 2, written only above 1) | `crates/ferrous-core/src/scene.rs` | done |
| Composition through every item walk (`compose_nested`, `shown_items_for`, `compose_vertical`, `sync_sources`, live audio) | `crates/ferrous-engine/src/lib.rs` | done |
| `ferrous_source_set_parent(handle, id, parent_id, keep_visual)`; `parent`/`collapsed` in add/update JSON | `crates/ferrous-ffi/src/scenes.rs` | done |
| Catalog entry `group`, no fields of its own, `engine_owned` + note | `crates/ferrous-ffi/src/capture.rs` | done |
| `group_invalid` scene-doctor finding | `crates/ferrous-scenecheck-ffi` | done |
| Qt tree, drag, group properties | `ui-qt/**` | **missing** |

Verified: core 69, the CPU compositor parity test 4/4, scenecheck 37, ffi 85 + 37 ABI, clippy
`-D warnings`, fmt, and the C/C++ header check. **Not measured:** no `render_bench` row or
group-heavy collection has been run, so the "no new pass" claim is structural (asserted by the
render test) and still needs counters before a release.

## 2. The v1 rules the UI must reflect, not fight

- A group's transform is **position and uniform scale only**. Rotation, opacity, crop, blend,
  filters and group audio beyond `audio_volume`/`audio_muted` are **refused** with a path-named
  error. The panel disables those controls and shows the reason as the tooltip; it does not hide
  them silently.
- Visibility, fader and mute **multiply down** the chain. A member keeps its own flag, so showing a
  group restores exactly what each member had.
- A group has **no picture**: it cannot be cloned, cropped, filtered, or given a transition.
- Membership is a single `parent` link into the same scene's flat list. The list order **is** the
  draw order.
- A group hide has no animation: members snap with it.
- Removing a group removes its members (OBS behaviour).
- An older build cannot read a v2 document at all (deterministic failure on `"kind":"group"`), and
  this build refuses a `schema_version` newer than 2 by name. The way back is ungrouping, or the
  `.json.bak` the Qt store keeps.

## 3. Qt work, in order

Files the source editor already owns — extend them, do not fork them: `enginebridge.{h,cpp}`,
`SourcesPanel.qml`, `SourceRow.qml`, `PropertiesPanel.qml`, `Main.qml`, `CMakeLists.txt`.

1. **Rows.** `EngineBridge` source rows gain `parent`, `depth`, `childCount`, `collapsed`,
   `effectiveVisible`. The model stays the flat list; a collapsed group's members are filtered **by
   the model**, not the view, so selection and keyboard navigation never land on a hidden row.
   `collapsed` persists through the existing update JSON (2 s debounce, like the rest of the store).
2. **Tree.** `SourceRow` indents by `depth`, draws a chevron for a group, and dims a member whose
   `effectiveVisible` is false because an ancestor is hidden. No new component: reuse the row.
3. **Drag.** A drop **on a group row** calls `set_parent(id, group, keep_visual=1)` — the item must
   not jump. A drop **between rows at depth 0** calls `set_parent(id, 0, 1)` and then the existing
   reorder. A drop **inside a group** is the existing reorder (the list order is the draw order).
   A refused drop (cycle, depth, not a group) shows `ferrous_engine_last_error` inline and leaves
   the row where it was.
4. **Group / Ungroup.** Group: add a group at the selection's bounding-box origin, then
   `set_parent(member, group, keep_visual=1)` per selected member — `keep_visual` is what makes the
   group's numbers mean something after the fact. Ungroup: `set_parent(member, 0, 1)` each, then
   remove the now-empty group.
5. **Properties.** The transform section for a group shows x, y and **one linked** scale field.
   Rotation, opacity, crop, blend, the Filters section and the audio channels are disabled with the
   validation reason as the tooltip; `audio_volume`/`audio_muted` stay editable. A refused edit
   shows the engine's message inline rather than snapping back silently.
6. **Empty and invalid states.** A group with no members is legal and says so ("empty group"); a
   `group_invalid` finding from the scene doctor is surfaced where other doctor findings are.

## 4. Verify cases (none run: no Qt code exists yet)

1. Create a group with two members from the Add Source menu and from Group-selected.
2. **Render parity:** the grouped scene and the same two items placed by hand produce the same
   frame (the CPU test proves byte-identity; the UI case checks the same document reaches the
   engine).
3. Hide the group → members disappear; show it → a member that was individually hidden stays
   hidden.
4. Move a member out with `keep_visual` and assert it does not move on screen (its `x/y` change,
   the picture does not).
5. Drag to reorder inside a group.
6. Set a non-uniform scale on the group → the error names `transform.scale_x/scale_y` and the value
   is unchanged.
7. Reload: the tree, the order and `collapsed` survive; the document is `schema_version: 2`, and a
   document with no groups is still v1.
8. Three-theme screenshots of the tree, the group panel and the refusal.

## 5. Open questions for the owner

- Should a group be selectable as a unit on the canvas while members stay individually selectable
  (OBS allows both)? The Qt canvas editor does not exist yet, so this can wait for it.
- Group rotation and opacity are v2 (see `DESIGN-SCENE-GROUPS.md` §9). Rotation needs a group pivot —
  either a stored box or one computed at compose time from the members' sizes — and opacity would
  mean per-member multiplication until a group can be composited as a unit, which differs from OBS
  where members overlap.
- Group filters remain out of scope: they need a pre-render, i.e. a GPU pass.
