# GPU-resident media for the FFmpeg-only path (B7, second half)

Branch `feat/ffmpeg-gpu`, worktree `../ferrous-ffgpu`, based on `ui/modern-shell` @ `690c01d`.
Status: **Phase 0 done, go (narrow) — Phase 1 design below, Phase 2 scaffold is small and gated.**

No Windows shell was available to this agent (same device-bridge limitation named in every task
this session: a Linux VM with the project folder mounted, no `cargo`/MSVC/Media Foundation/`ffprobe`
reachable). Nothing here was compiled or run. Say so plainly rather than claiming a build —
`docs/archive/wip/ffmpeg-gpu/REPORT.md` repeats this against every specific number the brief asked for.

## Phase 0 — the gap, proved

The selection rule is in `crates/ferrous-capture/src/lib.rs`'s `SourceConfig::Media` arm: try
`mfmedia::MfMediaSource::start` first (unless `FERROUS_FFMPEG_MEDIA` is set), fall through to
`FfmpegSource::start` on any error. There is no static table in the source — the "which path"
question is answered at runtime by Windows' own demuxers succeeding or failing to open the file.
What *is* fixed, and provable without hardware, is which **containers** Windows has a demuxer for at
all: `mfmedia.rs`'s own module doc comment names MP4/MOV/M4V, WMV/ASF, AVI, MPEG-TS as covered and
MKV/WebM as not. `tests/ffmpeg_gpu_gap_probe.rs::container_dispatch_matches_documented_support`
turns that into a cross-check against this crate's own `RecordingFormat::ALL` — the app's own
record/replay output formats — with no assumption about anyone's media library:

| This app's own output format | Container | Path on playback |
|---|---|---|
| `Mkv` (**the default**, "crash-safe") | Matroska | **FFmpeg-only** — no Windows demuxer |
| `Mp4` / `FragmentedMp4` | MP4 | MF-capable (codec inside still machine-dependent, see below) |
| `Mov` | QuickTime | MF-capable |
| `MpegTs` | MPEG-TS | MF-capable |
| `Flv` | FLV | **FFmpeg-only** — not in `mfmedia.rs`'s covered list |

That is the proof the brief asked for, grounded in this repo rather than in an assumption about a
"typical streamer's media folder": **replaying or re-opening a clip Ferrous itself just recorded,
with default settings, never takes the GPU-resident path today.** Add the common case of
transparent-alpha stream overlays/alerts, which are routinely shipped as WebM (also FFmpeg-only, same
reason), and the FFmpeg-only share of real use is not a corner case — Phase 0 says **continue**, not
**close B7 as satisfied**.

What Phase 0 **cannot** answer without a Windows machine: whether a given *codec* inside an
MF-capable container opens. H.264-in-MP4 is always covered (the decoder ships with Windows). HEVC has
a Media Foundation decoder MFT, but needs the "HEVC Video Extensions" package, which is not
guaranteed present on every machine (OEM-bundled on some, a Store install on others);
<https://learn.microsoft.com/windows/win32/medfound/h-265---hevc-video-decoder>,
<https://learn.microsoft.com/en-us/answers/a/12798237>. AV1 is the same shape (a separate extension,
inconsistently present). This is a fact about the machine the probe runs on, not about this source
code, so it is marked `measure` in REPORT.md with the exact command
(`probe_real_media_reports_which_path_is_chosen`, `FERROUS_TEST_MEDIA_DIR`) rather than asserted here.

## Phase 1 — design

### The real saving, stated honestly (read this before the architecture)

`ffsource.rs` already supports `-hwaccel auto` (`Input::Media.hw_decode`) — when a user has hardware
decoding on, **the decode already happens on the GPU today**, exactly as it would after this change.
`ffsource.rs`'s own doc comment says it plainly: *"every frame is decoded (hardware or software) and
downloaded/converted to BGRA, copied through a pipe and uploaded by the compositor"* and the
`input_args` comment: *"the rawvideo pipe forces an implicit download + BGRA conversion: this route
is a CPU picture by construction."* So the win this design can offer, for the already-GPU-decoded
case, is **not** "move decode onto the GPU" — it is **removing the download, the pipe and the
re-upload**: CPU time and PCIe/memory bandwidth, not a `VideoDecode` or `3D` engine change.

This bounds the design two ways, both binding:

1. **Never switch software decode to hardware to get this win.** `GPU-BUDGET.md` classifies exactly
   this move as *needs proof* and flags that it "raises `VideoDecode`" if a source wasn't already
   using hardware decode. The helper below is only ever invoked for a source whose `hw_decode` is
   already `true` (the user's own setting, unchanged by this feature) — **gated per source**, per
   `GPU-BUDGET.md`'s own instruction for B7. When `hw_decode` is off, the path is untouched: software
   decode, CPU BGRA, exactly as today.
2. **The measured win is CPU/Copy-engine, not 3D**, so it is allowed-with-proof under
   `GPU-BUDGET.md`'s own B7 row, not rejected — but it must still be measured per §1 of that doc (four
   states, per-engine, not aggregate) before being called a win; see the measurement plan in
   REPORT.md.

### Architecture: a helper process, not libav in-process

Per the brief: `ffdecode`, a small C/C++ helper built against the same pinned FFmpeg source
(`ferrous-encode::ffmpeg::locate`'s pinned binary already establishes "we build/ship our own FFmpeg"
as a precedent; this is the same source, a different entry point, not a new dependency policy
decision).

1. **Decode.** `ffdecode` opens the file with libavformat/libavcodec, requests `AV_HWDEVICE_TYPE_D3D11VA`
   (`av_hwdevice_ctx_create`), and gets frames back in `AV_PIX_FMT_D3D11` — an `ID3D11Texture2D` held
   by the decoder, on `ffdecode`'s own D3D11 device.
2. **One GPU copy, not zero.** Per the brief's explicit ask "say exactly how many copies that is and
   where": **exactly one.** A decoder output surface from `AV_PIX_FMT_D3D11` does **not** carry an NT
   handle (same limitation `mfmedia.rs`'s own doc comment already states for Media Foundation's
   decoder surfaces, and for the same underlying reason — a decoder's internal surface pool is not
   meant to be shared across processes/devices). So `ffdecode` must `ID3D11DeviceContext::CopyResource`
   the decoded NV12 texture, once, into a slot of **its own** ring built with
   `D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED` (the exact same ring shape
   `ferrous-link::gpu_ring::Ring` already builds, reused rather than reinvented — see "Reusing the
   existing ring contract" below). That copy is the entire GPU cost this design adds; crucially it
   replaces a GPU→CPU readback (`Map`) that the current rawvideo pipe already pays for every frame, so
   it is a copy *traded*, not a copy *added*, versus today's hardware-decode-on path.
3. **NV12→BGRA, where?** `ferrous-render`'s compositor already knows how to consume NV12 directly
   (`VideoFrame::from_nv12`/`src_nv12`, the same path `mfmedia.rs`'s CPU fallback and the capture
   crate's other NV12 producers use) — so `ffdecode` does **not** need its own D3D11 video processor
   conversion step the way `mfmedia.rs` does for its *shared BGRA* ring. Publishing the ring slot as
   NV12 and letting the compositor convert (as it already does for every other NV12 GPU source) avoids
   a second per-frame GPU pass in the helper, which is the cheaper and more consistent choice under
   `GPU-BUDGET.md`'s default posture ("choose the CPU-side, allocation-removal or copy-removal change").
   **Open question for the owner/adoption step:** confirm the compositor's NV12-consuming path accepts
   a frame whose `gpu`/ring slot is NV12-formatted rather than BGRA (today's shared ring in
   `gpu_ring.rs`/`ferrous-link::gpu_ring::Ring` is built `DXGI_FORMAT_B8G8R8A8_UNORM` only) — this may
   need a second ring *format*, not a second ring *mechanism*; flagged, not answered, since it touches
   `ferrous-render`'s compositor, out of this task's files.

### Reusing the existing ring contract, not inventing one

`crate::gpu_ring::Ring` (`ferrous-link::gpu_ring::Ring`, re-exported) is exactly the shape needed:
a small fixed-size ring (4 slots) of `D3D11_RESOURCE_MISC_SHARED_NTHANDLE`-flagged textures, a shared
`ID3D11Fence` with its own NT handle, `luid`/`seq`/`publish`. `ferrous-ffgpu`'s protocol crate (Phase
2) does not reimplement this — it defines the **message framing** to hand the same four numbers (ring
slot handles, fence handle, LUID, seq) across a process boundary that `gpu_ring.rs` already hands
across threads in-process. The Rust side opens the handles with `OpenSharedResource1`, opens the
fence with `OpenSharedFence`, checks the LUID against its own D3D11 device's, waits on the fence to
the value `ffdecode` reports, and wraps the result as `VideoFrame::from_gpu` — the same shape
`mfmedia.rs` already produces for its GPU path, so no new consumer-side code is needed in the
compositor beyond whatever the NV12-vs-BGRA ring-format question above resolves to.

### IPC

Following this repo's own precedent (`docs/PLUGIN-ISOLATION.md`'s B10: "Control: JSON lines over
child stdin/stdout... Video/audio: ... over loopback TCP"), rather than inventing a different
transport:

- **Control** (open/seek/pause/stop/ring geometry/shutdown): JSON lines over the child's stdin/stdout,
  matching `ferrous-obs`'s `crates/ferrous-obs/src/protocol.rs` convention exactly, so the same
  framing/parsing code shape (and the same review familiarity) applies.
- **Video**: not piped — the ring's NT handles and the fence's NT handle are **process-relative** by
  default; `ffdecode` must duplicate them into Ferrous's process (`DuplicateHandle`) or create them
  with a name (`CreateSharedHandle`'s name parameter) that the parent opens by name. The control
  channel hands over the **name** (or the duplicated handle's integer value, passed as a control
  message immediately after `DuplicateHandle` targets the known child-of-this-parent relationship),
  not frame bytes — matching the "no copy on the IPC boundary itself" goal. Slot/seq numbers travel
  as plain JSON fields alongside, so the parent knows which slot's handle is current without a
  separate round trip per frame.
- **Audio**: unchanged, the existing loopback TCP socket path `ffsource.rs` already uses — the brief
  is explicit that only video needs a new path.

### Failure modes (per the brief's list)

| Failure | Handling |
|---|---|
| LUID mismatch (helper's D3D11 device landed on a different adapter than the compositor's) | Refuse the ring at open time (compare `luid` from the first control message before opening any handle); fall back to the existing CPU `ffsource.rs` path for that source, logged once, exactly how `mfmedia.rs`'s own fallback already logs once. |
| Device removed (either process's D3D11 device) | `ffdecode` detects `DXGI_ERROR_DEVICE_REMOVED` the same way `ferrous-nvenc`/the engine's M2 device-loss design (`docs/PLUGIN-ISOLATION.md` M2) already classifies it; reports it over the control channel as a fatal-for-this-source message, not a silent hang. The parent does **not** attempt the M2 full-device-rebuild dance for a single media source's helper — it restarts the helper (bounded, see below) or falls back to CPU. |
| Helper crash | Parent polls `Child::try_wait`/an `is_alive` check, same shape as `ferrous-obs::Host::is_alive` (`docs/PLUGIN-ISOLATION.md` M1, already implemented and measured for the OBS host). Bounded restart, 0.5/1/2/4/8 s backoff, reusing the exact M1 policy rather than inventing a second one; after the budget, fall back to `ffsource.rs`'s CPU path for that source rather than leaving it black — this is a media *source*, and the existing FFmpeg CPU route is always a safe, already-shipped fallback, unlike a plugin host with no CPU equivalent. |
| Ring full (consumer behind) | Per the brief: **drop newest, never block the decoder** — `ffdecode`'s copy step skips a slot the fence shows still held and moves to the next; this is the same non-blocking posture `gpu_ring.rs`'s module doc already states for the capture-side ring ("a new frame is dropped... instead of blocking capture"). |
| Seek/pause/loop | Control-channel commands (`{"cmd":"seek","pts_100ns":...}` etc.), mirrored from `ffsource.rs`'s existing `-stream_loop`/concat-list handling for the *behavioural* contract (same loop semantics the CPU path already has), but implemented as `av_seek_frame`/a libavformat-level operation instead of a process restart — this is a real advantage over the current pipe (today's loop restart costs ~4 frames/130 ms per `ffsource.rs`'s own comment; a libav-level seek is one decoder flush, not a process relaunch). Not scaffolded in Phase 2 (pure protocol crate only); named here as a thing the real helper must do. |
| Variable frame rate | The ring's `seq`/timestamp fields (PTS, not a frame-count tick) carry the file's real timestamps through unchanged; the compositor already paces VFR sources from PTS for every other media path (`mfmedia.rs`'s `FramePacer`), so this reuses that, not a new pacer. |
| HDR / 10-bit | Out of scope for this design: the shared ring this reuses is `DXGI_FORMAT_B8G8R8A8_UNORM`/NV12 8-bit by construction (`gpu_ring.rs`). A 10-bit decode would need a 10-bit ring format, which is `P2-3`'s territory ("more bandwidth and encoder work... out of scope until the user chooses it explicitly" — `GPU-BUDGET.md`). `ffdecode` returns `Error::Unsupported` for a 10-bit source rather than silently truncating to 8-bit; the caller falls back to `ffsource.rs` (which already handles it, at CPU cost, today). |
| Subtitle streams | Not decoded by `ffdecode` at all — out of scope, matching `ffsource.rs`'s own scope today (it doesn't render subtitles either); a source with subtitles the user wants burned in stays on whatever path already handles that, unaffected by this change. |

### Build and licensing (the actual gate before any of this ships)

- **What's needed.** `ffdecode` links against libavformat/libavcodec/libavutil (not libavfilter/
  libswscale if the NV12→BGRA conversion is pushed to the compositor, per the design choice above —
  smaller surface than a full FFmpeg build). Built from the **same pinned FFmpeg source**
  `ferrous-encode::ffmpeg::locate` resolves the shipped `ffmpeg.exe` from, so no new "which FFmpeg
  version" question — but it is a **second build artifact** (a `.exe` or `.dll`, plus whatever import
  libraries CMake needs), on top of the existing pinned `ffmpeg.exe`/`ffmpeg\bin` payload already
  staged by `tools/package-qt.ps1`. Quantifying the exact size/build-time cost needs a real build on
  the pinned FFmpeg source and is marked `measure` in REPORT.md — not claimed here.
- **GPL obligations.** This repo is already `GPL-3.0-or-later` (`CLAUDE.md`'s header) and already ships
  FFmpeg (`ffmpeg.exe`) per `docs/QT-LICENSING.md`'s presumed existing FFmpeg entry — so linking
  libavcodec/libavformat into a second binary does not change the project's license posture in kind,
  but it **does** add a second compiled artifact whose build configuration (which codecs/demuxers are
  compiled in, GPL vs LGPL build flags) needs the same scrutiny the existing `ffmpeg.exe` packaging
  already gets in `docs/QT-LICENSING.md`/`docs/QT-PACKAGING.md`. Per the brief: **this needs the
  owner's explicit approval before distribution** — not assumed here, and nothing in Phase 2 wires
  `ffdecode` into a shipped build or installer (the brief's own constraint: no touching `release/`,
  `dist/`, `installer/`).
- **If the cost turns out unreasonable**: the brief's own fallback is explicit — "write that down and
  recommend the Phase 2 'leave it CPU' close." Given Phase 0's finding (two of six output formats are
  FFmpeg-only by container, a real but not overwhelming share) and the bounded, CPU/Copy-engine-only
  saving (not a GPU-usage win under the stricter reading, since it only removes work that the
  already-hw_decode=true case was paying on the CPU/Copy engines, not the 3D engine the budget most
  cares about), a second shipped, GPL-licensed binary may reasonably be judged not worth it compared
  to, say, pushing on `mfmedia.rs`'s own container coverage (a WebM/Matroska demuxer front-end feeding
  the *existing* Media Foundation decoder MFTs, which Microsoft's own `IMFSourceResolver`/custom byte
  stream handler model supports, no helper process needed) — noted as an alternative worth the
  owner's consideration, not pursued here since the brief specifically asked for the FFmpeg-helper
  design.

### Seam in `mfmedia.rs` (not touching its steady-state behaviour)

No change to `mfmedia.rs` is proposed. The adoption seam is entirely in
`crates/ferrous-capture/src/lib.rs`'s `SourceConfig::Media` arm: today it is `mfmedia` or
`ffsource`, with no branch in between. The 3–5 lines the owner's adoption step needs:

```rust
// after mfmedia fails, before falling through to FfmpegSource::start:
if *hw_decode {
    if let Ok(s) = ferrous_ffgpu_client::try_start(input, *looping, ctx.audio.clone(), ctx.fps) {
        return Ok(Box::new(s));
    }
}
Box::new(FfmpegSource::start(/* unchanged */)?)
```

Not added in this change (the brief: "Do NOT wire it into ferrous-engine, ferrous-capture's source
selection, or the UI. The adoption step is mine after proof").

## Phase 2 — scaffold: justified, kept small

Phase 0 found a real (if bounded) FFmpeg-only share grounded in this app's own defaults, and the
bounded saving (CPU/Copy-engine, not 3D) is allowed, not rejected, under `GPU-BUDGET.md`'s own B7 row
— so the design survives. Per the brief's budget instruction ("scaffold only if the design clearly
wins... a well-evidenced 'don't build this' is a successful outcome" — this is not that outcome, but
it is also not an overwhelming win), the scaffold is kept deliberately small: the pure protocol crate
with real unit tests, and a helper skeleton whose unsafe/FFmpeg surface is entirely `TODO(verify)`
stubs, per `crates/ferrous-mf-encode`'s precedent earlier this project. See
`crates/ferrous-ffgpu/` and `tools/ffdecode/`.

### CMake sketch (not wired into any build yet)

Per the brief: a documented sketch only, so `tools/ffdecode/` compiles in CI only once the build
plan — which pinned FFmpeg dev libs/headers, which codecs are compiled in, the GPL review — is
agreed with the owner. Not a real `CMakeLists.txt` in this change.

```cmake
# tools/ffdecode/CMakeLists.txt  (sketch — do not build from this verbatim without the owner's
# build-plan sign-off: it needs FFmpeg's dev headers/import libs for the pinned build, which are
# not currently a tracked part of this repo the way the runtime ffmpeg.exe is)
cmake_minimum_required(VERSION 3.20)
project(ffdecode LANGUAGES CXX)
add_executable(ffdecode
    src/main.cpp
    src/interop.cpp
    src/protocol.cpp
)
target_link_libraries(ffdecode PRIVATE
    avformat avcodec avutil   # from the same pinned FFmpeg source as ferrous-encode's ffmpeg.exe
    d3d11 dxgi
)
# Mirrors CLAUDE.md's Qt worktree build note: a worktree builds into its own tree, never shared.
```
