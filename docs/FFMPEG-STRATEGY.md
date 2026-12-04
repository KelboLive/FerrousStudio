# FFmpeg strategy for the Qt payload — decision for the owner

Status: **proposal, needs an owner decision (BETA-RELEASE §8.4, KI-15).** Nothing in packaging changes
with this note. Numbers are from this machine at `8dfde41`; "(est.)" marks anything not measured.

## The problem, measured

- The Qt payload (`target/qt-package/FerrousStudio-Qt`, 69 entries) contains **no `ffmpeg.exe`**. Staged
  size 207 MiB; zip 98.5 MB; installer 61.2 MB. The shipping egui payload (`dist/`) does bundle it.
- Everything that records, streams, runs hardware Link or replays goes through an external FFmpeg process,
  found by `ferrous_encode::ffmpeg::locate`: the Settings path (if it exists) → `ffmpeg.exe` beside the
  executable → `ffmpeg\bin\ffmpeg.exe` beside it → `PATH`. On a clean machine none exists, so the UI runs
  and record/stream fail.
- Pre-flight already reports it: `check_ffmpeg` fails when the binary is not found, will not run, or does
  not identify as FFmpeg; `check_encoders` fails when `libx264` or `aac` is missing and warns when no
  NVENC encoder is present. **Gap:** I found no place in `ui-qt/*.cpp` where a failed pre-flight blocks
  Start; it is a dialog the user has to open.

## What "sufficient" means

The runtime requires: encoders `libx264` and `aac` (hard, pre-flight FAIL without them); `h264_nvenc` for
GPU encoding (warn; `hevc_nvenc`, `av1_nvenc`, `libx265`, `libsvtav1` are optional); muxers `flv`,
`mpegts`, Matroska/MP4; RTMP/RTMPS and SRT outputs (the code accepts `rtmp://`, `rtmps://`, `srt://`).
`ffprobe` is **not** needed at runtime (every use is in tests/tools). The pinned build
(BtbN `autobuild-2026-11-29-12-41`, `N-129398-gbfce5ca571`, win64-gpl) meets all of it: its configure line
(read from the binary) has `--enable-gpl --enable-version3 --enable-libx264 --enable-libx265
--enable-libsvtav1 --enable-libsrt --enable-schannel --enable-ffnvcodec`, no `--enable-nonfree`.

| File (egui `dist/`) | Bytes | MiB | Deflate (zip) | LZMA (installer-like) |
| --- | --- | --- | --- | --- |
| `ffmpeg.exe` (static, GPL) | 173,051,904 | 165.0 | 67.9 MB (64.7 MiB) | 49.6 MB (47.3 MiB) |
| `ffprobe.exe` | 172,834,816 | 164.8 | not needed at runtime | |

Compression measured with `gzip -6` and `xz -6` on the staged binary. egui release artefacts for scale:
installer 122.2 MB, portable zip 169.6 MB (both ship ffprobe too).

## Options

| | A. Bundle | B. Require / link | C. First-run blocked download |
| --- | --- | --- | --- |
| Payload change | +165 MiB staged; zip ≈ 98.5 → **166 MB**, installer ≈ 61 → **111 MB** (ffmpeg only, no ffprobe) | 0 | 0 (download ≈ 65 MiB deflate for the binary alone; the upstream zip also holds ffprobe/ffplay, size **not measured** here) |
| Works offline on first launch | yes | only if already installed | no |
| Version / build control | pinned, SHA-256 checked in CI (`RELEASING.md`) | none: whatever the user has; may lack libx264/aac/NVENC | pinned URL + SHA-256, verified by the app |
| Licence obligations | we **redistribute** a GPL-3.0 binary: ship `LICENSE.txt` (already done for egui), offer corresponding source (`FFMPEG_SOURCE.md` pins it), keep build notices in `THIRD-PARTY-NOTICES.md`. Ferrous is GPL-3.0-or-later, so compatible. An LGPL build would drop `libx264`, i.e. fail the hard requirement | none for us (we do not distribute it); we only run an executable the user installed | we do not redistribute, but we cause a download of GPL software: link source/licence in the dialog; new outbound connection → `PRIVACY.md` must say so |
| Failure modes | none at first run; stale ffmpeg until next release; bigger download; AV false positives on a 165 MiB exe | not installed; wrong build; wrong PATH; user-installed version drifts | offline/proxy/captive portal; GitHub or upstream changes/removes the asset; hash mismatch; AV quarantine; disk full; partial file; user declines |
| Owner burden | CI already does it for egui; add one stage step | docs + a clear first-run message | host/URL stability, retry UI, hash bump per release |

## Recommendation

**Default: A, bundle `ffmpeg.exe` only (not `ffprobe.exe`), same pinned GPL build as egui.** It is the only
option where a clean machine can record on first launch, it reuses the pinned, hash-checked CI step and
the existing licence/source files, and dropping ffprobe cuts 165 MiB from what egui ships. Keep the
override: Settings path still wins, so power users can point at their own build. B stays the documented
manual route (and is today's behaviour). C is a later optimisation for size, not a launch default.

If A is chosen, whoever implements it must also: stage `ffmpeg.exe` + `ffmpeg\LICENSE.txt` in
`tools/package-qt.ps1` and `installer/FerrousQt.iss`, add them to the payload-parity lists, and update
`THIRD-PARTY-NOTICES.md`. (Out of scope for this note; no packaging file was touched.)

## Pre-flight that must fail loudly in every option

1. **Found:** FAIL "FFmpeg was not found" (exists today) with the path-picker fix action.
2. **Runs:** FAIL when `-version` errors or exits non-zero (exists).
3. **Sufficient:** FAIL when `libx264` or `aac` is missing (exists); WARN without any NVENC encoder (exists).
4. **New, any option:** Start Record / Start Stream / Start Replay must **refuse with that same message**
   when checks 1–3 fail, instead of queueing an output that dies later. Today they do not (no gate found).
   For C add: FAIL "FFmpeg download incomplete or hash mismatch", never fall back silently to a half file.
5. **New, A and C:** a payload self-check at startup that `ffmpeg.exe` beside the executable matches the
   pinned SHA-256, so a quarantined or truncated binary is reported as such, not as "not found".

## Decision

Owner choice: ☐ A bundle ☐ B require ☐ C download   Signed/date: ____________
