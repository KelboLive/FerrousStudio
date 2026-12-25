# APP-SPLIT-PLAN-2 — the two remaining oversized files

Status: plan of record. **No code is moved by this document.** It is read-only analysis of the
working tree on 2026-12-08. Four commits, each pure motion, each gated on
`cargo test -p ferrous` (399 tests today) and `cargo check -p ferrous`. No release build, no app
launch.

> **Status (2026-12-09): landed.** `app/src/settings_ui.rs` no longer exists — it is
> `app/src/settings_ui/` (`rail.rs`, `home.rs`, `a11y.rs`, `capability.rs`, `encoder.rs`,
> `controls.rs`, `output.rs`, `pending.rs`, `search.rs`, `tabs.rs`, `widgets.rs`) — and
> `app/src/app/mod.rs` went from 6,375 lines to 2,608, with `dock.rs`, `menus.rs`, `mixer.rs`,
> `mixer_dock.rs`, `properties.rs`, `soundboard.rs`, `shell_widgets.rs` and the rest of the children.
> The "measured now" figures and line ranges below are the 2026-12-08 plan, kept as the record.

Measured now (the brief's numbers are from an earlier state; HEAD is 5,995 / 8,002 lines):

| file | working tree now | HEAD | briefed |
|---|---:|---:|---:|
| `app/src/app/mod.rs` | **6,375 lines / 282,289 B** | 5,995 | 5,508 / 245 KB |
| `app/src/settings_ui.rs` | **8,006 lines / 329,109 B** | 8,002 | 7,539 |

`docs/archive/APP-SPLIT-PLAN.md` is the template: whole-item motion, `use super::*` headers, no bodies edited,
no field made `pub(crate)`, one commit per risk class. That split moved 11,476 lines into eight
children with no borrow fight because it never extracted a helper, never reordered a borrow, and kept
every field-disjoint pattern in one function. This plan does the same.

## 0. Uncommitted work this split must respect

`git status` shows the working tree (not HEAD). The split must **not** bundle these into a "pure move"
commit:

| where | whose | what | what the plan does |
|---|---|---|---|
| `app/src/app/mod.rs` | audio-notices lane | fields `last_device_notice`, `audio_device_errors`; `tick` drain (now ~1190-1210); mixer strip "device error" label (~2959-2980); `audio_slot`/`strip_audio_slot`/`device_notice_toasts` (~5598-5645); three tests (~5691-5774) | **move verbatim with the audio-devices module** if it has not landed; otherwise move after it lands. Never rewrite it. |
| `app/src/app/mod.rs` | drag-override lane | field `drag_override` + init; the logic itself is in `app/preview.rs` (already a child) | the field is a spine field; no move. The split waits only for the file to be committed as a whole. |
| `app/src/app/mod.rs` | canvas-switch lane | `canvas_switch_owner`, `canvas_output_echo_ui`, `canvas_output_control(..., echo)`, `CANVAS_ECHO_TIP(S)`, two switch tests | move verbatim with `app/canvas_switch.rs`. |
| `app/src/settings_ui.rs` | a11y/token lane (landed in this tree) | `LINE_H`/`LABEL_W` alias `theme::…`; one test assertion | safe to move; no other uncommitted work in the file. |
| `app/src/app/preview.rs`, `sources.rs`, `controls.rs`, `status.rs`, `dialogs.rs` | other lanes | already split children | untouched. |

**Start rule:** commits 1–2 (Settings) may start now. Commits 3–4 (`app/mod.rs`) start only after the
audio-notices and canvas-switch work is committed, **or** carry their hunks verbatim in the same
commit (listed above). A split that rewrites a lane's brand-new code is not a pure move.

---

## 1. `app/src/app/mod.rs` — spine + 18 children

Already a module directory with eight children (`commands`, `controls`, `dialogs`, `multiview`,
`preview`, `scenes`, `sources`, `status`). The remaining file is `FerrousApp`, its lifecycle, the dock
hub and eight un-split areas.

### Spine (`app/mod.rs`, ~1,540 lines of code + ~120 lines of tests)

Must stay: the struct and the one frame contract.

| stays | lines now | why |
|---|---:|---|
| imports, `mod` decls, frame/pointer constants | 1–175 | the root of the tree; every child reads them |
| `FerrousApp` + 116 fields | 373–578 | defines privacy; every child reads these fields |
| `prefer_gpu_encoder` | 605–618 | called by `new` only |
| `FerrousApp::new` | 619–830 | builds all fields; a child could construct it, but it is the definition of the spine |
| `tick`, `poll_hotkeys`, `fix_tiny_window`, `log_ui_rate`, `goxlr_probe_every`, `want_tick`, `schedule_idle_tick` | 1146–1604 | **the call order** — engine events, audio-notice drain (uncommitted), autosave, hotkeys; moving it would only hide the order |
| `save_diagnostics` | 1001–1035 | menu action; too small to own a module |
| shared accessors: `canvas_size`, `edit_index`, `clonable_items`, `edit_scene(_mut)`, `item_mut`, `save_scenes_if_changed`, `persist_mixer_state` | 1036–1145 | called from 6+ children; keeping them here means no visibility bumps |
| `perform` | 2493–2609 | the hotkey→action dispatch order; calls every moved dock |
| `with_mixer_state`, `adopt_settings` | 3837–3888 | the one place a Settings apply mutates the shell; reads half the fields |
| `eframe::App` impl (`ui`, `on_exit`, `save`, `auto_save_interval`), `Drop` | 4312–4603 | the UI pass order and teardown |
| `toast`, `toast_undo`, `toast_open` | 944–1000 | called from every child; same reason as the accessors |
| tests that stay: `a_pressed_hotkey_is_an_action_without_a_ui_pass` | 5917–5945 | tests `perform`, which stays |

`dock_area`/`dock_contents`/`DockViewer` do **not** stay: they are the hub, but moving them to
`dock.rs` takes ~570 lines out of the spine without touching the call order (`ui` calls
`self.dock_area`; `dock_area` calls `dock_contents`; `DockViewer::ui` calls `dock_contents` and the
canvas header switch — all `pub(super)` method calls after the move).

### The 18 children

| file | items | lines now | ~result |
|---|---|---|---:|
| `app/frame.rs` | `FramePace`, `impl FramePace`, `PointerNeed`, `pointer_need`, `MIN_WAKE`, `UNCAPPED_FPS`, `POINTER_*`; tests `a_pointer_move_only_asks_for_a_frame_when_nothing_else_draws`, `a_hover_change_never_escalates_the_pointer_rate`, `the_pointer_throttle_bounds` | 96–337, 5838–5916 | 320 |
| `app/toasts.rs` | `Toast`, `ToastAction`; `toast`, `toast_undo`, `toast_open` | 338–356, 944–1000 | 76 |
| `app/menus.rs` | `top_bar` (menus, update banner, dock presets, settings entry) | 1605–1894 | 290 |
| `app/edit_history.rs` | `undo_edit`, `redo_edit`, `after_history`, `history_tick` | 1971–2019 | 49 |
| `app/library.rs` | `library_menu`, `switch_library`, `switch_library_unsaved` | 2123–2264 | 142 |
| `app/remote_tick.rs` | `tick_remote` (remote change events; `handle_remote` already lives in `app/src/remote.rs`) | 2027–2121 | 95 |
| `app/hooks.rs` | `helpers` (zoom, Ctrl+K/Comma/V, palette, pre-flight, troubleshooting, tour, idle nudge) | 4150–4251 | 102 |
| `app/tiktok_tick.rs` | `ensure_tiktok`, `tiktok_tick`, `save_settings` | 927–943, 4254–4311 | 75 |
| `app/eric_shell.rs` | `eric_status`, `start_eric_probes`, `apply_eric_fix` | 4044–4148 | 105 |
| `app/canvas_switch.rs` | `canvas_switch_owner`, `canvas_output_switch_ui`, `canvas_output_echo_ui`, `canvas_output_control`, `apply_output_pick`, `canvas_edit_switch_ui`, `CANVAS_ECHO_TIP(S)`; `switch_surface_tests` | 5403–5597, 5946–6375 | 625 (195 + 430 tests) |
| `app/shell_widgets.rs` | `transition_editor`, `transition_options`, `wipe_thumb`, `open_folder`, `Lead`, `secondary_action`, `disclosure_row`, `mode_switch`, `fit_rotated`, `toggle_source_visibility` | 4615–4934, 5336–5352, 5646–5679 | 500 |
| `app/audio_devices.rs` | `audio_slot`, `strip_audio_slot`, `device_notice_toasts` **+ the audio-notices lane's three tests** | 5598–5645, 5691–5774 | 130 |
| `app/mixer.rs` | `MIXER_STRIP_MIN_H/MAX_W`, `mixer_strip_row`, `channel_monitors`, `set_channel_monitor`, `ICON_BUTTON`, `group_peak`, `group_header_horizontal/vertical`, `mute_button`, `icon_button`, `monitor_button`, test `mixer_strips_share_the_dock_and_centre_the_group` | 40–95, 2428–2492, 5155–5335, 5795–5833 | 420 |
| `app/mixer_dock.rs` | `mixer_dock` (vertical + horizontal cards, strip menu, post-pass writes) | 2610–3097 | 490 |
| `app/soundboard.rs` | `new_pad_id`, `hex_to_color`, `color_to_hex`, `soundboard_dock`, `pad_editor_inline` | 579–604, 3102–3439 | 370 |
| `app/properties.rs` | `properties_dock`, `properties_contents`, `PropsPart`, `capture_limit_ui`, `capture_limit_ui_dxgi` | 3440–3830, 5148–5154, 5353–5402 | 455 |
| `app/dock.rs` | `apply_dock_scrub`, `dock_contents`, `dock_area`, `DockViewer`, `impl TabViewer`, `CORNER_TITLE_H` | 831–926, 2265–2427, 3889–3973, 5024–5147 | 570 |
| `app/webdocks.rs` | `custom_dock` | 3974–4043 | 70 |

Result: `app/mod.rs` ≈ **1,660** lines (≈1,540 code; the rest are the spine test), the largest
non-test child `dock.rs` ≈ 570, then `mixer_dock.rs` 490 and `mixer.rs` 420; `canvas_switch.rs` is
195 code + 430 test lines.

---

## 2. `app/src/settings_ui.rs` — `settings_ui/` spine + 20 modules

Convert `settings_ui.rs` to `settings_ui/mod.rs` (the same Rust 2018 directory move the first plan
used for `app.rs`). The public path stays `crate::settings_ui`, so `app/mod.rs` and every caller are
unchanged. `SettingsWindow`'s private fields stay private: children are descendants of the defining
module.

### Spine (`settings_ui/mod.rs`, ~620 lines of code + integration tests)

| stays | lines now | why |
|---|---:|---|
| imports; `ProbeState`, `SharedProbe`; `HIGHLIGHT_FOR`, `LINE_H`, `LABEL_W`, `CONTROL_X`, `RAIL_W`, `RAIL_INSET`, `RAIL_ICON_W`, `ICON_LABEL_GAP`, `RAIL_LABEL_X`, `HOTKEY_KEY_W`, `HOTKEY_REBIND_W`, `SHORTCUT_W`, `SEARCH_W`, `DIFF_VISIBLE_ROWS` | 1–71 | every page reads the grid |
| `SettingsWindow` + 24 fields, `SettingsAction`, `new`, `open_with`, `rebase_baseline`, `pending_field_path`, `highlight_active`, `is_tab_highlighted`, `open_at`, `open_at_setting` | 1947–2130 | owns the state; every page reads `draft`/`tab`/`sub`/`baseline` |
| `show` | 2130–2420 | **the frame order**: capture → Ctrl+F → header → rule → search/rail/page → pending/footer. Do not split. |
| `header_row`, `jump_to_field` | 2420–2470, 2570–2586 | the search box and the jump contract; small |
| `theme_preview` | 4619–4626 | read by the app's style preview |
| `egui_surface_tests` | 7550–8006 | drives `SettingsWindow::show` end to end; integration, must stay with the spine |

### The 20 children

| file | items | lines now | ~result |
|---|---|---|---:|
| `settings_ui/tabs.rs` | `Tab`, `impl Tab`, `TAB_ORDER`, `OLD_TABS`, `RailGroup`, `RAIL`, `INDEX`, `index`, `tab_name` | 970–1315 | 345 |
| `settings_ui/rail.rs` | `rail_item`, `subnav_item`, `rail`, `page_header` | 783–947, 2471–2569 | 262 |
| `settings_ui/search.rs` | `search_hits`, `search_results_ui` | 1316–1335, 5246–5379 | 155 |
| `settings_ui/output.rs` | `output_consequence`, `output_consequence_for`, `output_mode_name`, `output_session_count`, `output_sessions_text`, `output_apply_toast`, `output_sentence`, `output_needs_vertical` | 491–579 | 90 |
| `settings_ui/widgets.rs` | `rule`, `footer_text`, `section`, `label_cell`, `hint_row`, `hint_row_wrapped`, `warning_row`, `full_width_text`, `Btn`, `button`, `button_named`, `button_content_x`, `button_icon_named`, `icon_button`, `icon_button_at`, `paint_icon_button`, `focus_mark`, `focus_row_label`, `focus_text` | 82–490, 5380–5418 | 450 |
| `settings_ui/controls.rs` | `link_button`, `segmented_width`, `segmented`, `res_picker`, `device_picker` | 580–782, 5675–5735 | 265 |
| `settings_ui/encoder.rs` | `preset_after_switch`, `preset_row_hover`, `encoder_editor` | 5736–5968 | 233 |
| `settings_ui/home.rs` | `HomeRow`, `HomeCard`, `encoder_summary`, `capability_summary`, `device_label`, `track_summary`, `home_cards`, `home_card`, `preset_card`, `home_page`, `home_recommendation`, `home_presets` | 1604–1946, 2865–2995 | 472 |
| `settings_ui/capability.rs` | `RECOMMENDED_FIELDS`, `CAPABILITY_DOC_URL`, `recommended_value`, `recommended_diff_rows`, `recommended_summary`, `reset_changes`, `reset_to_recommended`, `reset_enabled`, `reset_hover`, `effective_encoders`, `worse`, `canvas_verdicts`, `capability_rows`, `CapabilityWarning`, `short_encoder`, `short_canvas_size`, `capability_warnings`, `recommended_card`, `recommended_bar`, `capability_warning`, `reset_button` | 1336–1603, 3807–3960 | 420 |
| `settings_ui/pending.rs` | `pending_bar`, `pending_list_height`, `pending_rows`, `pending_sentence`, `pending_row`, `value_pill`, `split_unit`, `cost_chip` | 2719–2864, 5419–5674 | 400 |
| `settings_ui/pages/mod.rs` | `mod stream; mod record; mod video; mod audio; mod link; mod hotkeys; mod appearance; mod advanced;` | new | 10 |
| `settings_ui/pages/stream.rs` | `output_mode_control`, `stream_tab`, `recording_follows` | 2996–3360 | 365 |
| `settings_ui/pages/record.rs` | `record_tab` | 3361–3560 | 200 |
| `settings_ui/pages/video.rs` | `video_tab`, `video_canvas`, `video_output`, `video_compositor`, `video_performance` | 3561–3806 | 246 |
| `settings_ui/pages/audio.rs` | `audio_tab`, `goxlr_section` | 3961–4098 | 138 |
| `settings_ui/pages/link.rs` | `link_tab` | 4099–4334 | 236 |
| `settings_ui/pages/hotkeys.rs` | `process_hotkey_capture`, `hotkeys_tab`, `CaptureResult`, `RESERVED_HOTKEYS`, `is_modifier_token`, `normalize_chord`, `canonical_key`, `validate_chord`, `capture_into`, `key_token`, `hotkey_issues`, `hotkey_registered` | 4335–4618, 4996–5245 | 455 |
| `settings_ui/pages/appearance.rs` | `appearance` | 4627–4830 | 204 |
| `settings_ui/pages/advanced.rs` | `advanced_tab` | 4831–4995 | 165 |
| `settings_ui/a11y.rs` | test-only module: `a11y_tests` (WCAG contrast, focus chain, sample accessible names; `pending_rows_read_as_one_sentence` goes to `pending.rs`) | 6179–6822 | 610 |

`preset_row` (2586–2713, ~128) goes to `pages/stream.rs` too: it is the Stream page's preset control
and owns `preset_id`; moving it makes `stream.rs` ~495. The `a11y_tests` module (6179–6822) becomes
`settings_ui/a11y.rs` (a test-only module), except `pending_rows_read_as_one_sentence`, which moves to
`pending.rs`.

Result: spine ≈ **620** code lines (+ the `egui_surface_tests` integration module, ~460), largest
non-test child `home.rs` ≈ 472, `pages/hotkeys.rs` ≈ 455, `widgets.rs` ≈ 450; the `a11y.rs`
test-only module is ~610.

---

## 3. Field sets and privacy

Rust privacy is "visible in the defining module **and its descendants**". `FerrousApp` is defined in
`app`; every new module is `app::<child>`, so `self.<private field>` resolves exactly as today.
**No field needs `pub(crate)` or `pub(super)`.** Same for `SettingsWindow` in `settings_ui` and its
children. This was verified with the minimal `rustc` case recorded in `APP-SPLIT-PLAN.md` and is
unchanged by this plan.

### `FerrousApp` fields per module (from `self.field` scan of each range)

| module | fields touched | visibility |
|---|---|---|
| frame | pace (type only) | private |
| toasts | toasts (the methods write it) | private |
| menus | settings, settings_win, layout, layout_name, dock_editor, scenes, engine, logo, multiview_open, projector_open, palette, report, obs_wizard, setup, tour_step, troubleshooting, update_check, wizard | private |
| edit_history | history, scenes, selected | private |
| library | library, active, engine, history, settings, scenes, saved_settings, saved_scenes, selected, studio_scene, layout, obs_wizard | private |
| remote_tick | settings, remote, remote_seen, scenes, engine, studio_mode | private |
| hooks | active, engine, eric_*, palette, scale_applied, scenes, settings, setup, tour_step, troubleshooting, wizard | private |
| tiktok_tick | tiktok, tiktok_built, settings, session_prompt, engine, active, saved_settings | private |
| eric_shell | engine, eric_advice, eric_gate, eric_on_demand, eric_probe, eric_sleepy, monitors, probe, scenes, selected, settings, settings_win | private |
| canvas_switch | none (free fns take `settings`; tests build a `Context`) | — |
| shell_widgets | none (free fns) | — |
| audio_devices | none (free fns take `&mut Option<…>`) | — |
| mixer | engine, settings, strips, pace, frames_seen, meter_drawn, meter_moving, audio_device_errors | private |
| mixer_dock | engine, settings, strips, pace, frames_seen, meter_drawn, meter_moving, audio_device_errors, audio_props, mixer_rename | private |
| soundboard | engine, settings, pad_editor, pads_holding | private |
| properties | engine, scenes, selected, audio_apps, video_devices, dshow_audio_devices, monitors, windows | private |
| dock | engine, perf_state, remote, scenes, selected, session_prompt, settings, smooth, starting, tiktok, tiktok_built, dock_scrub, layout, pending_canvas_layout, studio_mode, viewport, multiview_open | private |
| webdocks | web_frames, webdocks | private |

### `SettingsWindow` fields per module (from `self.field` scan of each range)

| module | fields touched |
|---|---|
| mod (spine) | owns all 24 |
| tabs / rail / search | search, search_selected, jump_highlight, pending_field, sub, tab |
| home | draft, facts, preset_id, tab, sub |
| capability | draft, facts, tab |
| pending | baseline, draft, show_diff, show_all_rows, tab, sub, search, pending_field, jump_highlight |
| output / widgets / controls / encoder (free fns) | none — parameters only (`draft`/`preset_id` passed in by the pages) |
| pages/stream (+ `preset_row`) | draft, presets, preset_id, search, show_key, sub, tab |
| pages/record | draft, presets, sub |
| pages/video | draft, sub |
| pages/audio | draft, goxlr, inputs, outputs |
| pages/link | draft, link_ports, scenes |
| pages/hotkeys | draft, hotkey_capture, hotkey_capture_error, hotkey_status, scenes |
| pages/appearance | draft, open |
| pages/advanced | draft, show_key |

### Items that need `pub(super)` (cross-module only; never `pub(crate)`)

| item | home | called from |
|---|---|---|
| `FramePace`, `PointerNeed`, `pointer_need` | frame | `mod.rs` field/`tick`, mixer |
| `Toast`, `ToastAction` | toasts | `mod.rs` field, helpers |
| `top_bar` | menus | `ui` |
| `undo_edit`, `redo_edit`, `after_history`, `history_tick` | edit_history | `perform`, `tick`, `commands`, `toasts` |
| `library_menu`, `switch_library`, `switch_library_unsaved` | library | `top_bar`, `commands`, `dialogs` |
| `tick_remote` | remote_tick | `tick` |
| `helpers` | hooks | `ui` |
| `ensure_tiktok`, `tiktok_tick`, `save_settings` | tiktok_tick | `tick`, `ui`, `on_exit` |
| `eric_status`, `start_eric_probes`, `apply_eric_fix` | eric_shell | `hooks`, `dialogs::eric_overlay`, `controls` |
| `canvas_switch_owner`, `canvas_output_switch_ui`, `canvas_output_echo_ui`, `canvas_output_control`, `apply_output_pick`, `canvas_edit_switch_ui` | canvas_switch | `DockViewer`, `controls`, `sources` |
| `secondary_action`, `disclosure_row`, `mode_switch`, `Lead`, `transition_editor`, `transition_options`, `open_folder`, `fit_rotated`, `toggle_source_visibility` | shell_widgets | `controls`, `preview`, `sources`, `commands` |
| `audio_slot`, `strip_audio_slot`, `device_notice_toasts` | audio_devices | `mixer_dock`, `tick` |
| `mixer_strip_row`, `channel_monitors`, `set_channel_monitor`, `group_header_*`, `mute_button`, `icon_button`, `monitor_button` | mixer | `mixer_dock` |
| `mixer_dock`, `soundboard_dock`, `properties_dock`, `properties_contents`, `dock_area`, `dock_contents`, `custom_dock` | their modules | `dock_contents`/`ui` |
| `DockViewer` | dock | `dock_area` (same module) and `ui` |
| `SettingsWindow::rail`, `page_header`, `pending_bar`, `home_page`, `stream_tab`, `record_tab`, `video_tab`, `audio_tab`, `link_tab`, `hotkeys_tab`, `appearance`, `advanced_tab`, `process_hotkey_capture`, `preset_row`, `recommended_bar`, `output_mode_control` | settings pages | `show` (spine calls them) |
| `Tab`, `rail_item`, `subnav_item`, `search_results_ui`, `home_cards`, `pending_list_height`, `pending_rows`, `button`, `button_content_x`, `segmented`, `encoder_editor`, `focus_mark`, `focus_row_label`, `focus_text`, `res_picker`, `device_picker` | settings helpers | siblings |

Private items stay private: `DragKind`, frame constants, `PropsPart` (used only by its module),
`CaptureResult`, `CapabilityWarning`, `HomeCard`, `Btn`, `StatusDetail`, `Level` (docks), etc.

Items that are already `pub(crate)`/`pub` because `app` itself calls them (`SettingsWindow`,
`SettingsAction`, `ProbeState`, `SharedProbe`, `SettingsWindow::index`, `output_mode_name`,
`output_sessions_text`, `output_consequence_for`, the preset helpers) keep exactly that visibility;
`pub(super)` is used only *inside* the settings tree. Likewise `CORNER_TITLE_H` in `dock.rs` is
already `pub` (read by `crate::layout`) and stays so.

---

## 4. Borrow-check risks

The first split's strategy is repeated verbatim: **move the body, never extract a helper, never
reorder a borrow**. The cases below are the ones that will fight if that rule is broken.

### app/mod.rs

| # | function / line | pattern | why it works today | strategy |
|---|---|---|---|---|
| 1 | `mixer_dock` **2831** and **2916** (`let st = self.strips.get_mut(&ch.id).unwrap()` inside the `theme::card().show` closure) | `&mut self.strips` held while the same closure reads `self.settings`, `self.engine`, `self.frames_seen`, and the new `self.audio_device_errors` | one `&mut self` captured by the closure; field borrows are disjoint *inside* the closure body. The audio-notices lane had to clone `self.audio_device_errors` before the closure (**2729**) precisely because a strip's `&mut` covers `self.strips` while the closure also wants that field | move `mixer_dock` whole. Keep the pre-closure copies (`monitors`, `device_errors`, `collapsed_groups`). Do not add a `strip_card(&mut self, st)` helper — it would re-borrow `self` under `st` |
| 2 | `soundboard_dock` **3138** `let pad = &self.settings.soundboard.pads[i];` then **3202** `self.pads_holding.insert(...)`, inside two nested closures, and **3220** `self.pad_editor_inline(ui)` | `&self.settings…pads` + `&mut self.pads_holding` + `&mut self` method call in one ScrollArea closure | disjoint fields of the same `&mut self` capture; `pad_editor_inline` is reached after the pad borrow ends | move whole; the loop and the inline editor must stay in one function |
| 3 | `properties_contents` **3475** `let Some(item) = self.item_mut(id) else { … }` held across the whole `theme::card().show` closure (**3479–3811**), which mutates `item.source`, `item.transform`, `item.video_filters`, `item.audio_filters` | `&mut SceneItem` (from `&mut self.scenes`) held while `refresh_*` flags are set; then **3812–3829** writes `self.monitors`, `self.refresh_devices()`, `self.audio_apps`, `self.windows` | `item` borrows only `self.scenes`; the closure touches no other `self` field except the local clones; the refresh flags defer the `self` writes until after the closure | move whole; keep the clone-before, apply-after shape. Do not pass `self` into the closure |
| 4 | `history_tick` **2018** `self.history.observe(&self.scenes, busy)` | `&mut self.history` + `&self.scenes` in one call | two disjoint fields | move whole |
| 5 | `tick` audio drain (uncommitted, ~1190-1210) | `self.engine.take_audio_device_notices()` then `self.audio_device_errors[audio_slot(..)] = …` | the notice `Vec` is owned; the engine borrow ends before the array write | move verbatim with the lane's code; do not fold the loop into a helper taking `&mut self` |
| 6 | `DockViewer::ui` (**5075–5118**, incl. the uncommitted echo) | `&mut self.app` (the only field) with `self.app.layout` read and `self.app.canvas_header_switch`/echo called sequentially | one reborrow at a time | move `DockViewer` to `dock.rs`; keep `self.app` |

The modules not listed (`frame`, `toasts`, `menus`, `edit_history`, `library`, `remote_tick`, `hooks`,
`tiktok_tick`, `eric_shell`, `audio_devices`, `webdocks`, and the free-function modules
`canvas_switch`/`shell_widgets`/`mixer` helpers) have no cross-field pattern: their bodies are
sequential `self.` calls or free functions over parameters. They move whole like the first plan's
`commands`/`multiview`. If a compiler error appears there, it is a missed `pub(super)`, not a borrow.

### settings_ui.rs

| # | function / line | pattern | why it works today | strategy |
|---|---|---|---|---|
| 1 | `record_tab` **3366** `crate::presets_ui::quick_row(ui, &mut self.presets, &mut self.draft, probe)` | two `&mut` field borrows in one call | disjoint fields of `SettingsWindow`; the call is written directly on `self` | move verbatim. A helper taking `&mut self` plus `&mut self.presets` would fail; do not create one |
| 2 | `preset_row` **2652** `self.draft = preset.applied(&self.draft);` inside the card closure | assignment whose RHS borrows the assigned field | RHS is evaluated first, then the store; NLL ends the borrow at the semicolon | move verbatim; do not split the assignment |
| 3 | `pending_bar` **2827–2836** `if let Some(baseline) = self.baseline.as_ref() { settings_diff::revert_all(&mut self.draft, baseline) }` | `&self.baseline` + `&mut self.draft` | disjoint fields, same function | move verbatim; a `revert(&mut self)` helper that also holds `baseline` would still work, but there is no need |
| 4 | `stream_tab` **3097** `let s = &mut self.draft.stream;` held across `self.show_key` reads/writes (**3126, 3130**) inside the grid | `&mut draft.stream` + `&mut show_key` | disjoint fields | move verbatim; do not pass `self` into the grid closure |
| 5 | `show` **2137** `settings_diff::diff(baseline, &self.draft)` where `baseline` comes from `self.baseline` | two immutable field borrows, then a closure capturing `&mut self` | the `changes` Vec is a local; the closure starts after both borrows end | move verbatim; keep `changes` computed before `Window::show` |
| 6 | `home_page` **2868** `home_cards(&self.draft, &self.facts)` then page writes `self.preset_id` | immutable model call, then mutable field writes | sequential | move whole |

Stop rule (same as the first plan): if any function needs its body restructured to satisfy the borrow
checker after the move, stop and report. A borrow fight means the split is wrong, not the code.

---

## 5. Commit order — four commits

Each boundary is green: `cargo test -p ferrous` stays at **399 passed**, `cargo check -p ferrous`,
`cargo fmt --all -- --check`. Move tests in the same commit as their subject (the count must not
change).

1. **Settings, leaf/shared** — convert `settings_ui.rs` to `settings_ui/mod.rs`; add `widgets.rs`,
   `controls.rs`, `encoder.rs`, `output.rs`, `tabs.rs`, `rail.rs`, `search.rs`, `a11y.rs` (tests).
   Nothing in these modules touches `SettingsWindow` fields except the rail's `tab`/`sub`/
   `search*`. Green.
2. **Settings, pages** — `pages/mod.rs` + eight page modules + `home.rs`, `capability.rs`,
   `pending.rs`, and `preset_row` into `pages/stream.rs`. `show` now only orders calls. Green.
3. **app/mod.rs, leaf/shared** — `frame.rs`, `toasts.rs`, `menus.rs`, `edit_history.rs`,
   `library.rs`, `remote_tick.rs`, `hooks.rs`, `tiktok_tick.rs`, `eric_shell.rs`, `canvas_switch.rs`,
   `shell_widgets.rs`, `audio_devices.rs`. Starts only after the audio-notice/canvas-switch work is
   committed (or carries it verbatim). Green.
4. **app/mod.rs, docks** — `mixer.rs`, `mixer_dock.rs`, `soundboard.rs`, `properties.rs`, `dock.rs`,
   `webdocks.rs`. The three borrow hotspots (mixer, soundboard, properties) are isolated here so a
   failure is one revert and the leaf moves stay. Green.

Why four, not three: Settings is independent (its only uncommitted edit is a token alias), so leaving
it in the same commit as `app/mod.rs` would couple a file that can land today to one blocked on two
lanes. Splitting Settings into code and pages keeps each diff reviewable (~3k lines each) and its
2,000 test lines attributable. `app/mod.rs` is two commits because its leaf modules are pure
free-function/test moves while the dock modules carry every borrow risk; the first plan learned that a
mixed commit makes a borrow failure look like a move failure.

Expected `mod.rs` after commit 3 and 4: ~1,660 lines. Expected `settings_ui/mod.rs` after commit 2:
~620 code (+ integration tests). Record both in the task log after each commit.

---

## 6. Test inventory

The 399 app tests include **57** in these two files: 42 in `settings_ui.rs`, 15 in `app/mod.rs`.
None may be dropped; each moves with its subject or explicitly stays.

### `settings_ui.rs` (42)

| test module | tests | moves to |
|---|---:|---|
| `search_tests` | 2: `search_finds_settings_by_name_or_by_what_people_type`, `every_index_entry_points_at_a_real_tab` | `search.rs` / `tabs.rs` |
| `hotkey_tests` | 7: `capture_sets_the_chord_keeps_the_action_and_formats_keycaps`, `duplicate_chords_name_the_other_action_on_both_rows`, `the_reserved_list_is_refused_with_its_reason`, `a_modifier_only_binding_is_refused`, `backspace_clears_and_escape_cancels`, `a_valid_rebind_is_one_pending_row_labelled_by_action`, `registration_state_is_only_claimed_when_reported` | `pages/hotkeys.rs` |
| `a11y_tests` | 4: `dialog_text_and_controls_meet_wcag_aa_in_every_style`, `the_focus_chain_is_unique_named_and_counts_are_stable`, `pending_rows_read_as_one_sentence`, `sample_accessible_names_are_the_field_names` | `a11y.rs` (all but `pending_rows_read_as_one_sentence`); `pending.rs` (`pending_rows_read_as_one_sentence`) |
| `recommendation_tests` | 10: `the_reset_produces_the_recommended_values_and_rows`, `a_chosen_encoder_survives_the_reset`, `the_warning_is_the_models_sentence_for_canvas_and_output`, `warnings_are_one_sentence_and_deduplicated`, `the_summary_counts_and_lists_the_differences`, `the_reset_button_is_disabled_when_there_is_nothing_to_reset`, `switching_the_encoder_rewrites_the_preset`, `the_switch_is_two_pending_rows`, `the_core_preset_table_matches_the_encoder_catalog`, `every_quality_profile_preset_is_listed_by_its_encoder` | first six → `capability.rs`; last four → `encoder.rs` |
| `navigation_tests` | 6: `every_old_tab_is_reachable_from_exactly_one_rail_item`, `rail_and_form_columns_are_named_constants`, `button_content_is_centred_as_one_group`, `home_cards_read_the_live_settings`, `subnav_only_appears_on_pages_that_declare_sections`, `a_jump_opens_the_section_that_holds_the_field` | tabs/rail (1, 5, 6), spine (`rail_and_form_columns`, it pins theme + the metrics), `widgets.rs` (3), `home.rs` (4) |
| `output_mode_tests` | 3: `the_consequence_names_each_canvas_and_the_session_count`, `the_sentence_explains_the_selected_mode`, `changing_the_mode_is_one_stream_row_that_recreates_the_encoder` | `output.rs` (first two), `pages/stream.rs` (third) |
| `output_switch_tests` | 3: `the_toast_is_honest_about_a_live_output`, `the_accessible_detail_counts_the_sessions_the_start_would_open`, `the_hover_previews_each_mode` | `output.rs` |
| `egui_surface_tests` | 7: `every_rail_item_opens_its_page_and_none_is_more`, `switching_pages_keeps_the_pending_panel_and_footer_stable`, `home_cards_paint_the_fixture_values`, `the_recommendation_banner_only_appears_for_a_difference`, `every_home_preset_paints_and_clicking_it_fills_the_pending_rows`, `the_pending_panel_has_one_row_per_change_and_reverts_all`, `the_footer_left_text_is_not_a_second_change_count` | **stay** in `settings_ui/mod.rs` (they drive `show` end to end) |

### `app/mod.rs` (15)

| test | moves to |
|---|---|
| `a_device_notice_becomes_one_toast_and_a_repeat_is_collapsed` (audio lane) | `audio_devices.rs` |
| `a_notice_with_a_device_label_is_not_swallowed` (audio lane) | `audio_devices.rs` |
| `the_mixers_device_rows_map_to_the_engine_slots` (audio lane) | `audio_devices.rs` |
| `mixer_strips_share_the_dock_and_centre_the_group` | `mixer.rs` |
| `a_source_row_keeps_a_fixed_toggle_column` | **stays** (a pure arithmetic contract for the Sources row; its natural home is `app/sources.rs`, but that file is another lane's this round, so it stays in the spine until that lane is quiet) |
| `a_pointer_move_only_asks_for_a_frame_when_nothing_else_draws` | `frame.rs` |
| `a_hover_change_never_escalates_the_pointer_rate` | `frame.rs` |
| `the_pointer_throttle_bounds` | `frame.rs` |
| `a_pressed_hotkey_is_an_action_without_a_ui_pass` | **stays** (tests `perform`) |
| `the_canvas_header_switch_paints_three_segments_and_writes_the_pick` | `canvas_switch.rs` |
| `each_mode_has_exactly_one_live_switch` (uncommitted) | `canvas_switch.rs` |
| `the_echo_header_shows_the_same_mode_and_cannot_write_it` (uncommitted) | `canvas_switch.rs` |
| `the_canvas_header_switch_disables_vertical_modes_without_a_vertical_canvas` | `canvas_switch.rs` |
| `the_sources_editing_switch_toggles_the_canvas_being_edited` | `canvas_switch.rs` |
| `the_eye_toggles_only_the_editing_canvas_visibility` | `canvas_switch.rs` |

Not in these files but in the same commit's blast radius: `app/commands.rs`, `controls.rs`,
`dialogs.rs`, `preview.rs`, `sources.rs`, `status.rs` call `pub(super)` methods listed in §3. Their
tests are untouched by the move and must not need edits; if a test fails to compile after a move, a
visibility bump was missed.

## 7. What this plan deliberately does not do

- No body rewritten, no helper extracted, no `pub(crate)` field, no rename of a method.
- No settings page redesigned, no dock split beyond the listed items.
- `app/preview.rs`, `app/sources.rs`, `app/controls.rs`, `app/status.rs`, `app/dialogs.rs`,
  `app/commands.rs`, `app/multiview.rs` are not touched (other lanes/just finished).
- No test deleted or ignored; the total stays 399 at every boundary.
