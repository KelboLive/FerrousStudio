# winget package

These manifests mirror the layout of [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs):

```
manifests/k/KelboLive/FerrousStudio/<version>/
```

`KelboLive.FerrousStudio` is the package identifier; `winget install KelboLive.FerrousStudio`
installs the Inno Setup installer from the matching GitHub release (machine scope, elevation
required, silent install supported by the `inno` installer type).

## Validate

```powershell
winget validate --manifest .\winget\manifests\k\KelboLive\FerrousStudio\1.1.0
```

`winget validate` checks the manifest against the schema. `winget install --manifest` downloads the
installer, verifies its SHA-256 and then runs it.

## Submitting a new version

1. After the release is published, copy the previous version's directory to
   `.../FerrousStudio/<version>/`, then run `python tools/release.py winget <version>`: it takes the
   installer URL and SHA-256 from the published `SHA256SUMS` and updates the three files.
2. Run `python tools/release.py winget-pr <version>`: it validates the manifest, creates the fork
   branch, uploads the three files and opens one PR. `--dry-run` previews it. It checks the exact
   head branch, so a PR that already exists is left untouched.
3. If you need to do it by hand, use
   [`wingetcreate`](https://github.com/microsoft/winget-create):
   `wingetcreate submit --token <github-token> <installer-url>` or copy the three files into a fork
   under `manifests/k/KelboLive/FerrousStudio/<version>/` and open a PR.

The package is unsigned, so `winget` (and Windows SmartScreen) may still show a publisher warning;
the manifest's hash is verified by winget before installation.
