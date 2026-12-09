#!/usr/bin/env python3
"""Fail when a relative Markdown link or image points at a file that is not in the repository."""

import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FILES = ["README.md", "CONTRIBUTING.md", "SECURITY.md"]
for base, _, names in os.walk(os.path.join(ROOT, "docs")):
    for name in names:
        if name.endswith(".md"):
            FILES.append(os.path.relpath(os.path.join(base, name), ROOT))

LINK = re.compile(r"!?\[[^\]]*\]\(([^)]+)\)")
missing = 0

for rel in sorted(set(FILES)):
    path = os.path.join(ROOT, rel)
    if not os.path.exists(path):
        continue
    with open(path, encoding="utf-8") as f:
        text = f.read()
    # Ignore link-like syntax inside fenced blocks and inline code spans.
    text = re.sub(r"```.*?```", "", text, flags=re.S)
    text = re.sub(r"`[^`]*`", "", text)
    for match in LINK.finditer(text):
        target = match.group(1).strip().split()[0].split("#")[0]
        if not target or target.startswith(("http://", "https://", "mailto:", "#")):
            continue
        resolved = os.path.normpath(os.path.join(os.path.dirname(path), target))
        if not os.path.exists(resolved):
            print(f"{rel}: missing {target}")
            missing += 1

if missing:
    print(f"{missing} broken relative link(s)")
    sys.exit(1)
print(f"checked {len(FILES)} Markdown files: no broken relative links")
