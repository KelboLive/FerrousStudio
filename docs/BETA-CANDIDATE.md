# Beta candidate — 2026-12-05

**State.** `ui/modern-shell`, HEAD at the commit that applied the kit controls. Nothing is published, tagged or signed;
those stay with the owner.

## Artifacts

| Artifact | Path | Size |
|---|---|---|
| Portable zip | `target/qt-package/FerrousStudio-Qt-1.1.6-win64.zip` | 163.5 MB |
| Installer | `target/qt-package/FerrousStudio-Qt-1.1.6-Setup.exe` | 115.2 MB |
| Staged folder | `target/qt-package/FerrousStudio-Qt/` | 377.7 MB |
| Verify evidence | `ui-qt/build/verify/` | 282 PNGs + gate log |

Installer built with `ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss` → `Successful compile`. Payload audit passed
(`52 files, 15 FFI DLLs, 13 licences`), ffmpeg pin checked, 6-second launch check passed. Unsigned by decision: SmartScreen
will warn, and `BETA-NOTES.md` tells the tester what to do.

## Evidence

| Gate | Result |
|---|---|
| Full verify suite | **PASS** — 627 ticks, 282 screenshots, failures=0, 760 s |
| `--verify-sizes` | **PASS** — 17 panels, 0 out of bounds at 1100×700, 1440×860, 1920×1080 |
| Source editor smoke | PASS — 23 ticks, 28.7 s |
| Component-migration smoke | PASS — 10 ticks, 13.1 s |
| Soak | 30 min, 1920×1080 at 60 fps, NVENC p4 CQ20 — result recorded below |

**One documented skip.** The missing-device report check skips when no canvas is composing, because the engine only
opens a capture while something composites; the isolated smoke 286–303 observes the error with the engine's own text.
The config-kept half of the check always runs and passes.

## What this build is not

The vertical canvas is a placement editor (no live vertical output, no vertical preview). There is no Studio Mode or
multiview output, no direct preview manipulation, and the filter chain lives on scene sources only. VST3 hosts but does
not route audio. Scenes and engine settings do not persist between runs; only the dock layout, TikTok settings, VST3
state and presets do. Text scaling from Windows is ignored (a11y gap, open). The full list is `BETA-NOTES.md` §4.

## Soak result

**PASS** — 30 minutes at 1920×1080, 60 fps. 108,044 frames expected and 108,044 measured, **0 missing (0.000 %)**,
0 PTS gaps > 1.5 frame, largest gap 0.000 s, A/V duration delta −0.398 s, 93.48 MiB, RESULT=PASS.

Caveat, stated rather than hidden: the shell ignored `-Encoder h264_nvenc` and recorded with `libx264` because the Qt
shell does not read the profile the flag writes; it uses the engine's compiled defaults. The 30-minute stability is
proven on the software encoder. The NVENC path has separate evidence from the pipeline benchmarks, but not from this
soak — a hardware-encoder soak is a follow-up, not a claim this run supports.

