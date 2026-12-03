# Qt 6 licensing and LGPLv3 compliance plan

Status: input for the egui → Qt 6/QML evaluation; an engineering plan, not legal advice (have counsel
review). Target: a Windows x64 Ferrous Studio (`GPL-3.0-or-later`) linking Qt 6 dynamically. Pin the
exact Qt version in CI; examples use 6.8.x.

## 1. License choice: LGPLv3, not commercial
**Use Qt under LGPLv3.** Qt 6 modules carry
`LicenseRef-Qt-Commercial OR LGPL-3.0-only OR GPL-3.0-only` (GPL-only modules omit the LGPL option)
[1][2][8]; LGPL covers the essentials and almost every add-on. Why it works with a GPL-3.0 app:

- LGPLv3 is GPLv3 plus additional permissions, not a separate copyleft: it "incorporates the terms
  and conditions of version 3 of the GNU GPL, supplemented by the additional permissions" [5].
  GPLv3 §7 permits additional permissions [6], and the FSF lists LGPLv3 as "compatible with GPLv3"
  [7]. So a GPLv3 app may link LGPLv3 Qt and convey the combined work under GPL-3.0.
- Ferrous already publishes its complete source, so the GPL side is met; LGPL adds only the Qt
  notices, licence texts, source availability and replaceability below.
- Qt under `GPL-3.0-only` is also compatible and drops the relink duty, but fixes the Qt UI at GPLv3
  permanently; LGPLv3 keeps the option open.
- Do **not** ship the GPL build with commercial Qt: its terms are not GPLv3-compatible for conveying
  the combined binary, and commercial-only modules cannot go in a GPLv3 build at all. Commercial Qt
  only fits a relicensed/proprietary Ferrous, a commercial-only product (Safe Renderer, Device
  Creation/Boot to Qt, VNC Server, Insight Tracker) [1][20][21], LTS/indemnity [12], or a channel
  where DLL replacement is impossible.

### GPL-only and commercial-only modules to avoid
As of Qt 6.12 these are **GPL-3.0-only**, not LGPL: Qt Canvas Painter, Qt CoAP, Qt Graphs, Qt GRPC,
Qt HTTP Server, Qt Lottie Animation, Qt MQTT, Qt Network Authorization, Qt Qml Compiler, Qt Quick 3D,
Qt Quick 3D Physics, Qt Quick Timeline, Qt Virtual Keyboard, Qt Wayland Compositor [1]. Deprecated
Qt Charts and Qt Data Visualization are also GPL-3.0-only [18]; Qt Graphs [19] replaces both. Safe
Renderer and Device Creation are **commercial-only** [20][21]. They are legal for a GPL-3.0 app, but
using one makes that part of Qt GPL-only and forfeits the LGPL fallback; avoid them, or record and
re-audit.

### Modules this plan needs
**Ship:** `Qt6Core`, `Qt6Gui`, `Qt6Qml` (+ `Qt6QmlModels`, `Qt6QmlWorkerScript`), `Qt6Quick`,
`Qt6QuickControls2`, `Qt6QuickTemplates2`, `Qt6QuickLayouts`, `Qt6Svg`, `Qt6Network`. Add
`Qt6Widgets` only for native dialogs/tray, `Qt6Concurrent` if used, and `Qt6OpenGL`/`Qt6OpenGLWidgets`
only for the OpenGL RHI or `QOpenGLWidget`. All are `LGPL-3.0-only` [1][8]. Let `windeployqt` choose
the final set; confirm with `dumpbin /dependents`. Avoid Qt WebEngine: LGPLv3, but huge and a large
notice burden; WebView2 is already deployed.

## 2. Dynamic-linking obligations (LGPLv3 §4)
- **Dynamic only.** No `-static` Qt, static plugins, or UPX/VMProtect/Enigma single-file packs. Static
  linking would require the LGPLv3 §4(d)(0) route: ship the Minimal Corresponding Source plus Ferrous
  object files/scripts sufficient to relink with a modified Qt. This plan avoids it.
- **Replaceable.** Install Qt DLLs app-local under `{app}`, never `System32` or a machine-wide Qt.
  Users must be able to drop in an ABI-compatible build. Code signing is fine; runtime signature or
  hash checks, DLL allow-lists and anti-tamper are not.
- **Notices.** A prominent notice that Qt is used and LGPLv3-covered, plus GPLv3/LGPLv3 texts in
  `THIRD-PARTY-NOTICES.md` and the installed tree (LGPLv3 §4(a)–(c)).
- **Source.** Offer complete corresponding source for the exact Qt version (unmodified: the upstream
  tarball/tag suffices) by link and a three-year written offer (GPLv3 §6(d)/§6(b)); ship
  `licenses/Qt-SOURCE.md`.
- **No extra restrictions.** Do not forbid modification/replacement or reverse engineering for
  debugging; do not hide Qt's use. Inlined Qt headers are covered by the same notice (LGPLv3 §3).

### Draft notice for `THIRD-PARTY-NOTICES.md`
Paste this section (adjust version, URL and contact before release). This plan does **not** edit the
notices file.

```markdown
## Qt 6
- Project: Qt 6 (Qt Framework) — <https://www.qt.io/>
- Version shipped: 6.8.x
- License: GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`); modules listed as GPL-only
  are `GPL-3.0-only`. Qt is also available under a commercial license from The Qt Company.
- Copyright: Copyright (C) The Qt Company Ltd. and Qt contributors.
- SPDX-License-Identifier: LGPL-3.0-only

Ferrous Studio links Qt dynamically. The Qt DLLs are installed unmodified in the application
directory and can be replaced by the user with an ABI-compatible Qt build. No technical measure
prevents replacement.

Complete corresponding source for the Qt version shipped:
<https://download.qt.io/official_releases/qt/6.8/6.8.x/submodules/> · <https://github.com/qt> (tag `v6.8.x`)

Written offer: for at least three years from the distribution date (and while support for that
release is offered), KelboLive will provide the complete corresponding source for the Qt libraries
shipped on request to <licensing@kelbolive.example>, at no more than the cost of distribution.

License texts: `licenses/Qt-LGPL-3.0.txt` and `licenses/Qt-GPL-3.0.txt`; third-party components inside
Qt: <https://doc.qt.io/qt-6/licenses-used-in-qt.html>. Qt and the Qt logo are trademarks of The Qt
Company Ltd. Ferrous Studio is not affiliated with, sponsored by, or endorsed by The Qt Company.
```

## 3. Deployment mechanics
Run after the Qt UI is built and copied next to the app exe, into the same `dist/` the pipeline makes:

```powershell
& "$env:QT_ROOT\bin\windeployqt.exe" --release `
  --qmldir ui\qml --translations en,de `
  --no-compiler-runtime --dir dist "dist\Ferrous Studio.exe"
```

- `--qmldir` is mandatory for Qt Quick; without it the `qml/` imports are missed. `--list relative`
  prints what was deployed; capture it in CI.
- `--no-compiler-runtime`: do not ship `vcruntime140.dll`/`msvcp140.dll` from the build agent; add the
  official VC++ Redistributable instead [10]. `--translations` controls `translations/*.qm`; use
  `--no-translations` only for an English-only UI with no localised Qt dialogs.
- Keep `opengl32sw.dll` if RDP/VM/software-GL matters (Mesa llvmpipe fallback).
- Qt build tools (`moc`, `rcc`, `uic`, `windeployqt`) are GPL-3.0 with the Qt GPL Exception 1.0
  [11]; their generated output is not affected.

Expected tree (names vary by Qt minor):

```text
dist\
  Ferrous Studio.exe
  Qt6Core.dll Qt6Gui.dll Qt6Qml.dll Qt6Quick.dll Qt6QuickControls2.dll ...
  platforms\qwindows.dll          # mandatory; the app will not start without it
  styles\qmodernwindowsstyle.dll  # qwindowsvistastyle.dll before Qt 6.7
  imageformats\qsvg.dll qico.dll qjpeg.dll qgif.dll
  iconengines\qsvgicon.dll
  tls\qschannelbackend.dll qcertonlybackend.dll
  networkinformation\qnetworklistmanager.dll
  generic\qtuiotouchplugin.dll
  qml\QtQuick\... qml\QtQml\... qml\QtQuick\Controls\...
  translations\qtbase_*.qm qtdeclarative_*.qm
  licenses\Qt-LGPL-3.0.txt Qt-GPL-3.0.txt Qt-SOURCE.md
```

**Do not strip:** no UPX/obfuscation of Qt or plugin DLLs; do not delete `qmldir`, `plugins.qmltypes`,
`.qml`, `.qm`, `qt.conf` or `licenses/`; do not remove version resources or copyright strings. Qt
plugin metadata is embedded in the DLLs, so packers that rewrite PE resources can break plugin
loading as well as compliance.

### Inno Setup and portable zip
- Inno already installs `..\dist\*` recursively into `{app}`, so `platforms\`, `qml\`,
  `translations\` and `licenses\` install without script changes. Keep Qt app-local under `{app}`,
  never machine-wide. Consider `InfoBeforeFile` (plain text) or a "Third-party notices" Start-menu
  entry pointing at `{app}\THIRD-PARTY-NOTICES.md`; the Inno licence page still shows Ferrous's GPLv3
  `LICENSE`.
- The portable zip (`Compress-Archive -Path dist/*`) picks up the whole tree. It has a 2 GB limit and
  is slow with hundreds of QML files; if that bites, use `7z a -tzip` (7-Zip is on the runners).
- Uninstall removes Qt because Inno tracks `{app}` files; user-replaced DLLs go too. Acceptable; do
  not mark Qt files `uninsneveruninstall`. Sign the exe and installer as today, but add no runtime
  check that rejects modified DLLs and do not sign-lock Qt.

## 4. Ferrous's own GPL source
Ferrous keeps `GPL-3.0-or-later` unchanged: no LGPL relicensing is needed. Qt stays a separate library
and the combined distribution is conveyed under GPLv3.

**Must:** publish the exact Corresponding Source for each release (tag, submodules, Qt version pin,
CMake/QML build files and instructions) per GPLv3 §6; keep Qt's notices, licence texts and source
offer in the shipped tree; let recipients replace Qt and reverse-engineer for debugging; publish any
Ferrous Qt patch under LGPLv3/GPLv3.

**Must not:** restrict Qt by EULA, DRM, "no modification" or signature pinning; sublicense Qt under a
proprietary/conflicting store agreement; static-link Qt without §4(d)(0) relinkable materials; ship
commercial-only Qt modules in the GPL build; imply Qt endorsement; impose patent royalties on
downstream Qt recipients (GPLv3 §11–§12).

## 5. Release checklist and CI changes
- [ ] Qt version, source URL and SHA-256 of the Qt binary package pinned in CI.
- [ ] `windeployqt` run with `--qmldir`; `platforms\qwindows.dll` present; no `-static` Qt or packers.
- [ ] `dumpbin /dependents "Ferrous Studio.exe"` lists `Qt6Core.dll` etc. (not a static build).
- [ ] `THIRD-PARTY-NOTICES.md` has the Qt section; `licenses/Qt-LGPL-3.0.txt`,
      `licenses/Qt-GPL-3.0.txt`, `licenses/Qt-SOURCE.md` and third-party attributions shipped.
- [ ] About/Legal screen names Qt and links to the notices (LGPLv3 §4(c)).
- [ ] Replacement test: swap `Qt6Core.dll`/`Qt6Gui.dll` (and separately `platforms\qwindows.dll`) with
      a locally built Qt of the same minor; the app starts.
- [ ] Installer and portable zip both contain the Qt tree and licence files.
- [ ] No EULA/DRM/hash check restricts modifying or replacing Qt; no Qt logo/implied endorsement.
- [ ] No GPL-only or commercial-only Qt module in the shipped tree; trademark attribution present.

CI additions: pin Qt with `install-qt-action` (commit-pinned) or `aqtinstall` (e.g. `6.8.3`,
`win64_msvc2022_64`, module `qtsvg` only) and cache it; build the Qt UI before `Package`, then run
`windeployqt` into `dist`; add a `qt-deploy-check` that fails if `Qt6Core.dll` is missing, the exe
does not import it, `platforms\qwindows.dll` or the licence texts are missing, or `qml\QtQuick3D`,
`qml\QtQuick\Timeline` or `qml\QtQuick\VirtualKeyboard` appeared; smoke test with
`QT_QPA_PLATFORM=offscreen` and add the Qt SBOM to the artifact. `cargo deny` will not cover Qt.

## 6. Risks
- **LTS is commercial-only.** Open-source Qt gets two or three patch releases per minor; LTS patch
  streams (e.g. 6.8.x after the initial releases) are commercial [12]. Budget a yearly upgrade or a
  commercial subscription for a frozen LTS.
- **GPL-only drift.** The list changes between releases, and QML imports (Quick 3D, Timeline, Virtual
  Keyboard) pull GPL-only modules in silently. Re-audit the deployed `qml/` tree on every bump.
- **Patents.** LGPLv3/GPLv3 §11 grant a patent licence but terminate it for aggressors; §12 forbids
  conflicting patent deals. Qt commercial adds indemnity; codec patents (FFmpeg) are separate.
- **Trademark.** "Qt" is a registered trademark; follow the guidelines [15]: no logo, no product name
  containing Qt, no implied sponsorship. Attribute Qt in the notices.
- **Third-party code in Qt.** The DLLs contain FreeType, HarfBuzz, libpng, zlib, PCRE2, etc. Ship
  their notices or a durable link, not just Qt's LGPL text [13][14].
- **Channels and transitions.** MSIX/Store packages and anti-tamper wrappers can make replacement
  impractical (conflicts with LGPLv3 §4(d)(1)); and during the egui → Qt transition both stacks ship,
  so keep egui notices until it is removed and Qt's afterwards.

## Sources
1. Qt licensing/GPL-only list — <https://doc.qt.io/qt-6/licensing.html> · 2. Qt LGPLv3 — <https://doc.qt.io/qt-6/lgpl.html> · 3. Qt GPLv3 — <https://doc.qt.io/qt-6/gpl.html>
4. Qt LGPL/GPL obligations — <https://www.qt.io/development/open-source-lgpl-obligations> · 5. LGPLv3 — <https://www.gnu.org/licenses/lgpl-3.0.html> · 6. GPLv3 — <https://www.gnu.org/licenses/gpl-3.0.html>
7. FSF licence list — <https://www.gnu.org/licenses/license-list.html#LGPLv3> · 8. SPDX `LGPL-3.0-only` — <https://spdx.org/licenses/LGPL-3.0-only.html> · 9. SPDX `GPL-3.0-only` — <https://spdx.org/licenses/GPL-3.0-only.html>
10. Qt Windows deployment — <https://doc.qt.io/qt-6/windows-deployment.html> · 11. Qt GPL Exception — <https://doc.qt.io/qt-6/qt-gpl-exception-1-0.html> · 12. Qt releases/LTS — <https://doc.qt.io/qt-6/qt-releases.html>
13. Qt third-party code — <https://doc.qt.io/qt-6/licenses-used-in-qt.html> · 14. Qt SBOM — <https://doc.qt.io/qt-6/sbom.html> · 15. Qt trademark — <https://www.qt.io/trademark/>
16. Qt Quick 3D — <https://doc.qt.io/qt-6/qtquick3d-index.html> · 17. Virtual Keyboard — <https://doc.qt.io/qt-6/qtvirtualkeyboard-index.html> · 18. Qt Charts — <https://doc.qt.io/qt-6/qtcharts-index.html>
19. Qt Graphs — <https://doc.qt.io/qt-6/qtgraphs-index.html> · 20. Qt Safe Renderer — <https://doc.qt.io/QtSafeRenderer/> · 21. Boot to Qt — <https://doc.qt.io/Boot2Qt/>
