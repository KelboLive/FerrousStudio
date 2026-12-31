#!/usr/bin/env python3
"""
Generate docs/CODE-MAP.md from the current source tree.

Scans all .rs files, extracts line counts and major public items,
and writes a markdown table organized by crate/module.
"""

import os
import re
import sys
from pathlib import Path
from collections import defaultdict

REPO_ROOT = Path(__file__).parent.parent
CRATES_DIR = REPO_ROOT / "crates"
APP_DIR = REPO_ROOT / "app"
OUTPUT_FILE = REPO_ROOT / "docs" / "CODE-MAP.md"

def count_lines(path: Path) -> int:
    """Count lines in a file."""
    try:
        with open(path, encoding="utf-8") as f:
            return sum(1 for _ in f)
    except Exception:
        return 0

def module_doc_summary(path: Path) -> str:
    """
    Return the first non-empty //! module-doc line, or '-' if there is none.
    Used as a fallback so a file with no public items still says what it is about.
    """
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                stripped = line.strip()
                if not stripped.startswith("//!"):
                    break
                text = stripped[3:].strip()
                if text:
                    return text
    except Exception:
        pass
    return "-"

def extract_public_items(path: Path, max_items: int = 10) -> str:
    """
    Extract major items from a Rust file.
    Returns a comma-separated list of item names, or the module-doc summary
    when the file defines no items (e.g. a binary-crate file of pub(super) code).
    """
    try:
        with open(path, encoding="utf-8") as f:
            content = f.read()

        # Match items with any visibility: pub, pub(super), pub(crate), pub(in path).
        # The app/ crate is a binary, so most of its items are pub(super)/private.
        pattern = r'\bpub(?:\([^)]*\))?\s+(?:struct|enum|fn|trait|type)\s+(\w+)'
        items = re.findall(pattern, content)

        # Deduplicate while preserving order
        seen = set()
        unique_items = []
        for item in items:
            if item not in seen:
                seen.add(item)
                unique_items.append(item)

        # Truncate to max_items
        if len(unique_items) > max_items:
            return ", ".join(unique_items[:max_items]) + f", +{len(unique_items) - max_items} more"
        elif unique_items:
            return ", ".join(unique_items)
        else:
            # No items: fall back to the module doc so the map still describes the file.
            return module_doc_summary(path)
    except Exception:
        return "-"

def scan_dir(base_dir: Path) -> list[tuple[str, int, str]]:
    """Scan a directory tree for .rs files, sorted by line count descending."""
    results = []
    if not base_dir.is_dir():
        return results
    for root, _dirs, files in os.walk(base_dir):
        for file in files:
            if not file.endswith(".rs"):
                continue
            file_path = Path(root) / file
            rel_path = file_path.relative_to(REPO_ROOT)
            results.append((str(rel_path), count_lines(file_path), extract_public_items(file_path)))
    results.sort(key=lambda x: x[1], reverse=True)
    return results


def scan_crate(crate_path: Path, crate_name: str) -> list[tuple[str, int, str]]:
    """Scan a crate's src/ directory and return (relative_path, line_count, items)."""
    return scan_dir(crate_path / "src")

def scan_app() -> list[tuple[str, int, str]]:
    """Scan the app directory."""
    results = []
    src_dir = APP_DIR / "src"
    
    if not src_dir.exists():
        return results
    
    for root, dirs, files in os.walk(src_dir):
        for file in files:
            if not file.endswith(".rs"):
                continue
            
            file_path = Path(root) / file
            rel_path = file_path.relative_to(REPO_ROOT)
            lines = count_lines(file_path)
            items = extract_public_items(file_path)
            
            results.append((str(rel_path), lines, items))

    # app/build.rs sits outside src/ but is still app source an agent may need.
    build_rs = APP_DIR / "build.rs"
    if build_rs.exists():
        results.append((str(build_rs.relative_to(REPO_ROOT)), count_lines(build_rs),
                        extract_public_items(build_rs)))

    results.sort(key=lambda x: x[1], reverse=True)
    return results

def build_content() -> tuple[str, int, int]:
    """Scan the tree and return the CODE-MAP.md text plus file counts."""
    print("Scanning source tree...")
    
    # Scan app
    app_files = scan_app()

    # Scan all crates: src/ plus the top-level examples/ and tests/ trees, which
    # hold the stress harnesses and integration tests an agent looks for first.
    crate_data = {}
    crate_extras: dict[str, dict[str, list]] = {}
    for crate_dir in sorted(CRATES_DIR.iterdir()):
        if not crate_dir.is_dir():
            continue
        if not (crate_dir / "src").exists():
            continue
        crate_name = crate_dir.name
        files = scan_crate(crate_dir, crate_name)
        if files:
            crate_data[crate_name] = files
        extras = {}
        for kind in ("examples", "tests"):
            rows = scan_dir(crate_dir / kind)
            if rows:
                extras[kind] = rows
        if extras:
            crate_extras[crate_name] = extras

    # Workspace members outside crates/: the OBS helper and the plugin examples.
    extra_members: dict[str, list] = {}
    for rel in ("tools/obs-host", "plugins/example", "plugins/vst3-test-gain"):
        rows = scan_dir(REPO_ROOT / rel / "src")
        if rows:
            extra_members[rel] = rows
    
    # Generate markdown
    lines = []
    lines.append("# Code map")
    lines.append("")
    lines.append("Generated from the current tree; one row per source file, with its size and the public items that")
    lines.append("define it. Use this to find the right file before grepping the whole repository - reading large")
    lines.append("files is the most expensive thing a task can do.")
    lines.append("")
    all_rows = list(app_files)
    for rows in crate_data.values():
        all_rows.extend(rows)
    for extras in crate_extras.values():
        for rows in extras.values():
            all_rows.extend(rows)
    for rows in extra_members.values():
        all_rows.extend(rows)
    lines.append(f"**Total .rs files:** {len(all_rows)}")
    lines.append(f"**Total lines:** {sum(x[1] for x in all_rows):,}")
    lines.append("")
    
    # App section
    if app_files:
        lines.append("## app")
        lines.append("")
        lines.append("| file | lines | what it holds |")
        lines.append("|---|---:|---|")
        for rel_path, line_count, items in app_files:
            lines.append(f"| `{rel_path}` | {line_count} | {items} |")
        lines.append("")
    
    def emit_table(rows: list) -> None:
        lines.append("| file | lines | what it holds |")
        lines.append("|---|---:|---|")
        for rel_path, line_count, items in rows:
            lines.append(f"| `{rel_path}` | {line_count} | {items} |")
        lines.append("")

    # Crate sections
    for crate_name, files in sorted(crate_data.items()):
        lines.append(f"## {crate_name}")
        lines.append("")
        emit_table(files)
        for kind, rows in sorted(crate_extras.get(crate_name, {}).items()):
            lines.append(f"### {crate_name}/{kind}")
            lines.append("")
            emit_table(rows)

    # Workspace members outside crates/
    for rel, rows in sorted(extra_members.items()):
        lines.append(f"## {rel}")
        lines.append("")
        emit_table(rows)

    return "\n".join(lines), len(all_rows), len(all_rows) - len(app_files)


def main():
    """Generate the code map, or with --check only verify it is up to date."""
    check = "--check" in sys.argv[1:]
    content, n_total, n_non_app = build_content()
    if check:
        try:
            current = OUTPUT_FILE.read_text(encoding="utf-8")
        except OSError:
            current = None
        if current != content:
            print(
                f"{OUTPUT_FILE.relative_to(REPO_ROOT)} is stale: "
                "run `python tools/generate-code-map.py` and commit the result.",
                file=sys.stderr,
            )
            sys.exit(1)
        print(f"{OUTPUT_FILE.relative_to(REPO_ROOT)} is up to date.")
        return
    OUTPUT_FILE.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT_FILE.write_text(content, encoding="utf-8")
    print(f"Generated {OUTPUT_FILE.relative_to(REPO_ROOT)}")
    print(f"  {n_total} files total ({n_non_app} outside app/src)")


if __name__ == "__main__":
    main()