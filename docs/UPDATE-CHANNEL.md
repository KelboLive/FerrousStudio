# Update channel

**Written 2026-12-07**, with [`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) #8. Two halves: the
**signed manifest** the Qt shell verifies now (**notify-only**), and the **download/install** path
that is still not allowed until the remaining gates below are met.

The one rule: **auto-download waits for the signed manifest**, signed with a key separate from the
Authenticode certificate, with the public key compiled into the binary. The Qt shell now implements
the first half: it fetches the manifest and its detached Ed25519 signature, verifies the signature
over the exact bytes through `ferrous-update-ffi`, and reports. It still downloads no asset and has
no install or launch path. The egui app keeps its old unsigned GitHub release check (out of scope
here).

**Implemented 2026-12-07** (this lane):
[`tools/update-manifest.ps1`](../tools/update-manifest.ps1), the `ferrous-update-tool` bin in
`crates/ferrous-update-ffi` (`--features tooling`), and `ui-qt/updatebridge.{h,cpp}`. The key, the
endpoints, the signer command and the rotation procedure are below. What is still **not** done is
listed under "Remaining work before auto-download".

## The old check (still in the egui app)

The egui app reads the GitHub releases API; it authenticates nothing and is not the Qt channel. It is
kept here because its comparison rules and UI vocabulary are the baseline the Qt bridge moved from.
The Qt behaviour is documented with evidence cases in
[`docs/wip/ui-parity/UPDATE-CHECK.md`](wip/ui-parity/UPDATE-CHECK.md).

| Property | Value |
|---|---|
| Endpoint | `https://api.github.com/repos/KelboLive/FerrousStudio/releases/latest` (`app/src/update.rs:12`) |
| Fallback page | `https://github.com/KelboLive/FerrousStudio/releases/latest` (`app/src/update.rs:14`) |
| Request | one GET, `Accept: application/vnd.github+json`, `User-Agent: FerrousStudio/<version>`, 10 s timeout |
| Trigger | one user click in **About → Check for updates**; **no startup check, no polling** in either shell |
| Comparison | `tag_name` → strip leading `v`, parse `major.minor.patch`, compare numerically |
| Ignored | releases flagged `draft` or `prerelease` are refused with a sentence, never "up to date" |
| Result | `idle` / `checking` / `upToDate` / `available` (+ release URL) / `error` with a complete reason |
| Download | **none.** `openReleasePage()` hands the https URL to the browser; nothing is fetched, verified or installed |
| Persisted | only `update/lastChecked` (ISO 8601) |
| Privacy | the request carries the version and standard headers; GitHub sees the IP, as with any request |

Offline is an **error**, never "up to date": the bridge has no cached result to fall back to, so a user
who cannot reach GitHub is told that, not lied to.

### Why the current check is not a channel

There is no signature anywhere in the path, so it authenticates nothing: whoever can edit the GitHub
release page can change both the version and the link the app opens. It also cannot serve a beta: the
`/releases/latest` endpoint excludes prereleases, so a `1.2.0-beta.1` published as a prerelease is
invisible, and a beta published as a normal release would be offered to every stable client.

## Signed manifest (`ferrous.update/1`)

The verifier is `crates/ferrous-update-ffi` (C ABI, `include/ferrous_update.h`,
`crates/ferrous-update-ffi/README.md`). It does no network, no install and no execution; the shell
fetches, this crate decides whether the bytes are trustworthy. The Qt shell's bridge
(`ui-qt/updatebridge.{h,cpp}`) is the fetch half.

### Format and crypto

| Property | Value |
|---|---|
| Signature | detached `.sig` file: base64 (standard, padded) of the 64 raw bytes of an **Ed25519** signature (RFC 8032, pure, no prehash) |
| Covers | the manifest file's **exact bytes** as downloaded — no JSON canonicalisation, no re-serialisation |
| Public key | 64 hex characters (32 raw key bytes) **compiled into the shell**; `key_id` = first 8 bytes of SHA-256 of the key, hex, for logs |
| Verify order | signature **first** (`verify_strict`), JSON **second**; a verification problem is always an error code, never "no update" |
| Limits | manifest ≤ 1 MiB, `.sig` ≤ 4 KiB, UTF-8 without BOM |
| Schema | `{ "schema": "ferrous.update/1", "version", "channel", "published_at", "notes_url", "min_supported", "assets": [ {os, arch, kind, url, size, sha256} ] }` |
| Assets | `kind` is `installer` or `portable`; `size` 1 B-16 GiB; `sha256` 64 hex; at most 64 assets; no duplicate os+arch+kind |
| Channels | rank `stable < beta < nightly`; a client accepts a manifest at or below its own channel |
| Version rule | semver **precedence**; equal = up to date; **older is always refused** (`older_than_current`), so a replayed old manifest cannot roll a client back |
| `min_supported` | a client below it is told the update is mandatory; it never authorises a downgrade |
| Replay/freshness | no clock in the verifier: an older manifest is refused by the version rule, but a replayed **same-version** manifest cannot be distinguished from the real one (an expiry field would need a `/2` schema) |

### The key and the endpoints (2026-12-07)

| Property | Value |
|---|---|
| Algorithm | Ed25519 (RFC 8032, pure, no prehash) |
| Public key (compiled in) | `b710919c611278924220045e0f2948e5f0c89194412f2d085cf9c5351795f746` |
| Key id | `364410d52fe9f547` (first 8 bytes of SHA-256 of the raw key, hex) |
| Private key | `D:\FerrousStudio-Pins\signing\update-ed25519.key` (raw 32-byte seed, ACL: owner only) |
| Metadata | `D:\FerrousStudio-Pins\signing\update-ed25519.json` (public key, key id, creation date; no secret) |
| Compiled into | `ui-qt/updatebridge.cpp`, `kUpdatePublicKeys` |
| Relationship to Authenticode | **separate key and certificate** (`SIGNING.md`). A stolen code-signing key must not sign manifests, and vice versa. |

The key file, its ACL and the metadata are outside the repository; never commit the seed.

Endpoints are per channel, as assets of a fixed GitHub release tag. Re-upload `update.json` and
`update.json.sig` together whenever either changes; do not edit the manifest after signing.

| Channel | Manifest URL | Signature |
|---|---|---|
| `stable` | `https://github.com/KelboLive/FerrousStudio/releases/download/update-stable/update.json` | the same URL + `.sig` |
| `beta` | `https://github.com/KelboLive/FerrousStudio/releases/download/update-beta/update.json` | the same URL + `.sig` |
| `nightly` | `https://github.com/KelboLive/FerrousStudio/releases/download/update-nightly/update.json` | the same URL + `.sig` |

`FERROUS_UPDATE_MANIFEST_URL` overrides the URL (must be `https://`), and
`FERROUS_UPDATE_CHANNEL` overrides the channel (`stable`, `beta` or `nightly`). Without an override
the channel comes from the running version: a release takes `stable`, a `nightly.*` prerelease takes
`nightly`, any other prerelease (for example `1.2.0-beta.1`) takes `beta`. A stable client never
accepts a beta manifest (the verifier returns `channel_not_allowed`).

The default URLs are **configured but not published yet**: until the `update-*` releases exist, a
check reports the HTTP 404 honestly. The beta channel is real for a `1.2.0-beta.1` build; on the
current `1.1.6` dogfood build set `FERROUS_UPDATE_CHANNEL=beta` (and optionally
`FERROUS_UPDATE_MANIFEST_URL`) to exercise it.

### Signing procedure (offline key)

```powershell
# once, on the offline/owner machine
pwsh -File tools/update-manifest.ps1 New-Key

# every release, after the zip and Setup are final and their size + SHA-256 are in the manifest
pwsh -File tools/update-manifest.ps1 Sign -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json

# verify the exact bytes with the public key (metadata, key file or -PublicKey)
pwsh -File tools/update-manifest.ps1 Verify -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json
```

`Sign` writes `<manifest>.sig` (standard base64 of the 64-byte signature, no newline) and immediately
verifies it. The manifest must already be a valid `ferrous.update/1` document; the tool refuses to
sign a malformed one. **Do not edit the manifest after signing**, not even a trailing newline: the
signature covers the exact bytes on disk. The crypto is `ed25519-dalek` in
`crates/ferrous-update-ffi` (`--features tooling`); PowerShell only invokes the Rust tool and
restricts the key file's ACL. The private seed never leaves the key file (the tool prints only the
public key and key id).

### Key custody and rotation

- **Custody.** The key file is a raw 32-byte Ed25519 seed; anyone with it can sign manifests. `New-Key`
  creates it with an owner-only ACL (`icacls /inheritance:r /grant:r <user>:(R,W)`) and prints the
  public key once. Back up the seed **and** its metadata (`update-ed25519.json`) to two offline
  locations (password manager/envelope, offline disk); never put either in the repository, the
  package, the zip, a chat or a screenshot. The metadata is public, the seed is not.
- **Rotation (planned, cheap):** `kUpdatePublicKeys` in `ui-qt/updatebridge.cpp` is an array, and
  `runVerifiedCheck` tries each key in order. The safe sequence is:
  1. Generate the next key (`update-manifest.ps1 New-Key -KeyPath ...\update-ed25519-next.key`).
  2. Ship release **N** with **both** public keys compiled in; sign its manifest with the current key.
  3. After N is in testers' hands, sign release **N+1** with the **next** key (still both keys in N+1).
  4. After N+1 has shipped, remove the old key from `kUpdatePublicKeys` in release **N+2**. A client
     that skipped N+1 still accepts N+2's manifest only if it has the next key - so do not remove the
     old key until the supported floor (`min_supported`) has moved past the last release signed with
     it.
- **Compromise / revocation.** There is no CA and no CRL. Remove the burned key from
  `kUpdatePublicKeys` in the next release signed by the remaining key, publish that release, and tell
  users on older builds to update. Old manifests remain verifiable by old builds that still trust the
  burned key; the version floor is what moves them. Treat the key as burned, not "revoked".
- **Backup restore test:** generate a scratch key, sign a scratch manifest, verify on a second machine
  with only the public key. Do this before relying on the backup.

### Trust model

**What it protects against**

- A manifest edited after signing, by one byte, a whitespace change, a re-serialise, a line-ending
  change — all fail with `E_BAD_SIGNATURE`.
- A manifest signed by a different key (including anyone else's key): fails, and `key_id` would show it.
- A downgrade attack using an old but genuinely signed manifest: refused by the version rule.
- A truncated or substituted asset **once a download path exists**: `verify_asset` checks size first,
  then streams SHA-256 in 256 KiB chunks before any path is handed to an installer. The notify-only
  bridge does not call it today because it downloads no asset.
- A compromised mirror or CDN: the manifest and the asset are authenticated end to end, so the
  transport does not have to be trusted for **integrity** (still use HTTPS for privacy and availability).

**What it does not protect against**

- **Publisher identity of the exe.** This is the manifest and the download, not the executable's
  Authenticode signature. That is [`SIGNING.md`](SIGNING.md), and the two keys must stay separate: a
  stolen code-signing certificate must not let an attacker sign manifests, and vice versa.
- **Compromise of the offline Ed25519 private key.** Rotation is the only answer: ship the next public
  key in a release signed by the current key, and treat the old key as burned.
- **A same-version replay** (freshness, above). Version *downgrades* are blocked; a replay of the
  current version's manifest is not detectable without a clock or an expiry field.
- **Malicious code inside a correctly signed build.** The signature says "we published this", not "this
  is safe".
- **TLS interception, DNS poisoning or availability** — integrity survives them; the user may still be
  unable to reach the update.
- **The user's own download of the wrong file.** The check only ever opens a page today; when download
  lands, the shell must verify before launch, not trust what is on disk.

### Channels

| Channel | Who takes it | Where it is published |
|---|---|---|
| `stable` | a stable client: stable manifests only | a stable HTTPS URL per channel |
| `beta` | a beta client (`1.2.0-beta.1`): **stable + beta** | separate manifest, same key |
| `nightly` | internal builds | not for the beta |

Publishing rules that follow from the schema:

1. Manifests are **per channel**, not one file with a flag: a stable client must never even see a beta
   manifest.
2. Publish the pair together (`update.json` + `update.json.sig`) under the channel's fixed tag;
   re-upload both whenever either changes. GitHub cannot replace two assets atomically, so a client
   that catches a half-published pair gets a signature error (safe), never "up to date".
3. Compute asset `size` and `sha256` **after** the zip and installer are final, then write the
   manifest, then sign those exact bytes offline, then upload. Do not touch the manifest afterwards.
4. The private key stays off the CI runner and off the shell. Signing is a manual offline step.

### The shell side (implemented, notify-only)

`ui-qt/updatebridge.cpp` performs exactly this order:

1. Pick the channel (version-derived or `FERROUS_UPDATE_CHANNEL`) and the manifest URL
   (`FERROUS_UPDATE_MANIFEST_URL`, `setManifestUrl()`, or the channel default).
2. GET the manifest, then GET `<manifest>.sig`. Both bodies are written to a temporary folder
   **byte-for-byte**; the bridge never parses or re-serialises the manifest.
3. Call `ferrous_update_check_json(current, channel, manifestPath, sigPath, publicKeyHex)` on
   `ferrous_update_ffi.dll`. The verifier checks the signature over those exact bytes **first** and
   parses the JSON **second**; a bad signature is an error code, never "no update".
4. The bridge checks that its own semver comparison agrees with the verifier's verdict, then maps the
   verified result: `update_available` -> available, `up_to_date` -> up to date,
   `no_asset_for_this_build` -> available with a "no asset for this platform" note,
   `older_than_current` / `channel_not_allowed` -> error (never "up to date"), any verification or
   network problem -> error.
5. For an available release the UI shows the version, the notes URL, and the asset's **kind, size and
   SHA-256**. It does not fetch the asset.

**Notify-only is enforced in this bridge.** There is no asset download, no `verify_asset_json` call,
no install, no process launch and no auto-open. The only follow-up is `openReleasePage()`, which
hands the verified manifest's `notes_url` to the browser. Adding a download needs a new code path,
the consent UI, asset verification and the owner's written approval (decision #8) - it does not exist
today.

## What "signed channel ready" means

All of these, not most:

- [x] Ed25519 key generated; **separate** from the Authenticode certificate; private seed outside the
      repository with an owner-only ACL. The key is not yet in an HSM/offline machine: it lives on
      this build machine and must be backed up and moved offline before publication.
- [x] Public key compiled into the shell (hex, 64 chars); `key_id` in the `[update] manifest` log line.
- [x] The bridge verifies the signature over the exact bytes, before parsing, and refuses an older
      manifest, a disallowed channel, a tampered byte and a wrong key.
- [ ] Manifest published per channel behind a stable HTTPS URL; the pair uploaded together. The URLs
      are configured, no `update-*` release exists yet.
- [x] `ferrous_update_ffi.dll` is a required payload entry (`installer/payload.manifest.json`,
      `source: cargo`); `package-qt` stages it and `installer/payload.files.iss` guards it. The dev
      build also loads it from `target\release` until the CMake `POST_BUILD` copy lands (filters
      lane).
- [ ] The full `--verify` run on a packaged build (this lane compiled the bridge and drove it
      directly through `evaluateManifestForVerify`, without launching `ferrous_qt`).
- [ ] A rotation rehearsal: two keys accepted, a manifest signed by the next key, the old key removed.
- [ ] Owner accepts **download/install** in writing - the gate in `PRODUCT-DECISIONS.md` #8. The
      notify-only half does not need that approval; auto-download does.

## Remaining work before auto-download

1. **Re-run `package-qt`** to produce a payload that now contains `ferrous_update_ffi.dll` (the
   manifest/guard change is in; the derived CMake and CI lists still need the follow-ups named by
   `check-payload-parity.ps1`).
2. **Publish the manifests** per channel (this doc's URLs), with the pair uploaded together.
3. **Back up the key offline** and decide the next key; rehearse rotation.
4. **Add the download path**: explicit consent, `ferrous_update_verify_asset_json` before anything is
   handed to an installer, re-verify before launch, delete on any failure.
5. **Freshness**: a replayed *same-version* manifest is not detectable without an expiry/sequence
   field (a `/2` schema). Older manifests are already refused.
6. **Owner approval** for auto-download (decision #8) and the publication gates in
   `PRODUCT-DECISIONS.md` #2.

## Version parsing (fixed in the Qt shell)

The Qt bridge now parses full semver precedence: `1.2.0-beta.1` is a valid running version and is
classified as a beta client; `1.2.0-beta.1 < 1.2.0-beta.2 < 1.2.0`, numeric identifiers compare
numerically (`beta.2 < beta.10`), a shorter prerelease list is lower (`beta < beta.1`), a numeric
identifier is lower than an alphanumeric one, and build metadata is ignored. Genuinely malformed
input (`1.2.0-`, `1.2.0-beta..1`, `1.2.0-beta.01`, `1.2`, `dev`) stays "cannot be compared" and is
never guessed. The exact table, and the same rule in the verifier, are in
[`docs/wip/ui-parity/UPDATE-CHECK.md`](wip/ui-parity/UPDATE-CHECK.md).

The egui app (`app/src/update.rs`) still uses the old three-part numeric parse; it is in soft
maintenance and not this channel. Second consequence, already noted above: a beta published as a
GitHub **prerelease** is invisible to `/releases/latest`, which is why the signed manifest is the
beta channel.
