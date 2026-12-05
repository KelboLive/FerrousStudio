# ferrous-scenecheck-ffi

The scene collection doctor. It validates a `SceneCollection` and applies only safe repairs, and only
the ones the caller names. It turns "my scene is broken" into a precise finding with a path, instead of
a screenshot.

Pure JSON in, JSON out: no engine, no rendering, no network, no clock. The one filesystem access is the
opt-in `check_paths` option (below). It builds and tests on Linux and Windows alike.

The collection is read as a JSON value, not as a typed `SceneCollection`. A typed parse would refuse the
very files this crate exists to diagnose (a NaN is saved as `null`, which the app cannot read back), and
would drop source kinds and filters this build does not know. `ferrous-core` is used for the display name
of a source kind (to fill an empty name) and, in the tests, to prove that a repaired file loads as a
real `SceneCollection`.

## Exports (`include/ferrous_scenecheck.h`)

| Function | Purpose |
| --- | --- |
| `ferrous_scenecheck_abi_version()` | `0x0001_0000`. The shell refuses a mismatch. |
| `ferrous_scenecheck_version_string()` | Static string; do not free. |
| `ferrous_scenecheck_last_error()` | Thread-local message of the last failure; do not free. |
| `ferrous_scenecheck_string_free(s)` | Frees any string this library returned. Null allowed. |
| `ferrous_scenecheck_json(collection, options, &out)` | Check: the findings. |
| `ferrous_scenecheck_fix_json(collection, finding_ids, options, &out)` | Repair: apply the named findings. |

Codes: `OK 0`, `E_INVALID -1` (null or blank collection, non-UTF-8, bad or unknown option, finding ids
that are not an array of strings), `E_MALFORMED -2` (not JSON, or no `scenes` list), `E_TOO_LARGE -7`,
`E_PANIC -8`. A problem *inside* a well-formed collection is a finding, never an error code.

Limits: collection 16 MiB, options 64 KiB, finding id list 1 MiB. Every export is wrapped in
`catch_unwind` and null-checked.

## Check

`ferrous_scenecheck_json(collection_json, options_json, &out)`; `options_json` may be null or blank (the
defaults), `null`, or an object:

| Option | Default | Meaning |
| --- | --- | --- |
| `supported_kinds` | `null` | Array of source kind tags (`"display_capture"`, `"scene"`, `"group"`, ...). Only when given, a source whose kind is not in it is a finding. `[]` means nothing is supported. Include `"group"`: a group is an item like any other, so leaving it out reports every group as unsupported. |
| `check_paths` | `false` | Stat the image, media-file and LUT paths. See the caveat below. |

Any other key is `E_INVALID`: a misspelt option that is silently ignored would switch a check off
without anyone noticing.

Result:

```json
{"ok":false,
 "findings":[{"id":"scene_name_duplicate@scenes[2].name","code":"scene_name_duplicate",
              "severity":"error","path":"scenes[2].name","message":"...",
              "fix":{"kind":"rename_scene","label":"Rename to \"A (2)\" (or the next free number)"}}],
 "counts":{"error":1,"warn":0,"info":0},"truncated":false}
```

* `ok` is true when there are no errors (warnings and info do not fail it).
* `id` is `code@path`: stable, unique, and the same for the same collection every time. A repair names
  findings by `id`.
* `path` addresses the thing that is wrong, in collection order: `current`, `scenes[1].name`,
  `scenes[1].items[3]`, `scenes[1].items[3].transform.scale_x`, `scenes[1].vertical[0]`,
  `scenes[1].items[2].video_filters[1].path`.
* `fix` is `null` when no repair exists, otherwise `{ kind, label }`, the repair and what it does.
* Findings come in collection order (`current` first, then each scene, its name, its items, its vertical
  placements). At most 10000 are listed; `truncated` says when the list was cut, and `counts` are always
  exact. Output is compact JSON with sorted keys and is deterministic.
* `fix` is available only for the findings the brief lists, below.

### The check table

| Code | Severity | Path | Repair (`fix.kind`) |
| --- | --- | --- | --- |
| `scene_name_duplicate` | error | `scenes[i].name` (the second and later) | `rename_scene` |
| `source_id_duplicate` | error | `scenes[i].items[j]` (the second and later) | none: ids are never changed |
| `item_name_duplicate` | warn | `scenes[i].items[j].name` (within one scene) | none |
| `scene_empty` | info | `scenes[i]` | none |
| `source_name_empty` | warn | `scenes[i].items[j].name` | `fill_source_name` |
| `source_kind_unsupported` | warn | `scenes[i].items[j]` (only with `supported_kinds`) | none |
| `nested_scene_missing` | error | `scenes[i].items[j]` | `remove_item` (destructive) |
| `scene_cycle` | error | `scenes[i].items[j]`, every nesting on the loop | none |
| `group_invalid` | error | `scenes` (the message names the scene, item and field) | none: the model refuses the edit that would create it |
| `transform_non_finite` | error | `...transform.<field>` | `reset_transform_value` |
| `transform_scale_zero` | error | `...transform.scale_x` or `scale_y` | `reset_transform_value` |
| `crop_exceeds_source` | warn | `...transform.crop` | none |
| `audio_tracks_out_of_range` | warn | `...items[j].audio_tracks` | `clamp_audio_tracks` |
| `audio_monitor_out_of_range` | warn | `...items[j].audio_monitor` | `clamp_audio_monitor` |
| `keep_running_hidden` | info | `scenes[i].items[j]` | none |
| `vertical_item_missing` | warn | `scenes[i].vertical[k]` | none: placements are never touched |
| `current_out_of_range` | warn | `current` | `clamp_current` |
| `path_missing` | warn | `...source.path`, `...source.input`, `...video_filters[k].path` (only with `check_paths`) | none |
| `collection_no_scenes` | error | `scenes` | none |
| `clone_source_missing` | warn | `scenes[i].items[j]` | none |
| `structure_invalid` | error | where the shape is wrong | none |

The last three are beyond the brief's list: a collection with no scenes, a Source Clone of an item that
does not exist, and a part of the file that is not the shape the app writes (a scene that is not an
object, an item with no whole-number id, a transform field that is text, a crop that is not four numbers).
The last lets the doctor report on a broken file and not crash or stay silent.

### Severity decisions

* **error**: the app cannot show it correctly, or the file is ambiguous. Duplicate scene names (a nested
  scene reaches only the first), duplicate ids (clones, vertical placements and hotkeys cannot tell the two
  apart), a nested scene that does not exist or that loops, a non-finite transform, a scale of 0 (the source
  has no size).
* **warn**: it works but is probably not what was meant, or it will be silently corrected: a duplicate item
  name, an empty name, an unsupported kind, a crop that leaves nothing, an audio value the mixer would
  clamp, a placement for an item that is not there, an out-of-range `current` (the app clamps it on load),
  a missing file.
* **info**: legal, and sometimes deliberate: an empty scene (a blank "BRB" placeholder), `keep_running` on a
  hidden item (it keeps using its source).

### Precision notes

* **Transform numbers.** `serde_json` writes a NaN or infinity as `null`, and the app then refuses the file.
  `null` and any number outside the `f32` range (which becomes infinite when read) are `transform_non_finite`.
  A negative scale is a flip and is fine; only 0 is `transform_scale_zero`.
* **Crop** is `[left, top, right, bottom]` in source pixels. A source's size is in the file only for a
  colour, a test pattern, a browser page and a capture device with a chosen resolution; for those, a crop
  with `left + right >= width` or `top + bottom >= height` is `crop_exceeds_source`. A display, window or
  image source has no recorded size, so its crop cannot be judged (see "What the collection does not have").
* **`audio_tracks`** is a bitmask of tracks 1 to 6 (bit 0 is track 1), so 1 to 63 is valid; 0 and anything
  over 63 is flagged.
* **Nested scenes** are matched by name; if two scenes share a name, the first wins (which is why the
  duplicate is an error). A cycle is found by strongly connected components, so a scene that nests itself,
  and a loop through any number of other scenes, are both found, and a chain of tens of thousands of scenes
  that does not loop is not mistaken for one.
* **`path_missing`** covers an image source's `path`, a media source's `input` unless it is a URL (contains
  `://`), and every `lut` video filter's `path`. An empty path is reported as empty.

### `check_paths`: the only filesystem access

With `check_paths` on, the library calls `std::fs::metadata` on each image, media-file and LUT path in the
collection. It does not open, read, write, create or follow anything else. Relative paths resolve against
the calling process's working directory, so the shell should check from the folder it resolves them against.
Off (the default) the library performs no filesystem access at all. A slow or disconnected network drive
can make the call slow; the shell should run it off the UI thread. A path that exists but cannot be
accessed is reported as missing.

### What the collection does not have

The brief asks for some checks that need fields the collection does not carry; they are reported, not
invented:

* **Canvas size.** Neither the collection, a scene nor a vertical placement records a canvas width or
  height (it lives in settings), so "canvas size <= 0" cannot be checked here.
* **Browser cache path.** A browser source has `url`, `width`, `height`, `fps` and `css`; there is no cache
  path to check.
* **Capture source sizes.** Display, window and game captures, images and media have no size in the file,
  so crops of those are not judged.
* **Vertical placements' transforms** are checked for a missing item only; their numbers are not (a
  placement is never repaired).

## Repair

`ferrous_scenecheck_fix_json(collection_json, finding_ids_json, options_json, &out)`.
`finding_ids_json` is a JSON array of finding `id`s. Pass the same `options_json` as for the check, so the
ids match (a `source_kind_unsupported` finding, for instance, exists only with `supported_kinds`).

Result: `{ "collection", "applied": [ { "id", "kind", "path", "detail" } ], "skipped": [ { "id", "reason" } ] }`.

### The repair contract

1. **Opt-in.** Only findings named in `finding_ids` are touched. There is no "fix everything": a caller
   that wants that must list every id itself, and the Qt shell must not. Naming nothing changes nothing.
2. **Id-preserving.** No scene item `id` is ever read for modification, written, reassigned or compacted,
   and `next_id` is untouched. Vertical placements, clones, templates and hotkeys all refer to ids.
3. **Narrow.** Exactly these edits exist, and nothing else:

| `kind` | What it does |
| --- | --- |
| `rename_scene` | The scene's name becomes `Name (2)`, or the next number not used by any scene. |
| `fill_source_name` | An empty or missing name becomes the kind's display name (`Display Capture`, `Color`, ...); an unknown kind uses its tag as words (`obs_plugin` becomes `Obs plugin`). |
| `clamp_audio_tracks` | Keeps the valid bits of the mask (tracks 1 to 6): `value & 63`, and track 1 if none are left. Not a numeric clamp: clamping 64 to 63 would route the source to every track. |
| `clamp_audio_monitor` | Limits the value to 0..=2 (a value that is not a whole number becomes 0). |
| `reset_transform_value` | Sets the one named transform field to its identity value (`x`, `y`, `rotation` to 0; `scale_x`, `scale_y`, `opacity` to 1). Other fields of the transform are not touched. |
| `clamp_current` | `current` becomes 0. |
| `remove_item` | Removes the source that nests a scene that does not exist. **Destructive**: the source and its settings are gone. Only when its finding is named; only that source. |

   Filters (`video_filters`, `audio_filters`) and vertical placements are never touched; no other source
   is deleted; no repair changes a scene's items, order or any other field.
4. **Skips are explained.** An id that is not a finding in this collection ("already fixed, or it was never
   reported"), a finding with no repair ("this finding has no automatic repair"), or an id named twice
   ("named more than once") appears in `skipped` with a `reason`, and nothing else happens for it.
5. **Idempotent.** After applying every finding that has a `fix`, a new check has no findings with a `fix`
   left (tested), and applying the same ids again applies nothing. What stays is what no repair may touch:
   duplicate ids, cycles, duplicate item names, a vertical placement for a missing item, an oversized
   crop, an empty scene, `keep_running` on a hidden item.
6. **The result is the same collection**, as compact JSON with sorted keys (whitespace and key order are not
   preserved; values are). A source kind or filter this build does not know passes through unchanged. The
   repaired file loads as a real `SceneCollection` (tested, including a NaN saved as `null`).

Repairs apply in the order named, except removals, which run last and from the highest index down so that
removing one source cannot shift another named removal. `applied` is reported in the order the ids were
given.

Side effects to expect, all shown by a new check: removing a nested-scene source leaves any vertical
placement or clone that referred to it dangling (`vertical_item_missing`, `clone_source_missing`), because
those are never edited; and filling a name can make it equal to another item's (`item_name_duplicate`).
Neither has a repair, by design.

## Qt recipe

1. **Run the doctor** after an OBS import, after a template is applied or a collection is merged, and at
   startup after the collection loads. Pass `supported_kinds` (the kinds this build can run) so a
   collection from a newer build is flagged, and leave `check_paths` off for the startup check; turn it on
   for the explicit "Check collection" command, off the UI thread.
2. **Show findings**, grouped by severity (errors first), each with its message and path; jump to the scene
   or item the path names. A finding with a `fix` gets a button labelled with `fix.label`.
3. **Never auto-fix.** A button applies exactly the one finding, by calling `fix_json` with `[id]`, then
   swaps in the returned `collection`, re-runs the check, and shows what `applied` and `skipped` said. A
   `remove_item` button needs its own confirmation that says the source will be deleted. Do not add a
   "fix all".
4. Save a backup (the app already keeps `.json.bak`) before the first repair of a session, and never write
   a repaired collection without the user having pressed a button.
5. A finding id is `code@path`; if the shell holds ids across a repair, re-run the check first, because
   paths can shift after a removal.

## Header and tests

Regenerate the header (from this crate's directory):

```
cbindgen --config cbindgen.toml --crate ferrous-scenecheck-ffi --output include/ferrous_scenecheck.h
```

From the workspace root:

```
cargo test   -p ferrous-scenecheck-ffi
cargo clippy -p ferrous-scenecheck-ffi --all-targets -- -D warnings
cargo fmt    -p ferrous-scenecheck-ffi -- --check
```

`tests/header.rs` compiles `tests/header/smoke.c` as C11 and `smoke.cpp` as C++17
(`-Wall -Wextra -Wpedantic -Werror`), links the library and runs them; both print `smoke test ok`. On
Windows run `tests\header\check.bat` from a Developer Command Prompt.

## Packaging note

The crate builds `ferrous_scenecheck_ffi.dll`. To ship it, the Qt packaging script needs
`-p ferrous-scenecheck-ffi` in its cargo build line and the DLL copied and asserted next to the others.
This change does not touch `tools/`.
