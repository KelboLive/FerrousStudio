# Hunt: what is in the 69.9 MiB binary, and what the first frame waits on

**Scope:** read-only. No app launch, no release build, no edits outside this file.
**Binary:** `target/release/ferrous.exe`, 73,308,672 bytes (**69.91 MiB**), built 2026-12-08 19:26,
`strip = true`, `lto = "thin"`, `codegen-units = 1`, `opt-level = 3`, `panic` = unwind (default).
**Startup evidence:** the packaged 1.1.6 run's own log at
`target/app-package/verify-app/ferrous-studio.log` (2026-12-08 14:41:18Z) — the only real
`[startup]` line on disk. The size analysis is of the current exe; the launch numbers are from that
packaged build, which may differ slightly from the current tree.

**Tooling note:** `cargo bloat` is not installed. Instead I used `llvm-pdbutil dump
-section-contribs` and `dump -modules` on `ferrous.pdb` (15.98 MB, kept beside the exe). A PDB
section contribution is the linker's own record of how many bytes each input object put into each
output section, so this is a per-crate linked-size measurement, not an estimate. The sums reproduce
the PE sections to within 0.3 MiB (`.text` 50.33 vs 50.63 MiB, `.rdata` 17.49 vs 17.54 MiB).

## 0. Headline

- **What dominates:** the **Matte / tract ML stack at 28.26 MiB (38.6%)** — `tract_*` 22.27 MiB of
  code plus the 5.88 MiB ONNX model. Then the app + Ferrous crates at 17.75 MiB (25.4%), the
  GUI+text stack at 7.10 MiB, and wgpu/naga at 5.83 MiB. The **Windows bindings are 0.03 MiB**.
  **FFmpeg is not in the exe**: it is a 165 MiB sidecar. Embedded assets are the model (5.88 MiB),
  starter WAVs (0.87 MiB) and two icons (0.07 MiB); the bundled egui TTFs are dead-stripped.
  **`crt-static` is 0.29 MiB**, measured — it is not a meaningful share, and the "duplicated CRT per
  crate" premise is wrong (one copy is linked).
- **What the first frame waits on:** **process → window = 405 ms of 461 ms (88%)**. The app's own
  work (JSON, engine start, layout, first UI pass, present) is the remaining **56 ms**. The longest
  step is eframe/winit + wgpu adapter enumeration + D3D12 device/surface creation — and the log
  shows **Vulkan is initialized and discarded** before DX12 is picked. The highest-value *deferral*
  is `prewarm_ffmpeg` (warm ~5 ms, cold up to ~120 ms); the highest-value *startup change* is
  restricting wgpu to DX12 (est. 20–100 ms), because no deferral can move the 405 ms device step.

---

## 1. The binary

### 1.1 PE sections (measured)

| section | bytes | MiB | what it is |
|---|---:|---:|---|
| `.text` | 53,080,496 | **50.63** | all code: Rust crates, egui/wgpu, the static CRT, native C/asm |
| `.rdata` | 18,389,732 | **17.54** | read-only data: the ONNX model, WAVs, icons, string/vtable/const data |
| `.pdata` | 1,509,840 | **1.44** | x64 unwind/function tables (one record per function) |
| `.reloc` | 176,956 | 0.17 | base relocations |
| `.rsrc` | 84,344 | 0.08 | icon/version resource |
| `.data` | 65,024 | 0.06 | writable data |
| `.fptable` | 256 | 0.00 | — |
| **total** | **73,306,648** | **69.91** | |

There are **no `.debug_*` sections**: `strip = true` already removed them from the exe. The 15.98 MB
`ferrous.pdb` is a separate file; make sure packaging does not include it (it would add 16 MB to the
zip, not to the exe).

### 1.2 Per-crate code+data (measured, top 22)

`text+rdata` per crate, from the PDB contributions. The top three individual crates are
**`tract_core` 12.18 MiB, the app crate `ferrous` 8.74 MiB, `ferrous_matte` 6.00 MiB**.

| crate | MiB | share | what |
|---|---:|---:|---|
| `tract_core` | 12.18 | 17.4% | ONNX inference runtime (Matte / background removal) |
| `ferrous` (the app) | 8.74 | 12.5% | egui shell: all `app/src` code + its generic instantiations |
| `ferrous_matte` | 6.00 | 8.6% | the person-segmentation filter; **5.90 MiB is the model in `.rdata`** |
| `tract_onnx` | 2.96 | 4.2% | ONNX front end |
| `naga` | 1.98 | 2.8% | WGSL → backend shader translation |
| `wgpu_core` | 1.85 | 2.6% | wgpu |
| `tract_nnef` | 1.83 | 2.6% | NNEF front end |
| `tract_hir` | 1.53 | 2.2% | tract high-level IR |
| `egui` | 1.45 | 2.1% | immediate-mode UI |
| `wgpu_hal` | 1.32 | 1.9% | wgpu HAL (D3D12/DXGI) |
| `ferrous_capture` | 1.30 | 1.9% | DXGI/WGC/MF capture |
| `epaint` | 1.18 | 1.7% | egui paint/tessellation |
| `tract_linalg` | 1.17 | 1.7% | tract kernels (AVX/AVX-512 asm) |
| `ferrous_engine` | 1.12 | 1.6% | engine/render orchestration |
| `ferrous_core` | 1.12 | 1.6% | scenes/settings/frames |
| `ferrous_render` | 1.10 | 1.6% | GPU compositor |
| `nnnoiseless` | 1.08 | 1.5% | RNNoise denoise |
| `ferrous_tiktok` | 1.06 | 1.5% | TikTok LIVE |
| `turbojpeg` (native) | 1.18 | 1.7% | libjpeg-turbo (Link JPEG) |
| `tract_data` | 0.97 | 1.4% | tract tensor data |
| `eframe` | 0.90 | 1.3% | eframe shell |
| `tract_transformers` | 0.87 | 1.2% | tract transformers ops |

(Everything below ~0.85 MiB is in the group table; the largest are `ferrous_link` 0.81,
`rustls` 0.81, `reqwest` 0.77, `tract_onnx_opl` 0.75, `vello_cpu` 0.69, `harfrust` 0.56,
`image` 0.52, `ferrous_output` 0.49, `ferrous_audio` 0.42.)

### 1.3 Groups (measured, mutually exclusive)

| group | MiB | share |
|---|---:|---:|
| **ML / Matte** (`tract_*` 22.27 + `ferrous_matte` 6.00) | **28.26** | **38.6%** |
| Other Ferrous crates (capture/engine/core/render/tiktok/link/…) | 9.01 | 12.3% |
| App shell crate (`ferrous`) | 8.74 | 11.9% |
| GUI / text (egui, epaint, eframe, winit, accesskit, harfrust, skrifa, vello_cpu, glifo, …) | 7.10 | 9.7% |
| GPU (wgpu, naga, wgpu_hal, wgpu-core, ash) | 5.83 | 7.9% |
| Networking / TLS / HTTP (rustls, reqwest, ureq, hyper, tokio, ring, …) | 3.15 | 4.3% |
| Native C/asm (turbojpeg 1.18 + static CRT 0.29 + crypto asm) | 1.97 | 2.7% |
| PE metadata/unwind/reloc/resource | 1.75 | 2.4% |
| Other crates (zlib, arboard, ron, serde_json, …) | 1.35 | 1.8% |
| Audio (nnnoiseless, cpal, wasapi, …) | 1.17 | 1.6% |
| Image/media (`image`; turbojpeg is in native) | 0.78 | 1.1% |
| std/core/alloc | 0.34 | 0.5% |
| WebView2 / wry | 0.10 | 0.1% |
| Windows bindings (`windows`, `windows-sys`, …) | **0.03** | 0.0% |
| PE section padding/alignment | ~0.33 | 0.5% |

**The Windows bindings are not a contributor.** They are FFI declarations; 0.03 MiB total. The
premise that they are a large part of a Windows binary is false for this build.

### 1.4 Embedded assets (measured files)

| asset | bytes | MiB | where |
|---|---:|---:|---|
| `assets/models/pphumanseg_2023mar.onnx` | 6,163,938 | **5.88** | `ferrous_matte` `.rdata` (5.90 MiB total) |
| 8 starter WAVs (`assets/sounds/*.wav`) | 913,218 | **0.87** | app `.rdata` |
| `icon-128.rgba` + `logo-48.rgba` | 74,752 | 0.07 | app `.rdata` |
| default egui TTFs | 1,417,504 on disk | 1.35 | **not linked** — see below |
| bundled FFmpeg | 173,051,904 | **165.0** | **a sidecar `dist/ffmpeg.exe`, not in the exe** |

- The **model** is the single biggest object in the file after `tract_core`; it is dead weight on
  every launch that never uses the Matte filter.
- The **WAVs** are only written to `%APPDATA%\…\sounds` the first time the Soundboard dock is
  opened (`starter_sounds::seed_once`), so they are also dead weight at startup.
- **No font payload is in the exe.** `epaint_default_fonts` has a module in the PDB but **zero
  section contributions** (its object was dead-stripped); the rdata accounting has no 1.35 MiB hole
  for it. The app reads `C:\Windows\Fonts\SegUIVar.ttf`/`segoeui.ttf`, `seguisb.ttf`, `consola.ttf`
  at first paint (`app/src/fonts.rs`, S10). The `Ubuntu-Light`/`Hack` strings in the image are font
  *keys*, not the TTFs.
- **The bundled FFmpeg is not in the 69.9 MiB.** It is a 165 MiB sidecar in `dist` (and beside the
  packaged exe); the exe contains only the FFmpeg invocation code (`ferrous_encode` 0.13 +
  `ferrous_output` 0.49 ≈ 0.62 MiB). This matters for the cold-start story below: the probe pays
  for a 165 MiB executable, not for bytes in `ferrous.exe`.

### 1.5 `crt-static`: measured 0.29 MiB, not a meaningful share

The static CRT is **one** linked copy, not one per crate. PDB contributions by library:

| library | MiB |
|---|---:|
| `libucrt.lib` | 0.26 |
| `libvcruntime.lib` | 0.03 |
| `libcmt.lib` | 0.01 |
| **total** | **0.29** |

Imports confirm the property: `llvm-objdump -p` lists only Windows system DLLs (`kernel32`,
`user32`, `dxgi`, `d3d11`, `dwrite`, `mfplat`, `mmdevapi`, `d3dcompiler_47`, …). There is **no**
`VCRUNTIME140.dll`, `MSVCP140.dll` or `ucrtbase.dll` in the import table. (`d3dcompiler_47.dll` is
the OS shader compiler wgpu uses for D3D12 PSOs; it is the driver-side cost in S2/S3, not ours.)

Dropping `crt-static` would:
- save **~0.29 MiB** in the exe (and perhaps a little more from `/GL`-style folding, not measured);
- reintroduce the **VC++ Redistributable** requirement (the exact thing `crt-static` is on for), plus
  the DLL-load/versioning failure mode on a clean machine.

Verdict: **keep it.** 0.29 MiB is 0.4% of the binary; the portability guarantee is worth far more.

### 1.6 Ranked cuts

Estimates are marked; mechanisms are code/profile/feature changes, not measurements, because each
would require a release build to confirm.

| # | cut | MB | how | risk |
|---|---|---:|---|---|
| 1 | **Make Matte optional / a plugin** | **28.26** | Move `ferrous-matte` + `tract-*` behind a `matte` feature or a separately shipped DLL; `ferrous-render` depends on it today with no feature gate | **High** (product): the filter disappears from the base build unless shipped as a plugin/sidecar |
| 2 | **Ship the ONNX model as a sidecar file** | **5.88** | `include_bytes!` → read `assets/models/…onnx` beside the exe (or from `%APPDATA%`) on first Matte use; same for the app installer | **Low**: one file read on first use; a missing file becomes a clear filter error |
| 3 | Global `opt-level = "z"` | 5–15 (est.) | `[profile.release] opt-level = "z"` | **High**: slows compositor/capture/encode hot loops; violates the measured CPU/GPU budget |
| 4 | `panic = "abort"` | 1–4 (est.) | `[profile.release] panic = "abort"`; removes landing pads and much of `.pdata` (1.44 MiB upper bound) | **Medium-high**: no unwinding; any `catch_unwind` (VST3/plugin isolation, tests) changes semantics; the crash hook still runs, but destructors do not |
| 5 | Fat LTO | 1–3 (est.) | `lto = "fat"` (currently thin) | **Low**: build time only |
| 6 | App-crate `opt-level = "s"` | 1–3 (est.) | `[profile.release.package.ferrous] opt-level = "s"`; UI crate only, not the engine/render crates | **Medium**: UI frame time; must be checked against the 60 fps budget |
| 7 | Drop `nnnoiseless` | 1.08 | Make denoise an optional feature | **Medium** (feature loss) |
| 8 | Starter WAVs as sidecar assets | 0.87 | Read `assets/sounds/*.wav` from disk on first Soundboard open instead of `include_bytes!` | **Low**: first open needs the files |
| 9 | Drop `ureq`, reuse `reqwest` | 0.4–0.6 (est.) | The app already links `reqwest` via `ferrous-tiktok`; move the update check to it | **Low**: one HTTP API call changes |
| 10 | Trim `image` features | 0.2–0.4 (est.) | Disable `webp`/`gif` if not needed for sources/screenshots | **Low-medium**: format support |
| 11 | `ferrous-bench` behind a feature | 0.22 | The setup wizard/autotune is the only user | **Low**: wizard unavailable in a base build |
| 12 | Drop `crt-static` | 0.29 | `/MD` + VC++ Redistributable | **High**: clean-machine portability |
| 13 | Debug symbols | **0** | already `strip = true`; the 15.98 MB PDB is separate | none — just do not package the PDB |
| 14 | Windows bindings | 0.03 | nothing to cut | — |

**Not a size win:** lazy blend-mode pipelines and a persisted `PipelineCache` (S2/S3) do not remove
code; they remove *runtime* PSO compiles. The 7 blend pipelines are runtime objects created from the
same WGSL bytes. Keep them in the startup list (they affect first preview, not MB).

**Quick wins that are safe:** model sidecar (5.88), starter WAVs (0.87), `ureq` removal (~0.5),
`ferrous-bench` feature (0.22) = **~7.5 MiB** with no feature loss. Everything above that is a
product or performance trade.

---

## 2. Cold start

### 2.1 The real `[startup]` line

From `target/app-package/verify-app/ferrous-studio.log` (packaged 1.1.6, RTX 4070 Ti SUPER, D3D12,
warm file cache):

```text
[startup] process->window 405 ms; window->app ready 5 ms; app ready->first update 8 ms;
first update 17 ms; first frame presented 461 ms (process);
marks: window 405 ms, app ready 409 ms, first update 417 ms, first frame 435 ms, presented 461 ms
```

Derived per-step costs:

| step | measured | share of 461 ms |
|---|---:|---:|
| **process → window visible** | **405 ms** | **87.9%** |
| window → app ready (`FerrousApp::new` done) | **5 ms** | 1.1% |
| app ready → first update | **8 ms** | 1.7% |
| first update → first frame (update pass ends) | **17 ms** | 3.7% |
| first frame → presented | **26 ms** | 5.6% |
| **process → first present** | **461 ms** | 100% |

The budget (`docs/archive/STARTUP-UI-BUDGET.md`) is process→window **< 300 ms** and window→first frame
**< 200 ms**. Window→presented is 56 ms, comfortably inside the second; **process→window is 105 ms
over the 300 ms target** and is the entire launch problem.

### 2.2 What each step waits on

**1. process → window (405 ms).** This happens before the first line of app code that can be marked.
`startup::window_shown()` is called inside eframe's app creator, which runs after eframe has:
- loaded the 69.9 MiB image (the loader maps it; a warm full read of the file measures 20–27 ms,
  a cold disk is the basis for a higher number; page faults continue into the first frames);
- created the event loop and the Win32 window (winit);
- created the wgpu instance and enumerated adapters;
- created the **D3D12 device** and configured the surface;
- installed the adapter selector that logs `window drawn with Dx12 on …`.

The log shows **Vulkan is initialized too**: `wgpu_hal::vulkan::adapter Found 6 cooperative matrix
configurations` appears immediately before the DX12 pick. `WgpuConfiguration` is not restricted to
DX12; the selector only *prefers* DX12 among the adapters wgpu already enumerated. Loading
`vulkan-1.dll`, creating a Vulkan instance and enumerating adapters is work the app then discards.
**Restricting `backends` to DX12 on Windows (with `WGPU_BACKEND` as the override) is the single
highest-value startup change on this path** — estimated 20–100 ms (basis: a Vulkan loader +
instance + 6-adapter enumeration; not individually measured because it needs a launch).

**2. window → app ready (5 ms).** `theme::apply` + `FerrousApp::new`:
- `Library::open` 0.13 ms, `load_profile` 0.06 ms, `load_collection` 1.2 ms (measured; 500-item
  collection, `docs/archive/AUDIT-PERSISTENCE.md` §1.2);
- `settings_ui::start_probe` spawns (FFmpeg probe off-thread; S8 done);
- `discovery::start_listening` inline (socket bind + listener thread; unmeasured, est. 1–5 ms);
- `share_window_device` (lends the window's device; cheap);
- `Engine::start` inline: `ffmpeg::locate`, `probe_async` spawn, **`prewarm_ffmpeg`** (one FFmpeg
  process; measured 16–18 ms warm / 122 ms first-run through PowerShell, but the packaged 5 ms
  total for this whole step implies either the direct spawn is only ~2–5 ms or that 1.1.6 build
  predates the inline prewarm — the current exe does call it), plugin discovery spawn (2.9 ms on
  a worker), `SystemMonitor::start` (thread + first sample), `AudioEngine::start` (spawns the
  `audio-devices` worker; **the device open is not on this thread**), `SoundboardEngine::start`
  (thread), `cpu::configure`, `spawn_render` (thread), `sync_links` (0 links: ~0);
- `Layout::load_migrated` (RON; unmeasured, est. 1–5 ms), `saved_scenes.clone()` + `History::new`
  (77 µs each at 496 items, measured);
- `ensure_tiktok` only if a saved session exists; `update_check.start` spawns.

So the audit's “audio open inline” is **not** correct in this tree: `AudioEngine::start` spawns a
thread and the WASAPI streams open there (the log's desktop/mic lines are on that worker). The only
3-digit-ms risk in this step is a **cold `prewarm_ffmpeg`**.

**3. app ready → first update (8 ms).** eframe enters the first `update`; `startup::begin_frame`;
`ui()` sets `frames_seen`, the FPS cap, sysmon pause, theme/backdrop, then `tick`: two deep compares
(6 µs each at 496 items), filters pump, preview-texture registration (no frame yet), dock tree and
panel drawing begin.

**4. first update → first frame (17 ms).** The rest of the first `ui`: `fonts::definitions()` reads
Segoe UI Variable/Semibold/Consolas from `C:\Windows\Fonts` (a few MB), egui builds the first font
atlas, the dock tree is laid out, all visible panels are tessellated. This is the S10 cost, measured
at 17 ms in this run.

**5. first frame → presented (26 ms).** egui-wgpu creates/uses its pipelines, uploads the font
atlas, records the draw, submits and presents. The compositor's own pipelines are **not** on this
path: the log prints `GPU compositor: pipeline built` **after** the `[startup]` line, i.e. the first
present does not wait for the 7 blend-mode PSOs. That is why the first-frame number is good even
though the render thread is still building.

### 2.3 Unavoidable vs already deferred vs still inline

**Unavoidable for a correct first frame**
- Process/image load and Win32 window creation.
- One graphics device (D3D12) and surface configuration.
- Font files + first atlas, because the shell must draw readable text.
- The dock layout, settings and scene collection, because that is what the shell draws.
- egui's first pipeline/tessellation/present.
- **Not** the compositor's first picture: the preview can appear after the first present (the log
  proves it does), and the pane can show black/placeholder until the ring publishes.

**Already deferred (verified in the code/log)**
- FFmpeg encoder probe (`probe_async`) — worker.
- Native plugin scan — worker (`ferrous_plugins::start_discovery`), 2.9 ms in the packaged run.
- Monitor and GoXLR enumeration — second UI frame (`frames_seen > 1`), S7.
- Audio device open — `audio-devices` worker, not `Engine::start`.
- Sysmon sampling — `sysmon` worker, paused by the first UI frame when no Stats/Performance dock.
- Update check — worker.
- Compositor pipeline creation — render thread, after the first present.

**Still inline (deferrable)**
| item | cost | basis | risk if moved after first frame |
|---|---:|---|---|
| `prewarm_ffmpeg` | **5 ms warm / up to ~120 ms cold** | packaged app-ready 5 ms total; direct probe 16–18 ms warm, 122 ms first-run | first `Output::start` may pay one FFmpeg probe (16–120 ms) once, or read the cache late; no first-frame impact |
| `probe_async` (also FFmpeg) | 0 on the UI thread, but disk/CPU contention | spawns a 165 MiB `ffmpeg.exe` process; the first frame shares the disk | none; the first Go Live already tolerates a cache miss |
| `discovery::start_listening` | 1–5 ms (est.) | socket bind + thread | Link receiver unavailable for a few ms after launch; acceptable |
| `sync_links` | ~0.1 ms idle; up to network connect with configured links | code: `locate` + start each enabled sender | a configured Link starts one frame later; acceptable |
| `SystemMonitor::start` → `start_paused` | thread spawn ~0.1 ms; first sample 1–10 ms on the worker | `start_paused` already exists | Stats dock shows empty for one extra sample; acceptable |
| `ensure_tiktok` (saved session) | unmeasured, est. 20–100 ms (TLS/runtime/keyring) | code path only when saved | Go Live would need to build it on demand, adding that cost to the first Go Live instead of the launch; needs a measurement |

**Concrete deferrals, ranked by saved ms (cold / warm)**
1. **`prewarm_ffmpeg` after the first present**: **~100–120 ms cold / 5 ms warm**. Highest value;
   the FFmpeg answer is only read by `Output::start`.
2. **`probe_async` after the first present**: removes concurrent disk contention for the 165 MiB
   sidecar on a cold cache (unmeasured; likely 10–50 ms of first-frame jitter).
3. **`discovery::start_listening` after the first frame**: ~1–5 ms.
4. **`sync_links` after the first frame**: ~0.1 ms idle, more with configured links.
5. **`SystemMonitor::start_paused`**: ~0.1 ms spawn + avoids a first-sample spike.
6. **`ensure_tiktok` lazy**: unmeasured, potentially tens of ms when saved.
7. JSON/layout/fonts: **not deferrable** without a placeholder shell (1.4 ms + 1–5 ms + 17 ms).

**The real fix is not a deferral.** 405 of 461 ms is process→window; the app's own work is 56 ms.
The two concrete startup changes that attack the 405 ms are:
- **Restrict wgpu to DX12** (`backends = dx12`, `WGPU_BACKEND` as override) so Vulkan is not
  initialized/enumerated: estimated **20–100 ms**.
- **Persist a `wgpu::PipelineCache`** (S3) and create only the `Normal` blend pipeline at startup
  (S2), for the *first preview* (<2 s budget), not the first present. These do not change the 405 ms
  window/device step.

The Qt shell measured `ENGINE_STARTED` 3 ms after window show and **238 ms from process** on the
same class of machine (`docs/archive/REBUILD-PROGRESS.md:119`), i.e. its window+device path is ~167 ms
cheaper than eframe's 405 ms. That gap is the strongest evidence that the 405 ms is the shell/device
stack, not the app's work.

### 2.4 What is missing from the marks

The four milestones already exist in `app/src/startup.rs` (window, app ready, first update, first
frame) plus the presented mark; nothing needs adding for them. What is **not** instrumented is the
inside of `Engine::start` and `FerrousApp::new`:

- `prewarm_ffmpeg` start/end,
- `AudioEngine::start` return (not the device open, which is on another thread),
- `spawn_render` return,
- `sync_links` start/end,
- `discovery::start_listening` start/end,
- `Layout::load_migrated` end.

Those six marks would turn the 5 ms “app ready” step into a per-item table on the next
`FERROUS_STARTUP_LOG=1` run. They should not be added without a build; this doc names them only.

### 2.5 Caveats

- **One packaged run, one machine** (RTX 4070 Ti SUPER, NVMe, warm file cache). The 405 ms is
  `process->window`, so it includes OS/driver variance; cold disk could add 50–300 ms depending on
  the volume.
- **Warm/cold is not separated.** The ffmpeg probe is the one item with a measured cold penalty
  (122 ms first-run vs 16–18 ms warm), but the packaged run's 5 ms app-ready says its own cache was
  warm.
- The packaged build is **1.1.6**; the current tree (and current 69.9 MiB exe) may differ. The size
  analysis is current; the launch marks are 1.1.6.
- The 17 ms first-update / 26 ms present split includes font reading and egui pipeline creation;
  I did not isolate them (would need extra marks or a launch).
- `cargo bloat` is absent; the PDB section-contribution method is the substitute and is stronger
  for a stripped exe. No release build was run to verify any cut.
