# APP-SPLIT-PLAN — `app/src/app.rs` into behaviour-identical modules

Status: plan of record for the split. Three commits, each pure code motion, each gated on
`cargo check -p ferrous` + `cargo test -p ferrous` (369 tests at the baseline). No release build, no
app launch (owner away, no desktop).

`app.rs` today: **11,476 lines / 483 KB**, four lanes queue on it, and every edit relinks the 70 MB
binary. Build discipline: `docs/BUILD-DISCIPLINE.md`.

> **Status (2026-12-09): landed.** `app/src/app.rs` is gone; `app/src/app/mod.rs` is 2,608 lines and
> all eight children exist — `preview.rs` (`FerrousApp::canvas_pane`, `:848`), `controls.rs`
> (`stop_summary`, `:28`), `status.rs` (`status_bar`, `:456`), `dialogs.rs`, `scenes.rs`
> (`scenes_dock`, `:68`), `sources.rs`, `multiview.rs` (`sync_multiview`, `:12`) and `commands.rs`
> (`palette_items`, `:12`). A second pass (`APP-SPLIT-PLAN-2.md`) then took `dock.rs`, `menus.rs`,
> the mixer, properties and soundboard out too (26 children in all). The line ranges and "today"
> figures below are the pre-split plan, kept as the record.

## Shape of the change

- Move `app/src/app.rs` to `app/src/app/mod.rs` (a Rust 2018 module directory). `main.rs` keeps
  `mod app;`; the compiler finds `app/mod.rs` and its children.
- New children: `preview.rs`, `controls.rs`, `status.rs`, `dialogs.rs`, `scenes.rs`, `sources.rs`,
  `multiview.rs`, `commands.rs`.
- `mod.rs` keeps `FerrousApp`, `new`, `tick`, the `eframe::App::ui` pass, `top_bar` and the menus,
  `dock_area`/`dock_contents`/`DockViewer`, the mixer/soundboard/properties docks, history, library,
  remote, TikTok, Eric's status/probe helpers, and the remaining shared widgets.
- Every moved item is moved **whole**, with its doc comments, attributes and tests. Bodies are not
  edited. The only mechanical edits are (a) `mod` declarations and `use` paths, (b) `pub(super)` on
  items a different module calls, (c) `use super::*` headers.

## Module map (anchors are function/item names; line ranges are hints from the pre-split file)

### `app/preview.rs` — commit 1 (~1,530 lines)

Preview pane, preview textures, canvas layout and canvas interaction.

| item | lines (hint) | notes |
|---|---:|---|
| `Drag`, `DragKind`, `impl Drag` | 396–432 | field type of `FerrousApp::drag` |
| `PressStart`, `press_start`, `write_commit`, `canvas_kind` | 437–469 | canvas gesture helpers |
| `needs_preview_repaint` | 493–500 | also used by `new`'s frame-notify closure |
| `scene_can_animate` | 507–523 | used by `preview_is_live` |
| `layout_for_mode_change` | 544–551 | used by `adopt_settings` |
| `MIN_CANVAS_PANE_W`, `both_side_by_side`, `preview_pane_width`, `split_preview_pane` | 555–597 | layout helpers |
| `set_canvas_layout`, `replace_dock_in_place` | 608–675 | used by `dock_area`/`adopt_settings` |
| `share_window_device`, `gpu_preview_override`, `register_window_preview` | 10798–10878 | texture/device registration; called from `new`/`tick` |
| `BadgeCorner`, `canvas_badge`, `paint_canvas_image` | 9698–9743 | preview painting |
| `FerrousApp::preview_is_live` | 1501–1506 | called by `tick` |
| `FerrousApp::program_texture` | 4491–4495 | called by `tick`, dialogs, multiview |
| `FerrousApp::canvas_dock` | 7089–7120 | dock dispatcher entry |
| `FerrousApp::central` | 7122–7201 | program/preview/transition layout |
| `FerrousApp::program_view` | 7203–7244 | |
| `FerrousApp::note_preview_drawn`, `preview_disabled_overlay` | 7248–7280 | |
| `FerrousApp::window_hidden`, `sync_preview_config` | 7288–7345 | called from `ui`/`tick` |
| `FerrousApp::editing_vertical`, `vertical_size`, `layout_of`, `set_layout` | 7349–7404 | used by Sources/canvas |
| `FerrousApp::preview`, `canvas_pane` | 7406–7863 | the drag/resize/rotate interaction |
| tests | 10948–11042, 11171–11211, 11294–11298, 11329–11403 | 8 tests |

Moved tests: `a_mode_change_opens_its_canvas_docks_and_a_load_does_not`,
`applying_a_mode_replaces_the_preview_dock_in_place_and_keeps_the_rest`,
`both_is_side_by_side_only_with_room_for_two_canvases`,
`a_preview_repaint_needs_a_new_serial_or_a_ui_change`, `a_still_scene_is_not_live_but_a_capture_is`,
`a_static_preview_serial_never_asks_for_a_repaint`, `a_press_on_a_handle_never_starts_a_move`,
`a_sub_pixel_release_writes_nothing`.

### `app/controls.rs` — commit 2 (~800 lines)

Start/stop buttons, output lifecycle line, start machinery, pre-flight gate.

| item | lines (hint) | notes |
|---|---:|---|
| `StartKind` | 530–536 | field type of `FerrousApp::starting`; used by `dock_contents`/`perform` |
| `start_in_background`, `is_starting`, `poll_starts` | 4564–4601 | called by `perform`/`tick`/dialogs |
| `live_output_running`, `set_output_mode` | 5010–5046 | `live_output_running` used by status/adopt |
| `canvas_header_switch` | 5052–5105 | called by `DockViewer` |
| `controls_dock`, `more_disclosure`, `simple_controls` | 5107–5342 | dock entry points |
| `settings_and_recordings`, `output_lifecycle_line`, `replay_and_vcam` | 5346–5526 | |
| `set_simple_mode` | 8152–8165 | called by `top_bar`/commands |
| `request_start`, `run_preflight`, `apply_fix` | 8169–8279 | `request_start` by docks; other two by dialogs |
| `stop_summary`, `fmt_bytes` | 9643–9694 | output lifecycle text |
| tests | 11405–11475 | 5 tests + the local `report` fixture |

Moved tests: `a_clean_stop_says_size_and_drift`, `a_video_only_stop_does_not_invent_a_drift`,
`a_disk_error_says_it_is_not_retried`, `a_cancelled_start_says_nothing_was_written`,
`sizes_use_mb_below_a_gigabyte_and_gb_above`. `report` moves as a test helper.

### `app/status.rs` — commit 2 (~540 lines)

Status bar and its measured cell/run helpers.

| item | lines (hint) |
|---|---:|
| `FerrousApp::status_bar` | 2215–2460 |
| `status_pill` | 9959–9981 |
| `STATUS_SESSION_MIN`, `STATUS_FULL_MIN` | 9985–9986 |
| `StatusDetail`, `status_detail`, `loudness_lu` | 9990–10014 |
| `StatusCell`, `impl StatusCell` | 10018–10057 |
| `status_gap_before`, `status_token`, `status_dot`, `status_token_width` | 10063–10108 |
| `StatusLine`, `impl StatusLine<'_>` | 10112–10160 |
| tests | 11063–11103, 11149–11166 | 2 tests |

Moved tests: `status_groups_keep_one_rhythm`, `the_status_bar_collapses_in_two_steps`.

### `app/dialogs.rs` — commit 2 (~1,000 lines)

All auxiliary windows/overlays. Each keeps its `#[allow(deprecated)]` where present.

| item | lines (hint) |
|---|---:|
| `report_window` | 1329–1366 |
| `add_source_window` | 3319–3389 |
| `projector_window` | 3393–3446 |
| `resize_confirm_window` | 3449–3476 |
| `source_projector_window` | 3583–3650 |
| `session_prompt_window`, `obs_wizard_window`, `import_report_window` | 4148–4326 |
| `mixer_rename_window` | 5999–6056 |
| `custom_docks_window` | 7002–7087 |
| `audio_props_window` | 7866–8076 |
| `toasts_overlay` | 8078–8146 |
| `eric_overlay` | 8374–8423 |
| `preflight_window` | 8438–8526 |

### `app/scenes.rs` — commit 3 (~350 lines)

| item | lines (hint) |
|---|---:|
| `Place` | 338–347 |
| `Template`, `impl Template` | 349–390 |
| `Rename` | 525–528 |
| `FerrousApp::scenes_dock` | 2464–2652 |
| `FerrousApp::history_note_scene_added` | 2655–2662 |
| `FerrousApp::add_scene_from_template` | 8653–8708 |
| `FerrousApp::place_pending` | 8710–8749 |

`Rename` and `Place` are field types; `Template` is used by `run_command`.

### `app/sources.rs` — commit 3 (~1,400 lines)

| item | lines (hint) |
|---|---:|
| `FerrousApp::canvas_edit_switch` | 2664–2729 |
| `FerrousApp::sources_dock` | 2731–3132 |
| `FerrousApp::make_source` | 3134–3316 |
| `FerrousApp::menu_state` | 3478–3503 |
| `FerrousApp::source_action` | 4719–4920 |
| `FerrousApp::scene_shows_nothing` | 4922–4935 |
| `FerrousApp::source_windows` | 4938–4993 |
| `FerrousApp::move_selected` | 4995–5004 |
| `FerrousApp::add_source_kind`, `add_configured_source`, `paste_image_as_source` | 8528–8568 |
| `FerrousApp::empty_sources` | 8570–8651 |
| `SourceAction` | 10269–10308 |
| `MenuState`, `ROW_COLORS`, `source_menu` | 10310–10587 |

### `app/multiview.rs` — commit 3 (~200 lines)

`FerrousApp::sync_multiview` (3652–3674), `FerrousApp::multiview_window` (3676–3851).

### `app/commands.rs` — commit 3 (~230 lines)

`FerrousApp::palette_items` (8751–8921), `FerrousApp::run_command` (8923–8978).

## What does not move (stays in `app/mod.rs`)

- `FerrousApp` itself, all 113 field declarations, `new`, `tick`, `ui` (`eframe::App`), `Drop`,
  `top_bar`, `library_menu`, `dock_area`, `dock_contents`, `DockViewer`, `custom_dock`.
- The mixer (`mixer_dock`, `mixer_rename_window`'s caller, `channel_monitors`,
  `set_channel_monitor`, group headers), soundboard (`soundboard_dock`, `pad_editor_inline`),
  properties (`properties_dock`, `properties_contents`, `PropsPart`), `audio_props_window`'s
  `item_mut` caller is in dialogs but `properties_*` stays.
- History (`undo_edit`, `redo_edit`, `after_history`, `history_tick`), library switching, remote,
  TikTok tick, `tick_source_view`, `source_windows`'s callee `properties_contents`.
- Eric's state helpers that are called from more than one module: `eric_status`,
  `start_eric_probes`, `apply_eric_fix`. They are private to `app` and callable from child modules.
- Shared widgets/helpers: `secondary_action`, `Lead`, `disclosure_row`, `mode_switch`,
  `group_header_*`, `fit_rotated`, `transition_editor`/`transition_options`/`wipe_thumb`,
  `open_folder`, `mixer_strip_row`, `FramePace`/pointer logic.
- The remaining `mod tests` at the end keeps the tests whose subject stayed:
  `mixer_strips_share_the_dock_and_centre_the_group`, `a_source_row_keeps_a_fixed_toggle_column`,
  the three pointer-throttle tests, and `a_pressed_hotkey_is_an_action_without_a_ui_pass`.

No item is blocked from moving. There is no "private field accessed from two modules" case that
forces a function to stay.

## Privacy manifest

### `FerrousApp` fields

**None of the 113 fields needs `pub(crate)` or `pub(super)`.** Rust privacy is "visible in the
defining module *and its descendants*". `FerrousApp` is defined in `app` (`mod.rs`); every new module
is `app::preview`, `app::sources`, … so `self.<private field>` resolves exactly as it does today.
This was verified with a minimal `rustc` case (child `impl` mutating a parent-private field) before
writing this plan.

The fields each moving module touches (from the call-graph scan):

| module | fields touched | required visibility |
|---|---|---|
| preview | active, drag, edit_vertical, engine, library, multiview_open, preview_px, preview_sent, preview_tex, projector_open, scenes, selected, settings, source_projector, studio_mode, studio_scene, studio_tex, vertical_tex, window_preview, window_vertical | private (unchanged) |
| controls | active, controls_compact, engine, eric_advice, eric_gate, eric_on_demand, eric_sleepy, layout, monitors, preflight, probe, scenes, selected, settings, settings_win, starting, studio_mode, studio_scene | private (unchanged) |
| status | engine, output_mode_deferred, settings | private (unchanged) |
| dialogs | active, add_source, audio_props, confirm_resize, dock_editor, engine, eric_advice, eric_gate, eric_on_demand, eric_sleepy, import_report, layout, library, mixer_rename, monitors, obs_wizard, pending_fit, preflight, probe, projector_open, report, scenes, selected, session_prompt, settings, source_projector, source_tex, tiktok, toasts | private (unchanged) |
| scenes | engine, pending_fit, pending_place, rename, scenes, selected, studio_mode, studio_scene | private (unchanged) |
| sources | audio_apps, clip_filters, clip_item, confirm_resize, edit_vertical, engine, filters_win, history, pending_fit, pending_shot, props_win, rename, scenes, selected, settings, source_projector, video_devices, windows | private (unchanged) |
| multiview | engine, multiview_dock, multiview_open, multiview_tex, multiview_visible, render_state, scenes, selected, settings, studio_mode, studio_scene, window_multiview | private (unchanged) |
| commands | engine, report, scenes, selected, settings, settings_win, studio_mode, studio_scene, tour_step, troubleshooting | private (unchanged) |

Already `pub(crate)` and unchanged: `engine`, `settings`, `scenes`, `remote`, `studio_mode`,
`studio_scene`.

### Types and free functions that change visibility

A type named in the `FerrousApp` field list must be nameable from `mod.rs` (parent), and a free
helper/method called from a parent or sibling is not visible without a visibility bump. Everything
below is **`pub(super)` only** (not `pub(crate)`): visible in `app` and all its children.

| item | home | called/named from | why |
|---|---|---|---|
| `Drag` | preview | `mod.rs` field `drag: Option<Drag>` | type must be nameable by parent |
| `needs_preview_repaint` | preview | `new` closure | parent call |
| `layout_for_mode_change`, `set_canvas_layout` | preview | `adopt_settings`, `dock_area` | parent calls |
| `share_window_device`, `gpu_preview_override` | preview | `new` | parent calls |
| `register_window_preview` | preview | `tick` | parent call |
| `window_hidden` | preview | `ui`, `multiview` | parent + sibling |
| `preview_is_live`, `sync_preview_config`, `program_texture`, `note_preview_drawn` | preview | `tick`, dialogs, multiview | parent + siblings |
| `canvas_dock` | preview | `dock_contents` | parent call |
| `vertical_size`, `editing_vertical` | preview | `tick`, `adopt_settings`, sources | parent + sibling |
| `set_layout` | preview | `source_action` | sibling call |
| `StartKind` | controls | `mod.rs` field `starting`, `dock_contents`, `perform` | type + parent calls |
| `start_in_background` | controls | `perform`, session prompt | parent + sibling |
| `is_starting` | controls | `perform` | parent call |
| `poll_starts` | controls | `tick` | parent call |
| `live_output_running` | controls | `status_bar`, `adopt_settings` | sibling + parent |
| `canvas_header_switch` | controls | `DockViewer::ui` | parent call |
| `controls_dock` | controls | `dock_contents` | parent call |
| `set_simple_mode` | controls | `top_bar`, `run_command` | parent + sibling |
| `request_start` | controls | `dock_contents`, commands | parent + sibling |
| `run_preflight`, `apply_fix` | controls | `preflight_window`, `toasts_overlay` | sibling calls |
| `status_bar` | status | `ui` | parent call |
| `status_pill` | status | `top_bar`, `controls_dock` | parent + sibling |
| every `*_window`/overlay in dialogs | dialogs | `ui`, helpers, `mixer_dock` | parent calls |
| `Template` | scenes | `run_command` | sibling + `mod.rs` import |
| `Place` | scenes | `mod.rs` field `pending_place` | type must be nameable |
| `Rename` | scenes | `mod.rs` field `rename`, sources | type + sibling |
| `scenes_dock`, `add_scene_from_template`, `place_pending` | scenes | `dock_contents`, `run_command`, `tick` | parent + sibling |
| `SourceAction`, `MenuState` | sources | preview, controls, commands | sibling calls |
| `source_menu`, `menu_state`, `scene_shows_nothing` | sources | `canvas_pane` | sibling calls |
| `sources_dock`, `source_action`, `source_windows`, `make_source`, `add_source_kind`, `paste_image_as_source` | sources | `dock_contents`, preview, controls, scenes, commands, dialogs, helpers | parent + siblings |
| `sync_multiview`, `multiview_window` | multiview | `ui` | parent calls |
| `palette_items`, `run_command` | commands | `helpers` | parent calls |

Private items used only inside their own module stay private: `DragKind`, `PressStart`,
`press_start`, `write_commit`, `canvas_kind`, `canvas_badge`, `paint_canvas_image`, `BadgeCorner`,
`scene_can_animate`, `both_side_by_side`, `preview_pane_width`, `split_preview_pane`,
`replace_dock_in_place`, `MIN_CANVAS_PANE_W`, `stop_summary`, `fmt_bytes`, `StatusCell`,
`StatusLine`, `StatusDetail`, `status_detail`, `status_*` helpers, `ROW_COLORS`, `PropsPart` (stays).

Private parent methods called from children (`toast`, `toast_undo`, `edit_scene`, `edit_scene_mut`,
`item_mut`, `canvas_size`, `open_add_source`, `undo_edit`, `redo_edit`, `property_contents`,
`eric_status`, `start_eric_probes`, `apply_eric_fix`) need **no** change: parent-private is visible
to children.

## Borrow-check risks and strategy

| risk | reason | strategy |
|---|---|---|
| `canvas_pane` holds `self.drag.take()` while closures mutate other `self` fields | the `take()` ends the field borrow before `write_commit`'s closure runs; existing NLL shape | move body verbatim; `set_layout` is a normal method so the closure still holds one `&mut self` borrow, exactly as today |
| `scenes_dock` splits `&mut self.rename`, `&mut self.selected`, `&mut self.scenes.scenes[..]` | field-disjoint borrows inside one closure | no helper extraction, no re-borrowing: body verbatim |
| `sources_dock` takes `let rename = &mut self.rename; let selected_slot = &mut self.selected;` before `&mut self.scenes.scenes[cur]` | disjoint-field borrows; works only while all live in one function | keep the whole loop in `sources_dock`; do not split the row body into helpers |
| `central` takes `&mut self.scenes.transition` inside a `ui.scope_builder` closure that also writes `self.scenes.current` | borrow of one field then another field's write | unchanged; both are fields of `scenes`, and the `t` borrow ends before the `current` write |
| `add_scene_from_template` defines `let add = |app: &mut Self, …|` and calls `add(self, …)` | closure passed `self` explicitly, not captured | body verbatim; `Place`/`Template` move with it |
| window closures in dialogs capture `&mut self` across `ctx.show_viewport_immediate` | single captured borrow | unchanged |
| `ui()` (`eframe::App`) calls moved inherent methods | method visibility, not borrows | mark the called methods `pub(super)`; no signature changes |
| two modules' `impl FerrousApp` blocks | inherent impls may live in any module | no duplicate method names; each moved method is unique |

Stop rule: if any function needs its body restructured to satisfy the borrow checker after the move,
stop and report; the step is mechanical and a borrow fight means the split is wrong, not the code.

## Commit sequence

1. **preview**: `app/mod.rs` rename + `mod preview;` + commit-1 moves/tests.
2. **controls + status + dialogs**.
3. **scenes + sources + multiview + commands**.

After each: `cargo check -p ferrous`, `cargo test -p ferrous` (must stay 369 passed), record the
remaining `mod.rs` line count and size.
