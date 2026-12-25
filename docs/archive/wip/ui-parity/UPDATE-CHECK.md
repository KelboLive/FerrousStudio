# Update check (signed manifest)

**Status: implemented 2026-12-07, notify-only.** The Qt shell's **Check for updates** reads a
**signed `ferrous.update/1` manifest**, not the GitHub releases API. `ui-qt/updatebridge.{h,cpp}`
fetches the manifest and its detached Ed25519 signature, has `ferrous-update-ffi` verify the
signature over the **exact bytes** before parsing, and then reports. It is **notify-only**: no asset
is downloaded, verified as an asset, installed or launched. The download/install half, published
manifests per channel and the owner approval are the remaining items at the bottom of this file.

The egui app still uses the old unsigned GitHub releases check (`app/src/update.rs`), which is the
subject of [`docs/UPDATE-CHANNEL.md`](../../../UPDATE-CHANNEL.md) §"The old check". The Qt shell deliberately
diverges: the signed channel is the beta channel (`PRODUCT-DECISIONS.md` #8).

## Endpoint

| What | Value |
|---|---|
| Stable manifest | `https://github.com/KelboLive/FerrousStudio/releases/download/update-stable/update.json` |
| Beta manifest | `https://github.com/KelboLive/FerrousStudio/releases/download/update-beta/update.json` |
| Nightly manifest | `https://github.com/KelboLive/FerrousStudio/releases/download/update-nightly/update.json` |
| Signature | the manifest URL + `.sig` |
| Override | `FERROUS_UPDATE_MANIFEST_URL` (https only) and/or `setManifestUrl()`; `FERROUS_UPDATE_CHANNEL` = stable \| beta \| nightly |
| Client channel | release -> stable; `nightly.*` prerelease -> nightly; any other prerelease (`1.2.0-beta.1`) -> beta |
| Headers | `Accept: application/json` (manifest), `Accept: text/plain` (signature), `User-Agent: FerrousStudio/<version>` |
| Requests | two GETs per click (manifest, then signature); one 10 s timer bounds the whole check |
| Trigger | one user click in **About → Check for updates**; **no startup check, no polling** |
| Result | `idle` / `checking` / `upToDate` / `available` / `error` with a complete reason |
| Download | **none.** No asset fetch, no install, no launch, no auto-open; `openReleasePage()` hands `notes_url` to the browser |

`UpdateBridge::endpoint` exposes the manifest URL (the startup log line names it). A 404 is a normal
"this channel is not published yet" error until the `update-*` releases exist.

## Verification flow (the order matters)

1. GET the manifest body and then the `.sig` body. Neither is parsed.
2. Write both to a `QTemporaryDir`, byte-for-byte (no `QJsonDocument` round-trip, no BOM, no newline
   normalisation).
3. Call `ferrous_update_check_json(current, channel, manifestPath, sigPath, publicKeyHex)` on
   `ferrous_update_ffi.dll` (loaded lazily via `QLibrary`). The verifier:
   - parses the 64-hex key and the base64 signature;
   - verifies the signature over the raw manifest file bytes (`verify_strict`) **before** any JSON is
     parsed;
   - only then parses/validates the manifest and applies channel, semver, `min_supported` and asset
     rules.
4. The bridge cross-checks the verifier's verdict against its own semver comparison (they must agree)
   and maps the result to the UI. The manifest is never trusted before step 3 succeeds.
5. An available release shows the version, `notes_url`, and the asset's kind, size and SHA-256. The
   asset itself is not requested.

Trust root: `kUpdatePublicKeys` in `ui-qt/updatebridge.cpp` (the update key is separate from the
Authenticode certificate; `docs/SIGNING.md`). The current beta key is
`b710919c611278924220045e0f2948e5f0c89194412f2d085cf9c5351795f746`, key id `364410d52fe9f547`.
During a rotation window the array holds both keys and verification tries each in order.

## Comparison rule (semver precedence)

Qt and the verifier use the same rule. `parseVersion` in `updatebridge.cpp` accepts
`major.minor.patch` with optional `-prerelease` and `+build`:

| `a` | `b` | Result |
|---|---|---|
| `1.2.0-beta.1` | `1.2.0-beta.2` | a < b |
| `1.2.0-beta.2` | `1.2.0-beta.10` | a < b (numeric identifiers compare numerically, not as strings) |
| `1.2.0-beta` | `1.2.0-beta.1` | a < b (a shorter prerelease list is lower) |
| `1.2.0-alpha.1` | `1.2.0-beta.1` | a < b (ASCII order on alphanumeric identifiers) |
| `1.2.0-beta.10` | `1.2.0-rc.1` | a < b |
| `1.2.0-1` | `1.2.0-alpha` | a < b (numeric identifier < alphanumeric) |
| `1.2.0-beta.2` | `1.2.0` | a < b (a release outranks its prereleases) |
| `1.2.0+build.7` | `1.2.0` | equal (build metadata ignored) |
| `1.9.9` | `1.10.0` | a < b (core components are numbers) |

Malformed input stays "cannot be compared" and is never guessed: empty, `dev`, `1.2` (a missing
component), `1.2.0.1`, `1.2.0-`, `1.2.0-beta..1`, `1.2.0-beta.01` (leading zero), `1.2.0-beta_1`,
`1.2.0+`. The running version being malformed is an error before any request; a signed manifest with
a malformed version is `E_MALFORMED`.

The same table is asserted in `crates/ferrous-update-ffi/src/tests.rs`
(`prerelease_identifiers_follow_semver_precedence`) and in the bridge's
`versionPrecedenceSelfCheck()`, which runs once when `--verify` sets verify mode.

## State mapping

| Verifier reason | Bridge state | What the user sees |
|---|---|---|
| `update_available` | `available` | version, notes URL, asset kind/size/SHA-256; "This update is required." first when `mandatory`; nothing downloaded |
| `no_asset_for_this_build` | `available` | version + "no asset for this platform yet"; notes URL |
| `up_to_date` | `upToDate` | "Ferrous Studio <current> is the latest version." |
| `older_than_current` | `error` | refused explicitly: the manifest is older than this build, so it cannot roll it back |
| `channel_not_allowed` | `error` | refused explicitly: this build does not take that channel |
| bad signature / wrong key / schema / malformed | `error` | the verifier's message; never "up to date" |
| offline / DNS / timeout / HTTP | `error` | a sentence naming the host, the status or the timeout |

Every error names its cause. **Offline is an error, never `upToDate`**; the bridge has no cached
verdict to fall back to. Only `lastChecked` is persisted (`update/lastChecked`, ISO 8601; shown local
`yyyy-MM-dd HH:mm`). Evidence runs point the store at `<verify-dir>/update-settings.ini` via
`setStoragePath()`.

## Privacy

Two requests to the manifest host carry this build's version in the `User-Agent` and nothing else —
no account, machine id, settings, scene names or footage. The host sees the IP address, as with any
request. There is no startup check, so no request is made unless the user clicks **Check for
updates**.

## Non-goals (enforced in this bridge)

- **No download, asset verification, install or launch.** There is no code path for any of them; the
  bridge never calls `ferrous_update_verify_asset_json`.
- **No auto-open.** `openReleasePage()` is only called by the button, and only for a verified
  `notes_url`.
- **No startup auto-check.** The egui Settings toggle has no Qt equivalent.
- **No rich text.** `releaseNotes` is plain text (the asset summary); the dialog renders it with
  `Text.PlainText`.

## Verify hooks (offline, no network)

In `--verify` mode (`setVerifyMode(true)`), inert otherwise:

- `evaluateManifestForVerify(manifestJson, signatureBase64, publicKeyHex, clientChannel)` writes the
  given strings to temp files (manifest as UTF-8), runs the same verifier and verdict mapping with an
  explicit test key, and returns true when the result is `upToDate`/`available`. Use it for:
  valid manifest, one-byte tamper, wrong key, older version, `channel_not_allowed`, malformed JSON.
  The manifest string must be the **exact** bytes that were signed (a trailing newline counts).
- `versionPrecedenceSelfCheck()` runs the table above and logs
  `[update] version precedence self-check: PASS|FAIL`.

## Files

- `ui-qt/updatebridge.h/.cpp` — the flow, the embedded public key(s), `parseVersion` /
  `compareVersions`, the verify hooks, the `[update]` evidence lines.
- `crates/ferrous-update-ffi` — `verify::verify_files` (exact bytes first), `check::evaluate`
  (channel/version/asset rules), `tooling` (the signer, `--features tooling`), the C ABI.
- `tools/update-manifest.ps1` — New-Key / Sign / Verify for the offline key.
- `ui-qt/AboutDialog.qml` — the update copy now says what is fetched (manifest + signature), that
  the signature is verified with a key built into the app, that nothing is downloaded, and what an
  error means; the live result still shows through `state`, `latestVersion`, `releaseName`,
  `releaseNotes` (asset summary) and `releaseUrl`.
- `ui-qt/main.cpp` — constructs the bridge and logs `endpoint()` at startup.
- `ui-qt/CMakeLists.txt` — `Qt6::Network` was already linked. The dev-build `POST_BUILD` copy of
  `ferrous_update_ffi.dll` is **not** in this lane (the filters lane owns the file); the block to add
  is in the lane report. Until it lands, a dev build loads the DLL from `target\release` via the
  bridge's fallback; the packaged build gets it from the payload.

## Evidence (2026-12-07)

| Check | Result |
|---|---|
| `cargo test -p ferrous-update-ffi --features tooling` | 30 passed, 0 failed (semver table, sign/verify round-trip, one-byte tamper, wrong key, malformed manifest refused before signing) |
| `cargo clippy -p ferrous-update-ffi --all-targets --features tooling -- -D warnings` | clean; `cargo build --release -p ferrous-update-ffi` produces `ferrous_update_ffi.dll` |
| Signer, end to end | `New-Key` -> public key `b710…f746`, key id `364410d52fe9f547`, 32-byte seed with an owner-only ACL; `Sign` on a `1.2.0-beta.2` beta manifest -> verified; appending one byte -> `-9`; wrong key -> `-9`; `not json` -> `-5` and no `.sig` written |
| Verifier by direct call (the bridge's exact call) | current `1.1.6`, channel `beta`, signed `1.2.0-beta.2` -> `update_available`, asset `installer 124273163` bytes, `key_id 364410d52fe9f547`; current `1.3.0-beta.1` -> `older_than_current`, `newer:false`, no asset; one-byte tamper -> `-9` |
| Bridge compile | `ninja -C ui-qt\build CMakeFiles/ferrous_qt.dir/updatebridge.cpp.obj` under vcvars64: clean with `/W4 /WX` |
| Bridge harness (real `updatebridge.cpp.obj`, `FERROUS_UPDATE_DLL` -> `target\release`, `evaluateManifestForVerify`, no network) | valid signed beta manifest -> `state=available`, `latest=1.2.0-beta.2`, `asset_size=124273163`, asset SHA and `key_id=364410d52fe9f547`; one-byte tamper -> `error` (signature does not match); wrong key -> `error`; older `1.0.0` -> `error` ("older than this build") |
| C++ semver self-check | standalone harness calling `versionPrecedenceSelfCheck()` on the real object: exit 0 (table + malformed list pass) |
| Payload | `ferrous_update_ffi.dll` is a required manifest entry with `source: cargo`; `payload.files.iss` guards it (`PayloadManifestFileCount 53`). `check-payload-parity.ps1` currently reports the expected derived-copy drift: CMake and the two CI crate lists do not name it yet (the filters/CI lanes own those). |
| Not run here | launching `ferrous_qt` / a full `--verify` (single-instance lock; forbidden in this lane); a fresh `package-qt` run (adds ~0.5 MB; the payload audit and the lazy load are unchanged). |

## What still remains

1. Publish `update.json` + `update.json.sig` at the channel URLs; a 404 is honest until then.
2. Run the full `--verify`, and a fresh `package-qt`, on a packaged build (the verifier DLL is now a
   required payload entry).
3. Add the `ferrous_update_ffi.dll` `POST_BUILD` copy to `ui-qt/CMakeLists.txt` (filters lane) and
   `ferrous-update-ffi` to the two CI crate lists + the staged-DLL `$expected` array (CI lane);
   `check-payload-parity.ps1` fails until both land. The packaged build does not depend on the CMake
   copy.
4. Auto-download remains blocked on `PRODUCT-DECISIONS.md` #8 (owner approval) and the asset
   download/verify/install path, which does not exist.
