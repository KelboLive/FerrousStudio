# The update check

Ferrous Studio can tell you about a new version. When the signed file names a download for your kind of copy, it can also
download and install it after you click **Update now**. 1.3.2 is the first version that can install. The code is in `app/src/update.rs`.

It checks once when the app starts, unless you turn that off in **Settings → General**, and whenever you choose
**Help → Check for updates…**.

## What happens

1. The app fetches two small files from this repository's releases: `update.json`, which names the newest version, and
   `update.json.sig`, its signature.
2. It checks the signature against a public key built into the app, before reading anything in the file.
3. If the version is newer and the file names an installer or portable zip for this build, the message offers
   **Update now**. Otherwise it only offers to open the release page. If anything is wrong, it says so. It never says "up
   to date" when it couldn't check.
4. **Update now** refuses while a stream, a recording or the replay buffer runs, because installing closes the app.
   Otherwise it downloads the file to a temporary folder and checks its size and SHA-256
   (`ferrous_update_verify_asset_json`).
5. It starts a hidden PowerShell helper and closes the app. The helper waits for the app to exit, then:
   - **installed copy:** checks the SHA-256 again, runs the installer silently (Windows asks for administrator rights), and
     opens the new version;
   - **portable copy:** copies the new files over the old ones and opens the new version.

   If that fails, or the user says no to Windows, the old version opens again and the reason is added to `update.log` in
   the settings folder.

The helper is the only program the app lets outlive it (`spawn_outlives_us` in `app/src/job.rs`); everything else it
starts is ended with it. The app can't run the installer itself: a plain child process can't be given administrator rights,
and the installer can't replace a program that is waiting for it.

| Builds | Read from the release tagged |
|---|---|
| Normal versions, such as `1.2.0` | `update-stable` |
| Test versions, such as `1.3.0-beta.1` | `update-beta` |
| `nightly` versions | `update-nightly` |

**These releases have to exist.** `update-stable` was published for the first time with 1.3.1. Until a channel's
release exists, every check ends with "not published yet". At start-up that only goes in the log; from the Help menu
the user sees it.

## Publishing a new version

This needs the private key, so only the owner can do it. Do it after the release itself is up, because the file lists the
size and SHA-256 of the released files.

One command does the whole job — generate the file from the published release, sign its exact bytes, verify, refuse a
downgrade or a duplicate, upload both files to the `update-stable` release (always marked pre-release, so it never
shows as the latest version), then re-download the feed from the public URL and verify what shipped:

```powershell
pwsh -File tools/publish-update-feed.ps1 -Version 1.4.0
```

Use `-DryRun` to generate, sign and verify locally without uploading, and `-Force` to re-publish the same version
(e.g. after a re-sign). The manifest is written outside the repository, under `D:\FerrousStudio-Pins\update\stable\`.

Don't edit the file after signing it. Even an added empty line breaks the signature. The low-level steps the script
wraps — `python tools/release.py update-json`, `tools/update-manifest.ps1 Sign` / `Verify` — are still available for
debugging a failure.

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
