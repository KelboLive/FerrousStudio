# Making a release

Pushing a version tag makes GitHub build, test and publish the release. Everything before that is preparation, and
everything after it is checking.

Releases come from the `main` branch.

## 1. Prepare

```powershell
python tools/release.py prepare X.Y.Z
```

This sets the version in `Cargo.toml` and `Cargo.lock`, turns `## Unreleased` in `CHANGELOG.md` into the new version, and
updates the heading and file names in `docs/RELEASE_NOTES.md`.

Then:

- Finish `docs/RELEASE_NOTES.md`. It becomes the text of the GitHub release, so keep it to this version.
- Read `README.md` and `docs/KNOWN-ISSUES.md` once more. Do they still tell the truth?
- Take a new `docs/screenshot.png` if the window looks different.

## 2. Try it on a real PC

The automatic checks have no graphics card, microphone or camera. Use the newest build from **Actions → Windows build**
(download `FerrousStudio-windows-x64`) and check:

- [ ] Install over the previous version. Settings and scenes are still there.
- [ ] Unzip the portable version into an empty folder. It starts.
- [ ] Record a game for an hour with the preview on. Picture and sound still match at the end, and nothing was dropped.
- [ ] Stream to a real service for ten minutes.
- [ ] Save a replay clip, and record the vertical canvas.
- [ ] Record a 30 fps video with a moving marker for two minutes: with Display Capture, and over Ferrous Link on the second
      PC. No picture is missing, and the sound stays with the picture.
- [ ] Use push to talk and a scene hotkey in a game.
- [ ] Run **Rehearse** with your own microphone and webcam.
- [ ] Drag, snap, maximize and resize the window, on every screen you have.
- [ ] Unplug and reconnect the microphone.
- [ ] Look through the log in `%APPDATA%\Ferrous Studio` for errors.
- [ ] Uninstall. Recordings are still there.

## 3. Publish

```powershell
git commit -am "release: vX.Y.Z"
python tools/release.py tag X.Y.Z --push
```

No command line at hand? On GitHub, open **Releases**, then **Draft a new release**, and create the tag `vX.Y.Z` there on
`main`. The release is visible at once, but has no files until the build is done, about half an hour later.

The tag starts the build. When every check has passed, the release appears with three files:

- `FerrousStudio-X.Y.Z-Setup.exe`
- `FerrousStudio-X.Y.Z-portable-win64.zip`
- `SHA256SUMS`

If a check fails, nothing is published. Fix it and use the next version number, unless nobody has seen the tag yet.

## 4. Check it

Download the files the way anyone else would, then:

```powershell
Get-FileHash .\FerrousStudio-X.Y.Z-Setup.exe     # compare with SHA256SUMS
gh attestation verify FerrousStudio-X.Y.Z-Setup.exe --repo KelboLive/FerrousStudio
```

## 5. Tell the app about it

Without this step, nobody's app will say there is a new version. It needs the private update key, so only the owner can
do it: [UPDATE-CHANNEL.md](UPDATE-CHANNEL.md#publishing-a-new-version).

Then open the previous version and choose **Update now**, on an installed and on a portable copy. It should close, install
and open the new version, with settings and scenes intact. Nothing else tests this from start to finish.

## 6. winget (optional)

1. Copy `winget/manifests/k/KelboLive/FerrousStudio/<previous>` to `<version>`. Set `MinimumOSVersion` to `10.0.18362.0`
   if the copy still has an older one.
2. `python tools/release.py winget X.Y.Z` fills in the download address and hash.
3. `python tools/release.py winget-pr X.Y.Z` opens the pull request with Microsoft. Add `--dry-run` to see what it would
   do. See [winget/README.md](../winget/README.md).

## What the automatic checks do

| Job | What it does |
|---|---|
| `checks` | Formatting, clippy, unused dependencies, licenses and known security problems, documentation links |
| `test` | Every test, each in its own process |
| `build` | The program, the portable zip, the installer and `SHA256SUMS` |
| `release` | Only for a version tag: publishes what `build` made |

Pushing only documents doesn't start a build. A newer push replaces the one before it, except for releases.
`.github/workflows/advisories.yml` looks for new security problems in our dependencies every Monday.

## Changing pinned versions

**FFmpeg** is pinned at the top of `.github/workflows/windows.yml` by tag, file name and SHA-256. To change it, pick a
build from [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases), copy its line from that
release's `checksums.sha256` asset (a file on the BtbN release, not in this repo), and update
[FFMPEG_SOURCE.md](FFMPEG_SOURCE.md) too. Use the **last build of a month**: the daily ones
are deleted after two weeks, and then nothing can be built.

**Rust** is `RUST_VERSION` in the same file. A new version often brings new warnings, so fix those in the same change.

Two things can't be pinned, because their makers only publish the newest: Microsoft's WebView2 installer, and Inno Setup
when the build machine doesn't have it.
