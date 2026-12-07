# ferrous-update-ffi

Release integrity for the updater: a **signed update manifest** and a **downloaded-asset verifier**. C ABI
(`cdylib` + `staticlib` + `rlib`), header `include/ferrous_update.h`.

The shell downloads; this crate decides whether the bytes are trustworthy. It deliberately does **none** of:

- **network**: no HTTP client, no sockets. The shell fetches the manifest, the `.sig` and the asset;
- **execution**: it never runs, loads or opens anything it verified;
- **install**: no extraction, no copying, no registry or file writes (a test snapshots the folder around every call).

It builds and tests on Linux (no `ferrous-core`, no Windows API). Dependencies: `ed25519-dalek` 3, `sha2`, `semver`,
`base64`, `serde`, `serde_json`, `log`; `getrandom` only for the `tooling` feature (the offline signer's seed
generation), never in the shipped verifier DLL.

## Exports

| function | result |
| --- | --- |
| `ferrous_update_abi_version()` | `0x10000` |
| `ferrous_update_version_string()` | static string |
| `ferrous_update_last_error()` | thread-local message; **not** cleared by success |
| `ferrous_update_string_free(s)` | frees any string this library returned |
| `ferrous_update_manifest_example_json(&out)` | a documented example (valid manifest text, **placeholder** signature and key) |
| `ferrous_update_verify_manifest_json(manifest_path, signature_path, public_key_hex, &out)` | `{ "valid": true, "key_id", "manifest_sha256", "manifest": {...} }` or an error code |
| `ferrous_update_check_json(current_version, channel, manifest_path, signature_path, public_key_hex, &out)` | `{ available, reason, version, asset, ... }` for this build's OS and architecture |
| `ferrous_update_check_for_json(..., os, arch, kind, &out)` | the same for an explicit target (null/empty = default); used by tests and by a shell that knows its install kind |
| `ferrous_update_verify_asset_json(path, expected_sha256, expected_size, &out)` | `{ "ok": true, "actual_sha256", "actual_size" }` or a mismatch code |

Error codes (negative; the reason is in `ferrous_update_last_error()`; `*out` is null on failure):

| code | name | meaning |
| --- | --- | --- |
| `-1` | `E_INVALID` | null/empty/non-UTF-8 argument, unknown channel, `current_version` not semver, bad expected hash, a folder where a file was expected |
| `-2` | `E_NOT_FOUND` | the manifest, signature or asset file does not exist |
| `-4` | `E_IO` | a file could not be read |
| `-5` | `E_MALFORMED` | **signature verified**, but the manifest is not UTF-8 JSON in the `ferrous.update/1` shape (the message names the field) |
| `-6` | `E_SCHEMA` | **signature verified**, but `schema` is not `ferrous.update/1` |
| `-7` | `E_TOO_LARGE` | manifest over 1 MiB, or signature file over 4 KiB |
| `-8` | `E_PANIC` | a panic was caught at the boundary |
| `-9` | `E_BAD_SIGNATURE` | the signature does not verify over the manifest bytes with this key |
| `-10` | `E_SIGNATURE_FORMAT` | the `.sig` is not base64 of 64 bytes |
| `-11` | `E_KEY_LENGTH` | the public key is not 64 hex characters |
| `-12` | `E_KEY_FORMAT` | right length but not hex, or not a valid Ed25519 key |
| `-13` | `E_HASH_MISMATCH` | the asset's SHA-256 is not the expected one (both values are in the message) |
| `-14` | `E_SIZE_MISMATCH` | the asset's size is not the expected one |

A verification problem is **always an error code, never "no update"**: `check_json` returns `available: false`
only for a verified manifest.

## Manifest: `ferrous.update/1`

```json
{
  "schema": "ferrous.update/1",
  "version": "1.2.0",
  "channel": "stable",
  "published_at": "2026-12-03T18:30:00Z",
  "notes_url": "https://example.invalid/ferrous-studio/releases/1.2.0",
  "min_supported": "1.0.0",
  "assets": [
    { "os": "windows", "arch": "x86_64", "kind": "installer",
      "url": "https://example.invalid/ferrous-studio/FerrousStudio-1.2.0-Setup.exe",
      "size": 123456789,
      "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }
  ]
}
```

(`ferrous_update_manifest_example_json` returns the complete example, with a second asset.) Every field is required.
Unknown fields are **ignored** (a later release may add some; the signature already covers them).

| field | rule |
| --- | --- |
| `schema` | exactly `ferrous.update/1`; any other string is `E_SCHEMA` (checked before the other fields, so a `/2` document of a different shape is "unsupported schema", not "malformed") |
| `version` | a semantic version (`1.2.0`, `1.3.0-rc.1`); a **stable** release cannot be a pre-release |
| `channel` | `stable`, `beta` or `nightly` |
| `published_at` | ISO-8601 UTC, `YYYY-MM-DDTHH:MM:SS[.fraction]Z`, a real calendar date |
| `notes_url` | an `https://` URL, at most 2048 characters, no spaces |
| `min_supported` | a semantic version no newer than `version` |
| `assets[]` | at most 64; `os`/`arch` 1-32 chars of `a-z 0-9 _ -` (`windows`, `x86_64`, `aarch64`...); `kind` `installer` or `portable`; `url` `https://`; `size` a whole number of bytes, 1 to 16 GiB; `sha256` 64 hex characters (either case; reported lowercase); no two assets share os + arch + kind |

## Signature format and what it covers

The signature is a **detached** `.sig` file: **base64 (standard alphabet, padded) of the 64 raw bytes of an Ed25519
signature** (RFC 8032, pure Ed25519, no prehash). ASCII whitespace anywhere in the file is ignored, so wrapped `base64`
output and a trailing newline are fine. The public key is **64 hex characters** (the 32 raw key bytes); `key_id` in the
results is the first 8 bytes of SHA-256 of those 32 bytes, as hex, so logs can say which key signed.

**The signature covers the raw bytes of the manifest file exactly as downloaded.** There is **no JSON
canonicalisation**: whitespace, key order, escapes, line endings and a trailing newline are all part of what was signed.
The crate verifies those bytes **first** (`verify_strict`: it also rejects small-order keys and non-canonical signatures)
and parses the JSON **second**, and the parsed value is never serialised back. So if anything between the download and the
check re-serialises, pretty-prints, re-encodes or "normalises" the manifest, verification **fails**; it is never repaired.
Tests flip every bit of every byte, re-serialise the same document, and rewrite the file after signing: all fail with
`E_BAD_SIGNATURE`. Manifests must be UTF-8 without a BOM (the BOM is signed, then rejected as not JSON).

## Signing procedure (offline key)

Keep the private key off the CI runner's disk and off the shell; sign only after the zip and installer are final
(their sizes and hashes go into the manifest first).

**With the repository's tool** (recommended; it uses this crate's verifier and ed25519-dalek, so the
two cannot drift):

```powershell
# once: creates D:\FerrousStudio-Pins\signing\update-ed25519.key (raw 32-byte seed) + metadata,
# restricts the key ACL to the current user, prints the public key hex and key id.
pwsh -File tools/update-manifest.ps1 New-Key

# every release: signs the manifest's exact bytes -> update.json.sig, then verifies it.
pwsh -File tools/update-manifest.ps1 Sign -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json
pwsh -File tools/update-manifest.ps1 Verify -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json
```

The tool is the `ferrous-update-tool` bin in this crate, built with `--features tooling` (the feature
adds `getrandom` for seed generation and the `tooling` module; it is not compiled into the shipped
verifier DLL). `Sign` refuses a malformed manifest and never rewrites the manifest; edit it only
before signing. PowerShell is only the wrapper: no key or signature is handled by PowerShell.

**With OpenSSL 3** (a test runs exactly this and verifies the result with this crate):

```sh
# once, on the offline machine
openssl genpkey -algorithm ed25519 -out update-signing.pem
openssl pkey -in update-signing.pem -pubout -outform DER | tail -c 32 | od -An -tx1 -v | tr -d ' \n'   # the 64-hex public key (xxd -p -c 64 also works)

# every release: sign the manifest file's exact bytes
openssl pkeyutl -sign -rawin -inkey update-signing.pem -in update.json | base64 -w0 > update.json.sig
```

(On macOS `base64 -i -`; on Windows `certutil`/PowerShell `[Convert]::ToBase64String`. Any wrapping is accepted.)
Do not edit `update.json` after signing, not even a final newline. Publish `update.json` and `update.json.sig` together.

**With a small Rust signer** (`ed25519-dalek` 3):

```rust
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
let key = SigningKey::from_bytes(&seed);               // 32-byte seed from the offline key store
let bytes = std::fs::read("update.json")?;              // the exact bytes that will be published
let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(&bytes).to_bytes());
std::fs::write("update.json.sig", sig)?;
println!("{}", key.verifying_key().to_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>());
```

## Version, channel and `min_supported` rules (`check_json`)

1. **Verify first.** No rule runs unless the signature verified.
2. **Channel.** Channels rank `stable < beta < nightly`. A client accepts a manifest whose channel ranks **at or below its
   own**: a *stable* client takes only `stable` (it never takes `beta`), a *beta* client takes `stable` and `beta`, a
   *nightly* client takes all. Otherwise `available: false`, `reason: "channel_not_allowed"`.
3. **Version** is compared by semver *precedence* (build metadata ignored; `1.3.0-beta.1 < 1.3.0`, so a beta user is
   offered the final release). Newer: an update. Equal: `up_to_date`. **Older: `older_than_current`, always refused**, so
   replaying an old signed manifest cannot roll a client back.
4. **`min_supported`** is the oldest client version the release still supports. A client **below** it gets
   `supported: false` and `mandatory: true`; a client **exactly at** it is supported and the update is optional.
   `min_supported` never authorises a downgrade (the brief asked for a rule for "older unless `min_supported` allows it";
   with `min_supported <= version` no consistent downgrade exception exists, so the rule is conservative: **never**. A
   deliberate rollback is a *new, newer* version number that contains the old code).
5. **Asset.** The asset for the OS and architecture (`std::env::consts` of this build for `check_json`; explicit for
   `check_for_json`), of the requested `kind`, or with none requested the **installer, else portable**. None found:
   `available: false`, `reason: "no_asset_for_this_build"`, `newer: true`: **a normal result**, not an error.

Reasons: `update_available`, `up_to_date`, `older_than_current`, `channel_not_allowed`, `no_asset_for_this_build`.
The result also carries `version`, `current_version`, `channel`, `client_channel`, `newer`, `mandatory`, `supported`,
`min_supported`, `asset` (`{os, arch, kind, url, size, sha256}` or null), `notes_url`, `published_at`, `key_id`,
`manifest_sha256` and `target`. Same inputs, same bytes (no clock is read).

## Asset verification (streaming)

`verify_asset_json(path, expected_sha256, expected_size)` checks the **size first**, from the file's length, so a truncated
download is rejected without reading it; then streams the file through SHA-256 in **256 KiB chunks** (memory use does not
depend on the file size; a 300 MB file is tested), reading at most one byte past the expected size so a file that grows
during the check cannot run away. The comparison is of the lowercase hex digest; the expected value may be either case.

## Qt / packaging recipe

1. **CI**: build, run `tools/package-qt.ps1` and (as today) sign the exe/installer. When the zip and installer are **final**,
   compute each asset's size and SHA-256, write `update.json`, sign **those exact bytes** offline (above), and publish
   `update.json` + `update.json.sig` (and the assets) together, per channel.
2. **Shell**: download `update.json` and `update.json.sig` (and nothing else yet). Call `check_json(current, channel,
   manifest, sig, EMBEDDED_PUBLIC_KEY_HEX)`. Show `notes_url`; if `mandatory`, say so.
3. On consent, download `asset.url` to a temp file the shell owns, then `verify_asset_json(file, asset.sha256, asset.size)`.
   **Only a path that returned `ok: true` is handed to the installer**; on any error, delete the download and report
   `ferrous_update_last_error()`. Re-verify immediately before launching if the file sat on disk.
4. The public key is compiled into the shell (and optionally a second, next key during rotation: try each; `key_id` says
   which one matched).

## What the release pipeline still needs

- **Key management**: generating and storing the offline Ed25519 key (HSM or an offline machine), backup, a rotation plan
  (ship the next public key in a release signed by the current key), and a revocation story.
- **Manifest publication**: hosting `update.json` and `update.json.sig` per channel on a stable HTTPS URL, atomically
  (upload the pair, then flip), with caching that cannot serve a signature for a different manifest.
- **Freshness**: this crate has no clock; a replayed *older* manifest is refused by the version rule, but a replayed
  *same-version* manifest cannot be told from the real one. An expiry field would need a schema change (`/2`).
- Code-signing of the installer remains a separate step; this adds integrity of the manifest and the download, not
  publisher identity of the executable.

## Header

```
cd crates/ferrous-update-ffi
cbindgen --config cbindgen.toml --crate ferrous-update-ffi --output include/ferrous_update.h
```

`tests/header.rs` (unix) compiles `smoke.c` as C11 and `smoke.cpp` as C++17 with `-Wall -Wextra -Wpedantic -Werror` and
runs them; `tests/header/check.bat` does the same with MSVC.

## Tests

```
cargo test -p ferrous-update-ffi
cargo test -p ferrous-update-ffi --features tooling
cargo clippy -p ferrous-update-ffi --all-targets --features tooling -- -D warnings
cargo fmt -p ferrous-update-ffi -- --check
crates\ferrous-update-ffi\tests\header\check.bat
```

The tests generate Ed25519 keypairs (the seed is SHA-256 of a label, so runs are reproducible), sign fixture manifests,
and cover every case the rules above describe, plus an interop test against `openssl` (skipped when OpenSSL 3 is absent).
