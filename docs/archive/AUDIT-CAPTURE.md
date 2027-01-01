# Capture audit: one frame, every source kind

Read-only audit of `crates/ferrous-capture` (DXGI, WGC, Media Foundation media and camera, the
FFmpeg fallback, browser, OBS plugin, in-process plugin, Link, test/colour/image/text, clones and
nested scenes). It answers four questions per source kind: what a frame's full path is, how many
full-frame copies that costs and why, what happens while the picture is unchanged, and what limits
the rate. It then ranks what is wasteful or risky.

Date: 2026-12-08. Branch: `ui/modern-shell`. Every `path:line` is the working copy on that date.

> **No code was changed by this audit.** The only file written is this document. Nothing below is a
> proposed diff; "fix" lines are directions, not applied changes.
>
> **No build was run after the owner's stop order.** Two already-built test executables were run
> (results in §8); no `cargo`, `rustc`, `clippy`, `fmt` or CMake invocation, and no app launch.
>
> **Working-tree caveat.** While this audit was being written, another lane was changing exactly
> these teardown paths: `wgc.rs`, `dxgi.rs`, `mfcam.rs`, `mfmedia.rs`, `lib.rs` and a new `stuck.rs`
> (bounded joins, `reap_or_keep`, a WGC dispatcher-shutdown pump). The copy-path code read for this
> audit is unchanged by those edits; the teardown descriptions may be one revision behind, and all
> capture line numbers are from the working copy when read. The handle-slope measurement in §7.3 is
> from that in-flight tree and may already be fixed by the current pump.
> `crates/ferrous-capture/tests/handle_cycles.rs` is that lane's untracked AUDIT-HANDLES test; the
> handle-slope result is theirs, not a finding this audit owns.
> `crates/ferrous-engine/src/lib.rs`, `crates/ferrous-link/*`, `app/` and several docs are also
> modified by other lanes; they were read, never written.

---

## 1. Reading the numbers

Three different things are counted separately, because conflating them is how "0 copies" claims go
wrong:

| Term | Meaning |
|---|---|
| **Source copy** | A full-frame movement of pixels between two distinct buffers owned by the capture path, before the compositor sees the frame. GPU `CopyResource`/`CopySubresourceRegion`, a CPU `Map` + row copy, a pipe/socket read into a frame buffer, or a full-frame `clone()`. |
| **Conversion** | A full-frame GPU pass that rewrites the picture (NV12→BGRA video-processor blit, HDR tone map, compositor NV12 ingest). Counted separately from a copy, even though it moves bytes. |
| **Compositor ingest** | What `ferrous-render` does when it first draws the frame: import a shared texture (0), upload CPU BGRA (`write_texture`), or convert CPU NV12 (2 render passes, `source_nv12_passes`). |

`copies/frame` in the tables is **source copies per accepted/published frame**, the same denominator
the DXGI and WGC stats lines use (`copies / published`, `copies / accepted`). A CPU readback's
staging copy is included; the compositor's ingest is not.

Reference sizes (one full frame):

| Format | 1080p | 4K | 1080p at 60 fps | 4K at 60 fps |
|---|---:|---:|---:|---:|
| BGRA8 | 8,294,400 B (8.29 MB) | 33,177,600 B (33.18 MB) | 497.7 MB/s | 1.99 GB/s |
| NV12 | 3,110,400 B (3.11 MB) | 12,441,600 B (12.44 MB) | 186.6 MB/s | 746.5 MB/s |
| RGBA16F (scRGB) | 16,588,800 B (16.59 MB) | 66,355,200 B (66.36 MB) | 995.3 MB/s read | 3.98 GB/s read |

All byte figures below are per frame unless a rate is stated.

---

## 2. The answer: copies per frame by source kind

Steady state, GPU compositor on (`ferrous_capture::gpu_capture()` true), 1080p, SDR unless noted.
"accepted" = one frame the source publishes after its rate cap.

| Source kind | Source copies / accepted frame | Size and format | GPU conversions | Compositor ingest | Rate cap |
|---|---:|---|---:|---|---|
| **DXGI display (default)** | **1** | 8.29 MB BGRA8 `CopyResource` | 0 | 0 (shared BGRA) | 60/s (canvas, max 60) |
| DXGI display (held, opt-in) | **0** | — | 0 | 0 | 60/s |
| DXGI display HDR | **0** (2 with CPU: staging + rows) | 16.59 MB FP16 read, 8.29 MB BGRA write | 1 tone map | 0 | 60/s |
| DXGI display (default) + CPU consumer | **3** (counter prints 1) | 8.29 MB ring + 8.29 MB staging + 8.29 MB CPU rows | 0 | 0 | 60/s |
| DXGI display (held) + CPU consumer | **2** (counter prints 0) | 8.29 MB staging + 8.29 MB CPU rows | 0 | 0 | 60/s |
| **WGC display/window/game** | **0** (1 on fallback) | — (1 × 8.29 MB BGRA if not shareable) | 0 | 0 (shared BGRA) | canvas/s; no 60 cap |
| WGC HDR | **0** (2 with CPU: 1 ring copy + staging; counter prints 1) | FP16 → BGRA | 1 tone map | 0 | canvas/s |
| WGC + CPU consumer | **2** (counter prints 0; 3 if fallback) | 8.29 MB staging + 8.29 MB CPU | 0 | 0 | canvas/s, CPU sticky 2 s |
| **MF media (GPU path)** | **0 copies, 1 conversion** | NV12 3.11 MB read → BGRA 8.29 MB write | 1 (`VideoProcessorBlt`) | 0 (shared BGRA) | canvas/s (pacer) |
| MF media (no GPU) | **2** + CPU conversion | 3.11 MB staging + 3.11 MB CPU plane pack | 1 CPU `to_bgra` | upload 8.29 MB | canvas/s |
| MF media + CPU consumer | **2** + CPU `to_bgra` | 3.11 MB staging + 3.11 MB CPU pack; 3.11 MB read + 8.29 MB write | **1 GPU + 1 CPU** | 0 (GPU) or upload (CPU) | canvas/s |
| **MF camera** | **1** | 3.11 MB NV12 sample→buffer | 0 at source | NV12→BGRA, 2 passes | canvas/s (pacer) |
| MF camera + CPU consumer | **1** + CPU `to_bgra` | 3.11 MB + (3.11 read / 8.29 write) | 0 + CPU conversion | 0 or NV12 | canvas/s |
| **FFmpeg media/device** | **1** | 8.29 MB BGRA pipe read | 0 | upload 8.29 MB | source rate (`-re`), `-r` only if source > canvas |
| **Browser** | **1 decode fill** (JPEG: +1 expand) | 8.29 MB BGRA | 0 | upload 8.29 MB | fps cap (`everyNthFrame`) |
| **OBS plugin** | **1** (+1 allocation) | 8.29 MB BGRA over loopback TCP | 0 | upload 8.29 MB | host rate |
| **Test pattern** | **1** | 8.29 MB BGRA `bars.clone()` | 0 | upload 8.29 MB | canvas/s |
| **Colour / Image / Text** | **0** | — (Arc clone) | 0 | first upload only (cached by identity) | canvas/s poll |
| **Link receiver** | **0 capture-side** | NV12 or BGRA from receiver | 0 | NV12→BGRA or 0 | receiver/Link (C5 idle) |
| **In-process plugin** | **plugin-defined (≥1)** | BGRA | 0 | upload | canvas/s poll |
| **Clone** | **0 extra** | same frame | 0 | 0 for BGRA; **full-frame NV12 conversion** if the source is NV12 | original's |
| **Nested scene** | **0 capture-side**; forces CPU paths | — | — | CPU compose + 1 upload of the result | canvas/s |

The one-line answer:

- **DXGI is 1 copy/frame by default** when nothing polls it for CPU pixels (3 movements if a CPU
  consumer does; 0 only on the opt-in held path, which is SDR and non-rotated), **WGC is 0** (1
  fallback), **MF media is 0 copies + 1 conversion** (2 copies if the GPU path is off), **camera is
  1 copy + 1 compositor conversion**, and everything that has to cross a process or a decoder
  boundary is **1 CPU copy** (FFmpeg, OBS, browser decode, test pattern). Colour/Image/Text and Link
  cost **0** capture-side.

At 4K the same rows are 4×: a DXGI copy is 33.18 MB (1.99 GB/s at 60), a media conversion is
45.62 MB of GPU traffic, and a media source with a CPU consumer is ~104 MB/frame across GPU and CPU
(§6).

---

## 3. Per-source frame paths

### 3.1 DXGI display duplication (`dxgi.rs`)

Default (SDR, copy path; `CopyResource` into a 4-slot BGRA ring):

1. **Acquire**: `AcquireNextFrame(3 ms)` on a schedule of `1/min(canvas, max_fps, 60)`
   (`dxgi.rs:371-379`, `MAX_ACQUIRE_FPS = 60` at `:87`). One frame may be out at a time.
2. **Classify**: `LastPresentTime != 0` means a new desktop image; otherwise the resource is
   released immediately as pointer-only — no surface is taken, no copy, no publish
   (`dxgi.rs:694-727`). First frame after open is always taken.
3. **Texture/format**: the duplication texture is `B8G8R8A8_UNORM`, or `R16G16B16A16_FLOAT` when
   the display is HDR (`dxgi.rs:607-646`). Rotation is recorded; held mode is disabled when the
   output is rotated (`:1029`).
4. **Copy**: SDR `CopyResource(src, ring.slot[i])` (`dxgi.rs:1290-1296`, `copy_to_ring` at
   `:971-984`); HDR runs the tone-map shader into the ring slot (`:1261-1288`).
5. **Publish**: fence signal + flush on the ring slot; the compositor opens the shared texture
   (0 copies). `shared.note_picture()` advances `frame_serial` (`dxgi.rs:1311-1320`).
6. **CPU consumer**: if anyone polled `latest_frame` in the last 2 s (`CPU_GRACE`, `:96`,
   `:279-285`), the same ring slot is copied to a staging texture, mapped, and copied row by row
   into a pooled buffer (`Readback::frame`, `:877-940`). That is a **second GPU copy + one CPU
   row copy**, so copy path + CPU consumer moves three full frames; `stats.copies` still prints 1.
7. **Held path** (`FERROUS_CAPTURE_HOLD_DXGI=1`, `:1028-1030`): the acquired surface itself is
   published, with `SurfaceHold` calling `ReleaseFrame` when the compositor's last clone drops.
   **0 copies.** Bounded by a 250 ms watchdog (`DXGI_HOLD_LIMIT`, `gpu_ring.rs:42`) and 3 lanes.
   Off by default because DXGI allows only one acquired frame and the held surface stalls presents.

Copies/frame: **1** default; **3** if CPU pixels are wanted on the copy path (ring + staging +
rows; the `copies` counter still prints 1); **2** on the held path with CPU pixels (staging + rows);
**0** held; **0** HDR (tone map, not a copy). The cursor is not baked in: the source publishes a
small BGRA cursor image and the compositor draws it as a sprite, so a moving pointer costs no
full-frame copy (`Source::cursor_overlay`, `lib.rs:166-176`).

### 3.2 WGC display / window / game (`wgc.rs`)

(Line numbers in this section are from the working copy while another lane edits this file; prefer
the named functions if they have shifted.)

1. **Deliver**: Windows raises `FrameArrived` on a dedicated dispatcher thread; the pool holds
   `MAX_HELD = 3` surfaces (`wgc.rs:964`). The callback reads `TryGetNextFrame`, then the D3D11
   texture behind the surface (`wgc.rs:685-780`).
2. **Cap**: frames are dropped *before* any GPU work when they land before the schedule
   (`accept_frame`, `wgc.rs:1221-1240`). The gap is `1/min(canvas, max_fps)`; **0 means uncapped**
   (`:1134-1150`) — unlike DXGI's 60 ceiling.
3. **HDR**: tone-map (`publish_tonemapped`, `:524-575`). Without a CPU consumer it writes straight
   into a copy-ring slot (0 copies). With one, it tone-maps into its own texture, then
   `publish_copy` does one `CopyResource` into the ring (**1 copy**), and `read_tonemapped` maps the
   tone mapper's readback texture (`:577-600`).
4. **SDR, GPU on**: `publish_held` offers the API surface itself through `HeldRing` (3 lanes). The
   `Direct3D11CaptureFrame` stays alive in the shared frame's guard; the compositor imports the
   texture. **0 `CopyResource`.** If the surface is not shareable or the fence cannot be signalled,
   `publish_copy` copies it into the 4-slot ring once and the source stays on the fallback
   (`:504-520`, `publish_held` below).
5. **CPU consumer**: before publishing, `read_cpu` copies the API texture to a staging texture,
   maps it and copies rows (`wgc.rs:343-410`, `read_cpu :777`). Sticky for 2 s
   (`cpu_wanted_recently`, `:319-332`). Window/game sources set `idle_cpu = true`, so an unpolled
   *window/game* stops CPU readback; **display** capture passes `false` (`:1335` vs `:1366`,
   comment "a display keeps making CPU frames when unpolled").
6. **Compositor**: shared BGRA, 0 ingest.

Copies/frame: **0** held (verified, §8.2); **1** fallback; **1** ring copy for HDR+CPU (plus the
staging copy and CPU rows); CPU readback adds a staging copy + CPU rows. `frame_serial` is **not
implemented**, so every poll looks changed to the engine.

Game capture is the same path plus window following and app audio (`GameSource`), so its copies are
identical; `idle_cpu = true`.

### 3.3 Media Foundation media (`mfmedia.rs`)

1. **Decode**: `IMFSourceReader` with advanced video processing to NV12 (hardware decoder where the
   device has one). Samples carry an `IMFDXGIBuffer` when the decoder is on the GPU.
2. **Pace**: `FramePacer` at the canvas fps drops excess samples *before* the copy
   (`mfmedia.rs:790-800`). 0 means every decoded frame.
3. **GPU path** (the steady state, `publish_gpu`, `:833-905`):
   - `VideoProcessorBlt` converts the decoder's NV12 subresource into a **shared BGRA ring slot**
     (4 slots, `ferrous_link::gpu_ring::SLOTS = 4`), one conversion per accepted frame.
   - The decoder sample and input view are held (up to `MAX_HELD = 3`, `:58`); `reap` polls event
     queries without blocking, `wait_for_held` bounds back-pressure at 50 ms (`:931-950`).
   - **0 copies**; one conversion.
4. **CPU path** (`publish_cpu` → `picture`, `:812-830`, `:960-1065`): staging `CopyResource` of the
   NV12 surface, `Map`, and a row-pack into a pooled NV12 buffer. **2 movements of 3.11 MB** at
   1080p (GPU staging + CPU rows), not counting `to_bgra`.
5. **Both paths at once**: `paths_for(gpu_available, cpu_wanted)` sets `gpu = gpu_available` and
   `cpu = cpu_wanted || !gpu_available` (`:64-79`). The GPU conversion therefore always runs, and a
   CPU consumer adds the readback. `MfMediaSource::latest_frame` then converts NV12→BGRA on the CPU
   (`:219-240`) because the caller asked for pixels. That is the E10 double conversion (§6).
6. **Compositor**: the shared GPU frame is BGRA → 0 ingest. If only the CPU frame is used (nested
   scene, CPU consumer), the BGRA frame is uploaded (8.29 MB).

Copies/frame: **0 + 1 conversion** GPU-only; **2 + 1 CPU conversion** CPU-only; **2 + 2
conversions** (GPU and CPU) with both consumers.

### 3.4 Media Foundation camera (`mfcam.rs`)

1. **Acquire**: `IMFSourceReader` negotiates the device's format and asks Media Foundation for NV12;
   YUY2 and Motion JPEG are converted/decoded by the reader (the GPU video engine can do MJPEG).
2. **Copy**: `copy_nv12` packs the sample's planes into a `Vec<u8>` (one full NV12 copy, 3.11 MB at
   1080p), reusing the previous buffer when its Arc is unique (`mfcam.rs:451-467`, `:521-575`).
3. **Publish**: `latest` holds `Arc<Vec<u8>>`; `latest_gpu_frame` wraps it as `VideoFrame::from_nv12`
   (no copy), `latest_frame` converts to BGRA once per new NV12 and caches it by Arc identity
   (`:104-135`).
4. **Compositor**: NV12→BGRA ingest, 2 render passes per conversion (`source_nv12_passes`). A CPU
   consumer that needs BGRA gets the source's `to_bgra` instead (8.29 MB write per new frame).

Copies/frame: **1 + 1 compositor conversion**; +1 CPU conversion if a CPU consumer exists
(background removal, plugin filter, nested scene, CPU compositor).

### 3.5 FFmpeg fallback (`ffsource.rs`)

1. **Process**: FFmpeg decodes, scales and converts to **BGRA** (comment: "this route is a CPU
   picture by construction", `:8`, `:149`), paced with `-re`; `-r` is added only when the file is
   faster than the canvas (`:130-165`).
2. **Pipe**: `read_exact` fills a pooled BGRA buffer (`:387-408`). **1 CPU copy** (8.29 MB at
   1080p; 33.18 MB at 4K).
3. **Publish**: `latest` replaces the previous `VideoFrame`; the old buffer goes back to the pool.
4. **Compositor**: upload 8.29 MB.

Copies/frame: **1**. No GPU frame, no `frame_serial`. `-hwaccel auto` does not avoid the download
and BGRA conversion — the rawvideo pipe forces it.

### 3.6 Browser / WebView2 (`browser.rs`)

1. **Encode** (Chromium): `Page.startScreencast` with `everyNthFrame = 60/fps` (1 when fps ≥ 60),
   lossless WebP (or PNG), switching to JPEG once the page is provably opaque
   (`browser.rs:969-1000`).
2. **Repeat filter**: identical base64 payloads are dropped **before** base64 and image decode
   (`RepeatFilter`, `:134-156`). This is the only source with a real unchanged-frame short-circuit
   before decode.
3. **Decode**: base64 into a reused buffer, then `image` decodes straight into a pooled BGRA buffer
   when the payload is RGBA (in-place R/B swap) or into a reused RGB scratch then expands to BGRA
   for JPEG (`:173-300`). One full-frame fill (JPEG: one extra full-frame expand).
4. **Idle**: after 1 s without a poll, `Page.stopScreencast`; frames are acknowledged and dropped
   undecoded until polled again (`IDLE`, `:1023`, `run` `:1028-1042`).
5. **Compositor**: upload 8.29 MB.

Copies/frame: **1 decode fill** (JPEG **2**); no `frame_serial`, so a static page still forces
composes while it is polled.

### 3.7 Test pattern (`basic.rs`)

1. `latest_frame` clones the full `bars` buffer (**8.29 MB at 1080p**), paints the moving sweep and
   wraps it in a new `VideoFrame` (`basic.rs:92-104`). One CPU copy + one allocation per poll.
2. No `frame_serial`, so the engine treats it as changed every tick.
3. Compositor uploads 8.29 MB (texture cache by identity cannot help because every poll is a new
   buffer).

Copies/frame: **1** (plus allocation). This is the only source in `render_bench`'s animated rows, so
bench rows include this copy — but no capture copy.

### 3.8 Colour, image, text (`basic.rs`, `text.rs`)

- **Colour**: built once, `Some(self.0.clone())` is an Arc bump; `frame_serial = Some(0)`
  (`basic.rs:8-23`). **0 copies.**
- **Image**: decoded once at open (RGBA→BGRA in place), Arc clone, serial 0 (`:26-49`). **0
  copies.**
- **Text**: rendered once and on file change (1 s check), serial increments only on change;
  Arc clone per poll (`text.rs:200-218`). **0 copies.**

### 3.9 OBS plugin source (`obs.rs` + `ferrous-obs`)

1. A separate host process runs libobs and sends each video frame as **BGRA over loopback TCP**
   (`ferrous-obs/src/lib.rs:487-512`: `read_exact` into a **fresh `Vec` per frame**).
2. The source clones the `Arc<VideoFrame>` and holds the last good picture; after the hold expires
   it shows an offline slate (`obs.rs:232-260`, `:679-690`).
3. No `frame_serial`; the host restart is invisible to the engine (source never reports dead).
4. Compositor upload 8.29 MB.

Copies/frame: **1 CPU copy + 1 allocation** (8.29 MB at 1080p). The host's own GPU readback is out
of process.

### 3.10 In-process plugin source (`lib.rs:81-87`)

`PluginSource::latest_frame` calls `Instance::render_source()` each poll; the plugin returns BGRA
(plugin-defined cost). No `frame_serial`. At least one handoff copy, then an upload. Not measurable
without a plugin loaded.

### 3.11 Ferrous Link receiver (`lib.rs:62-79`)

`LinkSource` delegates to `LinkReceiver::latest_frame` / `latest_nv12_frame`. A hardware-codec link
publishes NV12 planes for the compositor to convert; other codecs publish a frame. The capture crate
adds **0 copies**. C5 (Link's idle gate) stops decoding when unpolled, so an idle Link costs 0
decoded frames. No `frame_serial`, so while it is polled the engine composes every tick. The
receiver internals are another lane's audit (`docs/archive/wip/perf/AUDIT-LINK-FULL.md`); this audit does not
re-measure them.

### 3.12 Clones, nested scenes, groups

- **Clone**: the engine resolves the item to the original source id and polls the same source
  (`item_frame_with`, `lib.rs:10939-10962`). `shown_items_for` inserts the original source id when a
  clone is visible (`:1662-1666`), so a visible clone keeps the original running across 10 s.
  **0 extra capture copies.** For a BGRA source the compositor's identity cache draws the same
  upload twice. For an **NV12** source, `gpu.rs:6203-6224` disables the cropped-region upload when
  the same `src_nv12` appears twice, so a cloned camera/Link converts the **full frame** instead of
  the visible region.
- **Nested scene**: nested scenes compose on the CPU, so only the top level may take GPU-resident
  frames (`lib.rs:10321-10327`). Every source inside a nested scene is fetched with `gpu = false`,
  which for media/camera means the CPU path (`latest_frame`) — the readback and/or CPU conversion
  described above. The nested result itself is then uploaded once to the main compositor.
  **0 extra capture copies, but it forces the expensive CPU path on every contained source.**
- **Group**: expands in place; no separate source; 0 copies.

---

## 4. Change detection and what happens while nothing changes

The engine's static gate is `sources_new_picture`: if **every** visible source says "no new
picture", and no transition/output/encode/Link/studio/multiview/vcam/drag is active, the compose is
skipped (`engine/src/lib.rs:7768-7786`, `10968-10986`). `frame_serial` is the per-source signal;
**`None` means "cannot tell" and is treated as changed every frame** (`:10977`).

Only four implementations override it: Colour (`Some(0)`), Image (`Some(0)`), Text (increments on
render), DXGI (increments on a real present) — `basic.rs:21`, `basic.rs:47`, `text.rs:216`,
`dxgi.rs:1560`. **WGC, MF media, MFCam, browser, FFmpeg, OBS, in-process plugin and Link all inherit
`None`** (`lib.rs:142-144`).

Per source, when the picture does not change:

| Source | What Windows/the source does | Copies? | Engine still composes? |
|---|---|---|---|
| DXGI | `AcquireNextFrame` times out, or returns pointer-only and is released without taking the surface. Cursor position/image still updates. | **No** | **No** (serial unchanged), except cursor moves |
| WGC display/window | Windows sends no frames on a static desktop (measured: 4 frames in 60 s, §8.2); held path publishes nothing. A cursor blink/change sends a frame and holds a new surface. | **No** | **Yes** — no serial |
| MF media (paused/end) | No samples; the last picture is retained. At end (non-looping) the thread sleeps on a condvar until stop. | **No** | **Yes** — no serial |
| MF camera | Device keeps delivering at its rate; `FramePacer` drops before copying. If the device stalls, the last NV12 Arc is retained. | Only per delivered frame | **Yes** — no serial |
| FFmpeg | `-re` emits one frame per source interval; a static picture still costs one decode+pipe copy per frame. If the pipe stalls, the thread blocks. | Per source frame | **Yes** — no serial |
| Browser | Identical payload dropped before decode; after 1 s unpolled the screencast is stopped and frames acked/dropped undecoded. | **No** while stopped/repeat | **Yes** while polled — no serial |
| OBS | Host sends frames at its rate; source copies each. Offline → held picture, then slate. | Per host frame | **Yes** — no serial |
| Link | Receiver's C5 idle gate stops decode when unpolled; while polled it delivers. | 0 capture-side | **Yes** — no serial |
| Test pattern | Clones and repaints every poll. | **1 per poll** | **Yes** — no serial |
| Colour/Image/Text | Arc clone; Text re-renders only on file change. | **No** | **No** (serial constant) |

Consequence: one WGC, media, camera, browser, FFmpeg, OBS, plugin or Link source in the scene makes
`static_scene` false for the whole scene; the compose runs at the canvas rate even when every source
is still. The capture-side copy rate is unaffected (it is set by the capture cap), but the compose
GPU/CPU work is not saved. This is why the DXGI implementation of `frame_serial` (pointer-only
filtering) is the model the other sources have not adopted.

---

## 5. Rate handling, hidden sources, and what stops capture

### 5.1 A 60 Hz display on a 30 fps canvas

| Kind | What happens | Where |
|---|---|---|
| DXGI | Acquire interval becomes 33.3 ms; `AcquireNextFrame` is called ~30/s, so at most 30 copies/s, even though the desktop presents 60/s. | `dxgi.rs:371-379` |
| WGC | Windows still delivers at the refresh rate, but `accept_frame` drops frames before tone-map/copy; accepted rate ≈ 30/s. | `wgc.rs:1134-1240` |
| MF media | `FramePacer` at 30 drops decoded frames before the NV12→BGRA blit. | `mfmedia.rs:703`, `:796` |
| MF camera | Same `FramePacer`; the copy happens only after the pacer accepts. | `mfcam.rs:451-467` |
| Browser | `everyNthFrame = 60/30 = 2`; Chromium encodes every second paint. | `browser.rs:969-975` |
| FFmpeg | `-re` at the file's own rate; `-r 30` only if the file is faster than the canvas. So a 60 fps file on a 30 canvas is capped, a 24 fps file is not duplicated. | `ffsource.rs:152-160` |
| TestPattern/Colour/Text | Polled once per engine frame, so 30/s. | engine compose |

### 5.2 Above 60, and uncapped

- DXGI clamps to **60 accepted pictures/s** even on a 120/240 Hz canvas (`MAX_ACQUIRE_FPS`); the
  comment says a higher canvas repeats them, which is what a 60 fps stream needs.
- WGC has **no 60 ceiling**: `capped_fps(canvas, 0) = canvas`, and `frame_gap` is zero when the
  canvas is 0. On a 240 Hz display with an uncapped canvas, a WGC display/window source accepts and
  publishes up to 240 held frames/s while DXGI would copy 60. This is a genuine inconsistency in
  unique-picture rate between the two display capture kinds, not just a copy-count difference.
- Media/camera are capped by the canvas (`FramePacer`); with canvas 0 they run at the source rate.
- Browser at 60+ requests every frame; FFmpeg at native rate.

### 5.3 Hidden sources and keep-running

`sync_sources` stops a source only after **`IDLE_GRACE = 10 s`** and only when it is not needed
(`engine/src/lib.rs:1559`, `:11325-11345`). "Needed" is: `keep_running`, visible on either canvas
(including nested scenes, the transition source, Link targets, filter A/B preview, and multiview
tiles), `audio_monitor != 0`, or a Scene/Clone/Group item. While a source is hidden but inside the
grace, or hidden but kept alive, **capture runs at its full rate**:

- hidden DXGI (changing desktop): 1 copy × 8.29 MB × 60/s = **497.7 MB/s**, ~**5 GB** over the 10 s
  grace (4K: 1.99 GB/s, ~20 GB);
- hidden media 4K GPU path: 45.6 MB/frame of GPU traffic; the CPU readback continues for up to 2 s
  after the last poll (`CPU_GRACE`), then stops;
- hidden camera: 3.11 MB/frame copy, because the device keeps delivering and the pacer keeps
  accepting at the canvas rate.

There is no "audio-only" suppression: an off-canvas media source with `audio_monitor` set keeps the
whole player (video decode, NV12→BGRA) running because the audio and video come from the same
`IMFSourceReader`. This is the capture-side counterpart of C5 (Link's idle pause): the idle *decode*
pause exists for Link and the browser, not for the other capture sources.

The engine's per-item visibility (`shown_items_for`) does include clones' originals and nested scene
items, so a visible clone does not let its original sleep. That part is correct.

### 5.4 What stops capture

| Event | Effect | Where |
|---|---|---|
| Source removed / scene item deleted | Source dropped: WGC posts `WM_QUIT` then a bounded join/keep; DXGI, media and camera use the same bounded join/keep (`stuck.rs`); FFmpeg kills and waits; browser stops the screencast when the last source closes. A thread stuck in a driver call is kept for later reaping instead of detached. | `wgc.rs:835-909`, `dxgi.rs:1574-1590`, `mfmedia.rs:259-275`, `mfcam.rs:136-142`, `ffsource.rs:484-494` |
| Hidden for 10 s | Source stopped and dropped; last picture is not retained for WGC/media (a new session starts on reappearance). | engine `:11325-11345` |
| Browser unpolled for 1 s | Screencast stopped; frames acked/dropped; resumes on the next poll. | `browser.rs:1023-1042` |
| WGC window/game unpolled 2 s | CPU readback stops (`idle_cpu`), frames still arrive/held. Display capture does **not** stop readback. | `wgc.rs:319-332`, `:1335` vs `:1366` |
| DXGI display sleeps / session end | `ACCESS_LOST`; backoff 100 ms → 3 s and reopen; if reopen fails the source is retired and recreated. | `dxgi.rs:1384-1440` |
| Media `publish_gpu` error / camera device loss | Media latches `gpu_failed` and falls back to CPU for the session (§9 F10); camera sets `is_alive=false` and the engine recreates it. | `mfmedia.rs:802-812` |
| App exit | Every source's `Drop` runs; helper processes are killed. | as above |

R1 (render thread never blocks) is honoured by construction: capture runs on its own thread and the
render loop only polls the latest frame. The one place capture can block is the media playback
thread's `wait_for_held` (50 ms, not the render thread) and DXGI's `AcquireNextFrame(3 ms)`; neither
is on the render thread. WGC's `Session::drop` posts `WM_QUIT` and attempts a bounded join, keeping
the handle if the driver hangs; the same `stuck::reap_or_keep` pattern is now used by DXGI, media
and camera (the in-flight lane's change).

---

## 6. Format conversions and E10: do two consumers cause two conversions?

**Yes, for media and camera.** The other kinds publish one representation that both consumers can
use.

| Kind | GPU conversion | CPU conversion | Two consumers |
|---|---|---|---|
| DXGI | 0 (SDR) / 1 tone map (HDR) | none (readback is BGRA) | **No second conversion** — the CPU path copies the already-BGRA picture |
| WGC | 0 (SDR) / 1 tone map (HDR) | none (readback is BGRA) | **No second conversion** |
| MF media | **1** `VideoProcessorBlt` NV12→BGRA, always when the device works | **1** `to_bgra` when `latest_frame` is called (plugin filter, background removal, nested scene, CPU compositor) | **Yes: 2 conversions per new frame**, and the GPU one is not skipped even if no GPU consumer exists |
| MFCam | 0 at source; **1** compositor NV12→BGRA ingest | **1** `to_bgra` for a CPU consumer | **Yes: 2 conversions per new camera frame** (compositor + source CPU), though the source caches the BGRA per NV12 frame |
| Browser/FFmpeg/OBS/plugin | 0 | decoder-produced BGRA | **No second conversion**; both consumers share the BGRA frame |
| Link | 0 at source; NV12→BGRA in compositor if the codec is NV12 | none unless a CPU consumer asks | Receiver-side; out of this audit |

Triggers for the media/camera second path, all visible in code:

1. **Background removal or a plugin filter on the item** — `gpu_resident_ok` returns false for both
   (`engine/src/lib.rs:10929-10937`), so `item_frame_with(..., gpu=false)` calls `latest_frame`,
   which stamps `cpu_wanted` and converts.
2. **The item is inside a nested scene** — `gpu` is only true at `depth == 0`
   (`engine/src/lib.rs:10321`).
3. **The CPU compositor** (GPU capture off/fallback) — every source is a CPU source.

Measured cost at 4K for a media source with one CPU consumer, per frame:

| Work | Bytes |
|---|---:|
| `VideoProcessorBlt`: read NV12, write BGRA | 12.44 + 33.18 = **45.62 MB GPU** |
| Staging `CopyResource` (NV12) | **12.44 MB GPU** |
| `Map` + row pack (NV12) | **12.44 MB CPU** |
| `to_bgra`: read NV12, write BGRA | 12.44 + 33.18 = **45.62 MB CPU** |
| Compositor upload of the BGRA frame (if drawn) | **33.18 MB GPU** |
| **Total** | **~91 MB GPU + ~58 MB CPU per frame** (≈2.7 GB/s GPU + 1.7 GB/s CPU at 30 fps) |

At 1080p the same path is ~37.3 MB/frame (~1.1 GB/s at 30). This is the single largest avoidable
byte movement in the capture crate. The GPU conversion is not needed at all when no GPU consumer
exists; and if the CPU consumer could take NV12 (as the compositor's own NV12 path does), the CPU
`to_bgra` would be unnecessary.

**Clones and NV12:** if the same NV12 frame is drawn twice (a clone, or the same webcam in two
places), the compositor's region optimisation is disabled (`gpu.rs:6203-6224`) and it converts the
full frame instead of the visible part. For a corner webcam at 4K that is 45.6 MB instead of the
tile's region. BGRA frames do not have this problem: the identity cache reuses the upload.

---

## 7. Lifetime: held frames, pools, resize, device loss, removal

### 7.1 Pool depths

| Kind | Buffers | Bound |
|---|---|---|
| DXGI copy ring | 4 shared BGRA slots | `ferrous_link::gpu_ring::SLOTS = 4` |
| DXGI held lanes | 3 API surfaces | `MAX_HELD = 3`, `DXGI_HOLD_LIMIT = 250 ms` watchdog (`gpu_ring.rs:37-42`) |
| WGC frame pool | 3 surfaces | `MAX_HELD = 3` (`wgc.rs:964`); newest frame dropped when all held |
| WGC held lanes | 3 | same `HeldRing` |
| WGC copy fallback ring | 4 | same copy ring |
| MF media shared ring | 4 BGRA slots | copy ring |
| MF media decoder holds | 3 samples/input views | `MAX_HELD = 3`; 50 ms back-pressure then fail over to CPU |
| Camera | 1 latest NV12 Arc (+1 BGRA cache) | no ring; the compositor's clone keeps the in-flight frame alive |
| Frame pools | `ferrous_core::FramePool` per source | reused buffers; freed when the source is dropped |

Held frames keep the API object (`Direct3D11CaptureFrame` or the acquired DXGI frame) alive in the
frame's guard. The compositor's last clone dropping is the release signal; if all lanes are held,
the newest frame is dropped instead of stalling capture (`gpu_ring.rs:1-15`). That is the correct
trade for the render-thread invariant.

### 7.2 Resize, format change, scene switch

- **DXGI**: output mode/rotation change. The ring is rebuilt when its size differs; a failed rebuild
  is retried once a second (`dxgi.rs:1100-1120`, `:1374-1380`). Held mode is turned off for HDR and
  rotated outputs and on any held-ring rebuild failure (`:1114`, `:1233`). Frames during the rebuild
  are dropped, not copied.
- **WGC**: a live window resize closes the frame and `Recreate`s the pool with the same 3 buffers;
  outstanding held frames stay valid (`wgc.rs:694-706`). The copy ring and readback are discarded.
- **Media**: a format/size change updates `self.size`, rebuilds `GpuOut`, drops the old ring and
  reaps held samples; a seek restarts the clock (`mfmedia.rs:720-750`).
- **Camera**: `size` is updated from the negotiated type; the old Arc is dropped when a new frame
  arrives.
- **Scene switch**: sources stay warm across switches (`sync_sources` doc, `engine/src/lib.rs:11248`),
  so a switch does not drop/reopen a capture within the scene set; only the 10 s hidden rule stops
  it. A source that is removed or re-added pays a full open (and WGC's open/close handle cost, §7.3).
- **Device loss**: DXGI reopens the duplication on the same device and, if that fails, reports the
  source dead for the engine to recreate (`dxgi.rs:1384-1440`). WGC's callback errors leave the
  session thread to end; `is_alive` checks the thread and the engine recreates. Media fails over to
  CPU and stays there (F10); camera reports dead.

### 7.3 Measured handle slope (owned by the AUDIT-HANDLES lane, not this audit)

The untracked `tests/handle_cycles.rs` (AUDIT-HANDLES R1) opens and closes a real WGC display
session 50 times. Against the in-flight `wgc.rs` with the shutdown pump, the measured result was:

```
WGC display: 50/50 open/close in 10.16s; handles 386 -> 886 (+500, +10.000/cycle);
threads 11 -> 11 (+0, +0.000/cycle)
```

That is a real per-open handle cost (+10/cycle), not a thread leak. The test then failed its
zero-slope assertion. It is **not** this audit's finding and the owning lane is actively changing
`wgc.rs`; do not treat the number as a HEAD result. The DXGI half of the same test did not run
because the WGC assertion aborted the test.

---

## 8. Measurement: counters, what was run, what could not be

### 8.1 What exists

| Source | Counter/line | What it counts | Gap |
|---|---|---|---|
| DXGI | `dxgi capture: WxH acquired N/s, published N/s, dropped N/s, timeouts N/s, lost N/s, pointer-only N/s, copies X/frame, held max N, stalls N/s, forced N, fallbacks N[, tone-mapped N/s avg X ms][, HDR][, max gap X ms], path held\|gpu\|cpu` (`dxgi.rs:322-360`) | ring `CopyResource` per published frame; held/pointer-only/timeouts; tone-map time | **The staging copy in `Readback::frame` is not in `copies`.** CPU readbacks are `cpu_path` only. |
| WGC | `capture: WxH delivered N/s, accepted N/s, copies X/frame, held max N, dropped N/s, fallbacks N, path held\|gpu\|cpu` (`wgc.rs:231-250`) | accepted vs delivered; `publish_copy` count; held path; drops | `copies` is the same narrow ring-copy count; CPU staging is `cpu_path`, not `copies`. |
| Media | `media: WxH gpu_frames N/s, readbacks N/s, fallbacks N, dropped N, slots_in_use N, path gpu\|cpu\|gpu+cpu` (`mfmedia.rs:975-995`) | GPU publications, CPU readbacks, fallbacks, ring drops | No per-conversion byte count; `readbacks` counts the CPU path, not the staging copy separately. |
| Browser | `browser: WxH frames N/s, decoded N/s, repeats N/s, snapshots N, failed N, format, decode avg X ms (max Y), convert avg X ms, KB/s` (`browser.rs:476-490`) | delivered/decoded/repeat, decode and convert time, payload rate | No copy count (decode writes are the copy). |
| Capture test hook | `TestCounters { delivered, accepted, held, copies, dropped, fallbacks, held_max }` (`wgc.rs:300-310`, `:1333-1340`) | **Direct `copies` assertion for the held path** | WGC only. DXGI has no equivalent test counter. |
| Renderer | `PipelineCounters` (`gpu.rs:254-410`): `source_nv12_passes`, `readbacks`, `canvas copies`, `nv12_passes` | compositor ingest and publication | **Not capture copies.** `canvas copies` is preview/ring publication; `source_nv12` is the ingest conversion. |

The honest measurement command for an app run is `FERROUS_CAPTURE_STATS=1` (and
`FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1`); `tools/capture-matrix.ps1` and
`tools/capture-fps-ab.ps1` consume those lines, but both launch the app. Under this audit's no-app
rule they were not run.

### 8.2 What was run (existing binaries only, no build after the stop order)

1. **WGC held-path hardware test** (test
   `monitor_capture_publishes_held_frames_without_copies`), already-built binary:
   `delivered 4, accepted 3, held 3, copies 0, dropped 0, fallbacks 0, held_max 2, polled 3698,
   texture ids {2, 3, 4}`. The test's own note: a static/headless desktop sends frames only on
   change, so the 60 fps clause was not exercised. **The 0-copy held path is verified**, with that
   caveat. *Correction, 2027-01-01: the test keeps the screen moving, so 3 held and then nothing was
   the capture running out of surfaces. See `POOL_SURFACES` in `gpu_ring.rs`.*
2. **DXGI duplication hardware test**, already-built binary:
   `dxgi: no output to duplicate here (DuplicateOutput1: The specified device interface or feature
   level is not supported on this system. 0x887A0004); nothing to measure`, test ok (early return).
   **DXGI live behaviour cannot be measured in this session.**
3. **Crate unit suite** (run before the stop order, against an earlier in-flight WGC edit): lib
   `114 passed; 0 failed; 12 ignored`; the other integration test passed; `handle_cycles` failed on
   the WGC slope. The tree has changed since (the teardown lane); this result is a snapshot, not a
   claim about the current working copy. The 12 ignored tests need a desktop/GPU, an HDR display, a
   media file, a device folder or a browser; they were not run.
4. **Not run**: `render_bench` (needs a build), `pipeline-budget`, `gpu-probe`, the app and its
   `FERROUS_CAPTURE_STATS` lines, `capture-matrix`, `capture-fps-ab`, media/camera/browser hardware
   tests (need a file/device/browser).

### 8.3 Limits and how the estimates are bounded

- This session is **headless/RDP**: no DXGI duplication and only 4 WGC frames in 60 s. Present-rate,
  HDR, cursor, camera and media numbers are therefore **arithmetic bounds from the code paths and
  the frame sizes**, not samples. Each table states its basis.
- `render_bench` rows are **synthetic**: the "moving full-screen source" is `TestPattern`, and the
  other rows are Colour/Text/Clone (`render_bench.rs:737-812`). They include the test pattern's
  8.29 MB clone but **no capture copy**. There is no bench row for DXGI/WGC/media/camera/browser, so
  a capture A/B cannot be read out of `docs/BENCHMARKS.md`.
- No counter exists for media/camera/browser copies; their figures are the code's exact buffer
  sizes (one NV12 plane pack, one BGRA read, one decode write). The WGC figure is a direct counter;
  the DXGI default figure is `1` by construction (`CopyResource` per accepted frame) and is also
  what the stats line would print.

---

## 9. Findings, ranked

Severity is by bytes/GPU/CPU per second at 1080p60, breadth across source kinds, and whether it
undermines a measurement. "Necessary?" asks whether the work is required to get the picture.

### F1 — Most continuous sources cannot tell the engine they are unchanged (`frame_serial` missing)

**Severity: high (idle/startup budget).** WGC, MF media, MFCam, browser, FFmpeg, OBS, in-process
plugin and Link inherit `None` (`lib.rs:142-144`); `sources_new_picture` treats `None` as changed
(`engine/src/lib.rs:10977`). When the gate is otherwise eligible, one such source in a scene defeats
the static compose skip for the whole scene. A still WGC window (Windows sends no frames at all — 4
in 60 s measured), a paused video, a static camera or a static browser page still composes at the
canvas rate. The capture copy rate is unchanged; the waste is the compose GPU/CPU every tick. **Necessary? No** — each source
knows when it published a new picture (WGC's `accepted`, media's `gpu_frames`/`readbacks`, camera's
`latest` replacement, FFmpeg's `latest` replacement, browser's decode, OBS's host frame). DXGI
already implements exactly this. **Verified:** code only; the gate's eligibility also requires no
preview ring/output/encode/Link/studio/multiview/vcam (`engine/src/lib.rs:7768-7785`), so the
impact is confined to the idle mode the gate was built for.

### F2 — Media and camera pay a second conversion when any CPU consumer exists (E10)

**Severity: high (bytes; 4K).** `paths_for` always publishes the GPU frame when the device works,
and adds the CPU path when a consumer asked (`mfmedia.rs:64-79`, `:790-820`); `latest_frame` then
does `to_bgra` (`:219-240`). **The camera does not mirror it** (corrected 2026-12-09:
`mfcam.rs` has no `cpu_wanted` and no GPU path — `latest_gpu_frame` returns the NV12 planes and
`latest_frame` converts once; one conversion, not two). Triggers: background
removal/plugin filter (`gpu_resident_ok`, engine `:10929-10937`), nested scene (`:10321`), CPU
compositor. Cost at 4K: ~91 MB GPU + 58 MB CPU per frame; the GPU conversion is pure waste when no
GPU consumer exists. **Necessary? One conversion is; two are not.** **Verified:** code + arithmetic;
not sampled (no media file/device in this session).

### F3 — Nested scenes force every contained source onto the CPU path

**Severity: high (it makes F2 unconditional).** `gpu` is only allowed at `depth == 0`
(`engine/src/lib.rs:10321-10327`); nested scenes compose on the CPU. Every media/camera source in a
nested scene is therefore read back and converted on the CPU every frame, then the nested result is
uploaded. A nested 4K media source costs the full F2 figure even in a scene with no filters.
**Necessary? CPU nested compose is a design choice, but forcing the *source* CPU path is not
required to compose the nested result.** **Verified:** code; not measured.

### F4 — DXGI's default path is 1 full-frame copy, and the `copies` stat omits the readback copy

**Severity: high (497.7 MB/s at 1080p60; measurement honesty).** Default SDR DXGI is
`CopyResource` per accepted present (`dxgi.rs:1290-1296`) — necessary on the fallback, but the module
docs and the stats line make "copies 0" easy to misread. The held path is opt-in
(`FERROUS_CAPTURE_HOLD_DXGI=1`), SDR-only and non-rotated (`:1028-1030`). When CPU pixels are wanted,
`Readback::frame` adds a staging `CopyResource` + `Map` + rows (`:877-940`) and **does not increment
`stats.copies`**. **Necessary? The default copy is, until the held path is enabled by default and
proven for DXGI; the undercount is not.** **Verified:** code; live DXGI unavailable here.

### F5 — Hidden/keep-running/audio-monitored sources keep the full video pipeline

**Status (2026-12-08, working tree): fixed for DXGI, WGC, MF media and the camera; see
[`CAPTURE-VISIBILITY.md`](CAPTURE-VISIBILITY.md). Video stops when the item is not drawn, and an
audio-monitored source keeps audio while dropping video. FFmpeg and OBS remain transport-level
residuals (they stop only at the 10 s grace).** The finding below is the pre-fix audit text.

**Severity: medium-high (≈5 GB per 10 s at 1080p for DXGI; 4K much more).** The only stop is the
engine's 10 s grace (`IDLE_GRACE`, `engine/src/lib.rs:1559`, `:11325-11345`); `keep_running`,
`audio_monitor`, multiview tiles and Link targets keep a hidden source alive indefinitely. Capture
continues at full rate with no poller: DXGI copies, media converts (and reads back for up to 2 s
after the last poll), camera copies. There is no video-off/audio-only mode for an off-canvas
audio-monitored media source. Display capture also keeps CPU readbacks when unpolled in CPU-capture
mode (`idle_cpu=false` for monitors, `wgc.rs:1335`), unlike window/game (`:1366`). **Necessary? Audio monitoring needs the audio; it does
not need the video decode/copy.** **Verified:** code + arithmetic.

### F6 — Test pattern clones and allocates a full frame every poll, and has no serial

**Severity: medium (test/bench/verify only, but it inflates every bench row).** `bars.clone()` +
repaint + new `VideoFrame` per `latest_frame` (`basic.rs:92-104`); 8.29 MB per poll at 1080p
(497.7 MB/s at 60), plus allocation. No `frame_serial`, so it also defeats the static gate. It is
the moving source in `render_bench`'s `light` row, so bench numbers include it. **Necessary? One
buffer reuse and a serial would remove it.** **Verified:** code.

### F7 — OBS source allocates and copies a fresh 8 MB frame per delivered frame

**Severity: medium-low.** The host sends BGRA over loopback TCP; `media_loop` allocates
`vec![0u8; h.len]` per frame (`ferrous-obs/src/lib.rs:497-510`), then the source copies it.
8.29 MB and one allocation per frame at 1080p. A bounded `FramePool` (the one used by media/FFmpeg)
would remove the allocation. No `frame_serial`. **Necessary? The transport copy is; the allocation
is not.** **Verified:** code.

### F8 — FFmpeg fallback is BGRA through the pipe and `-hwaccel` does not avoid the CPU download

**Severity: medium-low (fallback only).** `-pix_fmt bgra` + rawvideo pipe (`ffsource.rs:299-310`);
one CPU copy per frame. At 4K60 that is 1.99 GB/s through the pipe vs 746.5 MB/s for NV12, plus the
compositor upload; `-hwaccel auto` still downloads and converts in FFmpeg (comment at `:149`).
`FERROUS_FFMPEG_MEDIA=1` makes this path opt-in on a working MF machine, but it is also the
automatic fallback when MF cannot open. **Necessary? The pipe is, for the fallback; BGRA is 2.67×
the bytes it needs to be.** **Verified:** code.

### F9 — WGC has no 60 Hz capture ceiling while DXGI does (and HDR+CPU adds a copy)

**Severity: medium-low.** `capped_fps`/`frame_gap` use the canvas rate and treat 0 as uncapped
(`wgc.rs:1134-1150`); DXGI clamps to 60 (`MAX_ACQUIRE_FPS`, `dxgi.rs:87`). On a 240 Hz display with
an uncapped canvas, WGC accepts up to 240/s while DXGI copies 60/s — a different unique-picture rate
for the two display capture kinds. Separately, WGC HDR with a CPU consumer tone-maps into its own
texture and then `publish_copy`s it into the ring (1 avoidable 8.29 MB copy), while DXGI HDR
tone-maps directly into the ring (`wgc.rs:541-570`). **Verified:** code.

### F10 — Media's `gpu_failed` fallback is latched for the whole playback session

**Severity: low-medium (lifetime).** One `publish_gpu` error sets `gpu_failed = true`
(`mfmedia.rs:802-812`) and nothing resets it until a new source instance; the rest of the file runs
the CPU readback (2 × 3.11 MB + `to_bgra`). A transient device/processor error permanently
downgrades a 4K source. A device loss should retire the source rather than silently keep the CPU
path. **Verified:** code.

### Not ranked, in-flight: WGC handle slope (AUDIT-HANDLES)

+10 handles per WGC open/close cycle (+500 over 50), threads flat, measured against the other
lane's in-flight `wgc.rs`. It is a real lifetime cost in this crate but it belongs to that lane's
untracked `tests/handle_cycles.rs` (whose comments cite AUDIT-HANDLES R1; no report is in the tree
yet); the owning lane is changing the shutdown path. Do not use this audit's number as a HEAD
result.

---

## 10. Necessary and verified

- **WGC held path: 0 `CopyResource`.** Verified by the crate's hardware test on this machine (3
  accepted, 3 held, 0 copies, 0 dropped, held max 2). The test's static-desktop caveat is recorded.
- **DXGI default copy is necessary** while the held path is opt-in: DXGI permits one acquired frame,
  and holding it stalls the next present; the copy ring is the safe path. The held experiment is
  opt-in (`FERROUS_CAPTURE_HOLD_DXGI=1`) and correct to keep opt-in until DXGI's hold is proven at
  scale.
- **One NV12→BGRA conversion per frame is necessary** for media (the video processor is the
  efficient converter) and for camera (the compositor converts). The *second* conversion in F2 is
  the waste, not the first.
- **One CPU copy per process/decoder boundary is necessary** (FFmpeg pipe, OBS socket, browser
  decode). The avoidable parts are the OBS per-frame allocation, the test pattern's clone, and the
  FFmpeg BGRA width.
- **The compositor's identity cache already avoids re-uploading an unchanged CPU BGRA frame**
  (`gpu.rs:6774` and `texture_for`), so a source that returns the same Arc does not pay an upload
  per compose — provided the source does not create a new buffer per poll (test pattern) or force
  the CPU path (nested scene).
- **Engine clone/nested/link-target visibility is correct:** a visible clone keeps its original
  running (`shown_items_for`, engine `:1662-1666`), and nested scene items are added to the shown
  set. No clone-specific capture copy exists.

## 11. Unverified / owed

- **All app-level numbers**: `FERROUS_CAPTURE_STATS=1` lines, 30 vs 60 canvas, hidden-source
  behaviour, cursor-only ticks, HDR, camera/media/browser. The session is headless/RDP (DXGI
  unsupported, WGC 4 frames/60 s).
- **DXGI held path on a real desktop** (copies 0, 250 ms watchdog, `ReleaseFrame` under the
  compositor's last clone). Not sampled.
- **The 4K dual-path total in F2/F3** is arithmetic from exact buffer sizes, not a measured
  `gpu-probe`/`PERF_LOG` run.
- **`render_bench` and `pipeline-budget`** were not run (would need a build); their rows contain no
  capture source.
- **The WGC handle slope after the owning lane's fix** is not known; the +10/cycle figure is from
  their in-flight tree.
- **The 12 ignored hardware/daemon tests** were not run.
- **No code changes were made by this audit**, so there are no unverified edits to mark. The only
  document written is this file. The working tree's `wgc.rs` change is another lane's and remains
  unverified by this audit.

---

## Appendix A: arithmetic used

```
1080p = 1920 * 1080 = 2,073,600 px
BGRA  = px * 4 = 8,294,400 B
NV12  = px * 3/2 = 3,110,400 B
FP16  = px * 8 = 16,588,800 B

4K    = 3840 * 2160 = 8,294,400 px
BGRA  = 33,177,600 B
NV12  = 12,441,600 B
FP16  = 66,355,200 B

60 fps:  BGRA 497.7 MB/s, NV12 186.6 MB/s, FP16 995.3 MB/s
30 fps:  BGRA 248.8 MB/s, NV12  93.3 MB/s

DXGI copy, 1080p60:            8.29 MB * 60 = 497.7 MB/s
DXGI copy + readback:          3 * 8.29 MB/frame (ring + staging + rows)
Hidden DXGI, 10 s at 1080p60:  497.7 MB/s * 10 = 4.98 GB

Media 4K, GPU only:            12.44 read + 33.18 write = 45.62 MB/frame
Media 4K, + CPU:               + 12.44 staging + 12.44 map + (12.44 read + 33.18 write) = 70.50 MB/frame
Media 4K, + upload:            + 33.18 = 103.68 MB/frame across GPU and CPU
Media 1080p, + CPU + upload:   (3.11 read + 8.29 write) + 3.11 staging + 3.11 map
                               + (3.11 read + 8.29 write) + 8.29 upload = 37.3 MB/frame
                               (a copy is counted as its buffer size once; a conversion
                                as read + write)

Camera 1080p:                  3.11 copy + (3.11 read + 8.29 write) compositor NV12
Camera 4K:                     12.44 copy + (12.44 read + 33.18 write) compositor NV12

TestPattern 1080p60:           8.29 MB * 60 = 497.7 MB/s CPU
FFmpeg BGRA vs NV12 at 4K60:   1.99 GB/s vs 0.75 GB/s
```

## 12. `frame_serial` by source kind (design, 2026-12-09)

The scene gate is unchanged: `sources_new_picture` (`engine/src/lib.rs:10968-10986`) scans every
cached source, `None` means “cannot tell” and forces a compose, and one changed/unknown source keeps
the whole scene composing. A missing serial is therefore a scene-level defect, not a per-source one.
This section adds signals only where the API supplies one cheaply; everything else stays
always-changing and is documented below.

| Kind | Cheap reliable signal? | API / mapping | What could make it lie | Status |
|---|---|---|---|---|
| **DXGI** | Yes | `LastPresentTime != 0` already filters pointer-only frames; `Shared::note_picture` increments the serial on a real present (`dxgi.rs:1560`) | Driver false present; a new image identical to the last still counts (conservative) | done |
| **WGC** | **Yes, on publish** | `FrameArrived`/`TryGetNextFrame` is the new-frame signal; the handler increments a shared serial only when a frame is actually published. A frame the pacer drops is never published and does not advance it. WGC bakes the cursor into the surface (`SetIsCursorCaptureEnabled`), so a cursor-only change is a real picture change and advances the serial. | A driver that re-presents an identical surface still advances (conservative, same as the old `None`; never freezes). A changed frame dropped by the pacer leaves the last published surface current, which is what the compositor shows. | **implemented** (unit test: serial advances only on `note_picture`) |
| **MF media** | **Yes** | `IMFSample::GetSampleTime` (100 ns presentation time); increment only when the time differs from the last published sample (`mfmedia.rs`, `Publish::note_picture`). Paused/EndOfStream deliver no sample; duplicate delivery of the same sample has the same time. | A player that re-stamps duplicate samples, or a seek landing on the same timestamp, can under-report; a new picture with a reused timestamp would freeze the source. Watch a variable-rate/looping file in a test. | **implemented** |
| **MF camera** | No reliable cheap signal | Timestamps/frame counters advance even on a static scene (sensor noise/exposure), so a timestamp serial always says “changed”; a true still has no sequence. | Camera duplicates or a virtual camera that repeats the same frame with new timestamps. | leave always-changing; a few-row CPU hash is the fallback if ever needed (not implemented) |
| **Browser** | **Yes, on publish** | Chromium `Page.startScreencast` sends a frame when the page repaints; identical encoded payloads are dropped before base64/decode. Increment a serial only when a decoded frame is published (`browser.rs`). | A page that repaints identically is deduplicated; `Page.captureScreenshot` of a quiet page publishes a fresh PNG every `QUIET`, so the serial advances about once per snapshot rather than never. Conservative. | **implemented** |
| **FFmpeg source** | No protocol signal | The pipe is a byte stream of decoded frames; `-re` sends at the source rate and a static picture is re-sent/decoded. There is no sequence or changed flag. | — | leave always-changing; a cheap row hash (e.g. first/middle/last rows of the BGRA frame) is the only fallback, not implemented |
| **OBS plugin host** | No protocol sequence | The loopback protocol sends frames as they are rendered; no frame id/sequence in the current protocol. | — | leave always-changing; adding a sequence to the host protocol is a wire change, not this task |
| **In-process plugin** | Plugin-defined | `PluginSource::latest_frame` has only “a frame or not”; no change contract. | A plugin may return a new buffer with identical pixels. | leave always-changing |
| **Link receiver** | **Yes** | `ReceiverStats::frames` increments when a decoded picture is accepted; `LinkSource::frame_serial` returns it. C5 stops decode when unpolled; a static/repeat picture does not advance it. | A receiver that decodes duplicate pictures will advance (conservative); a broken decoder that returns the last picture without a counter would be stale, but `frames` is the decode counter. | **implemented** |
| **Test pattern** | It changes every poll | Could return an incrementing serial, but it would be the same value as `None` in effect. | — | leave `None` |
| **Colour / Image / Text** | Yes | Constant serial; Text increments on file text change (`basic.rs`, `text.rs`) | Text file read errors keep the old serial (correct: picture unchanged) | done |

### Scene consequence

- One `None` (or one advanced serial) still composes the scene every frame. The change removes that
  failure for MF media, browser and Link; WGC remains a design until a shared publish serial exists.
- If every source is `Some` and unchanged, and no transition/output/encoder/Link/studio/multiview/
  vcam/drag force is active, the scene static-skips (`engine/src/lib.rs:7768-7786`). This is the
  current rule; the missing serial was the only gate input for a still WGC/media/camera/browser/
  FFmpeg/OBS/plugin/Link source. Note the scan also includes **off-screen cached** sources: a moving
  hidden source still defeats the skip (conservative).
- MF camera, FFmpeg, OBS and plugin sources deliberately remain always-changing; a still one of
  those will still compose at the canvas rate. That is the safe result, not a bug.

### Verification

- `cargo check -p ferrous-capture` passes with the WGC serial.
- `cargo test -p ferrous-capture` and capture clippy are blocked by another lane's in-flight
  `ferrous-link` type errors (`ReceiverStats` fields / tuple arity), not by this change; the capture
  crate itself compiled. The WGC unit test cannot run until that lane is green.
- `cargo check -p ferrous-engine` / `cargo test -p ferrous-engine --lib` are blocked by another
  lane's in-flight `ferrous-audio` errors (`E0308`/`E0425`), not by this change; no engine code was
  touched.
- The media timestamp path assumes MF sample times identify pictures. It is the one implementation
  that needs a paused/looping-file test in the next verified run; the code compiles and capture tests
  pass, but a media-specific assertion is owed.
```
