# Code map

Generated from the current tree; one row per source file, with its size and the public items that
define it. Use this to find the right file before grepping the whole repository - reading large
files is the most expensive thing a task can do.

**Total .rs files:** 297
**Total lines:** 241,808

## app

| file | lines | what it holds |
|---|---:|---|
| `app\src\docks.rs` | 4667 | preview_menu, view_menu, History, push, last, sparkline, Smooth, get, retain, fmt_bytes, +34 more |
| `app\src\settings_diff.rs` | 3418 | Section, label, tab_key, Cost, interrupts, detail, FieldValue, Change, Baseline, capture, +27 more |
| `app\src\mixer.rs` | 3302 | lin_to_db, db_to_lin, gain_to_pos, pos_to_gain, db_to_meter, Strip, step, tick, clipping, needs_frame, +46 more |
| `app\src\app\mod.rs` | 2853 | FerrousApp, new, poll_hotkeys, shape_layout, perform |
| `app\src\app\preview.rs` | 2153 | Drag, Marquee, needs_preview_repaint, layout_for_mode_change, set_canvas_layout, share_window_device, gpu_preview_override, register_window_preview, picture_rect, preview_is_live, +11 more |
| `app\src\app\sources.rs` | 1960 | SourceAction, MenuState, menu_text, menu_danger, transform_menu, source_menu, source_look, sources_dock, make_source, new_source, +6 more |
| `app\src\helper.rs` | 1912 | Severity, label, color, SettingsTab, key, Fix, hint, is_none, Advice, EngineStatus, +10 more |
| `app\src\preflight.rs` | 1909 | Kind, Severity, Fix, label, Check, ItemInfo, Inputs, run, per_hour_gb, folder_writable, +29 more |
| `app\src\settings_ui\mod.rs` | 1797 | ProbeState, SharedProbe, start_probe, SettingsWindow, SettingsAction, new, open_with, rebase_baseline, open_at, open_at_setting, +2 more |
| `app\src\canvas_handles.rs` | 1629 | HandleKind, index, fraction, is_corner, is_rotate, HandleMode, HandleHit, edges_collapsed, box_rect, handles_for, +24 more |
| `app\src\layout.rs` | 1535 | Dock, id, title, is_canvas, Preset, is_tall, label, build, Layout, load, +26 more |
| `app\src\eric.rs` | 1330 | Prefs, from_settings, motion, Mood, tilt, Eyes, Mouth, Light, React, Face, +12 more |
| `app\src\app\dialogs.rs` | 1241 | report_window, add_source_window, projector_window, resize_confirm_window, source_projector_window, session_prompt_window, obs_wizard_window, import_report_window, mixer_rename_window, stop_question, +5 more |
| `app\src\kit.rs` | 1159 | card, heading, one_line, note, trouble, label, pair, field, form_menu, menu_group, +24 more |
| `app\src\tray.rs` | 1159 | ShellApp, new |
| `app\src\update.rs` | 1119 | Release, Verification, Outcome, Checker, start, check_now, poll |
| `app\src\setup.rs` | 1061 | Platform, Outcome, Setup, Around, new, show |
| `app\src\app\controls.rs` | 994 | StartKind, ReplayFollow, replay_with_stream, start_in_background, is_starting, poll_starts, live_output_running, set_output_mode, has_output_switch, output_switch, +6 more |
| `app\src\theme.rs` | 969 | Palette, high_contrast, patterns, calm, fade_time, system_calm, sync_access, set, bg, panel, +69 more |
| `app\src\app\canvas_edit.rs` | 935 | CropView, View, screen, readout, guides, ghost, hover_outline, marquee, member_outline, selection, +12 more |
| `app\src\canvas_drag.rs` | 892 | canvas_threshold, Axis, GuideKind, SnapTarget, new, item_targets, SnapSet, add_item, targets, Guide, +16 more |
| `app\src\filters_ui.rs` | 865 | editor, audio_filters |
| `app\src\docks\view.rs` | 795 | choose_stats, stats_header, stat_cards, OutputRow, outputs, figures, Line, last_minute, Cost, costs, +2 more |
| `app\src\settings_ui\capability.rs` | 753 | recommended_value, recommended_diff_rows, recommended_summary, reset_changes, reset_to_recommended, reset_enabled, reset_hover, effective_encoders, worse, canvas_verdicts, +9 more |
| `app\src\settings_ui\pages\hotkeys.rs` | 736 | process_hotkey_capture, hotkeys_tab, CaptureResult, is_modifier_token, normalize_chord, canonical_key, validate_chord, capture_into, key_token, hotkey_issues, +1 more |
| `app\src\history.rs` | 729 | Faders, History, new, reset, note_faders, faders, undo_label, redo_label, due, observe, +7 more |
| `app\src\settings_ui\a11y.rs` | 656 | Settings UI accessibility: screen reader support and keyboard navigation. |
| `app\src\app\selection.rs` | 632 | Placed, Target, click_modifiers, around, map_between, locked_deep_in, is_group, selection, is_selected, select_only, +17 more |
| `app\src\app\mixer_dock.rs` | 614 | mixer_dock |
| `app\src\app\dock.rs` | 562 | apply_dock_scrub, dock, dock_contents, dock_area, header_bar, DockViewer |
| `app\src\presets_ui.rs` | 541 | PresetsUi, quick_row, show |
| `app\src\app\properties.rs` | 541 | properties_dock, properties_contents, PropsPart |
| `app\src\titlebar.rs` | 539 | Button, Zones, Part, part, wanted, buttons, publish, clear, set_zones, pointer, +1 more |
| `app\src\add_source.rs` | 532 | Kind, title, look, has_picture, key, of, Existing, Outcome, State, looking_at, +3 more |
| `app\src\widgets.rs` | 522 | fmt_duration, dock_title, Toolbar, toolbar, header_toolbar, header_fits, icon, section_title, focus_stroke, fitted_label, +5 more |
| `app\src\app\soundboard.rs` | 508 | new_pad_id, hex_to_color, color_to_hex, soundboard_dock, pad_editor_inline |
| `app\src\presets.rs` | 490 | Preset, applied, warning, all, find |
| `app\src\app\scenes.rs` | 482 | Place, Template, Rename, start_rename, scenes_dock, add_scene_from_template, place_pending |
| `app\src\settings_ui\home.rs` | 478 | HomeRow, HomeCard, encoder_summary, capability_summary, device_label, track_summary, home_cards, home_card, preset_card, home_page, +2 more |
| `app\src\obs_import.rs` | 468 | Outcome, Done, Wizard, open, finish, ui |
| `app\src\settings_ui\rows.rs` | 455 | card, title, row, row_with, flag, pick, text, number, size, segments, +4 more |
| `app\src\remote.rs` | 449 | Remote, start, handle_remote |
| `app\src\app\shell_widgets.rs` | 432 | transition_options, wipe_thumb, open_folder, Lead, secondary_action, secondary_action_with, disclosure_row, mode_switch, fit_rotated, toggle_source_visibility |
| `app\src\settings_ui\pages\stream.rs` | 430 | output_mode_control, stream_tab, recording_follows, track_pick, show_button |
| `app\src\main.rs` | 426 | work_area_points, clamp_size, fit_to_area |
| `app\src\settings_ui\pending.rs` | 426 | pending_bar, pending_list_height, pending_rows, pending_sentence, pending_row, value_pill, split_unit, cost_chip |
| `app\src\app\status.rs` | 425 | status_bar |
| `app\src\app\transitions.rs` | 405 | transitions_dock, scene_transition_window, transition_look |
| `app\src\app\live_bar.rs` | 402 | sync_title_bar, live_glow, bar_right |
| `app\src\palette.rs` | 376 | Cmd, Item, new, Palette, toggle, show, score, search |
| `app\src\vst3_ui.rs` | 370 | search_paths, start_scan, add_menu, filter_body |
| `app\src\sheet.rs` | 367 | frame, modal, window, title_row, act, Head, guide, Tile, tile, big_tile, +3 more |
| `app\src\report.rs` | 366 | State, open, saved_path, set_saved, set_error, ReportAction, report_problem, report_problem_window, bundle_dir, bundle_name, +4 more |
| `app\src\app\frame.rs` | 356 | track_window_presents, note_window_present, FramePace, PointerNeed, pointer_need, new, set_max_fps, frame_interval, drag_interval, present, +14 more |
| `app\src\obs_ui.rs` | 340 | types, properties |
| `app\src\quips.rs` | 339 | line |
| `app\src\webdock.rs` | 337 | WebFrame, covered, is_sign_in_popup, open_external, normalize_url, WebDocks, error, reload, sync |
| `app\src\gpu_probe.rs` | 336 | UiGpuProbe, new, set_collecting, take_sample, paint |
| `app\src\settings_ui\pages\video.rs` | 330 | video_tab |
| `app\src\app\source_rows.rs` | 324 | Row, rows, RowDrag, Drop, drop_at, drag_rows |
| `app\src\settings_ui\widgets.rs` | 323 | rule, footer_text, Btn, button, button_named, button_content_x, button_icon_named, icon_button_at, paint_icon_button, focus_mark |
| `app\src\settings_ui\encoder.rs` | 318 | preset_after_switch, preset_row_hover, encoder_editor |
| `app\src\app\transform_win.rs` | 317 | edit_transform_window |
| `app\src\diagnostics.rs` | 313 | Inputs, save |
| `app\src\app\menus.rs` | 308 | top_bar |
| `app\src\tiktok.rs` | 306 | TikTok, saved_enabled, new, enabled, request_start, cancel_start, poll_start, watch_stream, live_since, persist, +4 more |
| `app\src\settings_ui\output.rs` | 296 | output_consequence, output_consequence_for, output_mode_name, output_session_count, output_sessions_text, output_apply_toast, output_sentence, output_needs_vertical |
| `app\src\app\mixer.rs` | 295 | mixer_strip_row, channel_look, channel_monitors, set_channel_monitor, group_peak, group_header_horizontal, group_header_vertical, mute_button, monitor_button, channel_menu_button |
| `app\src\app\canvas_switch.rs` | 292 | canvas_switch_owner, SwitchWidths, of, fit, fit_header, header_room, canvas_output_switch_ui, apply_output_pick, canvas_edit_switch_ui |
| `app\src\settings_ui\pages\appearance.rs` | 291 | appearance |
| `app\src\settings_ui\pages\record.rs` | 287 | record_tab |
| `app\src\settings_ui\tabs.rs` | 284 | Tab, tab_look, key, from_key, label, look, subtitle, index, tab_name |
| `app\src\app\multiview.rs` | 280 | sync_multiview, multiview_window |
| `app\src\crash.rs` | 253 | rotate_log, install_panic_hook, install_native_crash_log |
| `app\src\settings_ui\pages\link.rs` | 245 | link_tab |
| `app\src\clipboard_image.rs` | 240 | Image, new, ImageClipboard, paste_image_as_source, clipboard_dir, clipboard_name, clipboard_path, source_name |
| `app\src\app\commands.rs` | 239 | palette_items, run_command |
| `app\src\settings_ui\controls.rs` | 237 | segmented_width, segmented |
| `app\src\settings_ui\rail.rs` | 234 | rail_item, page_header |
| `app\src\settings_ui\pages\advanced.rs` | 210 | advanced_tab |
| `app\src\app\wgpu_bridge.rs` | 190 | window_device_as_render, preview_texture_as_egui |
| `app\src\help.rs` | 188 | Progress, TourEvent, tour, troubleshooting |
| `app\src\icons.rs` | 187 | glyph, paint, tile, lead_gutter, lead_pad, lead_tile, wash_tile, hue_of, entry, entry_in, +1 more |
| `app\src\settings_ui\search.rs` | 184 | search_results_ui, search_hits |
| `app\src\wizard.rs` | 178 | Outcome, Wizard, new, show |
| `app\src\app\library.rs` | 174 | library_menu, switch_library, switch_library_unsaved |
| `app\src\app\eric_shell.rs` | 170 | eric_status, start_eric_probes, keep_eric_current, apply_eric_fix |
| `app\src\fonts.rs` | 169 | definitions, install, family, font |
| `app\src\settings_ui\pages\audio.rs` | 147 | audio_tab, goxlr_section |
| `app\src\app\webdocks.rs` | 139 | custom_dock |
| `app\src\covered.rs` | 134 | covered, watch |
| `app\src\job.rs` | 127 | install_kill_on_exit |
| `app\src\icon_table.rs` | 125 | Icon |
| `app\src\app\edit_history.rs` | 122 | undo_edit, redo_edit, history_tick |
| `app\src\hotkeys.rs` | 121 | parse, Hotkeys, new, sync, poll_with_release, status |
| `app\src\app\hooks.rs` | 119 | helpers |
| `app\src\starter_sounds.rs` | 116 | seed_once |
| `app\src\startup.rs` | 113 | init, enabled, window_shown, app_ready, begin_frame, end_frame |
| `app\src\app\toasts.rs` | 112 | Toast, ToastAction, toast_undo, toast_closed, toast_tall_layout, toast_open, toast |
| `app\src\starter_stingers.rs` | 109 | StarterStinger, is_playing_from, use_in |
| `app\src\app\remote_tick.rs` | 104 | tick_remote |
| `app\src\app\scene_save.rs` | 100 | Outcome, SceneSaveWorker, start, save, flush, drain_outcomes |
| `app\src\app\tiktok_tick.rs` | 76 | ensure_tiktok, tiktok_tick, save_settings |
| `app\src\app\audio_devices.rs` | 54 | audio_slot, strip_audio_slot, device_notice_toasts |
| `app\src\brand.rs` | 36 | window_icon, logo_texture |
| `app\src\settings_ui\pages\mod.rs` | 15 | The settings pages, one module per tab. Each tab is an `impl SettingsWindow` method; this module |

## ferrous-audio

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-audio\src\lib.rs` | 4998 | Chunk, AtomicF32, new, get, set, MonitorMode, master_limiter_ceiling, MasterLimiter, gain, reset, +86 more |
| `crates\ferrous-audio\src\loudness.rs` | 966 | LoudnessSnapshot, Loudness, slot, LoudnessTap, enabled, set_enabled, feed, report, snapshot, reset, +5 more |
| `crates\ferrous-audio\src\soundboard.rs` | 717 | SoundboardEngine, start, play, release, stop_all, set_ducking, playing |
| `crates\ferrous-audio\src\filters.rs` | 448 | FilterChain, config, set, vst3_mut, process |
| `crates\ferrous-audio\src\device_watch.rs` | 164 | DeviceWatch, start, due, Registration, register |
| `crates\ferrous-audio\src\goxlr.rs` | 137 | GoxlrChannel, GoxlrDevice, detect, build_channels |
| `crates\ferrous-audio\src\resample.rs` | 86 | LinearResampler, new, process |

## ferrous-bench

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-bench\src\autotune.rs` | 1705 | TuneSource, AutotuneConfig, validate, Status, CandidateResult, Choice, Skipped, HostInfo, AutotuneResult, to_json_pretty, +8 more |
| `crates\ferrous-bench\src\compare.rs` | 502 | Source, Spec, Trial, TrialResult, speed, realtime, quality, noticeable, ssim_db, Picks, +11 more |
| `crates\ferrous-bench\src\lib.rs` | 458 | EncoderResult, realtime, parse_speed, bench_encoder, bench_compositor, bench_upload, BenchReport, Recommendation, recommend |
| `crates\ferrous-bench\src\ingest.rs` | 369 | Ingest, IngestResult, parse_twitch, fetch_twitch, youtube, host_port, measure_rtt, rank, score, sort, +3 more |

## ferrous-capture

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-capture\src\browser.rs` | 3981 | find_browser, wait_after, wait, failed, BrowserSource, CaptureSize, set, get, start, start_auto, +1 more |
| `crates\ferrous-capture\src\wgc.rs` | 3398 | process_name_of, CloseReport, close_report, OpenReport, open_report, WgcSource, monitor, window, GameSource, new, +3 more |
| `crates\ferrous-capture\src\dxgi.rs` | 2133 | PointerUpdate, DxgiDisplaySource, last_pointer, latest_cursor, monitor |
| `crates\ferrous-capture\src\mfmedia.rs` | 1406 | MfMediaSource, start |
| `crates\ferrous-capture\src\mfcam.rs` | 1293 | MfCamSource, start, MfSession, list_cameras, friendly_name_of_path, FramePacer, new, reset, due |
| `crates\ferrous-capture\src\ffsource.rs` | 1159 | Input, needs_ffmpeg_for_alpha, input_args, parse_output_size, FfmpegSource, start, list_video_devices, list_audio_devices, parse_dshow_devices |
| `crates\ferrous-capture\src\cursor.rs` | 1122 | CursorImage, CursorOverlay, CursorSource, new, poll |
| `crates\ferrous-capture\src\obs.rs` | 983 | ObsPluginSource, start, host |
| `crates\ferrous-capture\src\lib.rs` | 873 | LinkSource, quality, reset_quality, PluginSource, AudioSink, SourceNotice, NoticeSink, SourceContext, set_gpu_capture, gpu_capture, +19 more |
| `crates\ferrous-capture\src\gpu_convert.rs` | 766 | GpuPublish, sdr_709_ok, Held, HeldQueue, len, reap, push, GpuOut, new, publish, +8 more |
| `crates\ferrous-capture\src\webview_host.rs` | 684 | WebViewHost, start, latest_gpu_frame, frame_serial, is_alive |
| `crates\ferrous-capture\src\hdr.rs` | 671 | hdr_display, hdr_display_for, hdr_white_of, display_targets, Turn, of, size, ToneMapper, new, with_turn, +4 more |
| `crates\ferrous-capture\src\resolve.rs` | 543 | Pick, DisplayKey, WindowKey, pick_display, pick_window, pick_camera, pick_legacy_index |
| `crates\ferrous-capture\src\gpu_ring.rs` | 411 | HeldError, Rejected, SurfaceHold, new, HeldRing, size, take_high_water, take_dropped, outstanding, publish, +1 more |
| `crates\ferrous-capture\src\pool.rs` | 390 | CpuPool, take, track, trim_if_idle, retained_pictures, retained_bytes, mb, ProbeWindow, new, hwnd, +9 more |
| `crates\ferrous-capture\src\text.rs` | 372 | resolve_font, TextStyleConfig, render_text, TextSource, new |
| `crates\ferrous-capture\src\activity.rs` | 326 | SourceActivity, ActivityGate, new, set, matches, video, audio, resume_generation, wait_for_video |
| `crates\ferrous-capture\src\stuck.rs` | 267 | reap_or_keep, reap_stuck_captures, stuck_captures, stuck_capture_threads |
| `crates\ferrous-capture\src\basic.rs` | 263 | ColorSource, new, ImageSource, open, TestPatternSource, frame_at |
| `crates\ferrous-capture\src\appaudio.rs` | 247 | AppAudioSource, start, start_pid |
| `crates\ferrous-capture\src\screen.rs` | 92 | monitor_for |

## ferrous-core

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-core\src\settings.rs` | 3200 | RateControl, label, EncoderEffort, as_str, EncoderSettings, streaming_default, recording_default, PresetFamily, preset_family, preset_correction, +61 more |
| `crates\ferrous-core\src\scene.rs` | 2693 | SourceConfig, kind_label, browser_capture_size, TextAlign, HandleDrag, Transform, ScaleFilter, label, from_obs, BlendMode, +53 more |
| `crates\ferrous-core\src\groups.rs` | 1629 | schema_v1, is_v1, check_schema_version, GroupMap, of, compose, apply, unapply, GroupState, has_groups, +19 more |
| `crates\ferrous-core\src\import_obs.rs` | 1108 | ImportReport, import_file, import_json, ObsInstall, detect, scan, apply_profile |
| `crates\ferrous-core\src\capability.rs` | 792 | Capability, is_ok, reason, AdapterClass, EncoderClass, Tier, label, Evidence, adapter_class, capability, +3 more |
| `crates\ferrous-core\src\cpu.rs` | 593 | CpuMode, Topology, describe, configure, software_worker_count, background_thread_priority |
| `crates\ferrous-core\src\frame.rs` | 472 | VideoFrame, Changes, since, SharedFrame, SharedFence, new, solid, from_gpu, from_nv12, is_gpu_only, +13 more |
| `crates\ferrous-core\src\library.rs` | 296 | Active, Library, sanitize, open, default_root, profile_path, collection_path, profiles, collections, active, +9 more |
| `crates\ferrous-core\src\filters.rs` | 231 | AudioFilter, same_instance, label, defaults, VideoFilter, Filter, new, AudioFilters, VideoFilters |
| `crates\ferrous-core\src\source_id.rs` | 162 | DisplayId, is_empty, describe, WindowId |
| `crates\ferrous-core\src\paths.rs` | 154 | config_dir, write_atomic, default_recording_dir |
| `crates\ferrous-core\src\lib.rs` | 23 | Shared types for Ferrous: video frames, the scene model and user settings. |

## ferrous-encode

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-encode\src\probe.rs` | 605 | ProbeResult, is_absent, failed_reason, AudioSupport, parse_encoder_list, probe, Fingerprint, of, display, ProbeHandle, +7 more |
| `crates\ferrous-encode\src\args.rs` | 541 | encoder_pix_fmt, hw_upload, video_args, audio_args, split_custom |
| `crates\ferrous-encode\src\autoconfig.rs` | 291 | Goal, Inputs, Recommendation, pick_encoder, recommend, apply |
| `crates\ferrous-encode\src\presets.rs` | 254 | Level, label, blurb, encoder_settings, builtin, summary, matches |
| `crates\ferrous-encode\src\catalog.rs` | 179 | Codec, label, Vendor, is_hardware, EncoderInfo, display_name, find, preset_number |
| `crates\ferrous-encode\src\ffmpeg.rs` | 59 | locate, command, version |
| `crates\ferrous-encode\src\lib.rs` | 17 | Encoders: what exists, what works on this machine, and how to configure it. |

## ferrous-engine

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-engine\src\lib.rs` | 13296 | SourcePerf, LinkReceiverQuality, LinkReceiverState, LinkQualityError, LinkQualitySource, LinkReceivers, LinkSenderStats, PreviewConfig, SharedPreviewConfig, SharedPreviewSupport, +117 more |
| `crates\ferrous-engine\src\tests\scene.rs` | 2149 | Scene engine tests. |
| `crates\ferrous-engine\src\composition.rs` | 1696 | ActiveTransition, WipeMaps, StingerClip, FilterJob, run_filters, NestWarnings, blend_transition_cpu, SceneLayers, whole_canvas, draws_in_place, +25 more |
| `crates\ferrous-engine\src\sources.rs` | 836 | notice_sink, SourceEnv, auto_browser_native, transform_for_frame, shown_scale, auto_capture_sizes, start_config_source, resolve_link_receiver, link_receiver_quality_of, publish_link_receiver, +9 more |
| `crates\ferrous-engine\src\tests\output.rs` | 824 | Output engine tests. |
| `crates\ferrous-engine\src\logging.rs` | 763 | log_dir, log_path, init, scrub |
| `crates\ferrous-engine\src\tests\preview.rs` | 689 | Preview engine tests. |
| `crates\ferrous-engine\src\tests\link.rs` | 657 | Link engine tests. |
| `crates\ferrous-engine\src\links.rs` | 623 | ActiveLink, link_fps, link_sender_config, apply_link_settings, sync_links, spawn_link_restart, LinkEncoderFailures, note, given_up, note_dead_link_encoders, +3 more |
| `crates\ferrous-engine\src\tests\encoder.rs` | 564 | Encoder engine tests. |
| `crates\ferrous-engine\src\studio.rs` | 527 | forced_available, StudioError, StudioChange, TakePlan, StudioState, program_index, enabled, preview, index_in, enable, +6 more |
| `crates\ferrous-engine\src\tests\capture.rs` | 416 | Capture engine tests. |
| `crates\ferrous-engine\src\perf.rs` | 371 | PerfLog, new, ui, nv12_consumers, pipeline, main_canvas, gpu_passes, gpu_segments, frame |
| `crates\ferrous-engine\src\tests\settings.rs` | 357 | Settings engine tests. |
| `crates\ferrous-engine\src\transition.rs` | 154 | duration_frames, progress, kind_name, TransitionStatus |
| `crates\ferrous-engine\src\tests\misc.rs` | 58 | Misc engine tests. |
| `crates\ferrous-engine\src\tests\mod.rs` | 18 | Engine tests, grouped by subject. |

## ferrous-link

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-link\src\receiver.rs` | 7527 | AudioSink, LinkSession, ReceiverStats, set_timing_enabled, timing_enabled, quality_snapshot, reset_quality, begin_quality, session_state, is_live, +62 more |
| `crates\ferrous-link\src\sender.rs` | 4272 | SenderConfig, ApplyField, ApplyReport, needs_rebuild, is_noop, summary, log, diff_config, adaptive_quality_floor, SocketSample, +32 more |
| `crates\ferrous-link\src\codec.rs` | 1520 | header, frame_bytes, nv12_bytes, parse_header, scale, JpegEncoder, new, with_chroma, scratch_bytes, fresh_scratch, +14 more |
| `crates\ferrous-link\src\mfdec.rs` | 1223 | MfDecoder, Published, new |
| `crates\ferrous-link\src\protocol.rs` | 840 | CodecKind, Hello, record_keys, Cipher, new, seal, open, tune_socket, socket_buffers, MessageWriter, +13 more |
| `crates\ferrous-link\src\quality.rs` | 644 | LinkQuality, summary, QualityWindow, set_frame_rate, reset, record_arrival, record_presented, record_decode, snapshot |
| `crates\ferrous-link\src\gpu_path.rs` | 493 | GpuPathStatus, GpuPath, new, set_device, wants_gpu, rebuild_wanted, published, in_memory, slot_busy, failed, +8 more |
| `crates\ferrous-link\src\native.rs` | 367 | Decoded, PictureDecoder, NativeDecoder, start, write_at, run |
| `crates\ferrous-link\src\gpu_ring.rs` | 353 | slots, set_slots_for_measurement, Ring, adapter_luid, new, size, acquire, slot_texture, slot_rtv, publish, +1 more |
| `crates\ferrous-link\src\discovery.rs` | 352 | Announcement, computer_name, names_match, address, local_addresses, announce, last_known_address, discovered, start_listening |
| `crates\ferrous-link\src\tsdemux.rs` | 347 | VideoCodec, AccessUnit, Demuxer, new, push |
| `crates\ferrous-link\src\timing.rs` | 284 | Clock, new, now_us, FrameStamp, LatencySummary, LatencyWindow, record, percentiles, summary, avg_us, +2 more |
| `crates\ferrous-link\src\pake.rs` | 159 | SenderState, ReceiverState, Output, verify_peer, start_sender, start_receiver, finish_sender, finish_receiver |
| `crates\ferrous-link\src\ts.rs` | 152 | Packet, Scanner, feed |
| `crates\ferrous-link\src\lib.rs` | 106 | set_gpu_frames, gpu_frames_wanted, default_adapter_luid, gpu_frames |
| `crates\ferrous-link\src\fuzz.rs` | 50 | read_raw, hello, announcement, cipher_open, codec_header, pake |

## ferrous-loudness-ffi

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-loudness-ffi\src\tests.rs` | 823 | Loudness FFI tests: loudness measurement and normalization. |
| `crates\ferrous-loudness-ffi\src\analyzer.rs` | 375 | channel_weights, lufs, energy_of, Analyzer, Measurement, to_json, PushError, new, sample_rate, channels, +9 more |
| `crates\ferrous-loudness-ffi\src\lib.rs` | 292 | FerrousLoudness |
| `crates\ferrous-loudness-ffi\src\dsp.rs` | 232 | Biquad, new, process, gain_at, shelf, highpass, KWeight, interpolator, TruePeak, push, +1 more |
| `crates\ferrous-loudness-ffi\src\error.rs` | 112 | FerrousLoudnessCode, set_last_error, last_error_message, fail, guard, guard_value |
| `crates\ferrous-loudness-ffi\src\strings.rs` | 31 | UTF-8 `char*` helpers. |

## ferrous-matte

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-matte\src\lib.rs` | 128 | Segmenter, new, segment |

## ferrous-mf-encode

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-mf-encode\src\interop.rs` | 872 | Picture, Runtime, start, Backend, MftSession, open, open_on, name, device, request_idr, +5 more |
| `crates\ferrous-mf-encode\src\probe.rs` | 278 | Adapter, is_nvidia, EncoderMft, Report, preferred_adapter, probe, list_adapters, list_hardware_encoders, friendly_name |
| `crates\ferrous-mf-encode\src\check.rs` | 271 | test_picture, Outcome, encode, faults, run |
| `crates\ferrous-mf-encode\src\worker.rs` | 224 | Encoder, open, name, device, submit, request_idr, stop |
| `crates\ferrous-mf-encode\src\lib.rs` | 158 | Codec, Rate, Config, Sink, Packet, OwnedPacket, as_packet, pts_frames_to_100ns, pts_100ns_to_frames, has_parameter_sets, +1 more |
| `crates\ferrous-mf-encode\src\error.rs` | 96 | ErrorClass, as_str, Error, class, windows, Result |

## ferrous-nvenc

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-nvenc\src\sys.rs` | 9854 | __BindgenBitfieldUnit, get_bit, set_bit, get, set, set_const, _GUID, GUID, NV_ENC_INPUT_PTR, NV_ENC_OUTPUT_PTR, +473 more |
| `crates\ferrous-nvenc\src\encoder.rs` | 2284 | GpuEncoder, new_on_ring, ring, slot_resources, ready_fence, is_alive, wait_open, begin, submitted, feed, +5 more |
| `crates\ferrous-nvenc\src\share.rs` | 1882 | ConfigHash, of, SessionControl, GroupMeta, OverflowPolicy, AttachOptions, AttachError, OwnedPacket, data, data_arc, +35 more |
| `crates\ferrous-nvenc\src\lib.rs` | 1812 | Codec, guid, Rate, Config, recording_defaults, live_defaults, replay_defaults, replay_defaults_for_segment, effective_bframes, lookahead_depth, +32 more |
| `crates\ferrous-nvenc\src\fabric.rs` | 1603 | ConversionFormat, ColourSpace, ConversionKey, Pending, Cursor, reach, finish, Conversions, key, group_id, +23 more |
| `crates\ferrous-nvenc\src\session.rs` | 1408 | GroupOptions, SessionGroup, new_on_ring, ring, config, config_hash, attach_consumer, attach, wait_ready, consumer_count, +10 more |
| `crates\ferrous-nvenc\src\settle.rs` | 523 | Level, Source, context, done, after |
| `crates\ferrous-nvenc\src\priority.rs` | 34 | go_first, apply |

## ferrous-obs

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-obs\src\lib.rs` | 707 | host_path, obs_dir, obs_dir_candidates, find_obs_dir, user_plugins_root, UserPluginDirs, user_plugin_dirs, RequestTimeout, Host, AudioSink, +19 more |
| `crates\ferrous-obs\src\types.rs` | 535 | HostState, as_str, Reason, SourceType, Scan, not_found, error, ready, Snapshot, normalise, +8 more |
| `crates\ferrous-obs\src\protocol.rs` | 255 | Command_, Reply, TypeInfo, Property, PropertyKind, MediaHeader, to_bytes, parse |
| `crates\ferrous-obs\src\settings.rs` | 139 | merge_settings, parse_settings |

## ferrous-output

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-output\src\lib.rs` | 5197 | AudioChunk, AudioFeed, new, Target, OutputConfig, tracks, tracks_from_mask, stream_muxer, stream_url, recording_path, +46 more |
| `crates\ferrous-output\src\join.rs` | 1057 | JoinError, JoinOutcome, vertical_segments, joined_vertical_path, join_vertical_segments, recording_segments, joined_recording_path, join_recording_segments |
| `crates\ferrous-output\src\stats.rs` | 1019 | FailureClass, as_str, OutputFailure, OutputStats, set_secrets, scrub, bitrate_kbps, muxer_bytes, record_video_pts, record_video_span, +26 more |
| `crates\ferrous-output\src\es_mux.rs` | 988 | EsKind, from_format, ffmpeg_format, EsMux, new, frame, next |
| `crates\ferrous-output\src\convert.rs` | 849 | YuvLayout, ffmpeg_pix_fmt, frame_bytes, Converter, new, output_size, input_size, ready_made, output_bytes, convert |
| `crates\ferrous-output\src\lifecycle.rs` | 730 | OutputPhase, as_str, is_terminal, StopStatus, phase, StopOutcome, StopReport, is_ok, outcome, has_gaps, +22 more |
| `crates\ferrous-output\src\recovery.rs` | 306 | recovery_delay, recovered_recording_path, is_recoverable, replay_generation_dir |
| `crates\ferrous-output\src\keyframe.rs` | 178 | KeyframeControl, KeyframeOutcome, KeyframeSlot, new, set, request |

## ferrous-plugin-api

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-plugin-api\src\lib.rs` | 77 | FerrousFrame, CreateFn, DestroyFn, VideoSizeFn, VideoRenderFn, AudioProcessFn, FerrousPluginDesc, FerrousPluginModule, ModuleFn |

## ferrous-plugins

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-plugins\src\lib.rs` | 909 | Kind, LoadedPlugin, default_dirs, is_library, library_files, load_library, publish, publish_cached, forget_file, try_instance, +14 more |
| `crates\ferrous-plugins\src\discovery.rs` | 302 | ProblemSink, Report, evidence_line, Discovery, new, dirs, cache_path, start, run, wait, +4 more |
| `crates\ferrous-plugins\src\cache.rs` | 246 | default_path, Stamp, of, CachedPlugin, Cache, load, get, put, forget, retain_under, +2 more |

## ferrous-remote

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-remote\src\lib.rs` | 1135 | TlsConfig, Reply, RemoteCall, auth_response, RemoteServer, start, start_on, start_on_with_tls, port, is_tls, +2 more |

## ferrous-render

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-render\src\gpu.rs` | 8480 | CanvasTarget, index, as_str, MultiviewTile, PipelineCounters, nv12_filter_name, add_work, accumulate, since, summary, +48 more |
| `crates\ferrous-render\src\lib.rs` | 4637 | Composed, Renderer, Backend, new, new_with_handoff, device_handoff, device_serial, new_sharing, compose, is_gpu, +100 more |
| `crates\ferrous-render\src\gpu\shared_preview_tests.rs` | 3030 | Shared preview GPU tests: compose a known pattern, read it back on a second |
| `crates\ferrous-render\src\gpu\tests\compose.rs` | 1580 | Rng, below |
| `crates\ferrous-render\src\shared.rs` | 1269 | SharedPreviewFormat, code, wgpu, bytes_per_pixel, label, SharedPreviewLifetime, acquire, consumer_acquire, consumer_release, consumers, +22 more |
| `crates\ferrous-render\src\gpu\tests\prefix_damage.rs` | 1225 | GPU prefix damage tests. |
| `crates\ferrous-render\src\gpu\tests\scaling.rs` | 1189 | GPU scaling tests. |
| `crates\ferrous-render\src\filters.rs` | 1045 | Lut3d, parse, load, size, entries, chroma_key, color_correction, scroll, apply_lut, GpuFilter, +11 more |
| `crates\ferrous-render\src\gpufx.rs` | 866 | Fx, new, set_fusion, vram_bytes, begin_frame, draws, kept_target, run, finish_frame, take_counts |
| `crates\ferrous-render\src\health.rs` | 784 | LossKind, LossReport, DeviceHealth, new, note_suppressed, suppressed, id, is_lost, expect_forced, record, +21 more |
| `crates\ferrous-render\src\gpu\tests\filters.rs` | 771 | GPU filter tests. |
| `crates\ferrous-render\src\gpu\tests\pipeline.rs` | 749 | GPU pipeline tests. |
| `crates\ferrous-render\src\transitions.rs` | 704 | ease, apply, Matte, split_matte, matte_mix, luma_mix, Cache, find, luma_map, luma_map_versioned, +1 more |
| `crates\ferrous-render\src\gpu\tests\encoder.rs` | 568 | GPU encoder tests. |
| `crates\ferrous-render\src\gpu\encoders.rs` | 564 | set_encode_pts, add_encoder, encoders_tick, retain_live_encoder_groups, force_link_keyframes, encoder_skipped, encoder_count, encoder_session_count, feed_encoders, poll_encoder_stats |
| `crates\ferrous-render\src\gpu\aside.rs` | 419 | AsideKind, AsideSize, AsidePixels, Asides, uses, compose_aside, take_asides, keep_asides |
| `crates\ferrous-render\src\gpu\multiview.rs` | 384 | enable_multiview_sheet, disable_multiview_sheet, multiview_sheet_size, multiview_sheet, window_multiview_sheet, multiview_sheet_held, multiview_sheet_consumers, multiview_sheet_vram, last_multiview_sheet_gpu_ms, multiview_sheet_drawn, +1 more |
| `crates\ferrous-render\src\gpu\perf.rs` | 329 | set_timestamp_collection, timestamp_collection, timestamps_on, segment_mark, main_pass_timestamps, last_gpu_ms, take_perf_ms, take_perf_total_ms, take_perf_segments_ms, take_preview_perf_ms, +6 more |
| `crates\ferrous-render\src\gpu\tests\mod.rs` | 286 | GPU compositor tests, grouped by subject. |
| `crates\ferrous-render\src\overrides.rs` | 265 | TransformOverrides, new, generation, is_empty, len, get, set, remove, clear, prune |
| `crates\ferrous-render\src\share.rs` | 250 | PictureStore, new, for_another, wrote, forget, uploaded, begin_frame, filtered, make_filtered, end_frame, +2 more |
| `crates\ferrous-render\src\matte.rs` | 237 | Mask, MatteWorker, start, submit, mask, error, apply_mask |
| `crates\ferrous-render\src\gpu\timing.rs` | 229 | SideTiming, new, take_ms, Timing, Timings, read |
| `crates\ferrous-render\src\gpu\shared.rs` | 206 | shared_preview_supported, enable_shared_target, enable_shared_target_for, disable_shared_target, disable_shared_preview, enable_shared_preview, set_shared_preview_live, set_shared_target_live, shared_target_live, shared_preview_live, +6 more |
| `crates\ferrous-render\src\usage.rs` | 126 | ProcessUsage, vram_mb, since, process_usage |
| `crates\ferrous-render\src\gpu\jfif_full_chroma_tests.rs` | 125 | JFIF full chroma tests. |
| `crates\ferrous-render\src\gpu\nv12.rs` | 97 | set_nv12_jfif, set_nv12_chroma, nv12_jfif, nv12_full_chroma, set_nv12_size, set_nv12_filter, nv12_kind, nv12_size |
| `crates\ferrous-render\src\gpu\preview.rs` | 83 | set_preview_width, take_preview, window_preview, has_preview_width, preview_size, ensure_preview_pass |

## ferrous-sysmon

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-sysmon\src\lib.rs` | 709 | ProcStats, Snapshot, SystemMonitor, start, start_paused, snapshot, set_active, is_active, set_watched, set_disk_path, +5 more |
| `crates\ferrous-sysmon\src\gpu_win.rs` | 242 | GpuSample, GpuCounters, new, sample |
| `crates\ferrous-sysmon\src\nvml.rs` | 195 | Nvml, new, percent, encoder_percent, clock, describe, encoder_session_pids |

## ferrous-tiktok

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-tiktok\src\live\panel\view.rs` | 2864 | View, like, gift, Act, draw, repost_ui, Rows, row |
| `crates\ferrous-tiktok\src\live\panel.rs` | 2091 | ChatSettings, Tab, Portrait, new, of, LiveChat, is_connected, is_watching, is_live, connect, +3 more |
| `crates\ferrous-tiktok\src\service\session.rs` | 1436 | DockSettings, used_title, DockConfig, AccountState, is_ready, username, needs_sign_in, LiveStatus, ChatStatus, ChatStats, +26 more |
| `crates\ferrous-tiktok\src\dock.rs` | 1151 | TikTokDock, new, tiktok_enabled, is_ready, username, is_live, is_starting, needs_sign_in, request_start, cancel_start, +7 more |
| `crates\ferrous-tiktok\src\live\conn.rs` | 696 | LiveRoom, connect, drain |
| `crates\ferrous-tiktok\src\live\panel\workflow.rs` | 564 | Anchor, Workflow, MessageAction, username, spotlight_duration, resume_feed, reset_feed_position, clear_celebrations, message_action, undo_question, +2 more |
| `crates\ferrous-tiktok\src\live\panel\paint.rs` | 326 | Spring, Motion, go, now, lerp, wash, banner, gem, texture, gift_picture, +3 more |
| `crates\ferrous-tiktok\src\look.rs` | 290 | Icon, Look, text, strong, numbers, icon, line, mix, Button, raise, +6 more |
| `crates\ferrous-tiktok\src\live\panel\menu.rs` | 264 | frame, style, message_menu, menu_ui |
| `crates\ferrous-tiktok\src\live\panel\roll.rs` | 254 | Roll, set, tick, width, paint |
| `crates\ferrous-tiktok\src\live\panel\review.rs` | 234 | Opt-in visual fixture: renders the actual egui meshes without a TikTok connection or GPU. |
| `crates\ferrous-tiktok\src\api.rs` | 215 | AccountInfo, User, ApplicationStatus, Category, other, StartRequest, LiveSession, StreamlabsClient, new, with_base |
| `crates\ferrous-tiktok\src\service.rs` | 211 | RtmpHost, RtmpCredentials, LiveParams, TikTokLive, new, with_session_file, is_live |
| `crates\ferrous-tiktok\src\live\event.rs` | 193 | Viewer, display, GiftInfo, Event, decode |
| `crates\ferrous-tiktok\src\auth.rs` | 187 | LoginFlow, pkce_challenge |
| `crates\ferrous-tiktok\src\live\proto.rs` | 169 | PushFrame, Heartbeat, EnterRoom, Response, Envelope, User, Identity, Chat, Like, Image, +6 more |
| `crates\ferrous-tiktok\src\store.rs` | 69 | TokenStore, MemoryStore, KeyringStore, new |
| `crates\ferrous-tiktok\src\error.rs` | 43 | Error, Result |
| `crates\ferrous-tiktok\src\lib.rs` | 38 | TikTok LIVE stream keys for Ferrous Studio, via the Streamlabs API. |
| `crates\ferrous-tiktok\src\live\mod.rs` | 18 | TikTok LIVE room events (chat, gifts, likes, follows, viewers) for the TikTok dock. |

## ferrous-update-ffi

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-update-ffi\src\tests.rs` | 1263 | Update FFI tests: signature verification and update package handling. |
| `crates\ferrous-update-ffi\src\lib.rs` | 442 | `ferrous-update-ffi`: release integrity for the updater. |
| `crates\ferrous-update-ffi\src\tooling.rs` | 352 | ToolError, signature_path_for, new_key, sign_manifest, verify_manifest |
| `crates\ferrous-update-ffi\src\manifest.rs` | 280 | Manifest, Asset, valid_timestamp, parse |
| `crates\ferrous-update-ffi\src\io.rs` | 147 | Fail, new, read_bounded, hex, sha256_hex, hash_file |
| `crates\ferrous-update-ffi\src\bin\ferrous-update-tool.rs` | 135 | `ferrous-update-tool`: the offline signing helper behind `tools/update-manifest.ps1`. |
| `crates\ferrous-update-ffi\src\error.rs` | 125 | FerrousUpdateCode, set_last_error, last_error_message, fail, guard, guard_value |
| `crates\ferrous-update-ffi\src\verify.rs` | 115 | parse_key, key_id, parse_signature, Verified, verify_files |
| `crates\ferrous-update-ffi\src\check.rs` | 103 | Target, host, evaluate |
| `crates\ferrous-update-ffi\src\strings.rs` | 59 | UTF-8 `char*` helpers. |

## ferrous-vcam

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vcam\src\lib.rs` | 323 | Header, Region, header, init, is_valid, write, read, idle_frame, now_ms, Producer, +5 more |
| `crates\ferrous-vcam\src\win.rs` | 183 | Mapping, open, create, Camera, start, stop, installed, install, uninstall |

## ferrous-vcam-source

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vcam-source\src\source.rs` | 1013 | Virtual camera source: exposes the composed output as a webcam device. |
| `crates\ferrous-vcam-source\src\lib.rs` | 20 | Ferrous Virtual Camera: a Media Foundation camera source. |

## ferrous-vst3

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vst3\src\lib.rs` | 1415 | default_search_paths, find_bundles, module_binary, ClassInfo, Module, load, classes, scan, tuid_hex, hex_tuid, +13 more |
| `crates\ferrous-vst3\src\cache.rs` | 552 | default_path, Stamp, of_file, of_bundle, Cache, load, get, put, forget, retain_under, +5 more |
| `crates\ferrous-vst3\src\scan.rs` | 273 | ScanOptions, with_cache_path, cache_path, ScanProgress, ScanIssue, ScanReport, evidence_line, scan_dirs, scan_dirs_simple |
| `crates\ferrous-vst3\src\editor.rs` | 210 | EditorHandle, is_open, focus, close, open |
