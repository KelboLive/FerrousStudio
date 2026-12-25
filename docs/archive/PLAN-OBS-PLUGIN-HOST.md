# OBS plugin host in the Qt shell: patch notes, Qt plan, verify cases

Base: `ui/modern-shell` @ `d3238e8`. Companion file: `obs-plugin-host.patch`.
Builds on `docs/DESIGN-OBS-PLUGIN-HOST-QT.md` (the earlier note) and on the `feat/source-editor` bridge
(`2c6579d`), whose `enginebridge.h` I read. I did not duplicate the source-editor plan.

**Nothing here was compiled or run.** The authoring sandbox has no cargo, no Qt and no OBS. The patch
passes `git apply --check` against `d3238e8` with a temporary index, and that is the only check made.
Every test in it is unverified; each is listed in §1.6 with what it would prove. Anything that depends
on a fact about OBS itself that I did not check in this repository is marked **(unverified)**.

---

## 1. Deliverable 1: the Rust patch

### 1.1 What it changes

| File | Change |
|---|---|
| `crates/ferrous-obs/src/types.rs` (new) | The scan and its cache: `scan()`, `TypesCache`, `normalise()`, `classify()`, `HostState`, `Reason`, `Scan`, `Snapshot`. Pure parts are unit-tested. |
| `crates/ferrous-obs/src/lib.rs` | Re-exports the above. `Host` keeps the libobs version from `Ready` (`version()`), and a lock-free frame clock (`frame_age()`, `uptime()`). `obs_dir()` tries more places. New `user_plugins_root()` and `user_plugin_dirs()`. New `list_types_with_version()`. Unit tests. |
| `crates/ferrous-obs/src/protocol.rs` | `TypeInfo.output_flags: u32`, `#[serde(default)]`. |
| `crates/ferrous-ffi/src/obs.rs` (new), `lib.rs`, `Cargo.toml` | Two exports (§1.2). One new workspace dependency edge, `ferrous-obs`; no external crate. |
| `tools/obs-host/src/main.rs` | Sends `output_flags`; loads per-user plugins after the system ones. |
| `crates/ferrous-capture/src/obs.rs` | `silent_status()`: a status string for a live host that has gone quiet. |
| `crates/ferrous-obs/tests/host_requests.rs` | The fake host gains `List` modes (`error`, `slow`, `empty`, `dups`); six new checks; the existing `TypeInfo` literal gets the new field. |

`ferrous.h` is **not** in the patch: it is generated. Regenerate with cbindgen and run
`crates\ferrous-ffi\tests\header\check.bat`; two declarations should appear and nothing else should move.
The patch touches no `capture.rs`, `scenes.rs` or `ferrous-ffi/tests/abi.rs`, so it does not collide
with `feat/source-editor`, which does not touch `lib.rs` or `Cargo.toml` of `ferrous-ffi` either.

### 1.2 The export

```c
FerrousCode ferrous_obs_source_types_json(struct FerrousEngine *handle, char **out);
FerrousCode ferrous_obs_source_types_refresh(struct FerrousEngine *handle);
```

You asked for `(handle, out)` plus "a refresh entry", so refresh is its own call rather than a flag.

```json
{"state":"ready","reason":null,"message":null,
 "host":{"path":"C:\\...\\ferrous-obs-host.exe","present":true},
 "obs":{"dir":"C:\\Program Files\\obs-studio","found":true,"version":"30.2.3"},
 "count":2,"limit":512,"truncated":false,
 "types":[{"id":"color_source_v3","name":"Color Source","video":true,"audio":false,
           "output_flags":1,"duplicate_name":false}],
 "age_ms":0}
```

| `state` | Meaning | `reason` |
|---|---|---|
| `not_found` | Nothing was started. Never cached (it is two `stat`s), so a fixed install shows at once. | `host_missing`, `obs_missing` |
| `starting` | Another thread is scanning; `types` is the previous list, or empty. | null |
| `ready` | Cached until `refresh`. Zero types is still `ready`. | null |
| `error` | A host started and failed; `message` is its text. Cached 30 s so a broken install does not cost a 30 s start per call. | `unsupported_obs`, `start_failed`, `timeout`, `list_failed` |

- **Bounded:** 512 types, `truncated` says so. Video types sort first, then name (case-insensitive), then id.
  Repeated and empty ids are dropped; types that share a name are both kept and marked `duplicate_name`.
- **Null-safe:** a null handle or null `out` is `FERROUS_E_INVALID` and writes nothing; free with
  `ferrous_string_free`.
- **No new thread.** The export **blocks the calling thread** for a scan (up to the 30 s host start plus
  a 10 s request) and says "worker only" in its doc. A second caller during a scan gets `starting` at
  once, so two shell threads cannot start two hosts. `refresh` only drops the cache (non-blocking); the
  next `_json` call pays for the scan. There is no background refresh and no expiry on a `ready` list:
  a plugin installed while the app runs needs a Refresh.
- **Panic safety:** the in-flight flag is cleared by a drop guard, so a panicking scan cannot leave the
  cache stuck on `starting` (test included).
- `host.present`/`obs.found` are read at call time, so the picker can say which path it looked at.

### 1.3 Does the protocol need a new request? No.

`List` already returns `Types{inputs,filters}` with `id`, `name`, `video`, `audio`, and the host already
computes libobs's output flags (`tools/obs-host/src/main.rs`, `types()`). What was missing:

- the **version**, which `Host::spawn` read and threw away: now kept;
- the **flags**, now sent as one additive field.

Compatibility, both directions: an old host omits `output_flags` (reads as 0, "unknown"); an old Ferrous
ignores the field (serde does not deny unknown fields). An old host that answers `List` with an `Error`
reply surfaces as `state:"error"`, `reason:"list_failed"` with the host's text, immediately, not at the
timeout (checked in `types_old_host_error`). A host that never answers is `timeout` after the existing
10 s. `Host::request` serialisation and both timeouts are untouched.

### 1.4 The three defects

| Defect (from the earlier note) | Still there? | What the patch does |
|---|---|---|
| **G2: `%APPDATA%\obs-studio\plugins` is never scanned.** | Yes (`tools/obs-host/src/main.rs` loaded only `<obs_dir>\obs-plugins\64bit`). | After the system modules, the host loads each `<root>\<name>\bin\64bit` with data in `<root>\<name>\data` (`user_plugin_dirs`, pure and tested on a temp tree). Probe children skip it. **(unverified)** The layout is my recollection of OBS's per-user convention, not something I could check here. **(unverified)** A per-user module is probed with the system data path, so a plugin that fails *only* because its data dir is missing could be skipped by the probe; the cache then remembers the skip. Test with one real per-user plugin before relying on it. |
| **G5: `obs_dir()` only checks `%ProgramFiles%`.** | Yes. | Candidates, in order: `%ProgramFiles%`, `%ProgramW6432%`, `%LOCALAPPDATA%\Programs\obs-studio`, `%LOCALAPPDATA%\obs-studio`, the default Steam library. A candidate counts only if `bin\64bit\obs.dll` exists. `FERROUS_OBS_DIR` still wins and is still returned as given. **The registry is not consulted**: I did not verify which keys OBS writes. |
| **G4: a silent host shows no text.** | Yes, and it is worse than described. | `latest_frame()` refreshes its hold timestamp on every call, so a host that stops producing frames **never reaches the offline slate**: the last picture freezes with no text. The patch adds `silent_status()`: "OBS plugin host is running but has sent no picture for N s" at 5 s, and "...has not produced a picture yet" if none arrived in the first 15 s. It appears only when there is no restart text. **It does not change the picture.** Whether a frozen picture should become the slate is an engine decision I left alone. **(unverified)** The host sends no frame while a source has zero size (`on_draw` returns early), so a plugin that legitimately has no size for >5 s (a page still loading) would show the text; the wording says what is observed and does not say "failed". |

### 1.5 Things the patch deliberately does not do

- **No `ferrous_obs_properties_json` / `ferrous_obs_click_property`.** The settings form needs them (§2.6);
  you scoped Deliverable 1 to the type list.
- **M1 and an unsupported OBS: fixed (2026-12-04).** An OBS outside 30-32 is a deterministic failure and
  the host says so before libobs starts (`libobs X isn't supported (OBS 30 to 32 are)`), so the source
  worker (`crates/ferrous-capture/src/obs.rs`) classifies that one error as **permanent**: one host
  start, one event carrying the host's text, no backoff and no further starts. The source stays in
  `failed` and `ferrous_source_retry` still works — it starts the budget over, because the user may have
  installed a supported OBS. Every other failure (crash, timeout, missing plugin, silent host) keeps the
  0.5+1+2+4+8 s path unchanged. The status keeps the `host failed` stem, so §2.4's `failed`/`canRetry`
  classification and the Retry button apply as written. Evidence, with a stand-in host that counts
  starts (`crates/ferrous-capture/tests/obs_permanent.rs`): `unsupported` gives 1 start and 1 event in
  2.5 s, `crash` still gives the first host plus 5 restarts over 18.6 s, and a retry after the permanent
  failure gives exactly 1 more start.
- **No header edit**, as above.

### 1.6 Tests (all unverified here)

| Test | Where | Proves |
|---|---|---|
| empty list is `ready`, zero types | `types.rs` | not an error |
| video-first, name-insensitive sort | `types.rs` | picker order |
| duplicate names both kept and marked; repeated/empty id dropped; blank name falls back to id | `types.rs` | list hygiene |
| cap at 512 and `truncated` | `types.rs` | bound |
| error classification by text | `types.rs` | `reason` strings |
| ready cached; refresh forces exactly one scan; error remembered for the TTL then retried; `not_found` never cached | `types.rs` | cache rules, no sleeps |
| caller during a scan gets `starting`; panicking scan does not wedge; scan invalidated mid-flight is not cached | `types.rs` | concurrency edges |
| JSON shape for ready/empty/host_missing/error/duplicates; null handle and null refresh are `E_INVALID` and write nothing | `ferrous-ffi/src/obs.rs` | the contract |
| install candidate order, de-duplication, per-user fallback, none found | `ferrous-obs/src/lib.rs` | G5 |
| per-user plugin folders sorted; non-plugin skipped; missing root empty | `ferrous-obs/src/lib.rs` | G2 |
| frame clock: no age before a frame, age grows | `ferrous-obs/src/lib.rs` | G4 |
| silent status thresholds and inclusive edge | `ferrous-capture/src/obs.rs` | G4 |
| via the fake host: shape and version, empty, duplicates, old-host error (fast, `list_failed`), timeout (`timeout`, >=10 s), host binary missing (`host_missing`) | `tests/host_requests.rs` | the real `scan()` end to end |

Not covered: the `obs_missing` branch of `scan()` (it depends on whether OBS is installed on the test
machine), and the host's own `output_flags`/per-user loading (they need a real libobs).

Run, then format (about 20 added lines exceed 100 columns and `catalog`-style arms will be reflowed):

```
git apply --ignore-whitespace obs-plugin-host.patch      # working files are CRLF, blobs LF
cargo fmt --all
cargo test -p ferrous-obs
cargo test -p ferrous-obs --test host_requests -- --nocapture
cargo test -p ferrous-ffi -p ferrous-capture
cargo clippy -p ferrous-obs -p ferrous-ffi -p ferrous-capture -p ferrous-obs-host --all-targets -- -D warnings
# regenerate ferrous.h with cbindgen, then: crates\ferrous-ffi\tests\header\check.bat
```

---

## 2. Deliverable 2: the Qt plan

### 2.1 What the source-editor branch already gives us

`feat/source-editor` (`2c6579d`) has the bridge but, in the tree I read, no QML yet. Already there:
`sourceKinds`, `sourceKindGroups`, `deviceListStates`, `sourceStates`, `choicesFor(source)`,
`refreshChoices(source)`, `refreshDeviceLists`, `refreshSourceStates`, `addSourceFromSource`,
`applySourceConfig`, `sourceConfig`, `editSourceField`, `kindInfo`, and the two `inject...ForVerify`
hooks. Its catalog **already** has `obs_plugin` as `pick-first` with `needs_pick: ["type_id"]` and
`type_id` as a `choice` over `"obs_plugins"`. So the catalog change you asked for is done; two corrections:

- The field is **`type_id`**, not `source_type`; there is no `source_type` anywhere in the model.
- `settings` is a **JSON string** in the model (`SourceConfig::ObsPlugin.settings: String`), not an
  object. A pick therefore writes `{"kind":"obs_plugin","type_id":"<id>","name":"<display name>",
  "settings":"{}"}`; an object would be rejected by serde. The editor's field adapter rule (data, not a
  kind table): *a `json` field whose catalog default is a string is written back as a string*.

### 2.2 Bridge: extend, do not add

All in `enginebridge.h/.cpp` (shared with the source-editor work; sequence these after it lands).

| Change | Detail |
|---|---|
| Resolve two symbols | `ferrous_obs_source_types_json`, `ferrous_obs_source_types_refresh`, both optional (an older DLL still starts) and added to the readiness list. |
| `captureListBlocking(which, ...)` | Add `which == 3`: obs types. It already runs on the worker and is serialised against `reset()`; pass `refresh` to call the refresh export first. Never on the GUI thread, never at launch. |
| `refreshChoices("obs_plugins")` | New branch: `lists << "obs_plugins"`. The picker's Refresh button passes refresh. |
| `choicesFor("obs_plugins")` | New branch. Row = `{key: id, label: name (+ " (id)" when duplicate_name), detail: id + audio/video words, value: id, sourceText: <ready config above>}`. Audio-only types (`video:false`) are hidden by default. |
| `deviceListStates["obs_plugins"]` | `idle / loading / ready / error`, same as the other lists. |
| `obsHost` (QVariantMap property, NOTIFY `deviceListsChanged`) | `{state, reason, message, version, hostPath, hostPresent, obsDir}` straight from the export; the picker's empty states read it. |
| `injectObsTypesForVerify(json)` | Verify hook, same pattern as `injectDeviceListsForVerify`. |
| `retrySource(id)` | Binds `ferrous_source_retry` (resolved nowhere in `ui-qt` today). Returns the `FerrousCode`; the shell treats it as a request. |
| `sourceStateFor` additions | For `obs_plugin` rows add `statusKind` and `canRetry` (table in §2.4). `refreshSourceStates` already polls `ferrous_source_info`; restrict the OBS-specific polling to `obs_plugin`/`plugin` rows, 1 Hz. |

Not added: no call to libobs, no host spawning, no PID handling in the shell, no new thread type (the
existing device-list worker is reused).

### 2.3 Add Source and the type picker

- **Add Source entry:** none to write. `obs_plugin` appears in the **Plugins** section from the catalog
  (`group:"plugins"`), `pick-first`. When `obsHost.state != "ready"` the row shows the state word and the
  reason and is disabled, but opening the picker is still allowed so the user can read the message and
  Refresh.
- **Picker:** the source editor's `SourcePicker.qml`, **not a copy**. It renders `choicesFor(source)`
  for the field's `source` name. OBS needs two things from it that are generic, not OBS-specific, and I
  ask the source-editor owner to build them so the two plans do not fork the component:
  1. a **status block** above the list, driven by `deviceListStates[source]` plus an optional
     `{state, message, actions}` object (OBS fills it from `obsHost`: spinner + "Starting the OBS plugin
     host. The first run can take a while." while `loading`; the reason and a "how to fix" line when
     not ready; "OBS is installed but reports no source types." for an empty ready list);
  2. a second text line per row (`detail`), already in the `choicesFor` row shape.
  If the picker lands without them, the OBS slice adds them to `SourcePicker.qml` as a small additive
  change rather than creating `ObsSourceDialog.qml`.
- **Create:** the chosen row's `sourceText` goes to `addSourceFromSource("obs_plugin", sourceText, name)`;
  the name defaults to the type's display name. The add succeeds even if the type later fails to start;
  failure shows on the row (§2.4), as it does for every other pick-first kind.

### 2.4 Row status and Retry

Data source: `ferrous_source_info`'s text (the engine returns M1's status *in place of* the error), polled
by `refreshSourceStates`. Classification by prefix, in the bridge, one function:

| `statusKind` | Text seen (from `ferrous-capture/src/obs.rs`) | Chip | `canRetry` |
|---|---|---|---|
| `live` | none, size > 0 | live | no |
| `opening` | none, size 0 | opening | no |
| `starting` | `OBS plugin host starting` / `... starting (attempt N/5)` | starting | **no** |
| `restarting` | `OBS plugin <id>: host restarting (attempt N/5), next in X.X s` | restarting N/5 | **no** |
| `failed` | `... host failed 5 times (...) — retry the source when the plugin is fixed` | failed | **yes** |
| `silent` | `OBS plugin host is running but has sent no picture for N s` / `...not produced a picture yet` | silent | **no** |
| `start_error` | anything else (host missing, OBS missing, unknown type: no source object exists) | error | **no** |

**The Retry rule:** `canRetry` is true only for `failed`. During `starting`/`restarting` it is false and
the button is disabled with the tooltip "Already retrying (attempt N/5)". Reason: the engine's retry
request during a backoff would skip the remaining wait and reset the budget, which is not a placebo but
is not what the rule asks for. A `start_error` has no source object, and the engine's own 2 s loop is
already the retry, so a Retry button there would do nothing: the picker's Refresh is the action. For
`silent` I could not confirm that the worker consumes a retry while the host is healthy **(unverified)**,
so Retry is withheld; the hint is "Hide the source for 10 s, or remove and re-add it".

The string match is a stopgap; the earlier note's open question 3 (`ferrous_source_status_json` returning
`{state, attempt, max, next_ms, text}`) removes it. Until then the prefixes above are the contract and
must be kept in step with `obs.rs`; a verify case pins them (V9).

### 2.5 Failure UX

Row = chip + tooltip (the engine's text). Banner = Properties, above the fields. Picker = the status block.

| Case | Row | Banner | Retry | Picker / Add Source |
|---|---|---|---|---|
| **Host missing** | `error`: "ferrous-obs-host is missing next to Ferrous Studio" | same text + the path checked | none | `not_found` / `host_missing`, the path, "copy the host beside the app or set FERROUS_OBS_HOST"; entry disabled |
| **OBS missing** | `error`: "OBS Studio isn't installed (OBS plugin sources run on its libobs)" | same | none | `not_found` / `obs_missing`; lists the places tried |
| **OBS outside 30-32** | `failed` at once (one start, no `restarting` state) | the host's "libobs X isn't supported (OBS 30 to 32 are)" | on `failed`, and it works: the retry starts the host again with a full budget | `error` / `unsupported_obs` with the version; entry disabled |
| **Plugin crash** | `restarting N/5` (picture held 5 s, then the slate) | "OBS plugin <id>: host restarting (attempt N/5), next in X s" | disabled while restarting; enabled on `failed` | unaffected |
| **Host alive but silent** | `silent`, picture frozen | the silent text | none | unaffected |
| **Timeout** (`Create`/`Properties`/`Update`/`Click` 10 s, `Ready` 30 s) | `starting` or `restarting`, then M1 | the failure text | as M1 | a list timeout is `error` / `timeout` with Refresh |
| **Device loss (M2)** | no change: frames are CPU copies over a socket, the host has its own device | none | none | none |

Device loss is **(unverified)**: it rests on the earlier note's reading of the code. V12 tests it with the
debug forced-loss hook.

### 2.6 The settings form (slice 2, needs two exports not in the patch)

Reuses the `Properties`/`Click` protocol commands that already exist in the host. The patch does not
add their exports; the spec, so the Qt side can be planned against it:

```c
FerrousCode ferrous_obs_properties_json(struct FerrousEngine *handle, uint64_t id, char **out);
FerrousCode ferrous_obs_click_property(struct FerrousEngine *handle, uint64_t id, const char *name);
```

`properties_json` resolves `ferrous_obs::registry()` for the item id, calls `Host::properties()` (10 s),
and returns `{"ok":true,"state":"running|not_running","properties":[...],"settings":{...},"error":null,
"host_pid":N}`; a registry miss is `not_running` (hidden or restarting; the row status says which).
**Both block up to 10 s: worker only**, one in flight per source (the host runs one command at a time).
Writes do not use a new export: `applySourceConfig` sends the whole `source` with `settings` as a JSON
**string**, and `ObsPluginSource::update` applies it to the live host without a restart. Edits merge
into the host's `settings` object (never rebuilt from the visible fields, which would drop hidden keys).
Bad settings JSON is silently ignored by the source (`update` returns true without applying), so the
form must parse-check before Apply.

UI: a new OBS-only `ObsPropertyForm.qml`, because the property tree comes from the plugin, not the
catalog (`bool/int/float/text/path/list/color/button/font/group/other`). It is the Source tab body for
`obs_plugin` through one extension point: a kind-level catalog key `editor:"obs_properties"` (one Rust
line on the branch) and a one-entry map from editor name to component in `SourceEditor.qml`. That map is
of components, not of kinds. Colour is `0xAABBGGRR` in OBS; the field adapter converts, once.

### 2.7 Files: extend vs new

| File | Status | Note |
|---|---|---|
| `ui-qt/enginebridge.h/.cpp` | **extend** (shared) | §2.2. Sequence after the source-editor bridge merges. |
| `ui-qt/SourcePicker.qml` | **extend** (source-editor's) | Only the generic status block and detail line (§2.3), and only if the owner has not built them. No OBS-specific code. |
| `ui-qt/SourceRow.qml` | **extend** (source-editor's) | Reads `statusKind`, `canRetry` generically; no `obs` in the file. |
| `ui-qt/PropertiesPanel.qml` | **extend** (source-editor's) | The banner shows the engine text and a Retry button bound to `canRetry` and `retrySource(id)`. |
| `ui-qt/SourceEditor.qml` | **extend** (source-editor's), slice 2 only | The editor-name -> component map and one `Loader`. |
| `ui-qt/AddSourceMenu.qml` | **untouched** | The Plugins section is data. |
| `ui-qt/ObsPropertyForm.qml` | **new**, slice 2 | OBS-only. |
| `ui-qt/CMakeLists.txt` | **extend** (shared) | One line for the new file. |
| `crates/ferrous-ffi/src/capture.rs` (branch) | none for slice 1 | The catalog already says what we need. Slice 2 adds `editor:"obs_properties"` to the `ObsPlugin` entry. |

Rules kept: no native child HWNDs, integer `font.pixelSize`, no new dependencies, nothing blocking on
the GUI thread.

### 2.8 Order and cost

Prices are the earlier note's (`DESIGN-OBS-PLUGIN-HOST-QT.md` §7), not new estimates. The type-list export
(its package 1, 9-14 h) and the three defect fixes are now in the patch, pending a compile. Remaining for
slice 1: bridge (8-12 h), picker/status integration (6-10 h with the source editor), row status and Retry
(5-8 h), evidence (6-10 h). Slice 2: the two exports (8-12 h) and the form (12-18 h).
Order: patch builds and passes -> bridge -> status/Retry -> picker integration -> evidence -> slice 2.

---

## 3. Deliverable 3: verify cases

Fixtures, so the shell never needs OBS for the state cases:

- **`injectObsTypesForVerify(json)`**: feeds the picker any export payload with no process.
- **A fake host binary** (to write; about 120 lines, a `tools/` bin or a test-only bin), pointed at with
  `FERROUS_OBS_HOST` and `FERROUS_OBS_DIR`, speaking the real protocol. Mode by environment:
  `ok` (answers, sends frames), `empty`, `list_error`, `slow_ready`, `silent` (answers, never sends a
  frame), `always_exit` (exits after `Ready`, to burn M1), `die_after_ms`. It also counts starts in a file
  so "no second host" is assertable. The existing `host_requests.rs` stand-in is the template.

| Id | Fixture | Asserts |
|---|---|---|
| V-OBS-1 | inject `ready`, 3 types incl. two named "Browser" and one audio-only | Plugins section enabled; video first; the two "Browser" rows show their ids; audio-only hidden |
| V-OBS-2 | inject `not_found/host_missing`, then `obs_missing` | entry disabled with the reason and path; picker readable; Add disabled; no row created |
| V-OBS-3 | inject `error/unsupported_obs`, `timeout`, `list_failed` | the text shown; Refresh calls the refresh export then the list |
| V-OBS-4 | fake host `ok`, open the picker twice quickly | exactly one host start; second open shows `starting` |
| V-OBS-5 | fake host `empty` | "no source types" message, not an error |
| V-OBS-6 | pick a type | collection item is `obs_plugin`, `type_id` is the pick, `settings` is the string `"{}"`, the new item is selected; the add of a bogus `type_id` still succeeds and the row errors |
| V-OBS-7 | fake host `ok`, then `die_after_ms` | `live` -> `restarting 1/5` (Retry **disabled**, tooltip names the attempt) -> `live` |
| V-OBS-8 | fake host `always_exit` | five attempts at 0.5/1/2/4/8 s, then `failed`; Retry enabled; Retry returns to `starting`; Retry disabled again while it retries |
| V-OBS-9 | pin the text | every `statusKind` classification against the literal strings in §2.4, so a wording change in `obs.rs` fails here |
| V-OBS-10 | fake host `silent` | after >=5 s the row is `silent` with the engine's text; no Retry; the picture is unchanged |
| V-OBS-11 | rename the host binary / unset OBS | existing `obs_plugin` rows show the engine's text, no Retry, the preview of other sources keeps running |
| V-OBS-12 | forced device loss (debug build) with a live fake-host source | row stays `live`; host PID unchanged |
| V-OBS-13 | hide the source for >10 s | not shown as an error (not running / hidden) **(depends on how `sourceStateFor` reports a retired source; check)** |
| V-OBS-14 | regression | source-editor cases and Settings/Filters cases still pass; zero QML warnings; `--verify` and `--verify-restore` exit 0 |

**Hardware case (real OBS 30-32, marked `hardware`, run by hand):**

1. The picker lists `color_source_v3` (OBS's built-in Color Source; no third-party plugin needed) and the
   reported version matches the install.
2. Add it: a picture within 10 s, native size reported, one item created.
3. Kill `ferrous-obs-host`: the picture holds under 5 s, the row shows `restarting 1/5`, a replacement
   host serves frames, same item id, no orphan process (the earlier measurements were 0.71/1.26/2.26 s).
4. OBS in `%LOCALAPPDATA%\Programs\obs-studio` (per-user install): found without `FERROUS_OBS_DIR`.
5. A real plugin under `%APPDATA%\obs-studio\plugins\<name>\bin\64bit`: its type appears **(unverified
   layout)**; a second machine with no per-user plugins lists the same system types as before.
6. First-run latency of the type scan on a machine with many plugins, against the 30 s `Ready` timeout
   (never measured).

**Screenshots, each in Graphite, Glass and Broadcast** (existing capture helper):

1. Add Source with the Plugins section: OBS entry enabled, and disabled with a reason.
2. Picker `ready`, with a duplicate-name pair and the id line.
3. Picker `host_missing`; picker `unsupported_obs`.
4. Picker `starting`.
5. Source rows in `live`, `restarting 2/5`, `failed` (Retry enabled), `silent`.
6. Properties banner for `failed` with Retry, and for `start_error` without it.
7. (Slice 2) the generated settings form for the Color Source.

---

## 4. Decisions for you

1. **`needs_pick` field name:** `type_id`, not `source_type` (§2.1). Say if you want a rename, which would
   touch the model and every saved collection.
2. **Frozen picture vs slate for a silent host:** I only added text. Changing the picture is an engine
   call (it touches the held-frame logic).
3. **M1 and an unsupported OBS:** answered — no engine change; the source worker short-circuits it (§1.5).
4. **Catalog `editor:"obs_properties"` key** for slice 2, versus a second bridge-owned kind table. I chose
   the key.
5. **Registry lookup for `obs_dir()`:** skipped; say if you want it and can confirm the keys.
