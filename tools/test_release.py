"""Tests for the mechanical parts of tools/release.py.

These run without gh, winget or a release: the manifest rewriting is pure text, which is where the
1.0.3 release found a bug (the copied installer manifest kept the previous PackageVersion).

    python -m unittest discover -s tools -p "test_*.py"
"""

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import release  # noqa: E402


INSTALLER = """\
# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.1.28.0.schema.json
PackageIdentifier: KelboLive.FerrousStudio
PackageVersion: 1.0.2
Platform:
  - Windows.Desktop
Installers:
  - Architecture: x64
    InstallerUrl: https://github.com/KelboLive/FerrousStudio/releases/download/v1.0.2/FerrousStudio-1.0.2-Setup.exe
    InstallerSha256: 0000000000000000000000000000000000000000000000000000000000000000
ManifestType: installer
ManifestVersion: 1.28.0
"""

LOCALE = """\
PackageIdentifier: KelboLive.FerrousStudio
PackageVersion: 1.0.2
PackageName: Ferrous Studio
ShortDescription: A lean, fast recording and streaming studio for Windows, built in Rust.
ReleaseNotesUrl: https://github.com/KelboLive/FerrousStudio/releases/tag/v1.0.2
ManifestType: defaultLocale
ManifestVersion: 1.28.0
"""

VERSION = """\
PackageIdentifier: KelboLive.FerrousStudio
PackageVersion: 1.0.2
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.28.0
"""

DIGEST = "1efe9e88a8f5c8939bc653aa10dc32716a377249db7e196adaf86487f7469038"
URL = "https://github.com/KelboLive/FerrousStudio/releases/download/v1.0.3/FerrousStudio-1.0.3-Setup.exe"


class InstallerManifestTests(unittest.TestCase):
    def test_version_url_and_hash_are_rewritten(self):
        out = release.installer_manifest_text(INSTALLER, "1.0.3", URL, DIGEST)
        self.assertIn("PackageVersion: 1.0.3", out)
        self.assertIn(f"InstallerUrl: {URL}", out)
        self.assertIn(f"InstallerSha256: {DIGEST}", out)
        self.assertNotIn("1.0.2", out)
        self.assertNotIn("0000000000000000000000000000000000000000000000000000000000000000", out)

    def test_only_the_version_field_changes(self):
        out = release.installer_manifest_text(INSTALLER, "1.0.3", URL, DIGEST)
        self.assertIn("PackageIdentifier: KelboLive.FerrousStudio", out)
        self.assertIn("  - Windows.Desktop", out)
        self.assertIn("  - Architecture: x64", out)
        self.assertIn("ManifestVersion: 1.28.0", out)

    def test_an_already_current_manifest_is_stable(self):
        current = release.installer_manifest_text(INSTALLER, "1.0.3", URL, DIGEST)
        again = release.installer_manifest_text(current, "1.0.3", URL, DIGEST)
        self.assertEqual(current, again)


class DefaultLocaleManifestTests(unittest.TestCase):
    def test_version_and_release_notes_link_are_rewritten(self):
        out = release.default_locale_manifest_text(LOCALE, "1.0.3")
        self.assertIn("PackageVersion: 1.0.3", out)
        self.assertIn("releases/tag/v1.0.3", out)
        self.assertNotIn("1.0.2", out)
        self.assertIn("ShortDescription: A lean, fast recording and streaming studio", out)

    def test_the_version_manifest_only_needs_the_version(self):
        out = release.default_locale_manifest_text(VERSION, "1.0.3")
        self.assertIn("PackageVersion: 1.0.3", out)
        self.assertNotIn("1.0.2", out)
        self.assertIn("ManifestType: version", out)


class UpdateManifestTests(unittest.TestCase):
    NAMES = ("FerrousStudio-1.2.0-Setup.exe", "FerrousStudio-1.2.0-portable-win64.zip")

    def test_it_lists_both_downloads_with_their_size_and_hash(self):
        sums = f"{DIGEST}  {self.NAMES[0]}\n{DIGEST.upper()}  {self.NAMES[1]}\n"
        sizes = {self.NAMES[0]: 10, self.NAMES[1]: 20}
        doc = release.update_manifest("1.2.0", sums, sizes, "2026-12-27T00:00:00Z")
        self.assertEqual(doc["schema"], "ferrous.update/1")
        self.assertEqual([a["kind"] for a in doc["assets"]], ["installer", "portable"])
        self.assertEqual([a["size"] for a in doc["assets"]], [10, 20])
        self.assertEqual({a["sha256"] for a in doc["assets"]}, {DIGEST})
        self.assertTrue(doc["assets"][0]["url"].endswith("/download/v1.2.0/" + self.NAMES[0]))

    def test_a_missing_download_is_refused(self):
        with self.assertRaises(SystemExit):
            release.update_manifest("1.2.0", f"{DIGEST}  {self.NAMES[0]}\n", {self.NAMES[0]: 10}, "")


class VersionTests(unittest.TestCase):
    def test_accepts_x_y_z(self):
        for version in ("1.0.3", "10.20.30"):
            release.check_version(version)

    def test_rejects_bad_versions(self):
        for version in ("1.0", "v1.0.3", "1.0.3.4", "1.0.3-beta", ""):
            with self.subTest(version=version), self.assertRaises(SystemExit):
                release.check_version(version)


if __name__ == "__main__":
    unittest.main()
