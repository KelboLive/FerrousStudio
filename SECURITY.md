# Security

## Reporting a vulnerability

Please report security issues privately through GitHub's
[security advisories](https://github.com/KelboLive/FerrousStudio/security/advisories/new) rather
than in a public issue. Include the version, Windows build, the steps to reproduce and the impact.
Reports are acknowledged as soon as possible; fixes are shipped in a patch release.

## Verifying a release

Every release publishes `SHA256SUMS` and build provenance signed by the GitHub Actions workflow:

```
sha256sum -c SHA256SUMS
gh attestation verify FerrousStudio-<version>-Setup.exe --repo KelboLive/FerrousStudio
```

The workflow pins Rust, FFmpeg, cargo-deny/nextest and every GitHub Action by commit SHA. FFmpeg's
exact build and corresponding source are listed in [`docs/FFMPEG_SOURCE.md`](docs/FFMPEG_SOURCE.md).

## Updates inside the app

**Update now** only installs what a signed file names. The app checks the signature against a key built into it, and the
size and SHA-256 of the download before it installs. [`docs/UPDATE-CHANNEL.md`](docs/UPDATE-CHANNEL.md) has the details.

## Scope

Ferrous Studio runs with the privileges of the user, captures the screen and microphone, loads
plugins and VST3s, and can open network ports for Ferrous Link. Reports about the plugin ABI, the
Link protocol, the installer, or a dependency with a known advisory are all in scope.

The Ferrous Link threat model — assets, trust boundaries, known weaknesses and the verification
plan — is in [`docs/LINK_THREAT_MODEL.md`](docs/LINK_THREAT_MODEL.md).
