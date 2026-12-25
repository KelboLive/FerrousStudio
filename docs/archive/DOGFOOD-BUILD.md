# Dogfood builds

## Current pin — 2026-12-08 batch 2 (`qt-dogfood-2026-12-08-b2`)

| Field | Value |
|---|---|
| Git tag | `qt-dogfood-2026-12-08-b2` (annotated, local) |
| Commit | `df857c8` |
| Shell | `ferrous_qt.exe`, 15,519,912 bytes, Authenticode signed (self-signed) |
| Zip | `FerrousStudio-Qt-1.1.6-win64.zip` (169.2 MB) |
| Zip SHA-256 | `D356831AEB31A9003FA680F08FF2463A402845743AFDBC59280A0A745AF45D96` |
| Exe SHA-256 | `83C7A9A092AB290465B9C0233441DD0AE0FA87B5685EC1F6804D8E6417F02CCC` |
| Installer | `FerrousStudio-Qt-1.1.6-Setup.exe`, 124,634,840 bytes, signed |
| Setup SHA-256 | `22E552F4D577BADE49B9CF559A576A1FC9B1433D4E51F232FDF080B1CA13AD3B` |
| Durable copy | `D:\FerrousStudio-Pins\2026-12-08-b2-dogfood\` (folder + zip + Setup + `PIN.md`) |

Gate on the pinned tree: full `--verify` **512 ticks / 0 failures / 645.6 s**, 226 assertions,
composition 176/226/186/191, a11y **140 stops / 0 unnamed**; signing 21/21 (untrusted chain on a
clean machine). Carries multiview tier (b), filters A/B end to end (pane compose gap: FILTERS-AB
§10.8), the output lifecycle, occlusion gating, scene duplication, the Ed25519 update channel and the
self-signed pipeline. Known at this pin: 456/457 verify range-only, KI-33 (duplication after an
injected compositor failure), tier-(b) window wiring not in, soaks and the two-machine pair owed.

## Previous pin — 2026-12-08 (`qt-dogfood-2026-12-08`)

| Field | Value |
|---|---|
| Git tag | `qt-dogfood-2026-12-08` (annotated, local) |
| Commit | `80d439b` |
| Shell | `ferrous_qt.exe`, 15,189,504 bytes |
| Zip | `FerrousStudio-Qt-1.1.6-win64.zip` (168.6 MB) |
| Zip SHA-256 | `4162740DC3813749E1AA19E15BF370385F3031F9CA324FD8BB94ABDFDC7983D1` |
| Durable copy | `D:\FerrousStudio-Pins\2026-12-08-dogfood\` (folder + zip + `PIN.md`) |

What it adds over the 2026-12-07 pin: preview **C1/C2** (two-consumer prefetch, presents/paint
2.0 → 1.16, window 95–98 → 35–37 fps at a 30 fps ring) with the device-loss fix the gate found;
studio **A1/B4** (`bgra 1.00 → 0.00`, memo); the **platform shell** (tray, report a problem,
drag-and-drop, clipboard image); multiview and filters A/B designs plus the multiview tile contract;
the bench `Format-Num`/Link-report fixes; loudness verify cases 452–455. Gate: `--verify` **511 ticks
/ 0 failures / 643.2 s**, 223 assertions, a11y 140 stops / 0 unnamed.

The installer for this payload is separate — see `docs/QT-INSTALLER.md`.

## Previous pin — 2026-12-07

Pinned for dogfooding and hardware testing. **Local pin only** — the tag has not been pushed,
signed, uploaded or published; `release/` and `dist/` are untouched. Publishing remains the owner's
call (`BETA-RELEASE.md` §8).

| Field | Value |
|---|---|
| Git tag | `qt-dogfood-2026-12-07` (annotated, local) |
| Commit | `f7effb6` (the packaged tree; `9b7133a` is the docs-only commit after it) |
| Branch | `ui/modern-shell` |
| Built | 2026-12-07 12:47 (local) |
| Shell | `ferrous_qt.exe`, 14,922,752 bytes |
| Staged folder | `target\qt-package\FerrousStudio-Qt` (383.6 MB) |
| Zip | `target\qt-package\FerrousStudio-Qt-1.1.6-win64.zip` (165.5 MB) |
| Zip SHA-256 | `B9B8A1EF9605CC73E731BBE1127B07CE36132E4DF9C1D35617DBFC8D0FC0CFE7` |
| Exe SHA-256 | `FD0B9E1271EC35EF9F0C65AACB8A2351F64ABFFB595869475BF21FDDAFAFB82A` |
| Checksum file | `target\qt-package\FerrousStudio-Qt-1.1.6-win64.zip.sha256` |

That pin predates self-signing (decision 2026-12-07, `docs/SIGNING.md`): its zip and exe are
unsigned, so SmartScreen may warn on first run. A new pin made with `package-qt.ps1 -Sign` is
self-signed but still warns on a clean machine. Package check:
`ui-qt\build\verify\package-dogfood.log` (payload audit passed, staged launch from a clean profile
stayed alive). The installer was **not** rebuilt — Inno Setup is not installed; the stale
`FerrousStudio-Qt-1.1.6-Setup.exe` that used to sit in `target\qt-package` was deleted during the
2026-12-07 workspace cleanup so it cannot be mistaken for this build.

## Durable copy (outside the disposable `target\`)

Because `target/` is disposable, the pinned artifact is also stored at:

```
D:\FerrousStudio-Pins\2026-12-07-dogfood\
    FerrousStudio-Qt\                     (staged folder, directly runnable)
    FerrousStudio-Qt-1.1.6-win64.zip      (165.5 MB)
    FerrousStudio-Qt-1.1.6-win64.zip.sha256
    PIN.md                                (this document)
```

Verified after the copy: exe `FD0B9E12…FAFB82A`, zip `B9B8A1EF…CFE7` (both match the table above).
The git tag `qt-dogfood-2026-12-07` is in this repository's `.git` and survives worktree pruning;
the copy above survives a `cargo clean` or a fresh checkout.


## What is in it

C3 preview corners (no offscreen mask), the plain-language loudness verdict + target + peaks warning,
the status-bar stream-health row, plus the earlier batches: Studio Mode, GPU transitions, program and
source projectors, canvas editing on both orientations, soundboard playback, OBS import UI, update
check, tooltips, a11y/DPI. Gate on the pinned tree: full `--verify` **507 ticks / 0 failures /
637.2 s**, 198 assertions, composition 176/226/186/182, a11y 140 stops / 0 unnamed
(`verify-ux.err.log`); `pipeline-budget` PASS; 2-minute Link soak PASS; live RTMP ingest proven on
loopback (`docs/archive/wip/perf/STREAM-PROBE.md`).

## Known limits at this pin

No real-service stream key yet; live multiview grid absent (GPU decision); per-scene/multiview
projectors refused; filters A/B absent; TikTok via Streamlabs OAuth only; signed update channel
absent; soundboard audible/ducking unverified; hardware tested on one NVIDIA machine (the 3900X /
RTX 2070 SUPER receiver+encoder pair is UNTESTED); preview present-count optimisation (C1/C2) is
parked with measurements; second-machine Link numbers are a lower bound (loopback).

Tester guide: [`DOGFOODING.md`](DOGFOODING.md).

## Reproduce / verify

```powershell
git switch --detach qt-dogfood-2026-12-07
git status --porcelain            # must be empty
pwsh -File tools/package-qt.ps1   # rebuilds the payload + zip
Get-FileHash target\qt-package\FerrousStudio-Qt-1.1.6-win64.zip -Algorithm SHA256
```

The rebuilt zip hash will match only with the same toolchain outputs (Qt deploy, FFmpeg pin, DLL
build); the commit and the payload audit are the reproducible parts. Push the tag only when a
release is approved: `git push origin qt-dogfood-2026-12-07`.
