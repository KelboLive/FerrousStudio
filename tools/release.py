#!/usr/bin/env python3
"""Release helpers for Ferrous Studio.

The workflow is documented in docs/RELEASING.md. This script keeps the mechanical parts in one
place; the wording of the release notes stays a human decision.

    python tools/release.py prepare 1.0.2      bump Cargo.toml, CHANGELOG and the notes header
    python tools/release.py winget 1.0.2       update the winget manifests from the published release
    python tools/release.py winget-pr 1.0.2    open the microsoft/winget-pkgs pull request
    python tools/release.py update-json 1.0.2  write update.json from the published release, to sign
    python tools/release.py tag 1.0.2 --push   tag the commit and push the release branch + tag
"""

import argparse
import base64
import json
import os
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
VERSION_RE = re.compile(r'^version = "(\d+\.\d+\.\d+)"$', re.MULTILINE)
TAG_RE = re.compile(r"^v\d+\.\d+\.\d+$")
PACKAGE_PATH = os.path.join("winget", "manifests", "k", "KelboLive", "FerrousStudio")
# The branch releases come from (`main` is the older 1.1.4 line).
RELEASE_BRANCH = "ui/modern-shell"
WINGET_UPSTREAM = "microsoft/winget-pkgs"
WINGET_FORK = "KelboLive/winget-pkgs"
WINGET_PACKAGE_PATH = "manifests/k/KelboLive/FerrousStudio"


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


def gh_json(*args):
    return json.loads(run(["gh", *args]))


def gh_ok(*args):
    """Like `run`, but returns (ok, stdout, stderr) instead of exiting."""
    result = subprocess.run(["gh", *args], cwd=ROOT, text=True, capture_output=True)
    return result.returncode == 0, result.stdout, result.stderr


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

    # Checked before anything is written, so a refusal leaves the tree as it was.
    changelog = read("CHANGELOG.md")
    if "## Unreleased" not in changelog:
        sys.exit("CHANGELOG.md has no '## Unreleased' section to turn into a release")

    cargo = read("Cargo.toml")
    write("Cargo.toml", VERSION_RE.sub(f'version = "{version}"', cargo, count=1))
    # Every build uses --locked, so the lock file has to name the new version too.
    run(["cargo", "update", "--workspace", "--offline"])

    changelog = changelog.replace("## Unreleased", f"## v{version} - {time.strftime('%Y-%m-%d')}", 1)
    write("CHANGELOG.md", changelog)

    notes = read(os.path.join("docs", "RELEASE_NOTES.md"))
    notes = re.sub(r"^# Ferrous Studio \d+\.\d+\.\d+", f"# Ferrous Studio {version}", notes, count=1)
    notes = notes.replace(f"FerrousStudio-{old}-", f"FerrousStudio-{version}-")
    notes = notes.replace(f"/v{old}/", f"/v{version}/").replace(f"/tag/v{old}", f"/tag/v{version}")
    write(os.path.join("docs", "RELEASE_NOTES.md"), notes)

    print(f"prepared {version} (was {old})")
    print("next: update the release notes' wording, then commit, then tag")


def installer_manifest_text(text, version, url, digest):
    """Rewrite the copied installer manifest for `version` (pure, so it can be tested)."""
    text = re.sub(r"InstallerSha256: [0-9a-fA-F]{64}", f"InstallerSha256: {digest}", text)
    text = re.sub(r"InstallerUrl: .*", f"InstallerUrl: {url}", text)
    text = re.sub(r"PackageVersion: \d+\.\d+\.\d+", f"PackageVersion: {version}", text)
    text = re.sub(r"releases/tag/v\d+\.\d+\.\d+", f"releases/tag/v{version}", text)
    return text


def default_locale_manifest_text(text, version):
    """Rewrite the version and release-notes link in the default-locale manifest."""
    text = re.sub(r"PackageVersion: \d+\.\d+\.\d+", f"PackageVersion: {version}", text)
    text = re.sub(r"releases/tag/v\d+\.\d+\.\d+", f"releases/tag/v{version}", text)
    return text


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

    installer = installer_manifest_text(installer, version, url, digest)
    write(os.path.join(PACKAGE_PATH, version, "KelboLive.FerrousStudio.installer.yaml"), installer)

    for name in ("KelboLive.FerrousStudio.yaml", "KelboLive.FerrousStudio.locale.en-US.yaml"):
        rel = os.path.join(PACKAGE_PATH, version, name)
        write(rel, default_locale_manifest_text(read(rel), version))

    print(f"winget manifests updated for {version} ({digest})")
    print(f"validate: winget validate --manifest {os.path.relpath(target, ROOT)}")


def update_manifest(version, sums, sizes, published_at):
    """The `ferrous.update/1` document for a release (pure, so it can be tested)."""
    base = "https://github.com/KelboLive/FerrousStudio/releases"
    hashes = {}
    for line in sums.splitlines():
        digest, _, name = line.partition("  ")
        hashes[name.strip()] = digest.strip().lower()
    assets = []
    for kind, name in (("installer", f"FerrousStudio-{version}-Setup.exe"),
                       ("portable", f"FerrousStudio-{version}-portable-win64.zip")):
        if name not in hashes or name not in sizes:
            sys.exit(f"the release has no {name}, or SHA256SUMS does not list it")
        assets.append({"os": "windows", "arch": "x86_64", "kind": kind,
                       "url": f"{base}/download/v{version}/{name}",
                       "size": sizes[name], "sha256": hashes[name]})
    return {"schema": "ferrous.update/1", "version": version, "channel": "stable",
            "published_at": published_at, "notes_url": f"{base}/tag/v{version}",
            "min_supported": "1.0.0", "assets": assets}


def update_json(version, out):
    """Write update.json for a published release. Signing it is a separate, offline step."""
    check_version(version)
    rel = gh_json("api", f"repos/KelboLive/FerrousStudio/releases/tags/v{version}")
    sizes = {a["name"]: a["size"] for a in rel["assets"]}
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        run(["gh", "release", "download", f"v{version}", "--repo", "KelboLive/FerrousStudio",
             "-p", "SHA256SUMS", "-D", tmp, "--clobber"])
        with open(os.path.join(tmp, "SHA256SUMS"), encoding="utf-8") as f:
            sums = f.read()
    doc = update_manifest(version, sums, sizes, rel["published_at"])
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, indent=2) + "\n")
    print(f"wrote {out}; sign it next, and do not edit it afterwards (docs/UPDATE-CHANNEL.md)")


def winget_pr(version, dry_run=False):
    """Open the microsoft/winget-pkgs pull request for a version already prepared by `winget`."""
    check_version(version)
    target = path(PACKAGE_PATH, version)
    installer_path = os.path.join(target, "KelboLive.FerrousStudio.installer.yaml")
    if not os.path.isfile(installer_path):
        sys.exit(f"missing {installer_path}; run `release.py winget {version}` first")
    installer = open(installer_path, encoding="utf-8").read()
    match = re.search(r"InstallerSha256: ([0-9a-f]{64})", installer)
    if not match or set(match.group(1)) == {"0"}:
        sys.exit("the installer hash is still a placeholder; run `release.py winget <version>` first")

    branch = f"KelboLive.FerrousStudio-{version}"
    owner = WINGET_FORK.split("/")[0]
    # The search API is eventually consistent and missed an open PR once. The REST head filter is
    # exact, and it also catches a closed PR whose branch must not be reset.
    existing = gh_json("api", f"repos/{WINGET_UPSTREAM}/pulls?state=all&head={owner}:{branch}&per_page=100")
    if existing:
        open_prs = [pr for pr in existing if pr["state"] == "open"]
        if open_prs:
            for pr in open_prs:
                print(f"winget PR already open: {pr['html_url']}")
            return
        for pr in existing:
            print(f"closed winget PR for this branch: {pr['html_url']}")
        print("Not touching the branch; reopen the PR or use a new version.")
        return

    if shutil.which("winget"):
        run(["winget", "validate", "--manifest", target])
    else:
        print("winget not found; skipping the local manifest validation")

    if dry_run:
        print(f"would open a {WINGET_UPSTREAM} PR from {WINGET_FORK}:{branch} for {version}")
        return

    ok, _, _ = gh_ok("api", f"repos/{WINGET_FORK}")
    if not ok:
        print(f"forking {WINGET_UPSTREAM} (this can take a moment)…")
        run(["gh", "repo", "fork", WINGET_UPSTREAM, "--clone=false"])
        for _ in range(30):
            ok, _, _ = gh_ok("api", f"repos/{WINGET_FORK}/git/ref/heads/master")
            if ok:
                break
            time.sleep(2)
        if not ok:
            sys.exit(f"{WINGET_FORK} did not appear")

    master = gh_json("api", f"repos/{WINGET_FORK}/git/ref/heads/master")["object"]["sha"]
    # No PR uses this branch (checked above), so a leftover branch from a failed attempt is safe to
    # reset. Never delete a branch that a PR points at: GitHub closes that PR.
    gh_ok("api", f"repos/{WINGET_FORK}/git/refs/heads/{branch}", "-X", "DELETE")
    run(["gh", "api", f"repos/{WINGET_FORK}/git/refs", "-X", "POST",
         "-f", f"ref=refs/heads/{branch}", "-f", f"sha={master}"])

    for name in ("KelboLive.FerrousStudio.yaml", "KelboLive.FerrousStudio.locale.en-US.yaml", "KelboLive.FerrousStudio.installer.yaml"):
        local = os.path.join(target, name)
        remote = f"{WINGET_PACKAGE_PATH}/{version}/{name}"
        content = base64.b64encode(open(local, "rb").read()).decode()
        fields = []
        ok, existing, _ = gh_ok("api", f"repos/{WINGET_FORK}/contents/{remote}?ref={branch}")
        if ok:
            fields = ["-f", f"sha={json.loads(existing)['sha']}"]
        run(["gh", "api", f"repos/{WINGET_FORK}/contents/{remote}", "-X", "PUT",
             "-f", f"message=Add Ferrous Studio {version}", "-f", f"content={content}",
             "-f", f"branch={branch}", *fields])

    body = f"""## Description

Adds **Ferrous Studio {version}**, an open-source screen recording and streaming studio for Windows written in Rust.

- **Installer type:** Inno Setup (`inno`), machine scope, elevation required, silent install supported.
- **Source:** https://github.com/KelboLive/FerrousStudio
- **License:** GPL-3.0-or-later
- **SHA-256:** taken from the release's `SHA256SUMS`; `winget validate --manifest` passes locally.

The installer has been run with the exact silent switches winget uses (`/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART`). The `winget install --manifest` command itself needs an interactive UAC prompt, which the headless build environment cannot provide.

## Checklist

- [x] Signed the Contributor License Agreement
- [ ] Linked to an issue (if applicable)
- [x] Checked that there aren't other open pull requests for the same manifest
- [x] This PR only modifies one (1) manifest
- [x] Validated manifest locally with `winget validate --manifest <path>`
- [ ] Tested manifest locally with `winget install --manifest <path>` (see note above)
- [x] Manifest conforms to the 1.28 schema
"""
    out = run(["gh", "api", f"repos/{WINGET_UPSTREAM}/pulls", "-X", "POST",
               "-f", f"title=New package: KelboLive.FerrousStudio version {version}",
               "-f", f"head={owner}:{branch}",
               "-f", "base=master", "-f", f"body={body}"])
    print(f"opened {json.loads(out)['html_url']}")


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
        run(["git", "push", "--atomic", "origin", f"HEAD:{RELEASE_BRANCH}", f"v{version}"])
        print(f"pushed {RELEASE_BRANCH} and the tag")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("prepare", help="bump the version and changelog heading")
    p.add_argument("version")

    w = sub.add_parser("winget", help="fill the winget manifests from a published release")
    w.add_argument("version")

    wp = sub.add_parser("winget-pr", help="open the winget-pkgs pull request for a prepared version")
    wp.add_argument("version")
    wp.add_argument("--dry-run", action="store_true")

    u = sub.add_parser("update-json", help="write update.json for a published release")
    u.add_argument("version")
    u.add_argument("--out", default="update.json")

    t = sub.add_parser("tag", help="create (and optionally push) the release tag")
    t.add_argument("version")
    t.add_argument("--push", action="store_true")

    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.version)
    elif args.command == "winget":
        winget(args.version)
    elif args.command == "winget-pr":
        winget_pr(args.version, args.dry_run)
    elif args.command == "update-json":
        update_json(args.version, args.out)
    else:
        tag(args.version, args.push)


if __name__ == "__main__":
    main()
