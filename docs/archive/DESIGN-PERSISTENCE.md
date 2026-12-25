# Design: persistence for the Qt shell

**Status:** design note, no code changed. Written against `ui/modern-shell` HEAD `317bc9f`. Line
numbers are from this tree; the symbol names in each sentence are the stable anchor if a line moves.
**Scope:** how the Qt shell saves and loads settings (including hotkeys and audio/video devices) and
the scene collection (scenes, sources, filters, transforms). It inventories the classic profile
store, the migrator and the current FFI, picks a coexistence model, defines the load/save/crash
lifecycle, and gives acceptance tests and effort.
**Read with:** [`PARITY-MATRIX.md`](PARITY-MATRIX.md) P0 items U-02 and S-19,
`QT-ENGINE-ABI.md` (removed with the Qt shell), [`USER-GUIDE.md`](../USER-GUIDE.md) §1 and §7,
[`GPU-BUDGET.md`](../GPU-BUDGET.md) (no GPU pass is added by this design).

**Decision in one line:** the Qt shell gets its own profile store under the shell's existing
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell` folder, seeded once by the migration wizard; it never
writes the classic profile/collection store under `%APPDATA%\Ferrous Studio` (the shared preset
files are the only exception). The settings/scene documents and their apply/read exports are
complete. **The one FFI gap found here - recording a live audio-device switch in the settings document - is fixed** (`ferrous_audio_set_device` now writes the snapshot on success)
(§6.4). Effort: **36-54 agent-hours** for the shell, plus **2-4** for the FFI device fix if it is not
already in flight.

---

## 1. Inventory (verified in this tree)

### 1.1 The classic (egui) profile store

The layout is documented at `crates/ferrous-core/src/library.rs:1-8` and implemented by `Library`:

| Path under `%APPDATA%\Ferrous Studio` | Meaning |
|---|---|
| `profiles/<name>.json` | one `Settings` document per profile |
| `collections/<name>.json` | one `SceneCollection` document per collection |
| `active.json` | `{ "profile": "...", "collection": "..." }` |
| `*.json.bak` | the previous version of a settings/collection file |
| `*.json.bad` | a copy of a file that failed to load |

- The root is `dirs::config_dir()/Ferrous Studio`; `FERROUS_CONFIG_DIR` overrides it and is created
  on first use (`crates/ferrous-core/src/paths.rs:4`, `:8-21`).
- `Library::open` creates `profiles/` and `collections/` and migrates the pre-profile
  `settings.json`/`scenes.json` into `Default` (`library.rs:56-86`).
- `active.json` defaults to `Default`/`Default`; a missing or invalid file silently falls back to
  that default (`library.rs:16-29`, `:125-130`). `set_active` writes atomically with no backup
  (`library.rs:132-139`).
- Profile load is `Settings::load_or_default` (`library.rs:141-143`; `settings.rs:950-977`): a bad
  file tries `<name>.json.bak` first, then defaults; either way the bad file is copied to
  `<name>.json.bad` so the next save cannot destroy it.
- Profile save is `Settings::save` (`library.rs:145-147`; `settings.rs:1031-1034`), which uses
  `paths::write_atomic(path, json, Some("json.bak"))`.
- Collection load is `SceneCollection::load`; on error `Library::load_collection` copies the file to
  `<name>.json.bad` and returns `SceneCollection::default()` (`library.rs:149-168`;
  `scene.rs:1366-1384`). Collection save is `SceneCollection::save`, atomic with `.json.bak`
  (`library.rs:170-172`; `scene.rs:1386-1391`).
- `write_atomic` writes `<file>.tmp`, calls `sync_all()`, optionally copies the old file to `.bak`,
  then renames over the original; a failure removes the temp and leaves the original
  (`paths.rs:23-54`).
- The egui lifecycle: `FerrousApp::new` loads the active profile and collection before starting the
  engine with them (`app/src/app/mod.rs:650`); scenes are saved after 2 s of changes
  (`app/src/app/mod.rs:1131`, called from `:910`); settings are saved by autosave and on exit
  (`app/src/app/mod.rs:4397`, `:7185-7200`); a final scenes/settings save runs in `Drop`
  (`app/src/app/mod.rs:4710`).
- **No inter-process lock and no conflict detection.** `Library` only does atomic replace
  (`library.rs:132-139`, `:145-172`); nothing compares a file fingerprint or takes a lock. Verified
  by reading `library.rs:56-212` and `app/src/app/mod.rs:1131`; a grep of `ui-qt` for
  `QLockFile`/`CreateMutex` finds none.

### 1.2 What `ferrous-migrate-ffi` reads

The migrator is deliberately read-only: it does not call `ferrous_core::paths::config_dir()` or
`Library::open`, so it never creates folders or moves legacy files
(`crates/ferrous-migrate-ffi/src/io.rs:3-6`).

- It resolves the same root (`%APPDATA%\Ferrous Studio`, or `FERROUS_CONFIG_DIR`) without creating it
  (`io.rs:21-27`).
- It reads `active.json` exactly as `Library::active` does: missing → `Default`/`Default` with state
  `missing`, unreadable/invalid → the same defaults with state `invalid` (`io.rs:139-150`).
- It lists `profiles/*.json` and `collections/*.json`, flags the entry matching the active name, and
  appends the pre-profile `settings.json`/`scenes.json` as `preprofile` entries when present
  (`io.rs:164-218`).
- For a null/empty path, it picks the active file, else the legacy file
  (`io.rs:220-245`; `lib.rs:66`; `plan.rs:134`, `:152`, `:200-201`).
- Discovery reports the active pair and its parse state (`plan.rs:62-64`, `:121`); conversion returns
  the full typed `{ "settings": ... }` or `{ "collection": ..., "report": ... }`
  (`crates/ferrous-migrate-ffi/src/lib.rs:174-215`).
- The plan lists `will_drop` for settings and collection fields the typed model cannot carry, and
  `skipped_sources` for source kinds it cannot map (`plan.rs:233`, `:293-295`). The Qt dialog shows
  these lists **before** the user confirms (`migratebridge.cpp:630-664`). This is the existing
  "don't drop silently" precedent.
- A settings profile newer than the converter is refused, not guessed: the only revision counter a
  profile carries is `ui.layout_rev` (`settings.rs:21-24`), and a value above 2 returns
  `FERROUS_MIGRATE_E_VERSION` (`settings.rs:83-91`); the plan reports it as `newer_version`
  (`plan.rs:261-262`). `SceneCollection` has no equivalent counter.

### 1.3 What the FFI exposes today

| Export | Effect | Evidence |
|---|---|---|
| `ferrous_engine_settings_json` | serialises the engine's authoritative `Settings` (including `hotkeys`, `audio.*_device`, `ui.*`) | `crates/ferrous-ffi/src/engine.rs:705-761`; `settings.rs:584-616` |
| `ferrous_engine_apply_settings` | applies a whole settings document synchronously | `ferrous.h:803`; `engine.rs:509-534` |
| `ferrous_engine_apply_settings_async` | parses now, applies on the worker, reports `FERROUS_EV_SETTINGS_APPLIED` / `..._FAILED` | `ferrous.h:820`; `engine.rs:560` |
| `ferrous_engine_collection_json` | serialises the FFI's authoritative `SceneCollection` | `engine.rs:739-761` |
| `ferrous_engine_set_collection` | replaces the collection from whole-document JSON; parses and validates before publishing | `ferrous.h:838`; `engine.rs:632-667` |
| `ferrous_audio_set_device` | switches Desktop Audio / Mic-Aux **live** and records the successful choice in `audio.desktop_device`/`audio.mic_device`, so persisting after a switch keeps it; a failed switch leaves the snapshot untouched |
| `ferrous_scene_save` | **deliberately unsupported**: returns `FERROUS_E_UNSUPPORTED` because the handle owns no file path; tells the shell to write `ferrous_engine_collection_json` atomically | `scenes.rs:438-462`; `ferrous.h:1305-1314` |

The engine always starts from `Settings::default()` and `SceneCollection::default()`; the FFI
explicitly leaves profile reading to the shell (`engine.rs:247-250`, `:367-383`, `:392`). There
is no create-with-settings export. That is a startup-order cost, not a correctness gap.

### 1.4 What the Qt shell does today

- `EngineBridge` probes and starts the engine in its constructor, before QML loads
  (`enginebridge.cpp:156`; `main.cpp:183`).
- `prepareSettingsDocument` reads `ferrous_engine_settings_json` (which, right after start, is the
  defaults) and writes a diagnostic copy to
  `%TEMP%\ferrous-qt-shell-settings.json` with `QFile` + `Truncate`
  (`enginebridge.cpp:1507-1554`, path at `:1541-1542`). That is the only write of the **live**
  settings document; there is no load and no save on exit.
- `EngineBridge::saveCollectionTo` can write a collection atomically with `QSaveFile`
  (`enginebridge.cpp:2286-2321`), but the normal shell never calls it: the only caller is the
  `--verify` harness (`Main.qml:1575`).
- On `ENGINE_STARTED` the bridge applies settings, and on `SETTINGS_APPLIED` it calls
  `applyDefaultCollection()` (`enginebridge.cpp:2408-2420`); the sync fallback does the same at
  `:1498`. Every scene/source mutation goes through `enqueueMutation`/`processMutations`
  (`enginebridge.cpp:1984-2049`), and whole-document replacement goes through `setCollectionJson`
  (`:1732-1803`); neither writes a profile.
- `ConfigBridge` edits the **live engine document** and applies it (`configbridge.cpp:555-596`,
  `:865-925`); it saves no profile (its preset store is the separate `settings-presets.json`). It
  refreshes its view from `settingsJson()` whenever the engine is ready (`configbridge.cpp:754-800`,
  `:927-933`), so persisted startup settings will appear with no change to the bridge.
- `MigrateBridge` reads the classic files through the migrate DLL (`migratebridge.cpp:820-850`),
  applies the converted settings/collection to the engine (`:1025-1078`), and records the answer in
  the shell's `QSettings` (`migratebridge.cpp:316-371`). It writes no profile.
- The Qt shell already owns a per-shell AppData folder from
  `QStandardPaths::AppDataLocation` (org `Ferrous`, app `Ferrous Studio Qt Shell`,
  `main.cpp:109-112`): `dock-layout.json` (`main.cpp:254-256`), `tiktok.json` (`:307-308`),
  `vst3-state.json` (`:349-350`), the WebView2 profile (`:279-280`). `USER-GUIDE.md:717-721` documents
  that folder. The classic store is a **different** folder (`%APPDATA%\Ferrous Studio`).
- Dock layout is already saved on `aboutToQuit` (`main.cpp:642-645`); that is the precedent for the
  profile flush.
- `HotkeysBridge` reads `settings.hotkeys` from the live engine document
  (`hotkeysbridge.cpp:1083-1112`); with persisted settings they will survive, but the bridge itself
  stores nothing.

### 1.5 Verified negatives

- **No document version.** `SceneCollection` is `{ scenes, current, next_id, transition }` with no
  `schema` or `version` field (`scene.rs:1011-1022`). `Settings` has no top-level version either
  (`settings.rs:584-616`); its only revision counter is `ui.layout_rev`, which describes the dock
  layout and is capped at 2 by the migrator (`crates/ferrous-migrate-ffi/src/settings.rs:21-24`,
  `:83-91`). There is no `SceneCollection` versioning to reuse today.
- **Unknown fields are lossy.** Neither struct uses `deny_unknown_fields` or a catch-all
  `#[serde(flatten)]` at the collection/settings level (`scene.rs:1011-1022`,
  `settings.rs:584-616`). Serde's default is to ignore unknown fields, and both read paths go through
  the typed model (`engine.rs:648`, `:750-756`), so a newer field is already gone before the shell
  sees the document. The shell cannot recover it from the FFI; §5 defines what it can do.
- **No single-instance guard.** No `QLockFile`, `CreateMutex` or instance check exists in `ui-qt`
  (grep in this tree). Two Qt shells can run and write the same store.
- **A live device switch is not in the settings snapshot.** `ferrous_audio_set_device` opens the new
device and now records the successful choice in the settings snapshot (the gap this note first found is fixed: `audio.rs` calls `record_selected_device` only on success).
  a switch to it (`mixerbridge.cpp:926` → `enginebridge.cpp:1269`) and never patches
  `Settings.audio.*_device`. So `ferrous_engine_settings_json` still reports the old device after a
  switch, and persisting that document would silently revert the user's choice on restart. This is
  the one FFI gap in §6.4.
- **No normal profile persistence** *(historical: the store shipped — see KNOWN-ISSUES F-09; this
  paragraph records the pre-store state that U-02/S-19 described)*. The only artifact of the engine
  settings document was the `%TEMP%` diagnostic above; scenes existed only in the engine.

---

## 2. Coexistence: a Qt-owned store, not a shared one

**Decision: separate stores.** The Qt shell keeps `profiles/`, `collections/` and `active.json` in
its own `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` folder. It never writes the classic
**profile/collection** files (`%APPDATA%\Ferrous Studio\profiles`, `collections`, `active.json`).
The shared preset stores (`settings-presets.json`, `filter-presets.json`) are the deliberate
exception and stay where they are. The first-run migration seeds the Qt store once from the classic
active profile/collection; re-running the migration is the explicit re-sync path.

Why not share the egui store:

1. **egui has no cooperation point.** It saves after a 2 s debounce (`app/src/app/mod.rs:1131`) and on `Drop`
   (`:7417-7424`) with an atomic replace but no lock, no fingerprint and no `active.json` guard
   (`library.rs:132-139`, `:145-172`). A second writer cannot make that safe from the Qt side; the
   only safe fix would be an egui-side lock/compare-and-swap, which is outside this task and would
   have to ship in both shells.
2. **Silent loss is the failure mode.** Sharing `active.json` plus a collection file means whichever
   shell exits last replaces the other's scenes; a user running both to compare them would lose
   work without a warning. A last-writer-wins *warning* is not implementable because egui does not
   read a lock file.
3. **The separation matches what already ships.** The shell's other state is already in its own
   AppData folder (`main.cpp:254-256`, `:307-308`, `:349-350`), and `USER-GUIDE.md:118` already says
   the only files the two shells share are the preset stores. The classic store stays exactly as the
   egui shell left it, so opening egui afterwards works by construction.
4. **The migration is the bridge.** The wizard already resolves the classic active pair
   (`migratebridge.cpp:517-520`), shows the `will_drop` report and asks before replacing anything
   (`:630-664`, `:773-799`). Seeding a separate store loses nothing that the wizard did not already
   disclose.

Consequences, stated plainly:

- Changes made in egui **after** the import are not seen by Qt until the user runs
  *Settings → Migrate from the classic app* again; changes made in Qt are never seen by egui. That is
  the price of not having a shared lock protocol.
- Both shells can run at the same time. The profile stores do not overlap. The one residual shared
  surface is the preset stores (`settings-presets.json`, `filter-presets.json`,
  `USER-GUIDE.md:727-728`); they are atomically written (`crates/ferrous-config-ffi/src/presets.rs:1-10`)
  but have no cross-process lock, so concurrent preset edits are still last-writer-wins. That is
  pre-existing and out of scope here.
- User-data removal: the **egui** uninstaller's "remove user data" step deletes all of
  `%APPDATA%\Ferrous` (`USER-GUIDE.md:63`), which includes the Qt shell's
  `Ferrous Studio Qt Shell` folder and therefore the Qt profile store. The Qt uninstaller removes
  only its own program files and the boxes ticked; its presets box is the shared preset store
  (`USER-GUIDE.md:63-67`). So the Qt store inherits the current removal story, but removing the egui
  user data also removes the Qt profiles — worth stating in the uninstaller text.

### 2.1 Path resolution

```
root = FERROUS_QT_PROFILE_DIR                       (test / portable override, if set)
     | <verifyDir>/profile                          (only for --verify/--verify-restore/--bench)
     | QStandardPaths::writableLocation(AppDataLocation)
       = %APPDATA%\Ferrous\Ferrous Studio Qt Shell  (normal)
```

- `FERROUS_CONFIG_DIR` is **not** used for the Qt store: it belongs to the classic store and the
  config service (presets), and verify runs set it to `<verifyDir>/config` (`main.cpp:380-384`).
  Keeping them separate is what makes the model safe.
- `FERROUS_QT_PROFILE_DIR` is set in `main` immediately after `verifyDir` is resolved
  (`main.cpp:150-159`), i.e. **before** `EngineBridge` is constructed at `:183`, so the constructor
  can open the store. The env var wins if both it and the verify path are set.
- Inside the root: `profiles/<name>.json`, `collections/<name>.json`, `active.json`,
  `profile-state.json` (manifest), `qt-shell.lock` (lock file). Names are file stems and are
  sanitised with the same rules as `library::sanitize` (`library.rs:36-54`); an empty/invalid name
  falls back to `Default`. The active pair uses the same `{profile, collection}` shape as
  `library::Active` (`library.rs:16-20`), so a future tool can copy files between stores.

What lands where:

| State | File / field | Evidence |
|---|---|---|
| Scenes, sources, filters, transforms, transition, live scene | `collections/<name>.json` → `SceneCollection` (`scenes[].items[]`, `video_filters`, `audio_filters`, `current`, `transition`) | `scene.rs:579-600`, `:793`, `:1011-1022` |
| Video/stream/record/replay settings, UI, destinations, links, soundboard, recording presets | `profiles/<name>.json` → `Settings` | `settings.rs:584-616` |
| Hotkeys | `Settings.hotkeys` | `settings.rs:597`; `hotkeysbridge.cpp:1111-1112` |
| Audio devices (desktop, mic, monitor, extra inputs) | `Settings.audio` | `settings.rs:302-347`; the live-switch gap is §6.4 |
| Active profile/collection | `active.json` | `library.rs:16-29`, `:125-139` |

---

## 3. Lifecycle

### 3.1 Load at start

`ProfileStore` is constructed and opened **before** `EngineBridge::probe()` (the bridge will own it;
§6). It reads, in order:

1. **Lock.** Create the root, then `QLockFile(root/qt-shell.lock).tryLock(0)`. Failure means another
   Qt shell owns the store: open read-only, keep loading, and report once ("Another Ferrous Qt
   window has the profile open; changes will not be saved"). The lock is not held against egui
   (different root).
2. **Manifest.** `profile-state.json` is shell metadata, not a profile document:
   ```json
   {
     "store_format": 1,
     "app": "0.2.0",
     "engine": "<ferrous_version_string>",
     "origin": "fresh | migrated | adopted",
     "files": {
       "collections/Default.json": { "sha256": "...", "bytes": 1234, "writer": "qt|imported|foreign" }
     }
   }
   ```
   A `store_format` greater than the shell's known value means a newer shell wrote the store: load
   read-only and report once. A missing manifest is not an error (first run).
3. **Active pair.** Parse `active.json`; on missing/invalid use `Default`/`Default` and copy a bad
   file to `active.json.bad`. If the named file is missing but another profile/collection exists,
   choose the first sorted name (deterministic, matching `Library::list`'s sort at
   `library.rs:98-115`) and log it. If none exists, keep `Default`.
4. **Settings.** Read `profiles/<name>.json` and parse it with `QJsonDocument`. Mirror
   `Settings::load_or_default` exactly (`settings.rs:950-977`): on parse failure try
   `<name>.json.bak`; if that parses, use it and copy the bad main file to `<name>.json.bad`; else use
   `{}` (the engine's defaults) and keep the `.bad` copy. Report once with both paths. A missing file
   is normal and is not reported.
5. **Collection.** Read `collections/<name>.json`; on parse failure copy it to
   `<name>.json.bad` and return "none", exactly like `Library::load_collection`
   (`library.rs:149-168`; note it does not try `.bak` for collections — keep that parity). Report
   once. A missing file is normal and means "let the engine keep its default collection".

**Apply order at the engine.** The engine starts from defaults (`engine.rs:367-383`). On
`ENGINE_STARTED`:

1. apply the saved collection first with `setCollectionJson` (a synchronous, validated swap,
   `engine.rs:632-667`), falling back to the existing `applyDefaultCollection()` smoke test when
   there is no saved collection;
2. then `beginSettingsApply()`, whose `prepareSettingsDocument` returns the store's settings instead
   of reading the engine's defaults and instead of writing `%TEMP%`.

Collection-first avoids the visible flash of the default "Scene"/"Display Capture" while the async
settings apply runs, and `apply_settings` does not replace scenes (`ferrous-engine/src/lib.rs:1837-1881`).
On `SETTINGS_APPLIED`, do **not** re-apply the collection (remove the call at
`enginebridge.cpp:2419`); on `SETTINGS_FAILED`, leave the collection in place and report the failure
once. The sync fallback (`enginebridge.cpp:1482-1498`) keeps its own order: apply settings, then the
saved collection (the create already blocked, so there is no flash).

If the persisted settings parse but the engine rejects them, the engine keeps the previous
(default) settings: `apply_settings` bails before assigning `self.settings`
(`ferrous-engine/src/lib.rs:1841-1843`, assignment at `:1881`). The store must keep the file, not
overwrite it with defaults, and suppress the automatic save for that failed startup apply (§3.2).

### 3.2 Save triggers

All writes go through one `ProfileStore` on the GUI thread. There is no polling and no GPU work;
timers are single-shot and idle when nothing changed.

| Trigger | Hook | Debounce | What is written |
|---|---|---|---|
| Settings applied | `FERROUS_EV_SETTINGS_APPLIED` (`enginebridge.cpp:2408-2420`) after a **successful** apply | 750 ms | `profiles/<name>.json` from `ferrous_engine_settings_json` (authoritative, includes hotkeys/devices) |
| Collection edited | after a successful `enqueueMutation`/`processMutations` or `setCollectionJson` (`enginebridge.cpp:1984-2049`, `:1775-1783`) | 2000 ms (matches egui, `app/src/app/mod.rs:1131`) | `collections/<name>.json` from `ferrous_engine_collection_json` |
| Normal exit | `QCoreApplication::aboutToQuit` (as `main.cpp:642-645` does for the layout), plus `QGuiApplication::commitDataRequest` for logoff/shutdown | flush now | any pending settings/collection |
| Re-scan / probe | before `reset()` in `EngineBridge::probe()` (`enginebridge.cpp:377-379`) | flush now | pending writes, so the re-created engine does not apply a stale profile |
| Migration finished | `MigrateBridge::finishImport` (`migratebridge.cpp:1102-1130`) | synchronous | `adopt()` + `flush()` **before** `markDone` |

Settings are never saved per keystroke: `ConfigBridge::setValue` only edits its local document
(`configbridge.cpp:555-596`); the document is sent to the engine only by `apply()`
(`:865-925`). The 750 ms timer coalesces repeated applies and the migration's apply. The collection
timer coalesces drag/resize mutations.

**Equality guard.** `ProfileStore` keeps the last successfully written document and compares
**canonical JSON** (`QJsonDocument` value equality), not raw file bytes. A trigger whose document is
semantically identical is dropped. After a successful startup apply it rebases that baseline to the
engine's serialisation without writing, so a pretty classic/migrated file is not rewritten just
because the engine emits compact JSON in a different key order. This matters because
`refreshCollection` emits `collectionChanged` on startup, status events and every mutation
(`enginebridge.cpp:1869-1982`); applying the saved collection at startup must not rewrite it.

Both `note...` calls capture the document immediately. `flush()` writes the captured pending
document and does not call the FFI, so an exit flush still works if the engine failed or is being
torn down.

**Failure guard.** If the startup settings apply fails, do not save the defaults. Track
`m_startupSettingsRejected`; clear it only when a later apply succeeds. The startup apply only
establishes the baseline; the first successful apply after startup (a user or migration apply)
writes. If a write fails (I/O, disk full, ACL), keep the pending document,
report once, and retry on the next trigger or exit; never block the UI and never delete the previous
file. A syntactically valid file that the engine rejects is kept and tried again on the next start
(the failure may be a transient device/output refusal); the warning is once per session, not once
per retry.

### 3.3 Atomic write, backups and the one-writer rule

- Use `QSaveFile` in the destination directory, exactly as `saveCollectionTo` already does
  (`enginebridge.cpp:2304-2313`): write the full bytes, then `commit()`. Qt writes a temporary file
  and replaces the target; a failed commit leaves the original untouched. Do not use
  `QIODevice::Truncate` (the current temp diagnostic does, `enginebridge.cpp:1543-1545`).
- Before `commit()`, if the target exists, copy it to `<name>.json.bak`
  (`Default.json` → `Default.json.bak`), matching `Settings::save`/`SceneCollection::save`
  (`settings.rs:1031-1034`, `scene.rs:1386-1391`). The `.bak` copy is best-effort; the main file's
  atomic replace is the invariant. **Exception:** if the current main file was the corrupt one we
  recovered from `.bak` at load, do not copy it over the good `.bak`; the corrupt bytes are already
  in `<name>.json.bad`, and the good backup must survive the repair. On a corrupt load, keep
  `<name>.json.bad` (mirroring `settings.rs:965-977` and `library.rs:149-168`).
- `active.json` is written atomically with no backup, matching `Library::set_active`
  (`library.rs:132-139`); a corrupt original is copied to `active.json.bad` before replacement.
- **One writer.** Only `ProfileStore` writes profile/collection/active/manifest files. The existing
  `saveCollectionTo` remains an explicit export helper for verify/other paths and is not used for
  the active profile. The lock (§3.1) makes a second Qt instance read-only.
- **Byte fidelity.** Write the exact UTF-8 bytes returned by `ferrous_engine_settings_json` /
  `ferrous_engine_collection_json`; parse only to validate and to run the unknown-schema check. Do
  not re-serialise through `QJsonDocument`, so key order, number formatting and fields the shell
  does not interpret are not changed by a round trip.
- **External-change guard.** The manifest records the SHA-256 of every store-owned file. Before a
  save, re-read the file and compare:
  - hash matches, or no file yet → safe to replace (keep `.bak`).
  - hash differs, or the file has no manifest record → **do not overwrite**. Write the new document
    to a unique sibling (`<name> (Qt).json`), point `active.json` at it, mark it `writer: qt`, and
    report once. The original bytes are untouched. This also catches a manual edit or a file copied
    in from another machine.
- **Cross-version guard.** If the manifest's `engine` string differs from the running
  `ferrous_version_string`, the first save copies the pre-save file to
  `<name>.json.pre-<sanitised-old-engine-version>` before replacing it, and reports once. The old
  build's exact bytes (including fields this build's typed model does not know) are preserved under
  an explicit name, not just the rotating `.bak`. Compare the manifest's `engine` on open but update
  it only when the store actually writes, so a version change is still detected at the first save.
  See §5 for the limit of this guarantee.
- **Unknown top-level `schema`/`version`.** If the loaded document has a `schema` or `version` key
  the shell does not know, treat the file as foreign: load it, but fork on save instead of replacing
  it. Today neither document has such a key; the check is the forward-compatibility hook for when the
  crate adds one (the multiview validator is the existing precedent: it reports
  `unsupported_schema` at `crates/ferrous-multiview/src/validate.rs:276-289`).

### 3.4 Crash contract

- A hard kill (`Stop-Process -Force`, power loss) can only lose the current debounce window: at most
  ~0.75 s of settings and ~2 s of collection edits. The previous complete file (and `.bak`) remains.
- `QSaveFile` guarantees the target is either the old complete file or the new complete file; it is
  never truncated. A kill **during** the write can leave QSaveFile's random temp file in the store
  directory; it is never read by the shell and is safe to delete. The next save uses a new temp.
- A kill after a data commit but before the manifest commit leaves a hash mismatch. The next open
  sees a changed file and forks on the next save rather than overwriting it (§3.3). The data is
  never lost; the cost is a duplicate profile in the unlikely window.
- **Unverified:** whether Qt's `QSaveFile::commit()` issues `FlushFileBuffers`/fsync on Windows. The
  Rust writer explicitly calls `sync_all()` (`paths.rs:40`); Qt documents a flush but I did not
  inspect Qt's Windows implementation in this tree. If power-loss durability must match the Rust
  path byte-for-byte, add an explicit flush-to-disk helper before `commit()` and test it; do not
  claim parity without that test.

---

## 4. Migration and the done flag

Today the wizard's answer is a `QSettings` record (`migration/done`, `migration/result`,
`migration/planId`, the two fingerprints, `migration/when`) written by `markDone`
(`migratebridge.cpp:316-371`); `startAutoPrompt` returns false when it is set (`:424-435`), and
`finishImport` marks `imported` only after the engine accepted both halves (`:1102-1130`). Nothing
is written to a profile today.

With persistence:

1. Before applying the converted documents, `handlePrepared` calls
   `profileStore->beginAdoption()`. The debounced settings/collection hooks then update the
   in-memory documents only, so a 750 ms settings save cannot land under the old active name before
   the import renames the pair.
2. `finishImport` calls `profileStore->adopt(profileName, collectionName, settingsJson,
   collectionJson)` using the active names already parsed from the plan
   (`migratebridge.cpp:517-520`), then `profileStore->flush()`. Only if both succeed does it call
   `markDone("imported")`. `adopt` cancels any pending debounce timer before writing and clears the
   adoption flag. Pass the engine's `settingsJson()`/`collectionJson()` (the applied result), not the
   pre-apply converted strings that `finishImport` clears at `:1120-1121`, so the store matches what
   the engine actually holds.
3. `adopt` writes the converted documents (not the classic raw files), sets `active.json`, records
   `origin: "migrated"` in the manifest, and marks the files `writer: imported`. An empty
   `settingsJson` or `collectionJson` means "leave that half as it is", because the wizard allows a
   settings-only or scenes-only import (`migratebridge.cpp:920-921`). The classic files are not
   touched. The manifest is written **last**: if `adopt` fails partway, the next open sees missing
   records and treats the import as not complete, so the wizard can retry; a two-file commit is not
   atomic, and this is the recoverable ordering.
4. If `adopt` or `flush` fails, `failImport` runs, calls
   `profileStore->cancelAdoption()` so normal saves resume, and `markDone` is **not** written. The
   wizard stays available, so the user can retry; there is no state where the done flag says
   "imported" but the store has no content.
5. If the process dies after `adopt`/`flush` but before the `QSettings` write, the next open sees
   `origin: "migrated"`. `MigrateBridge::startAutoPrompt` reads
   `engine->profileStore()->origin()`; when it is `migrated` and the done flag is absent, the bridge
   calls its own `markDone("adopted")` and skips the prompt. This closes the crash window without
   re-importing.
6. A store with `origin: "fresh"` (the user started from defaults and made scenes) does **not**
   suppress the prompt; the classic profile may still be worth importing. The existing overwrite
   check (`engineScenesBeyondDefault`, `migratebridge.cpp:773-799`) still requires explicit
   confirmation before replacing those scenes.
7. Skipping (`skipNow`, `migratebridge.cpp:1142-1154`) writes only the done flag. No profile is
   created until the first actual change (the startup apply only establishes the baseline), so a
   later manual re-run has nothing to overwrite unless the user has worked in the meantime.
8. Persistence never re-imports on its own. The only automatic import is the first-run prompt when
   there is no done flag; everything after that is user-initiated.

---

## 5. Schema, versioning and unknown fields

**Finding: there is no `SceneCollection` (or `Settings`) document version to reuse.**
`SceneCollection` is `{ scenes, current, next_id, transition }` (`scene.rs:1011-1022`) and `Settings`
is a plain struct with `#[serde(default)]` (`settings.rs:584-616`). Neither has `schema`, `version`,
`deny_unknown_fields` or a catch-all map. Serde ignores unknown fields on load, and the FFI
re-serialises the typed value (`engine.rs:648`, `:750-756`), so a field added by a newer build is
dropped at the FFI boundary before the shell can save it. The shell cannot fix that with a JSON
trick; the durable fix is a crate-side document version plus a preserved catch-all, which is a
`crates/**` change outside this task.

One case is stricter, not silent: `SourceConfig` is an internally tagged enum
(`#[serde(tag = "kind")]`, `scene.rs:9`), so a source **kind** this build does not know makes the
whole collection fail to parse rather than being dropped. The store treats that as corrupt
(§3.1 step 5): it keeps the file as `.bad` and starts with defaults; it does not silently lose the
source. The user can open the newer build to recover the original.

What the shell does instead, in order of strength:

1. **Never overwrite a file it did not write last.** The manifest hash + `writer` field (§3.1) makes
   a foreign file fork on save instead of being replaced. This is the main protection for manually
   copied files and for a newer build's files placed in the store.
2. **Honour the one revision signal that exists.** The loaded settings document's `ui.layout_rev`
   is the only version counter a profile carries (`settings.rs:21-24`); the migrator refuses a value
   above 2 (`settings.rs:83-91`). The store treats a settings file above the build's known revision
   (2 today) as newer: load it, but fork on save instead of replacing it. This is a heuristic about
   the dock layout, not a full schema version; it is the best signal available today.
3. **Preserve the exact pre-save bytes on a version change.** The `engine` string in the manifest
   triggers a `<name>.json.pre-<old-version>` copy before the first save by a different engine
   build. The unknown fields are not lost from disk, and the shell reports the path once. They are
   not live in the current session, because the typed model cannot carry them; that limitation is
   explicit, not silent.
4. **Treat an unknown top-level `schema`/`version` as read-only/foreign** and fork on save. When the
   crate adds a document schema, this check becomes exact; the multiview code is the pattern
   (`ferrous.multiview/1` vs `/2`, absent = `/1`, `unsupported_schema` on an unknown value:
   `crates/ferrous-multiview/src/config.rs:12-13`, `:127-165`; `validate.rs:276-289`).
5. **Do not add a shell-invented version field to the document.** The store manifest's
   `store_format` versions the shell's file layout only; it is not written into
   `profiles/*.json` or `collections/*.json`. Adding a `schema` to those documents is a crate
   decision, and this design leaves the field free for it.

Why not compare JSON key paths between the loaded file and the engine document: many fields are
legitimately omitted when default (`#[serde(skip_serializing_if = ...)]` on scene items,
`scene.rs:206-212`, `:616-624`, `:799-802`, `:918`), so "present in the file, absent from the engine
document" is not evidence of a newer field. It would false-positive and fork healthy profiles.

Migration is the one path where the typed conversion is expected to drop fields; it is made
non-silent by the plan's `will_drop`/`skipped_sources` lists shown before consent
(`migratebridge.cpp:630-664`) and by the untouched classic files.

---

## 6. Where the code goes

### 6.1 New files

- `ui-qt/profilestore.h`, `ui-qt/profilestore.cpp` — `ProfileStore : public QObject`. Small, no QML
  dependency, no engine include. Add both to `qt_add_executable` in `ui-qt/CMakeLists.txt:50-108`.
- `ProfileStore` is owned by `EngineBridge` (a member declared before the engine pointer), constructed
  and opened before `probe()` in the `EngineBridge` constructor (`enginebridge.cpp:156`), so it
  cannot outlive the handle and `probe()` can flush it. `MigrateBridge` reaches it through
  `bridge.profileStore()`; `ConfigBridge` needs no change.
- No QML surface in phase 1 (there is no profile switcher yet, U-03). Warnings reuse the existing
  toast: `ProfileStore::warningRaised(QString)` → `EngineBridge` appends to its event log and emits
  `eventLogged("persistence", text, true)`, which `Main.qml:430-433` already displays.

### 6.2 API (shape, not final code)

```cpp
class ProfileStore : public QObject {
    Q_OBJECT
public:
    explicit ProfileStore(const QString &root, QObject *parent = nullptr);

    bool open();                         // dirs, lock, manifest, active, settings, collection
    bool readOnly() const;
    QString warning() const;             // last one-shot message

    QString settingsDocument() const;    // "{}" when absent/corrupt; applied at engine start
    QString collectionDocument() const;  // empty when absent/corrupt; engine keeps its default
    QString activeProfileName() const;
    QString activeCollectionName() const;
    QString origin() const;              // "fresh" | "migrated" | "adopted"
    QString settingsPath() const;        // for EngineBridge::settingsPath / status

    void noteSettingsApplied(const QString &engineJson);    // debounced 750 ms
    void noteCollectionChanged(const QString &engineJson);  // debounced 2000 ms
    void beginAdoption();                                   // suppress debounced writes
    void cancelAdoption();                                  // resume normal saves (import failed)
    // empty settingsJson/collectionJson = keep that half unchanged
    bool adopt(const QString &profile, const QString &collection,
               const QString &settingsJson, const QString &collectionJson);
    bool flush(QString *error = nullptr);                   // pending writes, synchronous
signals:
    void warningRaised(const QString &text);
};
```

Persistence rules live in one place: `writeAtomic(path, bytes, keepBackup)`, `readWithRecovery`,
`hashFile`, `updateManifest`. No other class calls `QSaveFile` for the active profile.

### 6.3 Call sites

| Caller | Change |
|---|---|
| `main.cpp` | set `FERROUS_QT_PROFILE_DIR` for verify/bench before `EngineBridge bridge;` (next to the verify-dir setup at `:150-159`); keep the normal path at `AppDataLocation`. The store's own `aboutToQuit` flush is connected in `ProfileStore`/`EngineBridge`. |
| `EngineBridge::prepareSettingsDocument` (`enginebridge.cpp:1507-1554`) | return `profileStore()->settingsDocument()` when there is no pending document; delete the `%TEMP%` write; set `m_settingsPath` to the profile path for the status line (`:2635-2636`). Keep the engine read only as a fallback after the first successful apply (e.g. for a re-probe after a user apply). |
| `EngineBridge::handleEvent` `ENGINE_STARTED` / `SETTINGS_APPLIED` / `SETTINGS_FAILED` (`:2408-2438`) | on started: `applyStartupCollection()` then `beginSettingsApply()`; on applied: `profileStore()->noteSettingsApplied(settingsJson())`; on failed: report once and do not save defaults. Remove the `applyDefaultCollection()` calls at `:2419`, `:2437`. |
| `EngineBridge::applyStartupCollection` (new) | `setCollectionJson(collectionDocument())` or `applyDefaultCollection()`; runs once per engine start; never triggers a save (equality guard). |
| `EngineBridge` mutation paths (`:1984-2049`, `:1775-1783`) | after a successful mutation/replacement, `noteCollectionChanged(collectionJson())`. |
| `EngineBridge::probe` (`:377-379`) | `profileStore()->flush()` before `reset()`. |
| `MigrateBridge::handlePrepared` (`:971-1053`) | call `profileStore()->beginAdoption()` before `applySettingsAsync`, so the debounced hooks do not write under the old active name. |
| `MigrateBridge::finishImport` (`:1102-1130`) | `adopt(...)`, `flush()`, then `markDone`; on failure `failImport` and no done flag. Use `m_activeProfile`/`m_activeCollection` from `:517-520`. |
| `MigrateBridge::startAutoPrompt` (`:424-435`) | if `engine->profileStore()->origin() == "migrated"` and the done flag is absent, call `markDone("adopted")` and return false (crash-window self-heal). |
| `EngineBridge::saveCollectionTo` (`:2286-2321`) | leave as an explicit export helper; do not route the active profile through it. |

### 6.4 FFI: one gap, for audio devices

Settings and scenes need no new export: read settings, apply settings, read collection and replace
collection are all present (§1.3). `ferrous_scene_save` exists but intentionally returns
`FERROUS_E_UNSUPPORTED` (`scenes.rs:438-462`), so the shell writing the string is the documented
contract, not a workaround. There is no profile-list/active export; the shell owns the library layer,
exactly as `Library` does for egui (`library.rs:56-212`).

**The gap:** `ferrous_audio_set_device` switches Desktop Audio / Mic-Aux live but explicitly "does
not rewrite the settings snapshot" (`audio.rs:794-796`, implementation at `:801-847`). The mixer
routes a switch to it (`mixerbridge.cpp:926` → `enginebridge.cpp:1269`) and does not patch the
settings document. After a successful switch, `ferrous_engine_settings_json` still returns the
**old** device, so the normal save path would silently revert the user's choice on the next start.
The shell cannot fix this from outside without lying about the engine's document, and re-applying
settings to force the new device restarts the audio engine / can be refused while an output is live
(`ferrous-engine/src/lib.rs:1838-1843`).

Two acceptable fixes, both in `crates/**` and therefore a dependency outside this shell task:

1. **Recommended, no new export:** make `ferrous_audio_set_device` record the successful selection
   in `Engine.settings.audio.desktop_device` / `mic_device` (and `monitor_device` if that kind is
   added) after the live switch, without restarting anything. The existing settings document then
   tells the truth, and `apply_settings` sees no device change on the next apply.
2. **Alternative, one new export:** `ferrous_engine_set_audio_device_setting(handle, kind, id)`
   updates only the settings snapshot (no restart); the mixer calls it after `audio_set_device`
   succeeds. This needs an ABI/header entry and a test.

Until one lands, AC-P2b is expected to fail; settings and hotkeys still persist. Do not claim device
persistence in release notes before it is fixed.

**Optional, not present today:** a future `ferrous_engine_create_with_settings(settings_json,
collection_json)` export would avoid the default-settings/default-scene window at startup, especially
the audio-device open/restart when the saved settings select a non-default device (`ferrous.h:665`
notes that an apply with a different audio device restarts the stream). That is a latency/feel
improvement, not a persistence blocker, and it is not needed for this design.

### 6.5 Invariants

- No new GPU pass and no new poll: the store wakes only on a change, on exit and on probe; the save
  timers are single-shot. Idle stays idle.
- The render thread is untouched; profile I/O is on the GUI thread, bounded by the document size and
  debounced. The collection document is small (scenes/items, no pixels).
- Secrets: profiles contain the same secrets as the classic `profiles/*.json` (stream key,
  `settings.rs:236`; Link PIN, `:900`; remote password, `:934`; destination keys, `:1061`). They
  live in the user's roaming profile and inherit its ACLs. Never log document contents; log paths,
  byte counts and event kinds only, matching `migratebridge.cpp:975-978` and the config service's
  secret hygiene.

---

## 7. Acceptance tests

All runs use `FERROUS_QT_PROFILE_DIR=<temp>` (or the verify `<verifyDir>/profile`) so they never
touch a real profile. Evidence lines are the `[profile] ...` logs plus the JSON files.

**AC-P1 — Scenes, sources and filters survive a restart.** Launch, add two scenes and a Color
source, toggle a filter/transform, wait >2 s, exit normally. Assert
`collections/Default.json` parses, contains both scenes, the source id and its filter chain, and
`active.json` names the active profile/collection pair. Relaunch: the Scenes/Sources docks list the
same content, and the engine's `collectionJson` is canonically equal to the saved document
(`QJsonDocument` equality, ignoring formatting/key order).

**AC-P2a — A setting and a hotkey survive a restart.** Change `video.fps` in Settings and Apply; edit
one hotkey. Wait >1 s, exit, relaunch. Assert `profiles/<name>.json` contains `video.fps` and
`hotkeys[]`; the Settings window shows the new fps and HotkeysBridge registers the chord.

**AC-P2b — An audio device survives a restart (blocked on §6.4).** Select the mic device in the
mixer, wait >1 s, exit, relaunch. Assert `profiles/<name>.json` contains the new
`audio.mic_device`, the engine opens it, and the mixer shows it selected. This test is expected to
fail until the FFI records a live switch in the settings snapshot; do not mark it done by saving a
device value the engine did not actually select.

**AC-P3 — A simulated crash never truncates.** Make a scene change, then
`Stop-Process -Name ferrous_qt -Force` before the 2 s debounce, and again after it. In both cases:
the collection file parses; its bytes equal either the pre-change document or the complete new one;
no file is zero-length or half a JSON object; `.bak` is the previous complete version. Repeat for
settings with a 750 ms window. A stray QSaveFile temp may remain; it must not be read.

**AC-P4 — A corrupt file starts with defaults and preserves the bad bytes.** Overwrite the active
collection with `{ not json`, launch. The shell starts with the default scene, shows one warning
(not a modal per start), and `collections/Default.json.bad` is byte-identical to the bad input. Make
a new scene, exit; the new `Default.json` is valid and the `.bad` file still exists. Repeat with
`profiles/<name>.json` (must fall back to `.json.bak` first, then `{}`, per `settings.rs:950-977`).

**AC-P5 — The egui shell still works.** Compare hashes/mtimes of the classic profile/collection
files under `%APPDATA%\Ferrous Studio` (exclude the shared preset stores) before and after a full Qt
session (import, edits, exit). They are unchanged. Launch the egui shell afterwards against its own
store: it loads its active profile and collection as before. Run both shells at once and repeat:
Qt's writes stay in the Qt store; the classic profile files are untouched. (Preset files are shared
by design and out of scope; no preset edits in this test.)

**AC-P6 — A newer document is not silently rewritten.** Add `"schema": "ferrous.scene/99"` and a
made-up `"future_field"` to a copy of the active collection, launch, edit a scene, exit. Assert the
original file's SHA-256 is unchanged, a `Default (Qt).json` (or equivalent unique fork) contains the
edit, `active.json` points at the fork, and exactly one warning names the original path. Repeat with
`profile-state.json.store_format = 2`: the store opens read-only, edits are refused with one
warning, and no file changes.

**AC-P7 — Migration imports once and does not re-import.** Fresh Qt store + a classic profile.
First run prompts; import; assert `profiles/<classic name>.json`, `collections/<classic name>.json`,
`active.json` and `origin: "migrated"` in the manifest, and the done flag. Relaunch: no prompt, same
content. Change the classic profile on disk; relaunch: Qt still loads its store (no re-import).
Run *Settings → Migrate from the classic app* explicitly: the overwrite confirmation appears and the
import updates the store.

**AC-P8 — A second Qt instance is read-only.** Launch two shells. The second reports the lock
warning, loads the same content, and refuses to save (change a scene, exit: the first instance's
file is unchanged). Close the first; the second stays read-only until restart (documented, simplest
policy).

**AC-P9 (unit, no GUI)** — `ProfileStore` against a temp root: corrupt/`.bak`/`.bad` cases, missing
`active.json`, a fork on a hash mismatch, an unknown `schema`, `store_format` 2 read-only, and
`flush()` ordering (settings and collection both land, manifest last). Run it as a small
`--self-test-profile` mode or a separate test target in the Qt CI job (`docs/QT-CI.md`).

---

## 8. Effort and order

| # | Slice | Hours | Depends on | Done when |
|---|---|---|---|---|
| 1 | **Load**: `ProfileStore` skeleton, root/active resolution, settings+collection read with `.bak`/`.bad`, lock acquisition, manifest; `EngineBridge` startup apply (collection-first, settings from the store); remove the `%TEMP%` write | 10-14 | — | a pre-written profile loads at start; AC-P4 load half |
| 2 | **Save on exit**: atomic `QSaveFile` writer, `.bak`, `flush()` on `aboutToQuit`/`QGuiApplication::commitDataRequest`, one-writer guard | 4-6 | 1 | AC-P1/P2 pass on clean exit; AC-P4 save half |
| 3 | **Debounced save**: settings on `SETTINGS_APPLIED` (750 ms), collection after mutations/`setCollectionJson` (2000 ms), canonical equality guard, failure guard, flush on probe | 6-10 | 2 | edits survive a normal exit without waiting for it; no duplicate writes |
| 4 | **Crash safety**: kill tests, temp/backup verification, manifest recovery, corrupt-file repair (including not clobbering a good `.bak`) | 4-6 | 3 | AC-P3, AC-P4 pass |
| 5 | **Coexistence and migration**: read-only second-instance behaviour + test, `adopt` + flush before `markDone`, `origin` self-heal, re-run behaviour, cross-version `.pre-*` copy, docs | 6-10 | 1-4 | AC-P5, AC-P6, AC-P7, AC-P8 pass |
| 6 | **Verification**: AC-P1..P9 in the verify harness, packaged run, evidence in the task log | 6-8 | 1-5 | all acceptance tests recorded |

**Total: 36-54 agent-hours** for the shell, plus **2-4** for the FFI device fix (§6.4) if another
agent has not already landed it. The first shippable increment is slices 1-2 (load + clean-exit
save); slice 3 makes it survive a normal working session, slice 4 makes it survive a kill, and slice
5 makes it safe next to egui and the wizard. The order is load → save-on-exit → debounced → crash
safety → coexistence, because each later slice needs a trustworthy file to fall back to.

**Not in this task:** a Qt profile/collection switcher (U-03), settings-driven Qt appearance
(theme/glass/scale, U-08), live sharing with the egui store (needs an egui-side lock/fingerprint),
a crate document `schema` field, preset-store locking, and folding the Qt Soundboard's own
`%TEMP%\ferrous-qt-soundboard.json` store (`main.cpp:286-294`, P-17) into `Settings.soundboard`.

---

## 9. Open questions / explicit limits

1. **Qt fsync.** `QSaveFile::commit()` gives temp+replace, but I did not verify a Windows
   `FlushFileBuffers`. If exact power-loss parity with `paths.rs:26-54` is required, add and test an
   explicit flush helper; until then the claim is "never truncated", not "durable to the platter".
2. **Unknown nested fields from a newer crate.** Without a document version the shell cannot prove a
   file has fields it does not know. The manifest/foreign-file fork and the `.pre-<version>` copy
   preserve the bytes and make the event visible, but the current session cannot carry those fields.
   The durable fix is a crate-side `schema` + catch-all; this design deliberately does not invent one.
3. **Two Qt instances.** The second is read-only for its whole lifetime (no takeover when the first
   exits). If that is too strict, add a retry on the next user action rather than stealing the lock.
4. **Startup device churn.** Applying persisted settings after the engine create opens the default
   audio device first, then restarts it for the saved device (`ferrous.h:665`). A create-with-settings
   export would remove that; it is optional (§6.4).
5. **Live audio-device selection.** The only FFI gap: `ferrous_audio_set_device` is live-only
   (`audio.rs:794-796`), so AC-P2b cannot pass until the snapshot is updated (§6.4). This is
   independent of the profile-store design; the store writes what the engine reports.
