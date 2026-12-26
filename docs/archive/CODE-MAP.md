# Code map

Generated from the tree; one row per source file, with its size and the public items that
define it. Use this to find the right file before grepping the whole repository - the four
largest files are 16k, 14k, 11k and 7k lines, and reading them is the most expensive thing a
task can do.

## app

| file | lines | what it holds |
|---|---:|---|
| `app/src/app.rs` | 11476 | struct `FerrousApp`, fn `new`, fn `poll_hotkeys`, fn `perform` |
| `app/src/settings_ui.rs` | 7539 | enum `ProbeState`, fn `start_probe`, fn `index`, fn `recommended_diff_rows`, fn `recommended_summary`, fn `reset_changes`, fn `reset_to_recommended`, fn `reset_enabled`, fn `reset_hover`, fn `canvas_verdicts`, +13 more |
| `app/src/docks.rs` | 4475 | fn `preview_menu`, fn `view_menu`, struct `History`, fn `push`, fn `last`, fn `sparkline`, struct `Smooth`, fn `get`, fn `retain`, struct `StatsInput`, +33 more |
| `app/src/mixer.rs` | 3406 | fn `lin_to_db`, fn `db_to_lin`, fn `gain_to_pos`, fn `pos_to_gain`, fn `db_to_meter`, struct `Strip`, fn `step`, fn `tick`, fn `clipping`, fn `needs_frame`, +49 more |
| `app/src/settings_diff.rs` | 3078 | enum `Section`, fn `label`, fn `tab_key`, enum `Cost`, fn `detail`, struct `FieldValue`, struct `Change`, struct `Baseline`, fn `capture`, fn `value`, +21 more |
| `app/src/preflight.rs` | 1845 | enum `Kind`, enum `Severity`, enum `Fix`, fn `label`, struct `Check`, struct `ItemInfo`, struct `Inputs`, fn `run`, fn `per_hour_gb`, fn `folder_writable`, +22 more |
| `app/src/helper.rs` | 1752 | enum `Severity`, fn `label`, fn `color`, enum `SettingsTab`, fn `key`, enum `Fix`, fn `hint`, fn `is_none`, struct `Advice`, struct `EngineStatus`, +9 more |
| `app/src/eric.rs` | 1706 | struct `Prefs`, fn `from_settings`, fn `motion`, enum `Mood`, fn `tilt`, enum `BrowStyle`, enum `MouthKind`, enum `BulbColor`, enum `Part`, struct `Pose`, +10 more |
| `app/src/canvas_handles.rs` | 1266 | enum `HandleKind`, fn `index`, fn `fraction`, fn `is_corner`, fn `is_rotate`, enum `HandleMode`, struct `HandleHit`, fn `edges_collapsed`, fn `box_rect`, fn `handles`, +16 more |
| `app/src/theme.rs` | 1250 | enum `Shell`, struct `Blob`, struct `Palette`, fn `high_contrast`, fn `patterns`, fn `calm`, fn `sync_access`, fn `set`, fn `glassy`, fn `bg`, +67 more |
| `app/src/layout.rs` | 1166 | enum `Dock`, fn `id`, fn `title`, fn `is_canvas`, enum `Preset`, fn `label`, fn `build`, struct `Layout`, fn `load`, fn `load_migrated`, +23 more |
| `app/src/tray.rs` | 1158 | struct `ShellApp`, fn `new` |
| `app/src/update.rs` | 1121 | struct `Release`, enum `Verification`, struct `Outcome`, struct `Checker`, fn `start`, fn `check_now`, fn `poll` |
| `app/src/filters_ui.rs` | 1046 | fn `video_filters`, enum `CompareSide`, fn `preview_frame`, fn `audio_filters` |
| `app/src/canvas_drag.rs` | 807 | fn `canvas_threshold`, enum `Axis`, enum `GuideKind`, struct `SnapTarget`, fn `new`, fn `item_targets`, struct `SnapSet`, fn `add_item`, fn `targets`, struct `Guide`, +14 more |
| `app/src/onboarding.rs` | 780 | enum `Answer`, fn `uses_nvenc`, fn `nvenc_warning`, fn `detected`, struct `CanvasOffer`, struct `Offer`, fn `offers`, fn `four_k_note`, struct `Row`, fn `summary`, +7 more |
| `app/src/presets_ui.rs` | 534 | struct `PresetsUi`, fn `quick_row`, fn `show` |
| `app/src/presets.rs` | 512 | enum `Platform`, fn `label`, struct `Preset`, fn `applied`, fn `warning`, fn `all`, fn `find` |
| `app/src/setup.rs` | 489 | enum `Platform`, enum `Outcome`, struct `Setup`, fn `new`, fn `show` |
| `app/src/add_source.rs` | 477 | enum `Kind`, fn `title`, fn `key`, fn `of`, struct `Existing`, enum `Outcome`, struct `State`, fn `open`, struct `Catalog`, fn `show` |
| `app/src/remote.rs` | 449 | struct `Remote`, fn `start`, fn `handle_remote` |
| `app/src/obs_import.rs` | 417 | enum `Outcome`, enum `Done`, struct `Wizard`, fn `open`, fn `finish`, fn `ui` |
| `app/src/widgets.rs` | 407 | fn `fmt_duration`, fn `pill`, fn `dock_title`, struct `Toolbar`, fn `toolbar`, fn `icon`, fn `button`, fn `section_title`, fn `focus_stroke`, enum `Tone`, +4 more |
| `app/src/vst3_ui.rs` | 367 | fn `search_paths`, fn `start_scan`, fn `add_menu`, fn `filter_body` |
| `app/src/report.rs` | 366 | struct `State`, fn `open`, fn `saved_path`, fn `set_saved`, fn `set_error`, enum `ReportAction`, fn `report_problem`, fn `report_problem_window`, fn `bundle_dir`, fn `bundle_name`, +4 more |
| `app/src/obs_ui.rs` | 340 | fn `types`, fn `properties` |
| `app/src/gpu_probe.rs` | 336 | struct `UiGpuProbe`, fn `new`, fn `set_collecting`, fn `take_sample`, fn `paint` |
| `app/src/webdock.rs` | 327 | struct `WebFrame`, fn `covered`, fn `is_sign_in_popup`, fn `open_external`, fn `normalize_url`, struct `WebDocks`, fn `error`, fn `sync` |
| `app/src/diagnostics.rs` | 313 | struct `Inputs`, fn `save` |
| `app/src/palette.rs` | 292 | enum `Cmd`, struct `Item`, fn `new`, struct `Palette`, fn `toggle`, fn `show`, fn `score`, fn `search` |
| `app/src/icons.rs` | 288 | enum `Icon`, fn `paint` |
| `app/src/tiktok.rs` | 258 | struct `TikTok`, fn `saved_enabled`, fn `new`, fn `enabled`, fn `request_start`, fn `cancel_start`, fn `poll_start`, fn `watch_stream`, fn `live_since`, fn `persist`, +3 more |
| `app/src/clipboard_image.rs` | 240 | struct `Image`, fn `new`, trait `ImageClipboard`, fn `paste_image_as_source`, fn `clipboard_dir`, fn `clipboard_name`, fn `clipboard_path`, fn `source_name` |
| `app/src/crash.rs` | 207 | fn `rotate_log`, fn `install_panic_hook`, fn `install_native_crash_log` |
| `app/src/history.rs` | 186 | struct `History`, fn `new`, fn `reset`, fn `observe`, fn `can_undo`, fn `can_redo`, fn `undo`, fn `redo` |
| `app/src/main.rs` | 174 | - |
| `app/src/fonts.rs` | 162 | fn `definitions`, fn `install`, fn `family`, fn `font` |
| `app/src/help.rs` | 153 | struct `Progress`, enum `TourEvent`, fn `tour`, fn `troubleshooting` |
| `app/src/wizard.rs` | 127 | enum `Outcome`, struct `Wizard`, fn `new`, fn `show` |
| `app/src/hotkeys.rs` | 121 | fn `parse`, struct `Hotkeys`, fn `new`, fn `sync`, fn `poll_with_release`, fn `status` |
| `app/src/starter_sounds.rs` | 116 | fn `seed_once` |
| `app/src/startup.rs` | 113 | fn `init`, fn `enabled`, fn `window_shown`, fn `app_ready`, fn `begin_frame`, fn `end_frame` |
| `app/src/brand.rs` | 34 | fn `window_icon`, fn `logo_texture` |

## ferrous-engine

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-engine/src/lib.rs` | 14421 | mod `logging`, mod `studio`, struct `SourcePerf`, struct `LinkReceiverQuality`, struct `LinkReceiverState`, enum `LinkQualityError`, struct `PreviewConfig`, struct `SharedPreviewConfig`, struct `SharedPreviewSupport`, enum `FilterPreviewSide`, +123 more |
| `crates/ferrous-engine/src/logging.rs` | 763 | fn `log_dir`, fn `log_path`, fn `init`, fn `scrub` |
| `crates/ferrous-engine/src/studio.rs` | 527 | fn `forced_available`, enum `StudioError`, enum `StudioChange`, struct `TakePlan`, struct `StudioState`, fn `program_index`, fn `enabled`, fn `preview`, fn `index_in`, fn `enable`, +6 more |
| `crates/ferrous-engine/src/transition.rs` | 150 | fn `duration_frames`, fn `progress`, fn `kind_name`, struct `TransitionStatus` |

## ferrous-render

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-render/src/gpu.rs` | 16906 | enum `CanvasTarget`, fn `index`, fn `as_str`, struct `MultiviewTile`, struct `PipelineCounters`, fn `nv12_filter_name`, fn `add_work`, fn `accumulate`, fn `since`, fn `summary`, +96 more |
| `crates/ferrous-render/src/lib.rs` | 2892 | mod `filters`, mod `matte`, mod `transitions`, struct `Composed`, struct `Renderer`, enum `Backend`, fn `new`, fn `new_with_handoff`, fn `device_handoff`, fn `device_serial`, +90 more |
| `crates/ferrous-render/src/shared.rs` | 1257 | enum `SharedPreviewFormat`, fn `code`, fn `wgpu`, fn `bytes_per_pixel`, fn `label`, struct `SharedPreviewLifetime`, fn `acquire`, fn `consumer_acquire`, fn `consumer_release`, fn `consumers`, +21 more |
| `crates/ferrous-render/src/filters.rs` | 1045 | struct `Lut3d`, fn `parse`, fn `load`, fn `size`, fn `entries`, fn `chroma_key`, fn `color_correction`, fn `scroll`, fn `apply_lut`, enum `GpuFilter`, +11 more |
| `crates/ferrous-render/src/gpufx.rs` | 800 | - |
| `crates/ferrous-render/src/health.rs` | 784 | enum `LossKind`, struct `LossReport`, struct `DeviceHealth`, fn `new`, fn `note_suppressed`, fn `suppressed`, fn `id`, fn `is_lost`, fn `expect_forced`, fn `record`, +19 more |
| `crates/ferrous-render/src/transitions.rs` | 695 | fn `ease`, fn `apply`, struct `Matte`, fn `split_matte`, fn `matte_mix`, fn `luma_mix`, struct `Cache`, fn `find`, fn `luma_map`, fn `luma_map_versioned`, +1 more |
| `crates/ferrous-render/src/matte.rs` | 229 | struct `Mask`, struct `MatteWorker`, fn `start`, fn `submit`, fn `mask`, fn `error`, fn `apply_mask` |
| `crates/ferrous-render/src/usage.rs` | 126 | struct `ProcessUsage`, fn `vram_mb`, fn `since`, fn `process_usage` |

## ferrous-core

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-core/src/settings.rs` | 2941 | enum `RateControl`, fn `label`, enum `EncoderEffort`, fn `as_str`, struct `EncoderSettings`, fn `streaming_default`, fn `recording_default`, struct `PresetFamily`, fn `preset_family`, fn `preset_correction`, +53 more |
| `crates/ferrous-core/src/scene.rs` | 2343 | enum `SourceConfig`, fn `kind_label`, enum `TextAlign`, enum `HandleDrag`, struct `Transform`, enum `ScaleFilter`, fn `label`, fn `from_obs`, enum `BlendMode`, fn `output_size`, +48 more |
| `crates/ferrous-core/src/groups.rs` | 1350 | struct `GroupMap`, fn `of`, fn `compose`, fn `apply`, fn `unapply`, struct `GroupState`, fn `has_groups`, fn `group_states`, fn `walk`, fn `vertical_layout_in`, +10 more |
| `crates/ferrous-core/src/import_obs.rs` | 1033 | struct `ImportReport`, fn `import_file`, fn `import_json`, struct `ObsInstall`, fn `detect`, fn `scan`, fn `apply_profile` |
| `crates/ferrous-core/src/capability.rs` | 790 | enum `Capability`, fn `is_ok`, fn `reason`, enum `AdapterClass`, enum `EncoderClass`, enum `Tier`, fn `label`, struct `Evidence`, fn `adapter_class`, fn `capability`, +3 more |
| `crates/ferrous-core/src/cpu.rs` | 593 | enum `CpuMode`, struct `Topology`, fn `describe`, fn `configure`, fn `software_worker_count`, fn `background_thread_priority` |
| `crates/ferrous-core/src/frame.rs` | 280 | struct `VideoFrame`, struct `SharedFrame`, struct `SharedFence`, fn `new`, fn `solid`, fn `from_gpu`, fn `from_nv12`, fn `is_gpu_only`, fn `identity`, fn `to_bgra`, +6 more |
| `crates/ferrous-core/src/library.rs` | 280 | struct `Active`, struct `Library`, fn `sanitize`, fn `open`, fn `default_root`, fn `profile_path`, fn `collection_path`, fn `profiles`, fn `collections`, fn `active`, +9 more |
| `crates/ferrous-core/src/filters.rs` | 227 | enum `AudioFilter`, fn `same_instance`, fn `label`, fn `defaults`, enum `VideoFilter`, struct `Filter`, fn `new` |
| `crates/ferrous-core/src/source_id.rs` | 162 | struct `DisplayId`, fn `is_empty`, fn `describe`, struct `WindowId` |
| `crates/ferrous-core/src/paths.rs` | 150 | fn `config_dir`, fn `write_atomic`, fn `default_recording_dir` |
| `crates/ferrous-core/src/lib.rs` | 23 | mod `capability`, mod `cpu`, mod `filters`, mod `frame`, mod `groups`, mod `import_obs`, mod `library`, mod `paths`, mod `scene`, mod `settings`, +1 more |

## ferrous-capture

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-capture/src/wgc.rs` | 2358 | struct `WgcSource`, fn `monitor`, fn `window`, struct `GameSource`, fn `new`, fn `list_monitors`, fn `list_windows`, fn `list_capture_windows` |
| `crates/ferrous-capture/src/browser.rs` | 1973 | fn `find_browser`, struct `BrowserSource`, fn `start` |
| `crates/ferrous-capture/src/dxgi.rs` | 1811 | struct `PointerUpdate`, struct `DxgiDisplaySource`, fn `last_pointer`, fn `latest_cursor`, fn `monitor` |
| `crates/ferrous-capture/src/mfmedia.rs` | 1409 | struct `MfMediaSource`, fn `start` |
| `crates/ferrous-capture/src/cursor.rs` | 1122 | struct `CursorImage`, struct `CursorOverlay`, struct `CursorSource`, fn `new`, fn `poll` |
| `crates/ferrous-capture/src/obs.rs` | 983 | struct `ObsPluginSource`, fn `start`, fn `host` |
| `crates/ferrous-capture/src/lib.rs` | 790 | mod `browser`, mod `ffsource`, mod `obs`, mod `resolve`, mod `text`, struct `LinkSource`, fn `quality`, fn `reset_quality`, struct `PluginSource`, enum `SourceNotice`, +21 more |
| `crates/ferrous-capture/src/ffsource.rs` | 777 | enum `Input`, fn `input_args`, fn `parse_output_size`, struct `FfmpegSource`, fn `start`, fn `list_video_devices`, fn `list_audio_devices`, fn `parse_dshow_devices` |
| `crates/ferrous-capture/src/mfcam.rs` | 636 | struct `MfCamSource`, fn `start`, fn `list_cameras`, fn `friendly_name_of_path` |
| `crates/ferrous-capture/src/gpu_ring.rs` | 556 | - |
| `crates/ferrous-capture/src/resolve.rs` | 543 | enum `Pick`, struct `DisplayKey`, struct `WindowKey`, fn `pick_display`, fn `pick_window`, fn `pick_camera`, fn `pick_legacy_index` |
| `crates/ferrous-capture/src/hdr.rs` | 510 | fn `hdr_display`, fn `hdr_display_for`, struct `ToneMapper`, fn `new`, fn `run`, fn `run_into`, fn `read`, fn `read_texture` |
| `crates/ferrous-capture/src/text.rs` | 266 | fn `resolve_font`, struct `TextStyleConfig`, fn `render_text`, struct `TextSource`, fn `new` |
| `crates/ferrous-capture/src/appaudio.rs` | 238 | struct `AppAudioSource`, fn `start`, fn `start_pid` |
| `crates/ferrous-capture/src/basic.rs` | 97 | struct `ColorSource`, fn `new`, struct `ImageSource`, fn `open`, struct `TestPatternSource` |
| `crates/ferrous-capture/src/screen.rs` | 92 | - |

## ferrous-output

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-output/src/lib.rs` | 4123 | mod `convert`, mod `es_mux`, mod `recovery`, struct `AudioFeed`, fn `new`, enum `Target`, struct `OutputConfig`, fn `tracks`, fn `tracks_from_mask`, fn `stream_muxer`, +49 more |
| `crates/ferrous-output/src/join.rs` | 1016 | enum `JoinError`, struct `JoinOutcome`, fn `vertical_segments`, fn `joined_vertical_path`, fn `join_vertical_segments`, fn `recording_segments`, fn `joined_recording_path`, fn `join_recording_segments` |
| `crates/ferrous-output/src/stats.rs` | 971 | enum `FailureClass`, fn `as_str`, struct `OutputFailure`, struct `OutputStats`, fn `bitrate_kbps`, fn `muxer_bytes`, fn `first_video_offset_us`, fn `av_drift_ms`, fn `speed`, fn `error`, +17 more |
| `crates/ferrous-output/src/es_mux.rs` | 775 | enum `EsKind`, fn `from_format`, fn `ffmpeg_format`, struct `EsMux`, fn `new`, fn `frame`, fn `next` |
| `crates/ferrous-output/src/convert.rs` | 576 | enum `YuvLayout`, fn `ffmpeg_pix_fmt`, fn `frame_bytes`, struct `Converter`, fn `new`, fn `output_size`, fn `input_size`, fn `ready_made`, fn `output_bytes`, fn `convert` |
| `crates/ferrous-output/src/lifecycle.rs` | 466 | enum `OutputPhase`, fn `as_str`, fn `is_terminal`, enum `StopStatus`, fn `phase`, struct `StopReport`, fn `is_ok`, fn `result`, struct `OutputEvent`, struct `ReplayBuffer`, +11 more |
| `crates/ferrous-output/src/recovery.rs` | 306 | fn `recovery_delay`, fn `recovered_recording_path`, fn `is_recoverable`, fn `replay_generation_dir` |
| `crates/ferrous-output/src/keyframe.rs` | 178 | trait `KeyframeControl`, enum `KeyframeOutcome` |

## ferrous-audio

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-audio/src/lib.rs` | 3635 | mod `filters`, mod `goxlr`, mod `loudness`, mod `soundboard`, struct `AtomicF32`, fn `new`, fn `get`, fn `set`, enum `MonitorMode`, fn `master_limiter_ceiling`, +69 more |
| `crates/ferrous-audio/src/loudness.rs` | 948 | struct `LoudnessSnapshot`, struct `Loudness`, fn `slot` |
| `crates/ferrous-audio/src/soundboard.rs` | 676 | struct `SoundboardEngine`, fn `start`, fn `play`, fn `release`, fn `stop_all`, fn `set_ducking`, fn `playing` |
| `crates/ferrous-audio/src/filters.rs` | 444 | struct `FilterChain`, fn `config`, fn `set`, fn `vst3_mut`, fn `process` |
| `crates/ferrous-audio/src/goxlr.rs` | 140 | struct `GoxlrChannel`, struct `GoxlrDevice`, fn `detect`, fn `build_channels` |
| `crates/ferrous-audio/src/resample.rs` | 78 | struct `LinearResampler`, fn `new`, fn `process` |

## ferrous-link

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-link/src/receiver.rs` | 5256 | enum `LinkSession`, struct `ReceiverStats`, fn `set_timing_enabled`, fn `timing_enabled`, fn `quality_snapshot`, fn `reset_quality`, fn `session_state`, fn `is_live`, fn `awaiting_picture`, fn `attempt`, +23 more |
| `crates/ferrous-link/src/sender.rs` | 1984 | struct `SenderConfig`, struct `SenderCodec`, struct `SenderStats`, fn `codec`, fn `stats_line`, struct `LinkSender`, fn `start`, fn `stream_input`, fn `has_clients`, fn `push_frame`, +1 more |
| `crates/ferrous-link/src/codec.rs` | 876 | fn `frame_bytes`, fn `parse_header`, fn `scale`, struct `JpegEncoder`, fn `new`, fn `with_chroma`, fn `encode`, fn `encode_jfif_nv12`, fn `encode_jfif_i444`, struct `JpegDecoder`, +3 more |
| `crates/ferrous-link/src/quality.rs` | 641 | struct `LinkQuality`, fn `summary` |
| `crates/ferrous-link/src/mfdec.rs` | 520 | struct `MfDecoder`, fn `new` |
| `crates/ferrous-link/src/protocol.rs` | 499 | mod `kind`, enum `CodecKind`, struct `Hello`, fn `record_keys`, struct `Cipher`, fn `new`, fn `seal`, fn `open`, fn `tune_socket`, fn `socket_buffers`, +10 more |
| `crates/ferrous-link/src/discovery.rs` | 352 | struct `Announcement`, fn `computer_name`, fn `names_match`, fn `address`, fn `local_addresses`, fn `announce`, fn `last_known_address`, fn `discovered`, fn `start_listening` |
| `crates/ferrous-link/src/tsdemux.rs` | 347 | enum `VideoCodec`, struct `AccessUnit`, struct `Demuxer`, fn `new`, fn `push` |
| `crates/ferrous-link/src/native.rs` | 324 | enum `Decoded`, trait `PictureDecoder`, struct `NativeDecoder`, fn `start`, fn `write_at` |
| `crates/ferrous-link/src/gpu_ring.rs` | 316 | struct `Ring`, fn `new`, fn `size`, fn `acquire`, fn `slot_texture`, fn `slot_rtv`, fn `publish`, fn `publish_current` |
| `crates/ferrous-link/src/timing.rs` | 284 | struct `LatencySummary` |
| `crates/ferrous-link/src/pake.rs` | 159 | struct `SenderState`, struct `ReceiverState`, struct `Output`, fn `verify_peer`, fn `start_sender`, fn `start_receiver`, fn `finish_sender`, fn `finish_receiver` |
| `crates/ferrous-link/src/ts.rs` | 152 | enum `Packet`, struct `Scanner`, fn `feed` |
| `crates/ferrous-link/src/lib.rs` | 68 | mod `codec`, mod `discovery`, mod `fuzz`, mod `gpu_ring`, mod `protocol`, mod `receiver`, mod `sender`, mod `ts`, mod `tsdemux`, fn `set_gpu_frames` |
| `crates/ferrous-link/src/fuzz.rs` | 50 | fn `read_raw`, fn `hello`, fn `announcement`, fn `cipher_open`, fn `codec_header`, fn `pake` |

## ferrous-nvenc

| file | lines | what it holds |
|---|---:|---|
| `crates/ferrous-nvenc/src/sys.rs` | 9854 | struct `__BindgenBitfieldUnit`, fn `get_bit`, fn `set_bit`, fn `get`, fn `set`, fn `set_const`, struct `_GUID`, struct `_NV_ENC_CAPS_PARAM`, struct `_NV_ENC_RESTORE_ENCODER_STATE_PARAMS`, struct `_NV_ENC_OUTPUT_STATS_BLOCK`, +330 more |
| `crates/ferrous-nvenc/src/encoder.rs` | 2057 | struct `GpuEncoder`, fn `new_on_ring`, fn `ring`, fn `slot_resources`, fn `ready_fence`, fn `is_alive`, fn `wait_open`, fn `begin`, fn `submitted`, fn `feed`, +5 more |
| `crates/ferrous-nvenc/src/share.rs` | 1851 | struct `ConfigHash`, fn `of`, trait `SessionControl`, trait `GroupMeta`, enum `OverflowPolicy`, struct `AttachOptions`, enum `AttachError`, struct `OwnedPacket`, fn `data`, fn `len`, +34 more |
| `crates/ferrous-nvenc/src/lib.rs` | 1731 | mod `encoder`, mod `fabric`, mod `session`, mod `share`, mod `sys`, enum `Codec`, fn `guid`, enum `Rate`, struct `Config`, fn `recording_defaults`, +34 more |
| `crates/ferrous-nvenc/src/fabric.rs` | 1556 | enum `ConversionFormat`, enum `ColourSpace`, struct `ConversionKey`, struct `Pending`, struct `Cursor`, fn `finish`, struct `Conversions`, fn `key`, fn `group_id`, fn `luid`, +20 more |
| `crates/ferrous-nvenc/src/session.rs` | 1180 | struct `GroupOptions`, struct `SessionGroup`, fn `new_on_ring`, fn `ring`, fn `config`, fn `config_hash`, fn `attach_consumer`, fn `attach`, fn `wait_ready`, fn `consumer_count`, +10 more |


---

119 Rust files, 160,993 lines in these roots.
