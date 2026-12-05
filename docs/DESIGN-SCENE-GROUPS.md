# Design: scene groups, nested scenes and clones

**Status:** design note for the larger model; the five defects in §1.6 were fixed separately as the
"bug fixes first" change (§1.7), with no groups or new features. Written against `ui/modern-shell`
at `cb91799`.
**Scope:** the three ways OBS lets one picture appear inside another — a scene used as a source, a
group (a movable container of items), and a clone (the same live source shown again) — what the
engine and the shells do today, the model that closes the gap without a schema break, the compositor
options and their cost, the Qt/FFI shape, and the acceptance tests.
**Read with:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) §6/§7,
[`GPU-BUDGET.md`](GPU-BUDGET.md) (binding), [`PERFORMANCE-AUDIT.md`](PERFORMANCE-AUDIT.md),
[`PARITY-MATRIX.md`](PARITY-MATRIX.md) rows S-05/S-06/S-07, and the sibling design notes
[`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md), [`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md),
[`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md).

---

## 1. What exists today (verified in this tree)

### 1.1 The core type has nested scenes and clones — but no group

`SourceConfig` (`crates/ferrous-core/src/scene.rs:9-144`) has 17 variants. Two of them are the
subject:

- `Scene { name }` — "Another scene used as a source (nested scene)" (`:96-97`), referenced **by
  scene name**, not by id.
- `Clone { source }` — "shows another item's live picture without capturing it again. The clone has
  its own placement, crop and filters; `source` is the original item's id" (`:98-101`), referenced
  by item id.

There is **no** `Group` variant and no children/parent field anywhere in `SceneItem`
(`:577-625`) or `Scene` (`:791-803`). A scene is `{ name, items: Vec<SceneItem>, vertical,
transition }`; a group has no representation.

### 1.2 Nested scenes: the engine really resolves them (they are not a dead type)

This is the important correction to the obvious reading. `SourceConfig::Scene` is **implemented end
to end in the engine**:

- `compose_nested` walks a `Scene` item into another scene and returns a composed, transparent
  `VideoFrame`, then draws that frame with the item's transform
  (`crates/ferrous-engine/src/lib.rs:5566-5606`, the nested branch at `:5594-5605`). It recurses
  with a depth counter and a self-reference check (`:5595`, `MAX_NESTING = 4` at `:5566-5568`).
- The nested composite is always CPU-side: `compose_transparent`
  (`crates/ferrous-render/src/lib.rs:606-625`) sets a transparent background and "always on the CPU
  path" (`:606-608`), even when the top-level compositor is the GPU one.
- Nested scenes force the compositor to stay at base canvas size, bypassing P0-6's "compose no
  larger than the consumer needs" (`lib.rs:4111-4148`, `nested` check at `:4132-4148`).
- The vertical canvas has its own nested path (`compose_vertical`, `lib.rs:5786-5791`).
- Sources inside a nested scene keep running and their audio keeps mixing:
  `shown_items_for` walks into `Scene` items and includes their children (`lib.rs:812-817`), and
  `sync_sources` deliberately skips `Scene`/`Clone` because the engine composes them itself
  (`lib.rs:5994-5999`, `:6037-6042`). `ferrous-capture` refuses to build a source for them
  (`crates/ferrous-capture/src/lib.rs:236-239`).
- The FFI accepts them without new ABI: `ferrous_source_add_json` parses any `SceneItem` JSON
  (`crates/ferrous-ffi/src/scenes.rs:463-530`; `ItemPatch.source` at `:49`), and
  `ferrous_source_update_json` can retarget one (`:585-587`).
- The egui shell exposes them: `Kind::Scene` in Add Source (`app/src/add_source.rs:135`,
  creation at `app/src/app.rs:2096-2105`) and a scene picker in Properties
  (`app/src/app.rs:5157-5163`). There are engine tests for nesting and cycles
  (`lib.rs:6989-7035`, `:7190-7243`).

**Verdict: nested scenes work.** They are not an absent feature hiding behind a type; the gap is
the Qt UI, plus the five defects in §1.6.

### 1.3 Clones: the engine resolves them, and they behave like OBS "same source, second item"

`item_frame_with` resolves a `Clone` to its target's cached frame (`lib.rs:5734-5756`); a clone of a
clone, a self-clone, or a clone whose target is gone returns `None` (`:5740-5745`) — i.e. draws
nothing. `sync_sources` never creates a source for a clone (`:6037-6042`), and `shown_items_for`
keeps the *original* running when only the clone is visible (`:818-821`). `duplicate_item` creates
one with the same layout, its **own** empty filter chains, `audio_muted = true`, and a copy of the
vertical placement (`scene.rs:1113-1140`); `paste_item(.., reference = true)` does the same for a
paste (`:1144-1155`). `duplicate_scene` rewrites live captures to clones of the originals so nothing
is opened twice (`:1171-1207`).

### 1.4 Groups: absent in the model; OBS import fakes them with scenes

The OBS importer turns every OBS **group** into a separate `Scene` and then references it as a
nested scene: `group_names` are appended to the scene list (`crates/ferrous-core/src/import_obs.rs:448-456`),
and an item whose source kind is `group` becomes `SourceConfig::Scene { name }` (`:474-478`). The
import report says so ("An OBS group becomes a nested scene",
`crates/ferrous-obsimport-ffi/src/report.rs:186-188`).

That is a *reasonable* lossy mapping, but it has three consequences worth stating plainly:

1. The group appears in the **Scenes list as a switchable scene**, so a user can make a group live on
   its own. OBS groups cannot be switched to, and are not scenes.
2. The group is stored as a full canvas-sized transparent composition at base resolution
   (§1.2), i.e. every group in the program scene costs one full-canvas CPU compose plus an upload
   per frame. OBS groups cost nothing extra.
3. Group-level filters are dropped (§1.6, D1) because the nested path builds an empty filter plan.
   The group's own transform survives, because it is the nested item's transform — but a
   non-uniform group scale works today only because the *whole* subtree is flattened into a texture
   first, i.e. by accident of the mapping rather than by design.

### 1.5 The Qt shell offers none of the three

- **Add Source** is a four-entry menu: Color, Test Pattern, Display Capture, Application Audio
  (`ui-qt/SourcesPanel.qml:330-338`). `EngineBridge::itemJsonForKind` knows exactly those four and
  returns `{}` for anything else (`ui-qt/enginebridge.cpp:1833-1866`). The header says so too
  ("`addSource` builds the small item JSON for one of the four", `ui-qt/enginebridge.h:157-159`).
- **A nested scene imported from OBS shows up as a normal row** with kind `scene` and label
  "Scene" (`enginebridge.cpp:1804-1819`, row build at `:1935-1962`), but the row is flat: the dock
  shows only the active scene's items (`:1932-1934`), never the nested scene's contents, and
  Properties edits four transform fields only (`PARITY-MATRIX.md:131`).
- **Source Clone** rows would also render (kind label at `:1818`) but there is no way to create one:
  no context menu on `SourceRow` beyond visibility and drag reorder (`PARITY-MATRIX.md:132`).
- **Groups** do not exist in QML at all (`grep -i group ui-qt/SourcesPanel.qml`: no match;
  `PARITY-MATRIX.md:134`).

This matches the parity matrix: S-05 clone/duplicate **missing**, S-06 nested scenes **partial**,
S-07 groups **missing**. My §6 effort is consistent with those rows rather than replacing them.

### 1.6 Defects found while verifying (these change the plan)

| ID | Defect | Evidence | Effect |
|---|---|---|---|
| D1 | **Video filters on a nested-scene item are silently ignored.** The nested branch pushes the composed frame with an **empty** filter plan; the normal branch is the only one that plans filters. The vertical path sets `filtered` only in the non-scene branch. | `lib.rs:5601` (`Vec::new()`), `:5623-5645` (normal path), `:5785-5801` (`filtered` never set for `Scene`) | A filter chain on a nested scene does nothing, with no error. Must be fixed before groups reuse any of this path. |
| D2 | **Renaming a scene breaks every nested reference to it, silently.** Nested scenes are referenced by name; `ferrous_scene_rename` assigns `scene.name = name` and nothing rewrites references. | `crates/ferrous-ffi/src/scenes.rs:301-340` (`:333`); no `rename_scene` helper in `ferrous-core` (`scene.rs` has `remove_scene` at `:1082` but no rename) | The nested item renders nothing. No UI error. Templates already solve this kind of rewrite (`crates/ferrous-templates-ffi/src/ops.rs:4`, `template.rs:345-357`). |
| D3 | **Cycles are accepted, not refused.** A→B→A renders a truncated composite and logs nothing; only the depth counter stops it. The importer's own doc says "the engine tolerates them". | `lib.rs:5595` (only `*name != scene.name`), `:5566-5568` (depth); `crates/ferrous-migrate-ffi/src/collection.rs:325-327`; scenecheck reports `scene_cycle` (`crates/ferrous-scenecheck-ffi/src/check.rs:654-664`) but is not staged in Qt and has no panel (`PARITY-MATRIX.md:102`) | "Refuse a cycle with a clear error" is new work in core/FFI, not just UI. |
| D4 | **Depth >4 renders nothing, silently.** `MAX_NESTING = 4` with no placeholder and no diagnostic. | `lib.rs:5566-5568`, `:5595` | A legal-looking collection can show an empty frame. |
| D5 | **A clone whose target was removed draws nothing, and the ABI doc claims otherwise.** `ferrous_source_remove` says the clone "will report a source error instead of silently retargeting"; the engine returns `None` from `item_frame_with` and has no error channel for it. | doc: `crates/ferrous-ffi/src/scenes.rs:616-620`; code: `lib.rs:5739-5748` | Fix the doc, and surface a badge in the Sources row (egui already warns in Properties, `app/src/app.rs:5152-5154`; Qt has neither). |

### 1.7 The five defects are fixed ("bug fixes first", no groups)

The change that landed after this note fixed D1–D5 without adding `Group`, `parent` or a schema
version. What is true now:

- **D1, nested-item filters.** `compose_nested` runs a nested item's own video chain on the composed
  frame before it is drawn, through the same CPU filter path a normal layer uses when the compositor
  is on the CPU (the nested composition is CPU-only anyway). `compose_vertical` no longer leaves
  `filtered` false for `Scene` items. Nested filters deliberately stay on the CPU: they add **no GPU
  pass**, which `GPU-BUDGET.md` requires. A normal source's GPU-plan behaviour is unchanged.
  Test: `a_nested_scene_item_applies_its_own_filters` (nested compose matches the equivalent
  flattened source within 1 LSB, and differs from the same scene without the chain).
- **D2, rename.** `SceneCollection::rename_scene` rewrites every `SourceConfig::Scene { name }` that
  used the old name in the same mutation and refuses a name another scene already has (references
  would be ambiguous). `ferrous_scene_rename` calls it and reports the refusal through
  `ferrous_engine_last_error`. Clones are keyed by item id and need no rewrite. Tests:
  `renaming_a_scene_rewrites_every_nested_reference` (plus save/load round trip),
  `scene_rename_retargets_nested_items_and_refuses_a_duplicate_name`.
- **D3, cycles.** `SceneCollection::would_cycle(scene, target)` does the reachability walk in
  `ferrous-core`; `ferrous_source_add_json` and `ferrous_source_update_json` call it for `Scene`
  sources and return `FERROUS_E_INVALID` with the cycle path (`A -> B -> A`). The egui Add Source
  flow still creates a `Scene` item directly (`app/src/app.rs:2096-2105`); wiring it to
  `would_cycle` is a shell follow-up, not part of this change. A cycle already in a hand-edited
  collection is **not** removed: it renders deterministically (the depth cap) and the scene doctor
  still reports `scene_cycle` (`crates/ferrous-scenecheck-ffi/src/tests.rs:314`). Tests:
  `would_cycle_names_the_nesting_path`, `scene_cycles_are_refused_at_creation_and_on_retarget`,
  `a_hand_edited_cycle_still_renders_deterministically`.
- **D4, the depth cap is visible.** `MAX_NESTING` is unchanged at 4 **nested compositions** under
  the top-level scene: a chain of five scenes draws, and the sixth scene's layer draws nothing.
  When the cap cuts a path, the engine emits one `EngineEvent::Error` and one `log::warn!` per path
  (deduplicated; the set is cleared when the collection changes) naming both scenes, the depth and
  the full path. Test: `the_nesting_depth_cap_is_reported_once_per_path`.
- **D5, clone removal.** The ABI doc now matches the code: the clone keeps the removed id, is not
  retargeted or cleared, records no source error, draws nothing, and the scene doctor reports
  `clone_source_missing`. Test: `removing_an_original_leaves_its_clone_pointing_at_it` (ABI) and
  `a_clone_whose_original_was_removed_draws_nothing` (engine). The Sources-row badge is still Qt
  work.

The rest of this note (groups, `schema_version`, Qt tree) remains the plan and is **not**
implemented by that change.

One more current-state fact that shapes the UI: the Qt bridge's `sources` model is built **only for
the active scene** (`enginebridge.cpp:1932-1934`) and `moveSource` always passes that scene
(`:2175-2189`), while the ABI's `ferrous_source_move` already supports moving an item to another
scene *and* an arbitrary index (`crates/ferrous-ffi/src/scenes.rs:648-706`). Cross-scene drag is
therefore an FFI no-op away, but a group needs a **parent** as well as a position.

---

## 2. What OBS does, and the semantics the engine must reproduce

### 2.1 Three different things, not three settings of one thing

| | Nested scene (scene as source) | Group | Clone (same source again) |
|---|---|---|---|
| What it is | A scene used as a source in another scene | A container of scene items with its own transform and visibility | A second scene item pointing at the same live source |
| Has a picture of its own | **Yes** — the composed scene, composited again as one layer | **No** — children are drawn individually | Yes, the source's picture |
| Appears in the Scenes list | Yes (it is a scene) | No | No |
| Can be made live / has a transition | Yes | No | No |
| Children are separate items | No (inside the other scene) | Yes (inside the group) | — |
| Cost while drawn | one extra composition + upload | none beyond the children | none beyond the original capture |
| Audio | children's audio plays; the nested item has no audio of its own | children's audio plays unchanged; the group has none | the source's audio plays **once**; the clone adds none |

These are exactly Ferrous's `Scene`, a not-yet-existing `Group`, and `Clone`. Collapsing groups
into nested scenes (today's importer) gets the picture right and the identity, list, cost and
filter semantics wrong.

### 2.2 Transform composition

- **Nested scene**: the nested scene is composed at canvas size, then the *item's* transform places
  the result. Any child transform is baked into the texture first, so arbitrary child transforms are
  exact. OBS does the same and treats the nested scene as one rectangle for bounds/hit-testing.
- **Group**: each child's transform is relative to the group. Moving/rotating/scaling the group
  applies to all children as a block; children keep their own relative transforms. OBS stores the
  group as a source with a private child list and an `obs_transform`.
- **Clone**: completely independent placement, crop, scale filter, blend and item visibility; the
  source is shared, not copied.

What the engine must reproduce: `effective_transform(leaf) = ancestor_chain × leaf`, with rotation
about each level's own centre, and the group's transform applied **before** the child's (parent
matrix times child matrix), not added after.

### 2.3 Visibility

- Hiding a nested scene item hides the whole subtree for that appearance only; the child scene's
  own item flags are untouched (so unhiding restores them). Ferrous already does this because the
  walk never descends into a hidden `Scene` item (`lib.rs:803-817`).
- Hiding a group hides its children's video **and** audio, while each child keeps its own `visible`
  flag for when the group comes back. This is the one rule that must not be "flattened" into
  `visible = false` on the children, or the state is lost.
- Locking is a UI guard; the model needs `effective_locked = item.locked || any ancestor locked`
  so a locked group cannot be nudged through its children.

### 2.4 Filters

OBS runs filters on the **source**, before it is shown in any scene item. That is why:

- a clone (same source) shows the source **after** its filters — filters are shared;
- a group has no source, so group-level filters are not the same thing as source filters, and a
  group filter would have to act on an intermediate picture.

Ferrous puts the filter chain on the **item** (`SceneItem::video_filters`,
`scene.rs:595-596`), applied per layer after the frame is read (`lib.rs:5623-5645`). Consequences,
which must be stated rather than papered over:

1. A Ferrous clone does **not** inherit the original item's filters: both read the same raw cached
   frame and each applies its own chain. The egui Properties text already tells the user this
   ("Its own filters aren't copied", `app/src/app.rs:5155`).
2. True OBS "shared source filters" would require moving the chain from item to source — a
   collection-wide semantic change affecting every scene, the FFI, the Qt Filters panel
   (`ui-qt/FiltersPanel.qml` reads item chains through the collection JSON) and OBS import. **Do not
   do that now.** Keep per-item filters and define the clone's chain as "its own, applied on top of
   the shared frame"; add "Copy filters to clone" as a UI convenience.
3. A group should have **no filters in v1**: it has no picture to filter. The Filters tab must be
   disabled for a group row instead of silently doing nothing. If group filters are wanted later,
   they are a pre-render (O2, §3.4) plus a product decision.

### 2.5 Audio

- Nested scene: children keep their own mixer channels, track sends and faders; the nested item has
  none. Ferrous already matches (`shown_items_for` descends, `may_have_audio` excludes
  `Scene`/`Clone`, `lib.rs:727-740`, `:808-817`).
- Group: identical rule. The group has no channel; children are untouched. Hiding the group stops
  their audio because the walk stops.
- Clone: one audio path, from the original. Ferrous matches: clones get no source and no channel
  (`lib.rs:6037-6042`), and `duplicate_item` mutes the clone explicitly (`scene.rs:1125`).
- Audio filters live on the item (`scene.rs:597-599`) but only reach a channel created for a real
  source; a clone's or nested item's `audio_filters` are inert. Say so in the UI (hide the audio
  section for group/clone rows) rather than pretend.

### 2.6 Recursion

- OBS forbids a scene containing itself; deeper nesting is allowed and is a user responsibility.
- Ferrous stops at 4 (`MAX_NESTING`) and only refuses the direct self-reference. A longer cycle is
  rendered truncated (D3/D4). Groups add a second axis of depth; they must be bounded by something
  deterministic and **reported**, not silently dropped.

What the engine must do: refuse to *create* a cycle (scene graph reachability check on add/retarget,
and on group reparent), keep rendering a hand-edited cycle deterministically (depth cap) but log it
once and expose it through the scene-doctor report, and never recurse on the Rust stack for groups
(see §3.5).

*Confidence note: the OBS statements above are the semantics the design assumes. I did not open
OBS Studio to confirm the group-filter case or whether an OBS group can carry filters in the current
release; treat §2.4's group statement as a Ferrous product decision, not a measured OBS fact.*

---

## 3. Proposed model

### 3.1 A group is a container item with children, in the existing flat list

Add a unit variant and one optional field:

```rust
// crates/ferrous-core/src/scene.rs (SourceConfig)
/// A container of items with its own placement. Draws nothing itself.
Group,

// SceneItem
/// The group this item belongs to. `None` = top level. The group must be an
/// item of the same scene whose source is `Group`.
#[serde(default, skip_serializing_if = "Option::is_none")]
pub parent: Option<u64>,
/// Sources-panel collapse state, for groups (and future folders).
#[serde(default, skip_serializing_if = "std::ops::Not::not")]
pub collapsed: bool,
```

`Scene::items` stays `Vec<SceneItem>`, in draw order. A group's children are the items whose
`parent` is the group's id; they are drawn as a block at the **group's position** in the vector
(the group row itself draws nothing), in their own vector order. Keeping the vector flat is what
makes this cheap to land:

- every existing id lookup keeps working unchanged: `SceneCollection::locate`
  (`scene.rs:1092-1098`) and therefore all of `ferrous_source_add/update/remove/move/rename`,
  `shown_items_for`, the mixer and the remote dispatcher;
- filters, audio, transitions, `locked`, `keep_running`, `vertical` placements stay per item, so
  nothing has to be duplicated into a nested structure;
- a child can be dragged out without touching any other item's id.

Rejected alternative: `Group { items: Vec<SceneItem> }`. It makes the saved document a tree and
forces every `scene.items` walk (engine, FFI `locate`, remote dispatch, importer, scenecheck,
templates) to learn recursion at once, for no semantic gain over a parent link.

Rejected alternative: keep using a hidden child scene as the group (today's importer, hardened with
`Scene::hidden` and a scene id). It reuses `compose_nested` for free, but it charges a full-canvas
composition per group per frame (§3.4, O2), which is a per-frame cost OBS never pays, and it forces
a group to have a picture it does not need. Keep that mechanism for **nested scenes**, where a
picture is the point.

### 3.2 Transform composition, and the one restriction that makes it exact

`Transform` (`scene.rs:192-213`) is `{ x, y, scale_x, scale_y, crop, opacity, rotation, blend }`,
and the compositors apply it as an axis-aligned scale plus a rotation about the layer centre
(`Transform::rotation_cs`, used by `Transform::output_size` and the GPU layer uniform
`opacity.xyzw = opacity, cos, sin, rotated` at `crates/ferrous-render/src/gpu.rs:320`).

Composing a parent and a child stays **exactly** representable in that shape when the parent's
scale is uniform:

```
scale     = parent.s * child.scale              (component-wise)
rotation  = parent.rotation + child.rotation    (2-D rotations commute with a uniform scale)
centre    = A_parent · child.centre             (A_parent = the parent's full similarity map,
                                                 linear part plus translation)
opacity   = parent.opacity * child.opacity
x, y      = centre - half the new scaled size   (the existing top-left convention)
```

A parent with **non-uniform** scale whose child is rotated is *not* representable: it needs a full
2×3 affine, i.e. a new layer uniform and a vertex-shader change in `gpu.rs` and the CPU rasteriser,
with pixel-parity risk. So for v1:

- a group may set `x`, `y`, a **uniform** scale (`scale_x == scale_y`), `rotation` and `opacity`;
- a group may not set non-uniform scale, `crop` or `blend` (there is no group pixel buffer to crop or
  blend); the FFI rejects those fields with `FERROUS_E_INVALID` and the Qt rows are hidden/disabled.

This is a deliberate, documented divergence from OBS (which allows non-uniform group scale). It is
the only way to compose groups with the current layer pipeline and **no** new pass and **no** shader
change. If non-uniform group scale is later required, the honest options are the matrix layer
(uniform-only change, needs parity proof, still no extra pass) or O2 pre-render (exact, costs a
composition). Do not fake it by dropping the parent rotation.

**Group creation must re-base children.** When N items are grouped, the new group starts at the
selection's bounding box (`x, y` = its top-left, `scale = 1`, `rotation = 0`), and every child's
`x/y` is reduced by that origin. Ungrouping adds it back. Without this, the group's Properties
values are a meaningless delta while the picture sits somewhere else, and rotation/scale would pivot
around the canvas origin instead of the group.

### 3.3 Schema and migration

Today there is **no schema version**: `SceneCollection` is `{ scenes, current, next_id, transition }`
(`scene.rs:1010-1021`) and `load` is plain `serde_json::from_str` + repairs (`:1261-1279`), with
`save` keeping the previous file as `.json.bak` (`:1281-1286`).

The change is additive for readers and breaking for older writers, which is the case that needs a
policy:

| Reader | Result |
|---|---|
| New build reads an old file | Works: `parent` defaults to `None`, `collapsed` to `false`, no `group` kind present. |
| New build reads a file with `"kind":"group"` | Works. |
| **Old build reads a file with `"kind":"group"`** | **The whole collection fails to deserialize** (serde's externally-tagged enum has no unknown-variant fallback). `SceneCollection::load` returns `Err`; the shell decides what happens next, and the Qt shell does not persist collections at all yet (`PARITY-MATRIX.md:146`, S-19). |

Therefore:

1. Add `#[serde(default = "schema_v1")] pub schema_version: u32` to `SceneCollection`, **1** for
   documents without the field and **2** once groups can be saved. No other field changes meaning.
2. `load` refuses `schema_version > CURRENT` with a specific error naming the version, instead of
   trying and failing on an enum tag; the shell shows "this collection was written by a newer
   Ferrous" and does not overwrite it.
3. Keep the `.json.bak` write (`scene.rs:1281-1286`) and never write v2 over a v1 file without the
   backup (already true).
4. One-way only: a v2 file with groups is not downgrade-safe. State it in the release notes and in
   the collection library UI. Do **not** silently strip groups to "help" an older build.

The in-memory migration is a no-op: an item with `parent = Some(g)` where `g` is missing, is a
`Scene`/`Clone`, or lives in another scene is *invalid*, not migrated. `SceneCollection::load`
should repair those (clear `parent`, keep the item) and log once; the scene doctor reports them
(`structure_invalid`, alongside the existing checks in `check.rs`).

### 3.4 Compositor: groups as composed layers (O1) vs pre-rendered textures (O2)

**O1 — recommended for groups.** Walk each `Scene` once per collection generation, producing a
draw list of `(item_id, ancestor_chain)` for the leaves, with groups expanded in place. Cache the
*structure* (parent index and child order) only: visibility, presence/transition and the final
transform are still evaluated per frame, because they change without a new collection. The
compositor then draws exactly the same layers as today; nothing new is rendered. Cost: one tree
flatten per collection change (not per frame — `Arc::ptr_eq` on the scene collection already gives a
cheap generation check, `lib.rs:3817-3823`), and one 2-D similarity composition per drawn layer.

- **GPU cost: none.** No pass, no texture, no extra draw. Layer count is unchanged.
- **CPU cost: one small transform composition per drawn item**, well below the per-item compose work
  already attributed (`attribute`, `lib.rs:5758-5766`).
- Because groups are cheap, a group adds no reason to bypass P0-6's compose-at-consumer-size. (A
  nested scene still does, `:4132-4148`.)

**O2 — the pre-rendered texture path (what nested scenes do today).** Compose the subtree into a
transparent full-canvas frame and draw that as one layer (`compose_nested` + `compose_transparent`,
`lib.rs:5594-5605`, `ferrous-render/src/lib.rs:606-625`).

- Exact for arbitrary child transforms, and it is the only way to give a group filters, crop, blend
  or non-uniform scale.
- Cost: one full-canvas transparent CPU compose plus one RGBA upload **per group per frame**, at
  base canvas size (P0-6 bypass). `PERFORMANCE-AUDIT.md:66-69` calls this "the largest remaining
  structural cost for PiP/scene-in-scene layouts" for nested scenes.
- **GPU cost: no extra GPU pass** (the compose is CPU; the frame arrives as an ordinary layer), but
  it adds CPU work and texture-upload bandwidth. **This is unmeasured for groups.** There is no
  nested-scene or group row in `render_bench`'s six scenes (`tools/pipeline-budget.ps1:46`) and no
  number for it in `PIPELINE-BUDGET.md`. Do not claim a figure.

So: **groups = O1; nested scenes = O2, unchanged.** That is also the only split that matches OBS
semantics (§2.1). If someone later wants group filters or non-uniform group scale, that is an
explicit opt-in to O2 (or to the matrix layer), with the measurement `GPU-BUDGET.md` §3 requires and
a product decision — not an accident of the implementation.

`GPU-BUDGET.md` classifies P1-5 ("nested scenes on the GPU") as rejected (`:105`). Nothing in this
design revives it: O1 adds no GPU work, and O2 is the existing CPU path.

### 3.5 Recursion and the cycle guard

- **Groups are flattened iteratively**, not recursively: build `children: HashMap<u64, Vec<usize>>`
  and walk with an explicit stack so a 5 000-item collection cannot overflow the render thread's
  stack. Hard cap `MAX_GROUP_DEPTH = 16`; a deeper tree is a validation error, not silent
  truncation.
- **Nested scenes keep `MAX_NESTING = 4`** (a product number, not a technical one) but the cap
  becomes visible: at the cap, draw nothing for that item and log once, and have the scene doctor
  report it. Do not change the number in this task.
- **Cycle refusal belongs in `ferrous-core`**, shared by the FFI and the app:
  `SceneCollection::would_cycle(scene_name, target)` doing a reachability walk over `Scene` items
  (the same graph `ferrous-scenecheck-ffi` already builds, `check.rs:246-247`, `:351-375`) and
  `SceneCollection::would_cycle_group(scene, group_id, child_id)` (a group cannot be its own
  descendant). Call it from:
  - `ferrous_source_add_json` / `ferrous_source_update_json` when the source is `Scene` or `parent`
    changes → `FERROUS_E_INVALID` with a message through `ferrous_engine_last_error`;
  - the new reparent call (§4.4);
  - the egui Add Source flow (it currently lists "any other scene", `app.rs:2096-2105`).
- A cycle that is already in a file still renders deterministically (depth cap) and is reported by
  the doctor/importer (`migrate-ffi` already warns, `collection.rs:325-327`). Refusing to *load* it
  would strand users on a hand-edited file; refuse at the edit, tolerate at the render.

### 3.6 Fixing the nested-scene filter path (D1)

`compose_nested` already has a `VideoFrame`; the nested branch only needs the same
plan-or-CPU-filter treatment the normal branch gets (`lib.rs:5623-5645`), pushed into the slot
instead of `Vec::new()` (`:5601`). The vertical path needs the same (`:5785-5801`). Two details:

- A nested frame is a BGRA CPU frame; the GPU filter path plans from a frame, so it works, but it
  costs a GPU upload of the composed frame plus filter passes — this is the first place where a
  filter on a nested scene could add GPU passes. `GPU-BUDGET.md` requires the before/after table;
  a CPU-chain fallback (like `gpu_resident_ok`, `lib.rs:5720-5731`) keeps the GPU flat.
- `presence()` already animates the nested item's own show/hide transitions
  (`lib.rs:5675-5708`), and a group's presence transform should animate its children the same way
  for free.

### 3.7 Nested-scene robustness (D2, D3, D4, D5)

- **Rename**: move the rename into `ferrous-core` (`SceneCollection::rename_scene`) and rewrite every
  `SourceConfig::Scene { name }` that matched the old name, in the same mutation. The FFI then calls
  it (`scenes.rs:325-334`). This is the same rewrite templates already perform
  (`crates/ferrous-templates-ffi/src/ops.rs:4`).
- **Remove**: refuse to remove a scene that another scene nests (list the referrers), or offer "remove
  and clear the nested items". Refusing is safer and matches the fact that `remove_scene` today
  leaves dangling references (`scene.rs:1082-1090`).
- **Missing target**: keep drawing nothing, but mark the row (Qt `SourceRow` warning icon, egui
  already warns in Properties) and report it (scenecheck `nested_scene_missing`, `check.rs:639-653`).
- **Clone target missing**: same treatment, and fix the ABI doc claim (`scenes.rs:616-620`).

---

## 4. Qt UI and FFI

### 4.1 Add Source, Group, Clone

- **Add Source** gains `scene` and `clone` and a `group` entry. Scene needs a picker (the scene list
  is already in `engineBridge.scenes`, `enginebridge.cpp:1917-1930`); the picker must exclude the
  current scene and any scene that would cycle. Clone needs a source picker over the active scene's
  items (already in `engineBridge.sources`). This is S-03/S-06 work; `itemJsonForKind`
  (`:1833-1866`) grows two branches, and `sourceKindLabel` (`:1804-1819`) already labels both.
- **Group selected sources** and **New empty group** on the list's context menu, plus
  **Ungroup** (children keep their absolute transforms, group row is removed).
- **Duplicate (as clone)** and **Paste reference** on a source row: S-05, engine helpers already
  exist (`scene.rs:1113-1166`).

### 4.2 Tree rendering and drag

- `EngineBridge`'s per-source row gains `parent`, `depth`, `childCount`, `collapsed`. Rows are still
  produced from the active scene's flat item list (`enginebridge.cpp:1935-1962`), so the bridge only
  has to sort/indent: emit a group row, then its children (skipping them at top level), honouring
  `collapsed` by omitting children.
- `SourceRow.qml` indents by `depth` (a left margin, not a per-depth delegate — the row already
  carries a `rowIndex` and a drag grip, `ui-qt/SourceRow.qml:78-118`). A group row gets a disclosure
  triangle that writes `collapsed` through the item patch.
- Drag semantics need a **drop-on-row** target in addition to the existing between-rows reorder
  (`SourcesPanel.qml:273-278`): drop on a group = reparent to its end; drop between rows = reorder
  within that parent at that index; dropping a group moves its whole subtree by construction.
  Qt's `ListView` has no built-in tree drag, so each row gets a small `DropArea` with
  `onEntered` highlighting — this is UI work, not engine work.
- Keyboard: Left/Right collapse/expand a group row; the existing Up/Down/Home/End/Delete paths
  (`SourcesPanel.qml:33-59`) keep working because the model stays a flat list.

### 4.3 Properties, visibility, lock

- Properties shows the same four fields for a group (`PropertiesPanel.qml:237-297`) with scale
  linked (uniform) and crop/blend hidden; rotation and opacity can be added for groups first, since
  they are the fields a group transform is *for*.
- A group's eye toggles the group's own `visible`; children are **not** rewritten. The row renders
  children dimmed when an ancestor is hidden, which requires `effectiveVisible` in the model row.
- Lock: `effectiveLocked` in the row model; a locked group disables drag and Properties on its
  children.
- Filters and the audio section are disabled for group and clone rows (`FiltersPanel.qml` reads the
  selected item through the collection JSON; the tab should say why, not silently no-op).

### 4.4 FFI: what is needed, what is not

The collection JSON already carries every item, so **no new export is needed for reading**: a
`parent` field on the item, a `collapsed` flag and `schema_version` on the collection are enough for
the Qt bridge to build the tree.

Writing needs three changes:

| Export | Why | Notes |
|---|---|---|
| `ferrous_source_set_parent(handle, id, parent_id)` | drag into/out of a group, group/ungroup | `0` = top level; appends to the end of the parent's children; refuses a group parent that is not a `Group`, a different scene, or a descendant; returns `FERROUS_E_INVALID` with a clear message. |
| `ferrous_source_duplicate(handle, id, *out_id)` | "Duplicate (as clone)" without the shell round-tripping the whole collection | wraps `SceneCollection::duplicate_item` (`scene.rs:1113`), which already keeps vertical placement and clears clone chains. |
| `ferrous_scene_rename` / `ferrous_scene_remove` behaviour change | D2/D3 | same signature, new semantics: rewrite nested references; refuse removal while referenced. Document in `include/ferrous.h`. |

`ItemPatch` (`crates/ferrous-ffi/src/scenes.rs:45-60`) also gains `parent` and `collapsed`, so an
item can be created already inside a group and the shell can persist collapse state through the same
patch. `ferrous_source_move` (`:648-706`) keeps its meaning (position, not parent). A combined
"group these ids" call is **not** needed: group creation is one `add` of a `Group` item plus N
`set_parent` calls, and the bridge already queues mutations in order
(`enginebridge.cpp:1983-2015`). If the N+1 round trips show up in practice, add
`ferrous_source_group(handle, ids_json)` later.

`include/ferrous.h` is generated by cbindgen (`CLAUDE.md` ownership map), so the header and its ABI
test (`crates/ferrous-ffi/tests/abi.rs`) update with the code.

---

## 5. Acceptance tests

**AC-1 — a nested scene renders like its flattened equivalent.** Build scene A = {nested B,
overlay}; build A′ = the same items with B's items inserted with baked transforms; composite both
on the CPU path at the same canvas. Assert **SSIM 1.0 and max per-channel difference ≤ 1**, and
**byte-identical** when the nested content is fully opaque (alpha 255 everywhere), because two
rounds of 8-bit alpha blending can differ by one LSB otherwise. Do not promise byte-identity for
translucent nesting; promise it for the opaque case.

**AC-2 — a cycle is refused with a clear error.** With A nesting B, adding B → A through
`ferrous_source_add_json` returns `FERROUS_E_INVALID`, the message names both scenes, and the
collection is unchanged. Adding A → A is refused. A hand-edited file containing a cycle still
loads, still renders (truncated at `MAX_NESTING`), and `ferrous-scenecheck` reports `scene_cycle`.
Group equivalent: reparenting a group into its own descendant is refused.

**AC-3 — a clone has an independent transform and its own filters.** Two clones of one
test-pattern item at different `x/y/scale/rotation` render at both places from **one** capture
(assert one source instance, via the existing clone test shape, `lib.rs:7211-7215`); applying a
filter to one clone changes only that layer (pixel diff of the other region = 0); clone of a clone
and self-clone draw nothing; removing the original leaves the clone blank *and* the row flagged
(D5 fixed).

**AC-4 — save/load round-trip at the new schema version.** Save a collection with `schema_version:
2`, a group with three children (one nested inside a second group), `collapsed = true`, a nested
scene and a clone; load; assert `SceneCollection` equality and unchanged ids/order/parents. Load the
existing v1 fixtures (no `schema_version`) and assert `schema_version == 1` after load. Load a file
with `schema_version: 99` and assert a specific error, not a default collection. Verify `.json.bak`
holds the previous save.

**AC-5 — group transform composition.** A group with `x/y`, uniform `scale = 1.5`, `rotation = 30°`
and `opacity = 0.8` around two children with their own scale/rotation: compare the composed frame
with the same children baked to absolute transforms (AC-1's tolerance). Non-uniform group scale is
rejected by the FFI with a clear message.

**AC-6 — visibility and audio propagate, and state is preserved.** Hiding a group hides its children
(program frame matches a scene where they are explicitly hidden) and silences their audio (mixer
meters at the floor); showing it restores exactly the previous per-child flags, including a child
that was individually hidden before.

**AC-7 — depth limits are reported, not silent.** A 6-deep nested-scene chain draws the first four
levels, logs once, and the doctor reports the truncation; a 17-deep group chain is refused at
validation.

**AC-8 — no regression in the six-scene pipeline gate.** `pwsh -File tools/pipeline-budget.ps1`
exits 0 against the committed baseline (`light, heavy, 4k, static, filters, encode`,
`tools/pipeline-budget.ps1:46`). Because the gate has no group or nested row, also record an **ad-hoc
before/after** for a group-heavy collection with `render_bench`/`FERROUS_PERF_LOG` (frame work
mean/p95, compose GPU ms, VRAM, missed frames, `GPU-BUDGET.md` §1/§3). Expect flat GPU for O1 groups;
a rise means O1 regressed into O2.

---

## 6. Effort and order

Estimates are agent-hours for the **minimum credible version**: groups as O1 containers, nested
scenes usable from Qt with cycles refused, clones creatable, no group filters, no non-uniform group
scale, no group audio.

| # | Work package | Hours | Depends on |
|---|---|---|---|
| 0 | D1/D2/D5 fixes as one small PR: nested-item filters, rename/remove references, clone-missing reporting | 6-10 | — |
| 1 | Core: `Group` variant, `parent`/`collapsed`, `schema_version`, load repair, `would_cycle`, `rename_scene`, group helpers, unit tests | 16-24 | 0 |
| 2 | Engine: FLATTEN group draw list (iterative, capped), transform composition, presence/opacity, vertical composition, `sync_sources`/`may_have_audio`/`shown_items_for`, visible depth diagnostics | 20-30 | 1 |
| 3 | FFI: `ItemPatch` fields, `set_parent`, `duplicate`, cycle errors, rename/remove semantics, header + ABI tests | 10-16 | 1, 2 |
| 4 | Qt: tree rows (indent, disclosure, dimming), drop-on-row reparent, group/ungroup, context menu (clone/duplicate/paste-reference), Properties for groups, disabled Filters/audio for groups | 20-30 | 3 |
| 5 | Tests, measurements, `--verify` cases, docs | 8-12 | all |
| | **Total** | **80-122** | ~2-3 agent-weeks |

That lands inside the 80-142 h the parity matrix already prices for S-05 + S-06 + S-07
(`PARITY-MATRIX.md:132-134`) and does **not** double-count them.

Order: **core → engine → ffi → ui**, with package 0 first and independently shippable. Do not start
package 4 before package 3's tests are green: the QML tree is useless without a reliable
`set_parent`, and a Qt-first order would teach the bridge a shape the core then has to break.

---

## 7. Risks

1. **GPU budget.** O1 adds no pass, texture or draw. The two places that *can* raise GPU work are
   (a) filters on a nested scene (AC-1's fix, D1) — measure before/after and keep the CPU chain
   where the GPU path adds passes; (b) any drift toward O2 for groups, which adds a full-canvas CPU
   compose and upload per group per frame. That cost is **unmeasured** here; no group/nested row
   exists in the six-scene gate. If a group ever needs a picture of its own, classify it under
   `GPU-BUDGET.md` §2 before writing it.
2. **Schema migration.** No version field exists today, and an older build hard-fails on
   `"kind":"group"` — the whole collection, not one item. `schema_version` + a refusal-to-load-newer
   path + the `.json.bak` are the mitigation, but downgrade is *not* safe. Persistence itself is
   still missing in Qt (S-19), so the first users of this schema may be egui and the importer.
   Land `schema_version` before, or with, the first `Group` write.
3. **Recursive compositing cost.** Nested scenes are already CPU-composed at base size every frame;
   a collection that replaces groups with nested scenes (which the OBS importer does today) can
   stack several full-canvas compositions per frame. Group depth must be flattened iteratively with
   a cap, and the program path must not acquire a per-frame tree allocation — key the flattened draw
   list on the scene collection's `Arc` identity, as the source sync already does
   (`lib.rs:3817-3823`).
4. **Composition correctness.** The uniform-scale restriction is the load-bearing assumption. A
   later "just allow non-uniform group scale" request silently breaks children that are rotated; the
   FFI must keep rejecting it until a matrix layer exists with a parity test.
5. **UI complexity in QML.** Tree drag in a `ListView` (drop-on-row vs between-rows), plus collapse
   state that must survive a model rebuild (the bridge rebuilds rows on every collection change,
   `enginebridge.cpp:1868-1981`), is the largest single Qt risk; it is why package 4 is 20-30 h
   rather than 10.
6. **OBS parity is deliberately partial.** No group filters, no non-uniform group scale, no shared
   source-level filters for clones (§2.4). Say so in the release notes; a half-implemented group
   filter is worse than an absent one.

---

## 8. Open questions

1. **Owner decision:** is "group filters" in scope at all? It is O2 (pre-render) and it costs a
   full-canvas composition per group per frame. Recommendation: no for 1.2.
2. Should a group be selectable as a unit on the canvas (drag the whole group) while its children
   stay individually selectable? OBS allows both; the Qt canvas editor (S-11) does not exist yet, so
   this can be decided with S-11.
3. Do we want `Scene::hidden` (imported OBS groups should not be switchable scenes)? That is a
   smaller, independent fix to the importer's UX and could land before groups exist, so imported
   collections stop offering a group as a program scene.
4. Should `MAX_NESTING` stay 4 for nested scenes once groups are cheap? Groups must not inherit the
   limit, but a user may not distinguish the two. Recommendation: keep 4 for scenes (it is OBS's
   practical use), make the message name the limit.

---

## Appendix — what I could not verify

- **No measurement** was run for this note: no `render_bench`, no `gpu-probe`, no pipeline budget.
  Every cost statement is either a code-path reading (O1: no new pass; O2: CPU compose + upload) or
  explicitly marked unmeasured.
- I did not launch the Qt shell or egui shell; the UI claims are read from QML/C++/Rust, not from a
  screenshot.
- OBS semantics in §2 are stated as the behaviour the design assumes. I did not open OBS Studio to
  confirm group filters, OBS's exact group lock propagation, or its nesting cap. The one claim I am
  confident in and that the model depends on is the split in §2.1 (a group has no picture, a nested
  scene does), which follows from OBS's own source types (`group`, `scene`).
- `PARITY-MATRIX.md` is being written by another agent; I read it for consistency and did not edit
  it. If its rows change, §1.5 and §6 still hold against the tree at `cb91799`.

---

## 9. Status log

**2026-12-04, `feat/scene-groups`, based on `4003ade`** (the studio-render target set and the OBS
properties merge). The model, the engine composition and the FFI are implemented; the Qt tree is
planned only (see the patch's plan document). What does not match this note:

- **§3.2 says a group may set `rotation` and `opacity`. The code refuses both.** The composition
  rule in §3.2 is arithmetically right, but it needs the member's **centre** (`centre = A_parent ·
  child.centre`), and `Transform` carries no size — a layer's `x/y` is the top-left of its
  unrotated box and rotation happens about the centre the source reports at compose time. A group
  therefore has no pivot until its members' sizes are known, so a rotated group map cannot be
  expressed through `SceneItem.transform` alone. Refusing is this note's own rule ("do not fake it
  by dropping the parent rotation"); implementing it is v2 and needs either a stored group box or a
  pivot computed in the compose path. Opacity is refused for a different reason: multiplying it
  into each member is exactly representable and is what this note's formula asks for, but it is
  **not** what OBS does (OBS fades the composited group, so two overlapping members fade as one
  image). We refused it rather than ship a group fade that differs from OBS where members overlap.
- **§5 AC-5 cannot pass as written** (it sets a 30° rotation and 0.8 opacity on a group and expects
  a composed frame). It becomes: the same two children baked to absolute transforms under a group
  with `x/y` and a uniform scale compare byte-for-byte (implemented as
  `crates/ferrous-render/tests/groups.rs`), and the rotation/opacity fields are refused with a
  path-named error (implemented in `validate_groups`).
- **§5 AC-8 is not measured.** No `render_bench` row or group-heavy collection has been run on this
  patch. The no-new-pass claim is structural (`walk()` expands members into the same layer list;
  a group row adds no layer, asserted in the render test) and still needs the counters.
- **§3.3's `.json.bak`** is written by the Qt profile store, not by `SceneCollection`; the
  downgrade path in the module note names it, and it is the Qt store that keeps it.
- **OBS import is unchanged on purpose** (§1.4): OBS groups stay nested scenes, because an imported
  OBS group can carry rotation, non-uniform scale, crop, bounds and filters, every one of which a
  v1 group refuses, and its member alignment resolves against source sizes the importer does not
  have. Mapping them to real groups would change the picture silently.
- **Depth:** groups use `MAX_GROUP_DEPTH = 16`, not the nested-scene `MAX_NESTING = 4` (§8.4's
  recommendation). A deeper chain is a validation error, not silent truncation.
