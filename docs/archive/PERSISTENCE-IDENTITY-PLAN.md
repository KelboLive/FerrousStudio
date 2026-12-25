# Scene identity / generation: design for the per-frame compares (P2)

**Status: design only — no source change has been made.** This records the P2 fix designed after
`docs/archive/AUDIT-PERSISTENCE.md`; it is deliberately not landed while the app's frame/preview path is
being edited by another lane (`app/src/app/{preview,dialogs,filters_ui,docks}.rs` and four more are
dirty) and while a no-build window was in force. The gates below were run on the current tree and
are **not** a verification of this design.

## 1. What actually runs every frame

`FerrousApp::tick` (`app/src/app/mod.rs:740`) runs once per painted frame and does, in order:

1. `self.engine.set_scenes(&self.scenes)` (`:892`) → `install_scenes` (`crates/ferrous-engine/src/lib.rs:2355`)
   deep-compares the whole collection against `Shared::scenes` (`==`), and on a difference deep-clones
   it and swaps the `Arc` under the lock.
2. `self.save_scenes_if_changed(false)` (`:894`) deep-compares `self.scenes != self.saved_scenes`
   (`:662`) and, if dirty and ≥2 s since the last write, serialises + fsyncs + clones the baseline.

`History::observe` (`app/src/app/edit_history.rs:52`) adds a third deep compare every 150 ms while
idle; it returns early while `busy` (pointer down / typing), so a gesture gets one snapshot when it
settles, not one per drag frame.

So a no-change frame pays **two whole-collection `==`** (≈6 µs each at 496 items — measured, best of
three, `docs/archive/AUDIT-PERSISTENCE.md` §1.2) and allocates nothing. At 5 000 items the compare is linear
(≈60 µs each), so ≈120 µs/frame ≈ 7.2 ms/s at 60 fps.

**Correction to the audit:** a **canvas** drag is already commit-on-release. `DragState`/
`HandleDrag` compute a draft transform; `sync_drag_override` (`app/src/app/preview.rs:758`) sends it
to the compositor as a transient override every frame; `write_commit` (`preview.rs:74`) writes the
scene once at `drag_stopped` or Escape. `tick` runs **before** the docks draw, so even that one write
is published and saved on the next frame. The canvas gesture therefore does not clone the collection
per frame today. The per-frame clone that does occur comes from an **in-place value edit** (a
Properties/Filters `Slider`/`DragValue` that changes the document on each frame of the drag): the
scene genuinely is a new document each frame, so `install_scenes` must clone to publish it. Removing
*that* clone needs the same draft/commit treatment the canvas has, i.e. a UI change, not an
identity check.

## 2. Design

Goal: a no-change frame does **O(1)** work (ideally one atomic load) and publishes/saves only when
the document changed. Replace both `==` with a monotonic edit generation.

### 2.1 Where the generation lives

Put it on the document, as a non-serialised field:

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]   // PartialEq becomes manual
pub struct SceneCollection {
    // ...
    /// Bumped by every mutating path. Not part of the file: an old document loads at 0.
    #[serde(skip)]
    revision: u64,
}

impl PartialEq for SceneCollection { /* compare scenes, current, next_id, transition, schema_version — not revision */ }
impl SceneCollection {
    pub fn revision(&self) -> u64 { self.revision }
    pub fn touch(&mut self) { self.revision = self.revision.wrapping_add(1); }
}
```

`Clone` carries the revision (a clone of the same document is the same generation). `to_json_pretty`'s
temporary clone carries it too and `serde` ignores it.

Why on the document rather than only in `FerrousApp`: every structural edit in `ferrous-core`
(`add_scene`, `remove_scene`, `move_scene`, `duplicate_scene`, `duplicate_item`, `paste_item`,
`add_item`, `add_item_to`, OBS import) can bump by construction; the FFI (`ferrous-ffi`) already
funnels every edit through `mutate_collection`/`replace_collection` and can `candidate.touch()` there;
the app then only has to bump direct field writes. A standalone app `u64` would leave core/FFI edits
uncovered.

A manual `PartialEq` is required because today's derive includes the new field; keeping `==` a content
compare preserves every existing caller (tests, gets, `History::same`) while the hot paths use
`revision()`.

### 2.2 What bumps it (the complete inventory)

Core methods (bump inside the method, after the mutation):
`alloc_id` (only when called as part of an edit; see note), `add_scene`, `remove_scene`,
`rename_scene`, `duplicate_item`, `paste_item`, `duplicate_scene`, `duplicate_scene_as`,
`move_scene`, `add_item`, `add_item_to`, and `import_obs`'s collection loop.
`alloc_id` is also called by `Default`/tests; bump there or at its edit callers.

FFI (`crates/ferrous-ffi/src/engine.rs`): `mutate_collection` (`:195`) and `replace_collection`
(`:172`) call `candidate.touch()`/`collection.touch()` after validation.

App direct writes (all in event handlers, none per frame):
- `self.scenes.current = …` — `commands.rs:200`, `mod.rs:1397/1403`, `multiview.rs:204`,
  `preview.rs:566`, `scenes.rs:201/263`, `remote.rs:168/196`.
- `self.scenes.transition` / scene `transition` — `preview.rs:554`, `scenes.rs:172-174`.
- scene name / structure — `scenes.rs:90/153/160/164/183/232/237/244/277`.
- item fields via `edit_scene_mut` / `item_mut` — `dialogs.rs`, `mod.rs:707/823/885`,
  `mixer.rs:115`, `scenes.rs:302/311/360`, `sources.rs:769/780/1106/1210/1385`, `properties.rs:40`,
  `dock.rs:374`, `mod.rs:1261`.
- whole-document replacement — `library.rs:140` (profile/collection switch), `settings_ui/mod.rs:258`
  (apply), `edit_history.rs:6/12` (undo/redo), OBS import.

Each of those calls `self.scenes.touch()` (or the mutation method does it). `persist_mixer_state`
(`mod.rs:681`) must look values up immutably and write/touch only when the 1e-4 comparison differs;
today it takes `item_mut` per channel every frame.

### 2.3 Engine boundary

`Shared` gains `scenes_revision: Mutex<u64>` next to `scenes` (or an `AtomicU64` if updated before the
swap; the lock already serialises the swap, so a plain `u64` inside the same critical section is
simplest). `install_scenes` takes the caller's revision:

```rust
fn install_scenes(slot: &Mutex<Arc<SceneCollection>>, revision: &Mutex<u64>,
                  scenes: &SceneCollection, on_swap: impl FnOnce(..)) -> bool {
    let previous_revision = *revision.lock();
    if previous_revision == scenes.revision() { return false; }
    let new = Arc::new(scenes.clone());       // real edit only
    let mut guard = slot.lock();
    let old = std::mem::replace(&mut *guard, new.clone());
    *revision.lock() = scenes.revision();
    on_swap(&old, &new);
    true
}
```

Keep the current `set_scenes`/`install_scenes` content-compare for benches and tests that construct a
collection ad hoc; add `set_scenes_revision(&self, scenes, revision)` (or make `set_scenes` take
`Option<u64>`) for the app and FFI. `Engine::start` initialises `scenes_revision` to the starting
collection's revision (0 at launch).

Ordering note: read `scenes.revision()` before the lock and re-read it inside? The app only mutates on
the UI thread and calls `set_scenes` from that same thread, so revision and contents cannot change
between; the FFI holds its collection lock while publishing. Document the invariant.

### 2.4 Autosave

Replace `saved_scenes: SceneCollection` with `saved_revision: u64`:

```rust
fn save_scenes_if_changed(&mut self, force: bool) {
    if self.scenes.revision() != self.saved_revision
        && (force || self.last_scene_save.elapsed() > SAVE_INTERVAL)
    {
        match self.library.save_collection(&self.active.collection, &self.scenes) {
            Ok(()) => { self.saved_revision = self.scenes.revision(); self.last_scene_save = Instant::now(); }
            Err(e) => log::warn!(...),          // stay dirty and retry (today it marks clean even on failure)
        }
    }
}
```

Removing `saved_scenes` also removes the 77 µs per-save baseline clone and one whole collection of
retained memory. `library.rs:141` (`profile/collection switch`) sets `saved_revision` to the loaded
revision instead of cloning.

**`current` is in the document too.** A scene switch must publish (the engine reads
`scenes.current`), so it bumps. It must *not* create an undo entry: keep `History::same` (scenes +
transition, excluding `current`) as-is, or add a second `doc_revision` bumped by everything except
`current`. Keeping History's 150 ms compare is the smaller change and preserves behaviour exactly.

### 2.5 External paths

`remote.rs` (OSC/HTTP commands) writes `self.scenes…` directly → add `touch()` at each command.
OBS import and `settings_ui` replace the collection → `touch()` after replace. Undo/redo swap whole
collections → `touch()` when the history step returns true. Profile/collection switch → loaded file
has revision 0; after `load_collection`, `touch()` so the new document differs from the old baseline
and is published/saved (or seed the loaded revision from a counter).

## 3. The blocker: per-frame read-while-mutably-borrowed UI

Several screens take `&mut SceneItem` **once per frame just to draw**:

- `properties_contents` (`app/src/app/properties.rs:40`) holds `item_mut(id)` across the whole panel;
  widgets (`checkbox`, `Slider`, `DragValue`) write through it only on interaction, but the mutable
  borrow exists every frame.
- The Properties dock **title** calls `item_mut(id)` every frame (`dock.rs:374`) purely to read
  `kind_label()`.
- Open dialogs do the same (`dialogs.rs`), and `filters_ui` edits through a `&mut` chain.
- `persist_mixer_state` takes `item_mut` per source channel every frame (`mod.rs:681`).

If `item_mut` bumps the revision, every one of these bumps every frame and `install_scenes` clones
every frame — worse than today. The fix is the same trick the canvas uses, at item scale:

```rust
let Some(mut item) = self.item(id).cloned() else { return; };  // one item, not the collection
// ... draw/edit the local copy exactly as today ...
if self.item(id) != Some(&item) { self.set_item(id, item); }   // one write, one touch
```

For the title, use a new immutable `item(&self, id)`. For `persist_mixer_state`, compare immutably
and mutate only on a real difference. This is mechanical for `properties_contents` (the local copy
supports the same `&mut` field access; no `&mut self.scenes` is held while drawing), but `dialogs.rs`
and `filters_ui.rs` are **currently dirty from another lane** and must be coordinated, not edited
under it.

## 4. Tests (to be written with the implementation)

1. `a_frame_without_a_change_does_zero_deep_work` — `#[cfg(test)] static DEEP_COMPARES: AtomicU64`
   incremented only in the `==` fallback; call `install_scenes` twice with the same revision; assert
   the counter is 1 after the first call and still 1 after the second, and the second returns false.
2. `a_real_change_bumps_the_generation_and_saves_once` — bump `touch()`, run the autosave decision
   with a temp `Library`; assert exactly one file write and `saved_revision` advanced.
3. `a_drag_frame_does_not_clone` — `set_transform_override` + `set_scenes` with an unchanged
   revision; assert a `#[cfg(test)] static DEEP_CLONES` counter stays 0.
4. `a_settled_drag_writes_one_history_entry` — `History` test: commit one transform, observe while
   `busy`, then after `CHECK_EVERY`; assert one undo entry (existing history tests extend this).
5. `an_external_mutation_still_saves` — mutate through the FFI choke point / a direct `touch()` as a
   script would; assert the next autosave writes.
6. `per_frame_cost_is_constant` — build 25-item and 5 000-item collections; call the versioned
   `install_scenes` N times with a fixed revision; assert the deep-compare counter is 1 per call and
   the counting allocator records 0 allocations per call (size-independent).

The counting allocator in `render_bench` can be copied into the test module.

## 5. Numbers

Measured earlier (496 items, dev `opt-level = 1`; release is at least as fast for serde/FS, and the
compare is pure Rust):

| per frame | now | with the generation |
|---|---|---|
| two deep `==` | 12 µs | ~0 (two `u64` loads) |
| allocations | 0 | 0 |
| canvas drag | 0 clones (override + 1 commit) | 0 clones |
| in-place slider drag | 1 clone / changed frame (77 µs) | 1 clone / changed frame (unchanged; needs draft/commit UI) |
| save | 2.6 ms (77 µs clone + 845 µs serde + ~1.7 ms I/O) | ~2.5 ms (clone removed) |

At 5 000 items the compare scales linearly: ≈120 µs/frame now (≈7.2 ms/s at 60 fps) → ~0. The clone
and save scale the same way (≈770 µs clone; ≈8.5 ms serde); the 10× estimate assumes the document is
10× larger, not that the per-item cost changes.

Allocations per frame were not re-measured after `target` was cleaned and builds were paused; the
earlier audit run recorded 0 allocations for the compare path (Vec/String `PartialEq` does not
allocate) and one whole-document clone per changed frame.

## 6. What could be missed

- Any app mutation site not given `touch()`: the change still reaches the screen only if something
  else bumps, otherwise the engine keeps the old collection and the autosave never sees it. The
  high-risk spots are the direct field writes in `remote.rs`, dialogs, and `properties`/`filters`
  after the local-copy refactor. A debug-only deep compare at save time (behind an env var, off in
  normal runs) can turn a silent miss into an assertion during development.
- `current`-only changes must bump for the engine but not create undo entries; a single counter plus
  the existing `History::same` handles this, but a second counter is the alternative if History's
  compare is also to be removed.
- A failed save must not advance `saved_revision` (today the baseline clone happens even when the
  write failed; the design fixes that).
- FFI/script edits are only covered if they pass through `mutate_collection`; a future C export that
  edits the collection directly must call `touch()` too.
