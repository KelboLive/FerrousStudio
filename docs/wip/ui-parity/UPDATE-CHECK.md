# Update check (egui → Qt parity)

The Qt shell ports the egui app's **GitHub release check** (`app/src/update.rs`) to
`ui-qt/updatebridge.{h,cpp}` and surfaces it in `AboutDialog.qml`. It is the same
check the shipped shell ships: one request, a numeric version compare, and a
"Get <version>" link that opens the release page.

## Endpoint

| What | Value | Source |
|---|---|---|
| Latest release | `https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest` | `app/src/update.rs:12` |
| Fallback page | `https://github.com/KelboLive/FerrousStudio/releases/latest` | `app/src/update.rs:14` |
| Headers | `Accept: application/vnd.github+json`, `User-Agent: FerrousStudio/<version>` | `app/src/update.rs:109-117` |
| Timeout | 10 s overall (single-shot timer aborts the reply) | `app/src/update.rs:105-107` |

`UpdateBridge::endpoint` exposes the URL so the About dialog and the startup log
line name the same constant. One user click sends one request; there is no
startup check and no polling.

## Comparison rule (taken from `app/src/update.rs`)

1. `tag_name` is trimmed and every leading `v`/`V` removed.
2. It is parsed as `major.minor.patch`, compared **numerically** (`1.10.0` is
   newer than `1.9.9`). A missing patch reads as `0` (`v2.0` = `2.0.0`); a
   fourth component or a suffix makes it unparsable (`1.0.1-beta` is not a
   comparable version).
3. This build's version is `QGuiApplication::applicationVersion()`, which
   `main.cpp` sets from `FERROUS_APP_VERSION`; CMake reads that from the
   workspace `Cargo.toml` (`CMakeLists.txt:8-14`), so it is the same value the
   egui app compiles in as `CARGO_PKG_VERSION`.
4. **Drafts and prereleases are ignored** — exactly the guard in
   `app/src/update.rs:129-141`. `parse_latest()` refuses a release whose
   `draft` or `prerelease` flag is true; the Qt bridge reports that as an error
   ("GitHub's latest release is marked draft or pre-release, which this check
   ignores") rather than advertising it or claiming "up to date". The
   `/releases/latest` endpoint normally excludes both, so the branch is
   defensive.
5. Unparsable current version: `app/src/update.rs:125` says "this build's
   version number could not be read". A `dev` build (the fallback when
   `FERROUS_APP_VERSION` is missing) takes the same error without sending a
   request, because no answer could be compared.

## State model

| State | Meaning | `reason` |
|---|---|---|
| `idle` | No check in this session | empty |
| `checking` | One request in flight; the button is disabled (`canCheck` false) | empty; the status line says "Checking GitHub…" |
| `upToDate` | Latest published version ≤ this build | empty |
| `available` | Latest published version > this build; `releaseUrl` set | empty |
| `error` | The check could not produce a result | a complete sentence |

Every error names its cause: offline/DNS, connection or proxy failure, the 10 s
timeout, the HTTP status, GitHub's rate limit (`403`/`429` with
`X-RateLimit-Remaining: 0`), a body that is not JSON, a missing `tag_name`, or an
unparsable version. **Offline is an error, never `upToDate`** — the bridge has
no cached result to fall back to.

Only `lastChecked` is persisted (QSettings key `update/lastChecked`, ISO 8601;
shown as local `yyyy-MM-dd HH:mm`). Evidence runs point the store at
`<verify-dir>/update-settings.ini` via `setStoragePath()`.

## Privacy

The request is the one `PRIVACY.md` already documents: it carries this build's
version and nothing else — no account, machine id, settings, scene names or
footage. GitHub receives the IP address, as with any web request. The Qt shell
has no startup check, so no request is made unless the user clicks **Check for
updates** in About.

## Non-goals

- **No download, verification or install.** The bridge only reads the JSON and
  `openReleasePage()` hands `html_url` (https only) to
  `QDesktopServices::openUrl`. This matters for parity: the egui app's "Get
  <version>" button is the same navigate-only behaviour.
- **No startup auto-check** (the egui Settings toggle has no Qt equivalent yet).
- **The signed-manifest FFI is not wired.** `crates/ferrous-update-ffi` is the
  future staged channel; it has no published manifest URL or public key, so
  there is nothing to verify against (`docs/BETA-RELEASE.md:65`). Using it would
  mean inventing an endpoint and a trust root, so the GitHub check is the parity
  behaviour.
- Release notes are shown as **clipped plain text** (600 chars); the egui app
  shows only the version, so this is additive and must never become rich-text
  rendering.

## Files

- `ui-qt/updatebridge.h/.cpp` — `UpdateBridge` (`state`, `checking`,
  `currentVersion`, `latestVersion`, `releaseName`, `releaseNotes`,
  `releaseUrl`, `lastChecked`, `reason`, `canCheck`, `canOpenRelease`,
  `endpoint`; `checkNow()`, `openReleasePage()`).
- `ui-qt/AboutDialog.qml` — status line, latest-release row, release name/notes,
  **Check for updates** in the footer, **Open release page** when a release is
  available, `Accessible.announce()` on completion.
- `ui-qt/main.cpp` — constructs `UpdateBridge` beside the other bridges and
  exposes it as the `updateBridge` context property; logs endpoint/version once.
- `ui-qt/CMakeLists.txt` — `Qt6::Network` was **not** linked before; it is added
  here (`find_package` component + `target_link_libraries`). No other new
  dependency.

## Evidence

All cases end with an `[update] <state> | current: … | latest: … | reason: …`
line (run with `QT_ASSUME_STDERR_HAS_CONSOLE=1` if the console is not attached).

1. **Online, current build is newest** (today: `1.1.6`):
   About → **Check for updates**. Expect `state=upToDate`, the status line
   "Ferrous Studio 1.1.6 is the latest version.", and `lastChecked` set.
2. **Online, newer release exists**: publish/point at a release whose tag is
   numerically greater than the installed version. Expect `state=available`,
   the release name and clipped notes, and an enabled **Open release page**
   (opens the browser; nothing is downloaded).
3. **Offline**: disable the adapter (or block `api.github.com`). Expect
   `state=error` with "Offline: github.com could not be reached (…)" and the
   last-checked time updated. It must **not** say "up to date".
4. **HTTP / rate limit**: a proxy answering `403` with
   `X-RateLimit-Remaining: 0` must show the rate-limit sentence; any other
   status shows `GitHub answered HTTP <code>`. GitHub's limit is 60 requests
   per hour per IP, so this case is easiest through a local proxy rather than by
   exhausting the real limit.
5. **Malformed JSON / unparsable version / draft-or-prerelease**: the
   `--verify` fixture hook runs a document through the same parse/compare with
   no network:
   `updateBridge.evaluateForVerify(<json>)` (inert unless `setVerifyMode(true)`).
   Fixtures: `{"tag_name":"v99.0.0","html_url":"https://example.test","draft":false,"prerelease":false}`
   → `available`; `{"tag_name":"v1.0.1-beta",…}` → `error`; `not json` → `error`;
   `{"tag_name":"v99.0.0","draft":true}` → `error` (ignored).
6. **No startup traffic**: launch, wait, open About without clicking — no
   `[update]` line and no request.

## Verification status

`D:\Qt\6.8.3\msvc2022_64\bin\qmlformat.exe ui-qt\AboutDialog.qml` exits 0.
The C++ build/full `--verify` run is the main session's gate (this lane does not
build or run `ferrous_qt`). `Main.qml`, `tools/package-qt.ps1` and all Rust
crates are untouched; `UpdateBridge` is visible to QML through the existing
root-context property mechanism, so no new `Main.qml` binding is required.
