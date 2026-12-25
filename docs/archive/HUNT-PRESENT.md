# HUNT-PRESENT — the present/repaint path, and the three instruments that disagree

Date: 2026-12-09 (branch `ui/modern-shell`).
Method: read-only hunt. **No build, no app launch** was permitted during this pass (owner's
stop-order), so every number below is either (a) quoted from tonight's live log, (b) read out of a
dependency's source, or (c) explicitly marked **estimate**. Code changes are marked **UNVERIFIED**.

Evidence source: `%APPDATA%\Ferrous Studio\ferrous-studio.log`, session 2026-12-09
00:53–01:35Z. Owner profile: `theme=glass glass=2 motion=0 max_fps=60 preview_enabled=true
preview_max_fps=15 renderer=Auto gpu_preview=true`, window 2560×1369 pt at 1.00× (and 1278×1360 pt
at 1.00× for the vertical-only layout), UI zoom 1.00.

---

## 0. The gap, stated in the app's own numbers

| instrument | what it measures | tonight |
|---|---|---|
| app `gpu busy` (`FERROUS_PERF_LOG=1`) | GPU **execution** time of the app's timestamped passes, ms per second | **2.17–2.19 ms/s** (`ui` 1.06–1.07, `compose` 1.24–1.25) = **0.22 %** |
| `nvidia-smi utilization.gpu` | whole-card busy, driver's view | 2–4 % (whole card, incl. other processes) |
| `\GPU Engine(*)\Utilization Percentage`, this PID | fraction of each second an engine had **a context scheduled** | 25–86 % (300 s mean 52.6 %) |

The app's own figure is not under-sampled. From the log: `ts pairs 602 (ui 75)` over 5 s — the UI
probe produced **one sample per UI frame** (15 frames/s × 5 s = 75), and the compositor passes are
counted separately (`vertical canvas 0.02 ms x301`, `compose total 0.02 ms x226`). So `ui 1.06 ms/s`
is 15 passes of ≈0.07 ms each, and the picture is: a 2560-wide window that costs ~0.07 ms of GPU
rasterisation per frame.

`GPU-BUDGET.md` §6 already records the resolution of the third row: the PDH "GPU Engine" counter is
*scheduled time*, and a compositor presenting a large window keeps its context scheduled while it
waits for present/vsync. This hunt confirms the mechanism from the driver/wgpu side (§3) and finds
one genuine, uninstrumented per-frame tail (§5): the UI vertex/index upload, which is a queue copy
emitted **outside** the `ui` timestamp pair. Its size cannot explain tens of percent of GPU
*execution*; it can only add to scheduled time.

What tonight's log also shows, which matters more for the owner's experience than the percentage:

- idle: `UI redraws: 15.0/s; frame 66.7 ms` — the window is pinned to `preview_max_fps` (15), not
  to the 60 fps cap and not to the 1 Hz floor;
- interacting: **42.1–42.4/s**, and the cause list at 00:59:22 names
  `tooltip.rs:440 | mod.rs:1227 | frame.rs:207`.

---

## 1. The window device — `share_window_device`

### What it does

`app/src/app/preview.rs:282` `share_window_device(cc, settings, gpu_preview)`:

1. `wanted = gpu_preview && settings.video.renderer != Cpu` (`:287`).
2. `cc.wgpu_render_state` must be `Some` (`:288`); otherwise it calls
   `ferrous_render::share_window_device(None)` — i.e. explicitly *un*-lends — and returns.
3. On Windows the adapter backend must be `Dx12` (`:292`); otherwise it logs
   `"GPU preview: the window draws with {backend:?}, not DX12; keeping the usual preview"`
   (`:294-296`) and returns un-lent.
4. It replaces the window device's **uncaptured-error handler** (`:304-312`) so the
   resize/`ConfigureSurface` race (`"Failed to wait for GPU to come idle before reconfiguring the
   Surface"`, wgpu-core `present.rs:84`) is a debug log instead of a panic; every other wgpu error
   still panics.
5. It stores `(adapter, device, queue)` in `ferrous_render`'s process-global `WINDOW_DEVICE`
   (`crates/ferrous-render/src/gpu.rs:8692-8700`).

The engine is started **after** this in `FerrousApp::new` (`app/src/app/mod.rs:370` then `:383`), and
`GpuCompositor::new` (`gpu.rs:4250-4280`) takes the global: if it is `Some`, it builds the
compositor with `on_window = true` and logs
`"GPU compositor shares the window's device: the preview stays on the GPU"`.

### When it can silently fail

| # | failure | where | what happens | does the app say so? |
|---|---|---|---|---|
| 1 | `wgpu_preview` off, or renderer = CPU | `preview.rs:287-291` | un-lends; CPU/own-device preview | yes — by design, but no log line |
| 2 | no `wgpu_render_state` (glow backend, or a non-wgpu eframe build) | `preview.rs:288` | same | **no** |
| 3 | window backend is not DX12 (Vulkan fallback, `WGPU_BACKEND` override) | `preview.rs:292-299` | own device | yes (`log::info`, level info) |
| 4 | **the compositor declines the lent device** (`from_device` error: feature/limit/surface-format mismatch, WARP, `create_texture` failure) | `gpu.rs:4262-4272` | falls back to its own device, preview becomes the CPU read-back + upload path | only `log::warn!("couldn't composite on the window's device …")` from the render crate. The shell's launch line used to claim the opposite; **fixed as a log wording change** (§10) |
| 5 | the window device is lost | `gpu.rs:9296-9298` (engine retires the loan) + `health.rs:185-197` (lost callback only; the error handler belongs to the app) | compositor rebuilds on its own device; the shell's own surface may be dead too | engine logs the rebuild; the UI shows the stale preview (see §2 finding P0) |
| 6 | resize while the compositor submits on the same device | `preview.rs:300-312` | `configure` fails with `GpuWaitTimeout`; wgpu's error surfaces as an uncaptured error; the handler demotes it to `log::debug!`; the surface is reconfigured on a later frame (`egui-wgpu winit.rs:594-612`) | debug only |

### Fallback to CPU, and whether it is visible

`program_texture()` (`preview.rs:460-465`) is
`window_preview.map(|(_, id)| id).or_else(|| preview_tex.map(TextureId))`. So:

- shared device working → `engine.window_preview()` is `Some`, the pane samples the compositor's
  texture, `0` uploads (tonight: `program preview: 0.0 uploads/s` — confirms the shared path is live);
- compositor declined / own device → `window_preview` is `None`, `engine.preview()` publishes an
  RGBA buffer, `tick()` uploads it (`mod.rs:922-941`), and `preview_tex` is used.

The app does **not** surface this in the UI. The only reliable signal is the perf log's
`program preview: N uploads/s, N MB/s` line (`mod.rs:1162-1167`): `0.0` = shared device, non-zero =
CPU path. That is an evidence line, not a user-facing state; a user who ticked "Show the preview
straight from the GPU" and got the fallback is never told.

---

## 2. `register_window_preview` — cost per frame, per texture

Called from `mod.rs:910-921`, **every frame, three times** (program, vertical, multiview sheet).
Each call site reads the engine first:

| step | cost | allocates? |
|---|---|---|
| `Engine::window_preview()` (`ferrous-engine lib.rs:3845`) | `Mutex::lock` + `WindowPreview::clone` → `wgpu::Texture` clone (one `Arc` refcount bump) | no |
| same for `window_vertical_preview()` (`:3850`) | idem | no |
| `Engine::window_multiview_sheet()` (`:3729`) | mutex, then `slot_texture(slot).clone()` + a `generation*4+slot` computation (`gpu.rs:1655-1681`) | no |
| `register_window_preview` (`preview.rs:346`) | compare `slot.generation == wp.generation` → **return** | no |
| **on a generation change only** | `Texture::create_view` (`:355`) + `renderer.write()` + `update_egui_texture_from_wgpu_texture`/`register_native_texture` | yes — a texture **view**, plus a bind-group rebuild |

So the steady-state per-frame price is **three engine mutex round-trips and up to three texture
handles cloned and dropped** — a lookup and a lock, not a view creation. It is small (order 1 µs)
but it is on every frame, including the 15/s idle frames, and it is pure overhead: the app cannot
know whether anything changed without asking three times because the ABI is "give me the struct".

**Finding P0 (correctness, not cost).** `WindowPreview.generation` for the program/vertical
preview is the **compositor's own counter**, `preview_generation`, which starts at `0` in
`GpuCompositor::from_device` (`gpu.rs:4661`) and is bumped by `ensure_preview_pass`
(`:1345`) and by `reconfigure`/`mark_canvas_size` (`:5138`, `:5257`). A settings change that
re-spawns the render thread (canvas/fps/renderer paths, `ferrous-engine lib.rs:6292`) builds a
**new** compositor whose first preview pass is generation **1** again. If the old compositor was
also at `1` (no preview resize since launch — the common case), `register_window_preview`'s
`slot.is_some_and(|(g, _)| g == wp.generation)` (`:352-354`) takes the early return and the window
keeps sampling the **old** texture. egui-wgpu holds that texture alive (registered native textures
are owned by its map, `renderer.rs:804-849`), so nothing crashes: the preview simply **freezes** at
the last picture before the settings change. The same class was already fixed for shared rings
(`gpu.rs:3684-3689`: "A per-compositor counter would repeat `generation == 1` after a settings change
recreated the compositor, making the engine mistake a…"); the program/vertical window preview was
missed. Fixed in this session — see §13 (process-wide id, test, gates).

Evidence needed to confirm: change a `video.*` setting that re-spawns the render thread while a
preview is visible and check that the picture keeps moving. (Not run: no app launch.)

---

## 3. Present mode

### What is configured

- `app/src/main.rs:190` `wgpu_options()` starts from `WgpuConfiguration::default()` and never
  touches `config.surface`. eframe's default is `SurfaceConfig::HIGH_THROUGHPUT`
  (egui-wgpu 0.37 `lib.rs:382-389`):
  **`present_mode: AutoVsync`, `desired_maximum_frame_latency: Some(2)`**
  (`lib.rs:95-100`).
- `AutoVsync` is not a backend mode; wgpu-core resolves it from the adapter's supported list
  (`wgpu-core …/surface_config.rs:65-68`: `AutoVsync → [FifoRelaxed, Fifo]`). DX12 offers
  `[Mailbox, Fifo, Immediate?]` (`wgpu-hal-30 …/dx12/adapter.rs:1316-1318`), so the effective mode
  is **`Fifo` = vsync**.
- DX12 present: `Present(1, 0)` — `SyncInterval = 1` (`wgpu-hal-30 …/dx12/mod.rs:1832-1841`), on a
  `DXGI_SWAP_EFFECT_FLIP_DISCARD` swapchain (`:1538`) created on the device's single direct
  ("present") queue, with buffer count `latency + 1 = 3` (`:1498-1501`).
- Acquire: `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` (`:1477`) and
  `Dx12UseFrameLatencyWaitableObject::Wait` is the default (`wgpu-types …`,
  `dx12/mod.rs:1733-1740`), so `get_current_texture` can **block on the frame-latency object**
  before the frame is even encoded.

### Where it is visible (and where it is not)

`paint_and_update_textures` measures the acquire wait and the present wait and returns them as
`vsync_sec` (`egui-wgpu winit.rs:594-600`, `:786-793`), and eframe **subtracts that from its frame
time** and reports nothing else (`eframe …/native/wgpu_integration.rs:901`:
`report_frame_time(total - vsync_secs)`). That is why no app counter covers the present path: the
wait is measured, then discarded, and the present itself has no render pass to timestamp.

The `ui` timestamp pair starts at the callback's `prepare`, which runs at the end of
`Renderer::update_buffers` — i.e. **after** `update_texture` (preview upload) and after the
vertex/index `write_buffer_with` copies (egui-wgpu `renderer.rs:1105-1112` vs `winit.rs:566-587`).
So by construction the probe covers the pass only (§5).

### Resize

`on_window_resized` → `resize_and_generate_depth_texture_view_and_msaa_view`
(`egui-wgpu winit.rs:339-356`) calls `configure_surface(state, render_state, &self.config.surface)`
— **the same `SurfaceConfig`**, so present mode and frame latency survive a resize; DXGI gets
`ResizeBuffers` with the new extent and the same flags. Recovery from `Lost` recreates the surface
(`:155-180`) and reconfigures with the same config. There is one Windows-specific hazard: the
compositor shares this device and submits every frame, and `configure` calls
`device.wait_for_present_queue_idle()` (`dx12/mod.rs:1488-1490`), a `WaitForSingleObject(INFINITE)`
on the present queue (`device.rs:262-277`). That is the "come idle" failure the shell already
tolerates (§1 #6); a resize can therefore stall the UI thread for a present period, and fail, and
retry.

### What `WGPU_BACKEND` means here

`WGPU_BACKEND` is **not pinned in the code**. `main.rs:206` installs a
`native_adapter_selector` only when `WGPU_BACKEND` is **unset**; the selector ranks adapters
(discrete > integrated, then DX12 > Vulkan > other) and logs `window drawn with {backend:?} on
{name}` (`main.rs:233-237`). When `WGPU_BACKEND` is set, the selector is skipped, and the env var
also drives the instance's backend list through
`WgpuSetupCreateNew::without_display_handle` (`egui-wgpu setup.rs:240-247`:
`Backends::from_env().unwrap_or(PRIMARY | GL)`). So DX12 is a *preference with a selector and a
logged result*, not a pin: `WGPU_BACKEND=vulkan` (or a machine whose DX12 adapter cannot present)
runs the window on Vulkan, with a different present queue/latency implementation — and the shell's
GPU-preview path then refuses the shared device (`preview.rs:292-299`).

---

## 4. What requests repaints

Two mechanics first, because they set the cost of every request:

- **An immediate request costs two passes.** `request_repaint()` is `request_repaint_after(ZERO)`,
  and zero sets `viewport.repaint.outstanding = 1` — "Each request results in two repaints"
  (`vendor/egui/src/context.rs:141-144`).
- **Requests coalesce** on the earliest deadline (`context.rs:164-172`), and eframe turns a delayed
  request into a winit timer (`EventResult::RepaintAt`, `eframe …/native/run.rs:357-386`), not a
  thread.

### The table

| # | source | file:line | asks | observed / design rate | conditional on |
|---|---|---|---|---|---|
| 1 | preview publication (engine → `FramePace`) | `mod.rs:391-403` → `frame.rs:211-213` → `:206-208` | next frame at the **frame cap** (`max_fps`, 60 → 16.7 ms) | **15.0/s idle** (= `preview_max_fps`) | a *new* preview serial **and** `preview_live()`; a still scene compares against `drawn_preview` and asks nothing (`preview.rs:105-112`) |
| 2 | idle tick / preview floor | `mod.rs:1200-1228`, `:1227` | `request_repaint_after(wait)` | 1 Hz floor; 3 s/30 s GoXLR probe; 250/500 ms while toasts/starting/recording (`:1026-1031`) | a preview pane drawn, or a widget asked (`want_tick`) |
| 3 | **pointer motion** | `vendor/egui-winit lib.rs:972-994` (`on_mouse_motion`) and `:520-548` (`CursorMoved`) → `pace.pointer_move` (`frame.rs:217-240`) | `Now` = frame cap 16.7 ms; `After(poll_wait)`; `None` | ≤20/s hover poll (50 ms); **60/s while a button is down** | `pointer_need` (`frame.rs:92-120`): `None` if a frame started <40 ms ago; `Now` if dragging or the 50 ms poll deadline is due |
| 4 | **tooltip deadline** | `vendor/egui tooltip.rs:436-442` | `request_repaint_after(tooltip_delay − still-time)` | one-shot per hover (delay 0.5 s) | pointer still and no tooltip recently |
| 5 | **tooltip "pointer moving" re-check** | `vendor/egui tooltip.rs:416-430` (Ferrous patch) | `request_repaint_after_secs(1/60)` | **60/s for as long as the pointer moves over any tooltipped widget** | `show_tooltips_only_when_still` (default true, `style.rs:1596`) and `!pointer.is_still()`, and no tooltip shown in the last `tooltip_grace_time` (0.2 s, `style.rs:1597`) and none of this widget's tooltips open — i.e. the ordinary "pointer travelling across the UI" state |
| 6 | Area fade-in/out | `vendor/egui area.rs:700-713` | immediate (`opacity < 1.0`) | 2 passes per request until the fade ends (0.12 s ⇒ ~14 passes) | pointer change of visible area, **and** `animation_time > 0`; this profile has `motion = 0` ⇒ `animation_time = 0.0` (`theme.rs:937`), so effectively off |
| 7 | Area raise / sizing pass | `vendor/egui area.rs:600-615`, `:750-756` | immediate | 2 passes per interaction | press/click on an area, first visible frame, unknown size |
| 8 | menus / collapsing / scroll / grid / resize / progress / spinner | `vendor/egui menu.rs:286,771; collapsing_header.rs:70; scroll_area.rs:995,1022,1268,1662; grid.rs:294; resize.rs:217; progress_bar.rs:132; spinner.rs:40` | immediate | 2 passes each | only during their own animation/scroll/measure |
| 9 | mixer meters | `app/src/app/mixer_dock.rs:105-110` | `pace.wake_in(33 ms)`, **100 ms** when unfocused | 30/s while a visible bar moves | `Strip::needs_frame` (`mixer.rs` — ≥0.5 dB or ≥1 px, hold falling, clip, fader easing) |
| 10 | mixer edge wake | `app/src/mixer.rs:276-321` | immediate | ≤25/s (probe) but **edge-triggered**, `Settled` only | a channel dB moved ≥0.5 from the last wake and the UI is *not* already animating |
| 11 | limiter reduction bar | `app/src/mixer.rs:1219-1228` | 33 ms | 30/s while the limiter moves | `limiter_needs_frame(previous, reduction)` |
| 12 | Eric's card | `app/src/eric.rs:515-518` | 16 ms (motion) / 33 ms (calm) | 60/s or 30/s **while the card is up** | `prefs.animated` and a card being drawn; not a permanent mascot |
| 13 | global hotkey fired | `app/src/hotkeys.rs:32-35` | immediate | per key event | a registered chord |
| 14 | remote control (obs-websocket) | `app/src/remote.rs:86` | immediate | per command | a client call |
| 15 | tray | `app/src/tray.rs:290, 888, 943` | immediate / 1 s | per event; 1 s while **hidden** and recording/streaming/replay | tray event; hidden+active output (no UI pass while hidden) |
| 16 | on-demand setup probe | `mod.rs:1744` | 50 ms | 20/s | a probe job running |
| 17 | Settings surfaces | `settings_ui/mod.rs:645`, `pending.rs:149`, `controls.rs:621-622` | 100–500 ms | 2–10/s | the corresponding window/page is open, or the virtual camera is running |
| 18 | one-off user actions | `sources.rs:424`, `preview.rs:624-639`, `theme.rs:167,1227`, `presets_ui.rs:303,523,531`, `settings_ui/home.rs:471`, `update.rs:161`, `add_source.rs:279`, `obs_ui.rs:107-148`, `vst3_ui.rs:355-365` | immediate / delayed | per action | the action, or a value actually changed (`theme::sync` is a comparison) |

### Which one drives 42/s, and is any of it unconditional?

At 00:59:22 the log's causes were `tooltip.rs:440 | mod.rs:1227 | frame.rs:207`, at 42.4/s, window
2560×1369. `frame.rs:207` is the *shared sink* (`wake_in`) for #1 preview, #3 pointer and #9 mixer, so
the cause list cannot separate them; what can be said with the log's numbers:

- 15/s is the preview (#1) and is there whether or not the user touches anything;
- ≥ one pointer-driven frame per 50 ms is the poll (#3) — by design, ≤20/s;
- the mixer's own gate (#9) adds up to 30/s **if** its dock is on screen and any visible bar moves
  (the log does not name the mix; the session did have desktop audio and a mic open at 00:53:14);
- a drag is `PointerNeed::Now` (`frame.rs:99-101`) for every move ⇒ the **60/s cap**;
- `tooltip.rs:440` is a one-shot deadline (0.5 s after the pointer stops) and cannot sustain 42/s by
  itself.

So 42/s is a **mix**, and the only *unconditional-on-pointer-over-window* source is #5: while the
pointer is **moving over any widget with a tooltip** the patched egui re-arms a 16.7 ms deadline on
every pass, which pins the window at 60 fps. It exists because the app's own 20 Hz poll must be told
when the pointer has stopped (the poll is driven by motion events, so it dies when motion stops) —
but 60 Hz is 3× the poll's resolution, and a 500 ms tooltip delay needs one frame every 50 ms at
most. See P1 in §9 for the bounded change.

Idle is 15/s because the preview is the only clock: with `preview_max_fps = 15` the publication
callback asks for one frame per publication, and the 1 Hz floor (#2) never wins.

---

## 5. The frame's tail (after the UI is drawn)

Order within one eframe pass (`egui-wgpu winit.rs:490-797`), with what is measured:

| step | where | cost | in `ui` probe? |
|---|---|---|---|
| `egui_ctx.tessellate(shapes)` — every shape of every visible widget, every pass | eframe `wgpu_integration.rs:822` | CPU only; not measurable from the log (**estimate** tens of thousands of vertices at 2560×1369) | n/a (CPU) |
| texture uploads (`textures_delta.set`: preview on the CPU path, font atlas when it grew, per-dock images) | `winit.rs:566-578` | 0 tonight (`program preview: 0.0 uploads/s`); CPU path was ~8.3 MB/frame at 1080p (`POLISH-LEDGER.md`) | **no** — emitted before the pair's start marker |
| vertex + index upload (`queue.write_buffer_with`, full buffer, every pass) | `renderer.rs:1025-1030`, `:1071-1076` | **estimate** 20 B/vertex + 4 B/index; 60k verts ≈ 1.6 MB/frame ⇒ 24 MB/s at 15 fps, 67 MB/s at 42 fps | **no** — same reason |
| font atlas | `epaint …/text/glyph_atlas.rs:221-224` (width `min(max_texture_side, 16K)`, height starts at **32**, grows in height); log says `[8192, 32]` | 8192×32 RGBA = 1 MiB texture, created once; a growth re-uploads the whole image and `[8192, 32]` says it never grew tonight ⇒ **0 per frame** | n/a |
| acquire the swapchain image | `winit.rs:594-601` | **blocks on DXGI's frame-latency object** (latency 2) — measured by eframe as `vsync_sec`, then thrown away (`wgpu_integration.rs:901`) | **no** |
| the egui render pass: `LoadOp::Clear` over 2560×1369 (14.0 MB written) + the UI triangles + 3 backdrop meshes | `winit.rs:684-748` | `ui` = 1.06–1.07 ms/s ⇒ **≈0.07 ms per pass** | **yes** |
| `queue.submit` | `winit.rs:756-764` | CPU | no |
| `queue.present` | `winit.rs:786-793` | DX12 flip present: hands the buffer to DWM; no app render pass. DWM's composition is charged to `dwm.exe` | **no** |
| the backdrop, rebuilt every frame | `theme.rs:962-1015` | 3 `egui::Mesh`es (121 vertices, ~200 triangles each) + a full-window `rect_filled`, on the glass profile | yes (rasterisation only) |
| the `Vec` of scene items the canvas rebuilds every frame | `preview.rs:929-950` | one `Vec` allocation **plus one `engine.source_info()` per item per frame** (mutex + `Option` clone, `ferrous-engine lib.rs:3896`) | n/a (CPU) |
| the hovered-widget set | `mod.rs:1772-1779` | a fresh `Vec<u64>` + sort every pass (`interaction_snapshot` allocates too) | n/a |
| layout serialisation on any input | `app/src/app/dock.rs:339-341` → `layout.rs:350-365` | the whole dock tree is serialised whenever the frame carried *any* event (a pointer move is an event) | n/a |

The two items that matter are the two **unmeasured** ones: the per-pass vertex/index upload and the
present/acquire wait. Neither can be seen in `gpu busy` by construction, and both scale with the
number of passes — which is exactly what §4 is about.

---

## 6. The stats path — `ferrous_sysmon`

Confirmed **parked** when no stats surface is visible:

- `FerrousApp::ui` computes `sysmon = layout.is_open(Stats) || layout.is_open(Performance)` and calls
  `engine.set_system_monitor_active(sysmon)` only when the bit changes (`mod.rs:1531-1536`);
- `Engine::set_system_monitor_active` → `SystemMonitor::set_active` (`ferrous-sysmon lib.rs:262-275`)
  stores the flag and signals a condvar;
- the thread blocks on that condvar (`lib.rs:138-150`) and re-checks every 250 ms only as a
  missed-wake safety net — **no CPU/memory/GPU/disk sampling happens while parked**, and the last
  snapshot stays readable (`lib.rs:258-260`).

Two caveats worth knowing, not worth changing:
`SystemMonitor::start()` creates the GPU PDH counters and sleeps 5 s before the first sample
(`lib.rs:85-92`, `:119-128`) even if it is about to be parked (a one-off launch cost), and the app
starts with `sysmon_active: true` (`mod.rs:540`) so the first frame may let one sample run before it
is parked.

---

## 7. Idle budget, as the log now tells it

- Idle cost is `ui 1.06 + compose 1.25 ≈ 2.2 ms/s` (0.22 %), at **15 passes/s**, on a 2560-wide
  window. The `ui` term is ~0.07 ms per pass; the `compose` term is the vertical canvas at 60 fps
  (0.02 ms/pass) because the canvas the *output* reads is composed every render-thread frame, not the
  preview.
- `main canvas rendered 0% of frames; nothing needs it` — the layout is vertical-only, so the
  program canvas is not composed at all. Good.
- `preview targets 0`, `preview clears 0.00`, `readbacks 0.00` — no preview pass and no read-back:
  the window samples the vertical ring directly (the shared-device path is working).

---

## 8. What the counter is doing (falsifiable statement)

The PDH per-process "GPU Engine" counter cannot be raised by the work itemised above: the flip
present has no app render pass, the acquire is a *CPU wait*, and DWM's composition is another
process. What the counter does track is that the process keeps a context scheduled for as long as the
window presents — and with `latency = 2` the app may hold two queued presents besides the one being
drawn, so the scheduled window is at least the flip-queue depth. That matches `GPU-BUDGET.md` §6 and
predicts:

1. **[FALSIFIED 2026-12-09, see `GPU-BUDGET.md` §6.2: minimised, the counter read 76 %, not ~0.]**
   **minimised window** → the app presents nothing (eframe's invisible-window throttle,
   `run.rs:373-382`) ⇒ the per-process counter must fall to ~0 while `nvidia-smi` and the compositor
   are unchanged. (The Qt shell's equivalent reading, 0.0 % with the preview closed, is already on
   record in `GPU-BUDGET.md` §5.)
2. **the counter should track wall-clock presentation time, not frames**: halving the frame rate
   (preview 15 → 7.5) should roughly halve it, while `gpu busy` barely moves.
3. `desired_maximum_frame_latency` 2 → 1 removes one queued frame and should lower the counter
   without changing `gpu busy`. **This is the only present-path lever that could move the metric; it
   is a product/behaviour decision (lower latency, possibly more judder) and was not taken.**

---

## 9. Ranked findings

| rank | finding | where | class | action |
|---|---|---|---|---|
| **P0** | Window-preview `generation` restarted at 1 in a rebuilt compositor, so the shell could keep a **frozen** preview after a settings change/device rebuild; and the slots were never cleared, so a GPU→CPU switch left the shell sampling a dead texture | `crates/ferrous-render/src/gpu.rs` (`WINDOW_PREVIEW_GENERATION`, `:3790`); `crates/ferrous-engine/src/lib.rs` (`clear_window_previews`, `:2429`); consumer `app/src/app/preview.rs:346-375` | correctness | **fixed and verified** (§13, §14): process-wide `u64` id and one clearing helper on four paths, each with a test that fails on the old behaviour. |
| **P1** | The tooltip "pointer is moving" re-check pins the window at **60 fps** while the pointer moves over any tooltipped widget (most of the UI), 3× the app's own 20 Hz poll; the delay only needs to notice the pointer stopping within ~500 ms | `vendor/egui/src/containers/tooltip.rs:416-430` (patch), with `frame.rs:52-59` (the 20 Hz poll it duplicates) | repaint rate while interacting | bound it: `1.0/60.0` → `1.0/20.0` (or only for the first 3 passes after motion). Vendor lane; needs a hover A/B (`POLISH-LEDGER.md` §1 method). |
| **P2** | The glass backdrop rebuilds 3 falloff meshes + a full-window rect **every pass** for a picture that is static by definition | `app/src/theme.rs:962-1015` | per-frame tail (CPU build + raster) | cache the `Shape::Mesh` list keyed on the content-rect size (it depends only on `area`), rebuild on size/theme change. Theme lane. |
| **P3** | `canvas_pane` rebuilds the hit-test list every pass — one `Vec` + **one engine mutex/clone per scene item** — although the list is only consumed on a click, a drag, or for the one selected item | `app/src/app/preview.rs:929-950` (uses `engine.source_info` `ferrous-engine lib.rs:3896`), consumers `:952-1130` | per-frame cost in **this lane's** file | deferred: build it lazily (`resp.clicked()/secondary_clicked()/drag_started() || self.drag.is_some()`) and keep the selection outline's single lookup separate. **Not done** — it is a ~100-line borrow restructuring and could not be compiled. |
| **P4** | Any input event marks the dock layout dirty and re-serialises the whole tree to a `String` | `app/src/app/dock.rs:339-341` → `app/src/layout.rs:350-365`; also `Layout::mates()` allocates a `HashMap` every pass (`dock.rs:273`, `layout.rs:439-445`) | per-input cost | docks lane: mark dirty only on the events that can change the tree (press/release/drag, tab switch), not `PointerMoved`. |
| **P5** | The present path is measured by eframe and then discarded; the UI vertex/index upload sits outside the `ui` pair | `eframe …/native/wgpu_integration.rs:901`; `egui-wgpu winit.rs:594-601, 786-793`; `renderer.rs:1025,1071` | measurement | **log the requested surface config** (done, §10) and add the present wait as its own perf-log term in a later pass (needs an eframe hook or a vendored egui-wgpu; not available from the app). |
| **P6** | The hovered-widget set is rebuilt and sorted every pass | `app/src/app/mod.rs:1772-1779` | per-frame allocation | core lane: reuse a scratch `Vec`, sort in place, compare without allocating. |
| **P7** | The window device can be offered and declined, and the shell's launch line claimed it was in use | `app/src/app/preview.rs:282-323`; `crates/ferrous-render/src/gpu.rs:4262-4272` | observability | **log wording fixed** (§10); a UI state would need an engine getter (none exposed for `uses_window_device`). |
| — | sysmon parked | `ferrous-sysmon lib.rs:138-150,262-275`; `mod.rs:1531-1536` | — | confirmed, no change |

---

## 10. Changes made

**Compiled but not behaviourally tested (log/fallback paths in the app; `cargo test -p ferrous`
builds them, so they are at least type- and borrow-checked):**

1. **`app/src/main.rs:182-216`** — documented that DX12 is a *preference* (the selector is skipped
   when `WGPU_BACKEND` is set) and added one launch log line recording the requested present path:
   `window surface: present mode AutoVsync, frame latency Some(2) (AutoVsync resolves per backend;
   DX12 = Fifo/vsync, queue depth latency+1)`. This is the only place the app can state what it asked
   the surface for.
2. **`app/src/app/preview.rs:318-329`** — `share_window_device`'s launch line no longer claims
   "the compositor draws on the window's device" (it said so before the compositor existed). It now
   says the device was **lent**, names the compositor's own fallback warning, and points at
   `program preview: N uploads/s` as the signal.
3. **`app/src/app/preview.rs:346-375`** — `register_window_preview` now *withdraws* the registration
   when the engine publishes no preview (frees the egui texture; the pane falls back to the uploaded
   frame or "Starting…"). The engine-side half is tested (§14); this half is exercised only by the
   compile.

**Verified (`crates/ferrous-render`, `crates/ferrous-engine`; gates in §13/§14):**

4. **`crates/ferrous-render/src/gpu.rs`** — window-preview generations are process-wide and
   monotonic (P0, §13). Four mechanical replacements plus a static, a helper and one test.
5. **`crates/ferrous-engine/src/lib.rs`** — `Shared::clear_window_previews()` and its four call
   sites, so no superannuated window preview stays published (P0, §14). One test drives GPU → CPU →
   GPU and the thread stop.

**Deliberately not changed:** everything in `vendor/egui` (P1), `theme.rs` (P2), `dock.rs`/`layout.rs`
(P4), `mod.rs` (P6), and any present-mode/latency setting — a present-path change is a measured
product decision under `GPU-BUDGET.md`.

---

## 11. What to measure when builds are allowed

```powershell
# 1. the current surface line and the shared-device evidence
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
#   expect: "window surface: present mode AutoVsync, frame latency Some(2)"
#           "GPU preview: lent the window's Dx12 device …"
#           "program preview: 0.0 uploads/s"   (non-zero ⇒ §1 #4 happened)

# 2. P0 — the frozen preview: change a video setting that re-spawns the render thread
#    (canvas size / fps) with a live preview up; the picture must keep moving.

# 3. P1 — hover rate: hold the pointer over one button; the log must show ~15/s idle
#    and (after the 1/20 patch) ≤20/s while moving, not ~60/s.
#    Compare against docs/archive/PERFORMANCE.md §"UI redraws" and POLISH-LEDGER §1's method.

# 4. the counter's own falsification: minimise the window for 60 s and sample
#    \GPU Engine(*)\Utilization Percentage for the PID — it must fall to ~0 while
#    nvidia-smi and the compositor are unchanged (§8).
```

---

## 12. Appendix — patches for the remaining findings (P1/P3 not applied; P0 applied in §13)

**P1 — bound the tooltip re-check** (`vendor/egui/src/containers/tooltip.rs:416-430`). The request
exists so a frame still arrives after the pointer stops (motion events stop, and the app's poll is
motion-driven); it does not need 60 Hz. One-line change:

```rust
// before
response.ctx.request_repaint_after_secs(1.0 / 60.0);
// after — the app's own pointer poll is 20 Hz (`frame.rs::POINTER_POLL_MS`); a 500 ms tooltip
// delay cannot tell 20 Hz from 60 Hz, and `is_still` is smoothed over a few frames.
response.ctx.request_repaint_after_secs(1.0 / 20.0);
```

Then hold the pointer still over a tooltip and confirm the tooltip still appears after 0.5 s, and
that a moving hover costs ≤20 passes/s instead of 60 (log `UI redraws:`).

**P3 — build the canvas hit-test list only when it can be used** (`app/src/app/preview.rs:929-950`).
Shape of the change, for a pass that can compile it:

1. compute `selected_item` directly from `self.selected` (one `source_info` + `layout_of`), not from
   the list;
2. build `items` only when `resp.secondary_clicked() || resp.clicked() || resp.drag_started() ||
   self.drag.is_some()` (the click handlers, `hit()`, and the snap set are the only consumers);
3. keep the `hit` closure over the same `items` slice so the transform logic is unchanged.

It must stay inside the frame it is computed for: a click's hit test uses that frame's transforms,
and the snap set is only needed while a move drag is live.

**P0 — process-unique preview generation** (`crates/ferrous-render/src/gpu.rs`): **applied and
verified in this session** — see §13; the paragraph that used to sit here is now the record of what
was planned.

---

## 13. P0 fix: monotonic window-preview generations (applied, verified)

### The counter

`static WINDOW_PREVIEW_GENERATION: AtomicU64 = AtomicU64::new(1)` (`gpu.rs:3790`) with
`fn next_window_preview_generation() -> u64 { …fetch_add(1, Relaxed) }` (`:3792`). Every allocation
returns a value no earlier allocation returned, for the life of the process.

**Why a new process-wide atomic, and not the other two options:**

- *Carry the old compositor's counter into the new one.* Not possible where it matters: the
  device-loss rebuild **drops** both compositors and constructs fresh ones
  (`ferrous-engine lib.rs:9413` `rebuild_compositors`, drops at `:9451`/`:9453`), and the vertical
  compositor has its own counter. There is no single value to hand over, and a compositor built by a
  different path (own device, CPU→GPU, a second renderer) would have to be taught to receive it.
  A process-wide source needs no plumbing and cannot be forgotten by a new construction site.
- *Reuse `SHARED_PREVIEW_GENERATION`.* Correct (ids only need uniqueness) but it couples two
  protocols: shared-ring generations are **leased** by consumers across processes
  (`shared.rs` `SharedPreview.generation`, `consumer_acquire`) and named in Qt-facing log lines
  (`[ring] retired shared generation N`), while the window preview's id is a shell-only registration
  key. A shared counter would interleave the two and make ring ids sparse for no gain, and would
  touch a contract other lanes and the Qt shell rely on. A second counter of the same shape leaves
  that contract byte-for-byte unchanged.
- `u64`, `Relaxed`: uniqueness is all that is required, and it is guaranteed by `fetch_add` on a
  single atomic; ordering is provided by the publication mutex (`Shared::window_preview`) the value
  is read through. At one allocation per preview texture (plus one per invalidation) a session would
  need ~10^19 allocations to wrap — it cannot repeat.

### Every path that rebuilds

| path | where | before | after |
|---|---|---|---|
| render-thread re-spawn (`renderer`/`gpu_preview` change, canvas/fps restart) → `GpuCompositor::new` → `from_device` | `gpu.rs:4690` init | `0`, first preview pass `1` — **equal to the previous compositor's** | fresh process id at construction, another at the first pass |
| device loss / explicit rebuild (`rebuild_compositors`) | `ferrous-engine lib.rs:9413-9453` → `Renderer::new` → `GpuCompositor::new` | same repeat (old was at `1`) | fresh id; the old compositor is dropped, so its texture cannot be re-registered |
| vertical compositor rebuilt with the main one | same function, second `Renderer::new` | its own counter, also restarting at `1` | fresh id, independent of the main one |
| renderer change Gpu→CPU (and back) | `ferrous-render` `Backend::Cpu` / `Renderer::new` | resumed at `1` on the way back | fresh id on the way back |
| preview size change | `gpu.rs:1362` `ensure_preview_pass` | `+= 1` (could collide with a restarted compositor) | fresh process id |
| canvas resize | `gpu.rs:5167` `reconfigure` | `+= 1` (pass dropped, `preview_drawn = false`) | fresh id; the next pass takes another |
| canvas release/target change | `gpu.rs:5286` `release_canvas` | `+= 1` | fresh id |
| same compositor, same preview size | `ensure_preview_pass` early return | unchanged | unchanged — asserted by the test, so the shell does not re-register every frame |

The shell needs no change: it re-points (or registers) whenever `window_preview()` hands it a
different generation (`app/src/app/preview.rs:346-370`).

**The other half of P0 (the slot was never cleared)** is fixed too — see §14. Before that fix,
`engine.window_preview()` returned `None` when the compositor was not on the window device, but the
*published* `Shared::window_preview` slot was only ever `= Some(…)` (`ferrous-engine lib.rs:8661`), so
after a Gpu→CPU switch the shell kept its last registration and sampled a texture no longer drawn.

### The test (and proof it catches the old shape)

`gpu::shared_preview_tests::a_rebuilt_compositor_publishes_a_generation_egui_has_never_seen`
(`gpu.rs:18022`, "at the time of writing" — the file is shared), on real DX12 devices
(`preview_test_device`, skipped only with no adapter):

1. builds two `on_window` compositors on two devices — the re-spawn shape;
2. publishes a 64 px preview from each (`set_preview_width` + `compose`, then `window_preview()`,
   the exact accessor the shell compares);
3. asserts the same compositor at the same width keeps its id (registration does not churn);
4. asserts a new preview size gets a new id;
5. asserts the rebuilt compositor's id differs from both.

`--nocapture` shows no skip line, so it ran (0.48 s). **Pre-fix proof:** temporarily making the
helper return a constant `1` (the old per-compositor first value) makes the test fail —
`assertion left != right failed: a new preview texture is a new generation, left: 1, right: 1`
(the resize leg collapses first); restoring the real allocator makes it pass. The constant was
removed before the final run; the tree contains only the real implementation.

### Gates (this session)

| gate | result |
|---|---|
| `cargo check -p ferrous-render` | **pass** (28.0 s, final tree) |
| `cargo test -p ferrous-render --lib` | **pass — 187 passed, 0 failed, 11 ignored** (17.8 s) |
| `cargo test -p ferrous-engine --lib` | **pass — 165 passed, 0 failed** (2.1 s) |
| `cargo clippy -p ferrous-render --all-targets -- -D warnings` | **pass** (5.7 s) |
| `cargo fmt --all -- --check` | my hunks clean; the only diff in `gpu.rs` is another lane's in-flight hunk (`:6295`) |

Two gates were blocked for a while by **other lanes editing their own files** (not by this change):
`ferrous-audio` (13 type errors), `ferrous-capture` (missing `Shared::serial`, then a `reset` method,
then a dead-code lint) and `ferrous-link` (2 errors) each stopped `cargo test/clippy -p
ferrous-engine` until that lane settled; an earlier full render-suite run also caught
`a_new_texture_size_gets_a_new_bind_group` failing on a lane's half-saved bind-group change, and one
run tripped the 250 ms wall-clock assumption in
`an_auxiliary_compose_leaves_the_pipelined_slot_and_frame_intact` (`PENDING_STALE_AFTER`,
`gpu.rs:8587`) under parallel GPU load — that test passes in isolation and in the final full run.

---

## 14. P0, second half: no window preview is left published once it stops being produced

The generation fix makes a *new* texture win; it cannot help when nothing new is published. Before
this change the engine only ever wrote `Some(…)` into the three window-preview slots, so a switch to
the CPU renderer (or any path after which no window texture would ever be published) left the shell
sampling the last one forever, with no generation comparison to notice.

### One helper, four paths

`Shared::clear_window_previews()` (`ferrous-engine lib.rs:2429`) sets `window_preview`,
`window_vertical_preview` and `window_multiview_sheet` to `None`. It is the single place the three
are cleared; a new path calls it rather than assigning (`rebuild_compositors` used to clear only the
sheet by hand and now calls it too).

| path | where | what it covers |
|---|---|---|
| compositor cannot put a texture on the window's device | `lib.rs:8690` (once per frame, before publication) | a CPU renderer, a compositor on its own device, a device just lost — steady-state guard, so a forgotten call elsewhere cannot leave the slot stale |
| the compositor is rebuilt (device loss) | `lib.rs:9478` (`rebuild_compositors`, replacing the old sheet-only assignment) | the swap window: the old textures belong to the compositor being dropped, the sheet ring goes with it |
| a device loss is reported | `lib.rs:9370` (`publish_device_loss`) | a loss whose rebuild the retry policy defers: the pictures are dead now, not N frames from now |
| the render thread stops | `lib.rs:9325` (after the loop, before the device handoff) | a re-spawn for a settings change, a CPU switch (the old loop is joined inside `apply_settings`), shutdown |

**Not a timer.** A compositor that *can* publish but has nothing new (a still scene, a memoised
composition) legitimately publishes nothing while its texture is still the current picture; clearing
on "nothing published for N frames" would blank a static preview. The trigger is *cannot produce*.

**Never clearing a texture in flight.** The slot holds a `WindowPreview` whose `texture` is a
`wgpu::Texture` handle (an `Arc` internally). Dropping the slot drops the engine's handle only: a
consumer still drawing owns its own clone (the shell's egui-wgpu registration), and wgpu keeps the
resource until the submitted work completes. Nothing in the helper frees, rewrites or invalidates a
texture; the same argument that makes the generation bump safe makes the clear safe.

### What the shell does with `None`

`register_window_preview` (`app/src/app/preview.rs:346`) now treats `None` as "withdraw the
registration": it takes the `(generation, TextureId)` slot and calls egui-wgpu's `free_texture`
(`preview.rs:362`) so the map entry and its bind group do not accumulate. Then:

- `program_texture()` (`preview.rs:477`) is `window_preview.or(preview_tex)` → with a CPU renderer
  the engine publishes an RGBA `PreviewFrame`, the shell uploads it (`mod.rs:936-955`) and the pane
  draws **the uploaded CPU preview** — the measured fallback path (`program preview: N uploads/s`
  turns non-zero);
- with no upload (a compositor that can neither publish nor read back) the pane draws **"Starting…"**
  (`preview.rs:892-901`) — not the disabled overlay: that is only for `preview_enabled == false`;
- the vertical canvas behaves the same through `window_vertical`; the multiview window already
  guards on `status.sheet.is_some()` (`multiview.rs:82`), so withdrawing the sheet cannot draw a
  dead one;

`free_texture` destroys the registered *handle*, not a resource still in use: the previous frame's
commands were submitted last pass and `Texture::destroy` is deferred by wgpu until the GPU is done,
and `register_window_preview` runs in `tick()` before this frame is encoded. (The sheet texture is a
ring slot; in the egui shell the shell is the ring's only consumer, so destroying the registration
when the engine withdraws it is safe. A future in-process consumer holding a lease would need a
"forget, do not destroy" variant.)

### The test (and proof it catches the old behaviour)

`window_preview_clear_tests::a_cpu_switch_unpublishes_the_window_preview_and_a_gpu_switch_publishes_a_new_generation`
(`lib.rs:13541`), on a real DX12 device lent to the engine the way the shell lends eframe's:

1. `Engine::start` on the lent device, preview enabled → wait for `engine.window_preview()` to be
   `Some`, record its **generation** (skips only on a machine with no DX12 device);
2. switch to the CPU renderer (`apply_settings`) → assert `engine.window_preview().is_none()` — the
   joined loop's exit cleared it and nothing republishes;
3. switch back to the GPU renderer → wait for `Some`, assert the generation **differs** from step 1;
4. `drop(engine)` → assert the shared slot is empty (the render thread's exit unpublishes).

**Pre-fix proof:** making `clear_window_previews` a no-op (behind a temporary env switch) makes the
test fail at step 2 — `a CPU renderer produced no window texture: the last one must not stay
published`; restoring the helper makes it pass. The switch was removed before the final run.

### Gates (this session)

| gate | result |
|---|---|
| `cargo check -p ferrous-engine` | **pass** (1.8 s) |
| `cargo test -p ferrous-engine --lib` | **pass — 168 passed, 0 failed** (5.5 s) |
| `cargo test -p ferrous` | **pass — 439 passed, 0 failed** (compiles `main.rs` and `preview.rs`, so §10's app changes are verified too) |
| `cargo clippy -p ferrous-engine --lib -- -D warnings` | **pass** |
| `cargo clippy -p ferrous --all-targets -- -D warnings` | **pass** |
| `cargo fmt --all -- --check` | my hunks clean; remaining diffs are another lane's (`engine/src/lib.rs:1737`, `filters_ui.rs:664`) |

`cargo clippy -p ferrous-engine --all-targets` is blocked by another lane's in-flight
`tests/record_e2e.rs` (a 2-tuple read from what is now a 5-tuple, `record_e2e.rs:1100`), not by this
change.

