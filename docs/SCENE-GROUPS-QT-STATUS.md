# Scene groups in the Qt shell: what was built

Status of the Qt half of `feat/scene-groups` (brief: `PLAN-SCENE-GROUPS-QT.md`, design of record:
`DESIGN-SCENE-GROUPS.md`, §9 for the refusals). Everything here is under `ui-qt/**` and `docs/**`.

**Verification level.** QML parses (`qmlformat`) and the panel logic was exercised offscreen against a
mock bridge on Qt 6.12. **The C++ (`enginebridge.{h,cpp}`) has not been compiled** (no Qt headers were
available), and none of verify cases 396-415 has been run against the real app.

## Row and model shape

`EngineBridge::sources` stays the flat list in engine (draw) order, so every positional consumer is
unchanged. Each row gains:

| key | meaning |
|---|---|
| `parent` | id of the group, `0` = top level |
| `isGroup` | `source.kind == "group"` |
| `collapsed` | UI state, persisted through `ferrous_source_update_json` `{"collapsed":bool}` |
| `depth` | 0 at top level, +1 per group above (capped like the engine at 16) |
| `childCount` | direct members |
| `effectiveVisible` | the item's own `visible` AND every ancestor's |
| `audioVolume`, `audioMuted` | the only audio fields a group has |

New `EngineBridge::sourceRows`: the same rows in **tree order** (a group, then its members, depth first)
with the members of a collapsed group **removed by the bridge**. It also carries `treeIndex`; every
row's `index` is still the engine list position (what `moveSource` takes). The Sources list, selection,
Up/Down/Home/End and the new Left/Right bind to `sourceRows`, so they cannot land on a hidden row.
A selection inside a group that gets collapsed moves to the collapsed group.

New invokables: `setSourceParent(id, parent, keepVisual)`, `setSourceCollapsed`, `addGroup`,
`groupSources(ids)` (one queued mutation that resumes on BUSY/AGAIN instead of adding twice),
`ungroupSource(id)`, `canvasSize()`, property `lastGroupId`.

## Drag semantics

The existing grip drag now resolves its target row in `sourceRows`:

* dropped on a **group row**: `set_parent(id, group, keep_visual=1)` (already a member: no-op);
* dropped on any **other row**: the item takes that row's parent (`set_parent(id, parent, 1)` when it
  differs, `0` at top level) and then the existing `moveSource` to that row's list position;
  inside a group this is the plain reorder.

A refused drop (cycle, depth, not a group) returns false, shows the engine's text inline in the
Sources panel (`actionError`) and leaves the row and the selection where they were. While dragging, a
group row shows a ring ("into") and a plain row shows an insertion line.
Group selected: Ctrl+click builds a multi-selection; context menu or Ctrl+G groups it (one new group at
the members' bounding-box origin, placed at the top-most member's list position, as OBS does; members
already inside one group are grouped inside it). Ungroup (Ctrl+Shift+G): members go to the group's own
parent with `keep_visual`, then the group is removed.

## Where the plan disagrees with the engine / the tree

1. **The catalog on `ui/modern-shell` has no row for `group`.** `feat/scene-groups` predates the
   `KindUi` table (section, `creatable`, `needs_pick`, help) in `crates/ferrous-ffi/src/capture.rs`,
   which is also why the two branches conflict in `capture.rs` and `tests/abi.rs`. Until the merged
   `Group` entry carries a `KindUi`, the Add Source menu will not offer it (the menu is catalog driven).
   Hunk for the merge (not applied here, `crates/**` is out of scope):

   ```rust
   Group { } => (
       vec![],
       true, true,
       KindUi { group: "scene", group_label: "Scene elements", synthetic: false,
                creatable: "immediate", needs_pick: &[],
                help: "A container for other sources. Position and uniform scale only." },
       "a container; its members have this item as their parent. Position and uniform scale only, and its volume and mute apply to its members"
   ),
   ```
2. **The generated editor treated "no fields" as an unknown kind** ("this build cannot edit ...").
   `SourceEditor` now reads `engine_owned` + `note` from the catalog and shows the note and where the
   controls are instead; Apply/Revert are hidden for such a kind.
3. **Rotation, crop and blend have no control in the Qt shell**, so there is nothing to disable for
   them. What exists and is disabled for a group, each with the engine's own validation text as the
   tooltip: Opacity (Transform tab) and the Filters button. A group has no mixer channel (the mixer
   lists live channels), so its audio is edited in its Transform tab: volume and mute only.
4. **Design §4.2 says the bridge emits a group row, then its children.** That is `sourceRows`; the
   flat `sources` list is kept because the draw order is the flat vector order (members need not be
   adjacent to their group there).
5. **"At the centre"** is `video.base_width/2, base_height/2` (a layer's x/y is its top-left).
6. `commit` of the Transform tab sends opacity 1 for a group, never the stale field.

## Verify cases 396-415

The merged tip already uses 382-395 (classic-layout migration) and ends the run in 395 with
`root.finishVerify("end")`; the brief's "the run ends at 381" was out of date. The block therefore
starts at **396**, and that single exit moved to **415**, so a failing `verifyAssert` fails the run
(exit code 1) instead of being lost behind `Qt.quit()`.

396 seeds a scene of four test patterns; 397 menu group + Group selected; 398-400 the tree in three
themes; 401 move in/out with keep_visual (x/y change, absolute position does not); 402 hide/show;
403 reorder, drop on a group, drop between top-level rows, refused drop; 404-407 non-uniform scale
refusal (`transform.scale_x/scale_y`, value unchanged) and the panel's inline refusal in three
themes; 408-410 the group panel in three themes; 411 collapse, Left/Right, selection moves; 412-413
`schema_version: 2`, `collapsed` and order after `set_collection`; 414 ungroup and removal rules; 415
back to a v1 document with no group fields, then `finishVerify`. Screenshots: `groups-01-tree-*`,
`groups-02-panel-*`, `groups-03-refusal-*`.

Also: the merged tip has **no case 349**. The component-migration hotkeys case (350) therefore audits
a Settings dialog that nothing opened. This patch restores the missing opener as case 349.

Not covered: a process restart (the 2 s debounce store), the pointer gesture itself (the cases call the
same `commitDrop` the gesture calls), and a byte comparison of a no-group save against a golden file.
