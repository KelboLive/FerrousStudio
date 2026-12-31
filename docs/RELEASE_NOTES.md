# Ferrous Studio 1.3.1

A patch release: update checks now work, and a rendering-pipeline bug sweep fixed a batch of edge cases that could
crash or corrupt a take.

## What's new

- **Update checks now work.** The update-signing key was lost, so a new key was generated and this build trusts both
  the old and the new key. This release publishes the first signed `update-stable` feed, so Help → Check for updates
  can find newer versions instead of reporting that the feed is not published yet. (Builds older than 1.3.1 only
  trust the lost key, so they will report a bad signature until they are updated by hand.)

## Fixed

- **A Studio take now swaps preview and program** (the old program becomes the preview), and cutting mid-transition
  ends the blend at once instead of blending into the new scene.
- **A full-canvas opaque layer with a blend mode** (Multiply, Screen, …) is blended correctly instead of passing
  through raw.
- **The shared preview can no longer be overwritten while a consumer is still sampling the previous frame**, and
  held GPU capture frames keep their fence alive after a capture resize instead of dropping the shared GPU path.
- **Empty scene collections no longer crash the render loop**, and several invalid-input paths (odd NV12 sizes,
  zero-size frames, zero-scale groups) are now guarded instead of panicking.
- **GPU capture stays safe when the graphics card stalls or a window resizes.** A decoded picture whose conversion
  never finishes is now kept held instead of being released back to the decoder mid-conversion, and HDR tone-mapping
  no longer reuses a shader view for a recycled texture of a different size. Hand-edited scene files with non-finite
  or non-positive transforms are repaired on load instead of producing a broken placement.

[Everything that changed](https://github.com/KelboLive/FerrousStudio/blob/v1.3.1/CHANGELOG.md)

## Download

| File | What it is |
|---|---|
| `FerrousStudio-1.3.1-Setup.exe` | The installer. Pick this if you're not sure |
| `FerrousStudio-1.3.1-portable-win64.zip` | No installer: unzip it and run `Ferrous Studio.exe` |

The app isn't signed, so Windows may warn you the first time: choose **More info**, then **Run anyway**. `SHA256SUMS` lets
you check your download.

**Updating:** install it over the old version, or replace the files of the portable version. Settings, scenes and plugins
stay. If you use Ferrous Link, update both PCs.

**You need** 64-bit Windows 10 (1903 or newer) or Windows 11, and a graphics card that supports DirectX 12.

## Good to know

It is tested on NVIDIA RTX cards with Windows 11. AMD and Intel cards and Windows 10 should work, but nobody has tried them
yet. See the [known issues](https://github.com/KelboLive/FerrousStudio/blob/v1.3.1/docs/KNOWN-ISSUES.md).
