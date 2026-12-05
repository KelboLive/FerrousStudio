"""Apply docs/wip/reorder/reorder.diff to the ui-qt originals without git and compare the
result byte-for-byte with the edited copies in .work/.

Run from the repository root:  python docs/wip/reorder/.work/check_diff.py
"""

import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[4]
WORK = pathlib.Path(__file__).resolve().parent
PATCH = WORK.parent / "reorder.diff"

text = PATCH.read_text(encoding="utf-8").splitlines(True)

files = {}
target = None
hunks = []
i = 0
while i < len(text):
    line = text[i]
    if line.startswith("--- a/"):
        if target is not None:
            files[target] = hunks
        target = line[6:].strip()
        hunks = []
        i += 2  # skip the +++ header
        continue
    if line.startswith("@@"):
        m = re.match(r"@@ -(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@", line)
        assert m, line
        start = int(m.group(1))
        body = []
        i += 1
        while i < len(text) and not text[i].startswith(("@@", "--- a/", "diff ")):
            body.append(text[i])
            i += 1
        # Hunk counts must agree with the body: catches a damaged patch.
        old_n = int(m.group(2)) if m.group(2) is not None else 1
        assert sum(1 for b in body if b[:1] in (" ", "-")) == old_n, line
        hunks.append((start - 1, body, line))
        continue
    i += 1
files[target] = hunks

ok = True
for name, hunks in files.items():
    original = (ROOT / name).read_text(encoding="utf-8-sig").splitlines(True)
    rebuilt = []
    cursor = 0
    for start, body, header in hunks:
        rebuilt.extend(original[cursor:start])
        cursor = start
        for b in body:
            tag, content = b[:1], b[1:]
            if tag == " ":
                assert original[cursor] == content, f"{name}: context mismatch at {cursor + 1}"
                rebuilt.append(content)
                cursor += 1
            elif tag == "-":
                assert original[cursor] == content, f"{name}: removal mismatch at {cursor + 1}"
                cursor += 1
            else:
                rebuilt.append(content)
    rebuilt.extend(original[cursor:])
    edited = (WORK / pathlib.Path(name).name).read_text(encoding="utf-8-sig").splitlines(True)
    same = rebuilt == edited
    ok = ok and same
    print(f"{'ok  ' if same else 'FAIL'} {name}: {len(rebuilt)} lines, "
          f"{len(hunks)} hunk(s), applies cleanly -> {'matches' if same else 'DIFFERS from'} .work/")

print(f"\n{'all four files apply and match' if ok else 'MISMATCH'}")
raise SystemExit(0 if ok else 1)
