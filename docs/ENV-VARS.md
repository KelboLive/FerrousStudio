# Environment variables

Generated from the current tree by `tools/generate-env-index.py`; do not edit by hand.
One row per `FERROUS_*` variable read in code, with the file and line that reads it.
The value each variable takes is decided at the read site — read the line before changing
a default.

**Total variables:** 108

| variable | read at |
|---|---|
| `FERROUS_AUTOTUNE` | `crates\ferrous-bench\src\autotune.rs:774` |
| `FERROUS_BENCH_AB` | `crates\ferrous-engine\examples\render_bench.rs:1855` |
| `FERROUS_BENCH_AB_HOLD` | `crates\ferrous-engine\examples\render_bench.rs:1861` |
| `FERROUS_BENCH_ALLOC` | `crates\ferrous-engine\examples\render_bench.rs:883` |
| `FERROUS_BENCH_ALLOC_TRACE` | `crates\ferrous-engine\examples\render_bench.rs:889` |
| `FERROUS_BENCH_BASE` | `crates\ferrous-engine\examples\render_bench.rs:999` |
| `FERROUS_BENCH_FILTER_CHAIN` | `crates\ferrous-engine\examples\render_bench.rs:1349` |
| `FERROUS_BENCH_FILTER_IDENTITY` | `crates\ferrous-engine\examples\render_bench.rs:1360` |
| `FERROUS_BENCH_FILTER_LAYERS` | `crates\ferrous-engine\examples\render_bench.rs:1354` |
| `FERROUS_BENCH_FILTER_OFFSCREEN` | `crates\ferrous-engine\examples\render_bench.rs:1362` |
| `FERROUS_BENCH_FILTER_UNDER` | `crates\ferrous-engine\examples\render_bench.rs:1379` |
| `FERROUS_BENCH_IDLE` | `crates\ferrous-engine\examples\render_bench.rs:1668` |
| `FERROUS_BENCH_MV` | `crates\ferrous-engine\examples\render_bench.rs:977` |
| `FERROUS_BENCH_MV_COLUMNS` | `crates\ferrous-engine\examples\render_bench.rs:983` |
| `FERROUS_BENCH_MV_TILES` | `crates\ferrous-engine\examples\render_bench.rs:978` |
| `FERROUS_BENCH_MV_TILE_W` | `crates\ferrous-engine\examples\render_bench.rs:990` |
| `FERROUS_BENCH_OCCLUDED_LAYERS` | `crates\ferrous-engine\examples\render_bench.rs:1164` |
| `FERROUS_BENCH_OCCLUDER` | `crates\ferrous-engine\examples\render_bench.rs:1186` |
| `FERROUS_BENCH_PREVIEW_FPS` | `crates\ferrous-engine\examples\render_bench.rs:973` |
| `FERROUS_BENCH_PREVIEW_WIDTH` | `crates\ferrous-engine\examples\render_bench.rs:968`, `crates\ferrous-engine\examples\render_bench.rs:1682` |
| `FERROUS_BENCH_PROJECTOR_COUNT` | `crates\ferrous-engine\examples\render_bench.rs:442` |
| `FERROUS_BENCH_PROJECTOR_FPS` | `crates\ferrous-engine\examples\render_bench.rs:1930` |
| `FERROUS_BENCH_PROJECTOR_PREWARM` | `crates\ferrous-engine\examples\render_bench.rs:1936` |
| `FERROUS_BENCH_RING_AUX` | `crates\ferrous-engine\examples\render_bench.rs:1785` |
| `FERROUS_BENCH_RING_FPS` | `crates\ferrous-engine\examples\render_bench.rs:1699` |
| `FERROUS_BENCH_STATIC` | `crates\ferrous-link\examples\link_bench.rs:409` |
| `FERROUS_BENCH_STUDIO_FPS` | `crates\ferrous-engine\examples\render_bench.rs:1801` |
| `FERROUS_BENCH_STUDIO_HOLD` | `crates\ferrous-engine\examples\render_bench.rs:1800` |
| `FERROUS_BENCH_STUDIO_SHARE` | `crates\ferrous-engine\examples\render_bench.rs:1481` |
| `FERROUS_BENCH_TRANSITION_HOLD` | `crates\ferrous-engine\examples\render_bench.rs:1677` |
| `FERROUS_BENCH_VERTICAL_PREVIEW` | `crates\ferrous-engine\examples\render_bench.rs:1672` |
| `FERROUS_BROWSER` | `crates\ferrous-capture\src\browser.rs:36` |
| `FERROUS_BROWSER_GPU` | `crates\ferrous-capture\src\browser.rs:1298` |
| `FERROUS_BROWSER_JPEG` | `crates\ferrous-capture\src\browser.rs:1724` |
| `FERROUS_BROWSER_JPEG_QUALITY` | `crates\ferrous-capture\src\browser.rs:732` |
| `FERROUS_BROWSER_LOSSLESS` | `crates\ferrous-capture\src\browser.rs:1718` |
| `FERROUS_BROWSER_PNG` | `crates\ferrous-capture\src\browser.rs:1717` |
| `FERROUS_BROWSER_WEBP` | `crates\ferrous-capture\src\browser.rs:1716` |
| `FERROUS_CAPTURE_SDR` | `crates\ferrous-capture\src\wgc.rs:1768` |
| `FERROUS_CAPTURE_STATS` | `crates\ferrous-capture\src\browser.rs:1744`, `crates\ferrous-capture\src\dxgi.rs:1379`, `crates\ferrous-capture\src\mfmedia.rs:234`, `crates\ferrous-capture\src\webview_host.rs:523`, `crates\ferrous-capture\src\wgc.rs:1785` |
| `FERROUS_COMPOSE_BASE` | `crates\ferrous-engine\src\lib.rs:6940` |
| `FERROUS_CONFIG_DIR` | `crates\ferrous-core\src\paths.rs:13`, `crates\ferrous-engine\tests\startup_s6_marks.rs:54` |
| `FERROUS_DAMAGE_DEBUG` | `crates\ferrous-render\src\gpu.rs:3423` |
| `FERROUS_DOCK_SCRUB` | `app\src\app\mod.rs:692` |
| `FERROUS_ENCODER_SLOT_SHARED` | `crates\ferrous-render\src\gpu.rs:1157` |
| `FERROUS_FAKE_BAD_EPOCH` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:199` |
| `FERROUS_FAKE_CRASH` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:176` |
| `FERROUS_FAKE_DIE_AFTER_CREATE` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:198` |
| `FERROUS_FAKE_OBS_HOST` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:63` |
| `FERROUS_FAKE_SPAWN_LOG` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:134` |
| `FERROUS_FFMPEG` | `crates\ferrous-encode\src\probe.rs:559` |
| `FERROUS_FFMPEG_CAMERA` | `crates\ferrous-capture\src\lib.rs:393` |
| `FERROUS_FFMPEG_MEDIA` | `crates\ferrous-capture\src\lib.rs:325` |
| `FERROUS_FORCE_DEVICE_LOSS` | `crates\ferrous-engine\examples\device_loss_probe.rs:147`, `crates\ferrous-render\src\health.rs:170` |
| `FERROUS_FORCE_GPU` | `crates\ferrous-engine\tests\record_e2e.rs:1046`, `crates\ferrous-render\src\lib.rs:556` |
| `FERROUS_FULL_VOLUME` | `crates\ferrous-output\tests\full_volume.rs:39` |
| `FERROUS_GPU_PREVIEW` | `app\src\app\preview.rs:419` |
| `FERROUS_GPU_SETTLE` | `crates\ferrous-nvenc\src\settle.rs:57` |
| `FERROUS_GPU_STATS` | `crates\ferrous-engine\examples\multiview_tile_bench.rs:97`, `crates\ferrous-engine\examples\render_bench.rs:900`, `crates\ferrous-link\src\mfdec.rs:917`, `crates\ferrous-render\src\gpu.rs:3375` |
| `FERROUS_LINK_ADAPT` | `crates\ferrous-link\examples\link_bench.rs:1544`, `crates\ferrous-link\src\sender.rs:276` |
| `FERROUS_LINK_DECODE_PRIORITY` | `crates\ferrous-link\src\receiver.rs:3385` |
| `FERROUS_LINK_FFMPEG` | `crates\ferrous-link\src\receiver.rs:3917` |
| `FERROUS_LINK_GPU_YUV` | `crates\ferrous-engine\src\lib.rs:861` |
| `FERROUS_LINK_STATS` | `crates\ferrous-link\src\receiver.rs:1851` |
| `FERROUS_LOG_DIR` | `crates\ferrous-engine\src\logging.rs:55`, `crates\ferrous-engine\src\logging.rs:618` |
| `FERROUS_LOG_KEEP` | `crates\ferrous-engine\src\logging.rs:634` |
| `FERROUS_LOG_MAX_BYTES` | `crates\ferrous-engine\src\logging.rs:633` |
| `FERROUS_M1_CHECK` | `crates\ferrous-engine\tests\obs_recovery_e2e.rs:68` |
| `FERROUS_MF_KEEP` | `crates\ferrous-mf-encode\src\check.rs:228` |
| `FERROUS_MV_TILE_FPS` | `crates\ferrous-engine\examples\multiview_tile_bench.rs:89` |
| `FERROUS_MV_TILE_W` | `crates\ferrous-engine\examples\multiview_tile_bench.rs:84` |
| `FERROUS_NO_DAMAGE` | `crates\ferrous-render\src\gpu.rs:3422` |
| `FERROUS_NO_FILTER_FUSION` | `crates\ferrous-render\src\gpu.rs:3438` |
| `FERROUS_NO_LAYER_CULL` | `crates\ferrous-render\src\lib.rs:362` |
| `FERROUS_NO_LOOP_RESTART` | `crates\ferrous-engine\src\lib.rs:6452` |
| `FERROUS_NO_SOURCE_SHARE` | `crates\ferrous-render\src\gpu.rs:3399` |
| `FERROUS_NO_STATIC_PREFIX` | `crates\ferrous-render\src\gpu.rs:3428` |
| `FERROUS_NO_VP_FLUSH` | `crates\ferrous-nvenc\src\fabric.rs:1088` |
| `FERROUS_NV12_FUSE` | `crates\ferrous-engine\src\lib.rs:6948` |
| `FERROUS_NV12_SCALE` | `crates\ferrous-render\src\gpu.rs:7927` |
| `FERROUS_NVENC_BREF` | `crates\ferrous-nvenc\src\encoder.rs:660` |
| `FERROUS_NVENC_LOOKAHEAD` | `crates\ferrous-nvenc\src\lib.rs:287`, `crates\ferrous-nvenc\src\lib.rs:322` |
| `FERROUS_NVENC_MULTIPASS` | `crates\ferrous-nvenc\src\encoder.rs:550` |
| `FERROUS_NVENC_STATIC_SECS` | `crates\ferrous-nvenc\src\session.rs:1022` |
| `FERROUS_NVENC_TUNING` | `crates\ferrous-nvenc\src\lib.rs:615` |
| `FERROUS_OBS_DIR` | `crates\ferrous-obs\src\lib.rs:61` |
| `FERROUS_OBS_HOST` | `crates\ferrous-obs\src\lib.rs:41`, `crates\ferrous-obs\tests\host_requests.rs:549` |
| `FERROUS_PERF_LOG` | `app\src\app\mod.rs:1443`, `crates\ferrous-engine\src\lib.rs:6908`, `crates\ferrous-link\src\receiver.rs:3920`, `crates\ferrous-link\src\sender.rs:2653`, `crates\ferrous-output\src\lib.rs:1371`, `crates\ferrous-sysmon\src\lib.rs:143` |
| `FERROUS_PNG_BENCH_URL` | `crates\ferrous-capture\src\browser.rs:2743` |
| `FERROUS_PROBE_ROW` | `crates\ferrous-capture\src\mfmedia.rs:1287` |
| `FERROUS_REBUILD_EXPERIMENT` | `crates\ferrous-render\src\gpu.rs:3098` |
| `FERROUS_REBUILD_STORM` | `crates\ferrous-engine\examples\device_loss_probe.rs:162`, `crates\ferrous-render\src\health.rs:353` |
| `FERROUS_REBUILD_TRACE` | `crates\ferrous-engine\examples\device_loss_probe.rs:166`, `crates\ferrous-engine\src\lib.rs:9927` |
| `FERROUS_REPLAY_RING` | `crates\ferrous-output\tests\replay_save_cost.rs:28` |
| `FERROUS_SEG_DEBUG` | `crates\ferrous-render\src\gpu\timing.rs:224` |
| `FERROUS_SHARED_CANVAS` | `crates\ferrous-engine\src\lib.rs:6995` |
| `FERROUS_SKIP_VP_BLIT` | `crates\ferrous-nvenc\src\fabric.rs:1054` |
| `FERROUS_STATIC_SKIP` | `crates\ferrous-engine\examples\static_preview_measure.rs:81`, `crates\ferrous-engine\src\lib.rs:6944` |
| `FERROUS_STUDIO_FORCE_AVAILABLE` | `crates\ferrous-engine\src\studio.rs:44` |
| `FERROUS_TEST_CAMERA` | `crates\ferrous-capture\src\mfcam.rs:1193` |
| `FERROUS_TEST_LIST` | `crates\ferrous-obs\tests\host_requests.rs:132` |
| `FERROUS_TEST_MEDIA` | `crates\ferrous-capture\src\mfmedia.rs:1197`, `crates\ferrous-capture\src\mfmedia.rs:1277` |
| `FERROUS_TEST_MEDIA_DIR` | `crates\ferrous-capture\src\mfmedia.rs:1366` |
| `FERROUS_TEST_PROPS` | `crates\ferrous-obs\tests\host_requests.rs:171`, `crates\ferrous-obs\tests\host_requests.rs:193`, `crates\ferrous-obs\tests\host_requests.rs:225` |
| `FERROUS_UPDATE_CHANNEL` | `app\src\update.rs:585` |
| `FERROUS_UPDATE_MANIFEST_URL` | `app\src\update.rs:612` |
| `FERROUS_VST3_CACHE` | `crates\ferrous-vst3\src\cache.rs:35` |
| `FERROUS_VST3_PATH` | `app\src\vst3_ui.rs:49` |
