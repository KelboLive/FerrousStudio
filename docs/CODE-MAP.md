# Code map

Generated from the current tree; one row per source file, with its size and the public items that
define it. Use this to find the right file before grepping the whole repository - reading large
files is the most expensive thing a task can do.

**Total .rs files:** 289
**Total lines:** 239,158

## app

| file | lines | what it holds |
|---|---:|---|
| `app\src\docks.rs` | 4667 | History, Smooth, RefreshGate, StatsData, StatsInput, PerfState, PerfRow, MultiviewDock, MultiviewSheetTexture, MultiviewView, +31 more |
| `app\src\settings_diff.rs` | 3418 | FieldValue, Change, Baseline, CachedDiff, Summary, Field, Hit, SearchResults, Section, Cost, +27 more |
| `app\src\mixer.rs` | 3302 | Strip, MeterWake, FaderResponse, LoudnessTarget, LoudnessVerdict, StripLayout, StripState, StripResponse, MeterMode, LoudnessPreset, +46 more |
| `app\src\app\mod.rs` | 2828 | FerrousApp, new, poll_hotkeys, perform |
| `app\src\app\preview.rs` | 2153 | - |
| `app\src\app\sources.rs` | 1960 | - |
| `app\src\helper.rs` | 1912 | Advice, EngineStatus, SourceState, Severity, SettingsTab, Fix, Reply, label, color, key, +10 more |
| `app\src\preflight.rs` | 1909 | Check, ItemInfo, Inputs, Probe, Job, Destination, LiveHost, Kind, Severity, Fix, +28 more |
| `app\src\settings_ui\mod.rs` | 1793 | SettingsWindow, ProbeState, SettingsAction, start_probe, new, open_with, rebase_baseline, open_at, open_at_setting, show, +2 more |
| `app\src\canvas_handles.rs` | 1629 | HandleHit, HandleDrag, HandleKind, HandleMode, index, fraction, is_corner, is_rotate, edges_collapsed, box_rect, +24 more |
| `app\src\layout.rs` | 1535 | Layout, TabPainter, Dock, Preset, id, title, is_canvas, is_tall, label, build, +26 more |
| `app\src\eric.rs` | 1330 | Prefs, Face, Pose, Eric, Mood, Eyes, Mouth, Light, React, from_settings, +12 more |
| `app\src\app\dialogs.rs` | 1241 | - |
| `app\src\kit.rs` | 1159 | Unit, card, heading, one_line, note, trouble, label, pair, field, form_menu, +24 more |
| `app\src\tray.rs` | 1159 | ShellApp, new |
| `app\src\update.rs` | 1119 | Release, Outcome, Checker, Verification, start, check_now, poll |
| `app\src\setup.rs` | 1061 | Setup, Around, Platform, Outcome, new, show |
| `app\src\app\controls.rs` | 994 | - |
| `app\src\theme.rs` | 969 | Palette, high_contrast, patterns, calm, fade_time, system_calm, sync_access, set, bg, panel, +69 more |
| `app\src\app\canvas_edit.rs` | 935 | screen, new, lit, enabled |
| `app\src\canvas_drag.rs` | 892 | SnapTarget, SnapSet, Guide, SnapResult, DragDelta, DragState, Axis, GuideKind, CanvasKind, canvas_threshold, +16 more |
| `app\src\filters_ui.rs` | 865 | editor, audio_filters |
| `app\src\docks\view.rs` | 795 | - |
| `app\src\settings_ui\capability.rs` | 753 | recommended_diff_rows, recommended_summary, reset_changes, reset_to_recommended, reset_enabled, reset_hover, canvas_verdicts, capability_rows |
| `app\src\settings_ui\pages\hotkeys.rs` | 736 | - |
| `app\src\history.rs` | 729 | History, new, reset, note_faders, faders, undo_label, redo_label, due, observe, can_undo, +7 more |
| `app\src\settings_ui\a11y.rs` | 656 | - |
| `app\src\app\mixer_dock.rs` | 614 | - |
| `app\src\app\selection.rs` | 577 | - |
| `app\src\app\dock.rs` | 562 | - |
| `app\src\presets_ui.rs` | 541 | PresetsUi, quick_row, show |
| `app\src\app\properties.rs` | 541 | - |
| `app\src\titlebar.rs` | 539 | Zones, Button, Part, part, wanted, buttons, publish, clear, set_zones, pointer, +1 more |
| `app\src\add_source.rs` | 532 | Existing, State, Catalog, Kind, Outcome, title, has_picture, key, of, looking_at, +2 more |
| `app\src\widgets.rs` | 522 | Toolbar, fmt_duration, dock_title, toolbar, header_toolbar, header_fits, icon, section_title, focus_stroke, action_button_with, +3 more |
| `app\src\app\soundboard.rs` | 508 | - |
| `app\src\presets.rs` | 490 | Preset, applied, warning, all, find |
| `app\src\app\scenes.rs` | 482 | - |
| `app\src\settings_ui\home.rs` | 478 | - |
| `app\src\obs_import.rs` | 468 | Wizard, Outcome, Done, open, finish, ui |
| `app\src\settings_ui\rows.rs` | 455 | - |
| `app\src\remote.rs` | 449 | Remote, start, handle_remote |
| `app\src\app\shell_widgets.rs` | 432 | - |
| `app\src\settings_ui\pages\stream.rs` | 430 | - |
| `app\src\main.rs` | 426 | - |
| `app\src\settings_ui\pending.rs` | 426 | - |
| `app\src\app\status.rs` | 425 | - |
| `app\src\app\transitions.rs` | 405 | - |
| `app\src\app\live_bar.rs` | 402 | - |
| `app\src\palette.rs` | 376 | Item, Palette, Cmd, new, toggle, show, score, search |
| `app\src\vst3_ui.rs` | 370 | search_paths, start_scan, add_menu, filter_body |
| `app\src\sheet.rs` | 367 | Head, Tile, frame, modal, window, title_row, act, guide, tile, big_tile, +3 more |
| `app\src\report.rs` | 366 | State, ReportAction, open, saved_path, set_saved, set_error, report_problem, report_problem_window, bundle_dir, bundle_name, +4 more |
| `app\src\app\frame.rs` | 356 | - |
| `app\src\obs_ui.rs` | 340 | types, properties |
| `app\src\quips.rs` | 339 | line |
| `app\src\webdock.rs` | 337 | WebFrame, WebDocks, covered, is_sign_in_popup, open_external, normalize_url, error, reload, sync |
| `app\src\gpu_probe.rs` | 336 | UiGpuProbe, new, set_collecting, take_sample, paint |
| `app\src\settings_ui\pages\video.rs` | 330 | - |
| `app\src\app\source_rows.rs` | 324 | - |
| `app\src\settings_ui\widgets.rs` | 323 | - |
| `app\src\settings_ui\encoder.rs` | 318 | preset_after_switch, preset_row_hover, encoder_editor |
| `app\src\app\transform_win.rs` | 317 | - |
| `app\src\diagnostics.rs` | 313 | Inputs, save |
| `app\src\app\menus.rs` | 308 | - |
| `app\src\tiktok.rs` | 306 | TikTok, saved_enabled, new, enabled, request_start, cancel_start, poll_start, watch_stream, live_since, persist, +4 more |
| `app\src\settings_ui\output.rs` | 296 | - |
| `app\src\app\mixer.rs` | 295 | - |
| `app\src\app\canvas_switch.rs` | 292 | SwitchWidths, fit, fit_header |
| `app\src\settings_ui\pages\appearance.rs` | 289 | - |
| `app\src\settings_ui\pages\record.rs` | 285 | - |
| `app\src\settings_ui\tabs.rs` | 284 | index |
| `app\src\app\multiview.rs` | 280 | - |
| `app\src\crash.rs` | 253 | rotate_log, install_panic_hook, install_native_crash_log |
| `app\src\settings_ui\pages\link.rs` | 243 | - |
| `app\src\clipboard_image.rs` | 240 | Image, new, paste_image_as_source, clipboard_dir, clipboard_name, clipboard_path, source_name, ImageClipboard |
| `app\src\app\commands.rs` | 239 | - |
| `app\src\settings_ui\controls.rs` | 237 | - |
| `app\src\settings_ui\rail.rs` | 234 | - |
| `app\src\settings_ui\pages\advanced.rs` | 208 | - |
| `app\src\app\wgpu_bridge.rs` | 190 | - |
| `app\src\help.rs` | 188 | Progress, TourEvent, tour, troubleshooting |
| `app\src\icons.rs` | 187 | glyph, paint, tile, lead_gutter, lead_pad, lead_tile, wash_tile, hue_of, entry, entry_in, +1 more |
| `app\src\settings_ui\search.rs` | 184 | - |
| `app\src\wizard.rs` | 178 | Wizard, Outcome, new, show |
| `app\src\app\eric_shell.rs` | 170 | - |
| `app\src\fonts.rs` | 169 | definitions, install, family, font |
| `app\src\app\library.rs` | 160 | - |
| `app\src\settings_ui\pages\audio.rs` | 145 | - |
| `app\src\app\webdocks.rs` | 139 | - |
| `app\src\covered.rs` | 134 | covered, watch |
| `app\src\job.rs` | 127 | install_kill_on_exit |
| `app\src\icon_table.rs` | 125 | Icon |
| `app\src\app\edit_history.rs` | 122 | - |
| `app\src\hotkeys.rs` | 121 | Hotkeys, parse, new, sync, poll_with_release, status |
| `app\src\app\hooks.rs` | 119 | - |
| `app\src\starter_sounds.rs` | 116 | seed_once |
| `app\src\startup.rs` | 113 | init, enabled, window_shown, app_ready, begin_frame, end_frame |
| `app\src\app\toasts.rs` | 112 | - |
| `app\src\starter_stingers.rs` | 109 | StarterStinger, is_playing_from, use_in |
| `app\src\app\remote_tick.rs` | 104 | - |
| `app\src\app\tiktok_tick.rs` | 75 | - |
| `app\src\app\scene_save.rs` | 71 | - |
| `app\src\app\audio_devices.rs` | 54 | - |
| `app\src\brand.rs` | 36 | window_icon, logo_texture |
| `app\src\settings_ui\pages\mod.rs` | 12 | - |

## ferrous-audio

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-audio\src\lib.rs` | 4970 | AtomicF32, MasterLimiter, LevelTap, Levels, AudioChannel, DelayLine, SelectedDevices, DeviceEnumeration, DeviceSlotState, DeviceNotice, +66 more |
| `crates\ferrous-audio\src\loudness.rs` | 966 | LoudnessSnapshot, Loudness, slot |
| `crates\ferrous-audio\src\soundboard.rs` | 701 | SoundboardEngine, start, play, release, stop_all, set_ducking, playing |
| `crates\ferrous-audio\src\filters.rs` | 444 | FilterChain, config, set, vst3_mut, process |
| `crates\ferrous-audio\src\device_watch.rs` | 164 | - |
| `crates\ferrous-audio\src\goxlr.rs` | 137 | GoxlrChannel, GoxlrDevice, detect, build_channels |
| `crates\ferrous-audio\src\resample.rs` | 83 | LinearResampler, new, process |

## ferrous-bench

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-bench\src\autotune.rs` | 1676 | AutotuneConfig, CandidateResult, Choice, Skipped, HostInfo, AutotuneResult, Cancelled, TuneSource, Status, Progress, +8 more |
| `crates\ferrous-bench\src\compare.rs` | 502 | Spec, Trial, TrialResult, Picks, Source, Event, speed, realtime, quality, noticeable, +11 more |
| `crates\ferrous-bench\src\lib.rs` | 458 | EncoderResult, BenchReport, Recommendation, realtime, parse_speed, bench_encoder, bench_compositor, bench_upload, recommend |
| `crates\ferrous-bench\src\ingest.rs` | 369 | Ingest, IngestResult, parse_twitch, fetch_twitch, youtube, host_port, measure_rtt, rank, score, sort, +3 more |

## ferrous-capture

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-capture\src\browser.rs` | 3971 | BrowserSource, CaptureSize, find_browser, set, get, start, start_auto, on_canvas |
| `crates\ferrous-capture\src\wgc.rs` | 3398 | CloseReport, OpenReport, WgcSource, GameSource, close_report, open_report, monitor, window, new, list_monitors, +2 more |
| `crates\ferrous-capture\src\dxgi.rs` | 2133 | PointerUpdate, DxgiDisplaySource, last_pointer, latest_cursor, monitor |
| `crates\ferrous-capture\src\mfmedia.rs` | 1406 | MfMediaSource, start |
| `crates\ferrous-capture\src\mfcam.rs` | 1293 | MfCamSource, start, list_cameras, friendly_name_of_path |
| `crates\ferrous-capture\src\ffsource.rs` | 1159 | FfmpegSource, Input, input_args, parse_output_size, start, list_video_devices, list_audio_devices, parse_dshow_devices |
| `crates\ferrous-capture\src\cursor.rs` | 1122 | CursorImage, CursorOverlay, CursorSource, new, poll |
| `crates\ferrous-capture\src\obs.rs` | 983 | ObsPluginSource, start, host |
| `crates\ferrous-capture\src\lib.rs` | 864 | LinkSource, PluginSource, SourceContext, MonitorInfo, WindowInfo, CameraInfo, DisplayTarget, SourceNotice, quality, reset_quality, +18 more |
| `crates\ferrous-capture\src\gpu_convert.rs` | 766 | - |
| `crates\ferrous-capture\src\webview_host.rs` | 684 | WebViewHost, start, latest_gpu_frame, frame_serial, is_alive |
| `crates\ferrous-capture\src\hdr.rs` | 671 | ToneMapper, Turn, hdr_display, hdr_display_for, of, size, new, with_turn, run, run_into, +2 more |
| `crates\ferrous-capture\src\resolve.rs` | 543 | DisplayKey, WindowKey, Pick, pick_display, pick_window, pick_camera, pick_legacy_index |
| `crates\ferrous-capture\src\gpu_ring.rs` | 411 | - |
| `crates\ferrous-capture\src\pool.rs` | 390 | - |
| `crates\ferrous-capture\src\text.rs` | 372 | TextStyleConfig, TextSource, resolve_font, render_text, new |
| `crates\ferrous-capture\src\activity.rs` | 326 | SourceActivity, ActivityGate, new, set, matches, video, audio, resume_generation, wait_for_video |
| `crates\ferrous-capture\src\stuck.rs` | 267 | reap_stuck_captures, stuck_captures, stuck_capture_threads |
| `crates\ferrous-capture\src\basic.rs` | 263 | ColorSource, ImageSource, TestPatternSource, new, open, frame_at |
| `crates\ferrous-capture\src\appaudio.rs` | 247 | AppAudioSource, start, start_pid |
| `crates\ferrous-capture\src\screen.rs` | 92 | - |

## ferrous-core

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-core\src\settings.rs` | 3187 | EncoderSettings, PresetFamily, VideoSettings, StreamSettings, RecordSettings, AudioSettings, ExtraAudioInput, ReplaySettings, Hotkey, RecordingPreset, +59 more |
| `crates\ferrous-core\src\scene.rs` | 2674 | Transform, SceneItem, ItemTransition, PendingLayout, Scene, VerticalPlacement, Transition, SceneCollection, SourceConfig, TextAlign, +51 more |
| `crates\ferrous-core\src\groups.rs` | 1629 | GroupMap, GroupState, SceneWalk, of, compose, apply, unapply, has_groups, group_states, group_state, +16 more |
| `crates\ferrous-core\src\import_obs.rs` | 1105 | ImportReport, ObsInstall, import_file, import_json, detect, scan, apply_profile |
| `crates\ferrous-core\src\capability.rs` | 790 | Evidence, Capability, AdapterClass, EncoderClass, Tier, is_ok, reason, label, adapter_class, capability, +3 more |
| `crates\ferrous-core\src\cpu.rs` | 593 | Topology, CpuMode, describe, configure, software_worker_count, background_thread_priority |
| `crates\ferrous-core\src\frame.rs` | 467 | VideoFrame, Changes, SharedFrame, SharedFence, FramePool, since, new, solid, from_gpu, from_nv12, +13 more |
| `crates\ferrous-core\src\library.rs` | 281 | Active, Library, Kind, sanitize, open, default_root, profile_path, collection_path, profiles, collections, +9 more |
| `crates\ferrous-core\src\errors.rs` | 239 | DescriptiveError, ErrorCode, description, suggestion, new, with_context, with_suggestion, format, config_error, not_found_error, +11 more |
| `crates\ferrous-core\src\filters.rs` | 227 | Filter, AudioFilter, VideoFilter, same_instance, label, defaults, new, AudioFilters, VideoFilters |
| `crates\ferrous-core\src\source_id.rs` | 162 | DisplayId, WindowId, is_empty, describe |
| `crates\ferrous-core\src\paths.rs` | 154 | config_dir, write_atomic, default_recording_dir |
| `crates\ferrous-core\src\lib.rs` | 29 | - |

## ferrous-encode

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-encode\src\probe.rs` | 585 | ProbeResult, AudioSupport, Fingerprint, ProbeHandle, is_absent, failed_reason, parse_encoder_list, probe, of, display, +7 more |
| `crates\ferrous-encode\src\args.rs` | 541 | encoder_pix_fmt, hw_upload, video_args, audio_args, split_custom |
| `crates\ferrous-encode\src\autoconfig.rs` | 289 | Inputs, Recommendation, Goal, pick_encoder, recommend, apply |
| `crates\ferrous-encode\src\presets.rs` | 254 | Level, label, blurb, encoder_settings, builtin, summary, matches |
| `crates\ferrous-encode\src\catalog.rs` | 179 | EncoderInfo, Codec, Vendor, label, is_hardware, display_name, find, preset_number |
| `crates\ferrous-encode\src\ffmpeg.rs` | 58 | locate, command, version |
| `crates\ferrous-encode\src\lib.rs` | 17 | - |

## ferrous-engine

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-engine\src\lib.rs` | 13296 | SourcePerf, LinkReceiverQuality, LinkReceiverState, PreviewConfig, SharedPreviewConfig, SharedPreviewSupport, FilterPreview, FilterPreviewStatus, MultiviewTileRequest, MultiviewGrid, +115 more |
| `crates\ferrous-engine\src\tests\scene.rs` | 2149 | - |
| `crates\ferrous-engine\src\composition.rs` | 1696 | - |
| `crates\ferrous-engine\src\sources.rs` | 836 | - |
| `crates\ferrous-engine\src\tests\output.rs` | 774 | - |
| `crates\ferrous-engine\src\logging.rs` | 763 | log_dir, log_path, init, scrub |
| `crates\ferrous-engine\src\tests\preview.rs` | 689 | - |
| `crates\ferrous-engine\src\tests\link.rs` | 657 | - |
| `crates\ferrous-engine\src\links.rs` | 623 | - |
| `crates\ferrous-engine\src\tests\encoder.rs` | 564 | - |
| `crates\ferrous-engine\src\studio.rs` | 527 | TakePlan, StudioState, StudioError, StudioChange, forced_available, program_index, enabled, preview, index_in, enable, +6 more |
| `crates\ferrous-engine\src\tests\capture.rs` | 416 | - |
| `crates\ferrous-engine\src\perf.rs` | 371 | - |
| `crates\ferrous-engine\src\tests\settings.rs` | 357 | - |
| `crates\ferrous-engine\src\transition.rs` | 154 | TransitionStatus, duration_frames, progress, kind_name |
| `crates\ferrous-engine\src\tests\misc.rs` | 58 | - |
| `crates\ferrous-engine\src\tests\mod.rs` | 18 | - |

## ferrous-link

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-link\src\receiver.rs` | 7451 | ReceiverStats, LinkReceiver, HandshakeLimiter, HandshakeRefusal, LinkSession, set_timing_enabled, timing_enabled, quality_snapshot, reset_quality, session_state, +27 more |
| `crates\ferrous-link\src\sender.rs` | 4117 | SenderConfig, ApplyReport, SocketSample, SocketEstimate, QualityState, SenderCodec, SenderStats, LinkSender, ApplyField, Congestion, +29 more |
| `crates\ferrous-link\src\codec.rs` | 1520 | JpegEncoder, JpegDecoder, LosslessEncoder, LosslessDecoder, frame_bytes, nv12_bytes, parse_header, scale, new, with_chroma, +13 more |
| `crates\ferrous-link\src\mfdec.rs` | 1223 | MfDecoder, new |
| `crates\ferrous-link\src\protocol.rs` | 840 | Hello, Cipher, MessageWriter, CodecKind, record_keys, new, seal, open, tune_socket, socket_buffers, +13 more |
| `crates\ferrous-link\src\quality.rs` | 644 | LinkQuality, summary |
| `crates\ferrous-link\src\gpu_path.rs` | 493 | GpuPathStatus, force_copy_path, statuses |
| `crates\ferrous-link\src\native.rs` | 367 | NativeDecoder, Decoded, start, write_at, PictureDecoder |
| `crates\ferrous-link\src\gpu_ring.rs` | 353 | Ring, slots, set_slots_for_measurement, new, size, acquire, slot_texture, slot_rtv, publish, publish_current |
| `crates\ferrous-link\src\discovery.rs` | 352 | Announcement, computer_name, names_match, address, local_addresses, announce, last_known_address, discovered, start_listening |
| `crates\ferrous-link\src\tsdemux.rs` | 347 | AccessUnit, Demuxer, VideoCodec, new, push |
| `crates\ferrous-link\src\timing.rs` | 284 | LatencySummary |
| `crates\ferrous-link\src\pake.rs` | 159 | SenderState, ReceiverState, Output, verify_peer, start_sender, start_receiver, finish_sender, finish_receiver |
| `crates\ferrous-link\src\ts.rs` | 152 | Scanner, Packet, feed |
| `crates\ferrous-link\src\lib.rs` | 106 | set_gpu_frames, gpu_frames_wanted, default_adapter_luid |
| `crates\ferrous-link\src\fuzz.rs` | 50 | read_raw, hello, announcement, cipher_open, codec_header, pake |

## ferrous-loudness-ffi

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-loudness-ffi\src\tests.rs` | 823 | - |
| `crates\ferrous-loudness-ffi\src\analyzer.rs` | 375 | Analyzer, Measurement, Advice, PushError, channel_weights, lufs, energy_of, to_json, new, sample_rate, +9 more |
| `crates\ferrous-loudness-ffi\src\lib.rs` | 292 | FerrousLoudness |
| `crates\ferrous-loudness-ffi\src\dsp.rs` | 232 | Biquad, KWeight, TruePeak, new, process, gain_at, shelf, highpass, interpolator, push, +1 more |
| `crates\ferrous-loudness-ffi\src\error.rs` | 112 | set_last_error, last_error_message, fail, guard, guard_value, FerrousLoudnessCode |
| `crates\ferrous-loudness-ffi\src\strings.rs` | 31 | - |

## ferrous-matte

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-matte\src\lib.rs` | 128 | Segmenter, new, segment |

## ferrous-mf-encode

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-mf-encode\src\interop.rs` | 872 | MftSession, Picture, Backend, open, open_on, name, device, request_idr, accepts, submit, +3 more |
| `crates\ferrous-mf-encode\src\probe.rs` | 278 | Adapter, EncoderMft, Report, is_nvidia, preferred_adapter, probe, list_adapters, list_hardware_encoders |
| `crates\ferrous-mf-encode\src\check.rs` | 268 | Outcome, test_picture, encode, faults, run |
| `crates\ferrous-mf-encode\src\worker.rs` | 214 | Encoder, open, name, device, submit, request_idr, stop |
| `crates\ferrous-mf-encode\src\lib.rs` | 158 | Config, Packet, OwnedPacket, Codec, Rate, as_packet, pts_frames_to_100ns, pts_100ns_to_frames, has_parameter_sets, nal_types, +1 more |
| `crates\ferrous-mf-encode\src\error.rs` | 96 | ErrorClass, Error, as_str, class, windows, Result |

## ferrous-nvenc

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-nvenc\src\sys.rs` | 9854 | __BindgenBitfieldUnit, _GUID, _NV_ENC_CAPS_PARAM, _NV_ENC_RESTORE_ENCODER_STATE_PARAMS, _NV_ENC_OUTPUT_STATS_BLOCK, _NV_ENC_OUTPUT_STATS_ROW, _NV_ENC_ENCODE_OUT_PARAMS, _NV_ENC_LOOKAHEAD_PIC_PARAMS, _NV_ENC_CREATE_INPUT_BUFFER, _NV_ENC_CREATE_BITSTREAM_BUFFER, +473 more |
| `crates\ferrous-nvenc\src\encoder.rs` | 2273 | GpuEncoder, new_on_ring, ring, slot_resources, ready_fence, is_alive, wait_open, begin, submitted, feed, +5 more |
| `crates\ferrous-nvenc\src\share.rs` | 1882 | ConfigHash, AttachOptions, OwnedPacket, Consumer, KeyframeHandle, ConsumerHub, SessionRegistry, OverflowPolicy, AttachError, RecvError, +35 more |
| `crates\ferrous-nvenc\src\lib.rs` | 1797 | Config, DriverLimits, AppliedConfig, LatencySettings, Stats, Packet, Api, Session, Codec, Rate, +29 more |
| `crates\ferrous-nvenc\src\fabric.rs` | 1603 | ConversionKey, Pending, Cursor, Conversions, ConversionFormat, ColourSpace, finish, key, group_id, luid, +20 more |
| `crates\ferrous-nvenc\src\session.rs` | 1408 | GroupOptions, SessionGroup, new_on_ring, ring, config, config_hash, attach_consumer, attach, wait_ready, consumer_count, +10 more |
| `crates\ferrous-nvenc\src\settle.rs` | 523 | Source, Level, context, done, after |
| `crates\ferrous-nvenc\src\priority.rs` | 34 | go_first |

## ferrous-obs

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-obs\src\lib.rs` | 707 | UserPluginDirs, RequestTimeout, Host, ObsSource, host_path, obs_dir, obs_dir_candidates, find_obs_dir, user_plugins_root, user_plugin_dirs, +19 more |
| `crates\ferrous-obs\src\types.rs` | 535 | SourceType, Scan, Snapshot, TypesCache, HostState, Reason, as_str, not_found, error, ready, +8 more |
| `crates\ferrous-obs\src\protocol.rs` | 255 | TypeInfo, Property, MediaHeader, Command_, Reply, PropertyKind, to_bytes, parse |
| `crates\ferrous-obs\src\settings.rs` | 139 | merge_settings, parse_settings |

## ferrous-output

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-output\src\lib.rs` | 5051 | AudioFeed, OutputConfig, EncodedFrame, PacketSink, Output, Target, new, tracks, tracks_from_mask, stream_muxer, +46 more |
| `crates\ferrous-output\src\join.rs` | 1057 | JoinOutcome, JoinError, vertical_segments, joined_vertical_path, join_vertical_segments, recording_segments, joined_recording_path, join_recording_segments |
| `crates\ferrous-output\src\stats.rs` | 1019 | OutputFailure, OutputStats, FailureClass, as_str, bitrate_kbps, muxer_bytes, first_video_offset_us, av_drift_ms, speed, error, +18 more |
| `crates\ferrous-output\src\es_mux.rs` | 988 | EsMux, EsKind, from_format, ffmpeg_format, new, frame, next |
| `crates\ferrous-output\src\convert.rs` | 849 | Converter, YuvLayout, ffmpeg_pix_fmt, frame_bytes, new, output_size, input_size, ready_made, output_bytes, convert |
| `crates\ferrous-output\src\lifecycle.rs` | 730 | StopReport, OutputEvent, ReplayBuffer, OutputState, StartCancel, OutputHandle, OutputPhase, StopStatus, StopOutcome, as_str, +15 more |
| `crates\ferrous-output\src\recovery.rs` | 306 | recovery_delay, recovered_recording_path, is_recoverable, replay_generation_dir |
| `crates\ferrous-output\src\keyframe.rs` | 178 | KeyframeOutcome, KeyframeControl |

## ferrous-plugin-api

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-plugin-api\src\lib.rs` | 77 | FerrousFrame, FerrousPluginDesc, FerrousPluginModule, CreateFn, DestroyFn, VideoSizeFn, VideoRenderFn, AudioProcessFn, ModuleFn |

## ferrous-plugins

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-plugins\src\lib.rs` | 812 | Instance, Kind, default_dirs, load_file, list, has, start_discovery, discovery, is_scanning, awaiting, +6 more |
| `crates\ferrous-plugins\src\discovery.rs` | 302 | Report, Discovery, evidence_line, new, dirs, cache_path, start, run, wait, is_scanning, +3 more |
| `crates\ferrous-plugins\src\cache.rs` | 246 | - |

## ferrous-remote

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-remote\src\lib.rs` | 1135 | TlsConfig, RemoteCall, RemoteServer, auth_response, start, start_on, start_on_with_tls, port, is_tls, client_count, +2 more |

## ferrous-render

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-render\src\gpu.rs` | 10053 | MultiviewTile, PipelineCounters, EncoderGroupKey, EncoderGroupOptions, EncoderAttachment, RetiredRingInfo, DeviceTeardown, DeviceHandoff, GpuCompositor, CanvasTarget, +101 more |
| `crates\ferrous-render\src\lib.rs` | 4637 | Composed, Renderer, Layer, Sprite, Compositor, Backend, new, new_with_handoff, device_handoff, device_serial, +100 more |
| `crates\ferrous-render\src\gpu\shared_preview_tests.rs` | 3030 | - |
| `crates\ferrous-render\src\gpu\tests\compose.rs` | 1580 | Rng, below |
| `crates\ferrous-render\src\shared.rs` | 1269 | SharedPreviewLifetime, SharedPreview, SharedFence, SharedCanvas, SharedCanvasRing, SharedPreviewFormat, code, wgpu, bytes_per_pixel, label, +21 more |
| `crates\ferrous-render\src\gpu\tests\prefix_damage.rs` | 1225 | - |
| `crates\ferrous-render\src\gpu\tests\scaling.rs` | 1189 | - |
| `crates\ferrous-render\src\filters.rs` | 1045 | Lut3d, MatteShare, VideoFilterChain, GpuFilter, parse, load, size, entries, chroma_key, color_correction, +11 more |
| `crates\ferrous-render\src\gpufx.rs` | 862 | - |
| `crates\ferrous-render\src\health.rs` | 784 | LossReport, DeviceHealth, ForceLoss, LossGuard, RebuildPolicy, LossKind, ErrorAction, RebuildPlan, new, note_suppressed, +19 more |
| `crates\ferrous-render\src\gpu\tests\filters.rs` | 771 | - |
| `crates\ferrous-render\src\gpu\tests\pipeline.rs` | 749 | - |
| `crates\ferrous-render\src\transitions.rs` | 704 | Matte, Cache, ease, apply, split_matte, matte_mix, luma_mix, find, luma_map, luma_map_versioned, +1 more |
| `crates\ferrous-render\src\gpu\tests\encoder.rs` | 568 | - |
| `crates\ferrous-render\src\gpu\aside.rs` | 419 | AsidePixels, AsideKind, AsideSize, compose_aside, take_asides, keep_asides |
| `crates\ferrous-render\src\gpu\tests\mod.rs` | 286 | - |
| `crates\ferrous-render\src\overrides.rs` | 265 | TransformOverrides, new, generation, is_empty, len, get, set, remove, clear, prune |
| `crates\ferrous-render\src\share.rs` | 250 | - |
| `crates\ferrous-render\src\matte.rs` | 229 | Mask, MatteWorker, start, submit, mask, error, apply_mask |
| `crates\ferrous-render\src\gpu\timing.rs` | 229 | - |
| `crates\ferrous-render\src\usage.rs` | 126 | ProcessUsage, vram_mb, since, process_usage |
| `crates\ferrous-render\src\gpu\jfif_full_chroma_tests.rs` | 125 | - |

## ferrous-sysmon

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-sysmon\src\lib.rs` | 709 | ProcStats, Snapshot, SystemMonitor, start, start_paused, snapshot, set_active, is_active, set_watched, set_disk_path, +5 more |
| `crates\ferrous-sysmon\src\gpu_win.rs` | 242 | GpuSample, GpuCounters, new, sample |
| `crates\ferrous-sysmon\src\nvml.rs` | 195 | Nvml, new, percent, encoder_percent, clock, describe, encoder_session_pids |

## ferrous-tiktok

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-tiktok\src\live\panel\view.rs` | 2321 | - |
| `crates\ferrous-tiktok\src\live\panel.rs` | 1851 | ChatSettings, LiveChat, Tab, new, is_connected, is_watching, is_live, connect, disconnect, poll, +1 more |
| `crates\ferrous-tiktok\src\service\session.rs` | 1436 | DockSettings, DockConfig, ChatStats, ChatSnapshot, ServiceSnapshot, LiveStarted, TikTokService, AccountState, LiveStatus, ChatStatus, +25 more |
| `crates\ferrous-tiktok\src\dock.rs` | 1151 | TikTokDock, PanelHost, PanelAction, new, tiktok_enabled, is_ready, username, is_live, is_starting, needs_sign_in, +7 more |
| `crates\ferrous-tiktok\src\live\conn.rs` | 696 | LiveRoom, connect, drain |
| `crates\ferrous-tiktok\src\live\panel\paint.rs` | 326 | - |
| `crates\ferrous-tiktok\src\look.rs` | 290 | Look, Icon |
| `crates\ferrous-tiktok\src\live\panel\roll.rs` | 227 | - |
| `crates\ferrous-tiktok\src\api.rs` | 215 | AccountInfo, User, ApplicationStatus, Category, StartRequest, LiveSession, StreamlabsClient, other, new, with_base |
| `crates\ferrous-tiktok\src\service.rs` | 211 | RtmpCredentials, LiveParams, TikTokLive, new, with_session_file, is_live, RtmpHost |
| `crates\ferrous-tiktok\src\live\event.rs` | 193 | Viewer, GiftInfo, Event, display, decode |
| `crates\ferrous-tiktok\src\auth.rs` | 187 | LoginFlow |
| `crates\ferrous-tiktok\src\live\proto.rs` | 169 | PushFrame, Heartbeat, EnterRoom, Response, Envelope, User, Identity, Chat, Like, Image, +6 more |
| `crates\ferrous-tiktok\src\store.rs` | 69 | MemoryStore, KeyringStore, new, TokenStore |
| `crates\ferrous-tiktok\src\error.rs` | 43 | Error, Result |
| `crates\ferrous-tiktok\src\lib.rs` | 38 | - |
| `crates\ferrous-tiktok\src\live\mod.rs` | 18 | - |

## ferrous-update-ffi

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-update-ffi\src\tests.rs` | 1263 | - |
| `crates\ferrous-update-ffi\src\lib.rs` | 442 | - |
| `crates\ferrous-update-ffi\src\tooling.rs` | 352 | ToolError, signature_path_for, new_key, sign_manifest, verify_manifest |
| `crates\ferrous-update-ffi\src\manifest.rs` | 280 | Manifest, Asset, parse |
| `crates\ferrous-update-ffi\src\io.rs` | 147 | Fail, new, read_bounded, hex, sha256_hex, hash_file |
| `crates\ferrous-update-ffi\src\bin\ferrous-update-tool.rs` | 135 | - |
| `crates\ferrous-update-ffi\src\error.rs` | 125 | set_last_error, last_error_message, fail, guard, guard_value, FerrousUpdateCode |
| `crates\ferrous-update-ffi\src\verify.rs` | 115 | Verified, parse_key, key_id, parse_signature, verify_files |
| `crates\ferrous-update-ffi\src\check.rs` | 103 | Target, host, evaluate |
| `crates\ferrous-update-ffi\src\strings.rs` | 59 | - |

## ferrous-vcam

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vcam\src\lib.rs` | 323 | Header, Region, Producer, FileConsumer, header, init, is_valid, write, read, idle_frame, +5 more |
| `crates\ferrous-vcam\src\win.rs` | 183 | Mapping, Camera, open, create, start, stop, installed, install, uninstall |

## ferrous-vcam-source

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vcam-source\src\source.rs` | 1013 | - |
| `crates\ferrous-vcam-source\src\lib.rs` | 20 | - |

## ferrous-vst3

| file | lines | what it holds |
|---|---:|---|
| `crates\ferrous-vst3\src\lib.rs` | 1390 | ClassInfo, Module, Param, Plugin, default_search_paths, find_bundles, module_binary, load, classes, scan, +11 more |
| `crates\ferrous-vst3\src\cache.rs` | 552 | Stamp, Cache, default_path, of_file, of_bundle, load, get, put, forget, retain_under, +5 more |
| `crates\ferrous-vst3\src\scan.rs` | 273 | ScanOptions, ScanProgress, ScanIssue, ScanReport, with_cache_path, cache_path, evidence_line, scan_dirs, scan_dirs_simple |
| `crates\ferrous-vst3\src\editor.rs` | 201 | is_open, focus, close |
