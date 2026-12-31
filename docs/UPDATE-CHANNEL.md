# The update check

Ferrous Studio can tell you about a new version. It never downloads or installs one. The code is in `app/src/update.rs`.

It checks once when the app starts, unless you turn that off in **Settings → General**, and whenever you choose
**Help → Check for updates…**.

## What happens

1. The app fetches two small files from this repository's releases: `update.json`, which names the newest version, and
   `update.json.sig`, its signature.
2. It checks the signature against a public key built into the app, before reading anything in the file.
3. If the version is newer, it offers to open the release page. If anything is wrong, it says so. It never says "up to
   date" when it couldn't check.

| Builds | Read from the release tagged |
|---|---|
| Normal versions, such as `1.2.0` | `update-stable` |
| Test versions, such as `1.3.0-beta.1` | `update-beta` |
| `nightly` versions | `update-nightly` |

**These releases have to exist.** Until `update-stable` is published for the first time, every check ends with "not
published yet". At start-up that only goes in the log; from the Help menu the user sees it.

## Publishing a new version

This needs the private key, so only the owner can do it. Do it after the release itself is up, because the file lists the
size and SHA-256 of the released files.

1. Make the file. This reads the sizes and hashes from the published release:

   ```powershell
   python tools/release.py update-json 1.2.0
   ```

2. Sign it, then check the result:

   ```powershell
   pwsh -File tools/update-manifest.ps1 Sign -ManifestPath update.json
   pwsh -File tools/update-manifest.ps1 Verify -ManifestPath update.json
   ```

3. Upload `update.json` and `update.json.sig` together to the release tagged `update-stable`, replacing the old ones. Mark
   that release as a pre-release, so it never shows as the latest version.

Don't edit the file after signing it. Even an added empty line breaks the signature.

## The key

- It is an Ed25519 key. The app trusts key ids `364410d52fe9f547` (original, private half lost)
  and `77be37c59bb991db` (rotation key, generated 2026-12-31); the full public keys are in
  `app/src/update.rs`. New manifests are signed with the rotation key.
- The private key is kept outside the repository, on the owner's PC. Keep two backups somewhere offline. It must never go
  into the repository, a build, or a message.
- It is separate from the certificate used to [sign the program](SIGNING.md), so losing one doesn't lose both.
- **Changing it:** release a version that trusts the old and the new key, sign with the new one from the version after
  that, and drop the old key once hardly anyone runs a version that only knows the old one.

## What it protects against

An edited file, a file signed by somebody else, and an old file played back to push you to an older version are all
refused. It can't vouch for the program you then download: compare that with `SHA256SUMS`, as described in
[SECURITY.md](../SECURITY.md).

To try the check against a file of your own, set `FERROUS_UPDATE_MANIFEST_URL` (must be `https://`) and
`FERROUS_UPDATE_CHANNEL`.

The file format is defined in [`crates/ferrous-update-ffi`](../crates/ferrous-update-ffi/README.md).
