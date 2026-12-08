# Design: adding OBS plugin sources in the Qt shell (X-05, X-06, KI-30)

**Status:** design note, no code changed. Written against `ui/modern-shell` at `32b0c39`; the tree moved
to `5247061` while writing (the capture catalog landed as `f6050e5`), and the cited lines were re-checked
there with the other agents' uncommitted `ui-qt` edits present in the working tree (read, not edited).
**Scope:** how the Qt shell discovers OBS plugin source types, adds an `obs_plugin` source, edits its
settings from the plugin's own property list, and reports the host's state — plus the small FFI/host
gaps this needs. It does **not** design the plugin *filter* path (`OBS_PLUGIN_BRIDGE.md:10` says it is
not built) or the M4 shared-texture frame path (`PLUGIN-ISOLATION.md:178-185`).
**Read with:** [`PLUGIN-ISOLATION.md`](PLUGIN-ISOLATION.md) §M1/M2 and its watchdogs,
[`OBS_PLUGIN_BRIDGE.md`](OBS_PLUGIN_BRIDGE.md), [`DESIGN-SOURCE-EDITOR.md`](DESIGN-SOURCE-EDITOR.md)
(the data-driven Add Source/Properties this plugs into), [`QT-ENGINE-ABI.md`](QT-ENGINE-ABI.md) §2.4,
[`KNOWN-ISSUES.md`](KNOWN-ISSUES.md) KI-30, [`PARITY-MATRIX.md`](PARITY-MATRIX.md) X-05/X-06/X-07,
[`GPU-BUDGET.md`](GPU-BUDGET.md) (binding), [`STARTUP-UI-BUDGET.md`](STARTUP-UI-BUDGET.md).

---

## 1. What exists today (verified in this tree)

### 1.1 The engine path is complete

- The model variant is `SourceConfig::ObsPlugin { type_id, #[serde(default)] name,
  #[serde(default)] settings: String }` (`crates/ferrous-core/src/scene.rs:127-135`), labelled
  "OBS Plugin Source" (`:169`). `settings` is a **JSON string**, not an object — an `obs_plugin`
  item carries `{"kind":"obs_plugin","type_id":"…","name":"…","settings":"{\"…\":…}"}`.
- `ferrous_capture::create_source` maps it to `obs::ObsPluginSource::start(type_id, settings,
  audio, item_id, notice)` (`crates/ferrous-capture/src/lib.rs:224-232`). The OBS import already
  produces exactly this shape, copying the OBS source's JSON into `settings`
  (`crates/ferrous-core/src/import_obs.rs:211-217`).
- `ObsPluginSource` is not a "starts instantly" source, so the engine builds it on a helper thread and
  the render thread never waits for libobs (`crates/ferrous-engine/src/lib.rs:714-719`, `:6211-6233`).
- It may carry audio: `may_have_audio` includes `ObsPlugin`, so the item gets a mixer channel and the
  host's audio callback feeds it (`crates/ferrous-engine/src/lib.rs:727-740`, `:6194-6203`).
- Settings changes apply **live**, not by restart: `ObsPluginSource::update` parses the JSON and posts
  it to the worker's mailbox, returning `true` (`crates/ferrous-capture/src/obs.rs:638-653`), which is
  the contract the engine relies on to skip recreation (`crates/ferrous-engine/src/lib.rs:6161-6172`).
- A source that is neither visible nor `keep_running` stops after a 10 s grace
  (`crates/ferrous-engine/src/lib.rs:6135-6160`, `IDLE_GRACE` at `:723`). For an OBS source that means
  the host process exits — the settings form has no live host to ask in that state (§3).

### 1.2 M1 recovery (the only restart mechanism, and it is reused)

`ObsPluginSource` owns one long-lived worker thread per source (`obs.rs:336-453`) holding a
`State::{Starting, Running, Backoff{attempt,until}, Failed, Stopped}` (`:90-102`). The constants are
`MAX_ATTEMPTS = 5`, backoff `0.5/1/2/4/8 s`, `RESET_AFTER = 30 s`, `HOLD = 5 s`, tick `250 ms`
(`:22-31`). While a host restarts the last `VideoFrame` is repeated for 5 s and then replaced by a
generated slate (`:212-230`, `:254-271`). A crash produces an `EngineEvent` through the notice sink
(`:498-543`; `crates/ferrous-engine/src/lib.rs:5978-5995`).

The per-source status string is the UI contract (measured in `PLUGIN-ISOLATION.md:46-52`):

| State | `Source::status()` text |
|---|---|
| first start | `None` (a slow source is silent, `obs.rs:463-481`) |
| restarting | `OBS plugin host starting (attempt N/5)` (`:464-469`) |
| backoff | `OBS plugin {type_id}: host restarting (attempt N/5), next in X.X s` (`:236-249`, `:520-524`) |
| gave up | `…host failed 5 times (error) — retry the source when the plugin is fixed` (`:509-524`) |

The engine folds that into `source_info` **in place of the error** (`crates/ferrous-engine/src/lib.rs:4850-4866`),
and `ferrous_source_info` returns it in `out_error` (`crates/ferrous-ffi/src/scenes.rs:762-838`). So the
Qt shell can already read "attempt N/5" today — it simply never asks (see §1.4).

Manual retry already has an ABI: `ferrous_source_retry(handle, id)`
(`crates/ferrous-ffi/src/scenes.rs:840-889`, `include/ferrous.h:1432`). It is a *request*: any known id
returns `FERROUS_OK`, a healthy source ignores it, and when no source object exists (a failed *start*)
the engine's 2 s start loop is the retry (`crates/ferrous-engine/src/lib.rs:2051-2063`, `:6068-6077`,
`:6188-6193`). `PLUGIN-ISOLATION.md:64` still says this export is missing; that line is stale.

### 1.3 The host: separate process, JSON lines, CPU frames

There is no `crates/ferrous-obs-host`; the binary is the package `ferrous-obs-host` under
`tools/obs-host` (`tools/obs-host/Cargo.toml:2,10-12`).

- **Launch.** `ferrous_obs::host_path()` = `FERROUS_OBS_HOST`, else `<dir of the shell exe>\
  ferrous-obs-host.exe` (`crates/ferrous-obs/src/lib.rs:31-44`). `obs_dir()` = `FERROUS_OBS_DIR`, else
  `%ProgramFiles%\obs-studio` if `bin\64bit\obs.dll` exists (`:47-74`). `Host::spawn` refuses without
  an OBS install (`:98-99`) and passes `--obs-dir`/`--media-port`, with stderr to
  `%TEMP%\ferrous-obs-host.log` (`:102-116`); a missing host exe fails at `Command::spawn`
  (`:115-116`), and `ObsPluginSource::start` checks it first with a clean message (`obs.rs:291-293`).
- **Protocol.** `Command_::{List, Create{id,settings,epoch}, Properties, Update{settings},
  Click{property}, Quit}` and `Reply::{Ready{version}, Types{inputs,filters}, Created{width,height,
  source_id}, Properties{properties,settings}, Ok, Error}` (`crates/ferrous-obs/src/protocol.rs:8-58`).
  `TypeInfo` carries `id/name/video/audio` (`:60-67`); `Property` is
  `name/description/visible/enabled` plus a tagged `PropertyKind`
  (`bool/int/float/text/path/list/color/button/font/group/other`, `:70-120`).
- **One host per source, one source per host.** `Create` fails if a source already exists
  (`tools/obs-host/src/main.rs:598-600`). Starting is expensive: libobs startup, OBS version gate
  30–32 (`:394-402`), a throwaway config dir `%TEMP%\ferrous-obs-host-config` (`:403-408`), then every
  module in `<obs_dir>\obs-plugins\64bit` opened and initialised (`:455-534`).
- **UI plugins are skipped, not loaded.** Each uncached module is probed in a child process (15 s cap)
  and cached by path+mtime in `modules.json` (`:451-513`, `:837-872`); a binary that imports
  `obs_frontend_get_main_window` is treated as a UI plugin and skipped (`:493-513`). This is what makes
  a headless host survivable, and it is why the *first* host start on a machine with many plugins is
  slow (seconds to tens of seconds), later ones fast.
- **Frames are CPU copies over loopback TCP**, not shared memory: the host renders into a texrender,
  stages/maps it, unpremultiplies, and writes `(MediaHeader, Vec<u8>)` to the socket
  (`tools/obs-host/src/main.rs:191-300`, `:874-884`; `crates/ferrous-obs/src/lib.rs:266-302`). Labelled
  "shared-memory" in older notes; it is a socket. `PLUGIN-ISOLATION.md:178-185` (M4) is where a
  shared-memory ring or shared texture would come from — neither is built.
- **Teardown.** `Host::drop` sends `quit`, waits 2 s, then kills (`crates/ferrous-obs/src/lib.rs:248-264`);
  the source drops its host on a helper thread the engine owns (`crates/ferrous-engine/src/lib.rs:6248-6258`),
  so remove never blocks the render thread. M1 measured 0 orphan hosts (`PLUGIN-ISOLATION.md:52`).
- **Request timeout.** 10 s per request (`crates/ferrous-obs/src/lib.rs:204-214`); 30 s for the initial
  `Ready` (`:174-179`).

### 1.4 The FFI accepts `obs_plugin`; it just cannot describe one

- `ferrous_source_add_json` / `ferrous_source_update_json` deserialise a whole `SourceConfig`
  (`crates/ferrous-ffi/src/scenes.rs:480-552`, `:571-636`), so `{"kind":"obs_plugin", …}` is accepted
  today with no ABI change. Nothing validates that `type_id` exists; a bad id is accepted and the host
  fails at `Create` (`tools/obs-host/src/main.rs:609-611`).
- The source-kind catalog already has an `obs_plugin` entry with `type_id` as a `choice` whose list is
  **`obs_plugins`** (`crates/ferrous-ffi/src/capture.rs:663-671`, `:363-366`). No export fills that
  list — `DESIGN-SOURCE-EDITOR.md:205` already records this as
  `ferrous_obs_source_types_json` "missing, larger".
- There is no FFI export for plugin properties, button clicks, host state, or the libobs version. The
  in-process access path exists (`ferrous_obs::registry()`, `crates/ferrous-obs/src/lib.rs:363-368`,
  used by egui at `app/src/obs_ui.rs:64-87`), and because the engine runs inside `ferrous_ffi.dll` in
  the Qt process the registry is the same process-global — but `ferrous-ffi` does not depend on
  `ferrous-obs` (`crates/ferrous-ffi/Cargo.toml:14-22`).
- Source notices arrive as generic `info`/`error` events with `subject_id = 0`
  (`crates/ferrous-ffi/src/events.rs:100-117`), so the event log can show the text but cannot attribute
  it to a row. The per-row channel is `ferrous_source_info`.

### 1.5 Exactly what the Qt shell lacks

| Piece | Today | Evidence |
|---|---|---|
| Add Source entry | Four hard-coded menu items; no OBS entry | `ui-qt/SourcesPanel.qml:330-338` |
| Item builder | `itemJsonForKind` knows four kinds and returns `{}` otherwise, so `addSource("obs_plugin")` fails with `FERROUS_E_INVALID` | `ui-qt/enginebridge.cpp:1834-1867`, `:2128-2136` |
| Catalog binding | `ferrous_source_kinds_json` is not resolved or called; the bridge has its own label table | `ui-qt/enginebridge.cpp:1805-1832`, `:590-624` (no entry) |
| Type list | No provider for `source:"obs_plugins"` (no FFI export either) | `crates/ferrous-ffi/src/capture.rs:665` |
| Creation | `addSourceJson` would work if the item JSON were built | `ui-qt/enginebridge.cpp:2138-2150` |
| Settings form | Properties has name/kind/native size/error + four transform fields only; no per-kind body | `ui-qt/PropertiesPanel.qml:23-45`, `:55-61` |
| Config read-back | The row model reads `item["source"]` but stores only `kind`; a form cannot read its own values | `ui-qt/enginebridge.cpp:1938-1963` |
| Retry | `ferrous_source_retry` is not resolved in Qt; no button anywhere | `ui-qt/enginebridge.cpp:480-529`, `:590-624`; `PARITY-MATRIX.md:224` |
| Status polling | `sourceInfo` is called once per selection change, not polled; rows show no state | `ui-qt/PropertiesPanel.qml:55`, `:92-97` |
| Host state | Only pre-flight reports whether the host is beside the exe | `crates/ferrous-preflight-ffi/src/checks.rs:913-941`, `ui-qt/preflightbridge.cpp:226` |
| Payload | The host is staged beside `ferrous_qt.exe` and asserted | `tools/package-qt.ps1:1027-1051`, `:1162-1165`, `:1242` |

The shell can already **run** an `obs_plugin` item (imported or loaded from a collection): creation,
frames, recovery and retry are all engine-side. The gap is authoring and visibility only.

### 1.6 Gaps found while verifying (they change the plan)

| ID | Gap | Evidence | Effect |
|---|---|---|---|
| G1 | **`Host::request` was not serialized across write+wait** (fixed). The stdin lock ended before `wait_reply`, and all callers shared one reply channel, so two concurrent requests could receive each other's reply. **Fixed** by holding a per-host `Exchange` mutex for one whole request/reply pair; replies owed by a request that timed out are counted and discarded by the next request (the host answers in order, so correlation ids would only add a protocol change for no gain). Tests: `crates/ferrous-obs/tests/host_requests.rs` (8 callers × 100 requests, released together; the pre-fix body failed immediately with a swapped reply, e.g. request `0-0` receiving reply `1-0`), timeout-then-success, host-dies-mid-request. `obs_recovery_e2e` re-run: all checks pass, 14 hosts over the run, none left running. | was `crates/ferrous-obs/src/lib.rs:204-214`; callers `crates/ferrous-capture/src/obs.rs:383-390`, `app/src/obs_ui.rs:68-87` | The Qt shell can be a third caller safely now. |
| G2 | **Per-user OBS plugins are not loaded.** The host scans only `<obs_dir>\obs-plugins\64bit` and `<obs_dir>\data\obs-plugins\%module%`. | `tools/obs-host/src/main.rs:352-363`, `:455-469`; no `APPDATA` in `crates/ferrous-obs` or `tools/obs-host` | A plugin installed under `%APPDATA%\obs-studio\plugins` never appears in `List`; an imported source using it fails as "plugin not installed". Either add the directory in the host or state the limitation in the picker. |
| G3 | **`Create` hard-coded the OBS source name** (protocol fixed; capture wiring open). `Command_::Create` now carries `name` (`#[serde(default)]`, additive) and the host uses it, falling back to "Ferrous Studio" when empty; `ObsSource::start_named` sends it. `SourceConfig::ObsPlugin.name` still does not reach it: `ferrous-capture`'s `ObsPluginSource::start`/worker would need to pass the item name to `start_named` (one-line change there, outside this task's files). | was `tools/obs-host/src/main.rs:602-607`; now `crates/ferrous-obs/src/protocol.rs:15-26`, `lib.rs:86`, `:368-392`, host `main.rs:593-616` | Plugins see the caller's name when started through `start_named`; the engine path still uses the default until `ferrous-capture` passes it. |
| G4 | **A host that stays alive but stops producing frames is silent.** Nobody owns the "lost its D3D11 device but did not crash" or "hung after starting" case: `status()` only covers the start/backoff machine, and the slate appears with no text after 5 s. | `crates/ferrous-capture/src/obs.rs:212-249` | Add a frame-age check to `status()` (existing `held` timestamp); no second watchdog. |
| G5 | **`obs_dir()` only checks `%ProgramFiles%\obs-studio`.** | `crates/ferrous-obs/src/lib.rs:47-74` | A per-user or Steam install reads as "OBS isn't installed". Discovery should also try the registry/known locations (unverified which keys OBS writes). |
| G6 | **`settings` is a JSON string in the item, but the catalog field type is `json`.** | `crates/ferrous-core/src/scene.rs:129-135`; `crates/ferrous-ffi/src/capture.rs:491-493`, `:667` | A QML editor that writes `"settings": {…}` is rejected by serde. The bridge must stringify; worth a test. |
| G7 | **Bad settings JSON updates silently no-op.** `Source::update` returns `true` without applying when the string does not parse. | `crates/ferrous-capture/src/obs.rs:642-648` | The form must never emit invalid JSON; a raw editor must parse-check and read back. |
| G8 | **The type list is a full host start, not an enumeration.** `list_types()` spawns a host, loads modules (probing uncached ones in children) and drops it. | `crates/ferrous-obs/src/lib.rs:304-307`; `tools/obs-host/src/main.rs:451-513` | Never call it on the GUI thread or at launch; cache it per process (`STARTUP-UI-BUDGET.md:134-146`, `:419`). |

---

## 2. The Qt path

### 2.1 Discovery: three different questions, one round trip that matters

| Question | Answer source | Cost / notes |
|---|---|---|
| Is the host binary here? | `ferrous_obs::host_path().exists()`; pre-flight already checks it (`checks.rs:913-941`) | Cheap, no spawn. Must be `<exe dir>\ferrous-obs-host.exe` — true in the payload (`package-qt.ps1:1162-1165`), **false in the CMake build tree**, where dev runs need `FERROUS_OBS_HOST` pointing at `target\debug|release`. Say this in the failure UI, not just "missing". |
| Is OBS (libobs 30-32) here? | `ferrous_obs::obs_dir()` (`lib.rs:47-74`) | Cheap; `None` = no spawn possible. Message already says `(or set FERROUS_OBS_DIR)` (`:99`). |
| Which source types can I add? | One `List` round trip to a short-lived host (`lib.rs:216-221`, `304-307`; host `types()` at `main.rs:563-591`) | Expensive: libobs startup + module load/probe. Filters are in the same reply (`filters`) but unused here. |

There is also no engine-side scan to reuse: `ferrous_obs::list_types()` is the only entry point
(`crates/ferrous-obs/src/lib.rs:304-307`), its only caller is egui, and egui caches the result in a
process-global (`app/src/obs_ui.rs:14-52`). The FFI export must own the equivalent cache.

Do **not** reuse the import bridge's "OBS found" as the libobs check: `ferrous_obs_detect_json`
(`crates/ferrous-obsimport-ffi/src/lib.rs:94`) answers "is there an `%APPDATA%\obs-studio` data folder
with scenes/profiles" (`crates/ferrous-core/src/import_obs.rs:627-630`), not "can I load `obs.dll`". The
two can disagree in both directions (data without an install, an install with no data folder), and the
picker's state must be about the install.

**Do not build a separate "installed plugin DLL" inventory.** The host's `List` is the only truthful
answer to "which plugin types exist", because a DLL can load and register nothing (the probe's whole
point). A directory listing would show plugins that never register (UI-only, crashed on load, wrong
architecture) and cannot name their types. If attribution is wanted later ("from
`obs-plugins\64bit\obs-color-source.dll`"), the host would have to enumerate types after each
`obs_init_module` — an additive host change, not a shell feature.

The two OBS plugin directories are not equivalent today: the system one is loaded, the per-user one
(`%APPDATA%\obs-studio\plugins`) is **not** (G2). v1 should say "plugins installed for all users (the OBS
installer's `obs-plugins\64bit`)" in the picker's empty state rather than silently hide user plugins;
adding the per-user directory is a small host change (§7).

### 2.2 One new FFI export: `ferrous_obs_source_types_json`

Adopt the shape `DESIGN-SOURCE-EDITOR.md:205` already proposes, extended with the host paths and the
libobs version so one call drives the whole picker:

```json
{"state":"ready|loading|host_missing|obs_missing|unsupported|error",
 "types":[{"id":"color_source_v3","name":"Color Source","video":true,"audio":false}],
 "count":1,"error":null,
 "host":{"path":"C:\\Program Files\\Ferrous Studio\\ferrous-obs-host.exe","present":true},
 "obs":{"dir":"C:\\Program Files\\obs-studio","found":true,"version":"30.2.3"},
 "cached_age_ms":0}
```

```c
FerrousCode ferrous_obs_source_types_json(struct FerrousEngine *handle, uint32_t refresh, char **out);
```

- `handle`: validated like the capture probes, but no engine state is read (`capture.rs:17-21`,
  `:55-67`) — the picker can open before `FERROUS_EV_ENGINE_STARTED`.
- `refresh` nonzero drops the cache and re-scans; 0 returns the cache and refreshes in the background
  when it is older than a few minutes.
- Implementation: a process-global `LazyLock<Mutex<Option<Cache>>>` in a new
  `crates/ferrous-ffi/src/obs.rs`, filled by one worker thread that calls a new
  `ferrous_obs::list_types_with_version()` (spawn host, `list()`, read the version — today `spawn`
  matches `Reply::Ready{version}` and discards it, `lib.rs:174-179`). Add
  `ferrous-obs.workspace = true` to `crates/ferrous-ffi/Cargo.toml`.
- **Threading contract in the doc comment:** "blocks up to ~30 s on the first call; call from a worker;
  later calls are cache reads". This and `ferrous_obs_properties_json` are the only blocking additions;
  both must say "worker only" in the header, or a QML caller will freeze the shell.
- State mapping: `host_path().exists()==false` → `host_missing` (no spawn attempted);
  `obs_dir()==None` → `obs_missing`; spawn error containing "isn't supported" → `unsupported`;
  anything else → `error` with the string; success → `ready`. While the worker runs, `loading`.
- Filter like egui (`app/src/obs_ui.rs:29-36`): keep `video` types, drop `audio_line*`, and offer a
  "show audio-only sources" switch later (an audio-only `obs_plugin` item draws nothing; the engine has
  no audio-only source presentation today). Sort `name` case-insensitively; OBS's own order is
  registration order and is not meaningful to users.
- The host's `List` also returns filters; ignore them for X-05 (filters are a separate, unbuilt path,
  `OBS_PLUGIN_BRIDGE.md:10`).

### 2.3 Creation needs no new ABI

The bridge builds the item and calls the existing `addSourceJson` (`enginebridge.cpp:2138-2150`):

```json
{"name":"Color Source",
 "source":{"kind":"obs_plugin","type_id":"color_source_v3","name":"Color Source","settings":"{}"},
 "visible":true}
```

- `settings` **must be the string `"{}"`**, not `{}` (G6). The plugin fills its defaults at
  `obs_source_create` (`tools/obs-host/src/main.rs:601-608`); `Properties` later returns them merged
  with the current values (`:646-680`).
- The add call succeeds even when the type is missing or OBS is absent; the failure surfaces on the
  row (§3). That is the engine's contract (`finish_start`, `crates/ferrous-engine/src/lib.rs:6262-6285`)
  and the shell must not treat "added" as "working".
- The item id is returned through `out_id`; `addSourceJson` currently drops it (it only returns a
  `FerrousCode`, `enginebridge.cpp:2145-2149`). To select the new row deterministically the bridge
  should capture the id — the same change the source editor needs. Until then, select by name.

### 2.4 Settings: the plugin's property list, auto-generated

The host already does the introspection: `Properties` walks `obs_properties_t` into the `Property` tree
and returns the source's current settings with defaults (`tools/obs-host/src/main.rs:646-760`, egui's
consumer at `app/src/obs_ui.rs:151-340`). No per-plugin form is written by hand.

Two more FFI exports, both thin registry lookups in the Qt process:

```c
FerrousCode ferrous_obs_properties_json(struct FerrousEngine *handle, uint64_t id, char **out);
FerrousCode ferrous_obs_click_property(struct FerrousEngine *handle, uint64_t id, const char *name);
```

- `ferrous_obs_properties_json` → `{"ok":true,"state":"running|starting|backoff|failed|not_running",
  "properties":[…],"settings":{…},"error":null,"host_pid":1234}`. It resolves
  `ferrous_obs::registry().get(id)` (`lib.rs:363-368`), calls `properties()` (10 s cap) and returns the
  same JSON shape the protocol defines. `state` is derived the way egui does: registry miss means the
  host is not up (`app/src/obs_ui.rs:97-109`), and `source_info`'s text says why (starting/backoff).
  `not_running` covers the idle-stop case (§1.1).
- **Blocking:** up to 10 s per call, and the host handles one command at a time
  (`tools/obs-host/src/main.rs:943-1013`). The bridge must call it on a worker (the `ObsImportBridge`
  worker is the precedent, `ui-qt/obsimportbridge.cpp:82`), never from QML directly, and allow one
  in-flight request per source.
- **Writes go through the existing engine path**, not a new export:
  `ferrous_source_update_json(id, {"source": {…whole config…, "settings": "<json string>"}})`. The
  source's `update()` posts it to the live host without a restart (§1.1). This keeps one write path, one
  collection, one undo story, and means a settings edit while the host is backing off is kept for the
  next start (`crates/ferrous-capture/src/obs.rs:383-390`).
- **Merge, never rebuild.** The draft starts from the host's `settings` object and edits are merged in;
  writing back only the visible fields would drop keys a plugin needs on reload (hidden properties still
  have values). The `json`/`other` fallback shows the raw object.
- **Refetch after a change.** A plugin can change property visibility/enabled or the list contents in
  response to a value (egui marks the form stale and refetches, `app/src/obs_ui.rs:110-135`). The Qt
  form should refetch after Apply (debounced) and keep the current draft when the schema is unchanged.
- **Buttons** are actions, not values: `Click{property}` (`tools/obs-host/src/main.rs:768-791`). Send
  them immediately on a worker (e.g. "Browse…" opened by the plugin itself), then refetch settings.
- **Raw/unknown kinds** (`PropertyKind::Other { obs_type }`, `PropertyKind::Font`): show
  "(not editable here)" like egui (`app/src/obs_ui.rs:312-338`) plus the JSON value, never silently drop
  the key.
- **First-write of defaults** (decision): when the item's `settings` is empty and `properties()` first
  succeeds, write the returned settings once into the item. It makes the collection self-describing and
  an OBS export faithful instead of "defaults implied". It is a collection write right after Add; if
  that is unwanted, skip it and let the plugin's defaults stand.

### 2.5 Does the host need a new request? (honest table)

| Need | Today | Verdict |
|---|---|---|
| List source types | `List` → `Types{inputs,filters}` (`protocol.rs:8-29`, `main.rs:970-973`) | **exists**; only an FFI wrapper + cache is missing |
| Read settings/properties of a running source | `Properties` (`main.rs:989-997`) | **exists** |
| Apply settings | `Update` (`main.rs:998-1001`); reached through the engine's source update | **exists** |
| Button actions | `Click` (`main.rs:1002-1007`) | **exists** |
| Settings form *before* the source exists | none; `Properties` bails "no source yet" (`main.rs:646-649`) | **new request** if wanted: `Describe{id}` (create a throwaway source, read properties+defaults, release) or `Defaults{id}` + a host import of `obs_get_source_properties`. Side effects are real (a capture/browser source would open). Recommend **not** blocking v1 on it; egui creates first too (`app/src/add_source.rs`). |
| The OBS instance name | `Create{name}` exists; the host uses it (`main.rs:593-616`) | **done** in `ferrous-obs` (`ObsSource::start_named`); `ferrous-capture` still starts with the default until it passes the item name |
| Concurrent callers | one `Exchange` mutex per host across write+wait, stale replies counted | **fixed** (G1); tests in `crates/ferrous-obs/tests/host_requests.rs` |
| Per-user plugin dir | not loaded (G2) | **host change** |
| Host still alive but silent | not detected (G4) | **engine status** from the existing held-frame age |

---

## 3. Failure modes (and what the UI shows)

Reuse M1 for every restart; add no second watchdog. The row is driven by
`ferrous_source_info(id)` (`out_error` = status text, `width/height` = picture) plus the host state in
§2.2.

| Case | What happens today | What the UI shows / offers |
|---|---|---|
| **The host is missing** (renamed, dev build tree without `FERROUS_OBS_HOST`) | `ObsPluginSource::start` bails before any thread: "ferrous-obs-host is missing next to Ferrous Studio" (`obs.rs:291-293`). No source object exists, so the engine retries the *start* every 2 s (`engine lib.rs:6188-6193`) and `retry_source` is a no-op (`:6070-6077`). | The picker opens straight into the `host_missing` state: "OBS plugin host not found beside the app" + the resolved path, with no spawn attempted; pre-flight already reports it as warn (`checks.rs:913-941`). An existing `obs_plugin` row shows the error; **no Retry button** (there is no source object to retry). Reinstalling/copying the exe recovers by itself within 2 s. |
| **OBS Studio is missing or 33+** | `obs_dir()==None` → "OBS Studio isn't installed (or set FERROUS_OBS_DIR)" (`lib.rs:96-99`, `obs.rs:288-290`); or the host replies `Error` "libobs X isn't supported (OBS 30 to 32 are)" (`main.rs:394-402`) and exits. | Picker state `obs_missing` / `unsupported` with that text; the entry is disabled rather than creating a row doomed to fail. An existing row keeps its error. No Retry until the environment changes; then the 2 s start loop picks it up. |
| **A plugin crashes on load** | The probe child dies; the module is skipped and the type is simply absent from `List` (`main.rs:493-513`). A source whose `type_id` is absent fails `Create` with "OBS couldn't create a "…" source (is its plugin installed?)" (`:609-611`), then M1. | Picker: not listed. Imported row: the create error, retries 1/5…5/5, then "failed 5 times — retry the source when the plugin is fixed" (`obs.rs:509-524`) and the slate. **Retry** visible (it is a genuine M1 `Failed`). |
| **The plugin crashes mid-render** | Host process dies; `is_alive()` false; M1: hold 5 s, backoff, new host, registry republished. Measured 0.71/1.26/2.26 s and no missing preview samples (`PLUGIN-ISOLATION.md:46-52`). | Row chip `restarting (attempt N/5)` with "next in X s"; the picture freezes then slates; an `error` event then an `info` event in the log. No dialog, no preview stall. |
| **The plugin never answers** | `Create`/`Properties`/`Update`/`Click` time out at 10 s (`lib.rs:204-214`); the initial `Ready` at 30 s (`:174-179`); a failed `ObsSource::start` drops the host (2 s grace then kill, `:248-264`). Then M1. | Form: spinner + "reading settings… (can take 10 s)", one request in flight, cancel just closes. Row: `starting` for the first ~30-40 s (first start is silent, `obs.rs:470-477`), then the backoff text. Never a frozen window: the calls live on a worker. |
| **Host alive but silent** (its D3D11 device reset, a plugin hung after starting) | Nothing detects it: `status()` is `None`, `latest_frame` stops, the last frame ages out to the slate with no text (G4). | v1: row shows "live" (size retained) while the picture is a slate — misleading. Fix with a frame-age status in `obs.rs::status()`: "no picture from the plugin for N s". Reuses the held timestamp and the existing status field; does not restart anything. |
| **Device loss in the engine (M2)** | M2 rebuilds the compositor and repeats the last picture; stages 1-3 are merged (`REBUILD-PROGRESS.md:128`, `:145-148`). The OBS source is CPU frames over TCP, so it is unaffected directly; the host has its **own** libobs D3D11 device, which M2 does not touch. | No new UI. The shell-visible signal is `ferrous_engine_stats_json`'s `gpu` object (`recovering`, `resets`, `reason`, stage 4); the FFI still does not emit `FERROUS_EV_DEVICE_LOST` (`crates/ferrous-ffi/README.md:620`). The plugin source needs nothing. A host device loss is either a host crash (M1) or the silent case above. |
| **The source is hidden/idle** | After 10 s hidden, the engine drops the source, so the host exits (`engine lib.rs:6135-6160`). | Properties shows "not running (hidden) — turn the source on or set Keep running to edit" instead of an error; live settings stay in the collection. |
| **Remove the source** | `ferrous_source_remove` → source retired on a helper thread → worker stops → host `quit`, 2 s, kill; registry entry removed (`obs.rs:576-599`, `engine lib.rs:6248-6258`). | Row disappears; no orphan (`PLUGIN-ISOLATION.md:52`). If the host is hung in a plugin call the drop still kills it after 2 s. |

**Retry rules** (do not duplicate X-07's design): `ferrous_source_retry` is harmless for a healthy
source but a no-op when no source object exists, so a button must only appear where it can act. Show
**Retry** on `plugin`/`obs_plugin` rows whose text is M1's give-up form ("failed 5 times" / "attempt
N/5"). For a failed *start* (host/OBS missing, unknown type) the engine already re-tries every 2 s
(`engine lib.rs:6188-6193`): show the error and, in the picker, a **Reload types** action — a Retry on
the row would be a placebo. This text classification is the stopgap §8 Q3 replaces with a structured
status. Do not claim "gave up" for capture sources (they retry forever).

---

## 4. Security and isolation

- **Why out-of-process matters.** A plugin DLL is arbitrary native code linked against `obs.dll`; it can
  crash, corrupt its heap, block, or `abort()` on unload (`tools/obs-host/src/main.rs:451-454`, `:920-930`).
  In-process that is Ferrous's crash. Out-of-process the blast radius is one host, which is exactly what
  M1 is measured to recover from (`PLUGIN-ISOLATION.md:8-16`, `:46-52`). It is also where the GPL libobs
  and the plugin's own code live — one process away from the Qt shell, not linked into it
  (`OBS_PLUGIN_BRIDGE.md:69`).
- **It is not a sandbox.** `Host::spawn` uses a plain `Command` — same user, same integrity level, no job
  object, no restricted token, no AppContainer (`crates/ferrous-obs/src/lib.rs:102-116`). A plugin can
  read/write any file the user can, open the network, and inspect other same-user processes. The boundary
  buys *stability*, not *least privilege*; say so in the docs and do not imply otherwise.
- **What the host touches.** The OBS install read-only (DLLs, data paths, `main.rs:352-363`); a private
  config dir `%TEMP%\ferrous-obs-host-config` (`:403-408`), so the user's real OBS profile/scenes/plugin
  config are **not** opened and a plugin cannot rewrite them; a loopback socket; a log at
  `%TEMP%\ferrous-obs-host.log` (`lib.rs:110-114`). It never sees the Ferrous collection or settings
  (nothing passes them).
- **What the shell must not do.**
  1. Never `LoadLibrary` `obs.dll` or a plugin DLL in the Qt process, and never call libobs from QML or
     the bridge. The only interface is the helper (FFI → `ferrous-obs` → host).
  2. Never run `list_types`/`properties`/`click` on the GUI thread (10-40 s worst case) or at launch
     (`STARTUP-UI-BUDGET.md:134-146`, `:419`).
  3. Never spawn its own host/watchdog; `ferrous-obs` owns spawn, epoch, restart and teardown. A second
     spawner would produce orphan hosts and violate the M1 measurement.
  4. Never kill host PIDs from QML. Remove/stop the source and let the engine retire it; the M1 budget
     covers failures.
  5. Never copy plugin frames itself; the engine's `Source` path owns them (CPU today; M4 later).
- **Orphan safety.** When Ferrous dies hard, the host's stdin closes, its reader thread ends, and the
  command loop exits into `obs_shutdown` (`tools/obs-host/src/main.rs:943-958`, `:1013`). A host stuck
  inside a plugin call cannot notice; that is why the payload should stay on the tested OBS range and
  why a future job object would be the hardening step (not required for X-05).

---

## 5. UI

### 5.1 Add Source

- **Now (unblocked):** one extra `MenuItem` — "OBS Plugin…" — in the existing menu
  (`ui-qt/SourcesPanel.qml:330-338`) that opens the picker dialog. It creates through `addSourceJson`
  (§2.3), so no catalog work is a dependency.
- **Target (with the source editor):** the entry comes from `ferrous_source_kinds_json`'s existing
  `obs_plugin` kind (`crates/ferrous-ffi/src/capture.rs:663-671`) with `creatable: "pick-first"` and
  `needs_pick: ["type_id"]` (`DESIGN-SOURCE-EDITOR.md:180`). The QML must not learn a second table; when
  the editor lands, delete the hard-coded item.
- **Section:** Plugins, beside `plugin`, per the source-editor grouping (`DESIGN-SOURCE-EDITOR.md:262`).
  Disabled with the state reason when `state != "ready"` (`:279-280`).

### 5.2 Plugin/type picker

`ObsSourceDialog.qml` (one popup, used by Add Source and by "re-pick" later):

- Title "Add an OBS plugin source"; a `TextField` filter; a `ListView` of `types` showing `name` and the
  `id` in mono/faint (the id is what the collection stores and what users paste into issue reports).
- States, from `ferrous_obs_source_types_json`: `loading` (spinner, "Starting the OBS plugin host…
  first run can take a few seconds"), `host_missing` / `obs_missing` / `unsupported` / `error` (the text
  + a "How to fix" line: install OBS 30-32, or copy the host beside the app), `ready` with zero video
  types ("OBS is installed but no plugin source types were found").
- Buttons: Refresh (calls with `refresh=1`), Cancel, Add (disabled until a row is picked).
- One name field (defaults to the type's display name), used as the Ferrous item name.
- Keyboard: Up/Down/Home/End/Enter/Esc, focus returns to the `+` button
  (`A11Y-AUDIT.md` conventions); integer `font.pixelSize` only (Qt 6.8.3 gotcha, `CLAUDE.md`).

### 5.3 Properties: an "OBS Plugin" body

The Properties dock gains a Source tab (the source-editor design, `DESIGN-SOURCE-EDITOR.md:293-343`);
for `obs_plugin` that tab is an **auto-generated form**, not a per-plugin QML file:

| OBS `PropertyKind` | Qt control | Notes |
|---|---|---|
| `bool` | `CheckBox` | |
| `int` / `float` | `SpinBox` / `Slider` + value chip | use `min/max/step/suffix`; integers only when the step is integral |
| `text` | `TextField` / `TextArea` | `password` → `echoMode: TextInput.Password`; `info` → label only |
| `path` | `TextField` + Browse | `directory` → folder dialog; `save` → save dialog; `filter` as the dialog filter |
| `list` | `ComboBox` | preserve the JSON value type of each item (`(name, value)` pairs); a float list must not become a string |
| `color` | `ColorDialog` | OBS stores `0xAABBGGRR` (`app/src/obs_ui.rs:297-310`); convert to/from QML `#AARRGGBB`. `alpha:false` keeps 255 |
| `button` | `Button` | calls `ferrous_obs_click_property`, then refetch |
| `font` | face text + size spin | `{"face","size"}` object (`app/src/obs_ui.rs:312-330`) |
| `group` | `GroupBox` + recursion | `visible`/`enabled` from the host |
| `other` | "not editable here" + raw JSON | never drop the key |

- Row header: type display name, type id, "OBS plugin" chip, host PID (faint, for bug reports), and the
  state line (`running` / `starting` / `not running (hidden)`).
- Buttons: **Apply** (whole `source` once, §2.4), **Revert** (re-read the collection), **Refresh**
  (re-read the plugin's properties), **Retry** (only when the row is failed, §3).
- Apply is explicit for consistency with the source editor and because every apply is a host round trip
  on a single-command loop. A debounce is optional (300-500 ms) if live-feel is wanted; OBS itself
  applies on OK.
- Read-back is the proof: after Apply, re-read the collection and the properties and show the stored
  value; a rejected update or a dropped key surfaces as text, not a no-op.

### 5.4 Source status row

- A chip on the `SourcesPanel` row for `obs_plugin`/`plugin`: `starting` (spinner dot),
  `restarting N/5` (warning), `failed` (error), `live` (normal), `hidden/not running` (faint).
- Tooltip = the full `source_info` text (including "next in X s"), which the engine already produces
  (`crates/ferrous-capture/src/obs.rs:232-249`).
- Data: a 1 Hz status pass in the bridge for rows of those two kinds only (one `ferrous_source_info`
  each), plus the existing 50 Hz event poll for the log (`ui-qt/enginebridge.cpp:2323-2351`). Do not
  poll every source; capture sources have no status text. `FERROUS_E_AGAIN`/`_BUSY`/`_NOT_RUNNING` from
  `source_info` (`crates/ferrous-ffi/src/scenes.rs:768-771`) mean "no answer yet", not a source error —
  keep the previous chip.
- Also fix the Properties readout wording: today any non-empty `error` is shown as "source error: …"
  (`ui-qt/PropertiesPanel.qml:55-61`), so a recovering host reads as an error. For
  `obs_plugin`/`plugin`, label it "OBS plugin status" and only colour it as an error when it says
  "failed" — better, expose the two fields separately (§8 Q3).
- No toast-only reporting: the row is always the primary surface.

### 5.5 Themes and accessibility

Graphite/Glass/Broadcast (`ui-qt/Theme.qml:17-23`). The picker and form use tokens only
(`Theme.panelFill/lineSoft/muted/faint`), `Accessible.name` on every generated row and field (the label
plus the current value), focus returns to the opener, no fractional font sizes, and a 125 % DPI pass
(`A11Y-AUDIT.md`, `UI-REFRESH.md`). The form must scroll (plugins can expose 50+ properties).

---

## 6. Acceptance

### 6.1 What needs a real OBS install and what can be faked

- **Real:** the type picker and the settings form need OBS Studio 30-32 with a plugin that registers a
  source type. OBS's **built-in Color Source** (`color_source_v3`) is enough and is what the existing
  e2e uses (`crates/ferrous-engine/tests/obs_plugin_e2e.rs:125-138`) — no third-party plugin is required.
  A third-party plugin is only needed to claim third-party compatibility.
- **Real, no OBS:** the recovery half. The M1 e2e uses the test binary as a stand-in host speaking the
  same protocol (`crates/ferrous-engine/tests/obs_recovery_e2e.rs:1-21`, `:48`). A ~30-line fake host can
  be pointed at with `FERROUS_OBS_HOST` to screenshot every UI state (starting/backoff/failed/live)
  without OBS — the shell must not know the difference.
- **Faked failure cases without code:** rename `ferrous-obs-host.exe` (host missing), point
  `FERROUS_OBS_DIR` at an empty directory (host starts and fails "loading …obs.dll"), add an
  `obs_plugin` item with a bogus `type_id` through `set_collection` (create failure → M1 → Failed),
  hide a source for >10 s (not-running state).

### 6.2 Cases

**AC-1 — add a source end to end.** Add Source → OBS Plugin… → the picker shows "Color Source"
(`color_source_v3`) with `video:true`; Add. Assert: one item appears with `kind:"obs_plugin"`,
`settings` is a JSON **string**, the item id is returned/selected, the preview shows the plugin's
picture within 10 s, `source_info` reports its native size, and no second item is created. (On a machine
without OBS, assert the picker opens into `obs_missing` with that text, Add is disabled, and no row is
created.)

**AC-2 — see and edit its settings.** Properties → Source tab lists the plugin's fields from the host
(`color`, `width`, `height` for the color source). Change the colour, Apply. Assert: the collection's
`settings` string changed and contains no dropped keys; the picture changes within ~1 s; the host PID is
unchanged (no restart); no "attempt N/5" text appeared. Repeat Apply unchanged: no request storm, no
picture blink.

**AC-3 — kill the host and watch M1 recover.** With stream+record running (or just the preview), run
`Stop-Process -Id (Get-Process ferrous-obs-host).Id -Force`. Assert: the picture holds (no missing
preview samples) for < 5 s; the row chip shows "attempt 1/5, next in …"; a replacement host exists and
its frames reach the canvas within ~5 s; the item id is unchanged; an `error` then an `info` event are
in the log; no orphan host (`PLUGIN-ISOLATION.md:57-62` is the reference).

**AC-4 — bounded give-up and Retry.** Break the plugin (an OBS dir that cannot load its DLL, or a fake
host that always exits). Assert five starts at 0.5/1/2/4/8 s, then `failed` with the slate and the Retry
button; restore the environment; Retry → recovers without re-adding the source, same id, picture returns.

**AC-5 — host and OBS missing.** Rename the host exe and restart the shell: the picker opens into
`host_missing` with the resolved path and Add stays disabled; an existing `obs_plugin` row shows the error
and the preview keeps running for the rest of the scene. Repeat with OBS renamed: the message names OBS
30-32. No crash, no modal, no Retry that pretends to work.

**AC-6 — remove.** Remove the source. Assert: the row disappears, the host process exits within ~2 s,
the registry entry is gone (egui's properties would no longer find it), no orphan, the preview continues.

**AC-7 — evidence in three themes.** `--verify` exit 0, zero QML warnings, screenshots of (a) Add Source
with the OBS entry, (b) the picker `ready`, (c) the picker `obs_missing`, (d) the settings form,
(e) the row chip in `restarting`/`failed` with Retry — each in Graphite, Glass and Broadcast, using the
existing capture helper (`ui-qt/ObsImportDialog.qml:5-12` shows the pattern for the OBS import dialog). Also
run the existing source/transform and settings verify cases (no regression), and one `gpu-probe` /
`ferrous_engine_stats_json` read before/after adding a source, because a running source starts a libobs
D3D11 device in the helper.

---

## 7. Effort and order

Agent-hours for the minimum credible version (video types, create, auto form, row status/retry, evidence).
It overlaps the existing prices for X-05 (20-32), X-06 (16-24) and X-07 (8-12)
(`PARITY-MATRIX.md:222-224`, 44-68 combined) plus the bridge/catalog work `DESIGN-SOURCE-EDITOR.md` already
prices (§6 packages 4 and 7); the OBS-specific delta is the picker and the generated form.

| # | Work package | Host/engine | FFI | Bridge/UI | Total |
|---|---|---|---|---|---|
| 0 | **Serialize `Host::request`** (G1) + a two-thread test — **done** (`crates/ferrous-obs/tests/host_requests.rs`) | 2-3 | — | — | **2-3** |
| 1 | `ferrous_obs_source_types_json` + `list_types_with_version` + cache/worker/state mapping + tests | 1-2 | 8-12 | — | **9-14** |
| 2 | `ferrous_obs_properties_json` + `ferrous_obs_click_property` + canonical property JSON + tests | — | 8-12 | — | **8-12** |
| 3 | Bridge: resolve + bind the three exports, `sourceConfig(id)` from the collection, add-id capture, 1 Hz status pass, `ferrous_source_retry` | — | — | 8-12 | **8-12** |
| 4 | Add Source entry + `ObsSourceDialog` (states, filter, refresh, keyboard) | — | — | 6-10 | **6-10** |
| 5 | `ObsPropertyField.qml` + OBS form (all `PropertyKind`s, colour conversion, merge/apply/revert/refetch) | — | — | 12-18 | **12-18** |
| 6 | Row chip + Retry + banner wording + hidden/not-running state | — | — | 5-8 | **5-8** |
| 7 | Evidence: AC-1..AC-7, three themes, fake host, a11y/DPI, docs | — | — | 6-10 | **6-10** |
| | **Core total** | **3-5** | **16-24** | **37-58** | **56-87** |

Optional, in value order (not needed to close X-05/X-06):

| Work | Total |
|---|---|
| G4: frame-age status in `ObsSource::status()` (no GPU change) | 1-2 |
| G3: additive `Create{name}` (protocol + host + one test) | 1-2 |
| G2: load `%APPDATA%\obs-studio\plugins\64bit` (+ its data path) and probe it | 3-5 |
| G5: `obs_dir()` discovery (registry, `%LOCALAPPDATA%`, Steam) — verify the keys first | 2-4 |
| Pre-create `Describe`/`Defaults` (host import of `obs_get_source_properties` + protocol) | 4-6 |
| Per-type attribution ("from which DLL") | 2-4 |

**Order:** 0 → 1 → 3 → 4 (a source can be created and rendered with no form) → 2 → 5 → 6 → 7. Do 0
first: it is a correctness bug the moment a second caller exists. Do not start 5 before 2 (the form needs
the property JSON) and do not start 4 before 3 (the picker needs the cached type list).

---

## 8. Open questions

1. **Per-user plugins (G2):** add the directory in the host now, or ship "plugins installed for all
   users only" and document it? Recommendation: add it; third-party plugins are commonly installed
   per-user and the absence looks like a Ferrous bug.
2. **Pre-create settings:** create-then-edit (egui's behaviour) or a throwaway `Describe` so Add can show
   the form first? Recommendation: create-then-edit for v1. A throwaway source can open a device or a web
   page, and OBS's own dialog creates first too.
3. **Status text vs error:** `ferrous_source_info` multiplexes them (`scenes.rs:762-771`,
   `engine lib.rs:4850-4866`). Should the ABI grow `ferrous_source_status_json(id)` returning
   `{state, attempt, max, next_ms, text}` so the UI stops string-matching M1's wording? Recommendation:
   yes, but as a follow-up; v1 shows the text and uses the "failed 5 times" / "attempt N/5" wording to
   decide whether Retry can act (§3).
4. **Audio-only OBS sources:** hide them (egui does, `app/src/obs_ui.rs:33`) or offer them with a "video:
   none" row? Recommendation: hide in v1, note it in the picker's help; the source model has no
   audio-only presentation.
5. **`name` (G3):** rename the catalog field to "Item name" and keep the hard-coded OBS name, or send it?
   Recommendation: send it (additive) — plugins that use the source name are otherwise all called
   "Ferrous Studio", and two instances are indistinguishable to the plugin.
6. **Defaults written back:** write the plugin's default settings into the item on first open (§2.4), or
   leave `{}`? Recommendation: write once; it is what makes an import/export round trip faithful.

---

## Appendix — what I could not verify

- **No build, no run, no OBS.** Every runtime claim is a code/doc read. I did not launch the Qt shell,
  add a source, or capture a screenshot. `OBS_PLUGIN_BRIDGE.md:3-8` still says the Windows `obs.dll`
  path is type-checked but not run there; `obs_plugin_e2e` runs only when OBS 30-32 is installed
  (`crates/ferrous-engine/tests/obs_plugin_e2e.rs:14-39`). Whether that test has passed on this machine
  is unknown to me.
- **libobs API for a pre-create form.** `obs_get_source_properties` / `obs_source_get_defaults` are
  libobs exports, but they are **not** in the host's loaded table (`tools/obs-host/src/main.rs:104-177`).
  I did not open the libobs 30 headers to confirm their signatures or side effects; treat §2.5's
  "Describe" as a candidate, not a plan.
- **OBS install locations** (registry keys, Steam, `%LOCALAPPDATA%`) and the exact per-user plugin
  layout are OBS facts I did not verify in this repository. What *is* verified is that the host reads
  only the system directory (G2).
- **GPU/VRAM cost of a running source.** No `gpu-probe` run. The host creates its own D3D11 device
  (`tools/obs-host/src/main.rs:540-561`) and each frame is a CPU copy, so the cost is real but
  unmeasured; AC-7 requires the before/after.
- **Type-list latency** on a cold `modules.json` cache: the 15 s probe cap × uncached modules
  (`tools/obs-host/src/main.rs:837-872`) bounds it, but I did not measure a real OBS install. The 30 s
  `Ready` timeout (`crates/ferrous-obs/src/lib.rs:174-179`) could itself expire on a machine with many
  slow plugins — worth measuring before promising "ready in a few seconds".
- **QML control limits** for a 50-property form (scroll + focus + 125 % DPI) are design assumptions, not
  observed in the 6.8.3 build.
- **Line numbers** are from the tree at `5247061` plus the other agents' uncommitted `ui-qt` edits; the
  catalog itself is committed (`f6050e5`). They will shift again as the source editor and studio mode land.
