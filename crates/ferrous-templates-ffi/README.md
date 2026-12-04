# ferrous-templates-ffi

Reusable **scene templates** and **collection merge** for the Qt shell: save a scene (sources,
transforms, filters, the scenes it nests) as a file, drop it into another collection, or merge a whole
collection into the current one. A C ABI (`ferrous_templates_ffi.dll`) over pure JSON transforms.

* **No engine, no network, no clock.** Documents go in, documents come out. The only files touched are
  the template store (its own folder) and the files the shell names for import and export.
* **Ids are local, names are shared.** A template never carries a collection's id into another
  collection: every source gets a fresh id, and every nested `Scene { name }` is rewritten *by name*.
* **Nothing is dropped silently.** A source kind this build does not have is reported in
  `missing_kinds` and skipped; anything that cannot travel is listed.
* **Collections are handled as JSON values**, not through a typed round trip, so a source kind or a
  filter this library does not know passes through untouched. The tests prove that what it writes
  loads as a real `ferrous_core::scene::SceneCollection`.

Conventions are the house ones: `int32_t` results are 0 or a negative `FERROUS_TEMPLATES_E_*` code
with the reason in `ferrous_templates_last_error()` (a later success does not clear it); strings out
are Rust-owned and freed with `ferrous_templates_string_free`; strings in are NUL-terminated UTF-8 and
bounded; every entry point is wrapped in `catch_unwind`.

## Exports

```c
uint32_t    ferrous_templates_abi_version(void);       // major<<16 | minor; the shell refuses a mismatch
const char *ferrous_templates_version_string(void);    // static, do not free
const char *ferrous_templates_last_error(void);        // thread-local, do not free
void        ferrous_templates_string_free(char *s);    // null is fine

FerrousTemplatesCode ferrous_templates_from_scene_json(const char *collection_json, const char *scene, char **out_json);
FerrousTemplatesCode ferrous_templates_set_meta_json(const char *template_json, const char *meta_json, char **out_json);
FerrousTemplatesCode ferrous_templates_validate_json(const char *template_json, char **out_json);
FerrousTemplatesCode ferrous_templates_apply_json(const char *collection_json, const char *template_json,
                                                  const char *options_json /* may be NULL */, char **out_json);
FerrousTemplatesCode ferrous_templates_merge_json(const char *target_json, const char *source_json,
                                                  const char *options_json /* may be NULL */, char **out_json);
// store
FerrousTemplatesCode ferrous_templates_list_json(char **out_json);
FerrousTemplatesCode ferrous_templates_save(const char *name, const char *template_json);
FerrousTemplatesCode ferrous_templates_load(const char *name, char **out_json);
FerrousTemplatesCode ferrous_templates_delete(const char *name);
FerrousTemplatesCode ferrous_templates_import(const char *path, char **out_json);   // -> {"name": "<store name>"}
FerrousTemplatesCode ferrous_templates_export(const char *path, const char *name);
```

`set_meta_json` is the one export beyond the brief (see "Metadata" below).

| Code | Value | Meaning |
|---|---|---|
| `OK` | 0 | |
| `E_INVALID` | -1 | null/empty/non-UTF-8 argument, or an option of the wrong type |
| `E_MALFORMED` | -2 | a document is not JSON of the expected shape (a collection with no `scenes`) |
| `E_SCHEMA` | -3 | the template's `schema` is not `ferrous.template/1` |
| `E_VALIDATION` | -4 | the template (or the scene being exported) has errors |
| `E_CONFLICT` | -5 | a name is taken: `derive_name` off, or a store entry (any case) |
| `E_NOT_FOUND` | -6 | no such scene or store entry |
| `E_TOO_LARGE` | -7 | template over 8 MiB, collection over 64 MiB, options over 64 KiB, store full (1000) |
| `E_PANIC` | -8 | a panic was caught at the boundary; the call had no effect |
| `E_IO` | -9 | a file could not be read or written |
| `E_UNSAFE_NAME` | -10 | a store name is not allowed |
| `E_CORRUPT` | -11 | a store file is not a usable template |

## The template (`ferrous.template/1`)

One compact JSON object (a file users share), in this order:

| Field | Meaning |
|---|---|
| `schema` | `"ferrous.template/1"` |
| `name` | display name (1 to 128 chars); the scene's name until the user changes it |
| `description`, `author`, `created_at` | empty from `from_scene`; the shell fills them (below) |
| `app_version` | the library's version (`1.1.6`), for support, not compatibility |
| `scene` | the scene object, as in the collection (`name`, `items`, optional `vertical`, `transition`) |
| `source_count`, `filter_count` | over every scene in the template (video + audio filters) |
| `requires` | sorted, unique source `kind`s used, e.g. `["browser","clone","video_device"]` |
| `nested_scenes` | the scenes `scene` nests, directly or not, each a scene object |
| `external` | what is machine-specific (below) |
| `notes` | what `from_scene` had to do to make it portable |

The brief names `scene` as *one* scene object. A scene that nests another is useless without it, so the
template also carries the scenes it nests in `nested_scenes` (empty for a plain scene) and a validator
rejects a nested reference to anything else. Inside a scene object, keys are written in sorted order
(this library's canonical form); values, array order, filters and transforms are exactly as in the
collection.

### What travels and what does not

| | Travels? |
|---|---|
| Sources, names, visibility, lock, `keep_running`, audio settings | yes |
| Transforms, crop, rotation, blend, scale filter, vertical placements | yes, unchanged |
| Video and audio filters | yes, unchanged |
| Scene transition override | yes |
| Source ids | **no**: ids inside a template are local labels `1..n` in file order; apply replaces all of them |
| Nested scenes | yes, by name, with the scenes themselves |
| Clones | yes while the original is in the template; a clone of a source in a scene the template does not carry becomes an ordinary copy of that source (`notes`: `clone_materialized`); a clone with no usable original is left out (`clone_dropped`) |
| Absolute file paths (Image, Text `from_file`, Media files, LUT, VST3 bundle) | kept, listed in `external` with `kind: "file"` |
| Capture devices and monitors (Video device and audio device names, monitor index) | kept, listed with `kind: "device"` |
| Ferrous Link senders | kept, listed with `kind: "address"` |
| URLs (Browser, Media over the network) | yes, not external |
| Hotkeys, settings, profiles, the collection's current scene and transition | **not in a template** (they are not part of a scene) |

`external` entries are `{ "scene", "item": <local id>, "field", "value", "kind" }`; `field` for a filter
reads `video_filters[1].path`. On apply, each one becomes a warning (`external_file`, `external_device`,
`external_address`) so the report dialog can ask the user to check them.

### Metadata

The library has no clock, and a template must be reproducible, so `from_scene` leaves `description`,
`author` and `created_at` empty. After the "Save scene as template" dialog, call
`ferrous_templates_set_meta_json(template, {"name","description","author","created_at"})` (each
optional; `created_at` from the shell's own clock) and save the result.

### Scene selection

`from_scene_json(collection, scene)`: `scene` is the scene's name; `#N` is the scene at index N; a plain
number is an index only if no scene has that name. A nested scene that is not in the collection, or a
loop of scenes nesting each other, is `E_VALIDATION` (a template that could not apply is not made).

## Validation (`ferrous_templates_validate_json`)

`{ "ok", "errors": [ { "path", "code", "message" } ], "warnings": [ same ] }`. Problems are data, even
text that is not JSON (`malformed_json`). Paths look like `scene.items[3].source.name` or
`nested_scenes[0].name`.

| Code | Meaning |
|---|---|
| `schema`, `missing`, `type`, `empty`, `too_long`, `too_many`, `control_char`, `name` | shape of the template and its text fields |
| `id`, `duplicate_id` | item ids are whole numbers from 1 and unique across the template |
| `duplicate_scene_name` | two scenes share a name (compared ignoring case) |
| `nested_outside` | a `Scene { name }` source names a scene the template does not carry |
| `nested_cycle` | a scene contains itself, directly or through others |
| `clone_outside` | a clone points at an id that is not in the template |
| `vertical_orphan` | a vertical placement names an item of another scene |
| warnings `count_mismatch`, `requires_mismatch`, `unused_nested_scene` | derived fields that do not match, a carried scene nothing nests |

## Apply (`ferrous_templates_apply_json`)

`{ "collection": <new collection>, "report": { ... } }`. The target is copied; nothing else in it
changes (its scenes, current scene, transition and counter stay, apart from `next_id`).

Options (all optional; `options_json` may be NULL or empty):

| Option | Default | |
|---|---|---|
| `scene_name` | the template scene's name | the name for the applied scene |
| `derive_name` | `true` | a taken name becomes `Name (2)`; `false` makes a collision `E_CONFLICT` |
| `make_current` | `false` | switch to the new scene |
| `supported_kinds` | every kind this library knows | the source kinds this build can run |

### Id policy

* Every source in the template gets a **new id**, counted up from
  `max(collection.next_id, highest id in the collection + 1)`. An id of the target is never reused, and
  the template's local ids never reach the collection. `next_id` is set to the next free number.
* Ids are handed out in file order (the scene, then its nested scenes; items bottom to top), so the same
  inputs always give the same bytes. Skipped items do not use an id.
* Every `Clone { source }` and every `vertical[].item_id` is rewritten to the new ids.

### Naming policy

* Scene names are compared **ignoring case**; the first free of `Name`, `Name (2)`, `Name (3)`... is used
  (the suffix goes on the whole name: `Alerts (2)` becomes `Alerts (2) (2)` if it must).
* The applied scene, and each nested scene, gets that treatment against the target's names *and* the
  names already given in this apply.
* Every nested `Scene { name }` is rewritten to the final name of the scene it points to. A template
  applied twice therefore gets `Main`, `Alerts (2)` then `Main (2)`, `Alerts (3)`, each pair wired to
  each other and nothing wired to the target's own `Alerts`.
* `report.renamed` lists every change: `{ "from", "to", "reason": "requested" | "collision" }`.

### Missing kinds

An item whose `source.kind` is not in `supported_kinds` (or is unknown to this library) is **skipped**
and its kind added to `missing_kinds`; so is any clone of a skipped item. Each is listed in `skipped`
(`scene`, `item`, `kind`, `reason`: `unsupported_kind` | `clone_original_unavailable`) and as a warning.
It is never kept as a half-working source.

### Report

`scene_index` and `scene_name` (the applied scene), `scenes_added`, `remapped_sources`
(`{ "scene", "name", "from", "to" }`; `from` is the template-local id), `renamed`, `missing_kinds`,
`skipped`, `warnings` (`{ "code", "message" }`: the skips and the `external_*` notices).

## Merge (`ferrous_templates_merge_json`)

Adds **every scene** of the source collection to the target (appended after the target's scenes).

* Every source gets a new id from the target's counter (same policy as apply); clones, including clones
  across scenes, and vertical placements follow. The source's `current`, transition and counter are
  not copied.
* Scene names are de-duplicated as in apply and nested references are rewritten to match.
* **The target's current scene stays current**: scenes are appended, so its index does not move
  (`report.current`, `report.current_scene`); an out-of-range value is clamped as the loader does.
* Conflict policy, option `conflict`:
  * `"rename"` (default): a scene whose name exists is added as `Name (2)`...
  * `"skip"`: it is left out (`skipped_scenes`: `{ "scene", "reason": "name_exists" }`). A scene that
    nests it keeps the plain name, which now means the target's own scene of that name. Clones of items
    in a skipped scene are skipped too (`clone_original_unavailable`).
* `supported_kinds` works as in apply. Report: `policy`, `scenes_added`, `merged`
  (`{ "from", "to", "index" }`), `skipped_scenes`, `renamed`, `remapped_sources`, `missing_kinds`,
  `skipped`, `current`, `current_scene`, `warnings`.

## The store

A folder of `<name>.ftemplate.json` files, **separate from settings and filter presets**:
`<settings folder>\templates` (`%APPDATA%\Ferrous Studio\templates`, or under `FERROUS_CONFIG_DIR`), or
the folder in `FERROUS_TEMPLATES_DIR`. Nothing is created until the first save.

* **Names** are 1 to 64 characters with no control characters or `<>:"/\|?*`, no leading or trailing
  space or dot, and not a Windows device name (`CON`, `NUL`, `COM1`...): `E_UNSAFE_NAME`. They are file
  names, so `..` or a path separator can never leave the folder. The store name is separate from the
  template's display `name`.
* **Case-insensitive duplicates** are rejected (`E_CONFLICT`): `overlay` cannot be saved beside
  `Overlay`. Saving the exact same name replaces it. `load` and `delete` find a name in any case.
* **Writes are atomic** (temporary file, flush, rename, as the settings do), bounded to 8 MiB per file
  and 1000 templates. Saved text is validated first and written in canonical order.
* **A damaged folder never breaks the list.** `list_json` returns every file; a bad one has
  `ok: false` and an `error`. `load` of one is `E_CORRUPT`; it can still be deleted.
* `import(path)` reads a template file (<= 8 MiB, validated) and stores it under a name made from its
  display name (unsafe characters become `_`); an existing name is `E_CONFLICT`. `export(path, name)`
  writes the template to `path` (the folder must exist; a folder as `path` is refused).

`list_json`: `{ "schema": "ferrous.templates.list/1", "dir", "templates": [ { "name", "ok", "title",
"description", "author", "created_at", "app_version", "source_count", "filter_count", "requires",
"bytes" } ] }`, sorted by name ignoring case.

## Qt recipe

**Save scene as template** (Scenes panel, scene context menu):

1. Read the collection JSON the shell already holds (the same text it saves) and call
   `ferrous_templates_from_scene_json(collection, "#<row index>")`.
2. Show the dialog: name (default the template's `name`), description, author. Show `requires` and
   `external` ("uses 2 files and a camera from this PC") and any `notes`.
3. `ferrous_templates_set_meta_json(template, {name, description, author, created_at: <now, ISO 8601>})`.
4. `ferrous_templates_save(storeName, template)`. `E_CONFLICT`/`E_UNSAFE_NAME` go back to the dialog.
   "Export..." calls `ferrous_templates_export(path, storeName)` instead.

**Add > From template** (Scenes panel add menu):

1. `ferrous_templates_list_json()` fills the picker (show `title`, `description`, counts; greyed rows for
   `ok: false` with their `error`). "Import..." uses `ferrous_templates_import(path)`.
2. On choosing one, `ferrous_templates_load(name)`; ask for the scene name (default the template's).
3. Call `ferrous_templates_apply_json(collection, template, {"scene_name": ..., "supported_kinds":
   [<what this build has>]})`. Apply `collection` through the normal path (`apply_settings_async` for
   the collection or the shell's own collection setter) and select `report.scene_index`.
4. **The report dialog** lists `missing_kinds` ("this template used X, which this build lacks; those
   sources were skipped"), `renamed`, and the `external_*` warnings so the user can fix paths and
   devices. Show it whenever any of them is non-empty.

**Merge collection** (Scene collection menu): pick the other collection file, call
`ferrous_templates_merge_json(current, other, {"conflict": "rename"})` (offer "skip" in the dialog),
apply the result, and show the same report dialog.

## What the Scenes panel still needs

The menu items and dialogs above; handing the library the live collection text; taking the result
through the collection setter and undo stack as one step; choosing `supported_kinds` from the build's
real source registry (the library's own list is `display_capture`, `dxgi_display_capture`,
`window_capture`, `game_capture`, `image`, `color`, `test_pattern`, `video_device`, `text`, `scene`,
`clone`, `browser`, `link_receiver`, `plugin`, `obs_plugin`, `application_audio`, `media`); the
`created_at` clock; and a way to repoint `external` paths and devices after an apply.

## Header and regeneration

`include/ferrous_templates.h` is generated and checked in:

```text
cd crates/ferrous-templates-ffi
cbindgen --config cbindgen.toml --crate ferrous-templates-ffi --output include/ferrous_templates.h
```

`tests/header.rs` compiles it as C11 and C++17 (`-Wall -Wextra -Wpedantic -Werror`), links the built
library and runs `tests/header/smoke.c` and `smoke.cpp` with `FERROUS_TEMPLATES_DIR` pointing at a
throwaway folder. On Windows run `crates\ferrous-templates-ffi\tests\header\check.bat` (MSVC).

## Packaging (`tools/package-qt.ps1`)

`tools/` is outside this task, so it is **not** changed here. To ship the DLL: add
`-p ferrous-templates-ffi` to the `cargo build --release ...` line, then follow the
`ferrous_tiktok_ffi.dll` pattern (assert `target\release\ferrous_templates_ffi.dll` exists, copy it into
the staging folder, assert it staged).

## Limits

Template 8 MiB; collection 64 MiB; options 64 KiB; scene selector 1 KiB; store name 64 characters;
scenes 10 000; sources 200 000; nested scenes in a template 256; store 1000 templates. JSON nested
deeper than serde_json's limit is `E_MALFORMED`, not a crash.

## Tests

`cargo test -p ferrous-templates-ffi` (36 unit tests + the header test): a scene with a nested scene, a
clone, filters and a non-identity transform round-trips through a template unchanged but for ids;
applying twice gives distinct ids and `Name (2)` names with correct nested references; no target id is
reused; missing kinds are reported and skipped (with their clones); merge remaps ids, keeps the current
scene and honours `skip`; validation catches a nested reference outside the template and the other
structural mistakes; the same input twice gives the same bytes; store CRUD, traversal and device names,
case-insensitive duplicates, corrupt and oversized files, import/export; oversized and null arguments;
hostile collections; a test that fails if `SourceConfig` gains or loses a variant; and every kind
written by apply loads as a real `SceneCollection`.
