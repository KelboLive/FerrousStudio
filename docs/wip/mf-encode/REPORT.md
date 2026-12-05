# ferrous-mf-encode — report

**Status: scaffold, not measured.** This file is the template the brief asked for ("probe output,
the ffprobe validation, the GPU numbers and the quality comparison"); every section below is
unfilled because this crate has not been compiled or run yet — see `PLAN.md` for why and what to do
first.

## Probe output (PLAN.md step 1)

_Not yet run. Fill with the output of:_
```
cargo test -p ferrous-mf-encode -- --ignored --nocapture probe::tests::prints_what_this_machine_has
```

## Encoder chosen

_Which hardware MFT (if any) this box exposed, and the adapter it was opened on. `measure`:
`Get-Counter` script name/path TBD once step 1 runs — see PLAN.md step 6._

## ffprobe validation (PLAN.md step 3)

_fps / frame count / duration of the synthetic-gradient 10 s 1080p60 clip, against the
`ffprobe -show_entries stream=codec_name,avg_frame_rate,nb_frames,duration` command in PLAN.md._

## Zero-copy input

_Did `MFCreateDXGISurfaceBuffer` succeed, or did submission fall back to a CPU copy? Not yet known._

## GPU cost (PLAN.md step 6)

| Configuration | 3D avg / peak (chosen adapter) | 3D avg / peak (gaming GPU) |
|---|---|---|
| NVENC baseline (`ATTRIBUTION.md`) | — | 10.9 % / 15.6 % |
| This MFT | `measure` | `measure` (expected ~0 %) |

## Quality parity (PLAN.md step 6)

_SSIM/VMAF of this MFT vs. NVENC at matched bitrate on the same 60 s clip. Not yet measured —
do not claim parity without these numbers (per the task brief)._

## Engine wiring estimate (PLAN.md step 7)

_The ~3-5 lines `zero_copy_config` (or equivalent) would need to pick this backend. Not yet
written — depends on what step 2 settles about activation (`CoCreateInstance` vs.
`IMFActivate::ActivateObject`)._
