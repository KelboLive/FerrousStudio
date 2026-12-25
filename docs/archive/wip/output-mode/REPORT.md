# Output mode — report

Branch `ui/modern-shell` (working tree), `docs/archive/REBUILD-PROGRESS.md` row owed with the commit.

Landscape/vertical is one choice now instead of a pile of switches. The mode is stored once
(`Settings::output`), the engine derives everything from it at the start boundary, and the renderer
only allocates the canvas the mode actually uses.

## 1. Settings (`ferrous-core`)

```rust
pub enum OutputMode { Landscape, Vertical, Both }   // serde default Landscape
pub output: OutputMode,                            // serde `"output": "landscape" | "vertical" | "both"`
```

`SCHEMA_VERSION` is now **2**. Migration rule (idempotent, atomic, written through the existing
`migration::load` → `write_atomic(..., ".json.bak")` path):

| v1 profile | v2 mode |
|---|---|
| `video.vertical` is set **and** `record.vertical_too == true` | `Both` |
| everything else (including a vertical *destination*) | `Landscape` |

A vertical destination is not the primary and does not make a profile `Both`; it stays a
destination. The legacy fields are left in the document for older builds to read.

The one-time note reports it: *"This profile was updated to version 2: this profile now records as
both (one landscape file and one vertical)."* (`OutputMode` → `both` / `vertical` / `landscape` in
the migration's `sentence()`). A profile already at v2 is not migrated or rewritten; a current
profile that states a mode keeps it exactly.

`record.vertical_too` and `StreamDestination.canvas` stay for compatibility, with doc comments
saying they are derived:

* `record.vertical_too` has **no effect**: `Both` writes the companion, `Vertical` makes the primary
  file vertical, `Landscape` writes one landscape file.
* `StreamDestination.canvas` is honoured in `Landscape`/`Both` (so a TikTok destination beside a
  landscape stream still works) and is **forced to vertical in `Vertical` mode**, where there is no
  landscape primary.

Helpers: `OutputMode::{ALL, label, sessions, primary_is_vertical, writes_vertical_companion,
primary_canvas, destination_canvas}`, `Settings::output_sessions()`.

## 2. Engine mapping (`ferrous-engine`)

One rule, `primary_plan(&Settings, record_size)`, used by both start paths:

| mode | primary canvas | encoder input | reads | companion |
|---|---|---|---|---|
| `Landscape` | main `base_width × base_height` | `output_*`, or `record.output_size` | main canvas | none |
| `Vertical` | `video.vertical` | vertical canvas, or `record.output_size` | vertical renderer | none |
| `Both` | main canvas | `output_*`, or `record.output_size` | main canvas | `video.vertical` |

* `Vertical` without `video.vertical` fails the start with the destination path's exact message,
  `turn on the vertical canvas in Settings > Video`; the check happens before any destination starts.
* The primary is passed to `start_output_on(..., vertical, ...)`, so a vertical primary's in-process
  encoder attaches to the vertical renderer. `Outputs::record_primary_vertical` /
  `stream_primary_vertical` record what the running session reads; the render loop feeds `vcanvas`,
  the retry/record-recovery restarts keep the flag, and stop clears it.
* `program_outputs`, `v_outputs`, the frame feeding and `MAIN_REASONS` all use the *actual* flags, not
  the live setting, so changing the setting while recording/streaming cannot move a running output's
  canvas.
* `MAIN_REASONS` now takes a `MainDemand`: `recording_on_main`/`streaming_on_main` are the output's
  canvas, so a vertical-only session adds **no** main reason (test:
  `a_vertical_only_session_needs_no_main_canvas`). A Scene Link now counts as a Link reason (it
  composes on the main compositor).
* Sessions for the UI: `Engine::expected_sessions()`, `Control::expected_sessions()`,
  `Settings::output_sessions()` → `1 / 1 / 2`.

Landscape is unchanged: same `start_output_on` path (vertical = false), same video settings as
`video.clone()`/`record.output_size`, same one file.

## 3. Render (`ferrous-render`)

`Renderer::set_canvas_usage(main, vertical) -> bool` is called once a frame: the main compositor with
`(main_in_use, false)`, the vertical renderer with `(false, vertical_in_use)`. A renderer whose flag
is off **releases its canvas** (`GpuCompositor::release_canvas`): the canvas texture, both read-back
slots, the NV12 targets/buffers, the preview pass, the prefix and transition scratch are dropped. A
later `set_canvas_usage(true, …)` reallocates at the same size (a same-size `reconfigure` is legal
with rings/encoders attached, because nothing sized changes).

VRAM saved per unused canvas (BGRA8, one texture):

| canvas | bytes | decimal |
|---|---|---|
| 1920×1080 | 8,294,400 | ≈ 8.3 MB |
| 1080×1920 | 8,294,400 | ≈ 8.3 MB |
| 2560×1440 | 14,745,600 | ≈ 14.7 MB (~15 MB) |

The read-back slots (two BGRA buffers at the same size, ≈ 16.6 MB at 1080p and ≈ 29.5 MB at 1440p)
and the canvas-sized scratch are freed with it, so the actual reclaim is larger; the pipeline
budget's `vram_canvas_bytes` gauge reports the canvas texture (0 while released), and
`canvas_texture_size` is the one helper the numbers come from.

The release follows **steady-state** demand, not the per-frame compose gate: an on-screen preview
pane, the program ring, a source projector and the multiview thumbnails keep the canvas between
their capped frames; a vertical-only session with none of those releases it on the first frame.

Composing while released returns an empty picture (never a panic or a stale read); `compose_transition`
returns `None`; the engine never asks either path while released.

## 4. Tests / evidence

```
cargo test -p ferrous-core                                       112 passed
cargo test -p ferrous-engine --lib                               137 passed
cargo test -p ferrous-render --lib                               161 passed (11 ignored, GPU tests skipped if no adapter)
cargo test -p ferrous-engine --test vertical_record_e2e          4 passed (real FFmpeg, CPU renderer)
cargo clippy -p ferrous-core -p ferrous-engine -p ferrous-render --all-targets -- -D warnings   clean
cargo fmt --all -- --check                                       clean
```

New tests: mode → canvas for stream and record; `Both` = 2 sessions + companion; `Vertical` = one
file, no companion; the legacy `record.vertical_too` adds no companion; vertical-only adds no main
reason; v1 → `Both` and v1 → `Landscape`; the destination canvas rule; the mode serde default/names;
a current profile is not rewritten; release/reallocate frees the exact canvas bytes and the gauge
follows. `tests/vertical_record_e2e.rs` gained a real-FFmpeg `Vertical` run (one portrait file, no
`-vertical` twin) and its `Both`/off cases now set `output`.

## 5. UI hooks (the half that lands after `app.rs` frees)

Settings document:

* `output` (top-level, string `landscape`/`vertical`/`both`) — one three-way control in Settings,
  next to the recording/stream canvas choices.
* `OutputMode::ALL` + `label()` for the control's strings.
* Before starting, show `Engine::expected_sessions()` (1/1/2). `Engine::apply_settings` accepts a
  mode change with live outputs (it is not a `VideoSettings` change) and does not move them.
* Selecting `Vertical` with `video.vertical == None` should either set it (1080×1920, as the Preview
  dock's switch already does) or surface the engine's refusal verbatim.

egui shell (`app/`, soft maintenance — this task does not touch it):

* `app/src/app.rs`: the Controls/status card is where the mode control belongs; the Sources dock's
  per-item vertical visibility/transform rows (`Sources` dock, `vertical_on` / `VerticalPlacement`
  around the item rows) are the per-source half and already exist.
* `app/src/docks.rs`: the Preview dock's Horizontal/Vertical switch is a *preview* switch today; the
  mode control is separate and belongs in Controls, not there.

Qt shell:

* The Settings dock's Video/Output section and the Controls card; `Settings::output_sessions()` for
  the start-button tally. `ferrous-config-ffi`'s schema should list `output` (three-way enum) and
  warn for `output == vertical && video.vertical.is_none()` the way it warns for
  `record.vertical_too` today.

## 6. Follow-ups outside this task's files

* **`ferrous-config-ffi` (blocks its tests until done).** The schema's field list does not know
  `output`, so `cargo test -p ferrous-config-ffi` now fails 16+ cases with
  `{"code":"unknown_field","path":"output"}` (`defaults_validate_with_no_errors` and every test that
  starts from `Settings::default()`). Add one `Field` for `output` (three-way enum:
  `landscape`/`vertical`/`both`, default `landscape`) to `src/schema.rs`'s Settings section, and a
  validate warning for `output == "vertical" && video.vertical == null` mirroring
  `record.vertical_too`. This belongs with the settings-editing/UI half.
* `crates/ferrous-migrate-ffi/src/tests.rs` asserts a `schema_version: 1` profile stays 1
  (`the_settings_schema_version_survives_the_round_trip`, `a_v0_profile_is_migrated_the_same_way_the_core_does`).
  It must use `SCHEMA_VERSION` / expect 2 now; the crate's own lane owns that file.
* `docs/archive/REBUILD-PROGRESS.md`: row added with this report and the measured numbers.
