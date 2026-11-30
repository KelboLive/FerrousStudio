#!/usr/bin/env python3
"""Release helpers for Ferrous Studio.

The workflow is documented in docs/RELEASING.md. This script keeps the mechanical parts in one
place; the wording of the release notes stays a human decision.

    python tools/release.py prepare 1.0.2      bump Cargo.toml, CHANGELOG and the notes header
    python tools/release.py winget 1.0.2       update the winget manifests from the published release
    python tools/release.py tag 1.0.2 --push   tag the commit and push main + tag
"""

import argparse
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VERSION_RE = re.compile(r'^version = "(\d+\.\d+\.\d+)"$', re.MULTILINE)
TAG_RE = re.compile(r"^v\d+\.\d+\.\d+$")
PACKAGE_PATH = os.path.join("winget", "manifests", "k", "KelboLive", "FerrousStudio")


def path(*parts):
    return os.path.join(ROOT, *parts)


def read(rel):
    with open(path(rel), encoding="utf-8") as f:
        return f.read()


def write(rel, text):
    with open(path(rel), "w", encoding="utf-8", newline="") as f:
        f.write(text)


def current_version():
    match = VERSION_RE.search(read("Cargo.toml"))
    if not match:
        sys.exit("Cargo.toml: workspace version not found")
    return match.group(1)


def run(cmd, **kwargs):
    result = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True, **kwargs)
    if result.returncode != 0:
        sys.exit(f"{' '.join(cmd)} failed:\n{result.stderr.strip()}")
    return result.stdout


def check_version(version):
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        sys.exit(f"not a x.y.z version: {version}")


def prepare(version):
    check_version(version)
    old = current_version()
    if version == old:
        sys.exit(f"Cargo.toml is already at {old}")
    if tuple(map(int, old.split("."))) >= tuple(map(int, version.split("."))):
        sys.exit(f"new version {version} must be newer than {old}")

    cargo = read("Cargo.toml")
    write("Cargo.toml", VERSION_RE.sub(f'version = "{version}"', cargo, count=1))

    changelog = read("CHANGELOG.md")
    if "## Unreleased" not in changelog:
        sys.exit("CHANGELOG.md has no '## Unreleased' section to turn into a release")
    changelog = changelog.replace("## Unreleased", f"## v{version}", 1)
    write("CHANGELOG.md", changelog)

    notes = read(os.path.join("docs", "RELEASE_NOTES.md"))
    notes = re.sub(r"^# Ferrous Studio \d+\.\d+\.\d+", f"# Ferrous Studio {version}", notes, count=1)
    notes = notes.replace(f"FerrousStudio-{old}-", f"FerrousStudio-{version}-")
    notes = notes.replace(
        f"releases/tag/v{old}", f"releases/tag/v{version}"
    )
    write(os.path.join("docs", "RELEASE_NOTES.md"), notes)

    print(f"prepared {version} (was {old})")
    print("next: update the release notes' wording, then commit, then tag")


def winget(version):
    check_version(version)
    target = path(PACKAGE_PATH, version)
    if not os.path.isdir(target):
        sys.exit(f"missing {target}; copy the previous version's directory first")

    with open(os.path.join(target, "KelboLive.FerrousStudio.installer.yaml"), encoding="utf-8") as f:
        installer = f.read()
    url = f"https://github.com/KelboLive/FerrousStudio/releases/download/v{version}/FerrousStudio-{version}-Setup.exe"

    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        run(["gh", "release", "download", f"v{version}", "--repo", "KelboLive/FerrousStudio",
             "-p", "SHA256SUMS", "-D", tmp, "--clobber"])
        sums = open(os.path.join(tmp, "SHA256SUMS"), encoding="utf-8").read()
    line = next((l for l in sums.splitlines() if l.endswith(f"FerrousStudio-{version}-Setup.exe")), None)
    if not line:
        sys.exit(f"SHA256SUMS has no FerrousStudio-{version}-Setup.exe")
    digest = line.split()[0].lower()

    installer = re.sub(r"InstallerSha256: [0-9a-fA-F]{64}", f"InstallerSha256: {digest}", installer)
    installer = re.sub(r"InstallerUrl: .*", f"InstallerUrl: {url}", installer)
    write(os.path.join(PACKAGE_PATH, version, "KelboLive.FerrousStudio.installer.yaml"), installer)

    for name in ("KelboLive.FerrousStudio.yaml", "KelboLive.FerrousStudio.locale.en-US.yaml"):
        rel = os.path.join(PACKAGE_PATH, version, name)
        text = read(rel)
        text = re.sub(r"PackageVersion: \d+\.\d+\.\d+", f"PackageVersion: {version}", text)
        text = re.sub(r"releases/tag/v\d+\.\d+\.\d+", f"releases/tag/v{version}", text)
        write(rel, text)

    print(f"winget manifests updated for {version} ({digest})")
    print(f"validate: winget validate --manifest {os.path.relpath(target, ROOT)}")


def tag(version, push):
    check_version(version)
    have = current_version()
    if have != version:
        sys.exit(f"Cargo.toml is {have}, not {version}")
    if run(["git", "status", "--porcelain"]).strip():
        sys.exit("working tree is not clean")
    if subprocess.run(["git", "rev-parse", "-q", "--verify", f"refs/tags/v{version}"], cwd=ROOT,
                      capture_output=True).returncode == 0:
        sys.exit(f"tag v{version} already exists")
    if not TAG_RE.fullmatch(f"v{version}"):
        sys.exit("bad tag")

    run(["git", "tag", "-a", f"v{version}", "-m", f"Ferrous Studio {version}"])
    print(f"tagged v{version}")
    if push:
        run(["git", "push", "origin", "main", f"v{version}"])
        print("pushed main and tag")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("prepare", help="bump the version and changelog heading")
    p.add_argument("version")

    w = sub.add_parser("winget", help="fill the winget manifests from a published release")
    w.add_argument("version")

    t = sub.add_parser("tag", help="create (and optionally push) the release tag")
    t.add_argument("version")
    t.add_argument("--push", action="store_true")

    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.version)
    elif args.command == "winget":
        winget(args.version)
    else:
        tag(args.version, args.push)


if __name__ == "__main__":
    main()
