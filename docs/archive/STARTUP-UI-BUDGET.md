# Startup and UI budget: launch time, idle GPU, and interface cost

**Status:** active budget for the rebuild.
**Written:** 2026-12-03.
**Companion to:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) and
[`BEYOND-OBS.md`](BEYOND-OBS.md). Those cover the video pipeline; this covers the shell.

> **Binding constraint:** [`GPU-BUDGET.md`](../GPU-BUDGET.md). No task here may raise app GPU usage.
> Every S/U task is classified there as lowering, neutral, or needs-proof; rejected items are
> listed explicitly. If a before/after run shows a higher per-engine percentage or VRAM, revert.

**Rule:** measure the launch and the idle UI before changing them. A "fast" launch is not one
number: it is *window visible*, *first frame*, *engine started*, and *first preview* separately.
An idle UI should cost almost nothing; a 4 fps full-window repaint forever is not "idle".

---

## 1. The budget

| Milestone | Target (warm start) | How to measure |
|---|---|---|
| Process → window visible | < 300 ms | `[startup] window shown` log |
| Window visible → first frame | < 200 ms | `[startup] first frame` log |
| Process → engine started | < 1.5 s | `[startup] ENGINE_STARTED` log |
| First preview visible | < 2 s | first `window_preview` / preview serial |
| Idle UI, no preview | ≤ 1 full-window repaint/s, < 1% GPU | frame counter + GPU engine |
| Idle UI, preview off | no compositor work | `FERROUS_PERF_LOG` main-rendered % |
| Idle UI, preview on | preview-limited (30/60), not display-rate | `log_ui_rate`, GPU engine |
| Preview path | 0 CPU readbacks with GPU preview | GPU stats / PIX |
| Active UI | 60 fps at the chosen cap, 0 missed | `log_ui_rate` |

Cold start includes disk reads and first-run shader compilation; report both. Shader/pipeline
caching (S2) is what turns cold into warm.

---

## 2. Launch findings

### S1 — GPU preview is off by default, so the app creates a second GPU device

**Where:** `crates/ferrous-core/src/settings.rs:224` (`gpu_preview: false`),
`app/src/app.rs` `share_window_device`, `crates/ferrous-render/src/gpu.rs` `GpuCompositor::new`.

**What happens:** with `gpu_preview` off, the compositor calls `new_on()` and creates its own wgpu
instance, adapter and D3D12 device, in addition to the window's eframe device. The preview then
comes back as CPU pixels, is wrapped in a `ColorImage`, and uploaded to an egui texture every
preview frame (`app.rs` `engine.preview()` block).

**Why it costs:** a second device at startup (adapter enumeration, device creation, VRAM), plus a
full preview readback + upload per preview frame, plus CPU RGBA conversion. This is the largest
single shell win.

**Fix:** on Windows + DX12, default `gpu_preview` on when the window device is D3D12, with the
existing fallback when sharing fails. Keep the setting visible and the "experimental" label until
the rebuild validates it. If the rebuild moves to the Qt shell, keep the shared-texture preview as
the default (it already exists).

**Accept:** one compositor device (the window's) on DX12; no preview readback/upload; startup and
idle GPU drop; non-DX12 and CPU paths unchanged.

### S2 — All blend-mode pipelines are compiled at startup

**Where:** `crates/ferrous-render/src/gpu.rs:1176-1179` builds a `RenderPipeline` for every
`BlendMode::ALL` entry (plus the shader module and layout) before the first frame.

**Why it costs:** each pipeline compiles the same WGSL with a different fixed-function blend state.
On D3D12 that is a PSO compile per mode; on some drivers it is tens of milliseconds each. None of
the non-Normal modes are used on a typical first scene.

**Fix:** create only `Normal` at startup; create the others lazily on first use (`Vec<Option<_>>`
indexed by blend mode, or a small cache). Optionally pre-create the rest on a worker after the
first frame, or persist them with a `PipelineCache` (see S3).

**Accept:** first frame sooner; no first-use hitch in normal scenes; a scene using Additive/Screen
creates the pipeline once and logs it.

### S3 — No pipeline cache is persisted across launches

**Where:** every `create_render_pipeline` uses `cache: None` (e.g. `gpu.rs:189` and the other
pipeline constructors).

**Why it costs:** shader translation + PSO compilation is repeated on every launch. A warm cache
makes subsequent launches materially faster.

**Fix:** create a `wgpu::PipelineCache` (persisted under the config dir), pass it to every
`create_render_pipeline`, and save its data on shutdown. Validate on D3D12 first; fall back to no
cache when the backend/driver does not support it.

**Accept:** second launch compiles visibly less; corrupt/old cache data is ignored safely; deleting
the cache file restores the cold path.

### S4 — Full-size readback buffers are allocated at startup

**Where:** `gpu.rs:1207-1214` allocates two padded BGRA readback buffers at canvas size plus the
timestamp buffer, even when the frame will only go to a GPU encoder or the GPU preview.

**Why it costs:** 2 × `padded_row × height` at 1440p is ~30 MB; at 4K ~66 MB, allocated and mapped
before anything needs it. Startup time and VRAM.

**Fix:** allocate the BGRA buffer on the first frame that actually sets `want_bgra`, and the NV12
staging only on the first NV12 request. Keep the slots as `Option<Buffer>` and map lazily. If a
first-frame hitch is a concern, allocate on a worker after the first frame.

**Accept:** no BGRA readback buffers when nothing asks for BGRA; first readback still works; VRAM
drops at 4K.

### S5 — NVENC is probed at startup

**Where:** `gpu.rs:1228` calls `probe_nvenc(&device)` after the compositor device is created; the
probe opens and closes an NVENC session only to log capability.

**Why it costs:** loads the NVENC API and touches the driver before the user has started an output.

**Fix:** move the probe behind the first zero-copy encoder request (or a settings/diagnostics open).
Keep the log when it runs.

**Accept:** no NVENC driver work on a launch that never encodes; the first encoder start logs the
same information.

### S6 — Native plugins are loaded synchronously in `Engine::start`

**Where:** `crates/ferrous-engine/src/lib.rs:812-818` calls
`ferrous_plugins::load_dirs(default_dirs())` under a `Once` before the engine returns.

**Why it costs:** directory scan + DLL loads (and their initialisation) on the UI's critical path.
A machine with several plugins pays it every launch, even if no plugin source is in the scene.

**Fix:** load after the first frame, on a worker; or load lazily when a plugin source is first
added. Surface load errors as events/toasts as today. Keep a fast path when the plugin dir is empty.

**Accept:** first frame does not wait for plugin DLLs; plugin sources still work; errors still
surface.

### S7 — Monitor and GoXLR enumeration run synchronously in `FerrousApp::new`

**Where:** `app/src/app.rs:417` (`goxlr::detect()`), `:476` (`list_monitors()`).

**Why it costs:** DXGI output enumeration and cpal device enumeration can block on a sleeping
monitor, a remote session, or a slow audio driver. Neither is needed to draw the shell.

**Fix:** initialise both empty/unknown, refresh on a worker, and refresh again when the Add Source
dialog, Display properties or Audio settings open. Cache the result. The GoXLR detect already has a
backoff; make the first call lazy too.

**Accept:** no monitor/audio enumeration before the first frame; dialogs show the right list; no
regression when a device is added/removed.

### S8 — `ffmpeg::locate` runs on the UI thread before the probe thread starts

**Where:** `app/src/settings_ui.rs:23-38` calls `ferrous_encode::ffmpeg::locate` before
`thread::spawn`.

**Why it costs:** a PATH scan / file probe on the UI thread at startup.

**Fix:** move the `locate` call inside the spawned closure; the probe state already has a
`Running` state.

**Accept:** same result, no UI-thread file scan.

### S9 — Link discovery/listening and sysmon start before the UI knows they are wanted

**Where:** `app/src/app.rs:413` (`ferrous_link::discovery::start_listening()`),
`crates/ferrous-engine/src/lib.rs:832` (`SystemMonitor::start()`), `:860` (`sync_links`).

**Why it costs:** sockets, threads and GPU/process counters at launch even when the user has no
Link and no Stats dock.

**Fix:** start discovery after the first frame (or when Link is enabled); start sysmon inactive and
let the UI enable it when a stats/perf consumer opens (the UI already pauses it on the first frame,
so this only removes the first sample). `sync_links` can run after the first frame.

**Accept:** launch does less network/GPU-counter work; Link and Stats still work; no missed
first-sample requirement.

### S10 — Fonts and the first atlas are built on the first frame

**Where:** `app/src/fonts.rs` reads Segoe UI / Consolas files; `theme::apply` installs them; egui
builds the atlas on first paint.

**Why it costs:** a few MB of file reads and one atlas build before the first text can draw. It is
usually small, but it is on the critical path.

**Fix:** measure first. If it is material: embed a subset, or build the atlas before showing the
window (still on the main thread, but overlap it with engine startup), or keep the system font and
avoid re-reading on every launch with a small cache. Do not add a worker just for this without a
measurement.

**Accept:** first-frame time improves or stays within noise; fonts unchanged.

### S11 — Profile/collection/layout JSON are parsed synchronously

**Where:** `app/src/app.rs:405-435`.

**Why it costs:** large collections or saved layouts delay the first frame. It is usually
milliseconds (the audit measured a 400-item deep compare at 2.79 µs and a clone at 18.7 µs), so
measure before optimising. If a collection is large, parse on a worker and show the shell with a
loading state.

**Accept:** first frame does not wait on a large collection; small collections unchanged.

### S12 — Qt shell: engine start, QML load, and the preview mask

**Where:** `ui-qt/main.cpp`, `enginebridge.cpp`, `PreviewPanel.qml`.

> **Historical (2026-12-09).** The Qt shell was frozen at `qt-dogfood-2026-12-08-b2` and removed on
> `cleanup/remove-qt` (`baabbad`); this section describes a shell that is not part of the product. The
> egui shell's launch/idle budget is S1–S11 above. The U14/C3 number it records as owed went with
> the shell.

Already good: D3D11 RHI explicitly, Basic style, `GlassBackdrop` paints once into a Canvas texture,
`[startup]` timings for window shown / first frame / ENGINE_STARTED, async engine start.

Remaining:

- `EngineBridge` is created and started before `QQmlApplicationEngine::loadFromModule`; the comment
  says the first binding has status. Measure whether the engine start delays the first frame. If it
  does, show the window/QML shell first and let the binding update when `ENGINE_STARTED` arrives.
- `PreviewPanel.qml` no longer puts the shared-texture item in a `layer` with a `MultiEffect`
  mask (U14/C3, 2026-12-07): `TextureItem` draws straight into the window and four anti-aliased
  corner slivers (`Shape`, fill `previewArea.color`/`Theme.bg`, radius `Theme.radiusControl`) paint
  the rounded corners. No offscreen layer, no mask FBO, no per-frame mask shader. The per-phase
  `gpu-probe` number for the change is still owed.
- `qt_add_qml_module` gives QML bytecode/cache in release; keep it. Ensure the disk cache path is
  writable and not cleared per launch.
- Audit `Behavior`/`NumberAnimation` on frequently changing properties; animate only state changes,
  not meters/fps text.

**Accept:** first frame before engine start when the engine is slow; no per-frame mask pass
(done — C3, see U14; the per-phase `gpu-probe` number is still owed); idle Qt UI at 0 GPU.

---

## 3. Idle UI findings

### U1 — The UI schedules a repaint every 250 ms forever

**Where:** `app/src/app.rs:991` `ctx.request_repaint_after(Duration::from_millis(250))`.

**Why it costs:** four full-window passes per second while the app is idle, each one a full egui
tessellation + GPU draw at window resolution. It exists to keep clocks/status text current.

**Fix:** make the tick conditional: 1 s when only a clock/status needs it; 250 ms only while a
toast, animation, meter or VST3 editor is active; 0 when nothing dynamic is visible (egui will still
wake on input, preview frames and hotkeys). Track a `needs_tick` flag set by those widgets.

**Accept:** idle frame rate drops to ~1 fps or less; clocks still update; toasts/meters unchanged.

### U2 — Stats/Performance docks rebuild strings and maps every frame

**Where:** `app/src/docks.rs`, `app/src/app.rs` stats/status sections; `docs/archive/PERFORMANCE-AUDIT.md`
lists this as open.

**Why it costs:** `engine.status()` locks and clones maps, then the dock rebuilds labels/geometry
even though sysmon updates at 1 Hz.

**Fix:** cache by sample serial/timestamp; rebuild rows only when values change; keep the geometry
and text buffers.

**Accept:** stats dock open costs roughly one update per sample, not one per frame.

### U3 — Mixer dock rebuilds channel groups/rows/monitor maps every frame

**Where:** `app/src/mixer.rs`, `app/src/app.rs` mixer section; audit open.

**Why it costs:** per-frame allocations and layout even when no channel changed.

**Fix:** cache groups/rows keyed by channel set + collapse state; read meters directly; rebuild only
on change.

**Accept:** static mixer costs no allocations per frame; meters still smooth at their cap.

### U4 — Status bar clones engine status every frame

**Where:** `app/src/app.rs` status/`engine.status()` calls.

**Why it costs:** maps/strings cloned per repaint for values that change at 1 Hz or on events.

**Fix:** snapshot on event or at the sysmon rate; keep a small immutable status value.

**Accept:** no per-frame status clone; display still current.

### U5 — The glass backdrop is rebuilt as meshes every frame

**Where:** `app/src/theme.rs:511-564` `paint_backdrop` builds a fan/ring mesh per blob on every
frame (only when the Studio Glass style is active; Graphite and Broadcast return early).

**Why it costs:** four large translucent meshes over the whole window, tessellated and blended every
frame for a background that never moves.

**Fix:** bake it to a texture on resize/style/glass/contrast change and draw one textured quad
(the Qt shell already does exactly this in `GlassBackdrop.qml`). Keep the mesh path as a fallback.

**Accept:** glass idle draw is one quad; visual match; no per-frame mesh building.

### U6 — Glass card sheens are drawn per card per frame

**Where:** `app/src/theme.rs:596-670` `Card::show`, `glass_body`, sheen/edge paths.

**Why it costs:** each card pays a gradient/edge draw every frame, even when its content and size
are unchanged.

**Fix:** bake the card frame/sheen into a 9-slice texture (or a small atlas) and draw it; rebuild
only on theme/glass/radius/contrast change. Keep the vector path for high-contrast/patterns.

**Accept:** same look; fewer shapes/tessellation per frame with many cards.

### U7 — Icons are tessellated every frame

**Where:** `app/src/icons.rs` paints vector shapes with egui's tessellator on each call.

**Why it costs:** CPU tessellation for every icon, every frame; small individually, noticeable with
a dense toolbar/mixer.

**Fix:** cache the tessellated `Mesh`/`Shape` per `(Icon, size, color, stroke)` and reuse; or use a
small texture atlas if the CPU cache is not enough. Measure first; the current comment's "no
per-frame cost" is about GPU uploads, not tessellation.

**Accept:** no repeated tessellation for unchanged icons; visuals identical.

### U8 — Fractional font sizes create atlas entries

**Where:** `app/src/theme.rs` text styles; audit open ("Font atlas: fractional shrink sizes...").

**Why it costs:** each distinct fractional size becomes a new font/atlas entry; resizing a dock can
create many.

**Fix:** round sizes to whole points (or a small set of steps); ellipsize instead of shrinking
continuously.

**Accept:** atlas size stabilises while resizing; text still fits.

### U9 — CPU preview path allocates and uploads every preview frame

**Where:** `app/src/app.rs:897-914` (program), `:915-936` (vertical), and the same pattern for
studio/multiview/source views.

**Why it costs:** if `window_preview` is not used (S1 off), every preview frame creates a
`ColorImage` (a full RGBA copy), uploads it, and the engine may also have produced a BGRA readback.

**Fix:** S1 makes this path rare. Also clear `shared.preview` when a window preview is published so
a stale CPU frame cannot be re-uploaded, and reuse a `Vec`/texture for the CPU fallback.

**Accept:** zero preview uploads with GPU preview; fallback still correct.

### U10 — Source projector converts BGRA→RGBA per pixel every 33 ms

**Where:** `app/src/app.rs` source projector path; audit open.

**Why it costs:** a full-frame per-pixel conversion on the render/UI thread, even for a static
source.

**Fix:** cache the frame identity and reuse the converted texture; or do the swap in a GPU pass /
ask the engine for RGBA. At minimum, skip when the source frame serial is unchanged.

**Accept:** static projector costs no conversion; moving projector unchanged.

### U11 — Studio mode composes and reads back two full canvases per frame

**Where:** `crates/ferrous-engine/src/lib.rs` studio path; audit open.

**Why it costs:** program + studio composition/readback every frame, then a CPU downscale.

**Fix:** compose the studio preview at preview size; gate it on `preview_due`; share the program
texture when the studio scene is the program scene.

**Accept:** studio mode costs preview-size work, not two canvas-size readbacks.

### U12 — Projectors/multiview redraw hidden viewports

**Where:** `app/src/app.rs` projector paths; audit open.

**Why it costs:** extra immediate viewports draw on every main repaint even when minimised/occluded.

**Fix:** skip when the viewport is not visible; pause multiview when its dock is hidden.

**Accept:** hidden projectors cost nothing; visible ones unchanged.

### U13 — Window shadows/blur and glass overdraw

**Where:** `app/src/theme.rs:435-437` (egui shadow blur), glass fills.

**Why it costs:** shadows and large translucent panels add geometry/fill. On low-end GPUs and at
4K this is measurable.

**Fix:** offer a "performance" style/flag that disables shadows and full glass; measure the default
before changing it. Do not remove the visual design by default.

**Accept:** performance mode measurably cheaper; default unchanged.

### U14 — Qt preview mask (implemented: corner `Shape`, no layer)

**Where:** `ui-qt/PreviewPanel.qml` (`textureLayer` + `cornerOverlay`).

**Why it cost:** the old path wrapped the shared-texture item in `layer.enabled` with a
`MultiEffect` mask, i.e. a full-preview offscreen render + mask read/write + resample every frame,
just for rounded corners.

**Fix (landed 2026-12-07, C3):** the layer and mask are gone. `TextureItem` draws straight into
the window's scene graph, and one `Shape` paints four anti-aliased corner slivers over the picture
in `previewArea.color` (`Theme.bg`), each the straight corner closed by the quarter arc at
`previewArea.radius` = `Theme.radiusControl` (the active palette's `radiusSm`: 8 Graphite,
10 Studio Glass, 4 Broadcast, DPI-scaled and clamped to half the smaller side). No offscreen layer,
no mask FBO, no per-frame mask pass. Vertical canvas and native child fallback unchanged.

**Accept:** one fewer full-preview pass; visual match on the four corner tiles. Removed per
present, but **not yet measured**: the per-phase `gpu-probe` before/after number is owed, so this
entry stays “implemented, measure owed” rather than a claimed win.

---

## 4. Measurement plan

1. **eframe:** add `Instant` marks in `main` (process), `FerrousApp::new` (profile, collection,
   layout, engine, monitors/goxlr), `GpuCompositor::from_device` (device, pipelines, buffers), and
   the first `update`/first preview. Log one `[startup]` line per mark under
   `FERROUS_STARTUP_LOG=1` (or always at info).
2. **Qt:** it already logs `[startup] window shown`, `first frame`, `ENGINE_STARTED`,
   `start_async returned`; use `--bench` and the README's verify mode.
3. **GPU:** GPUView/ETW for device creation, PIX/RenderDoc for pipeline compiles and preview
   passes; `FERROUS_PERF_LOG` for compositor work; `FERROUS_GPU_STATS` for copies and VRAM.
4. **Idle:** leave the app on an empty scene with the preview off for 60 s, then on; record frame
   count, GPU engine %, CPU %, and the number of full-window repaints. Repeat on a 144 Hz display.
5. **Warm vs cold:** run twice; report both. Pipeline cache (S3) is the difference.

---

## 5. Order of work

**P0 — launch and the biggest idle win:**

1. S1 GPU preview on by default on DX12 (fallback kept).
2. S2 lazy blend pipelines.
3. S6/S7/S8 defer plugin load, monitor/GoXLR enumeration, FFmpeg locate.
4. U1 conditional idle tick.

**P1 — measure and remove per-frame shell work:**

5. S3 pipeline cache.
6. S4 lazy readback buffers; S5 defer NVENC probe.
7. U2/U3/U4 cache stats/mixer/status.
8. U5/U6 bake backdrop/card chrome; U7 icon mesh cache; U8 font rounding.
9. U9/U10/U11/U12 preview/projector/studio fixes.

**P2 — Qt shell and polish:**

10. S12/Qt engine-start ordering; QML animation audit. (U14 preview mask: implemented
    2026-12-07 with the C3 corner `Shape`; the per-phase `gpu-probe` number is still owed.)
11. U13 performance style flag.
12. S9/S10/S11 only if measurement says they matter.

---

## 6. Guardrails

- **Do not trade correctness for launch time.** A missing preview, monitor list or plugin error is
  worse than 100 ms.
- **Do not enable GPU preview without the fallback.** Non-DX12, software adapters and failed device
  sharing must still show a preview.
- **Do not cache secrets or user data** in the pipeline cache directory.
- **No idle spin.** A 1 ms uncapped timer, a polling loop or a per-frame `request_repaint` defeats
  the whole budget.
- **Measure warm and cold.** A change that only helps cold is not a regression, but it is not the
  same win.
- **Keep the UI responsive while deferred work runs.** Deferred enumeration and plugin loading must
  wake the UI when done, not block the first frame.
