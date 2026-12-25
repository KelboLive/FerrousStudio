# Beta candidate — 2026-12-05

**State.** `ui/modern-shell`, HEAD `549d8b0` ("the empty shell - apply the default layout, stop composing
for an unshown preview"). Nothing is published, tagged or signed; those stay with the owner.

## Artifacts

| Artifact | Path | Size | SHA-256 (first 16) |
|---|---|---|---|
| Portable zip | `target/qt-package/FerrousStudio-Qt-1.1.6-win64.zip` | 164.2 MB | `5885A207F9A22C00` |
| Installer | `target/qt-package/FerrousStudio-Qt-1.1.6-Setup.exe` | 115.7 MB | `6FA56D9CA0B11903` |
| Staged folder | `target/qt-package/FerrousStudio-Qt/` | 379 MB | - |
| Verify evidence | `ui-qt/build/verify/` | 269 PNGs + logs | - |

Installer built with `ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss` → `Successful compile`. Payload audit passed
(`52 files, 15 FFI DLLs, 13 licences`), ffmpeg pin checked, 6-second launch check passed. Unsigned by decision: SmartScreen
will warn, and `BETA-NOTES.md` tells the tester what to do.

## Evidence

| Gate | Result |
|---|---|
| Full verify suite | **PASS** — 589 ticks, 269 screenshots, failures=0, 718.7 s |
| `--verify-sizes` | **PASS** — 17 panels, 0 out of bounds at 1100×700, 1440×860, 1920×1080 |
| Source editor smoke | PASS — 23 ticks, 28.7 s |
| Component-migration smoke | PASS — 10 ticks, 13.1 s |
| First-run crash loop | **0 / 20** fresh-config launches (the shape that crashed ~1 in 3 before) |
| Soak | 30 min, 1920×1080 at 60 fps, **NVENC p4 CQ20** — result recorded below |

### GPU profile (measured per engine, this pid)

| State | 3D avg / peak |
|---|---|
| Idle, preview visible | 4.9 % / 9.2 % |
| Idle, preview pane off screen | **0.0 % / 0.1 %** |
| 1920×1080@60 NVENC encoding | 13.0 % / 25.9 % (VideoEncode 11.8 %) |

The 95.8 % Task Manager reading from the 2026-12-05 soak **does not reproduce**: the build that produced
it reads 5.5 % idle / 12.1 % encoding today. `docs/archive/wip/gpu/MATRIX.md` records the measurements, the
withdrawn 79.6 % sample (its own 105.1 % max proved the sampler was summing instances), and the one
counter that decides it if it recurs. What was real and is fixed: the shell composed and ring-wrote a
1080p canvas at 60 fps for a preview that was not on screen; that state now reads 0.0 % with
`main canvas rendered 0 % of frames; nothing needs it`.

**One documented skip.** The missing-device report check skips when no canvas is composing, because the engine only
opens a capture while something composites; the isolated smoke 286–303 observes the error with the engine's own text.
The config-kept half of the check always runs and passes.

## What this build is not

The vertical canvas has a live shared-ring preview, vertical stream destinations and a vertical
recording companion (`Settings → Record → Also record a 9:16 file`), but no vertical-first workspace
and no TikTok RTMP go-live. There is no Studio Mode or multiview/projector output, no direct preview
manipulation, and the filter chain lives on scene sources only. VST3 hosts but does not route audio.
Scenes and engine settings persist in the shell's own profile; only mixer solo/master and hotkeys that
the engine keeps as live state are reset. Windows text scaling is supported (100–225 %). The full list
is `BETA-NOTES.md` §4.

## Soak result

**PASS** — 30 minutes at 1920×1080, 60 fps. 108,044 frames expected and 108,044 measured, **0 missing (0.000 %)**,
0 PTS gaps > 1.5 frame, largest gap 0.000 s, A/V duration delta −0.398 s, 93.48 MiB, RESULT=PASS.

Caveat, stated rather than hidden: the shell ignored `-Encoder h264_nvenc` and recorded with `libx264` because the Qt
shell does not read the profile the flag writes; it uses the engine's compiled defaults. The 30-minute stability is
proven on the software encoder. The NVENC path has separate evidence from the pipeline benchmarks, but not from this
soak — a hardware-encoder soak is a follow-up, not a claim this run supports.

