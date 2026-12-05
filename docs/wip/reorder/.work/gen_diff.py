"""Build docs/wip/reorder/reorder.diff from ui-qt/ originals and .work/ edited copies.

Run from the repository root:  python docs/wip/reorder/.work/gen_diff.py
No git is used (this lane is not allowed to run git).
"""

import difflib
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[4]
WORK = pathlib.Path(__file__).resolve().parent
OUT = WORK.parent / "reorder.diff"

FILES = ["ScenesPanel.qml", "SceneRow.qml", "SourcesPanel.qml", "SourceRow.qml"]

chunks = []
for name in FILES:
    old = (ROOT / "ui-qt" / name).read_text(encoding="utf-8-sig").splitlines(True)
    new = (WORK / name).read_text(encoding="utf-8-sig").splitlines(True)
    diff = difflib.unified_diff(
        old,
        new,
        fromfile=f"a/ui-qt/{name}",
        tofile=f"b/ui-qt/{name}",
        n=3,
    )
    chunks.extend(line if line.endswith("\n") else line + "\n" for line in diff)

# The QML working tree is CRLF (no .gitattributes), and so are the other patches under
# docs/wip (focus/controls.diff) — keep the patch CRLF so it applies cleanly.
body = "".join(line.rstrip("\r\n") + "\n" for line in chunks).replace("\n", "\r\n")
OUT.write_text(body, encoding="utf-8", newline="")
added = sum(1 for line in chunks if line.startswith("+") and not line.startswith("+++"))
removed = sum(1 for line in chunks if line.startswith("-") and not line.startswith("---"))
print(f"wrote {OUT} :: {len(chunks)} lines, +{added} -{removed}")
