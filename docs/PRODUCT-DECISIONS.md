# Product and release decisions of record

**Date:** 2026-12-07 (owner). **Status:** binding until the evidence named in a row reopens it.
**Scope:** the Qt beta (`ui-qt/`, `ferrous_qt.exe`) and the shared engine. The egui shell is in soft
maintenance ([`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §1.3) and is not being extended to match.

These twelve close the open questions in [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §8 and
[`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §7.1/§7.4. A decision is only changed by a new entry
here that quotes the evidence for the change — not by a code comment, a mockup, or a reviewer's
preference. Every "changes" line names what it touches on disk; the installer/package/version patch
list for #3, #7 and #8 lives in the lane report because those files belong to another lane.

| # | Decision | One-line rationale |
|---|---|---|
| 1 | [Self-signed for now](#1-signing-self-signed-for-now) | No CA certificate exists, and a self-signed one still proves tamper and shows a stable publisher where trusted. |
| 2 | [Local pins only, owner-gated publishing](#2-publishing-local-pins-only) | The two-machine and packaged-soak evidence that would make a public drop honest does not exist yet. |
| 3 | [1.2.0-beta.1 at the first public drop](#3-version-and-naming-120-beta1) | The beta needs its own version so a `v*` tag cannot publish the egui build instead. |
| 4 | [TikTok via Streamlabs only](#4-tiktok-oauth-only-provider-limited) | The mockup's 6-digit flow needs a provider device-code grant we do not have. |
| 5 | [Twitch, YouTube, RTMP first](#5-services-scope-v1) | Only those have a preset and a plausible test path; everything else is RTMP. |
| 6 | [GPU-busier features gated by measurement](#6-gpu-busier-features-measure-first) | `GPU-BUDGET.md` is binding: T0 adds no engine pass, (b) must pay for itself, (c) can regress the programme. |
| 7 | [Per-user by default, opt-in vcam](#7-installer-defaults) | The normal path should not need admin; the virtual camera cannot avoid it, and recordings are user data. |
| 8 | [Updates notify-only until signed](#8-updates-notify-only) | An unsigned manifest can be swapped by anyone who can edit the release page. |
| 9 | [No telemetry, local report zip](#9-telemetry-nothing-uploaded) | The product promise is no telemetry, and a local zip still gets us evidence. |
| 10 | [Windows 10 1903+, DX12 GPU, NVENC](#10-minimum-target) | WGC capture needs 1903; the compositor needs DX12; NVENC is the only encoder with evidence. |
| 11 | [Two-machine Link plan](#11-two-machine-link) | The 3900X + 2070S is the realistic stream PC, and Turing has no AV1. |
| 12 | [One real-service ingest before any claim](#12-real-service-stream-proof) | A loopback listener accepts immediately and tests none of the service's rules. |

---

## 1. Signing: self-signed for now

**Decision.** Sign with a self-signed certificate via `tools/ferrous-sign.ps1`; the PFX/CER and their
password live outside the repository (default `D:\FerrousStudio-Pins\signing\`).

**Why.** There is no CA certificate, and shipping nothing means testers cannot distinguish a tampered
download from ours; a self-signed signature costs nothing and still gives tamper evidence plus a
stable publisher name on machines that trust it.

**Changes.**
- `tools/ferrous-sign.ps1` is the procedure (New-Cert / Sign / Verify / Trust / Untrust; `-SetupOnly`
  signs the compiled Setup; `-Thumbprint` already accepts a CA certificate, which is the whole swap).
- No signing step in CI, no certificate in the tree, no PFX in the tree (the script refuses).
- `tools/package-qt.ps1 -Sign` (opt-in, default off) signs **after** `windeployqt` and **before** the
  zip, so the zip and the Setup compiled from it embed signed binaries; the Setup itself is signed
  after ISCC with `Sign -SetupOnly`. Hashes are recomputed after signing.
- SmartScreen still warns on a clean machine; the published SHA-256 remains the tester's check.

**Does not authorise** a push, upload or release — see #2. Self-signing is a local build step, not
distribution signing.

**Reopens if:** a CA (OV/EV) certificate is acquired, or testers who cannot be asked to trust a
certificate are blocked by SmartScreen, or the beta outgrows a known-tester list.

**Proof / detail:** [`SIGNING.md`](SIGNING.md) (new), [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §4,
[`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §7.4.

---

## 2. Publishing: local pins only

**Decision.** Build, sign locally and pin locally. Nothing is pushed, tagged for release, signed for
distribution or uploaded anywhere until the two-machine Link/NVENC evidence and the packaged soak
exist, and then only with the owner's written approval of the exact file list.

**Why.** The evidence that would make a public drop honest — the 3900X + 2070S receiver/encoder pair
and a soak on the packaged build — is still owed; publishing first would turn untested paths into
claims.

**Changes.**
- `docs/archive/DOGFOOD-BUILD.md` pins are local annotated tags plus a durable copy under
  `D:\FerrousStudio-Pins\`; the tag is not pushed.
- There is **no Qt publish path** ([`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §3.3): no CI job uploads the
  Qt zip or Setup, and the only tag-driven job publishes the **egui** artifacts.
- `release/` and `dist/` stay untouched; never `git push --tags` for a Qt build.
- The gate is evidence, not a date: [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.2 (packaged
  soak) and §6.6 (two-machine and hardware rows) must be green, then §5.2 is signed by the owner.

**Reopens if:** both evidence sets exist **and** the owner approves a specific file list. Either half
alone does not.

**Proof / detail:** [`DOGFOOD-BUILD.md`](archive/DOGFOOD-BUILD.md), [`BETA-RELEASE.md`](archive/BETA-RELEASE.md)
§3.3/§8.2, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) Phase 6.

---

## 3. Version and naming: 1.2.0-beta.1

**Decision.** At the first public drop the version becomes **`1.2.0-beta.1`**. `Cargo.toml` is
changed first, then the same string is passed as `ISCC /DAppVersion=`, and the zip and Setup names
carry it. **"Preview" stays only in the installer's display name; it is never part of the product
name.**

**Why.** The workspace version is shared with the egui release and a `v*` tag publishes the egui
build; a distinct prerelease version gives the beta its own identity and its own artifacts.

**Changes.**
- `Cargo.toml:59` (`[workspace.package] version`) — the single source: `tools/package-qt.ps1:1286-1296`
  names the zip from it, `ui-qt/CMakeLists.txt:8-14` feeds it to `QGuiApplication::applicationVersion`
  (About, user agent, update comparison).
- `installer/FerrousQt.iss:31` default and `:18` comment; `:76`/`:91` display names. Add an explicit
  numeric `VersionInfoVersion=1.2.0.0` — Inno cannot derive a file version from `1.2.0-beta.1`.
- Naming: product name "Ferrous Studio"; Add/Remove display name may read
  `Ferrous Studio 1.2.0-beta.1 (Preview Build)`. The install identity (directory, Start-menu group)
  must stay distinct from the classic egui install **while both install side by side**, because Inno
  places `{autopf}\<AppName>` and deleting that folder on uninstall would take the other shell's files
  with it. Exact patch list in the lane report.
- Do **not** push `v1.2.0-beta.1`: `v*` triggers the egui `Windows build` release job.

**Two consequences to fix in code before the drop (not in this docs lane):**
1. Both update checkers parse a three-part numeric version only and reject a suffix
   (`app/src/update.rs:163-176`, `ui-qt/updatebridge.cpp:242-270`), so a `1.2.0-beta.1` build reports
   "this build's version number could not be read". They need semver precedence (or a comparable core
   version). See [`UPDATE-CHANNEL.md`](UPDATE-CHANNEL.md).
2. GitHub's `releases/latest` **excludes prereleases**, so a beta published as a prerelease is
   invisible to the JSON check; the beta channel is what the signed manifest is for (#8).

**Reopens if:** the beta must be offered through the unsigned GitHub check (then the published version
must be a plain `X.Y.Z`), or a prerelease string breaks file/version metadata somewhere the tree
depends on.

**Proof / detail:** [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §3.1, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md)
§7.2, `QT-INSTALLER.md` (removed with the Qt shell).

---

## 4. TikTok: OAuth only, provider-limited

**Decision.** Accept the Streamlabs OAuth path. There is no in-app 6-digit sign-in code, and that is
documented as a provider limit, not a bug.

**Why.** TikTok's device-code ("enter this code on the link") sign-in needs a provider-side grant on a
registered TikTok developer application; without that grant no code can be issued, so the mockup's
screen cannot be implemented from our side.

**Changes.**
- `docs/GUIDE.md` TikTok section: what works (sign in through Streamlabs in the browser; create the
  room with title, category and mature flag; Go Live / Cancel / End Live; chat dock), and what is not
  available (the 6-digit code).
- The mockup `docs/mockups/ui-tiktok.html:135` keeps its sign-in-code field as a **mockup**; it is not
  a shipped behaviour and must not be used as a spec.
- No code change: `ui-qt/tiktokbridge.cpp` is a Streamlabs-backed room API (`account =
  streamlabs-tiktok`), and the shell never sees the RTMP key.

**Reopens if:** a TikTok developer application with the device-authorisation scope is approved, or
Streamlabs changes its TikTok path in a way that removes account linking or room creation.

**Proof / detail:** [`GUIDE.md`](GUIDE.md) §8, `docs/mockups/ui-tiktok.html`, `docs/archive/OBS-PARITY.md`
(TikTok row), `ui-qt/tiktokbridge.cpp`.

---

## 5. Services scope: v1

**Decision.** Supported services for v1 are **Twitch, YouTube and custom RTMP**. TikTok is *available*
through the Streamlabs dock (#4). Everything else goes through custom RTMP and is not a claimed
integration.

**Why.** Only Twitch and YouTube have shipping presets and a plausible test path on this machine;
claiming a service we have never ingested to would be a claim without evidence (#12).

**Changes.**
- The docs and release notes name only those. `crates/ferrous-core/src/settings.rs:1165-1168` also
  carries a Facebook preset; it is a convenience URL, **not** a supported integration, and stays
  unclaimed.
- Custom RTMP/RTMPS (and the SRT/WHIP address field) remain the universal path.
- No service-specific auth, chat or bitrate validation is implied by the preset.

**Reopens if:** a 10-minute ingest with a throwaway key (#12) is recorded for another service, or a
service changes its ingest rules and the preset becomes wrong.

**Proof / detail:** [`GUIDE.md`](GUIDE.md) §7, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §2.6,
`crates/ferrous-core/src/settings.rs`.

---

## 6. GPU-busier features: measure first

**Decision.** Multiview **T0** ships: tiles sample the existing programme ring. Tier **(b)** (per-tile
compose at tile size) is built only as far as measurement justifies it, gated on `render_bench`, the
pipeline budget and the shell's `--bench` numbers. Tier **(c)** (per-scene rings) stays a design until
it is measured on the 2070S.

**Why.** `GPU-BUDGET.md` forbids adding a GPU pass without proof: T0 adds no engine work at all, (b)
adds N tile-size composes that must fit the budget, and (c) can move the programme compose by forcing
the base size.

**Changes.**
- T0 is the recommended first product tier; its blocker is the shell's programme-ring ownership and a
  QML texture item, not the engine ([`docs/archive/wip/perf/MULTIVIEW-DESIGN.md`](archive/wip/perf/MULTIVIEW-DESIGN.md)
  §4.1, §5.1).
- Tier (a) — one tile-size picture in every tile — is a measurement floor and **must not ship**.
- Tier (b) needs its own before/after: `render_bench` (`light, heavy, 4k, static, filters, encode`),
  `tools/pipeline-budget.ps1` exit 0, and the shell's `--bench` preview phase.
- Tier (c) is design-only; the number that decides it is a 2070S run, not this machine's.
- The same gate applies to any other new consumer of pictures, including the filters A/B preview
  ([`docs/archive/wip/ui-parity/FILTERS-AB.md`](archive/wip/ui-parity/FILTERS-AB.md): route A reuses the existing
  preview target; route C's read-back is forbidden).

**Reopens if:** a tier-(b) change lands under budget on the same scene with `compose`/`passes`
accounted for, or the 2070S measurement shows (c) is affordable and the owner wants scene-accurate
tiles.

**Proof / detail:** [`GPU-BUDGET.md`](GPU-BUDGET.md), [`docs/archive/wip/perf/MULTIVIEW-DESIGN.md`](archive/wip/perf/MULTIVIEW-DESIGN.md),
[`docs/archive/wip/ui-parity/FILTERS-AB.md`](archive/wip/ui-parity/FILTERS-AB.md), [`PIPELINE-BUDGET.md`](PIPELINE-BUDGET.md).

---

## 7. Installer defaults

**Decision.** Per-user install by default (no admin on the normal path); virtual-camera registration
is an **explicit opt-in** task that needs elevation; recordings are preserved on uninstall (the
recordings path is never deleted); uninstall leaves the user's profile unless `/CLEAN=1`.

**Why.** The normal path should not need an administrator; the virtual camera is a machine-wide HKLM
COM registration and cannot avoid it, so it must be chosen rather than assumed; recordings are the
user's data and no uninstaller choice may delete them.

**Changes (already true unless marked *owed*).**
- `installer/FerrousQt.iss:99-100` `PrivilegesRequired=lowest` + `PrivilegesRequiredOverridesAllowed=commandline`,
  `:84` `{autopf}` → `%LOCALAPPDATA%\Programs\...`; `/ALLUSERS` opts into Program Files.
- `installer/FerrousQt.iss:121` — the `vcam` task is currently **checked by default** (no `unchecked`
  flag). *Owed:* add `unchecked` so registration is opt-in, and keep the one-prompt elevation /
  log-only skip behaviour. The task stays hidden below Windows 11 build 22000.
- Recordings: `installer/FerrousQt.iss` never lists a recording path — the "NEVER listed here" comment
  at `:211` and the path table in `QT-INSTALLER.md` (removed with the Qt shell) §"Uninstall and user-data
  cleanup" are the contract.
- `/CLEAN=1` removes only the enumerated profile/cache/log paths (`:696`, `:840`); the default is keep.
- VC++ redist: offered only where it can actually run (all-users/interactive); a per-user install keeps
  `{app}\redist\vc_redist.x64.exe` and says so.

**Owed evidence:** the **non-elevated** clean-VM run (per-user install, one vcam prompt when the task
is ticked, log-only skip in a silent run) and the six-choice uninstall dialog accepting Cancel and
`/CLEAN=1` while recordings survive — `QT-INSTALLER.md` (removed with the Qt shell) §"What a clean VM must still
prove" items 1, 7 and 9.

**Reopens if:** the beta becomes the primary install for all users (then the default flips to
`/ALLUSERS`), or a Windows change allows a per-user virtual camera.

**Proof / detail:** `QT-INSTALLER.md`, `QT-PACKAGING.md` (removed with the Qt shell),
[`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §4.2-§4.4, `docs/KNOWN-ISSUES.md` KI-29.

---

## 8. Updates: notify-only

**Decision.** For the beta the update check is **notify-only**: it reads GitHub releases and reports.
There is no download and no install until an update manifest is signed with an Ed25519 key **separate
from the Authenticode certificate**, with the public key compiled into the binary.

**Why.** An unsigned manifest (or an unsigned download URL) can be replaced by anyone who can write the
release page, so auto-download before the signed manifest exists would turn a tamper into a remote
code execution path.

**Changes.**
- Today's behaviour stays exactly as shipped: one user-initiated request to
  `https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest`, numeric version compare, a
  link to the release page, no startup check, no polling, no download
  ([`docs/archive/wip/ui-parity/UPDATE-CHECK.md`](archive/wip/ui-parity/UPDATE-CHECK.md)).
- Offline stays an **error**, never "up to date".
- The signed path already exists in the tree but is not wired: `crates/ferrous-update-ffi` is
  `ferrous.update/1` + a detached base64 Ed25519 signature over the manifest's exact bytes, channels
  `stable < beta < nightly`, older-version replay refused, asset SHA-256 + size verified before
  anything is handed to an installer. It has no published URL and no public key in the shell.
- The rule for any future auto-download: the manifest verifies with the compiled-in key, the asset
  verifies, and the download is re-verified immediately before launch.

**Reopens if:** the signed manifest is published and its verify cases pass (wrong key refused, tampered
byte refused, older manifest refused, asset hash mismatch refused), the key is held offline and
separately from the code-signing certificate, **and** the owner accepts auto-download.

**Proof / detail:** [`UPDATE-CHANNEL.md`](UPDATE-CHANNEL.md) (new),
[`docs/archive/wip/ui-parity/UPDATE-CHECK.md`](archive/wip/ui-parity/UPDATE-CHECK.md),
`crates/ferrous-update-ffi/README.md`, [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §1.2.

---

## 9. Telemetry: nothing uploaded

**Decision.** No telemetry, no analytics, no crash upload — for the beta and planned for none. The
report-a-problem dialog writes one local diagnostics zip for the user to attach.

**Why.** "No account, no telemetry" is already the product promise, and a local zip gives us support
evidence without a collection endpoint to secure or disclose.

**Changes.**
- `ui-qt/diagnosticsbridge.cpp` has no network code at all; `ReportProblemDialog.qml` saves a zip and
  opens Explorer / the GitHub issues page.
- `docs/GUIDE.md` §13 and `PRIVACY.md` keep saying nothing is uploaded; the diagnostics copy says the
  bundle stays on this computer with known secrets stripped.
- No crash reporter, no background ping. The only outbound requests are the user-initiated update
  check (#8) and anything the user starts (Browser dock, TikTok sign-in).

**Reopens if:** the owner decides otherwise; that would need a published policy, a consent screen and a
documented endpoint first — not a beta change.

**Proof / detail:** `PRIVACY.md`, [`GUIDE.md`](GUIDE.md) §13, [`DOGFOODING.md`](archive/DOGFOODING.md) §2.15,
`ui-qt/diagnosticsbridge.cpp`, `ui-qt/ReportProblemDialog.qml`.

---

## 10. Minimum target

**Decision.** Windows 10 **1903 (build 18362) or newer**, x64. A DX12-capable GPU (with the existing
CPU compositor fallback). NVENC is the primary encoder. AMD AMF and Intel Quick Sync are supported
**as tested** — which today means "not claimed", because no AMD or Intel hardware has run this build.

**Why.** Windows Graphics Capture — the zero-copy capture path — starts at 1903; the compositor is
D3D12; and NVENC is the only encoder path with hardware evidence, so the others must not be advertised
as equivalent.

**Changes.**
- `installer/FerrousQt.iss:98` `MinVersion=10.0.17763` → `10.0.18362` (*owed*, patch list in the lane
  report). The virtual camera stays Windows 11 (build 22000) only and stays opt-in (#7).
- `docs/SUPPORTED-CONFIGURATIONS.md` (new) is the matrix of tested / claimed / untested.
- `docs/USER-GUIDE.md`'s "1809" line is corrected with the change.
- AMF/QSV keep running through the FFmpeg path; no "hardware encoder on AMD/Intel" claim appears in
  the notes until a row in the matrix has evidence.

**Reopens if:** evidence shows 1809 works without losing WGC (it does not today), or a real user needs
a lower floor for a reason we can test.

**Proof / detail:** [`SUPPORTED-CONFIGURATIONS.md`](SUPPORTED-CONFIGURATIONS.md) (new),
`crates/ferrous-capture/src/wgc.rs:1-2`, [`HARDWARE.md`](HARDWARE.md),
[`CAPTURE-GPU-MATRIX.md`](archive/CAPTURE-GPU-MATRIX.md), [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.6.

---

## 11. Two-machine Link

**Decision.** Sender on the 7950X3D + RTX 4070 Ti SUPER; receiver + encoder on the 3900X + RTX 2070
SUPER (Turing: H.264/HEVC, **no AV1**). Nothing is scheduled until the owner cables them.

**Why.** That pair is the realistic streaming topology, and Turing's lack of AV1 constrains the codec
matrix — a Link or stream that silently chooses AV1 on the sender cannot be received there.

**Changes.**
- No code change. The plan and the exact metrics to record live in
  [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.6; the row stays **UNTESTED**.
- Evidence must distinguish the shells: the **classic egui** app has run on both PCs
  ([`HARDWARE.md`](HARDWARE.md) rows), but **this Qt build** has never run on the 2070S and the
  two-machine Link hand-off for it is owed. The shared engine does not make the shell's hand-off
  tested.
- Codec expectations: H.264/HEVC on the 2070S; AV1 only on Ada (40-series) and only when the receiver
  supports it.

**Reopens if:** the machines are cabled and the §6.6 run is recorded (hand-off p95/max, decode rate,
idle-skip counters, queue depth, dropped/skipped output frames, ENCODE ms, CPU %, 2070S NVENC
session/VRAM), or the owner substitutes different hardware.

**Proof / detail:** [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.6, [`HARDWARE.md`](HARDWARE.md),
[`DOGFOODING.md`](archive/DOGFOODING.md) §3, [`SUPPORTED-CONFIGURATIONS.md`](SUPPORTED-CONFIGURATIONS.md).

---

## 12. Real-service stream proof

**Decision.** One **10-minute ingest with a throwaway key** (Twitch or YouTube) before any public claim
that streaming works. Loopback is not a substitute.

**Why.** A local listener accepts immediately and tests none of the service's authentication, bitrate,
codec, keyframe or reconnection rules — exactly what a user hits first.

**Changes.**
- The claim in release notes/README is gated on the result: `stream-proof.json` kept, plus a note or
  screenshot of the service dashboard accepting the stream
  ([`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §2.6).
- Until then the only ingest evidence is the proven loopback run
  ([`docs/archive/wip/perf/STREAM-PROBE.md`](archive/wip/perf/STREAM-PROBE.md)) and the wording says so.
- A 10-second loopback does not satisfy this; neither does a local RTMP server on another machine.

**Reopens / closes:** it is a gate, not a preference. The result changes the *claim*, not the decision.

**Proof / detail:** [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §2.6,
[`docs/archive/wip/perf/STREAM-PROBE.md`](archive/wip/perf/STREAM-PROBE.md), [`DOGFOODING.md`](archive/DOGFOODING.md) §2.2.

---

## Cross-reference: which document proves which decision

| Decision | Documents |
|---|---|
| 1 Signing | [`SIGNING.md`](SIGNING.md), [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §4, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §7.4 |
| 2 Publishing | [`DOGFOOD-BUILD.md`](archive/DOGFOOD-BUILD.md), [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §3.3/§8.2, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) Phase 6 |
| 3 Version | [`BETA-RELEASE.md`](archive/BETA-RELEASE.md) §3.1, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §7.2, `QT-INSTALLER.md` (removed with the Qt shell) |
| 4 TikTok | [`GUIDE.md`](GUIDE.md) §8, `docs/mockups/ui-tiktok.html`, `docs/archive/OBS-PARITY.md` |
| 5 Services | [`GUIDE.md`](GUIDE.md) §7, [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §2.6 |
| 6 GPU | [`GPU-BUDGET.md`](GPU-BUDGET.md), [`docs/archive/wip/perf/MULTIVIEW-DESIGN.md`](archive/wip/perf/MULTIVIEW-DESIGN.md), [`docs/archive/wip/ui-parity/FILTERS-AB.md`](archive/wip/ui-parity/FILTERS-AB.md) |
| 7 Installer | `QT-INSTALLER.md`, `QT-PACKAGING.md` (removed with the Qt shell), [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §4.2-§4.4 |
| 8 Updates | [`UPDATE-CHANNEL.md`](UPDATE-CHANNEL.md), [`docs/archive/wip/ui-parity/UPDATE-CHECK.md`](archive/wip/ui-parity/UPDATE-CHECK.md), `crates/ferrous-update-ffi/README.md` |
| 9 Telemetry | `PRIVACY.md`, [`GUIDE.md`](GUIDE.md) §13, `ui-qt/diagnosticsbridge.cpp` |
| 10 Minimum | [`SUPPORTED-CONFIGURATIONS.md`](SUPPORTED-CONFIGURATIONS.md), [`HARDWARE.md`](HARDWARE.md), [`CAPTURE-GPU-MATRIX.md`](archive/CAPTURE-GPU-MATRIX.md) |
| 11 Two-machine | [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §6.6, [`HARDWARE.md`](HARDWARE.md) |
| 12 Stream proof | [`RELEASE-CHECKLIST.md`](RELEASE-CHECKLIST.md) §2.6, [`docs/archive/wip/perf/STREAM-PROBE.md`](archive/wip/perf/STREAM-PROBE.md) |

Note on paths: the multiview, filters A/B, stream-probe and update-check documents live under
`docs/archive/wip/` in this tree. They are the authoritative designs/evidence for those rows; they are not
renamed here (another lane may promote them, and moving them would break every existing reference).

## What these decisions do not settle

Deliberately still open, and still the owner's:

- **Licence source offer** for the exact tag, Qt pin and FFmpeg build — what must be published, how the
  offer is worded and the redistribution limits are in [`RELEASE-MECHANICS.md`](RELEASE-MECHANICS.md)
  §1-2; the legal wording (and the KDDW/FFmpeg "confirm" rows) stays with the owner/counsel.
- **The publish mechanics** (host, folder, who uploads, whether a Qt release workflow exists) — the
  order, upload set and GitHub fields are in [`RELEASE-MECHANICS.md`](RELEASE-MECHANICS.md) §3; #2
  still says *not yet*, not *how*.
- **When the egui shell is retired**, which is what would let the beta take the "Ferrous Studio"
  install identity without a side-by-side collision (#3, #7) — preconditions and the migration
  coverage are in [`RELEASE-MECHANICS.md`](RELEASE-MECHANICS.md) §4.
- **Clean-VM and two-machine dates.** These are owed evidence, not schedule items (#2, #7, #11).
