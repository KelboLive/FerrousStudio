# Release mechanics: source offer, redistribution, publish order, egui retirement

> **Partly historical.** The Qt shell and its payload tooling were removed on 2026-12-09; commands in
> this page that name `package-qt.ps1`, `FerrousQt.iss` or `ferrous_qt.exe` refer to tag
> `qt-dogfood-2026-12-08-b2` and must not be run from this tree. The classic payload path is
> `tools/package-app.ps1` and `installer/FerrousStudio.iss`.

**Written 2026-12-07.** This closes the mechanics left open by
[`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) ("what these decisions do not settle") and is the
procedure behind [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) Phase 7/8. Nothing here is executed by
this document; it is the map for the owner's release-day run.

**This is an engineering record, not legal advice.** Every obligation below is phrased as "the licence
text says" and points at the file that carries the text. Where the tree does not prove something, the
row says **confirm** and names what would settle it. Have counsel review §1.3, §2.4 and §2.5 before
the first public drop.

**What is already decided:** the beta is self-signed and local until the evidence exists (D1, D2), the
version is `1.2.0-beta.1` (D3), and nothing is pushed, uploaded or advertised without the owner (D2).
This page assumes those; it does not reopen them. Below, **Dn** means decision #n in
[`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md).

**Licence pass 2026-12-07:** the KDDockWidgets SPDX question is settled from the upstream 2.5.1 tree
(`GPL-2.0-only OR GPL-3.0-only`), the starter-sound provenance is verified as original, the
Streamlabs derivation is attributed, and `installer/licenses/Ferrous-SOURCE.md` plus the notices
section now carry the Ferrous source offer. What is still open is marked **confirm** below and listed
in §1.5 and §2.

---

## 1. GPL-3.0-or-later source offer

### 1.1 What the licence actually is (verified in the tree)

| Claim | File checked | What it says |
|---|---|---|
| The project is GPL-3.0**-or-later** | `Cargo.toml:61` | `license = "GPL-3.0-or-later"`; every crate inherits `license.workspace = true` |
| The shipped licence text is GPLv3 | `LICENSE` | "GNU GENERAL PUBLIC LICENSE / Version 3, 29 June 2007" |
| The UI says so | `ui-qt/AboutDialog.qml:43` and `:299-322` | footer `GPL-3.0-or-later`; LICENCE section names the GPL and Qt's LGPLv3, and points at `THIRD-PARTY-NOTICES.md` |
| The installer shows the licence | `installer/FerrousQt.iss:93` | `LicenseFile=..\LICENSE` (the GPLv3 page, accepted before install) |
| The payload carries the texts | `installer/payload.manifest.json:331-359` | `THIRD-PARTY-NOTICES.md`, `LICENSE`, `licenses/COMPONENTS.md`, `licenses/Qt-LGPL-3.0.txt`, `licenses/Qt-GPL-3.0.txt` |

There are **no per-file SPDX headers** in `crates/**` or `ui-qt/**` (grep: 0 matches). The licence is
asserted at repository level (`LICENSE` + `Cargo.toml`) and in About. That is consistent with the
licence text; whether the owner wants headers is a style/robustness call, not a compliance gap —
**confirm** if it matters to counsel.

### 1.2 What must be published for this beta

A distributed binary needs the **Corresponding Source** for the exact build. That is not only
"the repo": it is the repo at the shipped commit, including the vendored patches and the build inputs.

| What | Why (licence text / where) | State in the tree | Action for the drop |
|---|---|---|---|
| Ferrous source at the exact tag and commit | GPLv3 §6: the object code must be accompanied by, or offered with, the Corresponding Source | `docs/archive/DOGFOOD-BUILD.md` shows the pin practice; no release tag exists | Tag the frozen commit, attach GitHub's source archives (or `git archive` tarball) to the release |
| `Cargo.lock` and `.cargo/` config | Build input; the lock is what makes the tree reproducible | committed | Include automatically in the tag |
| `vendor/egui/` and `vendor/egui-winit/` | Locally modified copies; MIT/Apache-2.0 (`THIRD-PARTY-NOTICES.md:30-56`), and the patches are part of *our* source | committed, with `FERROUS-PATCH.md` in each | Include in the tag; the notices already describe the patches |
| `plugins/vst3-test-gain/` | MIT OR Apache-2.0 (`plugins/vst3-test-gain/Cargo.toml`) | committed | Include in the tag (it is also shipped as a binary, see §2.3) |
| Build instructions | GPLv3 §6 wants the scripts/instructions needed to build | `CLAUDE.md` (commands), `docs/QT-CI.md` (pins and CI steps), `docs/QT-PACKAGING.md` (payload) | Point at them from the release note; they are in the tag |
| Qt 6.8.3 source | LGPLv3 §4 / GPLv3 §6: offer corresponding source for the shipped library | no step in the packaging scripts patches Qt; `licenses/Qt-SOURCE.md` in the payload and `THIRD-PARTY-NOTICES.md:75-81` carry the links and a written offer | Nothing new: ship the payload's `licenses/Qt-SOURCE.md`; **confirm** the `D:\Qt\6.8.3` install is the unmodified official package; keep the offer contact monitored |
| KDDockWidgets 2.5.1 source | KDDW is GPL (not LGPL), so its source is owed like ours | **Verified:** upstream tag `v2.5.1`, clean tree, and `CMakeCache` names that source; the staged DLL's SHA-256 equals the build and install trees (see §1.4) | Link upstream `v2.5.1`; a fresh-clone rebuild matching the same hash would close the last gap |
| FFmpeg `N-129410-g7deb6639f9` | GPLv3 §6: source for the shipped binary | `docs/FFMPEG_SOURCE.md` and the payload's `licenses/FFmpeg-SOURCE.txt`: upstream commit + BtbN build scripts + asset SHA-256 | Already published; confirm the offer wording (§2.4) |
| Qt/KDDW/FFmpeg licence **texts** | Must accompany the binary | payload `licenses/` (`installer/licenses/COMPONENTS.md` is the index) | Nothing: `tools/check-payload.ps1` fails the package if a component loses its text |

`tools/package-qt.ps1` obtains the Qt texts from the Qt install's `LICENSES/` directory or the repo
`licenses/`, and **downloads from gnu.org** as a last resort (`package-qt.ps1:440-466`). The repo has
both texts today (`licenses/GPL-3.0-only.txt`, `licenses/LGPL-3.0-only.txt`), so the release build
should never take that branch: a release build that downloads a licence file should fail, not proceed.

### 1.3 How the offer is worded

The offer is now **in the payload** but still missing from About:

- **Added 2026-12-07:** `installer/licenses/Ferrous-SOURCE.md` (repository + tag scheme, source
  archives, build instructions, what the offer covers, the three-year written offer) and a
  **Ferrous Studio source code** section at the top of `THIRD-PARTY-NOTICES.md`. The payload entry
  for the new file is on the manifest insertion list because `installer/payload.manifest.json` is
  dirty (see the lane report).
- **Still owed (other lane):** About's LICENCE block names the licence and the notices but no source
  URL or written offer (`AboutDialog.qml:299-322`). The exact replacement text is in
  `installer/licenses/Ferrous-SOURCE.md` §"Text for the About box".
- The installer still shows only `LICENSE` (the GPLv3 text); the Start-menu
  **Third-Party Notices** shortcut (`FerrousQt.iss:155`) now opens a file that names the source.

GPLv3 §6 lets the distributor convey the source with the object, or by a written offer, or by
equivalent access to the source from the same place (network). The release page can be that "same
place". The shipped text says so:

```text
Ferrous Studio is free software under the GNU General Public License, version 3 or later
(GPL-3.0-or-later). The complete corresponding source for this exact build is at
https://github.com/KelboLive/FerrousStudio/tree/<tag> ; the release page also carries the
source archives. For at least three years from the distribution date, KelboLive will provide
the complete corresponding source on request at
https://github.com/KelboLive/FerrousStudio/issues, at no more than the cost of distribution.
```

**confirm** the contact channel (the Qt offer uses the issue tracker, the `QT-LICENSING.md` draft uses
a `licensing@…` address) and the exact §6 route with counsel. Until About carries the line, a user who
only reads the dialog still cannot find the source.

### 1.4 LGPLv3 Qt, GPL KDDockWidgets, MIT/Apache wry and egui

- **Qt is LGPL-3.0-only** (`THIRD-PARTY-NOTICES.md:58-90`; `licenses/Qt-SOURCE.md`). The payload links
  it **dynamically** and ships the DLLs app-local under `{app}`; no packaging step patches them, and no
  signature, hash or allow-list check prevents replacement (`THIRD-PARTY-NOTICES.md:67-73`). Because the
  link is
  dynamic, the LGPLv3 §4(d)(0) "relink" duty does not apply; a **static** Qt build would require the
  Minimal Corresponding Source plus objects/scripts sufficient to relink (`docs/QT-LICENSING.md` §2).
  Do not static-link, pack or hash-lock Qt (`QT-LICENSING.md` §2, §3).
- **KDDockWidgets is GPL**, so it carries no relink duty, but its source is owed (row above). The
  upstream 2.5.1 tree gives the expression verbatim: the source headers carry
  `SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only` (`D:\KDDockWidgets\src\KDDockWidgets.h:7`,
  `src\Config.h:7`), `REUSE.toml` declares the same for the package, `LICENSE.txt:1-6` says "GNU
  General Public License version 2.0 ... or ... version 3.0", and `LICENSES/` contains only
  `GPL-2.0-only.txt` and `GPL-3.0-only.txt`. So it is **2.0-only or 3.0-only, not "or later"**; this
  build uses the v3 option, which is why the combined work can be conveyed under GPLv3. Ferrous's
  "or later" grant applies to Ferrous code only; the KDDW parts stay v3-only. A `GPL-2.0-only`
  choice would not combine with GPLv3, so the v3 option is not optional here.
  The DLL is evidenced as an unmodified build: SHA-256 `A77F3224…DD12` is identical in
  `D:\build\kddw\bin`, `D:\build\kddw-install\bin` and the packaged payload; `CMakeCache.txt` names
  `KDDockWidgets_SOURCE_DIR=D:/KDDockWidgets` and version 2.5.1; that tree is clean at tag `v2.5.1`.
  A fresh-clone rebuild to the same hash is the remaining proof.
- **egui and egui-winit are MIT OR Apache-2.0** (`vendor/*/LICENSE-MIT`, `LICENSE-APACHE`;
  `THIRD-PARTY-NOTICES.md:30-56`); both are compatible with GPLv3. They are vendored and patched, so
  they are part of the published source, not only a dependency.
- **wry is MIT OR Apache-2.0** upstream; it is used by `ferrous-webdock`, which is **not staged in the
  Qt payload** (`installer/licenses/COMPONENTS.md` notes this). The tree does not vendor wry, so there
  is no in-tree licence file to check; if the crate ever ships, add its notice. **confirm** when a
  payload starts including `ferrous-webdock`.

### 1.5 Confirm list for the source offer

1. A fresh-clone rebuild of KDDockWidgets `v2.5.1` to the shipped DLL hash (the SPDX expression is
   settled: `GPL-2.0-only OR GPL-3.0-only`, not "or later").
2. The source-offer contact (issue tracker vs a dedicated address) and the §6 route.
3. Whether per-file SPDX headers are wanted (none exist today).
4. The FFmpeg grant wording (§2.4).
5. The paid/legal review of §1.3 wording before publication.

---

## 2. What must NOT be redistributed

### 2.1 Microsoft WebView2 SDK and loader

- The **SDK is not in the repository**: `qt-webview-spike/.gitignore` excludes `/sdk`, and
  `git ls-files qt-webview-spike/sdk` returns nothing. The `.nupkg`, `build/`, `runtimes/`,
  `tools/` and `.signature.p7s` under it are not redistributed.
- The only Microsoft file in the payload is **`WebView2Loader.dll`**, staged and load-asserted
  (`tools/package-qt.ps1:866-872,988`). The SDK licence at `qt-webview-spike/sdk/LICENSE.txt` is
  BSD-3-Clause ("Redistribution and use in source and binary forms ... permitted provided that ..."),
  so binary redistribution is allowed **with the notice**; the payload ships
  `licenses/WebView2-LICENSE.txt` and `licenses/WebView2-NOTICE.txt`
  (`installer/payload.manifest.json:421-434`). The SDK's `NOTICE.txt` names
  <https://3rdpartysource.microsoft.com> for third-party code inside it.
- The **Evergreen runtime is not bundled**. The Qt installer only notes its absence
  (`installer/FerrousQt.iss:300`); the runtime is Microsoft's own redistributable under Microsoft's
  terms. The **egui** installer runs Microsoft's bootstrapper from `dist-redist` unchanged
  (`installer/FerrousStudio.iss:45,54`); that file is Microsoft's package, not ours to modify.
- **Do not** ship the SDK tree, the `.nupkg`, or a modified `WebView2Loader.dll`.

### 2.2 VST3 SDK

- **No Steinberg VST3 SDK is in the tree.** `crates/ferrous-vst3` contains only `src/`, `examples/`,
  `tests/` and depends on the published `vst3` crate (not vendored here; check that crate's own
  licence when reviewing); the host loads plugins the user installs, and those plugins carry their own
  licences.
- `plugins/vst3-test-gain` is a Rust crate (`Cargo.toml:` `license = "MIT OR Apache-2.0"`,
  dependency `vst3 = "0.3"`), built into the payload as a test bundle. It is **shipped on purpose**
  (`installer/payload.manifest.json:220-226`, "workspace test effect copied as a real bundle so the
  VST3 dock scans one offline"); it is not a supported plugin.
- **confirm** with counsel whether hosting/authoring against the VST3 *ABI* needs a Steinberg licence
  in this distribution. Nothing in the tree settles that; no SDK text is redistributed either way.

### 2.3 Fonts, icons, sounds

- **No font files are in the tree.** A search for `*.ttf/*.otf/*.woff*` finds none outside build
  output; the UI uses system fonts (`ui-qt/Theme.qml:35` `uiFont: "Segoe UI"`). There is no font
  licence to ship.
- `app/windows/ferrous.ico` is copied into the exe's generated `.rc` and the QML module
  (`ui-qt/CMakeLists.txt:144-154,286-292`) and `docs/icon.png` is documentation art. **Their
  provenance is not recorded in the tree** — **confirm**
  they are original work (or have a licence) before publication; there is no notice for them today.
- `assets/sounds/*.wav` are **not in the Qt payload** (`installer/payload.manifest.json` lists no
  `assets/sounds` entry), but they **are embedded in the egui app**
  (`app/src/starter_sounds.rs` `include_bytes!`), so the published 1.1.6 build redistributes them.
  **Verified 2026-12-07:** they are original — `app/src/starter_sounds.rs:1` says "synthesized for
  Ferrous Studio (no third-party audio)" and `docs/GUIDE.md:130` repeats it; the eight files are
  44.1 kHz mono 16-bit PCM, 0.4-2.5 s (checked with a RIFF header read). No third-party licence
  applies; `THIRD-PARTY-NOTICES.md` now records them under "Original Ferrous Studio assets".

### 2.4 FFmpeg: configuration, licence and compatibility

What the tree proves:

- The binary is the pinned BtbN `win64-gpl` build `N-129410-g7deb6639f9`
  (`docs/FFMPEG_SOURCE.md:6-11`; asset SHA-256 `4908ee…`).
- Its **own** configuration line, read by running the staged binary, contains
  `--enable-gpl --enable-version3` (checked 2026-12-07). `--enable-gpl` selects the GPL parts;
  `--enable-version3` selects GPLv3 rather than GPLv2. That is why the tree labels it GPLv3.
- The payload ships the GNU GPLv3 text as `licenses/ffmpeg-LICENSE.txt` and the source offer as
  `licenses/FFmpeg-SOURCE.txt` (`installer/payload.manifest.json:404-416`).
- The application never links FFmpeg: it starts `ffmpeg.exe` and writes frames to stdin
  (`THIRD-PARTY-NOTICES.md:135-137`), so the two are separate programs in one aggregate.

What that means, plainly: the app and `ffmpeg.exe` are **separate programs conveyed in one aggregate**;
the GPLv3 text permits that, and FFmpeg's own GPL terms must be met for the FFmpeg binary (licence
text + source offer). Do **not** relabel the app or extract FFmpeg's code into the app.

What is **not** proven and must be confirmed:

- Whether the BtbN build is **GPL-3.0-only** or **GPL-3.0-or-later**. The payload ships the GNU GPLv3
  document, not FFmpeg's own `LICENSE.md`/`COPYING` from the archive; the tree keeps only
  `dist/ffmpeg/LICENSE.txt` and `dist/ffmpeg/SOURCE.md` (no archive). **confirm** by extracting the
  archive's licence file and quoting the grant; `--enable-version3` selects v3, not "only".
- Whether the source links + issue-tracker channel in `licenses/FFmpeg-SOURCE.txt` satisfy GPLv3 §6
  for a binary download, or whether a three-year written offer (the form used for Qt) must be added.
  `docs/FFMPEG_SOURCE.md` currently records links and asks recipients to open an issue; it states no
  three-year offer. This is a release-owner/counsel confirmation, and the cheapest fix is to reuse the
  Qt wording.
- Whether shipping FFmpeg's `LICENSE.md` (which names the build's configure flags and the GPL-only
  libraries: x264, x265, etc.) alongside the GPLv3 text is required. Recommendation: ship both; the
  payload currently has only the GPL text.

### 2.5 TikTok / Streamlabs: a legal question, not a licence one

The tree contains a **Streamlabs desktop API client** (`crates/ferrous-tiktok/src/api.rs`) that
presents a Streamlabs *desktop client* user agent (`StreamlabsDesktop/1.17.0 Chrome/… Electron/…`,
`api.rs:10-12`) against Streamlabs' private endpoints (`api.rs:8`), and the release notes say the dock
is derived from the GPL-3.0 `StreamLabsTikTokStreamKeyGenerator` (`docs/RELEASE_NOTES.md:147`). Two
separate things follow, and neither is settled by the licence of our code:

- **Derivation/attribution — resolved 2026-12-07.** The claim is confirmed in the code, not only the
  release notes: `crates/ferrous-tiktok/src/lib.rs:9` says "Derived from
  Loukious/StreamLabsTikTokStreamKeyGenerator (GPL-3.0)" and the crate README says the same. A
  notices entry now records the project, the licence, what was derived (sign-in, room lifecycle,
  category search, chat/gift/follow feed) and that it is compiled into `ferrous_tiktok_ffi.dll`.
  Remaining **confirm**: the exact upstream SPDX expression (`GPL-3.0-only` vs `or later`) is not
  copied into the tree; either option combines with GPLv3.
- **Contract/ToS/trademark.** Presenting as the official Streamlabs client to a private API, and using
  the Streamlabs/TikTok names, is governed by those services' terms and trademark rules, not by the
  GPL. Nothing in this repository can establish permission. The owner must confirm with counsel or the
  provider before shipping the dock in a public build; if permission is absent, the fallback in the
  same code (custom RTMP with the user's own key) is unaffected.

---

## 3. Publish mechanics (owner-gated)

**Nothing here is automated and nothing may run without the owner's written approval of the exact file
list** (D2). The Qt path has no publish job: `.github/workflows/qt.yml` has `contents: read` and
publishes nothing (`docs/QT-CI.md:264-279`); its artifacts expire after 7 days.

### 3.1 Where the artifacts are

| Artifact | Written by | Location |
|---|---|---|
| Staged folder | `tools/package-qt.ps1` | `target\qt-package\FerrousStudio-Qt\` (git-ignored) |
| Portable zip | same | `target\qt-package\FerrousStudio-Qt-<version>-win64.zip` |
| Setup | `ISCC` | `target\qt-package\FerrousStudio-Qt-<version>-Setup.exe` |
| Durable pin | manual copy | `D:\FerrousStudio-Pins\<date>-dogfood\` (survives `cargo clean`) |
| CI artifact | `qt.yml` | Actions run, 7 days, not public |
| Source | `git` | the frozen commit/tag |

### 3.2 The exact upload set

1. `FerrousStudio-Qt-1.2.0-beta.1-Setup.exe`
2. `FerrousStudio-Qt-1.2.0-beta.1-win64.zip`
3. `SHA256SUMS` — lowercase hex, **two spaces**, name, for the zip, the Setup, `ferrous.exe` and
   `ffmpeg.exe` (format: `RELEASE-CHECKLIST.md` §7.3)
4. `ferrous-codesign.cer` — so a tester can opt into the publisher name (`SIGNING.md`)
5. Source: the tag's GitHub source archives (or a `-src.tar.gz` next to the binaries)
6. The release note (`docs/archive/RELEASE-NOTES-1.2.0-beta.1.md`)
7. Later, the signed update pair: `update.json` + `update.json.sig` (beta channel), after §3.4 step 9

Do **not** upload: the staged folder itself, `vc_redist.x64.exe` outside the Setup, any `.pfx`, the
PNG/QML build trail, or anything from `release/`/`dist/`.

### 3.3 GitHub release fields

- **Tag.** Do **not** use a `v*` tag: `.github/workflows/windows.yml` publishes the **egui** release on
  `refs/tags/v*` (`docs/RELEASING.md:29-30`). Use a distinct tag such as `qt-v1.2.0-beta.1`, or create
  the release manually with that tag. **confirm** the tag form with the owner: the update check strips
  only a leading `v`/`V` and parses `major.minor.patch`, so `qt-v…` is unparsable by the JSON check —
  which is acceptable for a beta that is served by the signed manifest, but must be a conscious choice.
- **Prerelease: yes.** GitHub's `/releases/latest` excludes prereleases, which is exactly the rule the
  update check relies on (`UPDATE-CHANNEL.md` "Why the current check is not a channel"). A beta must be
  marked prerelease so no stable client is ever offered it by the JSON path.
- **Name/title:** `Ferrous Studio 1.2.0-beta.1` (no "Preview" in the product name; D3).
- **Body:** the release note draft, after `BETA-SCOPE.md` reconciliation.
- **Assets:** §3.2. Never edit or replace a previous build's assets in place.
- **Attestation:** the egui build has `gh attestation verify`; the Qt package has no provenance
  attestation today. **confirm** whether to run `gh attestation create` for the Qt assets before the
  drop; if not, the hashes are the only integrity record.

### 3.4 Order that must happen in

1. **Freeze** the clean commit; record SHA and timestamp (`RELEASE-CHECKLIST.md` 0.1).
2. **Version** `1.2.0-beta.1` in `Cargo.toml` and `ISCC`, names checked (§7.1–7.2).
3. **Build and sign the payload:** `pwsh -File tools/package-qt.ps1 -Sign`, then
   `ISCC /DAppVersion=1.2.0-beta.1 installer/FerrousQt.iss`, then
   `pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly`.
4. **Verify signatures:** `pwsh -File tools/ferrous-sign.ps1 Verify` returns `RESULT=PASS` on the
   exact files.
5. **Hash:** `SHA256SUMS` over zip, Setup, exe and `ffmpeg.exe` (after signing; a signed file hashes
   differently).
6. **Tag the source** at the frozen commit and let GitHub generate the source archives (or build a
   tarball with `git archive`).
7. **Upload** the assets (§3.2) and publish the release as a **prerelease**.
8. **Sign the manifest offline** with the Ed25519 key (separate from Authenticode), containing the
   final asset sizes/SHA-256, channel `beta`, `version: 1.2.0-beta.1`, `notes_url` = the release URL
   (`UPDATE-CHANNEL.md` "Planned").
9. **Upload the manifest pair** atomically (`update.json`, `update.json.sig`).
10. **Only then advertise:** README/site/Discord, and the pinned-hash post. Not before step 4.

If any step fails, stop: a release with an unverified signature or a hash taken before signing is worse
than no release.

---

## 4. egui retirement (`app/` stops shipping)

### 4.1 What must be true first

1. **Beta scope green** — `BETA-SCOPE.md` "Definition of done", not just the feature list.
2. **Coverage for what egui still uniquely does** — check `BETA-SCOPE.md` rows marked Partial/Owed and
   `KNOWN-ISSUES.md` for the items with "use the egui build" as the workaround (multiview grid,
   templates/doctor/automation/chat rules, VST3 audio routing, HDR/10-bit, and the evidence rows).
3. **A clean-VM coexistence test** (`QT-INSTALLER.md` "What a clean VM must still prove" item 9) and
   the virtual-camera CLSID hand-off (one owner at a time).
4. **An update channel that does not publish egui.** `windows.yml` + `release.py` + `RELEASING.md` are
   the egui path; retiring means retargeting the tag rule, `release.py` (it edits `RELEASE_NOTES.md`
   and installer names) and the winget manifest to the Qt package — or deleting them.
5. **Migration proven on real profiles** (§4.3), including the layout, not only settings/scenes.
6. **Notices and vendored code updated**: remove the egui/egui-winit entries
   (`THIRD-PARTY-NOTICES.md:30-56`) and decide whether `vendor/egui*` stays for history. The source of
   every past release stays published (GPL).

### 4.2 Coexistence now, and the identity flip

Today the two shells coexist because every identity is distinct (`QT-INSTALLER.md` "Coexistence with
the classic egui app"): different `AppId`, install directory (the Qt app is `Ferrous Studio Beta`
after D3; the classic keeps `{autopf}\Ferrous Studio`), executable, Start-menu group, uninstaller and
Add/Remove entry. **Do not merge the identities while both installable**: Inno deletes its own `{app}`
folder on uninstall, so a shared folder lets one shell remove the other's files.

Once `app/` stops shipping, the Qt shell can take the `Ferrous Studio` identity. That is an installer
change (`AppName`, `DefaultDirName`, Start-menu group, and a decision about `AppId`): a new `AppId`
means the old install is not upgraded in place — the user installs Qt, the migration imports, then
uninstalls the classic app. **confirm** the sequence with the installer lane before renaming, because
the uninstaller's data cleanup and the shared `%APPDATA%\Ferrous` caveat interact (egui's uninstaller
removes the whole `%APPDATA%\Ferrous`, which includes the Qt shell's profile —
`QT-INSTALLER.md` "Shared `%APPDATA%\Ferrous` caveat").

### 4.3 Migration path for profiles and settings

`crates/ferrous-migrate-ffi` is the one-way import from the egui profile. Verified from its README and
the shell's verifies:

- **Read-only by contract**: the crate never writes, creates, renames or deletes (test snapshots the
  folder before/after). Discovery/plan runs off the GUI thread; nothing changes until Apply.
- **Settings**: field-by-field conversion against the current schema — unknown fields dropped and
  listed by path, missing fields take defaults, wrong-typed values reset and listed, `sanitize()`
  runs; a file from a newer build is refused (`-6`), never half-imported.
- **Collection**: scenes/sources with ids preserved, `next_id`/`current` repaired, unsupported kinds
  and malformed items **flagged and skipped** (never silently), warnings for duplicate ids, missing
  nested scenes and cycles.
- **Layout**: `ferrous.layout.plan/1` keyed by stable dock ids; applied transactionally by the shell
  (`4e449ae`, `docklayoutcontroller.cpp`) with the documented limits — tab order, collapsed groups,
  side bars, exact split shares, Simple mode and `custom-N` docks are not carried (`KNOWN-ISSUES.md`
  KI-08).
- **Secrets**: the plan and every report carry redacted secrets only; a test scans for every fixture
  secret (`README.md` "The plan").

Not carried by design: VST3 plugin state, TikTok/Streamlabs sign-in, the WebView2 browser profile and
caches — the Qt shell keeps its own (`BETA-NOTES.md` §2). Preset files are **shared** with the classic
app under `%APPDATA%\Ferrous Studio`, not migrated. The import is one-way; there is no Qt → egui
import. Soundboard pads are counted in the plan (`soundboard_pads`); **confirm** on a real profile
whether they are applied, because the verifies exercise settings/collection/layout, not pads.

---

## 5. Release-day checklist

Ordered; each line names the command or the doc that owns it. Nothing here is executed by this page.
A bare section number ("§7.3", "Phase 4") is in [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md).

1. **Freeze:** `git status --porcelain` empty; record branch, SHA, timestamp — `RELEASE-CHECKLIST.md` 0.1.
2. **Scope:** release note and `BETA-SCOPE.md` agree; no post-beta feature promised — 0.5, §9.1–9.3.
3. **Version:** `Cargo.toml`, `/DAppVersion`, zip/Setup names all `1.2.0-beta.1` — §7.1–7.2.
4. **Source gates:** `cargo test --workspace`, clippy `-D warnings`, fmt — Phase 1.
5. **Performance:** `pwsh -File tools/pipeline-budget.ps1` exit 0 in six scenes — §2.3.
6. **Scripted evidence:** `pwsh -File tools/package-app.ps1` (its staged-payload launch/verify is the gate) — §2.1.
7. **Soak:** 30-minute A/V on the packaged build — §6.2, `VALIDATION.md`.
8. **Payload:** `pwsh -File tools/package-app.ps1 -Sign` — Phase 3.
9. **Installer:** `ISCC /DAppVersion=1.2.0-beta.1 installer\FerrousStudio.iss` — §4.1.
10. **Sign the Setup:** `pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly`.
11. **Verify:** `pwsh -File tools/ferrous-sign.ps1 Verify` → `RESULT=PASS` — `SIGNING.md`.
12. **Hash:** `SHA256SUMS` for zip, Setup, exe, `ffmpeg.exe` — §7.3.
13. **Source:** tag the commit; confirm the archives include `vendor/egui*` and `Cargo.lock` — §1.2.
14. **Licence/source offer:** payload `licenses/` complete; the Ferrous-source line is in About/notices
    (§1.3) — Phase 8.
15. **Clean VM:** per-user install, launch, uninstall, coexistence, recordings intact — Phase 4.
16. **Upload:** assets §3.2; release marked **prerelease**; tag not `v*` — §3.3.
17. **Manifest:** write, sign offline, upload the pair; verify with `ferrous_update_check` — §3.4 8–9.
18. **Note:** publish the release note with the final hashes and URLs.
19. **Advertise only now:** and only with the owner's written approval of the file list (D2); the
    two-machine Link (D11) and real-service ingest (D12) still gate a public *claim*.
20. **Pin the build:** copy folder/zip/hashes to `D:\FerrousStudio-Pins\`, update
    `docs/archive/DOGFOOD-BUILD.md` — §3.1.

---

## Sources checked for this page

`LICENSE`, `Cargo.toml`, `THIRD-PARTY-NOTICES.md`, `installer/licenses/COMPONENTS.md`,
`installer/licenses/Ferrous-SOURCE.md`, `installer/licenses/Qt-SOURCE.md`,
`installer/licenses/FFmpeg-SOURCE.txt`, `installer/licenses/WebView2-*`,
`installer/payload.manifest.json`, `installer/FerrousQt.iss`, `installer/FerrousStudio.iss`,
`tools/package-qt.ps1`, `tools/check-payload.ps1`, `docs/FFMPEG_SOURCE.md`, `docs/QT-LICENSING.md`,
`docs/QT-CI.md`, `docs/RELEASING.md`, `docs/archive/REBUILD-PROGRESS.md`, `docs/KNOWN-ISSUES.md`,
`docs/archive/BETA-NOTES.md`, `docs/QT-INSTALLER.md`, `crates/ferrous-migrate-ffi/README.md`,
`crates/ferrous-tiktok/src/{api.rs,lib.rs,README.md}`, `plugins/vst3-test-gain/Cargo.toml`,
`ui-qt/AboutDialog.qml`, `ui-qt/Theme.qml`, `app/src/starter_sounds.rs`, `assets/sounds/*.wav`,
`vendor/*/LICENSE-*`, `vendor/*/FERROUS-PATCH.md`, `qt-webview-spike/.gitignore`,
`qt-webview-spike/sdk/LICENSE.txt`, `qt-webview-spike/sdk/NOTICE.txt`, the staged `ffmpeg.exe`
`-version` output, and the KDDockWidgets 2.5.1 tree at `D:\KDDockWidgets` (`src/*.h`, `README.md`,
`LICENSE.txt`, `REUSE.toml`) plus its build tree `D:\build\kddw` (all checked 2026-12-07).
