# ferrous-migrate-ffi

Discovery and conversion of an existing **egui** profile into what the **Qt** shell can apply.
C ABI (`cdylib` + `staticlib` + `rlib`), header `include/ferrous_migrate.h`.

No engine, no network, no Win32; it builds and tests on Linux. It depends on `ferrous-core` only for the
`Settings` and `SceneCollection` types, so every output is checked against the real current shapes.

## The no-write guarantee

Nothing in this crate writes, creates, renames or deletes a file or folder. It never calls
`ferrous_core::paths::config_dir()` or `Library::open` (both create folders and move legacy files). The config
folder is resolved the same way core does (`FERROUS_CONFIG_DIR`, else `<config dir>/Ferrous Studio`) without
creating it. A test snapshots the folder (names, mtimes, bytes) before and after every call.

Each legacy file is read once, bounded to **32 MiB**, and must be UTF-8 (a BOM is stripped). Non-regular files
are refused. Absent files are a normal result in discovery and the plan, and `E_NOT_FOUND` only for a direct
conversion of a file that is not there.

## Exports

| function | returns |
| --- | --- |
| `ferrous_migrate_abi_version()` | `0x10000` |
| `ferrous_migrate_version_string()` | static string |
| `ferrous_migrate_last_error()` | thread-local message; **not** cleared by success |
| `ferrous_migrate_string_free(s)` | frees any string this library returned |
| `ferrous_migrate_discover_json(&out)` | `ferrous.migrate.discovery/1` |
| `ferrous_migrate_plan_json(settings_path, collection_path, &out)` | `ferrous.migrate.plan/1` (null/empty path = the active one) |
| `ferrous_migrate_settings_json(path, &out)` | `ferrous.migrate.settings/1`: `{settings, report, legacy}` |
| `ferrous_migrate_collection_json(path, &out)` | `ferrous.migrate.collection/1`: `{collection, report}` |
| `ferrous_migrate_layout_json(path, &out)` | `ferrous.layout.plan/1` (a profile JSON, or a bare RON file) |

Codes: `0` OK, `-1` invalid argument, `-2` not found, `-4` I/O, `-5` corrupt (not JSON / not UTF-8 / hopeless),
`-6` newer than this build knows, `-7` file over 32 MiB, `-8` panic caught. Every call is wrapped in
`catch_unwind`; on failure `*out` is set to null.

## Discovery

`discover_json` lists, for the active profile/collection and for every `profiles/*.json` and
`collections/*.json` (plus the pre-profile `settings.json` / `scenes.json`, role `preprofile`): `name`, `path`,
`size`, `modified` (RFC 3339), `parse` = `"ok" | "invalid" | "missing"` with a `detail`, and for settings a
`layout` state for the embedded dock layout. `config_dir_exists:false` with empty lists is a normal answer.

## The plan (feeds the consent dialog)

`plan_json` converts in memory and summarises. Nothing is applied. Top level:

- `plan_id`: fingerprint of the inputs; changes when a legacy file changes. Store it as the "migrated from" marker.
- `can_apply`, `blocking[]` (`{code, message}`, e.g. `newer_version`, `corrupt`), `nothing_to_migrate`,
  `requires_consent` (always true), `writes_anything` (always false), `warnings[]`.
- `settings`: `state`, `path`, `bytes`, `fingerprint`, `legacy_version` (`layout_rev`, `current_layout_rev`, note),
  `will_default[]` (fields that gain a default), `will_drop[]` (unknown fields, by path), `invalid[]` (wrong type,
  reset to the default), `adjusted[]` (clamped/migrated by `sanitize()`), `converted[]`.
- `collection`: same, plus `skipped_sources[]` (`{id, name, kind, scene, reason}`).
- `counts`: `scenes, sources, destinations, hotkeys, links, video_filters, audio_filters, recording_presets, soundboard_pads, custom_docks, saved_layouts`.
- `layout`: `state`, `docks_mapped[]` (`{id, title, state, group}`), `docks_default_place[]`, `docks_closed[]`,
  `floating_windows`, `simple_mode`, `has_advanced_layout`, `applied_migrations[]`, `cannot_carry_over[]`, `warnings[]`.
- `secrets[]`: `{file, path, value:"redacted"}` for stream key, destination keys, remote password, Link PINs.
  **No secret value appears anywhere in the plan or any report**; a test scans for every fixture secret.

## Conversions

- **Settings.** The legacy file has no schema version; `ui.layout_rev` (known max 2) is the only counter. A file with
  a higher `layout_rev` is refused (`-6`, "created by a newer Ferrous Studio"). Otherwise conversion is field by field,
  not all-or-nothing: unknown fields are dropped and listed by path, missing fields take the current defaults,
  wrong-typed values (or list items missing required fields) are reset to the default and listed, `sanitize()` runs,
  and the old `ui.reduce_motion` folds into `ui.motion`. Secrets are in the returned `settings` (they are the data
  to apply); reports and the plan carry only paths.
  `Settings::schema_version` is carried through and the same `Settings::migrate` step the egui shell runs is applied:
  a profile without the marker (v0) gains the v1 defaults (GPU preview on, a 30 fps preview cap) and a v1 profile
  gains the v2 `output` mode derived from what the old profile actually did - `both` when it had a vertical canvas
  **and** `record.vertical_too`, otherwise `landscape`. What moved is listed in `report.migrated` for the consent
  dialog; a document from a **newer** schema is refused (`-6`, naming the version) instead of dropping the fields
  this build does not know.
- **Collection.** Source ids are preserved; `next_id` and `current` are repaired if out of range. Unsupported kinds,
  malformed items and clones of skipped sources are **flagged and skipped**, as the OBS importer does, never silently.
  Warnings cover duplicate ids, scene sources pointing at missing scenes, and nested-scene cycles.
- **Layout.** `ferrous.layout.plan/1`, below.

## Layout plan and dock mapping

Keyed by the stable dock ids from `docs/QT-UI-INVENTORY.md` (egui id = KDDW panel id).

| egui dock | panel id | QML component | title |
| --- | --- | --- | --- |
| `Preview` | `preview` | `PreviewDock` | Preview |
| `Vertical` | `vertical` | `VerticalCanvasDock` | Vertical Canvas |
| `Scenes` | `scenes` | `ScenesDock` | Scenes |
| `Sources` | `sources` | `SourcesDock` | Sources |
| `Controls` | `controls` | `ControlsDock` | Controls |
| `Mixer` | `mixer` | `MixerDock` | Audio Mixer |
| `Properties` | `properties` | `PropertiesDock` | Properties |
| `Stats` | `stats` | `StatsDock` | Stats |
| `Performance` | `performance` | `PerformanceDock` | Performance Monitor |
| `TikTok` | `tiktok` | `TikTokDock` | TikTok LIVE |
| `TikTokChat` | `tiktok-chat` | `TikTokChatDock` | TikTok LIVE Chat |
| `Soundboard` | `soundboard` | `SoundboardDock` | Soundboard |
| `Custom(n)` | `custom-n` | `BrowserDock` | the custom dock's name |

The plan has `main` (a tree of `split {dir, children:[{share, node}]}` and `tabs {tabs[], active}` nodes; shares
sum to 1), `floating[]` (`{rect:{x,y,w,h}, tree}`), `docks[]` (every known dock with `state` =
`docked | floating | closed`, `group`, `tab_index`, `active`), `simple_mode`, `saved[]` (the user's named layouts,
each a plan), `lock_layout`, `defaults_used`, `applied_migrations[]`, `warnings[]` and `limits[]`.

Both the current format and the old binary-heap `Horizontal/Vertical` format are read. The egui layout revisions
are applied as the egui shell does (rev 1 closes Properties; rev 2 turns Simple mode off when an arranged layout
exists; a layout with no canvas gets the Preview back). **An unparseable or unknown layout returns the documented
default arrangement with a warning**, never an error. A profile with no layout uses the preset (Simple preset in
Simple mode) and the old `ui.docks` Docked/Floating/Hidden flags.

**Cannot be carried over** (also emitted as `limits[]`): tab reordering after load (KDDW has no API; tabs are added
in the saved order), side bars / collapsed groups (open normally), exact split sizes (KDDW may adjust to minimums),
egui points → device pixels for floating rectangles (the shell converts and keeps them on a screen), focus, scroll
offsets and egui's cached rectangles. Unknown dock names and custom docks missing from the profile are dropped with
a warning.

## Deliberately dropped

Unknown fields (written by a newer or experimental build, or a field the current `Settings` cannot represent: reported,
not added to core), the `Properties` dock in rev-0 layouts, per-source `Plugin`/`ObsPlugin` settings stay opaque
(copied as is), unsupported source kinds, and malformed items. Everything dropped is listed by path; nothing is dropped silently.

## Idempotent and opt-in

The same legacy bytes always give the same output bytes (no clocks, no random ids, sorted lists, FNV-1a
fingerprints). Feeding an output back in gives an identical document and an empty report. The migration is a one-time
consent, not a sync: **this crate keeps no state**, so the shell must never run it against an existing Qt profile.

## Qt first-run recipe

1. On first launch, if a Qt profile already exists (or the "migration done" marker is set), stop. Never overwrite a Qt profile.
2. `discover_json`. Nothing found, or every `parse` is `missing`: stop and do not ask.
3. `plan_json`. If `can_apply` is false, show `blocking[]` and offer "Start fresh". Otherwise show the plan
   (counts, `will_drop`, `skipped_sources`, `docks_default_place`, `warnings`, secrets as "redacted") with Migrate / Start fresh.
4. On consent: `settings_json` then apply via `ferrous_engine_apply_settings_async`; `collection_json` then apply via
   `ferrous_engine_set_collection`; `layout_json` and build the KDDW layout from the plan.
5. Persist the marker (`plan_id` and the two fingerprints) in the Qt profile, so it never runs twice, whichever answer
   the user gave. Free every string with `ferrous_migrate_string_free`, and treat the settings/collection strings as
   secrets (do not log them).

Ship `ferrous_migrate_ffi.dll` alongside the other FFI libraries (stage it in `tools/package-qt.ps1`).

## Header

```
cd crates/ferrous-migrate-ffi
cbindgen --config cbindgen.toml --crate ferrous-migrate-ffi --output include/ferrous_migrate.h
```

`tests/header.rs` (unix) compiles `smoke.c` as C11 and `smoke.cpp` as C++17 with `-Wall -Wextra -Wpedantic -Werror` and
runs them; `tests/header/check.bat` does the same with MSVC.

## Tests

```
cargo test -p ferrous-migrate-ffi
cargo clippy -p ferrous-migrate-ffi --all-targets
cargo fmt -p ferrous-migrate-ffi -- --check
```

Fixtures in `tests/fixtures/`: realistic, missing-keys, unknown-and-wrong-types, newer-version and corrupt settings;
a nested collection with an unsupported source, a malformed item, a clone chain and a missing scene target;
layouts with tabs and a floating dock, the old heap format and garbage. Non-UTF-8, oversize and missing files are built in the tests.
