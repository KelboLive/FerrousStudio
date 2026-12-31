#!/usr/bin/env python3
"""
Generate docs/ENV-VARS.md from the current source tree.

Scans all .rs files under app/ and crates/ for `env::var("FERROUS_...")` /
`env::var_os(...)` reads and lists each variable with the file and line that
reads it, so an agent can find a knob without grepping the whole tree.
"""

import re
import sys
from collections import defaultdict
from pathlib import Path

REPO_ROOT = Path(__file__).parent.parent
OUTPUT_FILE = REPO_ROOT / "docs" / "ENV-VARS.md"

READ_RE = re.compile(r'env::var(?:_os)?\(\s*"(FERROUS_[A-Z0-9_]+)"')


def scan() -> dict[str, list[tuple[str, int]]]:
    """Return {variable: [(relative path, line number), ...]} for every read."""
    hits: dict[str, list[tuple[str, int]]] = defaultdict(list)
    for base in (REPO_ROOT / "app", REPO_ROOT / "crates"):
        for path in sorted(base.rglob("*.rs")):
            try:
                lines = path.read_text(encoding="utf-8").splitlines()
            except OSError:
                continue
            for lineno, line in enumerate(lines, start=1):
                for name in READ_RE.findall(line):
                    hits[name].append((str(path.relative_to(REPO_ROOT)), lineno))
    return hits


def build_content() -> str:
    hits = scan()
    lines = [
        "# Environment variables",
        "",
        "Generated from the current tree by `tools/generate-env-index.py`; do not edit by hand.",
        "One row per `FERROUS_*` variable read in code, with the file and line that reads it.",
        "The value each variable takes is decided at the read site — read the line before changing",
        "a default.",
        "",
        f"**Total variables:** {len(hits)}",
        "",
        "| variable | read at |",
        "|---|---|",
    ]
    for name in sorted(hits):
        sites = ", ".join(f"`{path}:{line}`" for path, line in hits[name])
        lines.append(f"| `{name}` | {sites} |")
    lines.append("")
    return "\n".join(lines)


def main():
    """Generate the env index, or with --check only verify it is up to date."""
    check = "--check" in sys.argv[1:]
    content = build_content()
    if check:
        try:
            current = OUTPUT_FILE.read_text(encoding="utf-8")
        except OSError:
            current = None
        if current != content:
            print(
                f"{OUTPUT_FILE.relative_to(REPO_ROOT)} is stale: "
                "run `python tools/generate-env-index.py` and commit the result.",
                file=sys.stderr,
            )
            sys.exit(1)
        print(f"{OUTPUT_FILE.relative_to(REPO_ROOT)} is up to date.")
        return
    OUTPUT_FILE.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT_FILE.write_text(content, encoding="utf-8")
    print(f"Generated {OUTPUT_FILE.relative_to(REPO_ROOT)}")


if __name__ == "__main__":
    main()
