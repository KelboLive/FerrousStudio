# Architecture

The README lists the crates; this is how they run. It is meant to answer "where does this belong?"
before adding a source, encoder, filter or output.

## Ownership

| Layer | Owns | Does not |
|---|---|---|
| `app` (egui) | windows, docks, settings UI, wizards, command palette | composite frames or talk to FFmpeg |
| `ferrous-engine` | render clock, scene/source lifecycle, outputs, links, perf accounting | encode pixels or decode media |
| `ferrous-render` | coming from the engine's frame queue to a composed frame or texture | capture, start processes, block on I/O |
| `ferrous-capture` | one source's frames: WGC, FFmpeg media, browser, app audio, Link, plugins | know about scenes or outputs |
| `ferrous-output` | FFmpeg child processes: record, stream, replay segments, multitrack | decide settings |
| `ferrous-encode` | encoder catalogue, probing, FFmpeg argument construction | own a process |
| `ferrous-nvenc` | NVENC on the compositor's D3D12 device | capture or mux |
| `ferrous-link` | discovery, sender/receiver, codecs | render |
| `ferrous-audio`, `ferrous-vst3`, `ferrous-vcam`, `ferrous-obs`, `ferrous-plugins` | their subsystem | reach into the engine |

## Data path

```
capture source ──► VideoFrame (BGRA on CPU, or a shared D3D12 texture + fence)
                        │
                 renderer / compositor  (GPU wgpu, CPU fallback)
                        │
        ┌───────────────┼────────────────┬───────────────┐
     preview        output frame      vertical frame   Link / virtual camera
   (egui texture)   (BGRA/NV12)         (9:16)
                        │
            ferrous-output ──► FFmpeg (mux/encode) ──► file / RTMP-SRT-WHIP
            ferrous-nvenc  ──► NVENC ──► ferrous-output (mux only)
```

With *GPU preview* the compositor and the window share one `wgpu::Device`; the preview is a
texture, never read back. Otherwise the GPU draws the preview at window size and copies only that.
The read-back is chosen per frame: NV12 when the encoder takes it, JPEG YCbCr for the JPEG Link,
BGRA only when the preview, a transition or the virtual camera needs pixels.

## Threads

| Thread | Work |
|---|---|
| `render` | the composition clock; never waits on a source, output or reconnect |
| `preview` | draws the window preview from the last composed frame |
| `start source <id>` | source start-up (device opens, FFmpeg spawn) so the render thread doesn't stall |
| `reconnect` | stream reconnects, off the render thread |
| `output-video`, `output-audio`, `output-log` | one output's pipe feeding, loopback audio socket and FFmpeg stderr |
| `sysmon` | system/process/GPU sampling at 1 Hz |
| `virtual-camera` | publishes frames to the camera's shared region |
| per-source workers | WGC/FFmpeg/browser/Link/plugin threads and the matte worker |

Rules that keep this simple: frames cross threads as immutable `Arc`s or shared textures with a
fence; the render thread owns the compositor; a source or output failing turns into a status/error
on the engine, not a panic on the render thread.

## Where code lives

Some crates are split by responsibility; these are the files to look in first:

| Path | Holds |
|---|---|
| `crates/ferrous-output/src/command.rs` | FFmpeg argument construction, stream URLs, log redaction |
| `crates/ferrous-output/src/lib.rs` | the output process, conversion helpers, replay saving, packet sink |
| `crates/ferrous-render/src/gpu.rs` | compositor, device setup, frame readback |
| `crates/ferrous-render/src/gpu/preview.rs` | the preview pass (texture, shader, draw/copy) |
| `crates/ferrous-render/src/gpu/nv12.rs` | the RGB→NV12 conversion pass |
| `crates/ferrous-render/src/gpu/tests.rs` | the GPU-vs-CPU tests |
| `app/src/app.rs` | `FerrousApp`: state, `new()`, the `eframe::App` impl and `Drop` |
| `app/src/app/*.rs` | the panel and behaviour modules: properties, controls, sources, mixer, preview, chrome, dock viewer/dispatch, actions, start, history, overlays, preflight, editing, commands, source actions, window GPU, diagnostics |
| `app/src/update.rs` | the once-a-launch GitHub release check and its toast |
| `app/src/transitions_ui.rs` | the transition editor and luma-wipe thumbnails |
| `app/src/widgets.rs` | shared small widgets (mixer buttons, pills, fit-to-screen) |

## Adding things

- **A capture source**: implement it in `ferrous-capture`, add its `SourceConfig` in
  `ferrous-core`, and a tile in `app/src/add_source.rs`.
- **An encoder**: add it to the `ferrous-encode` catalogue, probe it before offering it, and add its
  argument/quality mapping in `ferrous-encode/src/args.rs`. Hardware zero-copy needs a path in
  `ferrous-nvenc` (or a sibling) and an attached encoder in `ferrous-render`.
- **A video filter**: add the CPU twin in `filters.rs` and the GPU pass in `gpufx.rs`; keep the
  GPU-vs-CPU test within the tolerance documented in `gpu.rs`.
- **An output**: `ferrous-output` owns the FFmpeg process and the target; the engine only starts and
  stops it.

## Testing and validation

CI runs the CPU paths and skips GPU tests on software adapters; `docs/HARDWARE.md` records what has
run on real hardware. `docs/RELEASING.md` describes the tag/release flow.
