# The undo history's memory: from 100 full snapshots to per-scene sharing

The measurements below began as a read-only analysis of `app/src/history.rs` on 2026-12-08; §0 is the
implementation that followed. The numbers come from a temporary harness outside the repository
(`%TEMP%\opencode\undo-measure`), which builds a synthetic project with the measured shape of the
audit's 99-scene / 499-item profile (`docs/archive/AUDIT-PERSISTENCE.md` §1.2: 524 485 B pretty JSON, 77 µs
clone at 496 items), clones it 101 times in a fresh process, and reads `WorkingSetSize` via
`GetProcessMemoryInfo`. The heap model is a recursive walk of every `Vec::capacity`,
`String::capacity`, `PathBuf` and nested filter/source payload, so it accounts for heap data, not
`size_of`.

Two profiles are reported:

- **light** - the mixed capture project with a few LUT/colour filters, no plugin state.
- **heavy** - the same project plus a 4 KB opaque VST3 `state` string on every 10th item. This is
  the profile whose compact JSON (542 275 B at 499 items) matches the audit's 524 485 B pretty JSON,
  so it is the realistic "real project" case; light is the floor.

## 0. Implemented shape (2026-12-08)

The recommendation is now in `app/src/history.rs`, with two small support methods in
`crates/ferrous-core/src/scene.rs`:

- **Live collection: unchanged.** `SceneCollection.scenes` stays `Vec<Scene>`; every caller keeps
  `&mut Scene` and no engine/autosave/editor type changed.
- **History entry:** `Snapshot { skeleton: SceneCollection, scenes: Vec<Arc<Scene>> }`. `skeleton`
  is `now.skeleton()` (empty scenes, but `current`, the id cursor, the collection transition and the
  schema marker). `scenes` is built by deep-comparing each live scene with the previous entry and
  `Arc::clone`-ing unchanged ones; a changed scene is **deep-cloned into a new `Arc`**. The clones
  belong to the history, so a later `&mut Scene` cannot reach them; nothing calls `Arc::get_mut` or
  `make_mut` on a stored scene.
- **Undo/redo:** materialise the snapshot's Arcs into a plain `SceneCollection` (one deep clone,
  only on undo/redo), then install it with the existing `current`-preserving rule.
- **Byte cap:** 32 MB of *accounted* bytes (each shared scene allocation counted once), oldest undo
  steps first, then farthest redo steps. `History::evicted_steps()`/`evicted_note()` expose it; the
  shell toasts the note and the log gets one `warn!` line.
- **Accounted bytes for 100 steps** (the in-app test project, colour sources):

  | Items | Scenes | Accounted at 100 steps |
  |---:|---:|---:|
  | 100 | 20 | **262 444 B (0.26 MB)** |
  | 499 | 100 | **482 170 B (0.48 MB)** |

  The same 100 steps were 5.7 MB (100 items) and 50.8 MB (499 items) with full snapshots in §1.
- **Tests** (`app/src/history.rs`, plus two core tests): a live mutation after a snapshot leaves the
  snapshot deep-equal to the old state; 100 steps at 100 items stay under 2 MB; undo/redo restores a
  scene added, removed and reordered; the byte cap evicts and reports; the existing busy/settle test
  still lands one gesture as one step.



## 1. What a full snapshot held (before this change)

The old `History` stored `Vec<SceneCollection>` twice (`undo`, `redo`) plus one `base: SceneCollection`
(`app/src/history.rs` at the time of measurement). Each entry was the **whole document**, not a
scene, item or patch:

| Layer | Type | What is cloned per step |
|---|---|---|
| collection | `SceneCollection` (`scene.rs:1053`) | `scenes: Vec<Scene>`, `current`, `next_id` (private), `transition`, `schema_version` |
| scene | `Scene` (`:834`) | `name: String`, `items: Vec<SceneItem>`, `vertical: Vec<VerticalPlacement>`, optional `Transition` |
| item | `SceneItem` (`:607`) | `id`, `name: String`, `source: SourceConfig`, `Transform` (44 B, inline), `video_filters`, `audio_filters` (two `Vec`s), audio fields, group `parent`, colour, show/hide transitions |
| source | `SourceConfig` (`:12`) | every variant's `String`/`PathBuf`/stable id: display path + device name, window class/process/title, game program, browser URL + CSS, media path, plugin settings JSON, OBS plugin id/name/settings, text + font + file |
| filters | `Filter<VideoFilter>` / `Filter<AudioFilter>` (`filters.rs:226-227`) | the `Vec` itself, plus LUT paths, plugin settings, and **VST3 `path`/`cid`/`name`/`state`**; `state` is opaque base64 and can be kilobytes |

Measured `size_of` (inline bytes; the heap is separate):

| Type | `size_of` |
|---|---:|
| `SceneCollection` | 120 B |
| `Scene` | 144 B |
| `SceneItem` | 344 B |
| `SourceConfig` | 136 B (largest variant, including the tag) |
| `Transform` | 44 B |
| `Transition` | 72 B |
| `Filter<VideoFilter>` | 56 B |
| `Filter<AudioFilter>` | 104 B |

A step is created by `observe` (`history.rs:43-56`): `now.clone()` goes into `base`, the old base moves
into `undo`, and the oldest entry is dropped with `undo.remove(0)` past `LIMIT = 100`. `undo`/`redo`
also clone: `target.clone()` into `base` and `now.clone()` into the opposite stack (`history.rs:83-94`).
So one gesture costs one full deep clone, and the stack retains 100 of them plus `base`.

### Cost per snapshot and the 100-step peak

"Snapshot" = inline struct + deep heap. "RSS" is the measured working-set delta for **101** retained
snapshots (`undo` 100 + `base`), divided by 101; it includes allocator overhead and is the number to
budget with. Peak is the same delta for all 101.

| Items | Scenes | Light: model / snapshot | Light: RSS / snapshot | Light: peak at 100 steps | Heavy: model / snapshot | Heavy: RSS / snapshot | Heavy: peak at 100 steps |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 | 2 | **8.1 KB** | **6.2 KB** | **0.62 MB** | 12.7 KB | 11.5 KB | 1.16 MB |
| 100 | 20 | **79.3 KB** | **56.4 KB** | **5.7 MB** | 125.4 KB | 106.5 KB | 10.8 MB |
| 499 | 100 | 394.0 KB | 288.1 KB | 29.1 MB | **624.2 KB** | **503.3 KB** | **50.8 MB** |
| 1000 | 200 | **790.7 KB** | **567.2 KB** | **57.3 MB** | 1.25 MB | 1.01 MB | 102.2 MB |

The user's "~50 MB at 100 steps for the 499-item project" is the heavy 499 row: **50.8 MB**. The
light profile is **29.1 MB**; both are real answers depending on whether any item carries a VST3 or
plugin state blob. At 100 items the answer to "bytes per snapshot" is **79 KB modeled, 56 KB RSS**
(light), **125/107 KB** heavy. The peak at 100 steps for 100 items is **5.7 MB** light, **10.8 MB**
heavy.

A single VST3 state is copied into every snapshot that contains it. With a 1 MB state on one item,
100 steps add **~100 MB** by itself, regardless of item count.

## 2. What the worst case is in practice, and whether it shrinks

The design is already better than a naive drag recorder: `history_tick` computes
`busy = typing || pointer.any_down()` and `observe` returns while busy (`app/src/app/edit_history.rs:51-52`);
a canvas gesture publishes a transient override and writes the scene **once on release**
(`app/src/app/preview.rs:74, 1141-1154`). So a drag is one step, not one per frame.

But a settled edit is still one full snapshot. A session of 100 gestures reaches the cap; the 101st
clone (plus `base`) is the **29-51 MB** above at 499 items, or **57-102 MB** at 1000. It stays there
for the rest of the session. The other live copies are outside `History`: `self.scenes`,
`saved_scenes` (autosave baseline), and the engine's `Arc` snapshot are three more full collections;
`History` is the largest because it keeps 101 of them.

**Does it shrink?** Partly, and not in a way that reclaims the peak:

- `undo.remove(0)` drops one `SceneCollection`, which frees that snapshot's `Vec`/`String` payloads at
  once. At steady state one step frees one and the next allocates one: memory stays at the cap.
- There is no `truncate`; `reset` uses `undo.clear()`/`redo.clear()` (`history.rs:36-40`). `clear` frees
  every snapshot's heap. Measured on the 499 heavy profile: **51.5 MB freed** by `clear`, and the
  working set returned to its pre-clone level.
- The outer `Vec` capacity stays. `undo: Vec::new()` grows to capacity 128 by 100 pushes, so
  `remove(0)` leaves 128 × 120 B = **15.0 KB** of inline slots alive; `clear` leaves the same 15 KB.
  `shrink_to_fit` on that vector would save **~3.4 KB** at len 100, and measured **0 B** on the
  retained snapshots because `clone()` allocates exact-length `Vec`s and `String`s. `shrink_to_fit` is
  not a lever here.
- The allocator does return the freed big blocks: `clear` dropped the working set by 51.5 MB, not just
  the 15 KB header array. So a reset genuinely recovers; eviction only recovers one step at a time.

Worst practical case: a 1000-item project with plugin state, edited for 100 steps = **~102 MB** in
`History` alone, plus the three live copies (~0.4 MB each) and any undrawn redo entries. A remote
client or automation that mutates scenes while no pointer is down bypasses `busy` and can add a step
every 150 ms (**6.7/s**), filling the 100-step stack in **15 s**; that is the fastest way to the peak.

## 3. How much is one field, and what would a delta or COW save?

### Step composition

`History` stores no diff, so the exact "one field" count cannot be read back from it. Structurally,
the settled-edit rule makes a normal session overwhelmingly one-item steps:

- Canvas move/resize/rotate/crop: one `Transform` on one item (`write_commit`, `preview.rs:74`). The
  information is `id` (8 B) + `Transform` (44 B) + a name copy in the delta ≈ **66 B**, against a
  **394 KB** light snapshot: **~6,000×** smaller (heavy: 624 KB, **~9,500×**).
- Properties Apply, filter add/remove/reorder, visibility/mute/lock: one item or one filter chain.
- Add/remove/reorder item: one scene's item vector.
- Add/remove/reorder scene, collection transition, OBS import, template: many scenes.

A reasonable planning figure is **90-100 of 100 steps touch one item, and 90+ touch one scene**;
scene-level edits are the remaining 0-10. The measured 499-item project has ~5 items per scene and a
light scene of **3.9 KB average, 4.9 KB max**; heavy scenes average 6.2 KB, max **27.9 KB**
(the scene holding a VST3 state).

### Option A - byte cap alongside the step cap (cheapest)

Drop oldest until the retained bytes are under N MB. This needs a byte measure: `size_of` is wrong,
and a deep walk or a one-off `serde_json::to_vec(...).len()` per step is required (the latter is
~845 µs at 500 items, ~6 ms/s at 6.7 steps/s, acceptable but not three lines). With the measured
RSS per snapshot:

| Byte cap | 499 light (288 KB) | 499 heavy (503 KB) | 1000 light (567 KB) | 1000 heavy (1.01 MB) | 100 light (56 KB) |
|---:|---:|---:|---:|---:|---:|
| 16 MB | 55 steps (lose 45) | 31 (lose 69) | 28 (lose 72) | 15 (lose 85) | 100 |
| 24 MB | 83 (lose 17) | 47 (lose 53) | 42 (lose 58) | 23 (lose 77) | 100 |
| 32 MB | 100 | 63 (lose 37) | 56 (lose 44) | 31 (lose 69) | 100 |
| 64 MB | 100 | 100 | 100 | 63 (lose 37) | 100 |

The user loses **undo depth**, silently, oldest first - exactly what the step cap already does, only
earlier. It does not reduce the cost of a single step, so a 1 MB VST3 state still makes each of the
retained steps 1 MB. A 32 MB cap is the least-surprising stopgap: it never binds at the audit's
499-item light profile or the 100-item sizes; it bounds the 499-item heavy profile at 63 steps and the 1000-item heavy case at 31. A
three-line constant change is not enough because the byte measure is the work.

### Option B - copy-on-write per scene (recommended)

Keep the live `SceneCollection` as it is; change only what `History` stores:

```text
HistoryEntry { skeleton: SceneCollection (scenes empty), scenes: Vec<Arc<Scene>> }
```

On each settled edit, compare each scene with the previous entry (deep `==`, 6 µs for 500 items):
reuse `Arc::clone` for an unchanged scene, `Arc::new(scene.clone())` for a changed one. A scene
insert/remove/reorder clones the `Vec<Arc>` (8 B per scene), not the scenes. Undo materializes a plain
`SceneCollection` by cloning the Arcs back into `Vec<Scene>` (one 77 µs clone, only on undo/redo), then
the existing `step` logic runs unchanged.

A scene reorder shifts indices and clones every scene, but that is one step and rare; an item reorder
clones only its scene. The snapshot is still a **complete, valid document**: there is no delta chain
to reconstruct, so a failed step cannot poison later undo.

| Project | Full snapshots now | COW per step (typical) | COW at 100 steps | Saving |
|---|---:|---:|---:|---:|
| 10 light | 6.2 KB | 3.9 KB (16 B pointers + one 3.9 KB scene) | **0.40 MB** | 0.22 MB (35%) |
| 100 light | 56.4 KB | 4.1 KB | **0.42 MB** | 5.3 MB (93%) |
| 499 light | 288.1 KB | 4.7 KB | **0.48 MB** | 28.6 MB (98%) |
| 499 heavy | 503.3 KB | 7.0 KB avg / 28.7 KB worst scene | **0.71 MB** / 2.9 MB worst | 47.9-50.1 MB (94-98.6%) |
| 1000 light | 567.2 KB | 5.6 KB | **0.57 MB** | 56.7 MB (99%) |
| 1000 heavy | 1.01 MB | 7.9 KB avg / 28.7 worst | **0.80 MB** / 2.9 MB worst | 99.3-101.4 MB (97-99.2%) |

This removes **~98%** of the undo memory at every realistic size and leaves the 10-item case at a
0.4 MB floor (one scene clone). It is a medium change: `app/src/history.rs` plus a way to build the
empty skeleton with the private `next_id` (`pub fn next_id(&self)` or a `SceneCollection::skeleton()`
in `ferrous-core`). No live/engine/autosave type changes.

**Optional phase 2 (bigger):** make `SceneCollection.scenes` a `Vec<Arc<Scene>>` everywhere. Then the
autosave baseline and the engine snapshot share the same untouched scenes too, and `==`/clone become
cheap; but that touches `set_scenes`, `install_scenes`, the collection editor and every item accessor.
It is a separate, invasive change and is not needed to fix the undo peak.

### Option C - per-step delta chain

Store the inverse of each edit (`Vec<FieldPatch>`): a transform patch ~60 B, a filter/reorder patch
tens to hundreds of bytes, a VST3 state change 4 KB. The memory is the smallest (100 transform steps
≈ 6 KB plus a base). But the risk is the one the brief names:

- Every mutation path must produce a correct inverse: scene/item add/remove/reorder, id allocation,
  group membership and `parent`, filters, vertical placements, collection transition, OBS import.
  Missing one makes later inverses wrong.
- A delta chain is only valid if every step applied exactly. A panic or partial write between the
  mutation and the snapshot, a remote/automation edit that bypassed the recorder, a schema migration,
  or a refused engine write leaves a chain that cannot be reconstructed. Undo then silently restores
  the wrong state (or nothing) from that point on; a full snapshot cannot do that.
- Reconstructing an old state is O(steps), and a failure needs a checkpoint fallback and validation
  every step. That is a larger test surface than COW for 3-4× less memory than COW (6 KB vs 0.6 MB
  at 100 steps, both negligible).

Delta is the smallest number and the worst failure mode. Do not build it for this budget.

### `shrink_to_fit` (not an option)

Retained snapshots are `clone()`s, which allocate exact-length `Vec`s and `String`s; measured saving
**0 B**. Only the outer `undo`/`redo` `Vec` has slack: ~3.4 KB at 100 entries, 15 KB after `clear`.
Not worth a reallocation per step.

## 4. Recommendation

**Implement copy-on-write per scene inside `History`; keep the live `Vec<Scene>` and every other
caller unchanged.** At the audit's 499-item profile this takes the 100-step peak from **50.8 MB to
~0.7 MB** (heavy; 29.1 → 0.6 MB light): **a ~50 MB saving, 98%**. At 1000 items it takes 57.3 MB
to **~0.57 MB** (light; 102 → 0.8 MB heavy), and at 100 items 5.7 MB to **~0.42 MB**. Add a
**32 MB byte cap** only as a backstop for the pathological one-huge-VST3 case; with COW it will not
bind on the measured profiles, and if COW is deferred it is the stopgap (it would cost 37 undo steps
at 499 heavy and 69 at 1000 heavy).

## 5. Interactions that a COW entry must not break

| Interaction | Today | Rule for COW |
|---|---|---|
| Autosave compare (`saved_scenes`, `mod.rs:661`) | A separate full clone; `scenes != saved_scenes` every frame | History-only COW does not touch it. If phase 2 makes `scenes` `Arc`s, compare with `Arc::ptr_eq` per scene before deep `==`, and keep the baseline clone cheap |
| Drag override (`preview.rs:782-812, 1141-1154`) | The draft goes to the engine as a transient override; the scene is written once on release | History observes after `busy` clears, so the gesture is one step. Do not snapshot the override map; it is engine-only and not part of `SceneCollection` |
| `busy` flag (`edit_history.rs:51`) | `typing \|\| pointer.any_down()` suppresses `observe` | Keep it. An edit that changes `scenes` while no pointer is down and no text focus (remote, automation, hotkey, timer) snapshots every 150 ms; that is a fast path to the cap and unchanged by COW |
| Scene groups (`groups.rs`, `SceneItem.parent`) | Group move/scale is one item transform; group add/ungroup rewrites member `parent`s and is one step | COW is per scene; a group edit clones that scene, not the collection. No group state lives outside the items, so nothing is shared and mutable |
| `next_id` / id allocation | A snapshot restores the old cursor; `same` ignores it | The COW skeleton must carry `next_id` exactly (it is copied by today's clone). Dropping it can reuse an id that a redo entry still contains; expose it from `ferrous-core` rather than reconstructing it |
| Live scene (`current`) | Snapshots store it, `undo` deliberately keeps the live one (`history.rs:95-97`) | The skeleton may store `current` but restore must keep the live value, as today |
| `schema_version` / collection `transition` | Stored and restored with `SceneCollection`; `same` compares `transition` but not the schema marker | Keep both in the skeleton. A scene-only COW entry must still restore the collection transition and marker |
| Mutability of a shared `Scene` | Every entry is a deep clone; nothing is shared | `Scene`, `SceneItem`, `SourceConfig` and the filter types contain no `Cell`, `RefCell`, `Mutex` or atomics (tree search). Snapshots must hold `Arc<Scene>` privately and never call `Arc::get_mut`/`make_mut`; if a future field adds interior mutability or a cached handle, COW would alias it and is not safe until that field is excluded |

## 6. Measurement notes

- Harness: `%TEMP%\opencode\undo-measure` (not in the repo). It constructs the 499-item project
  (100 scenes, 5 items each), clones 101 times in a fresh process, touches every name, and reads
  `WorkingSetSize` with `GetProcessMemoryInfo`; `clear` was measured separately to show that freed
  snapshots return ~51.5 MB to the working set while the outer `Vec` capacity remains.
- Model vs RSS: the recursive heap walk is ~20-30% above the measured working set (allocator/page
  behaviour); both are reported, and the RSS column is the one to quote for peak memory.
- Code read: `app/src/history.rs`, `app/src/app/edit_history.rs`, `app/src/app/preview.rs`,
  `crates/ferrous-core/src/scene.rs`, `filters.rs`, `source_id.rs`, `docs/archive/AUDIT-PERSISTENCE.md`.
- The implementation's own tests are in `app/src/history.rs` and
  `crates/ferrous-core/src/scene.rs` (`snapshot_support_tests`).

## 7. Verification (2026-12-08)

| Check | Result |
|---|---|
| `cargo check -p ferrous-core` | PASS |
| `cargo test -p ferrous-core` | **117 passed, 0 failed** (includes the skeleton and heap-accounting tests) |
| `cargo test -p ferrous-engine --lib` | **165 passed, 0 failed** (run before a lane's working-tree `ferrous-link` change broke that crate's build) |
| `cargo test -p ferrous history::` | **7 passed, 0 failed** (history tests; the full app suite is currently blocked by lane edits below) |
| `cargo test -p ferrous` (full) | 436 passed, 2 failed in `settings_diff` (a lane-owned file now has `VideoInPlace` where its test still expects `Compositor`); not history |
| `cargo clippy -p ferrous-core --no-deps --all-targets -- -D warnings` | PASS |
| `cargo clippy -p ferrous …` | blocked by lane files (`filters_ui.rs:1020` assertions-on-constants, `settings_diff.rs:2610` field-reassign-with-default); no history warning |
| `rustfmt --check` on the three edited files | PASS |
| Current `cargo check -p ferrous` | blocked by `ferrous-link` (lane-owned, mid-edit tuple mismatch); the app compiled with this history change before that |








