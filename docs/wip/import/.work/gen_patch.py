import difflib
import pathlib
import sys

root = pathlib.Path(r"D:\Kelbo AI Dashboard Projects\FerrousStudio")
work = root / "docs" / "wip" / "import" / ".work"
files = [
    "crates/ferrous-core/src/import_obs.rs",
    "crates/ferrous-obsimport-ffi/src/report.rs",
    "crates/ferrous-obsimport-ffi/tests/abi.rs",
    "crates/ferrous-obsimport-ffi/README.md",
]

out = []
for rel in files:
    a = (root / rel).read_text(encoding="utf-8").splitlines(keepends=True)
    b = (work / rel).read_text(encoding="utf-8").splitlines(keepends=True)
    if a == b:
        print(f"unchanged: {rel}", file=sys.stderr)
        continue
    diff = difflib.unified_diff(a, b, fromfile=f"a/{rel}", tofile=f"b/{rel}", n=3)
    out.extend(diff)

patch = root / "docs" / "wip" / "import" / "duplicate-names.patch"
patch.write_text("".join(out), encoding="utf-8", newline="\n")
print(f"wrote {patch} ({len(out)} lines)")
