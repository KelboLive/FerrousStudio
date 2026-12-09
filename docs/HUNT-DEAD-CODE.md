# HUNT — dead code, dead switches, dead docs

Scope: whole workspace, tracked `.rs`/`.toml`/`.ps1`/`.bat`/`.md` (vendor/ excluded).
Method: whole-tree identifier index (Python, 646 `.rs` files, 1.03 M tokens) + `git grep`
for every candidate, impl/trait context resolved by hand, then **`cargo check --workspace`**
(build passed) and **`cargo clippy --no-deps --all-targets -- -D warnings`** on every crate
touched. No app run, no release build.

Coordination: `crates/ferrous-engine`, `-render`, `-capture`, `-audio`, `-output`,
`ferrous-link/src/receiver.rs` and `app/` were read only — their rows are marked **(routed)**.
`crates/ferrous-config-ffi` was also left alone: another lane has `src/schema.rs` open.

Summary: **22 items** across 20 rows — 1 fixed (a duplicate that is now the single
implementation), 7 still genuinely dead (all but one in routed files: `app/`,
`ferrous-capture`), 1 write-only field and 1 likely-dead variant pending a product decision,
2 unconstructed scaffold variants, 5 public API items kept, 3 ABI constants kept, 2
compile-time assertions that only look dead, 1 finished-but-unwired module. **12 unused
dependency declarations fixed** in 12 manifests, **2 documentation lies fixed** (decode
priority, unheld-Hz switch), **24 copy-pasted helpers** left (no shared home exists — §9A),
**1 orphaned switch** deleted from its docs. See §9 for what is left.

---

## 1. Dead items

Confidence is `certain` where a whole-tree word search found **zero** references and the
workspace compiled; `likely` where the item is referenced only by a comment, a test, or a
trait/vtable mechanism grep cannot see.

| # | Item | Kind | file:line | Evidence it is dead | Risk of removal | Confidence |
|---|------|------|-----------|---------------------|-----------------|------------|
| 1 | ~~`Settings::repair_encoder_presets`~~ **FIXED** | pub method | `crates/ferrous-core/src/settings.rs:1567` | Was: zero call sites, with the same loop inlined at `settings.rs:1906-1925`. Now: the migration calls it (`settings.rs:1906-1917`) and mirrors its result into the JSON document; the inline copy is gone. | None — behaviour unchanged and the 115 `ferrous-core` tests pass. | certain (verified) |
| 2 | `ferrous_obs::list_types_with_version` | pub fn | `crates/ferrous-obs/src/lib.rs:533` | Zero callers; the app calls `list_types()` (`app/src/obs_ui.rs:29`). Planned for the Qt types JSON (`docs/DESIGN-OBS-PLUGIN-HOST-QT.md:215,526`) but not wired. | Public API; keep. | certain |
| 3 | `ferrous_plugins::load_dirs` | pub fn | `crates/ferrous-plugins/src/lib.rs:257` | Zero callers. The engine moved to `start_discovery(default_dirs())` (`engine/lib.rs:3101`). Its own doc says "exists for tools, tests and the synchronous path" — no tool or test calls it either. | Public API; keep. Doc is wrong (see §5). | certain |
| 4 | `ferrous_multiview::NAME` | pub const | `crates/ferrous-multiview/src/lib.rs:20` | Zero references. Doc says "for callers that log what they loaded"; nothing logs it. | Public API; keep. | certain |
| 5 | `MessageWriter::payload_bytes` | pub method | `crates/ferrous-link/src/protocol.rs:313` | Zero references. Sibling accessors are used (`writes()`/`staged_len()`/`staged_capacity()`; `staged_len` in `sender.rs:2432`), so this one is the leftover. | Public API on a public struct; keep. | certain |
| 6 | `PictureInput::D3D11Texture` | enum variant | `crates/ferrous-mf-encode/src/interop.rs:20` | Never constructed anywhere. The whole crate is a documented scaffold ("Status: scaffold only, not yet implemented"). | Public variant of a planned API; keep. | certain (unconstructed) / intentional |
| 7 | `LossKind::Stalls` | enum variant | `crates/ferrous-render/src/health.rs:20` | Never constructed — no code path ever produces it. **(routed)** | Low, but public enum; keep and report. | likely |
| 8 | `Shared::latency_changed` | field | `crates/ferrous-vst3/src/lib.rs:732` | **Write-only**: `.store(true)` at `:759` in `restartComponent(kLatencyChanged)`; never `load`ed anywhere. A plugin asking for a latency re-query is recorded and ignored. rustc does not warn (a write counts as a use), so clippy cannot find it. | Low. Removing it hides a missing feature; the real defect is the absent consumer. | certain (write-only) / needs a product decision |
| 9 | `_assert_handle_is_send_sync` | fn | `crates/ferrous-ffi/src/engine.rs:340` | Zero references **by design** — compile-time assertion, `#[allow(dead_code)]`. | High: it is the only proof the handle stays `Send + Sync`. Do not remove. | certain, **not dead** |
| 10 | `_assert_control_is_send` | fn | `crates/ferrous-ffi/src/outputs.rs:1805` | Same; guards the control channel's `Send`. | Same. Do not remove. | certain, **not dead** |
| 11-13 | `FERROUS_PREFLIGHT_STATUS_OK/WARN/FAIL` | pub const | `crates/ferrous-preflight-ffi/src/lib.rs:52,54,56` | Zero Rust references, but they are **cbindgen input**: `include/ferrous_preflight.h:41,46,51` defines them as `#define`. ABI surface for the Qt shell. | Breaks the C header. Do not remove. | certain, **live via the header** |
| 14 | `Tone::Record`, `Tone::Ghost` | enum variants | `app/src/widgets.rs:189-195` | Unused variants under `#[allow(dead_code)]`; the comment admits only `Primary` is drawn. **(routed)** | Low. | likely |
| 15 | `search_hits` | fn | `app/src/settings_ui/search.rs:7` | Dead by its own comment: "kept for its name-and-words test (the Settings box uses `settings_diff::search`)". Classic dead-code-kept-for-its-test. **(routed)** | Low (delete fn + its test). | certain |
| 16 | `mod multiview` (whole module) | module | `app/src/docks.rs:2940` | `#[allow(dead_code)]`: no `Dock::Multiview` variant exists, so no call site can reach it. Tested, unwired. **(routed)** | Medium — it is the finished UI half of a pending wiring. | certain (dead) / pending feature |
| 17 | `Zone`, `meter_zone`, `zone_colour` | type + fns | `app/src/mixer.rs:413,420,433` | `#[allow(dead_code)] // ... the hold tick is now one dark token for all zones` — superseded by the single-token hold tick. **(routed)** | Low. | certain |
| 18 | `placed_rect` / `Placement` | fn + struct | `crates/ferrous-capture/src/cursor.rs:90,109` | `#[allow(dead_code)]`; the compositor draws the cursor itself, so the pure placement rule is never called (kept for its tests). **(routed)** | Low. | certain |
| 19 | `last_pointer` | pub method | `crates/ferrous-capture/src/dxgi.rs:1463` | `#[allow(dead_code)]`: "nothing in the capture path draws from it". **(routed)** | Low, but it preserves the last pointer report. | certain |
| 20 | `eric_toast` | fn | `app/src/helper.rs:1104` | Zero references; `helper.rs` is a crate-level `#![allow(dead_code)]` module awaiting app.rs hooks. **(routed)** | Low inside that lane. | certain |

### `#[allow(dead_code)]` verdicts (all 45 sites)

| Site | Verdict |
|------|---------|
| `app/src/eric.rs:27`, `helper.rs:18`, `onboarding.rs:32`, `preflight.rs:9` (crate-level) | **Live but unreachable** — whole modules written for the app.rs wiring lane (`docs/APP-ERIC.md`). Not dead code to delete; dead *wiring*. |
| `app/src/docks.rs:2939`, `filters_ui.rs:367`, `settings_ui/mod.rs:290,339` | Live but unreachable (call site owed by app.rs). |
| `app/src/settings_diff.rs:297,395,434,1482`, `settings_ui/capability.rs:143` | Used by the docs tables/tests only; the panel uses a sibling. Dead-but-tested. |
| `app/src/mixer.rs:412,419,432,1106,1125`, `widgets.rs:188`, `search.rs:6` | Genuinely unused in the shipped UI, kept for their tests (see table rows 14–15, 17). |
| `crates/ferrous-ffi/src/engine.rs:339`, `obs_properties.rs:507`, `outputs.rs:1804` | Compile-time assertions / ABI const pins. **Live.** |
| `crates/ferrous-filters-ffi/src/table.rs:43` | `PKind::Enum`, a documented placeholder for a future filter kind. Live-by-schema. |
| `crates/ferrous-link/src/mfdec.rs:109` | `Published.slot` — read by the tests that prove a held slot is never handed out twice. Test-only but load-bearing. |
| `crates/ferrous-loudness-ffi/src/dsp.rs:48` | `gain_at` — `#[cfg_attr(not(test), allow)]`; audit/test-only by design. |
| `crates/ferrous-mf-encode/src/lib.rs:138` | `Encoder::sink` — documented as intentionally unread until the stub is implemented. |
| `crates/ferrous-preflight-ffi/src/checks.rs:694,708` | One per OS (`cfg_attr(windows/not(windows))`); the other OS's parser. **Live per target.** |
| `crates/ferrous-vst3-ffi/src/lib.rs:673` | `auto_scale` non-Windows stub. Live per target. |
| `crates/ferrous-capture/src/cursor.rs:89,108`, `dxgi.rs:1462` | Rows 18–19 above. |
| `app/src/webdock.rs:12,21,48` | `cfg_attr(not(windows))`; live on Windows. |
| `qt-wgpu-share-spike/src/shared.rs:102` | Spike struct whose fields are the published handle; keeping them alive is the point. |
| `crates/ferrous-link/src/native.rs:25`, `crates/ferrous-vst3-ffi/src/editor.rs:8` | Platform-gated; live on Windows. |
| `vendor/egui/*` | Feature-gated upstream code; out of scope. |

### What grep calls dead but is not (the useful negative result)

`ferrous-vcam-source` (12 `fn`s: `ShutdownObject`, `DetachObject`, `GetService`,
`CreateInstance`, `RequestSample`, …), `ferrous-vst3` (20+: `getName`, `beginEdit`,
`restartComponent`, `getInt`, …), `ferrous-vst3-ffi/src/editor.rs:255-281`
(`onWheel`, `onKeyDown`, `onKeyUp`, `onFocus`) and `plugins/vst3-test-gain` (10) all have
**zero name references** and are **not dead**: they are `_Impl`/`Trait` methods dispatched
through a COM or VST3 vtable generated by `#[implement]`/`ComWrapper`. A name-based search
cannot see a vtable slot. Do not "clean" these.

Same class: `pake.rs:26-34` (`type Kdf`, `Mac`, `const M_BYTES`, `N_BYTES`) are required
associated items of `Spake2Ciphersuite`, not dead aliases.

---

## 2. `FERROUS_*` switches

156 env-like names appear in code strings; 43 of those are C ABI constants / cbindgen macros
(`FERROUS_*_H`, `FERROUS_OK`, `FERROUS_EV_*`, `FERROUS_OUTPUT_*`, `FERROUS_AUDIO_*`) and one
(`FERROUS_X1`) is a string in a diagnostics config test — not switches. The runtime switches:

### The six added tonight

| Switch | Reader | Effect when set | Documented? |
|--------|--------|-----------------|-------------|
| `FERROUS_STATIC_SKIP` | `engine/lib.rs:6762`; `examples/static_preview_measure.rs:81` | `0` disables the still-scene compose skip (compose every frame). Default on. | **No docs entry at all.** Only the code comment. Needs a row in `AUDIT-RENDER-PIPELINE.md`'s A/B table. |
| `FERROUS_COMPOSE_BASE` | `engine/lib.rs:6758` | non-empty, non-`0` → compose at the logical base size (pre-P0-6). | Yes: `AUDIT-RENDER-PIPELINE.md:1324,1937`. |
| `FERROUS_BENCH_ALLOC` | `examples/render_bench.rs:498` | non-`0` → counting global allocator, `alloc:` line. | Yes: `AUDIT-RENDER-PIPELINE.md:961,990,1017,1310`. |
| `FERROUS_LINK_ADAPT` | `link/src/sender.rs:276`; `examples/link_bench.rs:1544` | `0`/empty → disable the 1 Hz bandwidth/quality adaptation. | Yes: `AUDIT-LINK-FULL.md:153,854`, `LINK-QUALITY-MEASURED.md:28`. |
| `FERROUS_LINK_DECODE_PRIORITY` | `link/src/receiver.rs:3099` | **Default is now BelowNormal**; `normal`/`0`/`off` restores normal. | Was contradicted by `REBUILD-PROGRESS.md:407`, `LINK-PAIR.md:181` and `LINK-PAIR-MATRIX.md` §2; **all fixed 2026-12-08** (plus the `-L17` harness, which set the no-op `=below`). `AUDIT-LINK-FULL.md:159` already matched the code. |
| `FERROUS_NV12_FUSE` | `engine/lib.rs:6766` | `0` → old path (scale output, read BGRA back, convert on CPU). | Yes: `AUDIT-ENCODE-OUTPUT.md:482`, `AUDIT-RENDER-PIPELINE.md:1938`. |

### Orphaned switch (docs describe a switch nothing reads)

| Switch | Where it is claimed | Reality |
|--------|--------------------|---------|
| `FERROUS_RING_UNHELD_HZ` → **fixed (deleted from docs)** | `docs/wip/gpu/MATRIX.md:39,107-110` ("default 1", "`=0` restores the old every-frame behaviour"), `docs/wip/d1b/ANALYSIS.md:225` | **No reader anywhere** - not Rust, not C++, not QML - and the mechanism it toggled is gone too: `ring_write_due`, `RING_LEASE_GRACE_FRAMES` and `ring_request_counts_as_consumer` have no definition in the tree; the current rule is `preview_target_due` (`engine/lib.rs:6093`, one frame per unheld generation). A `=0` vs default A/B would compare two identical runs. Decision: **the switch is dead, not missing a reader** - the paragraphs were deleted 2026-12-08 and replaced with a dated note. |

### Doc-only switches that were never implemented (proposals, not lies — but spec rot)

`FERROUS_RING_TEXEL_COPY` (`pane-slot/DESIGN.md:318`), `FERROUS_BENCH_PANE_RING`
(`pane-slot/DESIGN.md:386`), `FERROUS_COMPOSE_AT_OUTPUT` (`AUDIT-ENCODE-OUTPUT.md:481`),
`FERROUS_ENCODER_NV12_SHADER` (`wip/nv12/ANALYSIS.md:429,507`),
`FERROUS_ENCODER_NV12_TEXTURE` (`wip/nv12-texture/PATH.md:591`),
`FERROUS_NVENC_FAIL_AFTER` (`AUDIT-ENCODE-OUTPUT.md:1070`, phrase "or add a … debug switch").
Each is written as a future option ("behind X", "can land behind", "add"), so no code is
missing — but a reader cannot tell them from real switches. `MATRIX.md` is the exception
because it states one as existing.

### Undocumented live switches (work, not dead)

`FERROUS_NO_VP_FLUSH` (`nvenc/fabric.rs:1065`), `FERROUS_FILTER_PREVIEW_RING_FPS`
(`ui-qt/enginebridge.cpp:5652`), `FERROUS_BENCH_VERTICAL_PREVIEW`
(`render_bench.rs:1035`), `FERROUS_BENCH_MV_TILE_W` (only `FERROUS_MV_TILE_W` is documented),
`FERROUS_MV_TILE_FPS`, `FERROUS_CAPTURE_SDR`, `FERROUS_BROWSER{,_PNG,_JPEG,_JPEG_QUALITY,_LOSSLESS}`,
`FERROUS_FFMPEG`, `FERROUS_FFMPEG_CAMERA`, `FERROUS_FORCE_GPU`, `FERROUS_LOG_LEVEL`,
`FERROUS_LOG_MAX_BYTES`, `FERROUS_LOG_KEEP`, `FERROUS_NVENC_MULTIPASS`,
`FERROUS_NVENC_STATIC_SECS`, `FERROUS_NVENC_TUNING`, `FERROUS_VST3_PATH`, plus the
`FERROUS_*_DLL` overrides read by `ui-qt/*.cpp` (documented only in `ui-qt/README.md`).

### Complete reader map (grouped; every name verified to have a reader)

| Area | Switches → reader |
|------|-------------------|
| Bench | `BENCH_AB`/`_AB_HOLD` (`render_bench.rs:1165,1171`), `BENCH_IDLE` (`:1032`), `BENCH_MV{,_TILES,_COLUMNS,_TILE_W}` (`:568,569,574,581`), `BENCH_PROJECTOR_{COUNT,FPS,PREWARM}` (`:361,1240,1246`), `BENCH_RING_AUX` (`:1095`), `BENCH_RING_FPS` (`:1045`), `BENCH_STUDIO_{FPS,HOLD,SHARE}` (`:1111,1110,846`), `BENCH_VERTICAL_PREVIEW` (`:1035`), `MV_TILE_W`/`MV_TILE_FPS` (`multiview_tile_bench.rs:84,89`), `BENCH_STATIC` (`link_bench.rs:409`), `BENCH_LOG`/`BENCH_SIZE`/`BENCH_STRESS` (`qt-spike/main.cpp:85,110,105`) |
| Capture | `CAPTURE_STATS` (`browser.rs:1004`, `dxgi.rs:1486`, `mfmedia.rs:170`, `wgc.rs:1235`), `CAPTURE_HOLD_DXGI` (`dxgi.rs:1028`), `CAPTURE_SDR` (`wgc.rs:1228`), `BROWSER*` (`browser.rs:35,508,980,981,987`), `FFMPEG` (`encode/probe.rs:517`), `FFMPEG_MEDIA`/`_CAMERA` (`capture/lib.rs:275,341`) |
| Render | `GPU_STATS` (`render/gpu.rs:4482` + engine/benches), `PERF_LOG` (10 sites), `NO_DAMAGE`/`DAMAGE_DEBUG`/`NO_STATIC_PREFIX`/`NO_FILTER_FUSION` (`gpu.rs:4521,4522,4527,4537`), `ENCODER_SLOT_SHARED` (`gpu.rs:1109`), `NV12_SCALE` (`gpu.rs:8853`), `REBUILD_EXPERIMENT` (`gpu.rs:4197`), `REBUILD_STORM` (`health.rs:353`), `REBUILD_TRACE` (`engine:9330`), `FORCE_DEVICE_LOSS` (`health.rs:170`), `FORCE_GPU` (`render/lib.rs:285`), `NO_LOOP_RESTART` (`engine:6307`), `SHARED_CANVAS` (`engine:6807`), `LINK_GPU_YUV` (`engine:812`), `STUDIO_FORCE_AVAILABLE` (`studio.rs:44`), `GPU_PREVIEW` (`app/preview.rs:329`) |
| Encode | `NVENC_MULTIPASS` (`encoder.rs:543`), `NVENC_BREF` (`:637`), `NVENC_LOOKAHEAD` (`lib.rs:273,308,363`), `NVENC_STATIC_SECS` (`session.rs:1026`), `NVENC_TUNING` (`lib.rs:586`), `SKIP_VP_BLIT` (`fabric.rs:1032`), `NO_VP_FLUSH` (`fabric.rs:1065`) |
| Link | `LINK_ADAPT` (`sender.rs:276`), `LINK_DECODE_PRIORITY` (`receiver.rs:3099`), `LINK_FFMPEG` (`receiver.rs:3710`), `LINK_STATS` (`receiver.rs:1644`), `LINK_RCVBUF`/`SNDBUF` (`protocol.rs:188,191`) |
| Logging | `LOG_DIR` (`logging.rs:55`), `LOG_LEVEL`/`LOG_MAX_BYTES`/`LOG_KEEP` (`logging.rs:144,633,634`), `STARTUP_LOG` (`app/startup.rs:23`) |
| Paths/config | `CONFIG_DIR` (`core/paths.rs:9`, config/migrate/templates FFI, `ui-qt/main.cpp:518`), `TEMPLATES_DIR` (`templates/store.rs:39`), `VST3_CACHE` (`vst3/cache.rs:35`), `UPDATE_CHANNEL`/`UPDATE_MANIFEST_URL` (`app/update.rs:471,498`; `ui-qt/updatebridge.cpp:196,228`), `OBS_HOST`/`OBS_DIR` (`obs/lib.rs:41,61`), `QT_PROFILE_DIR` (`ui-qt/profilestore.cpp:100`), `TEXT_SCALE` (`ui-qt/textscalebridge.h:52`) |
| Qt UI | `KEEP_RING` (`sharedpreviewcontroller.cpp:199`, `verticalpreviewcontroller.cpp:163`), `OCCLUSION_LOG` (`enginebridge.cpp:59`), `PREVIEW_RING_FPS` (`enginebridge.cpp:5424`), `FILTER_PREVIEW_RING_FPS` (`:5652`), `VERTICAL_RING_FPS` (`:5852`), `PROJECTOR_RING_FPS` (`projectorwindow.cpp:1858`), `SOURCE_PROJECTOR_FPS` (`sourceprojectorwindow.cpp:55`), `COMMIT_LOG` (`main.cpp:77`), `FFI_DLL` **and the typo alias `FERRROUS_FFI_DLL`** (`enginebridge.cpp:1157,1159` — deliberate, both spellings accepted) |
| App | `DOCK_SCRUB` (`app/app/mod.rs:547`) |
| Tests only | `FAKE_{OBS_HOST,CRASH,SPAWN_LOG,DIE_AFTER_CREATE,BAD_EPOCH}`, `M1_CHECK`, `TEST_{OBS_HOST,SPAWN_LOG,HOST_MODE,LIST,PROPS,MEDIA,MEDIA_DIR}`, `DIAG_TEST_{ALLOWED,NOT_ALLOWED,TOKEN}`, `FULL_VOLUME`, `REPLAY_RING`, `WEBDOCK_REQUIRE_RUNTIME`, `AUTOTUNE` |
| Build-time, not runtime | CMake cache vars `FERROUS_POWERSHELL`, `FERROUS_ICON_COLORS`, `FERROUS_QML_FILES`; `FERROUS_VCVARS` in `tests/header/check.bat`; `FERROUS_*_H` are cbindgen include guards |

---

## 3. Superseded paths (not found by clippy)

| Item | file:line | Finding |
|------|-----------|---------|
| `Settings::repair_encoder_presets` | `core/settings.rs:1567` vs `:1906-1925` | Two implementations of one rule; the named method is the dead one (row 1). |
| `ferrous-plugins::load_dirs` | `plugins/lib.rs:257` vs `engine/lib.rs:3101` | Synchronous loader superseded by `start_discovery`; the function and its doc survived. |
| `STUDIO_PREVIEW_PUBLISHED: bool = true` | `engine/studio.rs:36`, guarded at `engine/lib.rs:3410` | Const is always `true`, so the "preview target not published in this build" arm is unreachable. **(routed)** |
| `PREVIEW_CLEAR: bool = false` | `render/gpu.rs:8560` | Always-false switch feeding `preview_load_op(bool)`; the clear branch is unreachable in production (tests exercise both). **(routed)** |
| `ferrous-ffgpu`, `ferrous-mf-encode` | `Cargo.toml:49,8` | No workspace crate depends on either; both are self-documented scaffolds ("not wired into anything", "scaffold only"). Intentional, but they are the two crates a "dead crate" scan would flag. |
| `PictureInput::D3D11Texture`, `LossKind::Stalls` | see rows 6–7 | Variants nothing constructs. |

No `if false`, `cfg!(any())`, `todo!`/`unimplemented!()` in non-test code, and no
`#[allow(unreachable_*)]` anywhere.

---

## 4. Unused dependencies (all fixed and build-verified)

Found by `git grep -o -w` over every `.rs` under each crate (src, tests, examples, build.rs)
plus the workspace's forced `unused_crate_dependencies` / cargo `unused_dependencies` lint.

| Crate | Dep | Fix |
|-------|-----|-----|
| `ferrous-chatrules-ffi` | `serde` | removed (uses `serde_json` only) |
| `ferrous-diagnostics-ffi` | `anyhow` | removed |
| `ferrous-loudness-ffi` | `serde` | removed |
| `ferrous-multiview-ffi` | `serde` | removed |
| `ferrous-obsimport-ffi` | `anyhow` | removed |
| `ferrous-preflight-ffi` | `anyhow` | removed |
| `ferrous-remote-dispatch-ffi` | `log` | removed (no `log::`/macros in the crate) |
| `ferrous-scenecheck-ffi` | `serde` | removed |
| `ferrous-streamservices-ffi` | `serde` | removed; the manifest comment ("nothing beyond serde") corrected |
| `ferrous-vertical-ffi` | `serde` | removed |
| `ferrous-vst3-ffi` | `libloading` (dev) | removed (no test loads a DLL by hand) |
| `ferrous-ffgpu` | `serde_json` | **moved to `[dev-dependencies]`** — used only by `#[cfg(test)]` round-trip tests, so the lib built without it |

Left alone, with evidence: `ferrous-config-ffi` `anyhow` — zero `.rs` references, but the
crate is being edited by another lane right now (`src/schema.rs`). Note cargo's manifest lint
did **not** flag it even though it flags `ferrous-ffgpu`'s; the reason is unproven (I did not
experiment on a crate another lane holds).

After the fixes, `cargo check --workspace` reports **zero** unused-dependency warnings.

---

## 5. Duplicated implementations (the next `strip_key`/`LABEL_W`)

| Duplicate | Copies | Sites |
|-----------|--------|-------|
| `Settings::repair_encoder_presets` == inline migration loop | 2 → **1** | **Fixed 2026-12-08**: the migration now calls the method (`core/settings.rs:1906-1917`) and only mirrors its `(path, value)` result into the document; the inline loop and the now-unused `preset_correction` import in `mod migration` were removed. `cargo check`/`test`/`clippy`/`fmt -p ferrous-core` all pass. |
| `panic_message` / `panic_text` — **byte-identical** | **24** | `{automation,autotune,chatrules,config,diagnostics,filters,hotkeys,loudness,migrate,multiview,obsimport,preflight,remote,scenecheck,streamservices,templates,tiktok,update,vertical,vst3,watchdog,webdock}/src/error.rs` (one each) + `ferrous-ffi/src/error.rs:63` + `autotune-ffi/src/session.rs:290` (`panic_text`). One shared helper in a tiny crate would delete ~120 lines. |
| `now` / `now_stamp` (unix seconds) | 4 | `app/clipboard_image.rs:126`, `app/report.rs:248`, `config-ffi/src/presets.rs:78`, `filters-ffi/src/presets.rs:87` |
| `config_dir` / `config_dir_readonly` (`FERROUS_CONFIG_DIR` else AppData) | 2 | `config-ffi/src/dirs.rs:9`, `migrate-ffi/src/io.rs:23` |
| cache-entry fingerprint `of` / `of_file` | 2 | `plugins/src/cache.rs:43`, `vst3/src/cache.rs:52` |
| `record_encode` / `record_encode_submit` (encode-ms EWMA) | 2 | `nvenc/src/lib.rs:788`, `output/stats.rs:425` — **drifted risk**: one lives in the encoder crate, one in output stats. |
| `KsProperty` / `KsMethod` / `KsEvent` stubs | 6 (3 × 2 impls) | `vcam-source/src/source.rs:623,633,643` and `:811,821,831` |
| `label_of` / `output_mode_name` | 2 | `app/app/mod.rs:2138`, `app/settings_ui/output.rs:30` **(routed)** |
| sRGB→linear `linear` / `srgb_linear` | 2 | `app/mixer.rs:3279`, `app/settings_ui/a11y.rs:8` **(routed)** |
| `focus_row_label` / `focus_text` | 2 | `app/settings_ui/widgets.rs:430,440` **(routed)** |

---

## 6. Dead docs

| Doc | Claim that is no longer true |
|-----|------------------------------|
| `docs/STARTUP-UI-BUDGET.md:120-123` (§S6) | "`lib.rs:812-818` calls `ferrous_plugins::load_dirs(default_dirs())` under a `Once`" — the engine now calls `start_discovery(...)` at `lib.rs:3101`, and `load_dirs` has no callers at all. The "Where" and line numbers are pre-fix. |
| `docs/REBUILD-PROGRESS.md:407` → **fixed** | Said "open, opt-in … the default stays normal"; now says in, on by default, `=normal`/`0`/`off` is the escape, and the pair owes the confirmation run (default vs `=normal`). |
| `docs/LINK-PAIR.md:178,181` → **fixed** | Told the operator to run `-L17` with `FERROUS_LINK_DECODE_PRIORITY=below` (a no-op) and "compare it with row 1". Now: **default (below-normal) vs `=normal`**, with the row's expectation restated. |
| `docs/wip/perf/LINK-PAIR-MATRIX.md:150-212` → **fixed** | The whole §2 was pre-decision ("opt-in", "off by default", "turn it on only if B beats A", `=below` in the A/B script). Now: default below-normal, B = `=normal`, decision rule inverted to *revert only if the normal round wins*, and the script restores the env var. |
| `tools/link-pair.ps1:47-50,1867,1875-1877,1882-1887,1897-1900` → **fixed** | The `-L17` harness round set `FERROUS_LINK_DECODE_PRIORITY='below'` — identical to the row-1 default, so p99 delta was 0 and the old `p99 < 0` gate would have **failed** the row. Round now uses `normal`; p99 check inverted to "the normal round must not beat the default by ≥ 1.0 ms" (the matrix's threshold); labels and `.PARAMETER` doc updated. PowerShell parse check passes. |
| `docs/wip/gpu/MATRIX.md:37-40,101-111` → **fixed** | Presented `FERROUS_RING_UNHELD_HZ` as a working switch with a default and a `=0` mode; neither the switch nor the mechanism it toggled (`ring_write_due`, `RING_LEASE_GRACE_FRAMES`) exists in the tree. Paragraph replaced with a dated removal note pointing at `preview_target_due` (`engine/lib.rs:6089`). |
| `docs/wip/d1b/ANALYSIS.md:224-226` → **fixed** | Named the same non-existent unheld-Hz bench; now names only `FERROUS_KEEP_RING` and records why. |
| `crates/ferrous-plugins/src/lib.rs:255` | "it exists for tools, tests and the synchronous path" — none of the three call it. |
| `crates/ferrous-multiview/src/lib.rs:19` | "for callers that log what they loaded" — no caller. |
| `crates/ferrous-core/src/settings.rs:1562-1566`, `docs/POLISH-LEDGER.md:18`, `docs/SETTINGS-DEFAULTS.md:282` → **fixed** | Named `Settings::repair_encoder_presets` as the code that runs on load while the load path ran an inline copy. The method is now the one implementation the migration calls, so all three statements are true without edits. |
| `crates/ferrous-chatrules-ffi/README.md:10` → **fixed** | Listed `regex`, `serde` (neither is a dependency; `regex` was already gone). |
| `crates/ferrous-loudness-ffi/README.md:6` → **fixed** | Listed `serde`. |

---

## 7. Changes made (all verified unless marked)

### Code

| File | Change | Verification |
|------|--------|--------------|
| `crates/ferrous-core/src/settings.rs` | **single implementation**: the migration calls `settings.repair_encoder_presets()` (`:1906-1917`) and mirrors its `(path, value)` result into the document; the inline loop and the now-unused `preset_correction` import in `mod migration` are gone | `cargo check -p ferrous-core` → ok; `cargo test -p ferrous-core` → **115 passed, 0 failed**; `cargo clippy -p ferrous-core --all-targets -D warnings` → clean; `cargo fmt -p ferrous-core -- --check` → clean |
| 11 × `crates/ferrous-*/Cargo.toml` | removed one unused `[dependencies]` line each (table §4) | `cargo check --workspace` → `Finished`; `cargo clippy -p <each> --no-deps --all-targets -- -D warnings` → zero warnings |
| `crates/ferrous-ffgpu/Cargo.toml` | `serde_json` `[dependencies]` → `[dev-dependencies]` | same; `cargo clippy -p ferrous-ffgpu --all-targets -D warnings` passed, which compiles the tests that use it |
| `crates/ferrous-streamservices-ffi/Cargo.toml` | comment "nothing beyond serde" corrected | same |

### Docs / harness

| File | Change |
|------|--------|
| `docs/REBUILD-PROGRESS.md:407` | L17 row: in / on by default, `=normal` escape, pair owes confirmation |
| `docs/LINK-PAIR.md:178,181` | `-L17` row and prose: **default (below-normal) vs `=normal`** |
| `docs/wip/perf/LINK-PAIR-MATRIX.md:150-212` | §2 rewritten post-decision: default below-normal, B = `normal`, decision rule inverted, env var restored after the script |
| `tools/link-pair.ps1:47-50,1867,1875-1877,1882-1887,1897-1900` | `-L17` round uses `normal`; p99 gate inverted to "normal must not beat the default by ≥1.0 ms"; labels/doc updated; parse-checked |
| `docs/wip/gpu/MATRIX.md:37-40,101-111` | `FERROUS_RING_UNHELD_HZ` paragraphs deleted, dated removal note pointing at `preview_target_due` |
| `docs/wip/d1b/ANALYSIS.md:224-226` | same mention corrected |
| `crates/ferrous-chatrules-ffi/README.md`, `crates/ferrous-loudness-ffi/README.md` | dependency sentences corrected |

Proof nothing referenced the removed dependencies: `git grep -o -w -E '<dep>' --
':(glob)crates/<crate>/**/*.rs'` → **0 hits** over src, tests, examples and build.rs; the
derive/macro forms (`Serialize`/`Deserialize`, `log::`/`warn!`/`info!`) were grepped separately;
`cargo check --workspace` compiles every crate and the workspace's forced
`unused_crate_dependencies` lint is now silent.

Not removed (deliberately): everything `pub`, everything `#[no_mangle]`, every ABI const,
every vtable/trait-impl method, every item an env var or the Qt shell reaches.

## 8. Not proven

- **Full-workspace clippy still does not finish**: it stops in another lane's in-flight edit,
  `crates/ferrous-output/src/lifecycle.rs:386` — `error[E0063]: missing field 'replay' in
  initializer of 'lifecycle::Lifecycle'`. Unrelated to this hunt; re-run once that lane lands.
  `ferrous-core` (the one crate changed in this pass) is clippy-clean and its tests pass.
- **Qt/C++ not compiled** — the `ui-qt` rows (switch readers, `FERRR…` typo alias) are grep
  evidence only.
- **Only `ferrous-core` tests were run** (115). The other crates were `check`/`clippy`-only.
- **No harness run**: the corrected `-L17` path is parse-checked, not executed (it needs the
  two-machine pair and ~2 × 120 s).
- Field-level deadness beyond the one row found is not exhaustively proven: a field that is
  written but never read is invisible to `dead_code` (row 8 is the example), and a
  whole-tree field scan produced 333 candidates that are overwhelmingly `#[repr(C)]` layout
  fields and RAII guards that must stay.

## 9. What is left (routed or decided elsewhere)

**A. The 24 copy-pasted `panic_message` helpers** — byte-identical, one per FFI crate
(`*/src/error.rs`) plus `autotune-ffi/src/session.rs:290` (`panic_text`) and
`ferrous-ffi/src/error.rs:63` (`pub(crate)`). **Unification attempted 2026-12-08 and stopped:
there is no shared home.** The only dependency common to all 23 crates is `log`; `ferrous-core`
is a dependency of just 9 of them, and four (`automation-ffi`, `chatrules-ffi`, `multiview-ffi`,
`update-ffi`) document "no ferrous-core" as a design property (it would drag `rayon`,
`windows`, `dirs` into crates that build and test on any OS). Verified before stopping: all 24
bodies are identical after whitespace normalisation (the only differences are
`std::any::Any` vs `Any` in one signature and `pub(crate)` on one), none is `#[no_mangle]` /
`extern "C"`, none is re-exported, and no call site trims or rewrites the message. So the
blocker is the missing edge, not divergence.

**The option, for the owner:** a new zero-dependency leaf crate (e.g. `ferrous-ffi-error`)
holding `pub fn panic_message(payload: &(dyn Any + Send)) -> String`, added to the 23 crates;
24 copies (~110 lines) deleted, one workspace member and 23 path edges added. Not done here
because the brief says not to create a new dependency edge that bloats the tree.

**B. The dead items in routed files** (read-only for this hunt):

| Item | file:line | Owner |
|------|-----------|-------|
| `Tone::Record`, `Tone::Ghost` | `app/src/widgets.rs:192-195` | app lane |
| `search_hits` | `app/src/settings_ui/search.rs:7` | app lane |
| `mod multiview` (unwired) | `app/src/docks.rs:2940` | app lane |
| `Zone` / `meter_zone` / `zone_colour` | `app/src/mixer.rs:413,420,433` | app lane |
| `eric_toast` | `app/src/helper.rs:1104` | app lane |
| `placed_rect` / `Placement` | `crates/ferrous-capture/src/cursor.rs:90,109` | capture lane |
| `last_pointer` | `crates/ferrous-capture/src/dxgi.rs:1463` | capture lane |
| `LossKind::Stalls` (never constructed) | `crates/ferrous-render/src/health.rs:20` | render lane |

**C. Four that need a product decision, not a cleanup:**

1. `Shared::latency_changed` (`crates/ferrous-vst3/src/lib.rs:732`) — written on
   `restartComponent(kLatencyChanged)` and never read. Either the host re-queries the plugin's
   latency or the field and the branch go; removing it hides the gap.
2. `PictureInput::D3D11Texture` (`crates/ferrous-mf-encode/src/interop.rs:20`) — never
   constructed; keep until the MF backend leaves scaffold, or prune it with the crate.
3. `ferrous-ffgpu` and `ferrous-mf-encode` as workspace members — no crate depends on either;
   both are self-documented scaffolds. Keep (planned work) or archive them as a unit.
4. `STUDIO_PREVIEW_PUBLISHED` (`engine/studio.rs:36`, always `true`) and the unreachable
   "preview target not published" arm it guards — drop the const and the arm, or make it a
   feature; engine lane.

