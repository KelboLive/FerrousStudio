# Persistence, startup and shutdown: an audit

**Status:** read-only audit; no behaviour changed. **Date:** 2026-12-08. **Branch:** `ui/modern-shell`.
**Method:** code paths read end to end; the numbers below come from a temporary `#[cfg(test)]`
measurement in `ferrous-core` (best of three passes, dev profile `opt-level = 1`, this machine — the
Rust numbers are therefore **upper bounds** for the shipped release build; serde and the file system
are C/OS code and are close to release). The measurement module was removed after the run; it drives
the product's own functions (`SceneCollection::to_json_pretty`, `paths::write_atomic`,
`Library::open/load_collection/save_collection`, `Settings::load_or_default`, `clone`, `==`).

**Headline answers.**

* **Does saving block the frame?** The save *itself* is debounced but always runs **on the UI
  thread**, and one save of a 500-item collection is **≈2.6 ms** (serialize 0.85 + `saved_scenes`
  clone 0.08 + write/fsync/backup copy ≈1.7) — measured. A Settings save is **≈1.0 ms**. The
  *frame loop* never serialises, but it does walk the whole collection **twice per frame** (the
  autosave's `==` and the engine's `install_scenes`; history adds a third every 150 ms while idle) —
  12 µs per frame at 496 items, ~120 µs at 5 000, all on the UI thread. A **canvas** drag does not
  clone per frame: it publishes a transient override and writes once on release (§1.3). An
  **in-place** edit that changes the document every frame (a Properties/Filters slider or
  `DragValue`) does make `install_scenes` deep-clone once per changed frame, 77 µs at 496 items;
  that clone is the price of publishing a genuinely new document, not of the gesture.
* **What is the cold-start critical path?** Process → window/GPU device (eframe, S1–S5 in
  `STARTUP-UI-BUDGET.md`) → `Library::open` 0.13 ms + profile 0.06 ms + collection **1.2 ms** →
  `share_window_device` → `Engine::start`, whose largest *inline* item is **`prewarm_ffmpeg`
  (23 ms cold / 16 ms warm** by its own recorded figure) plus the **audio device open**. The JSON
  parsers are 1.3 ms of a 1.5 s budget: the startup path is devices and processes, not files.

---

## 1. Save, load and the dirty tracking

### 1.1 What triggers a save

| what | trigger | debounce | serialises | on which thread |
|---|---|---|---|---|
| **scene collection** | `FerrousApp::save_scenes_if_changed` (`app/src/app/mod.rs:661`) called from `logic` (`:894`) **every frame**; forced at `Drop for FerrousApp` (`:1795`) | `scenes != saved_scenes` **and** ≥2 s since the last save | `SceneCollection::to_json_pretty` (may clone, §1.3) | UI |
| **settings** | `save_settings` (`app/src/app/tiktok_tick.rs:56`): eframe autosave (`App::save`, interval **10 s**, `mod.rs:1511`) + `on_exit` (`:1499`); `library.save_profile` is also called **directly** from ~16 event sites (Apply/OK, profile switch, tour done, TikTok key, hotkey commits) | `save_settings` compares compact JSON with `saved_settings`; the direct sites save unconditionally | `Settings` (3.2 KB) | UI |
| **scenes into the engine** | `engine.set_scenes(&self.scenes)` (`mod.rs:892`) **every frame** | — | `install_scenes` (`engine/src/lib.rs:2355`): deep `==`, deep clone on change, lock only across the swap (R12) | UI |
| **undo history** | `History::observe(&self.scenes, busy)` (`app/src/app/edit_history.rs:52`) **every frame** | returns while `busy` (dragging/typing) or <`CHECK_EVERY` 150 ms; compares and snapshots ≥150 ms after an edit settles | deep `==` of `scenes` + `transition`, deep clone on change, keeps up to `LIMIT` 100 | UI |
| **mixer state → settings** | `persist_mixer_state` (`mod.rs:681`, called at `:757`) **every frame** | writes only when a value differs by >1e-4 | walks every channel, `item_mut(id)` per channel (a linear scan over every scene's items) | UI |

So there is **no dirty flag**: "dirty" is answered by comparing whole documents, twice per frame
(three when the history tick falls). The comparisons are cheap (§1.2) but they are O(collection) per
frame, each with a different cache/baseline, and they cannot be memoised against each other.

### 1.2 What it costs (measured, per call)

| item | 5 scenes / 25 items | 99 scenes / 496 items | notes |
|---|---|---|---|
| pretty JSON size | 22 080 B | **524 485 B** | 3 162 B for `Settings` |
| `SceneCollection::to_json_pretty` (serialise) | 26 µs | **845 µs** | includes `required_schema_version` (O(items)); clones the collection when `schema_version` is stale — the egui shell never calls `sync_schema_version`, so a group state change since load pays this |
| `clone()` | 2 µs | **77 µs** | the whole collection |
| deep `==` | ≈0.3 µs | **6 µs** equal, **7 µs** when the last item differs | matches the older 400-item figure (2.79 µs / 18.7 µs) |
| `Settings::to_string_pretty` | — | **3 µs** | |
| `Settings::clone` | — | 0.4 µs | `Engine::start` takes one clone; `adopt_settings` replaces another |
| `save_collection` (serialize + tmp + **fsync** + copy `.bak` + rename) | — | **2 618 µs** | 1.7 ms is file system work |
| `save_profile` (3 KB) | — | **1 041 µs** | so **≈1 ms is fsync + backup copy**, not bytes |
| `load_collection` (read + parse + validate) | 60 µs | **1 157 µs** | parse alone 1 127 µs |
| `Settings::load_or_default` (read + parse + migrate + sanitize) | — | 65 µs | |
| `Library::open` (2× `create_dir_all`, 2× `is_file`, migrate) | — | 131 µs | |
| config store after one save | — | **1 058 456 B** | `Big.json` + `Big.json.bak` |

**A frame costs** (500 items): `set_scenes` deep `==` 6 µs; `save_scenes_if_changed` deep `==` 6 µs;
`History` `==` 6 µs every 150 ms while idle; `persist_mixer_state` ≈ channels × items comparisons.
**A canvas drag costs nothing extra**: it draws through the engine's transient override and writes
the scene once on release (`write_commit`, `preview.rs:74`), so the next frame's `install_scenes`
scans and clones once, not once per drag frame. **An in-place edit that changes content every
frame** (a Properties/Filters slider, a mixer fader already routed through the engine) makes
`install_scenes` clone the collection on each changed frame (77 µs at 496 items) and one
`History` snapshot when it settles; that is publishing a real per-frame document change, and only a
draft/commit UI (as the canvas has) removes it. **A save costs** 77 µs (clone) + 845 µs (serialise)
+ ≈1.7 ms (write/fsync/copy), ≈2.6 ms **of blocked UI thread**, at most every 2 s while dirty, plus
once at quit.

### 1.3 The save path has the same shape as R12, only worse

R12 fixed the *engine's* half: `install_scenes` (deep compare and clone outside the `scenes` lock,
lock only for the pointer swap). The app's half was never given the same treatment:

```rust
// app/src/app/mod.rs:661
fn save_scenes_if_changed(&mut self, force: bool) {
    if self.scenes != self.saved_scenes                                 // deep ==, every frame
        && (force || self.last_scene_save.elapsed() > Duration::from_secs(2)) {
        if let Err(e) = self.library.save_collection(&self.active.collection, &self.scenes) { … }
        self.saved_scenes = self.scenes.clone();                        // deep clone, on the UI thread
        self.last_scene_save = Instant::now();
    }
}
```

Three copies of the collection are alive during a save: the editor's (`self.scenes`), the baseline
(`saved_scenes`), and the serialised `String` — plus the engine's `Arc` snapshot. None is on a
thread. `SceneCollection::to_json_pretty` (`scene.rs:1547`) can add a **fourth** clone when the
document's `schema_version` is stale. The FFI/Qt path calls `sync_schema_version` after every
mutation; the **egui shell never does**, so a group state change since load (adding its first group,
or removing its last) makes every save clone the whole collection until the next load.

`write_atomic` (`paths.rs:26`) is what makes the save expensive: `File::create(tmp)` +
`write_all` + **`sync_all()`** + `std::fs::copy(path, .bak)` + `rename`. The fsync and the
full-size copy are both serial and both on the caller.

---

## 2. Startup

### 2.1 The serial path, in order (code; no launch was run)

1. `main` (`app/src/main.rs`): logger to `ferrous-studio.log` (rotating the previous session to
   `.previous.log` and pruning crash reports), panic hooks, `work_area_points`, the window's
   adapter/device pick, `eframe` run.
2. `FerrousApp::new` (`mod.rs:349`):
   `Library::open` (**0.13 ms**) → `load_profile` (**0.06 ms**) → `load_collection`
   (**1.2 ms** at 500 items) → `settings_ui::start_probe` (**spawns**; `locate` is inside the
   thread — S8 is done) → `ferrous_link::discovery::start_listening` (**sockets + threads, inline**)
   → `share_window_device` (window GPU device/pipelines) → `Engine::start(settings.clone(),
   scenes.clone())` (**two whole-document clones**).
3. `Engine::start` (`engine/src/lib.rs:3036`), serially on the caller's thread:
   `ffmpeg::locate` (a few `is_file` stats, not a PATH scan); `ferrous_encode::probe_async` (spawns);
   **`ferrous_output::prewarm_ffmpeg` — a real FFmpeg process, "measured 23 ms cold / 16 ms warm" by
   its own comment**; `plugins::start_discovery` (spawn); build `Shared` (starts `SystemMonitor`:
   threads + first sample); **`AudioEngine::start` + `apply_device_audio` — opens WASAPI devices**;
   `SoundboardEngine::start`; `cpu::configure`; `spawn_render` (one more `locate`, then **spawns** the
   render thread, which creates the GPU compositor and its pipelines *inside* the thread);
   **`sync_links`** (a fourth `locate`, then starts every configured Link sender; "may wait for the
   render thread").
4. Back in `new`: frame-notify + pointer wake, meter thread, `Layout::load_migrated`,
   **`saved_scenes: scenes.clone()`** (+77 µs) and **`History::new(&scenes)`** (+77 µs).
5. Frame 2: monitors (`ferrous_capture::list_monitors`) and GoXLR detection (`goxlr::detect`) run
   in `tick` once `frames_seen > 1` (S7 done).

**Deferred already (verified):** the plugin folder scan, the `ffmpeg -encoders` probe, the settings
FFmpeg probe, monitors/GoXLR. `sysmon` is started by the engine but paused by the first UI frame when
no dock needs it.

**Still inline and deferrable:** `prewarm_ffmpeg` (23 ms cold), the audio-device open,
`discovery::start_listening`, and `sync_links`. None is needed before the first frame: the FFmpeg
`-thread_queue_size` answer is only read by `Output::start`, discovery only needs to be listening
before the *user* opens a receiver, and a Link sender has no client until someone connects.

### 2.2 The `[startup]` marks

`app/src/startup.rs` records four moments under `FERROUS_STARTUP_LOG=1` — process→window,
window→app ready (`FerrousApp::new`), app ready→first update, first update→presented — and logs one
`[startup]` line when the first frame is on screen. **Not measured here**: the marks need an app
launch, which this audit may not do. What the code already bounds them to: the parsers contribute
≈1.3 ms of the "app ready" step; the inline items in §2.1 (FFmpeg probe, audio devices, the two
startup clones) are the parts a launch would attribute to `Engine::start` versus `eframe`'s own
window/device creation.

---

## 3. Shutdown

`QUIT_BOUND` (`engine/src/lib.rs:5145`) = `ferrous_output::STOP_BOUND` (**17 s**, `output/src/lib.rs:846`; 2 s in
unit tests) + 500 ms ⇒ **17.5 s**.

The path, in order, **all on the caller's thread** (the main/UI thread, after the event loop has
ended and the window is destroyed):

1. `on_exit` (`mod.rs:1499`): `save_settings` (up to ≈1 ms) and TikTok shutdown.
2. `Drop for FerrousApp` (`mod.rs:1793`): `save_scenes_if_changed(true)` — **forced**, so a dirty
   collection pays clone + serialize + fsync + `.bak` (≈2.6 ms at 500 items) — then `save_profile`
   (≈1 ms).
3. Fields drop in declaration order, `engine` first (`mod.rs:92`): `Drop for Engine`
   (`engine/src/lib.rs:5347`) sets `stop`, releases encoder leases (`wait_for_encoder_flush`, bounded),
   takes the outputs, and **`finalise_outputs` waits up to `QUIT_BOUND` for every output
   concurrently** (E8: one bound for a stream + a recording + the vertical companion + both replay
   rings, instead of one each), terminating a muxer that misses it by pid. Then `drop(vcam)` and
   finally **`render.join()` — unbounded**.
4. eframe/window teardown continues after the app is dropped.

**Does the UI freeze?** No repaint freeze: the window is already gone. What the user gets instead is
a **process that outlives the window for up to ~17.5 s** (plus an unbounded render join): a taskbar
ghost, a config folder held open, audio devices still open, and a relaunch during that window racing
the same files (the atomic writer makes that safe) and the same devices.

**What can still take that long:** an FFmpeg muxer wedged on a dead network stream or a stuck
volume, a replay ring that must finalise before its generation directory is removed, the virtual
camera drop, and the render loop reaching its next frame (a compose blocked on a GPU fence or a
plugin). A clean stop is milliseconds; the bound is the insurance.

---

## 4. Profile and collection load: parse, migration, validation

* **Parse** (`SceneCollection::parse_checked`, `scene.rs:1534`): a schema-version check on the text
  before serde (a newer document is refused **by name**), `serde_json::from_str`, `repair_groups`,
  `validate_groups`, `sync_schema_version`. Then `from_json_str` repairs an empty scene list, clamps
  `current` and raises `next_id` past the largest id. Measured: **1.13 ms** for 496 items, 60 µs for
  25.
* **Settings** (`Settings::read_profile`, `settings.rs:1418`): read, `migration::load` (schema marker
  `schema_version`; a pre-marker profile is migrated **once**, written back atomically with the old
  file as `.json.bak`, and the migration is idempotent), `sanitize` (range clamps: fps, bitrates,
  keyframe interval, B-frames…). On a damaged file: the `.bak` is tried, then defaults; the damaged
  file is kept as `.json.bad` and never overwritten. Measured: 65 µs.
* **Profile/collection switch**: `Library::set_active` writes `active.json` atomically; the shell
  re-reads both documents and calls `History::reset` (another clone).
* **Validation cost and shape** (O(n²) checked):
  - `validate_groups` early-outs on a group-free document (checks every item once). With groups it
    walks each parent chain (≤ `MAX_GROUP_DEPTH`) and, for every `Clone` item, does
    `group_ids.contains(source)` — a **linear scan of every group in the collection, per item** ⇒
    O(items × groups). Fractions of a millisecond at 500 items; a shape to watch, not a problem.
  - `repair_groups` rebuilds a `HashMap` per scene and, **inside a loop that restarts after every
    repair**, walks every chain: worst case O(items² × depth) on a document with many broken
    chains. Valid documents do one pass.
  - `required_schema_version` scans every scene (`has_groups`) per serialise and after every FFI
    mutation; `from_json_str` scans every item for `next_id`. Both O(items), fine.
  - In the app: `persist_mixer_state` is **O(channels × items) per frame** (one linear `item_mut`
    per channel), and `clonable_items` is O(items) per properties-tab draw. Neither is quadratic in
    the collection alone, but the channel count multiplies it.

At the audited size (99 scenes / 496 sources) nothing is super-linear enough to see. A 10× larger
project would make load ≈10 ms and the drag clone ≈0.8 ms/frame — still usable, but that is where the
first of the findings below starts to hurt.

---

## 5. The library and profile store

Layout under `%APPDATA%\Ferrous Studio` (or `FERROUS_CONFIG_DIR`), `crates/ferrous-core/src/library.rs`:

| path | written by | growth |
|---|---|---|
| `profiles/<name>.json` + `.json.bak` | every settings save (atomic, previous kept) | one `.bak` per profile; `.json.bad` only when a load failed (one per name) |
| `collections/<name>.json` + `.json.bak` | every scene save | one `.bak` per collection (same size as the collection!) |
| `active.json` | profile/collection switch | tiny |
| `ferrous-studio.log` + `ferrous-studio.previous.log` | the logger (info) | **rotated per launch, no size cap within a session** |
| `crash-<stamp>.txt` | panic hook | **capped at 5** (pruned at every launch) |
| `native-crash.txt` | native crash handler | one file |
| `diagnostics/ferrous-diagnostics-<stamp>[-n].zip` | Help → Report a problem | **unbounded** — each save adds a zip of both logs + settings + scenes + up to five crash reports |
| `webview/` | the browser dock's WebView2 profile | **unbounded** (browser cache/history, no retention) |
| `screenshots/`, `sounds/`, `clipboard/` | user actions | user data |
| `vst3-cache.json`, `tiktok.json`, `tiktok-chat.json`, `tiktok.session` | features | one file each |
| `replay-*` (in the recording folder, not the config dir) | replay buffer generations | removed after the muxer exits |

Every save **rewrites the whole document**: a 0.5 MB collection writes 0.5 MB and copies the previous
0.5 MB to `.bak` (measured: 1.06 MB on disk after one save). There is no incremental or per-scene
file, and no journal.

---

## 6. Ranked findings

| # | finding | class | sev | size |
|---|---|---|---|---|
| **P1** | **A save blocks the UI thread**: serialize + `saved_scenes` clone + **fsync** + a full copy of the previous document. Measured 2.6 ms for 496 items, 1.0 ms for Settings; a slower volume or a real-time AV scanner multiplies the fsync/copy by 10–100×. Debounced, never off-thread. | T | **S2** | S |
| **P2** | **The collection is deep-compared twice per frame** (`save_scenes_if_changed` and `install_scenes`; `History` adds a third every 150 ms while idle): 12 µs/frame at 496 items, ~120 µs at 5 000, ~0.7–7 ms/s at 60 fps. A **canvas** drag does not clone (override + one commit); an **in-place slider/filter edit** clones 77 µs per changed frame (`install_scenes`) because the document really changed, and `History` snaps once when it settles. | T | **S2** | M |
| **P3** | **Undo retains up to 100 full snapshots** (`History::LIMIT`), each the whole collection: ~0.5 MB serialised ⇒ roughly **50 MB** at 100 steps for a 500-item project, and proportional to project size. No byte cap, no per-scene deltas. | M | S3 | M |
| **P4** | **Startup still pays two whole-document clones and three inline device/process steps**: `Engine::start(settings.clone(), scenes.clone())`, then `saved_scenes.clone()` + `History::new` clones; `prewarm_ffmpeg` (23 ms cold / 16 ms warm) and the audio-device open on the start thread; `discovery::start_listening` + `sync_links` before the first frame. The parsers are only 1.3 ms. | L | S3 | S |
| **P5** | **Quit can hold the process for 17.5 s (+ an unbounded render join) after the window is gone**, on the caller's thread: a wedged muxer, a replay ring, the vcam drop; the window is already destroyed, so this is a taskbar ghost, not a frozen UI. | R | S3 | S |
| **P6** | **Unbounded store growth**: `diagnostics/*.zip` (one per report, each a few MB with logs + scenes + 5 crash reports) and the WebView2 profile have no retention; the session log has no size cap (rotated per launch only). Crash reports and the log *rotation* are already bounded. | M | S3 | S |
| **P7** | **`validate_groups` is O(items × groups)** (linear `contains` per clone item) and `repair_groups` can go quadratic on many broken chains; `persist_mixer_state` is O(channels × items) per frame. Nothing measurable at 500 items; name it before a 5 000-item project. | T | S4 | S |
| **P8** | **`Library::open` re-creates both folders and re-checks the migration on every open** (131 µs), and `list()` re-reads the directory on every `profiles()`/`unique_name()`/`remove()` call. Trivial today; it is on the startup path and on every dialog open. | T | S4 | S |

**What each fix is, in one line** (no code changed by this audit):

- P1: save on a writer thread (clone into it, fsync there, report back); `saved_scenes` becomes
  `std::mem::replace(&mut self.saved_scenes, scenes_to_write)` — the clone is already needed for the
  serialiser, so reuse it instead of cloning twice.
- P2: one `u64` edit generation bumped by the editors, replacing the per-frame `==`s; `install_scenes` and
  `History` take `Arc<SceneCollection>` (the engine already stores one) and clone only on a real edit.
- P3: cap the undo stack by bytes (e.g. 64 MB) instead of 100 snapshots.
- P4: `prewarm_ffmpeg`, `discovery::start_listening` and `sync_links` after the first frame;
  `Engine::start` takes the `Arc<SceneCollection>` the engine stores instead of a clone.
- P5: bound `render.join()` against the same `QUIT_BOUND` (or report it in the shutdown line), so the
  process cannot outlive the window by an unbounded join on top of the 17.5 s.
- P6: prune `diagnostics/` (keep N newest) and cap the WebView2 cache; cap the log per session.
- P7/P8: swap the `contains` for a `HashSet` at load, and cache the directory listing until a save
  or a switch.

---

## 7. Necessary, verified — do not change these

* **`write_atomic`** (`paths.rs:26`): temp file, `sync_all`, rename, and the previous version kept as
  `.json.bak`. Tested (`atomic_write_replaces_and_keeps_the_previous_file`,
  `saving_keeps_the_previous_version_as_a_backup`). A crash or power cut cannot leave half a
  document.
* **A damaged document is never destroyed**: `Settings::read_profile` falls back to `.json.bak`, then
  defaults, and keeps the broken file as `.json.bad`; `Library::load_collection` does the same. Tests
  cover both (`a_damaged_scene_collection_is_kept_aside_and_a_missing_one_is_not`,
  `loading_repairs_an_out_of_range_current_scene_and_an_empty_file`).
* **Migration is one-time, atomic and idempotent**: the `schema_version` marker is written back
  through the same atomic writer, the pre-migration file becomes `.bak`, and a document already at
  (or newer than) this build's version is never rewritten (`settings.rs:1410-1446`,
  `library.rs:75` renames a pre-profile `settings.json`/`scenes.json` to "Default").
* **Names are file-safe** (`library::sanitize`), and `Library::remove` refuses to delete the last
  profile or collection.
* **The R12 property**: `install_scenes` does the compare, the clone and the studio reconcile
  **outside** the `scenes` lock; only the pointer swap and the studio-index publication are locked, so
  the render loop sees the old collection or the new one, never a partial one (tested with a
  lock-hold counter).
* **Crash reports are capped at five** and the log is rotated per launch, so a crash loop cannot fill
  the disk with either (`crash.rs`).
* **The diagnostics bundle redacts** stream keys and passwords and is produced by one writer
  (`app/src/report.rs`, `diagnostics.rs`), with `-2`, `-3` suffixes so a second save never overwrites
  the first.
* **Save debouncing exists** (2 s scenes, 10 s settings; `saved_settings` skips an unchanged
  autosave, while the explicit Apply/OK sites save deliberately) — it is the *thread and the
  copies*, not the interval, that cost.

---

## 8. What could not be measured, and why

* **The `[startup]` marks (cold and warm).** They need an app launch, which this audit may not do.
  The marks themselves are in `app/src/startup.rs` and the budget in `STARTUP-UI-BUDGET.md`; the one
  inline figure quoted (`prewarm_ffmpeg`, 23 ms cold / 16 ms warm) is the engine's own recorded
  comment, not a run from this audit.
* **fsync on a slow volume or with real-time AV scanning.** This machine's NVMe gives the ≈1 ms per
  small save and ≈1.7 ms of the 2.6 ms collection save; a spinning disk, a network profile or an AV
  filter can be 10–100× that, which is why P1 is ranked S2 despite a small number here.
* **The UI thread's actual frame time with a large project** (the frame-loop compares and the drag
  clone in situ): the components are measured above; composing them into a frame would need the app
  running.
* **The 17.5 s quit in practice**: no output was started, so no muxer was finalising. The bound and
  the code path are verified; the realistic worst case (a wedged muxer) cannot be produced without a
  stream and a stalled peer.
* **Peak memory of the undo stack**: measured as collection size × limit (0.5 MB × 100), not as RSS;
  the in-memory structure is smaller than its JSON but the same order.
