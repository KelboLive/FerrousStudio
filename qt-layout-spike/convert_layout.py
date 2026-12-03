#!/usr/bin/env python3
"""Convert a Ferrous Studio RON dock layout into a KDDockWidgets 2.5.1 layout plan.

The Ferrous layout is a small RON serialisation of ``egui_stack::DockState``.
KDDockWidgets' ``LayoutSaver`` format is a JSON tree of ``ItemBoxContainer``
nodes, tab groups ("frames") and ``DockWidget`` records.  This script

  * parses the RON subset actually produced by ``app/src/layout.rs``,
  * builds a neutral layout model (the "plan"),
  * emits the KDDockWidgets LayoutSaver JSON, a wrapper envelope carrying
    provenance + a failure report, or the plan itself,
  * and validates the generated KDDW JSON against the rules that
    ``LayoutSaver`` / ``Layout::deserialize`` enforce in v2.5.1.

It is deliberately dependency-free (Python 3.9+ standard library only).
Run ``python convert_layout.py --self-test`` for the built-in checks.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import sys
from dataclasses import dataclass, field
from typing import Any, Dict, Iterable, List, Optional, Sequence, Tuple

TOOL_NAME = "convert_layout.py"
TOOL_VERSION = "0.1.0"

KDDW_VERSION = "2.5.1"
KDDW_SERIALIZATION_VERSION = 3  # LayoutSaver_p.h: KDDOCKWIDGETS_SERIALIZATION_VERSION

# The canvas is the main window's *drop area* (layout body), not the outer
# window.  KDDW rescales the root item to the real size on restore, so only
# ratios matter.  These defaults are just a sane, screen-independent frame.
DEFAULT_CANVAS = (1440, 820)
DEFAULT_WINDOW = (1440, 900)
DEFAULT_SCREEN = (2560, 1440)
SEPARATOR = 5  # KDDW Core::Item::layoutSpacing in 2.5.1

MAIN_WINDOW_NAME = "FerrousMain"

# ---------------------------------------------------------------------------
# Dock registry
# ---------------------------------------------------------------------------

# Mirrors app/src/layout.rs.  Order is the order used for View -> Docks and is
# reused here so generated layouts and "closed" lists are stable.
DOCK_ORDER = [
    "Preview",
    "Vertical",
    "Scenes",
    "Sources",
    "Controls",
    "Mixer",
    "Properties",
    "Stats",
    "Performance",
    "TikTok",
    "TikTokChat",
    "Soundboard",
]

DOCK_META = {
    "Preview": ("preview", "Preview"),
    "Vertical": ("vertical", "Vertical Canvas"),
    "Scenes": ("scenes", "Scenes"),
    "Sources": ("sources", "Sources"),
    "Controls": ("controls", "Controls"),
    "Mixer": ("mixer", "Audio Mixer"),
    "Properties": ("properties", "Properties"),
    "Stats": ("stats", "Stats"),
    "Performance": ("performance", "Performance Monitor"),
    "TikTok": ("tiktok", "TikTok LIVE"),
    "TikTokChat": ("tiktok-chat", "TikTok LIVE Chat"),
    "Soundboard": ("soundboard", "Soundboard"),
}

DOCK_ALIASES = {
    "TikTokChat": "TikTokChat",
    "TiktokChat": "TikTokChat",
}

PRESETS = ("ferrous", "classic", "analytics", "vertical", "simple")


# ---------------------------------------------------------------------------
# Minimal RON reader
# ---------------------------------------------------------------------------


class RonError(Exception):
    pass


@dataclass(frozen=True)
class Sym:
    """A bare identifier: a unit enum variant or ``None``."""

    name: str


@dataclass(frozen=True)
class Variant:
    """``Name(payload)``: an enum variant / newtype variant with a payload."""

    name: str
    value: Any


class _RonReader:
    """A forgiving reader for the RON that ``ron::to_string`` emits here.

    It understands structs with named fields, tuples, lists, strings, numbers,
    booleans, ``Some``/``None`` and enum variants.  It is intentionally not a
    complete RON implementation; the target grammar is the DockState tree.
    """

    _IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
    _NUMBER = re.compile(r"[+-]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?")

    def __init__(self, text: str):
        self.text = text
        self.i = 0
        self.n = len(text)

    # -- low level -----------------------------------------------------
    def error(self, msg: str) -> RonError:
        line = self.text.count("\n", 0, self.i) + 1
        col = self.i - self.text.rfind("\n", 0, self.i)
        return RonError(f"{msg} at line {line}, column {col}")

    def skip(self) -> None:
        while self.i < self.n:
            c = self.text[self.i]
            if c.isspace():
                self.i += 1
            elif self.text.startswith("//", self.i):
                end = self.text.find("\n", self.i)
                self.i = self.n if end < 0 else end + 1
            elif self.text.startswith("/*", self.i):
                end = self.text.find("*/", self.i + 2)
                if end < 0:
                    raise self.error("unterminated block comment")
                self.i = end + 2
            elif self.text.startswith("#!", self.i):
                end = self.text.find("\n", self.i)
                self.i = self.n if end < 0 else end + 1
            else:
                break

    def peek(self) -> str:
        self.skip()
        return self.text[self.i] if self.i < self.n else ""

    def take(self, expected: str) -> None:
        if self.peek() != expected:
            raise self.error(f"expected {expected!r}")
        self.i += 1

    def ident(self) -> str:
        self.skip()
        m = self._IDENT.match(self.text, self.i)
        if not m:
            raise self.error("expected an identifier")
        self.i = m.end()
        return m.group(0)

    def string(self) -> str:
        self.take('"')
        out: List[str] = []
        while self.i < self.n:
            c = self.text[self.i]
            self.i += 1
            if c == '"':
                return "".join(out)
            if c != "\\":
                out.append(c)
                continue
            if self.i >= self.n:
                break
            esc = self.text[self.i]
            self.i += 1
            simple = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", "\\": "\\", '"': '"', "'": "'"}
            if esc in simple:
                out.append(simple[esc])
            elif esc == "u":
                if self.i < self.n and self.text[self.i] == "{":
                    end = self.text.find("}", self.i)
                    if end < 0:
                        raise self.error("unterminated \\u escape")
                    out.append(chr(int(self.text[self.i + 1 : end], 16)))
                    self.i = end + 1
                else:
                    out.append(chr(int(self.text[self.i : self.i + 4], 16)))
                    self.i += 4
            else:
                raise self.error(f"unknown escape \\{esc}")
        raise self.error("unterminated string")

    def number(self) -> Any:
        self.skip()
        m = self._NUMBER.match(self.text, self.i)
        if not m:
            raise self.error("expected a number")
        self.i = m.end()
        raw = m.group(0)
        if any(ch in raw for ch in ".eE"):
            return float(raw)
        return int(raw)

    # -- values --------------------------------------------------------
    def value(self) -> Any:
        c = self.peek()
        if c == "[":
            return self._list()
        if c == "(":
            return self._paren()
        if c == "{":
            return self._map()
        if c == '"':
            return self.string()
        if c == "-" or c == "+" or c.isdigit():
            self.skip()
            # -inf / +inf are separate tokens in RON.
            save = self.i
            sign = ""
            if self.text[self.i] in "+-":
                sign = self.text[self.i]
                self.i += 1
            m = self._IDENT.match(self.text, self.i)
            if m and m.group(0) in ("inf", "NaN"):
                self.i = m.end()
                if m.group(0) == "NaN":
                    return float("nan")
                return float("-inf") if sign == "-" else float("inf")
            self.i = save
            return self.number()
        name = self.ident()
        if name == "true":
            return True
        if name == "false":
            return False
        if name in ("inf", "NaN"):
            return float("nan") if name == "NaN" else float("inf")
        if self.peek() == "(":
            return Variant(name, self._paren())
        return Sym(name)

    def _list(self) -> List[Any]:
        self.take("[")
        out: List[Any] = []
        while True:
            if self.peek() == "]":
                self.i += 1
                return out
            out.append(self.value())
            c = self.peek()
            if c == ",":
                self.i += 1
                continue
            if c == "]":
                self.i += 1
                return out
            raise self.error("expected ',' or ']'")

    def _map(self) -> Dict[Any, Any]:
        self.take("{")
        out: Dict[Any, Any] = {}
        while True:
            if self.peek() == "}":
                self.i += 1
                return out
            key = self.value()
            self.take(":")
            out[key] = self.value()
            c = self.peek()
            if c == ",":
                self.i += 1
                continue
            if c == "}":
                self.i += 1
                return out
            raise self.error("expected ',' or '}'")

    def _paren(self) -> Any:
        self.take("(")
        items: List[Any] = []
        fields: Dict[str, Any] = {}
        named = False
        while True:
            if self.peek() == ")":
                self.i += 1
                break
            # A struct field starts with `ident:`.
            save = self.i
            is_field = False
            if self._IDENT.match(self.text, self.i):
                name = self.ident()
                if self.peek() == ":":
                    self.i += 1
                    named = True
                    fields[name] = self.value()
                    is_field = True
            if not is_field:
                self.i = save
                if named:
                    raise self.error("positional value after named fields")
                items.append(self.value())
            c = self.peek()
            if c == ",":
                self.i += 1
                continue
            if c == ")":
                self.i += 1
                break
            raise self.error("expected ',' or ')'")
        if named and items:
            raise self.error("mixed named and positional fields")
        return fields if named else items

    def parse(self) -> Any:
        v = self.value()
        self.skip()
        if self.i != self.n:
            raise self.error("trailing data")
        return v


def parse_ron(text: str) -> Any:
    return _RonReader(text).parse()


# -- access helpers ---------------------------------------------------------


def unwrap(payload: Any) -> Any:
    """Strip RON's tuple/newtype wrappers: ``Some((1))`` -> ``1``."""
    while isinstance(payload, list) and len(payload) == 1:
        payload = payload[0]
    return payload


def as_dict(payload: Any) -> Dict[str, Any]:
    payload = unwrap(payload)
    if isinstance(payload, dict):
        return payload
    raise RonError(f"expected a struct, got {type(payload).__name__}")


def as_list(payload: Any) -> List[Any]:
    if isinstance(payload, list):
        return payload
    raise RonError(f"expected a tuple/list, got {type(payload).__name__}")


def opt_int(payload: Any) -> Optional[int]:
    if isinstance(payload, Variant) and payload.name == "Some":
        v = unwrap(payload.value)
        return int(v)
    if isinstance(payload, Sym) and payload.name == "None":
        return None
    if payload is None:
        return None
    return int(unwrap(payload))


def variant_name(v: Any) -> str:
    if isinstance(v, Variant):
        return v.name
    if isinstance(v, Sym):
        return v.name
    raise RonError(f"expected an enum variant, got {v!r}")


def variant_value(v: Any) -> Any:
    if isinstance(v, Variant):
        return v.value
    if isinstance(v, Sym):
        return None
    raise RonError(f"expected an enum variant, got {v!r}")


# ---------------------------------------------------------------------------
# Dock references and parsed layout
# ---------------------------------------------------------------------------


@dataclass
class DockRef:
    enum: str
    uid: str
    title: str
    custom_id: Optional[int] = None

    @property
    def key(self) -> str:
        return self.uid


def dock_from_tab(tab: Any) -> DockRef:
    if isinstance(tab, Sym):
        enum = tab.name
        if enum in DOCK_ALIASES:
            enum = DOCK_ALIASES[enum]
        meta = DOCK_META.get(enum)
        if meta:
            return DockRef(enum=enum, uid=meta[0], title=meta[1])
        # Forward compatibility: a dock added after this converter was written.
        uid = re.sub(r"(?<!^)(?=[A-Z])", "-", enum).lower()
        return DockRef(enum=enum, uid=uid, title=enum)
    if isinstance(tab, Variant) and tab.name == "Custom":
        custom_id = int(unwrap(tab.value))
        return DockRef(
            enum="Custom",
            uid=f"custom-{custom_id}",
            title="Custom Dock",
            custom_id=custom_id,
        )
    raise RonError(f"unknown tab value {tab!r}")


@dataclass
class Rect:
    x: float
    y: float
    w: float
    h: float

    @staticmethod
    def from_ron(value: Any) -> Optional["Rect"]:
        if not isinstance(value, dict):
            return None
        mn = value.get("min")
        mx = value.get("max")
        if not isinstance(mn, dict) or not isinstance(mx, dict):
            return None
        try:
            x = float(mn["x"])
            y = float(mn["y"])
            x2 = float(mx["x"])
            y2 = float(mx["y"])
        except (KeyError, TypeError, ValueError):
            return None
        return Rect(x, y, x2 - x, y2 - y)

    def finite_positive(self) -> bool:
        return all(math.isfinite(v) for v in (self.x, self.y, self.w, self.h)) and self.w > 0 and self.h > 0

    def as_kddw(self) -> Dict[str, int]:
        return {
            "x": int(round(self.x)),
            "y": int(round(self.y)),
            "width": max(1, int(round(self.w))),
            "height": max(1, int(round(self.h))),
        }

    def scaled(self, sx: float, sy: float) -> "Rect":
        return Rect(self.x * sx, self.y * sy, self.w * sx, self.h * sy)


@dataclass
class Leaf:
    docks: List[DockRef]
    active: int
    rect: Optional[Rect]
    viewport: Optional[Rect]
    scroll: float
    collapsed: bool
    tab_bar_hidden: bool
    source_index: int = -1
    # Filled in by assign_geometry:
    geometry: Optional[Rect] = None  # parent-relative (KDDW sizingInfo)
    abs_geometry: Optional[Rect] = None  # window-relative (KDDW frame geometry)
    parent_share: float = 0.0
    group_id: str = ""
    item_index: int = -1
    surface_index: int = 0


@dataclass
class Split:
    orientation: str  # "horizontal" | "vertical"
    children: List[Tuple[float, Any]]  # (share, Leaf|Split)
    rect: Optional[Rect] = None
    fully_collapsed: bool = False
    source_index: int = -1
    geometry: Optional[Rect] = None  # parent-relative (KDDW sizingInfo)
    abs_geometry: Optional[Rect] = None  # window-relative (KDDW frame geometry)
    parent_share: float = 0.0
    surface_index: int = 0


Node = Any  # Leaf | Split


@dataclass
class Surface:
    kind: str  # "main" | "window"
    root: Optional[Node]
    window_rect: Optional[Rect] = None
    minimized: bool = False
    index: int = 0


@dataclass
class DockState:
    surfaces: List[Surface]
    focused_surface: Optional[int] = None


@dataclass
class ParseIssues:
    errors: List[str] = field(default_factory=list)
    notes: Dict[str, int] = field(default_factory=dict)
    examples: Dict[str, str] = field(default_factory=dict)
    share_rewrites: int = 0

    def note(self, key: str, detail: str = "") -> None:
        self.notes[key] = self.notes.get(key, 0) + 1
        if detail and key not in self.examples:
            self.examples[key] = detail


def parse_dock_state(text: str) -> Tuple[DockState, ParseIssues]:
    root = parse_ron(text)
    if not isinstance(root, dict):
        raise RonError("layout root is not a struct")
    issues = ParseIssues()
    surfaces = root.get("surfaces")
    if not isinstance(surfaces, list):
        raise RonError("layout has no 'surfaces' list")
    parsed: List[Surface] = []
    for si, surface in enumerate(surfaces):
        kind = variant_name(surface)
        if kind == "Empty":
            continue
        if kind == "Main":
            tree = as_dict(variant_value(surface))
            node = _parse_tree(tree, si, issues)
            parsed.append(Surface("main", node, index=si))
        elif kind == "Window":
            payload = as_list(variant_value(surface))
            if len(payload) == 1 and isinstance(payload[0], list) and len(payload[0]) == 2:
                payload = payload[0]
            if len(payload) != 2:
                raise RonError("Window surface does not have (tree, state)")
            tree = as_dict(payload[0])
            state = as_dict(payload[1]) if isinstance(unwrap(payload[1]), dict) else {}
            node = _parse_tree(tree, si, issues)
            rect = None
            screen = state.get("screen_rect")
            if isinstance(screen, Variant) and screen.name == "Some":
                rect = Rect.from_ron(unwrap(screen.value))
            minimized = bool(state.get("minimized", False))
            parsed.append(Surface("window", node, rect, minimized, index=si))
        else:
            issues.note("unknown_surface", kind)
    if not parsed:
        raise RonError("layout has no non-empty surfaces")
    main_count = sum(1 for s in parsed if s.kind == "main")
    if main_count > 1:
        issues.note("multiple_main_surfaces", f"{main_count} Main surfaces")
    focused = opt_int(root.get("focused_surface"))
    return DockState(parsed, focused), issues


def _parse_tree(tree: Dict[str, Any], surface_index: int, issues: ParseIssues) -> Optional[Node]:
    raw_nodes = tree.get("nodes")
    if not isinstance(raw_nodes, list) or not raw_nodes:
        return None
    seen: set = set()

    def build(index: int, depth: int = 0) -> Optional[Node]:
        if depth > 200:
            raise RonError("layout tree is cyclic or too deep")
        if index in seen:
            raise RonError("layout tree references the same node twice")
        if index < 0 or index >= len(raw_nodes):
            raise RonError(f"node index {index} out of range")
        seen.add(index)
        raw = raw_nodes[index]
        kind = variant_name(raw)
        if kind == "Empty":
            return None
        if kind == "Leaf":
            d = as_dict(variant_value(raw))
            tabs = d.get("tabs") or []
            if not isinstance(tabs, list):
                raise RonError("leaf tabs is not a list")
            docks = []
            for tab in tabs:
                try:
                    docks.append(dock_from_tab(tab))
                except RonError as exc:
                    issues.errors.append(str(exc))
            active = opt_int(d.get("active")) or 0
            if docks and not (0 <= active < len(docks)):
                issues.note("active_clamped", f"leaf {index}: {active} -> 0")
                active = 0
            leaf = Leaf(
                docks=docks,
                active=active,
                rect=Rect.from_ron(d.get("rect")),
                viewport=Rect.from_ron(d.get("viewport")),
                scroll=float(d.get("scroll", 0.0) or 0.0),
                collapsed=bool(d.get("collapsed", False)),
                tab_bar_hidden=bool(d.get("tab_bar_hidden", False)),
                source_index=index,
                surface_index=surface_index,
            )
            if not docks:
                issues.note("empty_leaf", f"leaf {index}")
                return None
            if leaf.scroll:
                issues.note("scroll_state", f"leaf {index}: {leaf.scroll}")
            if leaf.collapsed:
                issues.note("collapsed_leaf", f"leaf {index}")
            if leaf.tab_bar_hidden:
                issues.note("tab_bar_hidden", f"leaf {index}")
            if leaf.viewport:
                issues.note("viewport_insets", f"leaf {index}")
            return leaf
        if kind == "Linear":
            d = as_dict(variant_value(raw))
            direction = variant_name(d.get("dir", Sym("Horizontal")))
            children_raw = d.get("children") or []
            shares_raw = d.get("shares") or []
            if not shares_raw and children_raw:
                issues.note("zero_shares", f"linear {index}")
                shares_raw = [1.0 / len(children_raw)] * len(children_raw)
            if len(children_raw) != len(shares_raw):
                raise RonError(f"linear node {index} has mismatched children/shares")
            shares: List[float] = []
            for s in shares_raw:
                try:
                    v = float(s)
                except (TypeError, ValueError):
                    v = 0.0
                if not math.isfinite(v) or v < 0:
                    v = 0.0
                shares.append(v)
            total = sum(shares)
            if total <= 0:
                shares = [1.0 / len(shares)] * len(shares)
                issues.note("zero_shares", f"linear {index}")
            else:
                # Keep the original values when they already sum to 1.
                if abs(total - 1.0) > 1e-4:
                    issues.share_rewrites += 1
                shares = [s / total for s in shares]
            children: List[Tuple[float, Node]] = []
            for share, child_index in zip(shares, children_raw):
                try:
                    ci = int(unwrap(child_index))
                except (TypeError, ValueError):
                    raise RonError(f"bad child index in linear node {index}")
                child = build(ci, depth + 1)
                if child is not None:
                    children.append((share, child))
            if not children:
                issues.note("empty_split", f"linear {index}")
                return None
            orientation = "horizontal" if direction == "Horizontal" else "vertical"
            if direction not in ("Horizontal", "Vertical"):
                issues.note("unknown_direction", str(direction))
            split = Split(
                orientation=orientation,
                children=children,
                rect=Rect.from_ron(d.get("rect")),
                fully_collapsed=bool(d.get("fully_collapsed", False)),
                source_index=index,
                surface_index=surface_index,
            )
            if split.fully_collapsed:
                issues.note("collapsed_split", f"linear {index}")
            return split
        if kind == "Grid":
            d = as_dict(variant_value(raw))
            issues.note("grid_approximated", f"grid {index}")
            return _grid_to_split(d, build, issues, index, surface_index)
        raise RonError(f"unknown node variant {kind}")

    return build(0)


def _remove_dock(node: Optional[Node], uid: str) -> Tuple[Optional[Node], int]:
    """Remove one dock from a tree, pruning empty leaves/splits."""
    if node is None:
        return None, 0
    if isinstance(node, Leaf):
        before = len(node.docks)
        node.docks = [d for d in node.docks if d.uid != uid]
        removed = before - len(node.docks)
        if removed and node.active >= len(node.docks):
            node.active = max(0, len(node.docks) - 1)
        return (None if not node.docks else node), removed
    assert isinstance(node, Split)
    removed = 0
    kept: List[Tuple[float, Node]] = []
    for share, child in node.children:
        new_child, n = _remove_dock(child, uid)
        removed += n
        if new_child is not None:
            kept.append((share, new_child))
    if not kept:
        return None, removed
    if len(kept) == 1:
        return kept[0][1], removed
    node.children = kept
    return node, removed


def apply_layout_rev(state: DockState, rev: int, issues: ParseIssues) -> None:
    """Replay the one structural migration in app/src/layout.rs.

    layout_rev 1 closed Properties when properties moved to the source
    right-click menu.  rev 2 only changes simple_mode, which is not in the
    tree.  Converters normally receive an already-migrated RON; this keeps a
    pre-rev-1 profile honest if it is converted directly.
    """
    if rev >= 1:
        return
    total = 0
    for surface in state.surfaces:
        surface.root, n = _remove_dock(surface.root, "properties")
        total += n
    if total:
        issues.note("properties_closed_migration", f"layout_rev {rev} -> 1")


def _grid_to_split(d: Dict[str, Any], build, issues: ParseIssues, index: int, surface_index: int) -> Optional[Node]:
    """Approximate a GridNode with nested linear containers.

    KDDW has no grid container.  egui grids are row/column uniform enough that
    a horizontal row of vertical columns (or vice versa) preserves the order
    and the intended shape.  This is flagged as an approximation.
    """
    children_raw = d.get("children") or []
    nodes: List[Node] = []
    for ci in children_raw:
        child = build(int(unwrap(ci)), 1)
        if child is not None:
            nodes.append(child)
    if not nodes:
        return None

    layout = d.get("layout", Sym("Auto"))
    if isinstance(layout, Variant) and layout.name == "Columns":
        cols = max(1, int(unwrap(layout.value)))
    else:
        cols = max(1, int(math.ceil(math.sqrt(len(nodes)))))
    cols = min(cols, len(nodes))
    rows = int(math.ceil(len(nodes) / cols))

    col_shares = _clean_shares(d.get("col_shares"), cols, issues, f"grid {index} columns")
    row_shares = _clean_shares(d.get("row_shares"), rows, issues, f"grid {index} rows")

    columns: List[Tuple[float, Node]] = []
    for c in range(cols):
        cells = nodes[c::cols]  # row-major source order
        if len(cells) == 1:
            cell_node = cells[0]
        else:
            pairs = []
            for r, cell in enumerate(cells):
                pairs.append((row_shares[r] if r < len(row_shares) else 1.0 / len(cells), cell))
            cell_node = Split("vertical", pairs, surface_index=surface_index)
        columns.append((col_shares[c] if c < len(col_shares) else 1.0 / cols, cell_node))

    if len(columns) == 1:
        return columns[0][1]
    return Split("horizontal", columns, surface_index=surface_index)


def _clean_shares(raw: Any, count: int, issues: ParseIssues, label: str) -> List[float]:
    values: List[float] = []
    if isinstance(raw, list):
        for v in raw:
            try:
                f = float(v)
            except (TypeError, ValueError):
                f = 0.0
            values.append(f if math.isfinite(f) and f >= 0 else 0.0)
    if len(values) != count or sum(values) <= 0:
        issues.note("zero_shares", label)
        return [1.0 / count] * count
    total = sum(values)
    return [v / total for v in values]


# ---------------------------------------------------------------------------
# Presets (mirrors Preset::build in app/src/layout.rs)
# ---------------------------------------------------------------------------


class PLeaf:
    def __init__(self, docks: Sequence[DockRef]):
        self.docks = list(docks)
        self.parent: Optional["PSplit"] = None


class PSplit:
    def __init__(self, orientation: str, children: List[Node], shares: List[float]):
        self.orientation = orientation
        self.children = children
        self.shares = shares
        self.parent: Optional["PSplit"] = None
        for c in children:
            c.parent = self


class PresetBuilder:
    def __init__(self, first: Sequence[DockRef]):
        self.root: Node = PLeaf(first)

    def split(self, parent: Node, direction: str, fraction: float, docks: Sequence[DockRef]) -> Tuple[Node, Node]:
        """Same semantics as egui_stack::Tree::split / split_left/right/..."""
        orientation = "horizontal" if direction in ("left", "right") else "vertical"
        new_first = direction in ("left", "above")
        new = PLeaf(docks)
        grand = parent.parent
        if grand is not None and grand.orientation == orientation:
            idx = grand.children.index(parent)
            old_share = grand.shares[idx]
            a = old_share * fraction
            b = old_share * (1.0 - fraction)
            if new_first:
                grand.children[idx : idx + 1] = [new, parent]
            else:
                grand.children[idx : idx + 1] = [parent, new]
            grand.shares[idx : idx + 1] = [a, b]
            new.parent = grand
            return parent, new

        holder = PSplit(orientation, [], [])
        if new_first:
            holder.children = [new, parent]
        else:
            holder.children = [parent, new]
        holder.shares = [fraction, 1.0 - fraction]
        if grand is None:
            self.root = holder
        else:
            idx = grand.children.index(parent)
            grand.children[idx] = holder
            holder.parent = grand
        parent.parent = holder
        new.parent = holder
        return parent, new


def _dock(enum: str) -> DockRef:
    meta = DOCK_META[enum]
    return DockRef(enum, meta[0], meta[1])


def preset_state(name: str) -> DockState:
    name = name.lower()
    if name not in PRESETS:
        raise ValueError(f"unknown preset {name!r}; choose from {', '.join(PRESETS)}")
    b = PresetBuilder([_dock("Preview")])
    preview = b.root

    def ember(controls_fraction: float) -> Node:
        center, left = b.split(preview, "left", 0.19, [_dock("Scenes")])
        b.split(left, "below", 0.42, [_dock("Sources")])
        center, right = b.split(center, "right", 0.74, [_dock("Controls")])
        b.split(right, "below", controls_fraction, [_dock("Mixer")])
        return center

    if name in ("ferrous", "simple"):
        ember(0.40 if name == "simple" else 0.30)
    elif name == "classic":
        _, row = b.split(preview, "below", 0.66, [_dock("Scenes")])
        _, b2 = b.split(row, "right", 0.18, [_dock("Sources")])
        _, b3 = b.split(b2, "right", 0.30, [_dock("Mixer")])
        b.split(b3, "right", 0.62, [_dock("Controls")])
    elif name == "analytics":
        center = ember(0.30)
        _, stats = b.split(center, "below", 0.60, [_dock("Stats")])
        b.split(stats, "right", 0.48, [_dock("Performance")])
    elif name == "vertical":
        center = ember(0.30)
        b.split(center, "right", 0.66, [_dock("Vertical")])
    model = _preset_to_model(b.root, ParseIssues())
    return DockState([Surface("main", model, index=0)])


def _preset_to_model(pnode: Node, issues: ParseIssues) -> Node:
    if isinstance(pnode, PLeaf):
        return Leaf(
            docks=list(pnode.docks),
            active=0,
            rect=None,
            viewport=None,
            scroll=0.0,
            collapsed=False,
            tab_bar_hidden=False,
        )
    children = [(float(share), _preset_to_model(child, issues)) for share, child in zip(pnode.shares, pnode.children)]
    return Split(pnode.orientation, children)


# ---------------------------------------------------------------------------
# Geometry + layout model
# ---------------------------------------------------------------------------


def assign_geometry(
    node: Node,
    rect: Rect,
    share: float,
    issues: ParseIssues,
    abs_origin: Tuple[float, float] = (0.0, 0.0),
) -> None:
    node.geometry = rect
    node.abs_geometry = Rect(abs_origin[0] + rect.x, abs_origin[1] + rect.y, rect.w, rect.h)
    node.parent_share = share
    if isinstance(node, Leaf):
        return
    assert isinstance(node, Split)
    n = len(node.children)
    total = sum(max(0.0, s) for s, _ in node.children)
    if total <= 0:
        shares = [1.0 / n] * n
    else:
        shares = [max(0.0, s) / total for s, _ in node.children]
    horizontal = node.orientation == "horizontal"
    usable = (rect.w if horizontal else rect.h) - SEPARATOR * (n - 1)
    usable = max(float(n), usable)
    # Child geometry is parent-relative: every container's children start at
    # (0, 0) in its own coordinate space, even when the container itself sits
    # at x=1139 in its parent.
    cursor = 0.0
    placed = 0.0
    for i, ((_old_share, child), share) in enumerate(zip(node.children, shares)):
        length = usable * share if i < n - 1 else max(1.0, (rect.w if horizontal else rect.h) - placed)
        if horizontal:
            child_rect = Rect(cursor, 0.0, length, rect.h)
        else:
            child_rect = Rect(0.0, cursor, rect.w, length)
        assign_geometry(
            child,
            child_rect,
            share,
            issues,
            (node.abs_geometry.x, node.abs_geometry.y) if node.abs_geometry else abs_origin,
        )
        cursor += length + SEPARATOR
        placed += length + (SEPARATOR if i < n - 1 else 0.0)
    # Snap the last child to the far edge to absorb rounding/separator drift.
    if node.children:
        last = node.children[-1][1]
        lg = last.geometry
        assert lg is not None
        if horizontal:
            lg.w = max(1.0, rect.w - lg.x)
        else:
            lg.h = max(1.0, rect.h - lg.y)


def prepare_model(state: DockState, canvas: Tuple[int, int], issues: ParseIssues) -> DockState:
    """Fill in geometry for every surface, using shares (not saved rects).

    Saved RON rects are in egui points at the old window size and can be stale
    or off-screen.  Shares are the durable part of the layout; KDDW rescales
    the root on restore anyway.  Rects are only used for diagnostics.
    """
    for surface in state.surfaces:
        if surface.root is None:
            continue
        if surface.kind == "window":
            wr = surface.window_rect
            if wr is None or not wr.finite_positive():
                wr = Rect(200.0, 150.0, 480.0, 400.0)
                issues.note("floating_geometry_default", f"surface {surface.index}")
            # KDDW's floating layout is the client area; leave room for the
            # title bar so the summed geometry is plausible.
            content = Rect(0.0, 0.0, max(200.0, wr.w), max(120.0, wr.h - 30.0))
        else:
            content = Rect(0.0, 0.0, float(canvas[0]), float(canvas[1]))
        assign_geometry(surface.root, content, 0.0, issues)
    return state


# ---------------------------------------------------------------------------
# Plan generation
# ---------------------------------------------------------------------------


def _plan_node(node: Node) -> Dict[str, Any]:
    if isinstance(node, Leaf):
        return {
            "type": "tabs",
            "docks": [d.uid for d in node.docks],
            "titles": [d.title for d in node.docks],
            "active": node.active,
            "rect": _rect_json(node.abs_geometry),
            "sourceNode": node.source_index,
        }
    assert isinstance(node, Split)
    return {
        "type": "split",
        "orientation": node.orientation,
        "rect": _rect_json(node.abs_geometry),
        "children": [
            {"share": round(share, 8), "node": _plan_node(child)} for share, child in node.children
        ],
    }


def _rect_json(rect: Optional[Rect]) -> Optional[Dict[str, int]]:
    return rect.as_kddw() if rect else None


def build_plan(state: DockState, meta: Dict[str, Any], issues: ParseIssues) -> Dict[str, Any]:
    main = next((s for s in state.surfaces if s.kind == "main" and s.root), None)
    floats = [s for s in state.surfaces if s.kind == "window" and s.root]
    open_docks = _open_docks(state)
    closed = [uid for uid in meta["knownDocks"] if uid not in open_docks]

    return {
        "schema": "ferrous.layout-plan",
        "schemaVersion": 1,
        "generatedBy": {"tool": TOOL_NAME, "version": TOOL_VERSION},
        "target": {
            "kddwVersion": KDDW_VERSION,
            "serializationVersion": KDDW_SERIALIZATION_VERSION,
            "mainWindow": meta["mainWindow"],
        },
        "canvas": {"width": meta["canvas"][0], "height": meta["canvas"][1]},
        "main": _plan_node(main.root) if main else None,
        "floating": [
            {
                "index": i,
                "geometry": _rect_json(s.window_rect),
                "minimized": s.minimized,
                "root": _plan_node(s.root),
            }
            for i, s in enumerate(floats)
        ],
        "docks": [
            {
                "uniqueName": d.uid,
                "title": d.title,
                "open": d.uid in open_docks,
                "floating": any(d.uid in _leaf_docks(s.root) for s in floats),
            }
            for d in _dock_refs_in_order(state, meta)
        ],
        "closed": closed,
        "notes": _notes(issues),
    }


def _notes(issues: ParseIssues) -> Dict[str, Any]:
    return {
        "counts": dict(sorted(issues.notes.items())),
        "examples": dict(sorted(issues.examples.items())),
        "shareRewrites": issues.share_rewrites,
    }


def _open_docks(state: DockState) -> set:
    out = set()
    for surface in state.surfaces:
        if surface.root:
            out.update(_leaf_docks(surface.root))
    return out


def _leaf_docks(node: Node) -> set:
    if isinstance(node, Leaf):
        return {d.uid for d in node.docks}
    assert isinstance(node, Split)
    out = set()
    for _, child in node.children:
        out.update(_leaf_docks(child))
    return out


def _walk(node: Node) -> Iterable[Node]:
    yield node
    if isinstance(node, Split):
        for _, child in node.children:
            yield from _walk(child)


def _dock_refs_in_order(state: DockState, meta: Dict[str, Any]) -> List[DockRef]:
    by_uid: Dict[str, DockRef] = {d.uid: d for d in meta["dockRefs"]}
    ordered: List[DockRef] = []
    seen = set()
    for surface in state.surfaces:
        if not surface.root:
            continue
        for n in _walk(surface.root):
            if isinstance(n, Leaf):
                for d in n.docks:
                    if d.uid not in seen:
                        seen.add(d.uid)
                        ordered.append(by_uid.get(d.uid, d))
    for uid in meta["knownDocks"]:
        if uid not in seen:
            seen.add(uid)
            ordered.append(by_uid[uid])
    return ordered


# ---------------------------------------------------------------------------
# KDDockWidgets LayoutSaver JSON
# ---------------------------------------------------------------------------


def _sizing(rect: Rect, share: float) -> Dict[str, Any]:
    return {
        "geometry": rect.as_kddw(),
        "maxSizeHint": {"width": 16777215, "height": 16777215},
        "minSize": {"width": 80, "height": 90},
        "percentageWithinParent": round(max(0.0, min(1.0, share)), 8),
    }


class _KddwWriter:
    def __init__(self, meta: Dict[str, Any], group_ids: Optional[List[int]] = None):
        self.meta = meta
        self.frames: Dict[str, Any] = {}
        self.open_docks: set = set()
        self.placements: Dict[str, Dict[str, Any]] = {}
        # Group ids must be unique across every window in the layout, while
        # item indices are per layout.  Share the id allocator, not the items.
        self.group_ids = group_ids if group_ids is not None else [0]
        self.item_counter = 0
        self.group_count = 0
        self.split_count = 0
        self.max_depth = 0

    def group(self, leaf: Leaf, main_window: str, floating_index: Optional[int]) -> Tuple[str, Dict[str, Any]]:
        gid = f"g{self.group_ids[0]}"
        self.group_ids[0] += 1
        self.group_count += 1
        leaf.group_id = gid
        leaf.item_index = self.item_counter
        self.item_counter += 1
        names = [d.uid for d in leaf.docks]
        self.open_docks.update(names)
        self.frames[gid] = {
            "currentTabIndex": leaf.active,
            "dockWidgets": names,
            "geometry": _rect_json(leaf.abs_geometry or leaf.geometry),
            "id": gid,
            "isNull": False,
            "mainWindowUniqueName": main_window,
            "objectName": names[0],
            "options": 0,
        }
        placeholder: Dict[str, Any] = {"isFloatingWindow": floating_index is not None, "itemIndex": leaf.item_index}
        if floating_index is not None:
            placeholder["indexOfFloatingWindow"] = floating_index
        else:
            placeholder["mainWindowUniqueName"] = main_window
        for name in names:
            self.placements[name] = {
                "group": gid,
                # KDDW's own save leaves this at -1 for open docks; it is only
                # a hint for reopening after a close, and saveTabIndex() will
                # refresh it when the user closes the dock in Qt.
                "tabIndex": -1,
                "placeholder": placeholder,
                "floating": floating_index is not None,
                "geometry": leaf.geometry,
                "windowRect": None,
            }
        return gid, self.frames[gid]

    def render(self, node: Node, main_window: str, floating_index: Optional[int], depth: int = 0) -> Dict[str, Any]:
        self.max_depth = max(self.max_depth, depth)
        if isinstance(node, Leaf):
            gid, _frame = self.group(node, main_window, floating_index)
            return {
                "guestId": gid,
                "isContainer": False,
                "isVisible": True,
                "sizingInfo": _sizing(node.geometry, node.parent_share),
            }
        assert isinstance(node, Split)
        self.split_count += 1
        return {
            "children": [self.render(child, main_window, floating_index, depth + 1) for _, child in node.children],
            "isContainer": True,
            "isVisible": False,
            "orientation": 1 if node.orientation == "horizontal" else 2,
            "sizingInfo": _sizing(node.geometry, node.parent_share),
        }

    def multisplitter(self, root: Node, main_window: str, floating_index: Optional[int]) -> Dict[str, Any]:
        self.frames = {}
        self.item_counter = 0
        layout = self.render(root, main_window, floating_index)
        return {"frames": self.frames, "layout": layout}


def _root_container(root: Node) -> Node:
    """KDDW saves even a single group under a root ItemBoxContainer.

    ``Layout::m_rootItem`` is a container, so feeding it a leaf-shaped JSON is
    unnecessarily exotic.  Wrap a lone leaf in a one-child split.
    """
    if isinstance(root, Split):
        return root
    assert isinstance(root, Leaf)
    wrapper = Split("horizontal", [(1.0, root)], rect=root.geometry)
    wrapper.geometry = root.geometry
    wrapper.parent_share = 0.0
    root.parent_share = 1.0
    return wrapper


def build_kddw(state: DockState, meta: Dict[str, Any]) -> Tuple[Dict[str, Any], Dict[str, Any]]:
    writer = _KddwWriter(meta)
    main = next((s for s in state.surfaces if s.kind == "main" and s.root), None)
    floats = [s for s in state.surfaces if s.kind == "window" and s.root]
    main_window = meta["mainWindow"]

    if main is None:
        raise ValueError("layout has no main surface with docks")

    main_ms = writer.multisplitter(_root_container(main.root), main_window, None)
    placements = dict(writer.placements)

    floating_windows: List[Dict[str, Any]] = []
    for fi, surface in enumerate(floats):
        wr = surface.window_rect or Rect(200.0, 150.0, 480.0, 400.0)
        ms_writer = _KddwWriter(meta, writer.group_ids)
        ms = ms_writer.multisplitter(_root_container(surface.root), "", fi)
        # Duplicate docks are an error KDDW would silently resolve badly.
        overlap = writer.open_docks & ms_writer.open_docks
        if overlap:
            raise ValueError(f"dock(s) present in two surfaces: {', '.join(sorted(overlap))}")
        writer.open_docks.update(ms_writer.open_docks)
        for name, placement in ms_writer.placements.items():
            placement["windowRect"] = wr
            placements[name] = placement
        writer.group_count += ms_writer.group_count
        writer.split_count += ms_writer.split_count
        writer.max_depth = max(writer.max_depth, ms_writer.max_depth)
        floating_windows.append(
            {
                "flags": 0,
                "geometry": wr.as_kddw(),
                "isVisible": not surface.minimized,
                "multiSplitterLayout": ms,
                "normalGeometry": wr.as_kddw(),
                "parentIndex": 0,
                "parentMainWindowName": main_window,
                "screenIndex": 0,
                "screenSize": _size_json(meta["screen"]),
                "windowState": 0,
            }
        )

    known = meta["knownDocks"]
    unknown = sorted(writer.open_docks - set(known))
    for name in unknown:
        # Tabs that were not in the known registry still need a DockWidget
        # record.  They are kept, with a warning from the report.
        known.append(name)

    all_dock_widgets: List[Dict[str, Any]] = []
    for ref in meta["dockRefs"]:
        name = ref.uid
        placement = placements.get(name)
        if placement:
            if placement["floating"]:
                fw_rect = placement.get("windowRect")
                last_float = (
                    fw_rect.as_kddw()
                    if fw_rect is not None
                    else {"x": 0, "y": 0, "width": 440, "height": 300}
                )
            else:
                last_float = {"height": 0, "width": 0, "x": 0, "y": 0}
            last_position = {
                "lastFloatingGeometry": last_float,
                "lastOverlayedGeometries": [],
                "placeholders": [placement["placeholder"]],
                "tabIndex": placement["tabIndex"],
                "wasFloating": placement["floating"],
            }
        else:
            last_position = {
                "lastFloatingGeometry": {"height": 0, "width": 0, "x": 0, "y": 0},
                "lastOverlayedGeometries": [],
                "placeholders": [],
                "tabIndex": -1,
                "wasFloating": False,
            }
        all_dock_widgets.append(
            {
                "lastCloseReason": 0,
                "lastPosition": last_position,
                "uniqueName": name,
            }
        )
    # Tabs unknown to the registry still need a record; append them.
    for name in unknown:
        all_dock_widgets.append(
            {
                "lastCloseReason": 0,
                "lastPosition": {
                    "lastFloatingGeometry": {"height": 0, "width": 0, "x": 0, "y": 0},
                    "lastOverlayedGeometries": [],
                    "placeholders": [],
                    "tabIndex": -1,
                    "wasFloating": False,
                },
                "uniqueName": name,
            }
        )

    closed = [name for name in meta["knownDocks"] if name not in writer.open_docks]
    layout = {
        "allDockWidgets": all_dock_widgets,
        "closedDockWidgets": closed,
        "floatingWindows": floating_windows,
        "mainWindows": [
            {
                "affinities": None,
                "geometry": {
                    "height": meta["window"][1],
                    "width": meta["window"][0],
                    "x": 20,
                    "y": 20,
                },
                "isVisible": True,
                "multiSplitterLayout": main_ms,
                "normalGeometry": {
                    "height": meta["window"][1],
                    "width": meta["window"][0],
                    "x": 20,
                    "y": 20,
                },
                "options": 0,
                "screenIndex": 0,
                "screenSize": _size_json(meta["screen"]),
                "uniqueName": main_window,
                "windowState": 0,
            }
        ],
        "screenInfo": [
            {
                "devicePixelRatio": 1,
                "geometry": {"height": meta["screen"][1], "width": meta["screen"][0], "x": 0, "y": 0},
                "index": 0,
                "name": "converted",
            }
        ],
        "serializationVersion": KDDW_SERIALIZATION_VERSION,
    }
    stats = {
        "groups": writer.group_count,
        "splits": writer.split_count,
        "depth": writer.max_depth,
        "openDocks": len(writer.open_docks),
        "closedDocks": len(closed),
        "floatingWindows": len(floating_windows),
        "itemCount": writer.item_counter,
    }
    return layout, stats


def _size_json(size: Tuple[int, int]) -> Dict[str, int]:
    return {"height": size[1], "width": size[0]}


# ---------------------------------------------------------------------------
# Structural validator (mirrors the checks in LayoutSaver 2.5.1)
# ---------------------------------------------------------------------------


def validate_kddw(layout: Dict[str, Any]) -> List[str]:
    errors: List[str] = []

    def err(msg: str) -> None:
        errors.append(msg)

    def is_rect(v: Any, where: str) -> bool:
        if not isinstance(v, dict):
            err(f"{where}: not an object")
            return False
        for key in ("x", "y", "width", "height"):
            if key not in v or not isinstance(v[key], (int, float)):
                err(f"{where}: missing numeric {key}")
                return False
        if v["width"] <= 0 or v["height"] <= 0:
            err(f"{where}: non-positive size {v['width']}x{v['height']}")
            return False
        return True

    if not isinstance(layout, dict) or not layout:
        return ["layout is not a non-empty object"]
    if layout.get("serializationVersion") != KDDW_SERIALIZATION_VERSION:
        err(f"serializationVersion is {layout.get('serializationVersion')!r}, expected {KDDW_SERIALIZATION_VERSION}")

    all_docks = layout.get("allDockWidgets")
    if not isinstance(all_docks, list) or not all_docks:
        err("allDockWidgets missing or empty")
        all_docks = []
    dock_names: List[str] = []
    for i, dw in enumerate(all_docks):
        if not isinstance(dw, dict) or not isinstance(dw.get("uniqueName"), str) or not dw["uniqueName"]:
            err(f"allDockWidgets[{i}] has no uniqueName")
            continue
        dock_names.append(dw["uniqueName"])
        pos = dw.get("lastPosition")
        if not isinstance(pos, dict):
            err(f"allDockWidgets[{i}] has no lastPosition")
            continue
        if "tabIndex" not in pos:
            err(f"allDockWidgets[{i}].lastPosition has no tabIndex")
        if not isinstance(pos.get("placeholders"), list):
            err(f"allDockWidgets[{i}].lastPosition.placeholders is not a list")
        # lastFloatingGeometry is legitimately 0x0 for never-floated docks.
    if len(set(dock_names)) != len(dock_names):
        err("allDockWidgets has duplicate uniqueNames")
    dock_set = set(dock_names)

    floats = layout.get("floatingWindows")
    if not isinstance(floats, list):
        err("floatingWindows is not a list")
        floats = []
    for i, fw in enumerate(floats):
        if not isinstance(fw, dict):
            err(f"floatingWindows[{i}] is not an object")
            continue
        if not is_rect(fw.get("geometry"), f"floatingWindows[{i}].geometry"):
            continue
        is_rect(fw.get("normalGeometry"), f"floatingWindows[{i}].normalGeometry")

    mains = layout.get("mainWindows")
    if not isinstance(mains, list) or not mains:
        err("mainWindows missing or empty")
        mains = []
    main_names: List[str] = []
    ids: List[str] = []
    open_names: set = set()
    dock_owner: Dict[str, str] = {}

    def walk_item(item: Any, where: str, frames: Dict[str, Any], dock_seen: set, window_label: str) -> None:
        if not isinstance(item, dict):
            err(f"{where}: not an object")
            return
        container = item.get("isContainer")
        if not isinstance(container, bool):
            err(f"{where}: isContainer missing/not bool")
            return
        si = item.get("sizingInfo")
        if not isinstance(si, dict):
            err(f"{where}: sizingInfo missing")
        else:
            if not is_rect(si.get("geometry"), f"{where}.sizingInfo.geometry"):
                pass
            pct = si.get("percentageWithinParent")
            if not isinstance(pct, (int, float)) or not (-0.001 <= pct <= 1.001):
                err(f"{where}: percentageWithinParent {pct!r} out of range")
            for k in ("minSize", "maxSizeHint"):
                s = si.get(k)
                if not isinstance(s, dict) or "width" not in s or "height" not in s:
                    err(f"{where}: sizingInfo.{k} malformed")
        if container:
            orientation = item.get("orientation")
            if orientation not in (1, 2):
                err(f"{where}: orientation {orientation!r} is not 1 (horizontal) or 2 (vertical)")
            children = item.get("children")
            if not isinstance(children, list) or not children:
                err(f"{where}: container has no children")
                children = []
            for ci, child in enumerate(children):
                walk_item(child, f"{where}.children[{ci}]", frames, dock_seen, window_label)
        else:
            gid = item.get("guestId")
            if not isinstance(gid, str) or not gid:
                err(f"{where}: leaf has no guestId")
                return
            if gid not in frames:
                err(f"{where}: guestId {gid!r} not in frames of {window_label}")
                return
            frame = frames[gid]
            for name in frame.get("dockWidgets", []):
                if name in dock_seen:
                    err(f"dock {name!r} appears in two groups of {window_label}")
                if name in dock_owner:
                    err(f"dock {name!r} appears in both {dock_owner[name]} and {window_label}")
                dock_seen.add(name)
                dock_owner[name] = window_label
                open_names.add(name)

    for mi, mw in enumerate(mains):
        if not isinstance(mw, dict):
            err(f"mainWindows[{mi}] is not an object")
            continue
        name = mw.get("uniqueName")
        if not isinstance(name, str) or not name:
            err(f"mainWindows[{mi}] has no uniqueName")
            continue
        main_names.append(name)
        if not is_rect(mw.get("geometry"), f"mainWindows[{mi}].geometry"):
            pass
        ms = mw.get("multiSplitterLayout")
        if not isinstance(ms, dict):
            err(f"mainWindows[{mi}] has no multiSplitterLayout")
            continue
        frames = ms.get("frames")
        if not isinstance(frames, dict):
            err(f"mainWindows[{mi}].frames is not an object")
            frames = {}
        item = ms.get("layout")
        if not isinstance(item, dict) or not item:
            err(f"mainWindows[{mi}].layout is not a non-empty object")
            continue
        for key, frame in frames.items():
            if not isinstance(frame, dict):
                err(f"mainWindows[{mi}].frames[{key}] is not an object")
                continue
            if frame.get("id") != key:
                err(f"mainWindows[{mi}].frames[{key}].id is {frame.get('id')!r}")
            ids.append(str(frame.get("id")))
            if not isinstance(frame.get("dockWidgets"), list) or not frame["dockWidgets"]:
                err(f"mainWindows[{mi}].frames[{key}] has no dockWidgets")
                continue
            tab_index = frame.get("currentTabIndex", 0)
            if not isinstance(tab_index, int) or tab_index < 0 or tab_index >= len(frame["dockWidgets"]):
                err(f"mainWindows[{mi}].frames[{key}] currentTabIndex out of range")
            if not is_rect(frame.get("geometry"), f"mainWindows[{mi}].frames[{key}].geometry"):
                pass
        walk_item(item, f"mainWindows[{mi}].layout", frames, set(), f"mainWindow {name}")

    for fi, fw in enumerate(floats):
        ms = fw.get("multiSplitterLayout")
        if not isinstance(ms, dict):
            err(f"floatingWindows[{fi}] has no multiSplitterLayout")
            continue
        if fw.get("parentMainWindowName") not in main_names:
            err(f"floatingWindows[{fi}].parentMainWindowName {fw.get('parentMainWindowName')!r} is not a main window")
        frames = ms.get("frames")
        if not isinstance(frames, dict):
            err(f"floatingWindows[{fi}].frames is not an object")
            frames = {}
        for key, frame in frames.items():
            if not isinstance(frame, dict):
                err(f"floatingWindows[{fi}].frames[{key}] is not an object")
                continue
            if frame.get("mainWindowUniqueName"):
                err(f"floatingWindows[{fi}].frames[{key}] should have an empty mainWindowUniqueName")
            ids.append(str(frame.get("id")))
            tab_index = frame.get("currentTabIndex", 0)
            if not isinstance(tab_index, int) or tab_index < 0 or tab_index >= len(frame.get("dockWidgets", [])):
                err(f"floatingWindows[{fi}].frames[{key}] currentTabIndex out of range")
        item = ms.get("layout")
        if not isinstance(item, dict) or not item:
            err(f"floatingWindows[{fi}].layout is not a non-empty object")
            continue
        walk_item(item, f"floatingWindows[{fi}].layout", frames, set(), f"floatingWindow {fi}")

    if len(ids) != len(set(ids)):
        dupes = sorted({x for x in ids if ids.count(x) > 1})
        err(f"duplicate frame ids across windows: {dupes}")

    closed = layout.get("closedDockWidgets", [])
    if not isinstance(closed, list):
        err("closedDockWidgets is not a list")
        closed = []
    closed_set = set()
    for name in closed:
        if name not in dock_set:
            err(f"closedDockWidgets references unknown dock {name!r}")
        if name in closed_set:
            err(f"closedDockWidgets has duplicate {name!r}")
        closed_set.add(name)
    if open_names & closed_set:
        err(f"docks both open and closed: {sorted(open_names & closed_set)}")
    if open_names | closed_set != dock_set:
        missing = sorted(dock_set - (open_names | closed_set))
        err(f"allDockWidgets entries neither open nor closed: {missing}")

    # Group ids referenced in layout must be exactly the frames present.
    for mi, mw in enumerate(mains):
        frames = (mw.get("multiSplitterLayout") or {}).get("frames") or {}
        used = _guest_ids((mw.get("multiSplitterLayout") or {}).get("layout"))
        if used != set(frames):
            err(f"mainWindows[{mi}] frames/guestIds disagree: used={sorted(used)} frames={sorted(frames)}")
    for fi, fw in enumerate(floats):
        frames = (fw.get("multiSplitterLayout") or {}).get("frames") or {}
        used = _guest_ids((fw.get("multiSplitterLayout") or {}).get("layout"))
        if used != set(frames):
            err(f"floatingWindows[{fi}] frames/guestIds disagree: used={sorted(used)} frames={sorted(frames)}")

    return errors


def _guest_ids(item: Any) -> set:
    out = set()
    if isinstance(item, dict):
        if item.get("isContainer"):
            for child in item.get("children", []) or []:
                out.update(_guest_ids(child))
        else:
            gid = item.get("guestId")
            if isinstance(gid, str):
                out.add(gid)
    return out


# ---------------------------------------------------------------------------
# Report / envelope
# ---------------------------------------------------------------------------


UNSUPPORTED_BASE = {
    "anchors": (
        "lossy",
        "app/src/layout.rs keeps `anchors` only in memory; RON never stores the panel a "
        "closed dock should reopen into.  KDDW placeholders are emitted for open docks only.",
    ),
    "viewport_insets": (
        "ignored",
        "LeafRect.viewport is rect minus the egui tab bar.  KDDW computes its own tab-bar "
        "geometry; the inset is not applied.",
    ),
    "scroll_state": (
        "ignored",
        "Tab-bar scroll offset has no LayoutSaver field; KDDW re-derives it from the tab strip.",
    ),
    "collapsed_leaf": (
        "lossy",
        "KDDW has no collapsed leaf.  The leaf is converted expanded so no tab is lost.",
    ),
    "collapsed_split": (
        "lossy",
        "A fully-collapsed Linear node is converted expanded; KDDW has no collapse container.",
    ),
    "tab_bar_hidden": (
        "ignored",
        "Ferrous always forces tab bars visible (app.rs), so this is normally false.  KDDW "
        "always shows a group tab bar.",
    ),
    "focused_node": (
        "ignored",
        "Focus is runtime state; KDDW restores focus from the actual UI.",
    ),
    "grid_approximated": (
        "approx",
        "KDDW has no grid container.  The grid is rewritten as nested linear splits; column/"
        "row order is preserved but a resize of one column no longer resizes the whole grid.",
    ),
    "floating_geometry_default": (
        "approx",
        "A floating surface had no usable screen rect; a 480x400 cascade position was used.  "
        "Clamp/position floats against the real screen at runtime.",
    ),
    "active_clamped": (
        "lossy",
        "An out-of-range active tab index was clamped to 0.",
    ),
    "unknown_dock": (
        "approx",
        "A tab enum unknown to this converter was given a lower-case uniqueName; keep the C++ "
        "dock factory in sync.",
    ),
    "unknown_surface": (
        "lossy",
        "A surface kind other than Main/Window/Empty was skipped.",
    ),
    "multiple_main_surfaces": (
        "lossy",
        "Ferrous uses only surfaces[0] as Main; extra Main surfaces (DockSpace) are not "
        "converted.  Only the first main surface is emitted.",
    ),
    "properties_closed_migration": (
        "info",
        "layout_rev 1 closes Properties; a pre-rev-1 layout had Properties open and the "
        "converter applied the same one-time close.",
    ),
    "empty_leaf": (
        "lossy",
        "A leaf with no tabs was dropped.",
    ),
    "zero_shares": (
        "approx",
        "Shares were missing/zero; even shares were used.",
    ),
    "share_rewritten": (
        "info",
        "Shares did not sum to 1; they were normalised.",
    ),
}


def build_report(
    layout: Dict[str, Any],
    stats: Dict[str, Any],
    issues: ParseIssues,
    validation_errors: List[str],
    open_docks: set,
    known_docks: Sequence[str],
) -> Dict[str, Any]:
    unsupported = []
    for key, (severity, detail) in UNSUPPORTED_BASE.items():
        if key in ("anchors", "viewport_insets"):
            present = True
            count = issues.notes.get(key)
        else:
            present = key in issues.notes
            count = issues.notes.get(key)
        if present:
            entry = {"feature": key, "severity": severity, "detail": detail}
            if count is not None:
                entry["count"] = count
            if key in issues.examples:
                entry["example"] = issues.examples[key]
            unsupported.append(entry)
    # share rewrites are summarised separately
    if issues.share_rewrites:
        unsupported.append(
            {
                "feature": "share_rewritten",
                "severity": "info",
                "count": issues.share_rewrites,
                "detail": UNSUPPORTED_BASE["share_rewritten"][1],
            }
        )
    unknown = sorted(open_docks - set(known_docks))
    if unknown:
        unsupported.append(
            {
                "feature": "unknown_dock",
                "severity": "approx",
                "count": len(unknown),
                "detail": UNSUPPORTED_BASE["unknown_dock"][1],
                "example": ", ".join(unknown),
            }
        )

    warnings: List[str] = []
    for key in (
        "collapsed_leaf",
        "collapsed_split",
        "grid_approximated",
        "active_clamped",
        "floating_geometry_default",
        "multiple_main_surfaces",
    ):
        if key in issues.notes:
            warnings.append(f"{key} x{issues.notes[key]}: {UNSUPPORTED_BASE[key][1]}")
    if issues.share_rewrites:
        warnings.append(f"{issues.share_rewrites} split(s) had shares that did not sum to 1 and were normalised")

    errors = list(issues.errors) + validation_errors
    return {
        "ok": not errors,
        "errors": errors,
        "warnings": warnings,
        "unsupported": unsupported,
        "stats": stats,
        "validation": {
            "ok": not validation_errors,
            "checks": [
                "serializationVersion==3",
                "frames<->guestIds",
                "frame tab ranges",
                "unique frame ids",
                "layout tree shape",
                "dock names resolved",
                "open/closed partition",
                "floating parents/geometry",
            ],
            "errors": validation_errors,
        },
    }


# ---------------------------------------------------------------------------
# Profile / source handling
# ---------------------------------------------------------------------------


def load_profile(path: str) -> Tuple[Dict[str, Any], List[Dict[str, Any]]]:
    with open(path, "r", encoding="utf-8-sig") as f:
        data = json.load(f)
    ui = data.get("ui") or {}
    custom = ui.get("custom_docks") or []
    sources: List[Dict[str, Any]] = []

    def add(slot: str, ron: Any, label: str, simple_mode: Optional[bool] = None) -> None:
        if isinstance(ron, str) and ron.strip():
            sources.append(
                {
                    "slot": slot,
                    "label": label,
                    "ron": ron,
                    "simpleMode": simple_mode,
                    "layoutRev": ui.get("layout_rev"),
                    "applyLayoutRev": slot == "ui.layout",
                }
            )

    add("ui.layout", ui.get("layout"), "current", bool(ui.get("simple_mode", False)))
    add("ui.advanced_layout", ui.get("advanced_layout"), "advanced-parked", False)
    for name, ron in sorted((ui.get("saved_layouts") or {}).items()):
        add(f"ui.saved_layouts[{name!r}]", ron, f"saved-{slug(name)}", False)
    return data, sources


def slug(text: str) -> str:
    s = re.sub(r"[^A-Za-z0-9._-]+", "-", text.strip()).strip("-").lower()
    return s or "layout"


def make_meta(
    state: DockState,
    profile_ui: Optional[Dict[str, Any]],
    main_window: str,
    canvas: Tuple[int, int],
    window: Tuple[int, int],
    screen: Tuple[int, int],
) -> Dict[str, Any]:
    # Collect docks from the tree, then append registry docks in canonical order.
    refs: List[DockRef] = []
    seen = set()
    for surface in state.surfaces:
        if not surface.root:
            continue
        for n in _walk(surface.root):
            if isinstance(n, Leaf):
                for d in n.docks:
                    if d.uid not in seen:
                        seen.add(d.uid)
                        refs.append(d)
    custom_names: Dict[int, str] = {}
    custom_known: List[DockRef] = []
    if profile_ui:
        for c in profile_ui.get("custom_docks") or []:
            try:
                cid = int(c.get("id"))
            except (TypeError, ValueError):
                continue
            name = str(c.get("name") or f"Custom Dock {cid}")
            ref = DockRef("Custom", f"custom-{cid}", name, cid)
            custom_names[cid] = name
            custom_known.append(ref)
            if ref.uid not in seen:
                seen.add(ref.uid)
                refs.append(ref)
    for enum in DOCK_ORDER:
        meta = DOCK_META[enum]
        if meta[0] not in seen:
            seen.add(meta[0])
            refs.append(DockRef(enum, meta[0], meta[1]))
    # Pick up custom refs that appeared in the tree with placeholder titles.
    for ref in refs:
        if ref.custom_id is not None and ref.custom_id in custom_names:
            ref.title = custom_names[ref.custom_id]
    known = [r.uid for r in refs]

    # Preserve the order the parser saw, but put known registry docks after any
    # layout docks so the output's allDockWidgets order is deterministic.
    return {
        "mainWindow": main_window,
        "canvas": canvas,
        "window": window,
        "screen": screen,
        "dockRefs": refs,
        "knownDocks": known,
        "customDocks": [{"id": c.custom_id, "name": c.title, "uniqueName": c.uid} for c in custom_known],
        "parseIssues": ParseIssues(),
    }


# ---------------------------------------------------------------------------
# Conversion driver
# ---------------------------------------------------------------------------


@dataclass
class ConvertResult:
    name: str
    layout_json: Dict[str, Any]
    plan: Dict[str, Any]
    envelope: Dict[str, Any]
    report: Dict[str, Any]
    source: Dict[str, Any]


def convert_one(
    ron: str,
    name: str,
    meta_base: Dict[str, Any],
    source: Dict[str, Any],
    include_ron: bool = False,
) -> ConvertResult:
    state, issues = parse_dock_state(ron)
    if source.get("applyLayoutRev") and isinstance(source.get("layoutRev"), int):
        apply_layout_rev(state, source["layoutRev"], issues)
    meta = dict(meta_base)
    # Preserve registry/custom refs and append any new dock seen in the tree.
    refs = list(meta["dockRefs"])
    known = list(meta["knownDocks"])
    seen = set(known)
    for surface in state.surfaces:
        if not surface.root:
            continue
        for n in _walk(surface.root):
            if isinstance(n, Leaf):
                for d in n.docks:
                    if d.uid not in seen:
                        seen.add(d.uid)
                        refs.append(d)
                        known.append(d.uid)
                        issues.note("unknown_dock", d.uid)
    if not any(s.kind == "main" and s.root for s in state.surfaces):
        raise ValueError("layout has no main surface with docks")
    for surface in state.surfaces:
        if surface.root is None:
            continue
        if isinstance(surface.root, Leaf) and not surface.root.docks:
            raise ValueError("main surface has a leaf with no tabs")
    meta["dockRefs"] = refs
    meta["knownDocks"] = known
    meta["parseIssues"] = issues

    # Adopt the registry's titles (custom docks are named in settings, not in
    # the RON tree) so the plan and report read correctly.
    by_uid = {ref.uid: ref for ref in refs}
    for surface in state.surfaces:
        if not surface.root:
            continue
        for n in _walk(surface.root):
            if isinstance(n, Leaf):
                n.docks = [by_uid.get(d.uid, d) for d in n.docks]

    prepare_model(state, meta["canvas"], issues)
    plan = build_plan(state, meta, issues)
    layout, stats = build_kddw(state, meta)
    open_docks = _open_docks(state)
    validation_errors = validate_kddw(layout)
    report = build_report(layout, stats, issues, validation_errors, open_docks, known)

    envelope = {
        "schema": "ferrous.layout-migration",
        "schemaVersion": 1,
        "generatedBy": {"tool": TOOL_NAME, "version": TOOL_VERSION},
        "target": {
            "kddwVersion": KDDW_VERSION,
            "serializationVersion": KDDW_SERIALIZATION_VERSION,
            "mainWindow": meta["mainWindow"],
        },
        "source": dict(source),
        "layout": layout,
        "report": report,
    }
    if include_ron:
        envelope["source"]["ron"] = ron
    return ConvertResult(name, layout, plan, envelope, report, source)


def base_meta(
    main_window: str,
    canvas: Tuple[int, int],
    window: Tuple[int, int],
    screen: Tuple[int, int],
    profile_ui: Optional[Dict[str, Any]],
) -> Dict[str, Any]:
    state = DockState([Surface("main", Leaf([], 0, None, None, 0.0, False, False))])
    meta = make_meta(state, profile_ui, main_window, canvas, window, screen)
    return meta


def parse_size(text: str, label: str) -> Tuple[int, int]:
    m = re.fullmatch(r"\s*(\d+)\s*[xX]\s*(\d+)\s*", text)
    if not m:
        raise argparse.ArgumentTypeError(f"{label} must be WIDTHxHEIGHT")
    w, h = int(m.group(1)), int(m.group(2))
    if w <= 0 or h <= 0:
        raise argparse.ArgumentTypeError(f"{label} must be positive")
    return (w, h)


# ---------------------------------------------------------------------------
# Output
# ---------------------------------------------------------------------------


def write_json(path: str, data: Any) -> None:
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        json.dump(data, f, indent=2, ensure_ascii=False)
        f.write("\n")


def resolve_base(args: argparse.Namespace, name: str) -> str:
    if args.output:
        base = args.output
        if args.format == "all" and base.lower().endswith(".json"):
            return base[:-5]
        return base
    return os.path.join(args.out_dir, name)


def _suffixed(base: str, suffix: str) -> str:
    return base if base.lower().endswith(".json") else base + suffix


def emit(result: ConvertResult, args: argparse.Namespace) -> List[str]:
    base = resolve_base(args, result.name)
    written: List[str] = []
    if args.format in ("kddw", "all"):
        path = base + ".kddw.json" if args.format == "all" else _suffixed(base, ".kddw.json")
        write_json(path, result.layout_json)
        written.append(path)
    if args.format in ("plan", "all"):
        path = base + ".plan.json" if args.format == "all" else _suffixed(base, ".plan.json")
        write_json(path, result.plan)
        written.append(path)
    if args.format in ("envelope", "all"):
        path = base + ".envelope.json" if args.format == "all" else _suffixed(base, ".envelope.json")
        write_json(path, result.envelope)
        written.append(path)
    if args.report and args.format not in ("envelope", "all"):
        write_json(args.report, result.report)
        written.append(args.report)
    return written


# ---------------------------------------------------------------------------
# Self test
# ---------------------------------------------------------------------------


def _self_test(verbose: bool = False) -> int:
    failures: List[str] = []

    def check(cond: bool, msg: str) -> None:
        if not cond:
            failures.append(msg)

    # 1. Preset shares replicate the saved sample's ratios.
    ferrous = preset_state("ferrous")
    issues = ParseIssues()
    prepare_model(ferrous, DEFAULT_CANVAS, issues)
    root = ferrous.surfaces[0].root
    check(isinstance(root, Split) and root.orientation == "horizontal", "ferrous root is horizontal")
    assert isinstance(root, Split)
    shares = [round(s, 4) for s, _ in root.children]
    check(shares == [0.19, 0.5994, 0.2106], f"ferrous shares {shares} != [0.19, 0.5994, 0.2106]")
    leaves = list(_iter_leaves(root))
    check(len(leaves) == 5, f"ferrous has 5 tabs, got {len(leaves)}")
    check({d.uid for leaf in leaves for d in leaf.docks} == {"preview", "scenes", "sources", "controls", "mixer"}, "ferrous dock set")

    # 2. Every preset converts and validates.
    for preset in PRESETS:
        st = preset_state(preset)
        meta = make_meta(st, None, MAIN_WINDOW_NAME, DEFAULT_CANVAS, DEFAULT_WINDOW, DEFAULT_SCREEN)
        st2, iss = parse_dock_state(_to_ron_stub(st))
        meta["parseIssues"] = iss
        prepare_model(st2, DEFAULT_CANVAS, iss)
        layout, stats = build_kddw(st2, meta)
        errs = validate_kddw(layout)
        check(not errs, f"{preset}: validation failed: {errs[:3]}")
        check(stats["groups"] >= 5, f"{preset}: expected >=5 groups, got {stats['groups']}")
        if verbose:
            print(f"  preset {preset:9s}: {stats['groups']} groups, {stats['splits']} splits, {stats['closedDocks']} closed")

    # 3. Floating surfaces become KDDW floatingWindows with their own groups.
    floating_ron = (
        "(surfaces:["
        "Main((nodes:[Linear((rect:(min:(x:0.0,y:0.0),max:(x:900.0,y:700.0)),dir:Horizontal,"
        "children:[(1),(2)],shares:[0.7,0.30000001],fully_collapsed:false,collapsed_leaf_count:0)),"
        "Leaf((rect:(min:(x:0.0,y:0.0),max:(x:630.0,y:700.0)),viewport:(min:(x:0.0,y:34.0),max:(x:630.0,y:700.0)),"
        "tabs:[Preview],active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false)),"
        "Leaf((rect:(min:(x:635.0,y:0.0),max:(x:900.0,y:700.0)),viewport:(min:(x:635.0,y:34.0),max:(x:900.0,y:700.0)),"
        "tabs:[Scenes,Sources],active:(1),scroll:0.0,collapsed:false,tab_bar_hidden:false))],"
        "focused_node:Some((1)),collapsed:false,collapsed_leaf_count:0)),"
        "Window((nodes:[Leaf((rect:(min:(x:0.0,y:0.0),max:(x:480.0,y:400.0)),"
        "viewport:(min:(x:0.0,y:34.0),max:(x:480.0,y:400.0)),tabs:[Mixer,Stats],active:(1),"
        "scroll:0.0,collapsed:false,tab_bar_hidden:false))],focused_node:None,"
        "collapsed:false,collapsed_leaf_count:0),(screen_rect:Some((min:(x:200.0,y:150.0),max:(x:680.0,y:550.0))),"
        "minimized:false,new:false,dragged:false,next_position:None,next_size:None,expanded_height:None))"
        "],focused_surface:Some((0)))"
    )
    fst, fiss = parse_dock_state(floating_ron)
    fmeta = make_meta(fst, None, MAIN_WINDOW_NAME, DEFAULT_CANVAS, DEFAULT_WINDOW, DEFAULT_SCREEN)
    prepare_model(fst, DEFAULT_CANVAS, fiss)
    flayout, fstats = build_kddw(fst, fmeta)
    ferrs = validate_kddw(flayout)
    check(not ferrs, f"floating: validation failed: {ferrs[:3]}")
    check(fstats["floatingWindows"] == 1, "floating: expected 1 floating window")
    check(len(flayout["floatingWindows"][0]["multiSplitterLayout"]["frames"]) == 1, "floating: expected 1 group")
    check(
        flayout["floatingWindows"][0]["multiSplitterLayout"]["layout"]["isContainer"] is True,
        "floating: lone group should be wrapped in a root container",
    )

    # 4. Validator rejects deliberate corruption.
    st = preset_state("ferrous")
    meta = make_meta(st, None, MAIN_WINDOW_NAME, DEFAULT_CANVAS, DEFAULT_WINDOW, DEFAULT_SCREEN)
    prepare_model(st, DEFAULT_CANVAS, ParseIssues())
    layout, _ = build_kddw(st, meta)
    bad = json.loads(json.dumps(layout))
    bad["mainWindows"][0]["multiSplitterLayout"]["frames"]["g0"]["currentTabIndex"] = 99
    check(bool(validate_kddw(bad)), "validator accepted an out-of-range tab index")
    bad = json.loads(json.dumps(layout))
    bad["serializationVersion"] = 2
    check(bool(validate_kddw(bad)), "validator accepted serializationVersion 2")
    bad = json.loads(json.dumps(layout))
    bad["closedDockWidgets"].append("preview")
    check(bool(validate_kddw(bad)), "validator accepted an open dock in closedDockWidgets")

    if failures:
        for f in failures:
            print(f"SELF-TEST FAIL: {f}", file=sys.stderr)
        return 1
    print(f"self-test OK ({len(PRESETS)} presets, converter + validator)")
    return 0


def _iter_leaves(node: Node):
    if isinstance(node, Leaf):
        yield node
    else:
        for _, c in node.children:
            yield from _iter_leaves(c)


def _to_ron_stub(state: DockState) -> str:
    # Not a general serialiser: enough to exercise the parser in self-test.
    def leaf_payload(leaf: Leaf) -> str:
        tabs = ", ".join(
            f"Custom({d.custom_id})" if d.custom_id is not None else d.enum for d in leaf.docks
        )
        return (
            f"(rect:(min:(x:0.0,y:0.0),max:(x:1.0,y:1.0)),viewport:(min:(x:0.0,y:0.0),max:(x:1.0,y:1.0)),"
            f"tabs:[{tabs}],active:({leaf.active}),scroll:0.0,collapsed:false,tab_bar_hidden:false)"
        )

    # Build a flat node table like egui_stack does.
    nodes: List[str] = [""] * 200
    count = [0]

    def alloc(n: Node) -> int:
        idx = count[0]
        count[0] += 1
        if isinstance(n, Leaf):
            nodes[idx] = f"Leaf{leaf_payload(n)}"
        else:
            child_ids = [alloc(c) for _, c in n.children]
            shares = ", ".join(f"{s:.6f}" for s, _ in n.children)
            d = "Horizontal" if n.orientation == "horizontal" else "Vertical"
            nodes[idx] = f"Linear((rect:(min:(x:0.0,y:0.0),max:(x:1.0,y:1.0)),dir:{d},children:[{', '.join(f'({i})' for i in child_ids)}],shares:[{shares}],fully_collapsed:false,collapsed_leaf_count:0))"
        return idx

    root = alloc(state.surfaces[0].root)
    return f"(surfaces:[Main((nodes:[{','.join(nodes[:count[0]])}],focused_node:Some(({root})),collapsed:false,collapsed_leaf_count:0))],focused_surface:Some((0)))"


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def main(argv: Optional[Sequence[str]] = None) -> int:
    p = argparse.ArgumentParser(
        description="Convert Ferrous Studio RON dock layouts to KDDockWidgets 2.5.1 JSON / a neutral plan.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "examples:\n"
            "  python convert_layout.py --profile sample.json --format all --out-dir out\n"
            "  python convert_layout.py --profile sample.json --format envelope -o out/sample.json\n"
            "  python convert_layout.py --preset ferrous --format kddw -o out/default-ferrous.json\n"
            "  python convert_layout.py --ron-file layout.ron --format plan -o out/layout.plan.json\n"
        ),
    )
    src = p.add_mutually_exclusive_group(required=False)
    src.add_argument("--profile", help="Ferrous profile JSON (its ui.layout is read)")
    src.add_argument("--ron-file", help="a file containing only the RON layout string")
    src.add_argument("--ron", help="the RON layout string itself")
    src.add_argument("--preset", choices=PRESETS, help="generate a built-in default layout")
    p.add_argument(
        "--which",
        choices=("current", "advanced", "all"),
        default="current",
        help="with --profile: current ui.layout (default), parked ui.advanced_layout, or every layout",
    )
    p.add_argument("--format", choices=("envelope", "kddw", "plan", "all"), default="envelope")
    p.add_argument("-o", "--output", help="output path; with --format all it is used as a base name")
    p.add_argument("--out-dir", default="out", help="directory for generated files (default: out)")
    p.add_argument("--name", help="base name for generated files (default: profile/slot/preset)")
    p.add_argument("--main-window", default=MAIN_WINDOW_NAME)
    p.add_argument(
        "--layout-rev",
        type=int,
        help="source layout_rev for --ron/--ron-file (replays the Properties close for rev < 1)",
    )
    p.add_argument("--canvas", type=lambda s: parse_size(s, "canvas"), default=DEFAULT_CANVAS)
    p.add_argument("--window", type=lambda s: parse_size(s, "window"), default=DEFAULT_WINDOW)
    p.add_argument("--screen", type=lambda s: parse_size(s, "screen"), default=DEFAULT_SCREEN)
    p.add_argument("--report", help="write the failure report to this path (with kddw/plan output)")
    p.add_argument("--include-ron", action="store_true", help="embed the source RON in the envelope")
    p.add_argument("--no-validate", action="store_true", help="skip the structural validator")
    p.add_argument("--self-test", action="store_true", help="run built-in checks and exit")
    p.add_argument("-v", "--verbose", action="store_true")
    args = p.parse_args(argv)

    if args.self_test:
        return _self_test(args.verbose)
    if not (args.profile or args.ron_file or args.ron or args.preset):
        p.error("one of --profile, --ron-file, --ron, --preset is required")

    profile_ui: Optional[Dict[str, Any]] = None
    jobs: List[Dict[str, Any]] = []

    if args.profile:
        try:
            data, sources = load_profile(args.profile)
        except (OSError, json.JSONDecodeError) as exc:
            print(f"error: cannot read profile: {exc}", file=sys.stderr)
            return 2
        profile_ui = (data.get("ui") or {})
        if args.which == "current":
            sources = [s for s in sources if s["slot"] == "ui.layout"]
        elif args.which == "advanced":
            sources = [s for s in sources if s["slot"] == "ui.advanced_layout"]
        if not sources:
            print(
                f"error: {args.profile} has no layout in ui.{'advanced_layout' if args.which == 'advanced' else 'layout'}"
                " (a fresh install has no saved layout; use --preset)",
                file=sys.stderr,
            )
            return 2
        for s in sources:
            jobs.append(
                {
                    "ron": s["ron"],
                    "name": args.name or s["label"],
                    "source": {
                        "kind": "profile",
                        "profile": os.path.abspath(args.profile),
                        "slot": s["slot"],
                        "simpleMode": s["simpleMode"],
                        "layoutRev": s["layoutRev"],
                        "ronSha256": hashlib.sha256(s["ron"].encode("utf-8")).hexdigest(),
                        "ronBytes": len(s["ron"].encode("utf-8")),
                        "customDocks": [
                            {"id": c.get("id"), "name": c.get("name")}
                            for c in (profile_ui.get("custom_docks") or [])
                        ],
                    },
                }
            )
    elif args.preset:
        state = preset_state(args.preset)
        issues = ParseIssues()
        prepare_model(state, args.canvas, issues)
        # Encode through the parser so preset output exercises the same path.
        ron = _to_ron_stub(state)
        jobs.append(
            {
                "ron": ron,
                "name": args.name or f"default-{args.preset}",
                "source": {
                    "kind": "preset",
                    "preset": args.preset,
                    "simpleMode": args.preset == "simple",
                    "layoutRev": None,
                    "applyLayoutRev": False,
                    "ronSha256": hashlib.sha256(ron.encode("utf-8")).hexdigest(),
                    "ronBytes": len(ron.encode("utf-8")),
                    "customDocks": [],
                },
            }
        )
    else:
        if args.ron_file:
            try:
                with open(args.ron_file, "r", encoding="utf-8-sig") as f:
                    ron = f.read()
            except OSError as exc:
                print(f"error: cannot read RON file: {exc}", file=sys.stderr)
                return 2
            src_label = os.path.abspath(args.ron_file)
        else:
            ron = args.ron
            src_label = "<--ron>"
        jobs.append(
            {
                "ron": ron,
                "name": args.name or "layout",
                "source": {
                    "kind": "ron",
                    "file": src_label,
                    "slot": None,
                    "simpleMode": None,
                    "layoutRev": args.layout_rev,
                    "applyLayoutRev": args.layout_rev is not None,
                    "ronSha256": hashlib.sha256(ron.encode("utf-8")).hexdigest(),
                    "ronBytes": len(ron.encode("utf-8")),
                    "customDocks": [],
                },
            }
        )

    meta_base = base_meta(args.main_window, args.canvas, args.window, args.screen, profile_ui)
    exit_code = 0
    for job in jobs:
        try:
            result = convert_one(job["ron"], job["name"], meta_base, job["source"], include_ron=args.include_ron)
        except (RonError, ValueError) as exc:
            print(f"error: {job['name']}: {exc}", file=sys.stderr)
            exit_code = 2
            continue
        if args.no_validate:
            result.report["validation"] = {"ok": True, "skipped": True, "errors": []}
        if not result.report["ok"]:
            print(f"error: {job['name']}: conversion report has errors:", file=sys.stderr)
            for e in result.report["errors"]:
                print(f"  - {e}", file=sys.stderr)
            exit_code = 2
            # Still write the envelope so the failure is inspectable.
            if args.format in ("envelope", "all"):
                written = emit(result, args)
                print(f"wrote {', '.join(written)} (with failure report)", file=sys.stderr)
            continue
        written = emit(result, args)
        stats = result.report["stats"]
        print(
            f"{job['name']}: {stats['openDocks']} open, {stats['closedDocks']} closed, "
            f"{stats['groups']} groups, {stats['splits']} splits, depth {stats['depth']}, "
            f"{stats['floatingWindows']} floating"
        )
        if result.report["warnings"]:
            for w in result.report["warnings"]:
                print(f"  warning: {w}")
        for path in written:
            print(f"  wrote {path}")
        if args.verbose:
            for u in result.report["unsupported"]:
                print(f"  {u['severity']:>6} {u['feature']}: {u.get('count', '')}")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
