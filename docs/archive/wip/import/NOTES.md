# OBS import: duplicate display names

Handoff for a reviewable change to the OBS collection importer. **Not applied or built** — the
patch in this directory is the change; apply it, then build and run the two test tiers listed at the
end.

Files in the patch (`duplicate-names.patch`, generated against the current working tree on
`ui/modern-shell`):

| File | What changes |
|---|---|
| `crates/ferrous-core/src/import_obs.rs` | the fix: keep every definition per name, pair references with definitions, disambiguate display names, report renames; two unit tests |
| `crates/ferrous-obsimport-ffi/src/report.rs` | pair report rows with the same definitions (and keep aligned after a rename); classify the rename note |
| `crates/ferrous-obsimport-ffi/tests/abi.rs` | end-to-end test: both rows, both kinds, `rename` entry, no `rows_incomplete` |
| `crates/ferrous-obsimport-ffi/README.md` | documents the new `rename` skipped kind |

No dependency or collection-schema change: `SceneItem`, `SceneCollection` and their JSON are
untouched, and ids are still allocated by `SceneCollection::alloc_id`.

## The failure in the current code

OBS addresses a source by its display name. `import_json` built one name→definition map:

```rust
// crates/ferrous-core/src/import_obs.rs:430-434 (before)
let by_name: HashMap<String, &Value> = sources
    .iter()
    .chain(groups.iter())
    .filter_map(|s| Some((s["name"].as_str()?.to_string(), s)))
    .collect();
```

`HashMap::collect` keeps the **last** entry for a repeated key. Both lookups then resolve through
that one survivor:

- scene lookup: `import_obs.rs:462` — `by_name.get(name)`
- item lookup: `import_obs.rs:473` — `by_name.get(&item_name)`

Each imported item gets a fresh id (`import_obs.rs:547`, `alloc_id`), so the collection always
passes the only structural check on import: `ferrous_ffi::engine::validate_collection`
(`crates/ferrous-ffi/src/engine.rs:689-709`) rejects duplicate **ids**, nothing else. The scene
doctor treats a duplicate **item name** as a warning (`item_name_duplicate`,
`crates/ferrous-scenecheck-ffi/src/check.rs:597-611`) while a duplicate id is an error
(`check.rs:579-594`). So a collapsed import is a valid collection with a lost source and an empty
`ImportReport.skipped` (`import_obs.rs:20-26`): no warning anywhere.

Concrete repro (the shape of the new test): a collection with

- sources `monitor_capture` name `"Display"` (monitor 0) and `color_source_v3` name `"Display"`;
- scene `A` with an item `"Display"`;
- scene `B` with an item `"Display"`.

Before: `by_name["Display"]` is the **color** source. Both scene items become a colour item (the
monitor capture never enters the collection). If both items are in **one** scene, both items are
named `"Display"` (unique ids, duplicate names) and the Sources list shows two indistinguishable
rows. `report.skipped` is empty in both cases. This is exactly what
`docs/archive/BETA-TEST-PLAN.md:137` (step 40) checks for: "A name collision must not silently drop one".

The report module repeats the same collapse for its rows
(`crates/ferrous-obsimport-ffi/src/report.rs:97-101`) and matches a row to a collection item by
name (`report.rs:145-162`, `ci.name == item`), so a rename in the importer without a report change
would make every such import fall back to the `rows_incomplete` warning.

## The fix, and why this shape

1. **Keep every definition.** `SourceNames` (new, in `import_obs`, shared with the report) stores
   `name -> [definition in file order]` and hands out the next *free* one. A name with one
   definition always resolves to that definition, so nothing changes for a collection without
   duplicates. A name with two definitions and two references imports both sources instead of
   collapsing to the last.
2. **Prefer the right kind at the top level.** The scene pass asks for `id == "scene"`, the group
   pass for `id == "group"`, so a scene and a group sharing a name (broken file) still get their own
   entries rather than the scene pass taking the group's.
3. **Disambiguate names.** `unique_name` returns the name if free, else `"Name (2)"`, `"Name (3)"`,
   … Items are unique within their scene (where the scene doctor compares them); scenes are unique
   across the collection (nested scenes are referenced by name, and `SceneCollection::rename_scene`
   refuses duplicate scene names for the same reason). The first occurrence keeps the OBS name, so
   ordinary imports are byte-identical.
4. **Record it.** Each rename pushes a note into `ImportReport.skipped`, which both shells already
   display. `report.rs::classify` recognises it as `kind: "rename"` instead of dumping it under
   `"other"`.
5. **Keep the report aligned.** The report pairs rows with the same `SourceNames` order and accepts
   `"Display (2)"` as the imported form of OBS item `"Display"` (`same_name`). Without this a
   renamed import would lose its per-row OBS kind and gain a spurious `rows_incomplete` warning.

Why not reject the collection: a beta tester's collection is otherwise fine, and the importer can
represent every referenced source; refusing it would turn a recoverable cosmetic problem into a
blocked import. Why not keep the imported name and only change the id: ids are already unique, and
the collision is in the **name**, which is what the Sources list, rename and the scene doctor
compare. `"Display (2)"` also matches the naming OBS itself uses when it imports a collection.

## What a tester sees

Qt import report, mapping table (two rows, same OBS name, different OBS kind):

```
S / Display   monitor_capture   -> Display Capture
S / Display   color_source_v3   -> Color
```

and in the skipped list (`ObsImportDialog.qml:710-721`, `- <kind>: <item> - <reason>`):

```
- rename: Display - another source in this scene has this name; this one is imported as "Display (2)"
```

egui finish step (`app/src/obs_import.rs:363`, `⚠ <message>`):

```
⚠ "Display": another source in this scene has this name; this one is imported as "Display (2)"
```

After import the Sources list holds `Display` and `Display (2)`, each with its own kind, transform
and filters. A repeated name used in **two different scenes** stays named `Display` in both (OBS's
own name is kept; the rows are told apart by scene), which is the "distinguished by scene or kind"
expectation in step 40.

## Tests

Core (`crates/ferrous-core/src/import_obs.rs`, existing `mod tests` style):

- `duplicate_source_names_import_every_source` — two `monitor_capture` definitions named
  `"Display"`, referenced from scenes `A` and `B`. Asserts both items import, `A`'s item resolves to
  monitor 0 and `B`'s to monitor 1 (the old code gave both the last definition), ids differ, names
  stay `"Display"` (per-scene uniqueness), and the report is empty (no rename needed).
- `repeated_item_names_are_disambiguated_and_reported` — one scene with two `"Display"` items and
  two definitions (a monitor and a colour). Asserts names `["Display", "Display (2)"]`, item 0 is
  the monitor and item 1 the colour, ids differ, and `skipped` contains `imported as "Display (2)"`.

ABI/report (`crates/ferrous-obsimport-ffi/tests/abi.rs`):

- `a_repeated_source_name_keeps_both_rows_and_their_kinds` — imports the same shape through
  `ferrous_obs_import_json`. Asserts two `report.sources` rows with `obs_kind` `monitor_capture` and
  `color_source_v3` (i.e. the rows did not collapse), distinct `item_id`s, a `kind: "rename"`
  skipped entry naming `Display (2)`, and no `rows_incomplete` warning.

Verify (the applying agent):

```powershell
cargo test -p ferrous-core import_obs
cargo test -p ferrous-obsimport-ffi
cargo clippy -p ferrous-core -p ferrous-obsimport-ffi --all-targets -- -D warnings
cargo fmt --all -- --check
```

`rustfmt --check` was run on the patched copies while authoring; this tree was not built (the task
reserves the build for the applying agent).

## Edge case this does not cover

**A duplicate definition that nothing references.** Definitions are paired only with references
(a scene entry or a scene item). If a name has two definitions but only one scene item names it, the
second definition is still not imported, and there is no report line for it. The same applies to a
second `id: "scene"` definition when `scene_order` names the scene once: OBS's order cannot name the
extra scene, so it is left out exactly as any unlisted scene is. There is no reference to attach it
to, and OBS's own name lookup could not address it either, so importing it would have to invent a
scene/item; the notes above cover a case where a source the collection **does** use is lost, which
this change fixes.

A related caveat, not silent loss: with N identical names and M > N references, definitions are
handed out in file order and the remaining references reuse the last definition. A malformed file
has no correct answer for which item meant which duplicate; the guarantee is that every referenced
definition is imported and every item lands with a unique name, not that each one gets the "right"
one. Likewise, a nested-scene item and `current_program_scene` still address a scene **by name**: if
two scene definitions shared a name and the second was renamed, both now resolve to the first
(`Display`), the only one that name can mean.
