#!/usr/bin/env python3
"""
Split engine/lib.rs's inline test modules into engine/tests/ by subject.

Pure code motion: no logic changes, just reorganization.
This version handles test modules scattered throughout the file.
"""

import os
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).parent.parent
LIB_RS = REPO_ROOT / "crates" / "ferrous-engine" / "src" / "lib.rs"
TESTS_DIR = REPO_ROOT / "crates" / "ferrous-engine" / "src" / "tests"

# Grouping: which test modules go into which file
GROUPING = {
    "preview": ["preview_target_gate_tests", "window_preview_clear_tests", "program_studio_penalty_tests",
                "preview_compose_width_tests", "compose_size_tests", "multiview_grid_tests",
                "window_multiview_sheet_tests", "gpu_display_tests", "cursor_overlay_tests"],
    "output": ["output_mode_tests", "stop_notice_tests", "joined_report_tests", "queued_save_tests",
               "quit_tests", "capacity_tests"],
    "encoder": ["nv12_plan_tests", "zero_copy_tests", "encoder_lease_tests", "timing_tests"],
    "link": ["link_gpu_tests", "link_sync_tests", "link_encoder_trouble_tests"],
    "capture": ["browser_capture_size_tests", "source_copy_tests", "stinger_clip_tests",
                "vcam_tests", "vcam_start_tests"],
    "scene": ["idle_tests", "scene_swap_tests", "program_ring_gate_tests"],
    "settings": ["settings_change_tests", "apply_guard_tests"],
    "misc": ["vertical_demand_tests"],
}

def main():
    # Read lib.rs as binary to preserve line endings
    raw_bytes = LIB_RS.read_bytes()
    crlf_count = raw_bytes.count(b"\r\n")
    lf_count = raw_bytes.count(b"\n")
    if crlf_count != lf_count:
        print(f"ABORT: lib.rs has mixed line endings (CRLF={crlf_count}, LF={lf_count})")
        sys.exit(1)
    
    trailing_nl = raw_bytes.endswith(b"\r\n")
    raw = raw_bytes.decode("utf-8")
    lines = raw.splitlines()
    N = len(lines)
    
    # Find all inline test modules
    mods = []
    i = 0
    while i < N:
        line = lines[i]
        if re.match(r'^mod \w+ \{', line):
            name = re.match(r'^mod (\w+) \{', line).group(1)
            depth = 1
            j = i + 1
            while j < N and depth > 0:
                depth += lines[j].count('{') - lines[j].count('}')
                j += 1
            mods.append({"name": name, "start": i, "end": j - 1})  # 0-based indices
            i = j
        else:
            i += 1
    
    print(f"Found {len(mods)} inline test modules")
    
    # Build reverse mapping: module name -> group
    mod_to_group = {}
    for group, mod_names in GROUPING.items():
        for mod_name in mod_names:
            mod_to_group[mod_name] = group
    
    # Check all modules are grouped
    ungrouped = [mod["name"] for mod in mods if mod["name"] not in mod_to_group]
    if ungrouped:
        print(f"ABORT: ungrouped modules: {ungrouped}")
        sys.exit(1)
    
    # Collect chunks for each group
    groups = {group: [] for group in GROUPING.keys()}
    for mod in mods:
        group = mod_to_group[mod["name"]]
        # Extract the module text (including the mod declaration)
        chunk = lines[mod["start"]:mod["end"] + 1]
        groups[group].append({
            "name": mod["name"],
            "start": mod["start"],
            "lines": chunk
        })
    
    # Create tests directory
    TESTS_DIR.mkdir(parents=True, exist_ok=True)
    
    # Write mod.rs
    mod_rs_lines = [
        "//! Engine tests, grouped by subject.",
        "//!",
        "//! Each file collects the test modules that exercise one area of the engine:",
        "//! preview, output, encoder, link, capture, scene, settings, and misc.",
        "",
        "use super::*;",
        "",
    ]
    
    # Add mod declarations (sorted)
    for group in sorted(GROUPING.keys()):
        mod_rs_lines.append(f"mod {group};")
    
    mod_rs_lines.append("")
    
    with open(TESTS_DIR / "mod.rs", "w", encoding="utf-8", newline="") as f:
        f.write("\r\n".join(mod_rs_lines) + "\r\n")
    
    print(f"Wrote {TESTS_DIR / 'mod.rs'}")
    
    # Write each group file
    for group, mod_list in groups.items():
        file_lines = [
            f"//! {group.capitalize()} engine tests.",
            "",
            "use super::*;",
            "",
        ]
        
        # Sort modules by their original position in lib.rs
        mod_list.sort(key=lambda x: x["start"])
        
        for idx, mod in enumerate(mod_list):
            if idx > 0:
                file_lines.append("")
            # Add the module text (strip the #[cfg(test)] attribute if present)
            chunk = mod["lines"]
            # Check if first line is #[cfg(test)]
            if chunk and chunk[0].strip() == "#[cfg(test)]":
                chunk = chunk[1:]
            file_lines.extend(chunk)
        
        with open(TESTS_DIR / f"{group}.rs", "w", encoding="utf-8", newline="") as f:
            f.write("\r\n".join(file_lines) + "\r\n")
        
        print(f"Wrote {TESTS_DIR / (group + '.rs')} ({len(file_lines)} lines)")
    
    # Now surgery on lib.rs: remove each test module individually
    # Build a set of line indices to remove
    lines_to_remove = set()
    for mod in mods:
        # Remove the module and its #[cfg(test)] attribute if present
        start = mod["start"]
        end = mod["end"]
        
        # Check if there's a #[cfg(test)] attribute on the line before
        if start > 0 and lines[start - 1].strip() == "#[cfg(test)]":
            start -= 1
        
        for i in range(start, end + 1):
            lines_to_remove.add(i)
    
    # Build new lib.rs by removing the test modules
    new_lines = []
    for i, line in enumerate(lines):
        if i not in lines_to_remove:
            new_lines.append(line)
    
    # Add `#[cfg(test)] mod tests;` at the end
    # Find a good place to add it (after the last production code)
    # For now, add it at the very end
    new_lines.append("")
    new_lines.append("#[cfg(test)]")
    new_lines.append("mod tests;")
    
    # Write lib.rs
    data = "\r\n".join(new_lines) + ("\r\n" if trailing_nl else "")
    with open(LIB_RS, "w", encoding="utf-8", newline="") as f:
        f.write(data)
    
    print(f"Updated {LIB_RS} ({len(new_lines)} lines)")
    print(f"  Removed {len(lines_to_remove)} lines of test code")
    print(f"  Added 2 lines (mod tests;)")
    
    # Summary
    total_test_lines = sum(len(mod["lines"]) for mod in mods)
    print(f"\nSummary:")
    print(f"  Extracted {len(mods)} test modules ({total_test_lines} lines)")
    print(f"  Into {len(GROUPING)} group files")
    print(f"  lib.rs: {N} -> {len(new_lines)} lines")

if __name__ == "__main__":
    main()
