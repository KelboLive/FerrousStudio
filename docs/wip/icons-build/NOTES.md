# Icons in the build — review notes

> **Applied (2026-12-06).** The shipped wiring lives in `ui-qt/CMakeLists.txt` and `ui-qt/Icon.qml`:
> the component is at the module root (a subdirectory file is not registered as a type), the sheet is
> 47 svgs, and the configure-time tint step writes `ui-qt/icons/variants/` (git-ignored). This folder
> is kept as the review record; `cmake.diff` is not the current file.

Status at authoring: **prepared, not applied, not built.** No cmake, cargo, `ferrous_qt.exe` or git
command was run; `cmake.diff`'s hunk offsets and context lines were verified textually against the
current files (see "How this was checked").

Files in this folder:

| File | What it is |
|---|---|
| `cmake.diff` | `ui-qt/CMakeLists.txt` (module registration, resource list, configure-time tint step, `/wd4702` path fix) + one `.gitignore` line for the generated tree |
| `payload.diff` | **No hunks.** The record of why the payload manifest must *not* change |
| `NOTES.md` | this file |

---

## 1. Resource strategy: compiled-in qrc resources (base64-free, `RESOURCES`)

`Icon.qml` is added to the module as `icons/Icon.qml`; the 40 base SVGs and their 480 generated
variants are added to the same `qt_add_qml_module()` call as `RESOURCES`. Nothing ships as loose
files, so `installer/payload.manifest.json` is untouched.

Why resources and not a filesystem payload, in two lines:

1. `Icon.qml` resolves its files relatively (`Qt.resolvedUrl("record.svg")`), and `RESOURCES` on the
   QML module lands them under the module prefix with the *same* relative layout, so the component
   and its assets stay one unit and no runtime path depends on the working directory.
2. 520 tiny assets would otherwise need a manifest entry each, a package-qt staging resolver, a
   regenerated `payload.files.iss` and a payload-audit exemption — for files whose only consumer is
   a QML file already inside the exe.

`RESOURCES` was chosen over a hand-written `qt_add_resources(ferrous_qt ... PREFIX ...)`: the alias
must match the QML module prefix (`/qt/qml/FerrousShell` under QTP0001 NEW), and only the module's
own `RESOURCES` argument guarantees that plus the qmlcachegen resource-path plumbing.

## 2. Resource layout Icon.qml sees at runtime

Module prefix (confirmed from the existing build's `build.ninja`:
`--resource-path /qt/qml/FerrousShell/Main.qml`):

```
:/qt/qml/FerrousShell/
  qmldir                                  <- generated; contains "Icon 1.0 icons/Icon.qml"
  icons/Icon.qml                          <- new QML type, registered in FerrousShell
  icons/record.svg                        <- 40 base files, stroke="currentColor" (black)
  icons/variants/e9edf4/record.svg        <- 12 colour dirs x 40 files
  icons/variants/8f99ab/record.svg
  ...
```

`Qt.resolvedUrl(name + ".svg")` from `icons/Icon.qml` → `:/qt/qml/FerrousShell/icons/<name>.svg`;
`variants/<rrggbb>/` resolves to `:/qt/qml/FerrousShell/icons/variants/<rrggbb>/<name>.svg`. That is
exactly the layout the CMake list produces, because the alias for each `RESOURCES` entry is its path
relative to `ui-qt/` (`Qt6CoreMacros.cmake:2371-2396`) and the prefix is `/qt/qml/<URI>`
(`Qt6QmlMacros.cmake:725-737`).

Consumers write what the README documents:

```qml
import FerrousShell
Icon { name: "record"; size: Theme.iconMd; color: Theme.muted; tinted: true }
```

`Icon 1.0 icons/Icon.qml` in the module's qmldir is the normal Qt behaviour for a QML file in a
subdirectory (`Qt6QmlMacros.cmake:3236-3313`), so `import FerrousShell; Icon {}` works from any
existing panel.

## 3. Which step generates the variants

A **configure-time** `execute_process` in `ui-qt/CMakeLists.txt`, immediately before
`qt_add_qml_module()`. It runs:

```
pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass
     -File ui-qt/icons/generate-tinted.ps1 -Color "#e9edf4,#8f99ab,..."
```

(writes `ui-qt/icons/variants/<rrggbb>/*.svg`; `pwsh` preferred, `powershell.exe` accepted, and the
script splits the comma list itself, which is why a single `-Color` argument is correct for `-File`).

The 12 colours are read off `Theme.qml` — none invented:

| Shell | text | muted | accent | shared |
|---|---|---|---|---|
| graphite | `#e9edf4` (L108) | `#8f99ab` (L114) | `#6aa7ff` (L118) | `good` = `ok` `#46c97a` (L379/L387), `warn` `#f2c04a` (L391), `live` `#e5484d` (L377) |
| studioGlass | `#f1ecff` (L141) | `#b4a7d1` (L142) | `#c084fc` (L145) | same three status colours (fixed across shells) |
| broadcast | `#ffffff` (L173) | `#9c9ca6` (L174) | `#ff3b30` (L177) | same |

`list(REMOVE_DUPLICATES)` → **12** unique dirs. All three shells are generated because `Theme.style`
switches at runtime (the shell's 1/2/3 shortcuts); embedding only the active palette would break the
switch. Total: 40 × (1 + 12) = 520 resource files, ~150 KB of XML before rcc compresses it.

`Theme.qml`, `icons/manifest.json` and `generate-tinted.ps1` are added to
`CMAKE_CONFIGURE_DEPENDS`, so a palette edit, a new icon, or a script fix re-runs configure →
regenerates → re-runs rcc. `manifest.json` stays the list of record: the file list is parsed from it
with `string(JSON)`, so adding an icon needs no CMake edit and cannot drift from the manifest.

## 4. A machine without PowerShell fails at configure (three gates)

1. `find_program(FERROUS_POWERSHELL NAMES pwsh powershell)` → if neither exists,
   `message(FATAL_ERROR ...)`: "no PowerShell ... without it the build would ship black icons.
   Install PowerShell or configure with `-DFERROUS_POWERSHELL=<path>`." No build is generated.
2. Non-zero exit (script throws on a failed `-Check` lint, a bad colour, or an unwritable tree) →
   `FATAL_ERROR` carrying the script's stdout + stderr.
3. Exit 0 but a file missing → the diff loops over every one of the 520 expected paths with
   `if(NOT EXISTS ...)` → `FATAL_ERROR` naming the file. `rcc` is never handed a list it cannot
   satisfy, and no configuration can end with silently-untinted icons.

The script itself lints before writing (`-Check`: XML, 24 grid, 1.7, round, `fill="none"`,
`currentColor`, `<title>`, manifest parity), so a malformed SVG is a configure error too.

## 5. The build-order hazard (the one that bites)

**`rcc` embeds a file list fixed at configure time, and the generated variants are not there yet if
you follow the pattern this file already uses for other payloads (POST_BUILD).**

`qt6_add_resources` writes the `.qrc` during *configure* with absolute source paths
(`Qt6CoreMacros.cmake:2350-2396`); `rcc` runs during the *build*. Every other "stage a file next to
the exe" rule in `ui-qt/CMakeLists.txt` is `add_custom_command(TARGET ferrous_qt POST_BUILD ...)`
(WebView2Loader, `web/`, the FFI DLLs, the test VST3). Copying that pattern for the tint step would
run **after** `rcc` and `qmlcachegen`:

- clean tree → `rcc: Error in '.qt/rcc/...qrc': Cannot find file '.../icons/variants/e9edf4/record.svg'`;
- warm tree (someone had run `generate-tinted.ps1` by hand) → the build *succeeds* and embeds
  whatever stale colours are lying in `ui-qt/icons/variants/`, e.g. three colours from a README
  example, and the missing nine become black icons at runtime.

Hence: generation at configure time, before `qt_add_qml_module()`, plus `CMAKE_CONFIGURE_DEPENDS` so
a palette edit actually re-triggers it (a plain `execute_process` only runs when configure runs).

**Secondary finding, fixed in the same diff:** qmlcachegen names its output after the *source
path relative to `ui-qt/`*, so `icons/Icon.qml` becomes
`.rcc/qmlcache/ferrous_qt_icons/Icon_qml.cpp` (`Qt6QmlMacros.cmake:3356-3363`). The existing
`/wd4702` loop built the path from `NAME_WE` (`ferrous_qt_Icon_qml.cpp`), so it would have silently
missed the first subdirectory QML file — with `/WX` a C4702 in that file's cache breaks the build
with a misleading message. The hunk reproduces Qt's naming; root files keep their exact old path
(`Theme.qml` → `ferrous_qt_Theme_qml.cpp`).

## 6. Residual risks / not done

- **High contrast is the one colour set not generated.** `Theme.highContrast` is never written today
  (`Theme.qml:32` sets the flag; `docs/VALIDATION.md` describes it as "a flag, not a system
  binding"), so it is unreachable. If it is ever exposed, `Theme.accent` becomes
  `lerp(active.accent, white, 0.25)` computed at runtime — 3 more hexes (`#8fbdff` graphite,
  `#d0a3fd` glass, `#ff6c64` broadcast; sRGB component lerp, rounded as `Icon.qml`'s `keyOf` does) —
  and `Theme.muted` becomes `#d4d4d4` (`Theme.qml:290`). The fix is one line:
  `d4d4d4 8fbdff d0a3fd ff6c64` in `FERROUS_ICON_COLORS` (+160 files). Until then those icons hit
  `Icon.qml`'s `console.warn` and paint black.
- `Icon.qml` warns **per instance** (`_variantFailed` lives on the instance), not once globally: a
  missing colour in a 40-icon panel is 40 warnings. The shell's zero-QML-warnings evidence gate
  turns that into a review failure, which is the intended behaviour, but it is not "one warning".
- `tinted` defaults to `false` and the base SVGs are black. This diff registers the component and
  changes **no call site**, so the shell looks exactly as it does today; every future call site must
  pass `tinted: true`. The MDL2 glyphs in `DockRail`, `FerrousButton`, `FerrousCheck`, `FerrousCombo`,
  `FerrousEmptyState` and the panels are untouched.
- `icons/Icon.qml` is the module's first QML file in a subdirectory. Qt writes the normal
  `Icon 1.0 icons/Icon.qml` qmldir entry for it, but the first real use (`Icon {}` from a panel or a
  throwaway page) should be seen once in a run rather than assumed from the qmldir text.
- Configure-time generation writes into the source tree (`ui-qt/icons/variants/`). A read-only
  checkout therefore fails at configure — the intended loud failure, and `.gitignore` keeps the
  directory out of `git status`.
- No new Qt module (QtQuick only; `Image` + `Qt.resolvedUrl`), no `MultiEffect`, no shader pass, no
  runtime tint, no Qt5Compat. `docs/GPU-BUDGET.md` stays satisfied by construction: the icons cost
  the same as any other SVG `Image` and the tint is baked into the file.
- Not executed: I could not configure, build or run `--verify*` (instructions), so the diff is
  reviewable but unproven by execution. I also could not measure the exe growth; ~150 KB of XML
  compresses to far less.

## 7. How this was checked (text only)

- All four hunks' context lines compared against `.gitignore` and `ui-qt/CMakeLists.txt` at the
  stated line numbers, in order: `.gitignore` 12–14, `CMakeLists.txt` 187–192, 199–201, 210–216.
  No mismatch.
- Hunk headers recomputed from the bodies: `-12,3 +12,6`, `-187,6 +187,86`, `-199,3 +279,5`,
  `-210,7 +292,12`. Consistent, so `git apply` / `patch -p1` should take it without fuzz.
- Colour list diffed by hand against `Theme.qml` (lines quoted in §3); 12 unique hexes after
  dedupe, none hand-picked.
- Qt behaviour claims read out of the installed Qt 6.8.3 CMake files and the existing build tree
  (`build.ninja --resource-path`, `Qt6QmlMacros.cmake` 725-737 / 3236-3313 / 3356-3363,
  `Qt6CoreMacros.cmake` 2350-2396); not inferred.

## 8. Verification a reviewer should run

```powershell
# 1. source set is still clean (read-only)
pwsh -File ui-qt/icons/generate-tinted.ps1 -Check

# 2. apply, then configure once into a clean build dir
git apply docs/wip/icons-build/cmake.diff
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release `
  -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" `
  -DKDDW_QML_IMPORT_DIR=D:/build/kddw
(Get-ChildItem ui-qt\icons\variants -Directory).Count   # expect 12
(Get-ChildItem ui-qt\icons\variants\e9edf4 -File).Count # expect 40

# 3. the generated tree is not tracked
git status --short        # only .gitignore + ui-qt/CMakeLists.txt

# 4. loud-failure rehearsal: a bogus PowerShell path must fail configure
cmake -S ui-qt -B ui-qt\build-nops -DFERROUS_POWERSHELL=D:/nope/pwsh.exe   # expect FATAL_ERROR

# 5. build + smoke (no call site changed, so no visual delta expected)
cmake --build ui-qt\build
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from A --verify-to B --verify-dir ui-qt\build\verify
```

## 9. Reversibility

Delete the icons block, the `icons/Icon.qml` list line, the two `RESOURCES` lines and the
`.gitignore` line. The `/wd4702` hunk is independently correct (it changes nothing for root-level QML
files) and can stay or go on its own.
