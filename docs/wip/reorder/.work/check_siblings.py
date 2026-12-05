"""Model of the Sources keyboard reorder, checked against the engine's own semantics.

This is *not* a test of the app (this lane cannot run it). It re-implements the three
pieces the diff relies on, straight from the source:

  * the tree order: ui-qt/enginebridge.cpp buildSourceTree() (group, then members, minus
    everything under a collapsed group);
  * the keyboard target: SourcesPanel.siblingIndex()/siblingEdge() (nearest row with the
    same parent);
  * the commit: SourcesPanel.commitDrop(..., intoGroups = false) -> one
    engineBridge.moveSource(id, engineIndexOf(target)), i.e. ferrous_source_move, which
    removes first and inserts at the index in the post-removal list
    (crates/ferrous-ffi/src/scenes.rs:933-946).

Run:  python docs/wip/reorder/.work/check_siblings.py
"""

from dataclasses import dataclass, field


@dataclass
class Item:
    id: str
    parent: str = ""
    collapsed: bool = False
    children: list = field(default_factory=list)


def make(items):
    # "A" / "G" top level; ("g1", "G") a member of G.
    table = {}
    flat = []
    for entry in items:
        if isinstance(entry, str):
            ident, parent, collapsed = entry, "", False
        elif len(entry) == 2:
            ident, parent = entry
            collapsed = False
        else:
            ident, parent, collapsed = entry
        table[ident] = Item(ident, parent, collapsed)
        flat.append(ident)
    return table, flat


def tree_order(table, flat):
    """buildSourceTree(): parent-based, flat order preserved within a level."""
    at = {ident: i for i, ident in enumerate(flat)}
    parent = {}
    for ident in flat:
        p = table[ident].parent
        parent[ident] = p if p and p in at and p != ident else ""
    top = [i for i in flat if not parent[i]]
    out, placed = [], set()
    stack = list(reversed(top))
    while stack:
        ident = stack.pop()
        if ident in placed:
            continue
        placed.add(ident)
        out.append(ident)
        if table[ident].collapsed:
            continue
        kids = [i for i in flat if parent[i] == ident]
        stack.extend(reversed(kids))
    under_collapsed = set()
    for ident in flat:
        p, hops = parent[ident], 0
        while p and hops < 17:
            if table[p].collapsed:
                under_collapsed.add(ident)
            p, hops = parent[p], hops + 1
    for ident in flat:
        if ident not in placed and ident not in under_collapsed:
            out.append(ident)
    return out, parent


def engine_index(flat, ident):
    return flat.index(ident)


def move_source(flat, ident, index):
    flat.remove(ident)
    flat.insert(index, ident)


def sibling_index(table, parent, rows, current, direction):
    sib = parent[rows[current]]
    at = current + direction
    while 0 <= at < len(rows):
        if parent[rows[at]] == sib:
            return at
        at += direction
    return -1


def sibling_edge(parent, rows, current, last):
    sib = parent[rows[current]]
    order = range(len(rows) - 1, -1, -1) if last else range(len(rows))
    for at in order:
        if parent[rows[at]] == sib:
            return at
    return -1


def key_move(table, flat, ident, target_ident):
    """moveSelectedTo(): locked rows are excluded elsewhere; same-parent guard here."""
    rows, parent = tree_order(table, flat)
    current = rows.index(ident)
    if table[ident].parent != table[target_ident].parent:
        return False, flat
    if target_ident == ident:
        return False, flat
    to = engine_index(flat, target_ident)
    move_source(flat, ident, to)
    return True, flat


def check(name, items, ident, key, expected_siblings):
    table, flat = make(items)
    rows, parent = tree_order(table, flat)
    current = rows.index(ident)
    if key == "down":
        at = sibling_index(table, parent, rows, current, +1)
    elif key == "up":
        at = sibling_index(table, parent, rows, current, -1)
    elif key == "end":
        at = sibling_edge(parent, rows, current, True)
    elif key == "home":
        at = sibling_edge(parent, rows, current, False)
    moved = at >= 0 and at != current
    if moved:
        moved, flat = key_move(table, flat, ident, rows[at])
    rows, parent = tree_order(table, flat)
    sib = [r for r in rows if parent[r] == table[ident].parent]
    ok = sib == expected_siblings and moved == (at >= 0 and at != current)
    print(f"{'ok ' if ok else 'FAIL'} {name:52s} moved={moved!s:5s} "
          f"siblings={','.join(sib):12s} tree={','.join(rows)}")
    return ok


BASE = ["A", ("G", "", False), ("g1", "G"), ("g2", "G"), "B"]
CASES = [
    ("top row down past an expanded group", BASE, "A", "down", ["G", "A", "B"]),
    ("top row up past an expanded group", BASE, "B", "up", ["A", "B", "G"]),
    ("top row down one (plain sibling)", ["A", "B", "C"], "A", "down", ["B", "A", "C"]),
    ("top row up one (plain sibling)", ["A", "B", "C"], "C", "up", ["A", "C", "B"]),
    ("first top-level row, up: no-op", BASE, "A", "up", ["A", "G", "B"]),
    ("last top-level row, down: no-op", BASE, "B", "down", ["A", "G", "B"]),
    ("group down one (block moves)", BASE, "G", "down", ["A", "B", "G"]),
    ("group up one (block moves)", BASE, "G", "up", ["G", "A", "B"]),
    ("child down inside its group", BASE, "g1", "down", ["g2", "g1"]),
    ("child up inside its group", BASE, "g2", "up", ["g2", "g1"]),
    ("first child up: no-op, never leaves group", BASE, "g1", "up", ["g1", "g2"]),
    ("last child down: no-op, never leaves group", BASE, "g2", "down", ["g1", "g2"]),
    ("ctrl+end inside a group", BASE, "g1", "end", ["g2", "g1"]),
    ("ctrl+home inside a group", BASE, "g2", "home", ["g2", "g1"]),
    ("ctrl+end top level past a group", BASE, "A", "end", ["G", "B", "A"]),
    ("ctrl+home top level past a group", BASE, "B", "home", ["B", "A", "G"]),
    ("down past a collapsed group", ["A", ("G", "", True), ("g1", "G"), "B"],
     "A", "down", ["G", "A", "B"]),
    ("up past a collapsed group", ["A", ("G", "", True), ("g1", "G"), "B"],
     "B", "up", ["A", "B", "G"]),
    ("nested: a child's subtree travels with it",
     ["A", ("G", "", False), ("g1", "G"), ("h", "g1"), ("g2", "G"), "B"],
     "g1", "down", ["g2", "g1"]),
]

if __name__ == "__main__":
    results = [check(*case) for case in CASES]
    print(f"\n{sum(results)}/{len(results)} checks passed")
    raise SystemExit(0 if all(results) else 1)
