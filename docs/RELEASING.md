# Releasing Ferrous Studio

The Windows workflow (`.github/workflows/windows.yml`) builds, tests and packages every push.
A tag publishes the result as a GitHub release.

## Cutting a release

1. `python tools/release.py prepare X.Y.Z` — bumps the workspace version, turns `## Unreleased`
   into `## vX.Y.Z`, and updates the notes header and installer names.
2. Review and finish the wording of `docs/RELEASE_NOTES.md`: it becomes the GitHub release body.
3. Commit the release, then tag and push:
   ```
   git commit -am "release: vX.Y.Z"
   python tools/release.py tag X.Y.Z --push
   ```
4. The tag run executes `checks`, `test` and `build`; the `release` job then downloads the packaged
   artifact and publishes `FerrousStudio-X.Y.Z-Setup.exe`, `FerrousStudio-X.Y.Z-portable-win64.zip`
   and `SHA256SUMS` with build provenance attached.
5. Verify the release: download the assets, run `sha256sum -c SHA256SUMS`, and
   `gh attestation verify FerrousStudio-X.Y.Z-Setup.exe --repo KelboLive/FerrousStudio`.
6. Publish the winget version: copy `winget/manifests/k/KelboLive/FerrousStudio/<previous>` to
   `<version>`, run `python tools/release.py winget X.Y.Z` (it fills the installer URL and the
   Setup.exe SHA-256 from the published `SHA256SUMS`), then run
   `python tools/release.py winget-pr X.Y.Z`. That validates the manifest, creates the fork branch,
   uploads the three files and opens the PR (use `--dry-run` to preview). If a PR already exists for
   that head branch it is left untouched. The first package may wait for an admin security review;
   see `winget/README.md`.

The Release step is deliberately tag-only (`startsWith(github.ref, 'refs/tags/v')`), so a branch
push never publishes.

## Bumping FFmpeg

FFmpeg is pinned at the top of the workflow:

```
FFMPEG_TAG: autobuild-YYYY-MM-DD-HH-MM
FFMPEG_ASSET: ffmpeg-N-XXXXXX-gHASH-win64-gpl.zip
FFMPEG_SHA256: ...
```

Pick a [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases) autobuild, copy the
asset name and its line from that release's `checksums.sha256`, update the three values, and update
the table in `docs/FFMPEG_SOURCE.md`. Run the workflow once: the composite action verifies the
checksum on every run and fails the build on a mismatch.

## Toolchain

`RUST_VERSION` pins the Rust toolchain used by CI. Bump it together with a clippy/fmt pass so new
lints do not turn the `checks` job red unexpectedly.

## Known unpinned inputs

Two things are fetched at build time without a pinned hash, because Microsoft and Inno Setup only
publish moving artifacts:

- **WebView2 bootstrapper** (`dist-redist/MicrosoftEdgeWebview2Setup.exe`) from
  `go.microsoft.com/fwlink/p/?LinkId=2124703`. It is only run by the installer where WebView2 is
  missing. If a fixed version is ever needed, host the bootstrapper ourselves and pin its hash.
- **Inno Setup** from Chocolatey when the runner image lacks it. The produced installer is covered
  by the release `SHA256SUMS` and the provenance attestation, so a compromised build host is still
  detectable after the fact.

Everything else in the build — Rust, FFmpeg, every GitHub Action — is pinned.

## What each job does

| Job | Purpose |
|---|---|
| `checks` | actionlint, a Markdown link check, the release-helper unit tests, `cargo fmt --check`, clippy `-D warnings`, `cargo deny check` (advisories, licences, sources) and `cargo doc` with `RUSTDOCFLAGS=-D warnings` |
| `test` | `cargo nextest run --workspace --no-fail-fast` (debug, one process per test) and doctests |
| `build` | release binaries, portable zip, Inno Setup installer, `SHA256SUMS`, provenance attestation |
| `release` | tag only: downloads the artifact and publishes the GitHub release |
## Advisories

`.github/workflows/advisories.yml` runs `cargo deny check advisories` every Monday (and on demand),
so new RustSec advisories are noticed between pushes.
