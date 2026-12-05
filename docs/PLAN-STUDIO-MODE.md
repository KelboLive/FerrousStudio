# Studio mode: state half, Qt plan, verify cases

Base: `ui/modern-shell` @ `8fadce3`. Companion files: `studio-mode.patch` (Rust, no render code) and
`PLAN-STUDIO-RENDER.md` (the render half; it goes in `docs/`). Builds on
[`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md) (my earlier note) and
[`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md); I do not repeat them.

## What was and was not checked

* **Compiled and run:** only the engine's `studio.rs` (the pure state machine). I built it alone against a
  stub of `ferrous_core::{SceneCollection, Scene}` and its **19 unit tests pass**. That proves the rules in
  §1.2; it does not prove they compile against the real crate.
* **Parsed and formatted:** every touched `.rs` file went through `rustfmt` (so they are syntactically
  valid), and the patch is in rustfmt's output.
* **Applies:** `git apply --cached --check` passes against `8fadce3` with a temporary index.
* **Not compiled, not run, not clippy'd:** everything else, including all other tests (13 more, listed in
  §1.6). The sandbox has no workspace build. Treat the patch as a careful draft.
* Anything about OBS's behaviour, Qt or the remote protocol that I did not read in this tree is marked
  **(unverified)**.

---

## 1. Deliverable 1: the Rust patch

### 1.1 What it changes

| File | Change |
|---|---|
| `crates/ferrous-engine/src/studio.rs` (new) | `StudioState` (enabled flag + preview scene **name**), `StudioChange`, `StudioError`, `TakePlan`, `studio_available()`, `STUDIO_PREVIEW_PUBLISHED`. Pure logic, 19 tests. |
| `crates/ferrous-engine/src/lib.rs` | `pub mod studio` + re-exports. `EngineEvent::{StudioModeStateChanged, CurrentPreviewSceneChanged}`. `StudioSnapshot`. `Shared::studio: Mutex<StudioState>`. `Engine::{studio_available, studio_snapshot, set_studio_enabled, set_studio_preview, studio_take_plan, studio_take_finish}`. `set_scenes` follows the preview through collection edits. `set_studio_scene` (egui) now goes through the same state. **No change to `render_loop`.** |
| `crates/ferrous-ffi/src/studio.rs` (new), `lib.rs` | The four exports (§1.3) and 5 tests. |
| `crates/ferrous-ffi/src/events.rs`, `README.md` | `FERROUS_EV_STUDIO_MODE_CHANGED = 15`, `FERROUS_EV_PREVIEW_SCENE_CHANGED = 16`; mapping and a test; the README event table. |
| `crates/ferrous-remote-dispatch/src/events.rs`, `lib.rs` | `StudioInput` and `Tracker::observe_studio`, 6 tests. |
| `crates/ferrous-remote-dispatch-ffi/src/lib.rs` | `ferrous_remote_tracker_studio_event` (§1.5), 1 test. |
| `app/src/app.rs` | Three lines: the egui `match` on `EngineEvent` gains an arm (the enum grew). |

Not touched: `ferrous-render/**` (so not `gpu.rs`, `shared.rs`), the render loop's compose path, the
dispatcher's 506 gate (`dispatch.rs:248`), `ui-qt/**`. **`ferrous.h` and `ferrous_remote_dispatch.h` are
not in the patch** (generated): regenerate both with cbindgen and run each `check.bat`; expect five new
declarations (four studio, one tracker) and two new `#define`s.

### 1.2 The state machine (this is the decision you asked me to make)

State: `{ enabled: bool, preview: Option<scene name> }`, owned by the engine's `Shared`, **not** by the
shell. It survives `ferrous_engine_apply_settings` (same `Engine`, same `Shared`, including the case that
respawns the render thread, `Engine::apply_settings`). It does **not** survive destroying the handle.

| Rule | Behaviour |
|---|---|
| Default | Off, no preview scene. |
| **Enable** | Preview := the program scene (OBS: studio mode starts with preview = program). Enabling when already on is a no-op, not an error and not a reset. |
| **Disable** | Preview cleared (not remembered), program untouched. Always allowed. |
| **Set preview** | By **name**. Needs studio on and an existing scene; the program does not change. Same scene again: success, no event. |
| **Enable "with no preview selected"** | There is **no such state to refuse**: the preview is always defined while enabled. See the decision below. |
| **`set_program` while on** (`ferrous_scene_set_current`, remote `SetCurrentProgramScene`) | **Keeps today's meaning**: the program changes through the collection's transition; the preview is unaffected. Studio mode adds a preview; it does not redirect program changes. |
| **Take** (`TriggerStudioModeTransition`) | The preview becomes the program through that same path, then the preview becomes the old program (OBS "swap"). Taking when preview == program changes nothing. |
| **Collection edits** | Move: the preview follows by name. Rename: followed (recognised structurally, see below). Removal: falls back to the program scene. |

**Decision, the enable rule.** You offered "refuse unless the caller passes a preview in the same call". With
`ferrous_studio_set_enabled(handle, uint8)` there is no way to pass one, and obs-websocket's
`SetStudioModeEnabled` carries none, so a refusal would make that remote request impossible. The smallest
sane rule is OBS's: enable = preview := program. A caller wanting another scene calls
`ferrous_scene_set_preview` right after; the two events (`mode`, `preview`) arrive in order. If you want the
one-call form anyway, add `ferrous_studio_enable_with_preview(handle, const char *scene)`; the engine side
is one line (`StudioState::select`).

**Decision, program changes in studio mode.** OBS-compatible, by my recollection of obs-websocket:
`SetCurrentProgramScene` sets the program directly and `SetCurrentPreviewScene` sets the preview.
**(unverified: not re-read against OBS source).** The dispatcher's own `Host::set_program_scene`
doc (`host.rs:158`) already says "in studio mode too", so this matches the contract the Qt host
implements.

**Rename detection** (`StudioState::reconcile`): the engine only receives whole collections
(`Engine::set_scenes`). A preview is treated as renamed when the scene count is unchanged, the scene at the
preview's old index has a name that did not exist before, and the old name is gone. A rename **plus** an
unrelated removal in one replace is read as a removal (fallback to program): the safe reading, and tested.

**Assumption:** scene names are unique. `ferrous_scene_rename` enforces it (`scenes.rs:~400`); the egui
shell's add/rename path was not checked, and with duplicate names the first match wins, which could pick a
different preview than egui selected. **(unverified)**

### 1.3 The FFI (additive, no existing signature changes)

```c
FerrousCode ferrous_studio_state_json(struct FerrousEngine *handle, char **out);
FerrousCode ferrous_studio_set_enabled(struct FerrousEngine *handle, uint8_t enabled);
FerrousCode ferrous_scene_set_preview(struct FerrousEngine *handle, const char *scene);
FerrousCode ferrous_studio_trigger(struct FerrousEngine *handle);        /* beyond the three; see below */
```

`state_json`:

```json
{"available":false,"enabled":false,"preview_scene":null,"preview_index":null,
 "program_scene":"Scene","program_index":0,"recovering":false}
```

You specified the keys `enabled, preview_scene, preview_index, program_scene, recovering`; I added
`available` (required by the brief) and `program_index` (free). `preview_*` are `null` while off.
`recovering` is `EngineStatus::gpu_recovering`. Reads use `try_lock` (safe on the GUI thread; `AGAIN`/`BUSY`
mean ask again).

| Call | Outcomes |
|---|---|
| `set_enabled(1)` | `OK`; `FERROUS_E_UNSUPPORTED` while `available` is false (message: "studio mode is not available: this build does not publish a preview target yet"); `AGAIN`/`BUSY`/`NOT_RUNNING` by engine state |
| `set_enabled(0)` | `OK` always (idempotent) |
| `scene_set_preview` | `OK`; `FERROUS_E_INVALID` for null, studio off (`studio mode is off`) or an unknown name: **`unknown preview scene "X"`** in `ferrous_engine_last_error` |
| `studio_trigger` | `OK`; `INVALID` while off; preview == program is a successful no-op |

**Why `ferrous_studio_trigger` is here.** You listed three exports. The remote's
`TriggerStudioModeTransition` and the Qt Transition button both need a take, and a take is state only (it
changes the collection's `current`, then the preview). I added it rather than leave two non-atomic calls in
the shell. It has no transition argument: `ferrous_scene_set_program(index, transition)` from
`DESIGN-TRANSITIONS.md` §6.2 does not exist at `8fadce3`, so a take uses the collection's transition, exactly
as a scene click does. The two steps (program, then preview swap) are not atomic: between them a reader can
see preview == program. A take **during** a transition is not refused, because the engine exposes no
transition state to ask (`DESIGN-TRANSITIONS.md` §4.1): **(unverified)** what the render loop does when the
program changes mid-transition.

### 1.4 Availability: why the three 506s stay by construction

`available` = `studio::studio_available()` = `STUDIO_PREVIEW_PUBLISHED` (a `const … = false`) or, in a
**debug build only**, `FERROUS_STUDIO_FORCE_AVAILABLE=1`. While it is false:

* `set_enabled(1)` is refused, so nothing starts the CPU studio compose and its per-frame read-back
  (`DESIGN-STUDIO-MODE.md` §1.2) for a pane nobody can see;
* so `enabled` is never true from the FFI, so the Qt host (when it is wired) reports `enabled:false`, so the
  dispatcher's gate (`!host.studio().enabled`) keeps answering **506**.

This patch therefore changes **no remote behaviour at all** until the shell reads `ferrous_studio_state_json`.
The egui shell is the exception by design: `Engine::set_studio_scene` is not gated (egui draws the CPU frame
itself) and still works as before; it now also sends the events once per change (egui ignores them).

The forced flag exists so the state machine, the events and the remote mapping can be verified before the
render half. It does not make a preview appear. The render half flips the constant or replaces it with an
atomic (`PLAN-STUDIO-RENDER.md` §6.4).

### 1.5 Events

| Source | Event | Notes |
|---|---|---|
| Engine, per change | `EngineEvent::StudioModeStateChanged{enabled}` | additive variant; enable sends `mode` then `preview`; disable sends `preview(null)` then `mode(false)` |
| Engine, per change | `EngineEvent::CurrentPreviewSceneChanged{scene: Option<String>}` | also sent by the fallback-to-program after a removal, and by a rename |
| FFI | `FERROUS_EV_STUDIO_MODE_CHANGED` = **15**, `FERROUS_EV_PREVIEW_SCENE_CHANGED` = **16** | payloads `{"kind":"studio_mode_state_changed","enabled":bool}` and `{"kind":"current_preview_scene_changed","scene":string\|null}` |
| Dispatch | `Tracker::observe_studio(StudioInput)` | `StudioInput::{Mode{enabled}, Preview{scene}}` |
| Dispatch FFI | `ferrous_remote_tracker_studio_event(tracker, kind, enabled, scene, out)` | kinds `FERROUS_DISPATCH_STUDIO_MODE = 1`, `_PREVIEW = 2`; returns the same `{"events":[…]}` as `…_tracker_poll` |

**Event ids 15 and 16, not 13 and 14**: `DESIGN-TRANSITIONS.md` §6.2 reserves 13/14 for
`TRANSITION_STARTED/FINISHED`. Nothing uses them at `8fadce3`; I left them free (the README table says so
and a test pins it).

**Tracker dedup.** The poll (`observe_host`) and the event input compare against the same remembered
`Snapshot`, so a change is reported once whichever arrives first. Before the first poll there is no
baseline, so an event is ignored. A preview event while studio is off is ignored, and a `None` preview never
emits (as in `observe`). The engine's order is `mode`, `preview`; a poll that sees both at once emits
preview first (existing behaviour): same set, different order. Feeding the event is **optional** (the poll
reads the same state); it removes the poll latency and makes the engine the source of truth.

The engine's own queue is bounded at 1024 and `try_send` drops on overflow, as for every other event: a
dropped studio event is repaired by the next `state_json` read, so the shell should treat the event as
"re-read now", not as the data.

### 1.6 Tests (unverified except where stated)

| Test | Proves |
|---|---|
| `studio.rs` ×19 (**ran, stub core, all pass**) | defaults, enable (clamped program index, twice, no scenes), disable, set_preview rules and message, same-preview no-op, follows move/rename, removal fallback, rename+removal, program change leaves preview, take swap / no-op / refused, legacy `Option<usize>` contract (egui calls it every frame, no events) |
| `ferrous-ffi studio.rs` ×5 | `state_json` off/on shapes and exact key set, error → code table, null arguments on all four exports |
| `events.rs` ×1 | studio events map to codes 15/16 with the documented payloads; 13/14 stay free |
| dispatch `events.rs` ×6 | nothing before the baseline; mode then preview; a poll that ran first makes the event a no-op; one event per preview move; disable emits only the mode event; preview while off ignored |
| dispatch-ffi ×1 | the export end to end with the fake host: baseline, mode, preview, the next poll adds nothing, bad kind and null arguments |

**Gaps on purpose:** no test drives a **running engine** (no GPU here, and `try_with_running` needs one).
That is verify case V-ST-2..9 below, on your machine with `FERROUS_STUDIO_FORCE_AVAILABLE=1`.

### 1.7 Apply and run

```powershell
git apply --ignore-whitespace studio-mode.patch     # blobs are LF, working files CRLF
cargo fmt --all
cargo test -p ferrous-engine studio
cargo test -p ferrous-ffi studio
cargo test -p ferrous-ffi events
cargo test -p ferrous-remote-dispatch studio_input
cargo test -p ferrous-remote-dispatch-ffi studio
cargo clippy -p ferrous-engine -p ferrous-ffi -p ferrous-remote-dispatch -p ferrous-remote-dispatch-ffi --all-targets
cargo build -p ferrous-app                          # the egui match
# then regenerate ferrous.h and ferrous_remote_dispatch.h (cbindgen) and run both check.bat
```

### 1.8 Sequencing against the other branches

* `feat/source-editor` is based on `d3238e8`, **before** `8fadce3`; `git apply --check` of this patch fails
  there at `ferrous-ffi/src/lib.rs` only because that branch lacks the OBS patch's `pub use obs::…` line
  (my context). Rebase it onto `8fadce3` first; there is no other overlap in Rust: it touches
  `ferrous-engine/src/lib.rs` (24 lines, `finish_start`), `capture.rs`, `abi.rs`, and **`ferrous.h`**.
  **Regenerate `ferrous.h` after both land; never merge it by hand.**
* The Qt work (§2) edits `enginebridge.{h,cpp}`, which `feat/source-editor` rewrites (+1106/−171 in the
  `.cpp`). **Land the source editor first**, then branch the studio Qt work from the merge.
* Your working tree has uncommitted edits to `ui-qt/CMakeLists.txt`, `ControlsPanel.qml`, `Main.qml`,
  `PreviewPanel.qml` and `SettingsDialog.qml`, all of which §2 touches, plus three untracked QML files
  (`DockRail.qml`, `FerrousEmptyState.qml`, `FerrousSegmented.qml`). Commit or stash them before the Qt
  branch starts.

---

## 2. Deliverable 3: the Qt plan

Nothing here is written. It is a file-by-file plan for the machine that can build Qt, on top of the merged
source editor. Qt names I did not read are marked **(unverified)**.

### 2.1 `EngineBridge` (`ui-qt/enginebridge.h`, `.cpp`; **shared with `feat/source-editor`**)

Resolve the four exports the way the bridge resolves the others (`PollEventFn`-style typedefs, resolved
from the DLL by name). A missing symbol (an older DLL) leaves `studioAvailable = false`; nothing else
changes.

```cpp
Q_PROPERTY(bool    studioAvailable     READ studioAvailable    NOTIFY studioChanged)  // the engine can publish a preview
Q_PROPERTY(bool    studioEnabled       READ studioEnabled      NOTIFY studioChanged)
Q_PROPERTY(QString studioPreviewScene  READ studioPreviewScene NOTIFY studioChanged)  // "" when off
Q_PROPERTY(int     studioPreviewIndex  READ studioPreviewIndex NOTIFY studioChanged)  // -1 when off
Q_PROPERTY(bool    studioRecovering    READ studioRecovering   NOTIFY studioChanged)
Q_PROPERTY(QString studioReason        READ studioReason       NOTIFY studioChanged)  // why not available / last refusal

Q_INVOKABLE bool setStudioEnabled(bool on);           // ferrous_studio_set_enabled
Q_INVOKABLE bool setPreviewScene(int index);          // index -> name from the collection, then ferrous_scene_set_preview
Q_INVOKABLE bool triggerStudioTransition();           // ferrous_studio_trigger
signals: void studioChanged();
```

* `refreshStudioState()` (private) calls `ferrous_studio_state_json`, parses once, emits `studioChanged` only
  when a field changed. It runs: on `FERROUS_EV_ENGINE_STARTED`, on `FERROUS_EV_SETTINGS_APPLIED`, on the
  two new events (**coalesced**: one refresh per event batch, the event is "re-read now", §1.5), and when
  the existing GPU state (`gpuChanged`) reports `recovering` toggling.
* `handleEvent` (`enginebridge.cpp`, the `switch (event.kind)`) gains two `case`s; `eventKindName`
  (`enginebridge.cpp`) names them. Unknown kinds already fall to the default branch.
* The scene list is `engineBridge.scenes[i]` (read in `ScenesPanel.qml`); `setPreviewScene(i)` reads the
  name from there. The existing `setActiveScene(int)` stays the program setter.
* A failure (`INVALID`, `UNSUPPORTED`) sets `studioReason` from `ferrous_engine_last_error` and returns
  `false`; the UI shows it as a toast through the bridge's existing error path **(unverified name)**.
* Persistence: save "studio mode on" in the Qt store (the `configbridge` the persist work added; key name
  is yours to pick) and re-apply it after `ENGINE_STARTED` **only if** `studioAvailable`; then re-select
  the saved preview scene if it still exists. Studio state is runtime-only even though settings and
  collections now persist (KNOWN-ISSUES F-09); the saved preview scene is not a settings field yet.

### 2.2 The preview pane

Two-up, as in `DESIGN-STUDIO-MODE.md` §5, built on what exists: `PreviewPanel.qml` holds one
`TextureItem` fed by `sharedPreview` (`SharedPreviewController`).

| File | Change | Shared with source editor? |
|---|---|---|
| `ui-qt/enginepreviewsource.{h,cpp}` | `Q_PROPERTY(QString target)` (`"program"` default, `"preview"`): selects the `…_target` FFI calls **(render half)**. Everything else (epoch folding `noteGpuState`, reopen on a new generation, `recovering`) is target-agnostic and reused as is. | no |
| `ui-qt/sharedpreviewcontroller.{h,cpp}` | `target` pass-through; a second instance for the preview pane, with the native child-HWND fallback **disabled** (`nativeFallbackRequested` never fires for it). | no |
| `ui-qt/textureitem.{h,cpp}` | none expected: it binds an `EnginePreviewSource`-backed producer. **(unverified)** | no |
| `ui-qt/PreviewPanel.qml` | wrap the existing stage in a `SplitView`: **PREVIEW** (new) \| centre column (Transition button, kind label) \| **PROGRAM** (the existing `previewArea`). When studio is off the layout is exactly today's. | **your uncommitted edits** |
| `ui-qt/StudioPreviewPane.qml` (new, optional) | the preview half if `PreviewPanel.qml` gets too long; then add it to `ui-qt/CMakeLists.txt`'s QML list. | `CMakeLists.txt` is **dirty** and also edited by the source editor |
| `ui-qt/Main.qml` | instantiate the second `SharedPreviewController` and expose it to the panel | **dirty** |

Rules for the pane, from the design note's §5 and the invariants:

* It exists only when `engineBridge.studioEnabled && engineBridge.studioAvailable`. Studio **off** costs
  nothing (no controller enabled, no ring requested). **Absent, not black**: when enabled but the ring is
  not up yet, show a small "Preview starting…" tile, not a black rectangle; when the engine reports the
  ring unsupported, show the existing "using CPU / unsupported" notice and keep the program pane live.
* During `studioRecovering` hold the last texture on both panes and show the existing GPU banner
  (`gpuBannerVisible`); do not blank either pane. The two panes re-open under the **one** new epoch
  (`PLAN-STUDIO-RENDER.md` §6).
* Tally: a thin border on the preview pane with the scene's name (design note §5); program keeps its label.

### 2.3 The program / preview switch

`ui-qt/ScenesPanel.qml` selects a scene through `selectScene(index)` (`ScenesPanel.qml:~70`), which today
ends in the program setter. With studio on:

* click / arrow-key selection → `engineBridge.setPreviewScene(index)` (OBS behaviour);
* "Send to program" (context menu and a modifier-double-click) → `setActiveScene(index)`, **the existing
  call, unchanged**;
* the row that is the preview gets a green tally, the program row the existing red. **(unverified: row
  component and tally styling.)**

A remote `SetCurrentProgramScene` still changes only the program (§1.2), and the panel highlights follow
`studioPreviewIndex` / the program index, so they stay right when the change did not come from this panel.

### 2.4 The transition trigger point

One place triggers a take: `EngineBridge::triggerStudioTransition()` → `ferrous_studio_trigger`. Callers:

1. the **Transition** button in the centre column of the preview pane (primary);
2. the Controls dock's Studio Mode block (`ControlsPanel.qml`, **dirty**) once it has one (it has none at
   `8fadce3`: a grep finds only a comment);
3. a hotkey action, if the hotkeys bridge has a place for it **(unverified)**;
4. the remote `TriggerStudioModeTransition` (§2.6), through the same bridge call, so the three paths cannot
   diverge.

The button is disabled while `!studioEnabled`, and, as an interim until the engine exposes transition state
(`DESIGN-TRANSITIONS.md` §4.1), for `transition.duration_ms + 50` ms after a take, read from the collection
JSON. That is a guard against double-takes, not a fact about the engine.

### 2.5 Settings toggle

`ui-qt/SettingsDialog.qml` (**dirty**): a "Studio mode (preview and program)" switch, bound to
`engineBridge.studioEnabled`, calling `setStudioEnabled`. When `!studioAvailable` the switch is disabled and
shows `studioReason` underneath ("Needs the GPU preview path" until the render half lands). It is also the
persisted preference (§2.1). Keep it in the section that holds the other interface toggles **(unverified:
which section)**; do not add a new tab.

### 2.6 The remote effect (`ui-qt/remotebridge.cpp`, `remotebridge.h`; **not** edited by the source editor)

At `8fadce3` the host answers `studio` with a constant `{enabled:false, preview:null}`
(`remotebridge.cpp:1240-1247`) and refuses `set_studio_mode`, `set_preview_scene` and `transition` with the
205 text (`:1279-1285`). The dispatcher's gate answers 506 first for the last two and `GetCurrentPreviewScene`
(`dispatch.rs:248`). The mapping, **before and after `studioAvailable` is true**:

| Request | Before (today, and after this patch until the shell is wired) | After |
|---|---|---|
| `GetStudioModeEnabled` | 100 `{studioModeEnabled:false}` (host fact) | 100 `{studioModeEnabled:studioEnabled}` |
| `SetStudioModeEnabled(true)` | **205** (host refuses) | 100, then `StudioModeStateChanged`; while still unavailable: 205 with `studioReason` |
| `SetStudioModeEnabled(false)` | 100 (the dispatcher makes no host call when the state is unchanged) | 100 |
| `GetCurrentPreviewScene` | **506** | 100 `{sceneName}`; 506 again when studio is off |
| `SetCurrentPreviewScene` | **506** | 100; unknown scene is the dispatcher's own not-found before the host is asked |
| `TriggerStudioModeTransition` | **506** | 100; the program changes through the collection's transition, then `CurrentProgramSceneChanged` |
| `GetSceneList` / `GetCurrentProgramScene` | preview fields `null` | preview name and index |

Host ops to change: `studio` returns the **cached** `studioEnabled` / `studioPreviewScene` (the bridge's
properties), not a per-request FFI call **(unverified: which thread the host callback runs on; use cached
values until that is known)**; `set_studio_mode` → `setStudioEnabled`; `set_preview_scene` →
`setPreviewScene`-by-name; `transition` → `triggerStudioTransition`. The tracker keeps polling as it does
(`RemoteBridge::pollTracker`, `:536`); additionally forward `FERROUS_EV_STUDIO_MODE_CHANGED` /
`_PREVIEW_SCENE_CHANGED` to `ferrous_remote_tracker_studio_event` (resolve it with the other tracker
symbols, `:278-284`) so the event leaves at once and the poll never repeats it.

Docs to correct **in the same change**, not before: `docs/REMOTE-PROTOCOL.md` (the 506/205 rows at
`:234-235, 280-283, 343-345`, the unreachable events at `:438, 462`, and `:499-501`), the comment block at
`remotebridge.h:42-55`, `Host` docs in `ferrous-remote-dispatch/src/host.rs:67` ("App state, not engine
state", now false for the Qt host) and the dispatch README. **Do not edit them while the answers are still
506.**

### 2.7 Files the source-editor branch also touches (the sequencing list)

| File | Source editor | Studio | Order |
|---|---|---|---|
| `ui-qt/enginebridge.h`, `enginebridge.cpp` | rewrites (+110 / +1106) | adds §2.1 | **source editor first** |
| `crates/ferrous-ffi/include/ferrous.h` | +31 | +5 declarations | regenerate after both |
| `crates/ferrous-ffi/tests/abi.rs` | +58 | optionally an ABI test for the four exports | after |
| `crates/ferrous-engine/src/lib.rs` | `finish_start` (24 lines) | `EngineEvent`, `Shared`, `set_scenes`, studio methods | git merges (different hunks) |
| `ui-qt/CMakeLists.txt` | adds QML files | adds `StudioPreviewPane.qml` if used | **dirty in your tree** |
| `ui-qt/PreviewPanel.qml`, `ControlsPanel.qml`, `Main.qml`, `SettingsDialog.qml` | not touched | edited | **dirty in your tree** |
| `ui-qt/remotebridge.cpp`, `.h`, `scenes`-side QML | not touched | edited | independent |

---

## 3. Deliverable 4: verify cases

"Fixture" is what has to exist. **R** = needs the render half. **D** = debug build only. Everything is
unverified: written, not run.

### 3.1 State half (engine, FFI, events): can run before the render half with `FERROUS_STUDIO_FORCE_AVAILABLE=1` (debug)

| # | Case | Steps | Pass |
|---|---|---|---|
| V-ST-1 | Studio off by default | start, `state_json` | `enabled:false`, `preview_*:null`, `available:false` in release; no studio event in the first 5 s |
| V-ST-2 | Enable refused while unavailable | release build (no env), `set_enabled(1)` | `FERROUS_E_UNSUPPORTED`, `last_error` text as in §1.3, state unchanged, no event; `set_enabled(0)` is `OK` |
| V-ST-3 | Enable with a preview scene vs without | forced build, scenes `A,B,C`, program `B`: `set_enabled(1)` | `enabled:true`, preview `B` (= program), events `mode(true)` then `preview("B")`; second `set_enabled(1)` changes nothing and sends nothing. Then `set_preview("C")`: one `preview("C")` event, program still `B` |
| V-ST-4 | Refusals | `set_preview("Nope")`; `set_preview` while off | both `FERROUS_E_INVALID`; messages `unknown preview scene "Nope"` and `studio mode is off`; state unchanged |
| V-ST-5 | Preview change event | `set_preview("A")` twice | exactly **one** `FERROUS_EV_PREVIEW_SCENE_CHANGED`, payload `{"kind":"current_preview_scene_changed","scene":"A"}`; the repeat sends none |
| V-ST-6 | Program change while on | `ferrous_scene_set_current(2)` | program changes (the usual transition plays), preview unchanged, **no** studio event |
| V-ST-7 | Take | preview `C`, program `B`; `ferrous_studio_trigger` | program `C`, then preview `B`; one `preview("B")` event; trigger with preview == program is `OK` and changes nothing; trigger while off is `INVALID` |
| V-ST-8 | State survives edits | studio on, preview `C`: move scenes; rename `C`→`Cee`; apply settings with a **video** change (respawns the render thread); remove `Cee` | preview follows the move; follows the rename (event `scene:"Cee"`); stays across `apply_settings`; on removal falls back to the program scene (event) |
| V-ST-9 | egui parity | run the egui shell, toggle its studio mode | the preview pane behaves as before; no toast storm (the new events are ignored); `set_studio_scene` every frame sends no event after the first |
| V-ST-10 | Event delivery | toggle 2000 times quickly | the FFI queue overflow path emits `FERROUS_EV_EVENTS_DROPPED` and a final `state_json` is still correct |
| V-ST-11 | Disable | `set_enabled(0)` | `preview(null)` then `mode(false)`; program unchanged; `state_json` off |

### 3.2 Remote: fixture = the fake host / tracker from `ferrous-remote-dispatch-ffi` tests, then the real Qt host

| # | Case | Pass |
|---|---|---|
| V-ST-R1 | Before availability, a v5 client sends the five requests | exactly the "Before" column of §2.6: 100 / 205 / 506 / 506 / 506; **identical to `8fadce3`** |
| V-ST-R2 | After availability: `SetStudioModeEnabled(true)` | 100; one `StudioModeStateChanged`; then `GetCurrentPreviewScene` 100 with the program's name |
| V-ST-R3 | `SetCurrentPreviewScene("B")` | 100; one `CurrentPreviewSceneChanged` (`eventIntent` 4, Scenes); a second identical request: 100 and **no** event |
| V-ST-R4 | `TriggerStudioModeTransition` | 100; `CurrentProgramSceneChanged`; preview becomes the old program |
| V-ST-R5 | Dedup | the event and the next tracker poll together produce each change **once** (also in `ferrous-remote-dispatch-ffi`'s test) |
| V-ST-R6 | `SetCurrentProgramScene` in studio mode | program changes, preview unchanged, no preview event |

### 3.3 Qt (zero QML warnings) and pane: **R** from V-ST-Q3 on

| # | Case | Pass |
|---|---|---|
| V-ST-Q1 | **Zero QML warnings** | run the shell's existing `--verify` (and `--verify-dir` for screenshots) with `QT_LOGGING_RULES="qt.qml*=true"`, with studio **off** and **on**; stderr contains no `qml:` / `TypeError` / `ReferenceError` / `binding loop` line. **(unverified: the exact way the existing verify run counts QML warnings; use its mechanism if it has one.)** |
| V-ST-Q2 | Studio off costs nothing | `studioEnabled == false`: no second controller enabled, no ring requested, the layout equals `8fadce3`'s |
| V-ST-Q3 **R** | Enable | the pane appears, the preview shows the program scene, tally on the preview, the Transition button enabled |
| V-ST-Q4 **R** | Scene click in studio | selects the preview, the program does not move; "Send to program" moves the program only |
| V-ST-Q5 **R** | Transition button | takes; the panes swap their scenes; the button is disabled for the transition's duration |
| V-ST-Q6 **R** | Unsupported ring (force a non-DX12 path) | the preview pane is absent with the notice; the program pane stays live |
| V-ST-Q7 | Settings toggle | disabled with the reason text while `!studioAvailable`; live and persisted when available |

### 3.4 Device loss, **D** and **R**: both targets alive

Two parts, because only the second needs the render half.

* **State half (can run with the forced flag):** studio on, preview `C`; run the debug probe with
  `FERROUS_FORCE_DEVICE_LOSS=N,M` (`ferrous-engine/examples/device_loss_probe.rs`). While
  `gpu_recovering` is true `state_json.recovering` is `true`; after the epoch moves `enabled` and
  `preview_scene` are **unchanged** and no studio event was sent by the rebuild.
* **Render half (R, debug build only; not for release):** the same run with the preview ring live: both
  panes keep their last texture during the rebuild, both re-open **under the same epoch** (assert in the
  engine: no publication is made under the old epoch, `PLAN-STUDIO-RENDER.md` §6.2), dedicated VRAM
  returns to baseline ±2 % over **10** cycles, no second device leaks. A release build ignores the env
  var, so this case cannot run there.

### 3.5 Screenshots (three themes: **Graphite**, **Studio Glass**, **Broadcast**)

The theme names are `Theme.qml:102, 129, 162` (plus High Contrast, which I do not require). For each theme,
at the verify window size, via `--verify --verify-dir`:

1. studio **off** (must equal the `8fadce3` screenshot: the regression check);
2. studio **on**, preview = program (**R**);
3. studio **on**, preview ≠ program with a visibly different scene (**R**);
4. the Settings dialog with the toggle on, and with it disabled and the reason shown (works now, without R);
5. during a take, if the button's disabled state is visible (**R**);
6. the "Preview starting…" tile (**R**).

That is 18 images; 1 and 4 can be taken before the render half.

---

## 4. Decisions I need from you

1. **Enable rule.** I chose OBS's (preview := program, never "refused for no preview"). If you want the
   one-call form, add `ferrous_studio_enable_with_preview` (§1.2).
2. **A fourth export, `ferrous_studio_trigger`**, beyond the three. Say if you want it removed and the take
   left to two shell calls.
3. **Refuse enable while unavailable** (`FERROUS_E_UNSUPPORTED`) vs allow it. I refused, because enabling
   starts the CPU studio compose and its read-back for a pane nobody can see. The cost of refusing: the
   state machine can only be exercised in a debug build with the forced flag until the render half lands.
4. **Event ids 15/16** (keeping 13/14 for transitions).
5. **Preview is cleared on disable** (not remembered). The earlier design note said the shell would
   remember it; the engine owning the state makes "off but remembered" an extra state with no consumer.
6. **The 1.5× cost threshold** and the 30 fps default pane rate in `PLAN-STUDIO-RENDER.md` §8/§4.3: mine,
   proposals, not measured.
