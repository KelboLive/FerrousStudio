# GPU-resident media for the FFmpeg-only path — report

Branch `feat/ffmpeg-gpu`, worktree `../ferrous-ffgpu`, based on `ui/modern-shell` @ `690c01d`. Five
commits: Phase 0 proof, Phase 1 design, the `ferrous-ffgpu` protocol/ring/backoff crate, the
`tools/ffdecode` helper skeleton, this report.

**No Windows shell was available to this agent** (a Linux VM with the project folder mounted; no
`cargo`, no MSVC, no FFmpeg dev headers, no D3D11, no `ffprobe`/`ffmpeg`, no `gpu-probe.ps1`
reachable). Every number below that needs a real machine is marked **`measure`** with the exact
command, never claimed. `cargo` itself is not present on this bridge, so even the pure
`ferrous-ffgpu` crate's unit tests were reviewed by hand (field order against `#[serde]` attributes,
brace/paren balance, the enum-update-syntax mistake caught and fixed in `protocol.rs`'s own tests —
see "What could not be run" below) rather than executed.

## Phase 0 table

The full reasoning is in `DESIGN.md`; this is the table itself plus what would turn each row from
"transcribed from documentation" into "measured on this app's own build."

| Container/extension | Windows demuxer? | Source | Confidence |
|---|---|---|---|
| mp4, m4v, mov | Yes | `mfmedia.rs`'s own module doc comment | Documented in this repo already |
| wmv, asf, avi | Yes | `mfmedia.rs`'s own module doc comment | Documented in this repo already |
| ts (MPEG-TS) | Yes | `mfmedia.rs`'s own module doc comment | Documented in this repo already |
| mkv | **No** | `mfmedia.rs`'s own module doc comment; this app's own `RecordingFormat::Mkv` default | Documented in this repo already |
| webm | **No** | `mfmedia.rs`'s own module doc comment | Documented in this repo already |
| flv | **No** (not in mfmedia.rs's covered list) | Inference from the covered list + this app's own `RecordingFormat::Flv` | `measure`: try opening a real `.flv` through `MfMediaSource::start` |
| H.264-in-mp4 | Decoder always present | <https://learn.microsoft.com/windows/win32/medfound/h-264-video-decoder> | Documented (Microsoft) |
| HEVC-in-mp4 | Decoder MFT exists, needs an installable extension | <https://learn.microsoft.com/windows/win32/medfound/h-265---hevc-video-decoder>, <https://learn.microsoft.com/en-us/answers/a/12798237> | `measure`: per-machine — `probe_real_media_reports_which_path_is_chosen` with an HEVC-in-mp4 sample |
| AV1-in-mp4 | Same shape as HEVC: a separate, inconsistently-present extension | Same Microsoft codec-extension pattern as HEVC | `measure`: same probe, an AV1-in-mp4 sample |

Run the real per-file probe:

```powershell
$env:FERROUS_TEST_MEDIA_DIR = "C:\Users\you\Videos"   # a mix of mp4/mkv/webm/flv, H.264/HEVC/AV1
cargo test -p ferrous-capture --lib ffmpeg_gpu_gap_probe -- --ignored --nocapture
```

And the no-hardware cross-check (should already pass once this branch builds, since it asserts
against this crate's own `RecordingFormat::ALL`, not against Windows):

```powershell
cargo test -p ferrous-capture --test ffmpeg_gpu_gap_probe
```

## The copy count

**One** GPU copy, in the helper (`ID3D11DeviceContext::CopyResource`, decoded NV12 texture → a shared
ring slot), replacing the **one** GPU→CPU readback (`Map`) `ffsource.rs`'s rawvideo pipe already pays
today when `hw_decode` is on. Net GPU-side copy count: unchanged (one, moved, not added); net CPU-side
cost removed: the `Map`, the pipe write/read, and the compositor's re-upload of the piped BGRA bytes.
See `DESIGN.md`'s "The real saving, stated honestly" section — this is the whole of the win, and it
is bounded.

## Build/licensing estimate

Not measured — stated as a gate, not a number, per the brief's own fallback ("if the cost is
unreasonable, write that down"):

- **Build cost**: `measure` — build `tools/ffdecode` against the same pinned FFmpeg source
  `ferrous-encode::ffmpeg::locate` resolves `ffmpeg.exe` from, and record: build time added to a clean
  `cargo build --workspace`-plus-CMake run, binary size, and whether the pinned source tree already
  includes the dev headers/import libs this needs or whether a second download/build step is required.
  No such build was attempted here (no C++ toolchain, no FFmpeg headers on this bridge).
- **Licensing**: this repo is already `GPL-3.0-or-later` and already ships `ffmpeg.exe`
  (`CLAUDE.md`'s header; presumably covered in `docs/QT-LICENSING.md`, not re-derived here). A second
  binary built from the same source doesn't change the project's license family, but it is a *second*
  compiled artifact whose own build configuration (which demuxers/codecs are compiled in) needs the
  same licensing review the existing `ffmpeg.exe` packaging gets. **This needs the owner's explicit
  sign-off before `tools/ffdecode` is built for real or touched by `tools/package-qt.ps1`** — nothing
  in this branch does either.
- **If judged unreasonable**: `DESIGN.md`'s build/licensing section names a live alternative (a
  Matroska/WebM byte-stream handler feeding Media Foundation's *existing* decoder MFTs, no helper
  process) as worth the owner's consideration instead of a second GPL-linked binary — not pursued
  here, since the brief specifically asked for the FFmpeg-helper design, but named rather than
  silently assumed away.

## GPU/CPU measurement plan

Per `GPU-BUDGET.md` §1 (four states, per-engine, not aggregate) and §3 (60 s after a 10 s settle,
warm/cold where relevant — not applicable here, this isn't a startup task):

```powershell
# Baseline: today's ffsource.rs CPU path, hw_decode on, a representative MKV/WebM clip
pwsh -File tools/gpu-probe.ps1 -Launch
# ... play the clip through a Media source with hw_decode=true, FERROUS_FFMPEG_MEDIA=1 to force the
# CPU path even for an MF-capable container, for an apples-to-apples pair ...

# After: the same clip through tools/ffdecode once it is a real, linked build
pwsh -File tools/gpu-probe.ps1 -Launch
# ... same clip, same settings, FERROUS_FFMPEG_MEDIA unset so the (adopted) GPU-resident path runs ...
```

Record, per `GPU-BUDGET.md`'s own breakdown: `engtype_VideoDecode` (must not rise — both paths
already decode on the GPU when `hw_decode` is on, this is the load-bearing check for "never switches
software to hardware"), `engtype_Copy` (expected to **fall**: the pipe + re-upload disappear, the one
`CopyResource` is not a new engine category versus the `Map` it replaces), `engtype_3D` (must stay
flat — nothing in this design adds a compositor pass; the NV12-vs-BGRA ring-format open question in
`DESIGN.md` is exactly where a hidden 3D cost could sneak in if resolved the wrong way, so re-check
this specifically once that's settled), dedicated VRAM, frame time, missed frames. Also:

```powershell
# Process CPU and frame-pacing: FERROUS_CAPTURE_STATS=1 already instruments mfmedia.rs's Player with
# exactly this kind of before/after pair (see mfmedia.rs's own measure_media_cpu_paths test for the
# established pattern this would mirror for the ffdecode path).
$env:FERROUS_CAPTURE_STATS = "1"
```

None of this was run. No GPU, no Windows, no `tools/ffdecode` build exists yet to measure.

## Quality parity plan

Per `docs/BENCHMARKS.md`'s existing SSIM/VMAF commands, reused rather than invented fresh:

```powershell
# Same clip, decoded once through today's ffsource.rs CPU path (reference) and once through the
# adopted GPU-resident path (test), each re-encoded identically for a fair comparison — or, better,
# captured as a raw frame dump from each path and compared directly before any re-encode, so a
# decode-path difference isn't masked by encoder noise:
ffmpeg -i reference.mkv -i candidate.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -
ffmpeg -i reference.mkv -i candidate.mkv -lavfi "[0:v][1:v]libvmaf" -f null -   # if this FFmpeg has libvmaf
```

Expected result, stated as a hypothesis to verify, not a claim: SSIM/VMAF should be at or near 1.0/100
(the picture is the same NV12 planes either way, just a different route to the compositor — no
re-encode, no colour-space change beyond what `mfmedia.rs`'s own CPU fallback already does for its
NV12 output). A real difference would point at a bug in `copy_decoded_frame_to_ring_slot`'s eventual
real implementation (a wrong plane stride, a colour-range mismatch) sooner than it would point at a
genuine quality trade-off, since nothing in this design is lossy by construction.

## What could not be run, named plainly

- No `cargo`, so `ferrous-ffgpu`'s unit tests (`ring.rs`, `backoff.rs`, `protocol.rs`) were checked by
  reading, not by `cargo test`. One real bug was caught this way and fixed before committing:
  `protocol.rs`'s `a_stale_epoch_is_still_well_formed_and_distinguishable` test originally used `..`
  struct-update syntax on an enum struct-variant (`Reply::Opened { epoch: 2, ..a.clone() }`), which
  does not compile on stable Rust (enum variants aren't types of their own, so `..base` needs a
  struct, not an enum, as the base — this is a known, specific gap, not a general uncertainty); fixed
  by writing the second value out field-by-field instead.
- No C++ toolchain and no FFmpeg/D3D11 headers, so `tools/ffdecode` was never compiled; every
  FFmpeg/D3D11 call is an explicit stub for exactly this reason (see `interop.h`'s own comment).
- No Windows machine at all, so nothing in "GPU/CPU measurement plan" or "Quality parity plan" above
  has a number yet — every command is given to run, not a result to read.
- The `target` junction (`mklink /J ferrous-ffgpu\target FerrousStudio\target`, per `CLAUDE.md`) was
  not created: that's a Windows-only step this bridge cannot perform, same limitation named in both
  earlier tasks this session (`ferrous-mf`, `ferrous-vrec`).
