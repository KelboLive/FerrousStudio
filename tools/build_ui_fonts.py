#!/usr/bin/env python3
"""Builds the UI fonts in app/assets/fonts and the icon table in app/src/icon_table.rs.

    npm pack geist @phosphor-icons/web   # then unpack both
    python3 tools/build_ui_fonts.py <geist package dir> <phosphor web package dir>

Geist (SIL OFL 1.1) gets its tabular digits as the default ones, so a number that changes every
second does not make its row jump. It is renamed because it is a modified version.

The icons (Phosphor, MIT) become one font holding only the glyphs the app draws. It also answers for
the symbol and emoji characters the interface writes inside labels, so those are drawn in the same
set instead of whatever emoji face the PC has.
"""
import re
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "app/assets/fonts"

# Rust variant: (Phosphor name, weight). Line-only shapes come from Bold: Fill has no solid form.
ICONS = {
    "Plus": ("plus", "bold"), "Minus": ("minus", "bold"), "ArrowUp": ("arrow-up", "bold"),
    "ArrowDown": ("arrow-down", "bold"), "Play": ("play", "fill"), "Stop": ("stop", "fill"),
    "Record": ("record", "fill"), "Eye": ("eye", "fill"), "EyeOff": ("eye-slash", "fill"),
    "Lock": ("lock-simple", "fill"), "Unlock": ("lock-simple-open", "fill"), "Trash": ("trash", "fill"),
    "Save": ("clock-counter-clockwise", "bold"), "Monitor": ("video-camera", "fill"),
    "Broadcast": ("broadcast", "bold"), "Studio": ("monitor-play", "fill"), "Gear": ("gear-six", "fill"),
    "Folder": ("folder-open", "fill"), "Dots": ("dots-three", "bold"), "Grid": ("squares-four", "fill"),
    "List": ("rows", "fill"), "Search": ("magnifying-glass", "bold"), "Close": ("x", "bold"),
    "Check": ("check-circle", "fill"), "Tick": ("check", "bold"), "Warn": ("warning", "fill"),
    "Info": ("info", "fill"), "CaretDown": ("caret-down", "bold"), "CaretRight": ("caret-right", "bold"),
    "CaretLeft": ("caret-left", "bold"), "Undo": ("arrow-counter-clockwise", "bold"),
    "Redo": ("arrow-clockwise", "bold"), "Pencil": ("pencil-simple", "fill"), "Copy": ("copy", "fill"),
    "Sliders": ("sliders-horizontal", "fill"), "Faders": ("faders", "fill"), "Filters": ("magic-wand", "fill"),
    "Transform": ("frame-corners", "bold"), "Crop": ("crop", "bold"), "Fit": ("arrows-out", "bold"),
    "Speaker": ("speaker-high", "fill"), "Muted": ("speaker-x", "fill"), "Headphones": ("headphones", "fill"),
    "Mic": ("microphone", "fill"), "Desktop": ("desktop-tower", "fill"), "Music": ("music-notes", "fill"),
    "Headset": ("headset", "fill"), "Waves": ("waveform", "bold"),
    "Webcam": ("webcam", "fill"), "Game": ("game-controller", "fill"), "Display": ("monitor", "fill"),
    "Window": ("app-window", "fill"), "Browser": ("globe", "bold"), "Image": ("image", "fill"),
    "Media": ("film-strip", "fill"), "Text": ("text-t", "bold"), "Color": ("palette", "fill"),
    "Scene": ("squares-four", "fill"), "Link": ("link", "bold"), "Pattern": ("checkerboard", "fill"),
    "Puzzle": ("puzzle-piece", "fill"), "Group": ("folder", "fill"), "Layers": ("stack", "fill"),
    "Alerts": ("bell-ringing", "fill"), "Chat": ("chat-circle-dots", "fill"),
    "Cut": ("scissors", "bold"), "Fade": ("gradient", "fill"), "Slide": ("arrow-square-right", "fill"),
    "Swipe": ("hand-swipe-right", "fill"), "Wipe": ("circle-half", "fill"), "Swap": ("swap", "fill"),
    "Cpu": ("cpu", "fill"), "Gpu": ("graphics-card", "fill"), "Disk": ("hard-drives", "fill"),
    "Gauge": ("gauge", "fill"), "Wifi": ("wifi-high", "fill"), "Pulse": ("pulse", "bold"),
    "Chart": ("chart-bar", "fill"), "Cube": ("cube", "fill"), "Phone": ("device-mobile", "fill"),
    "Users": ("users", "fill"), "UserPlus": ("user-plus", "fill"), "User": ("user", "fill"),
    "Heart": ("heart", "fill"), "Share": ("share-fat", "fill"), "Crown": ("crown-simple", "fill"),
    "Question": ("chat-teardrop-text", "fill"), "Thanks": ("check-fat", "fill"), "Gem": ("diamond", "fill"),
    "Keyboard": ("keyboard", "fill"), "Wrench": ("wrench", "fill"), "Key": ("key", "fill"),
    "Download": ("download-simple", "bold"), "Upload": ("upload-simple", "bold"),
    "Import": ("arrow-square-in", "fill"), "External": ("arrow-square-out", "bold"),
    "Megaphone": ("megaphone", "fill"), "Bulb": ("lightbulb", "fill"), "Star": ("star", "fill"),
    "Lightning": ("lightning", "fill"), "Switch": ("arrow-fat-right", "fill"), "FlipH": ("flip-horizontal", "fill"),
    "FlipV": ("flip-vertical", "fill"), "Center": ("align-center-horizontal", "fill"), "Rename": ("textbox", "bold"),
    "Spinner": ("circle-notch", "bold"), "Dot": ("circle", "fill"), "Ring": ("circle", "bold"),
    "Block": ("prohibit", "bold"), "Home": ("house", "fill"), "Eject": ("eject", "fill"),
    "Swaps": ("arrows-left-right", "bold"), "Square": ("square", "fill"), "Clock": ("clock", "fill"),
}
# Characters the interface writes inside labels, and the icon that answers for each.
ALIASES = {
    "⟳": "Redo", "⛔": "Block", "✖": "Close", "✕": "Close", "✔": "Tick", "✓": "Tick", "⚠": "Warn",
    "🎧": "Headphones", "🔇": "Muted", "🔈": "Speaker", "🔊": "Speaker", "✏": "Pencil", "⇄": "Swaps",
    "▾": "CaretDown", "▴": "ArrowUp", "📁": "Folder", "⚙": "Gear", "■": "Square", "●": "Dot", "○": "Ring",
    "▶": "Play", "◀": "CaretLeft", "↺": "Undo", "⟲": "Undo", "↶": "Undo", "↷": "Redo", "⌂": "Home",
    "⚡": "Lightning", "★": "Star", "⭐": "Star", "🔍": "Search", "🎁": "Heart", "⬇": "ArrowDown", "⬆": "ArrowUp",
    "🗑": "Trash", "🔒": "Lock", "🔓": "Unlock", "🌐": "Browser", "🪟": "Window", "🖼": "Image", "🖥": "Display",
    "🔤": "Text", "🅰": "Text", "📷": "Webcam", "🎮": "Game", "🔗": "Link", "🎞": "Media", "🎬": "Scene",
    "▤": "Pattern", "⧉": "Copy", "📡": "Broadcast", "🎙": "Mic", "🎤": "Mic", "🎵": "Music", "♪": "Music",
    "👁": "Eye", "⏹": "Stop", "⏺": "Record", "💾": "Save", "🔔": "Alerts", "💬": "Chat", "➕": "Plus",
    "❤": "Heart", "💎": "Gem", "👑": "Crown", "⏏": "Eject", "🛡": "Lock", "💡": "Bulb", "🧩": "Puzzle",
}
UPM = 1000
# Drawn a little larger than the text and centred on its capitals.
BOX, CAP = 1180, 710


def geist(src: Path) -> None:
    for cut in ("Regular", "SemiBold", "Bold"):
        f = TTFont(src / f"dist/fonts/geist-sans/Geist-{cut}.ttf")
        subst = {}
        for rec in f["GSUB"].table.FeatureList.FeatureRecord:
            if rec.FeatureTag == "tnum":
                for i in rec.Feature.LookupListIndex:
                    for st in f["GSUB"].table.LookupList.Lookup[i].SubTable:
                        st = getattr(st, "ExtSubTable", st)
                        subst.update(getattr(st, "mapping", {}))
        for table in f["cmap"].tables:
            for code in [*range(0x30, 0x3A), 0x2B, 0x2D, 0x2E, 0x2212, 0x25]:
                if code in range(0x30, 0x3A) and table.cmap.get(code) in subst:
                    table.cmap[code] = subst[table.cmap[code]]
        for n in f["name"].names:
            if n.nameID in (1, 3, 4, 6, 16):
                n.string = n.toUnicode().replace("Geist", "Ferrous UI" if n.nameID != 6 else "FerrousUI")
        for tag in ("GSUB", "GPOS", "GDEF", "DSIG", "STAT", "meta"):
            if tag in f and tag != "GPOS":
                del f[tag]
        if cut == "Bold":
            # Only large numbers are set this heavy.
            sub = Subsetter(Options(layout_features=[], name_IDs=["*"]))
            sub.populate(text=" 0123456789,.$+-KM%")
            sub.subset(f)
        f.save(OUT / f"FerrousUI-{cut}.ttf")
        print(cut, "tabular digits:", bool(subst))


def icons(src: Path) -> None:
    fonts, codes = {}, {}
    for weight, folder in (("fill", "Phosphor-Fill"), ("bold", "Phosphor-Bold")):
        fonts[weight] = TTFont(src / f"src/{weight}/{folder}.ttf")
        css = (src / f"src/{weight}/style.css").read_text()
        codes[weight] = {
            m[1]: int(m[2], 16)
            for m in re.finditer(rf"\.ph-{weight}\.ph-([\w-]+):before\s*{{\s*content:\s*\"\\([0-9a-f]+)\"", css)
        }
    glyphs = {".notdef": TTGlyphPen(None).glyph()}
    metrics, cmap, order = {".notdef": (600, 0)}, {}, [".notdef"]
    for i, (name, (icon, weight)) in enumerate(ICONS.items()):
        f = fonts[weight]
        upm = f["head"].unitsPerEm
        gname = f.getBestCmap()[codes[weight][icon]]
        gs = f.getGlyphSet()
        s = BOX / upm
        # The set's em box runs from its descender up; centre that box on the capitals.
        mid = (f["hhea"].ascent + f["hhea"].descent) / 2
        pen = TTGlyphPen(None)
        gs[gname].draw(TransformPen(pen, (s, 0, 0, s, 0, CAP / 2 - mid * s)))
        glyphs[name] = pen.glyph()
        metrics[name] = (BOX, 0)
        order.append(name)
        cmap[0xE000 + i] = name
    for ch, name in ALIASES.items():
        cmap[ord(ch)] = name
    # A colour-emoji selector after a symbol draws nothing.
    glyphs["blank"], metrics["blank"] = TTGlyphPen(None).glyph(), (0, 0)
    order.append("blank")
    cmap[0xFE0F] = "blank"
    fb = FontBuilder(UPM, isTTF=True)
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap(cmap)
    fb.setupGlyf(glyphs)
    glyf = fb.font["glyf"]
    fb.setupHorizontalMetrics({n: (w, getattr(glyf[n], "xMin", 0) or 0) for n, (w, _) in metrics.items()})
    ref = TTFont(OUT / "FerrousUI-Regular.ttf")["hhea"]
    fb.setupHorizontalHeader(ascent=ref.ascent, descent=ref.descent, lineGap=ref.lineGap)
    fb.setupNameTable({"familyName": "Ferrous Icons", "styleName": "Regular"})
    fb.setupOS2(sTypoAscender=ref.ascent, sTypoDescender=ref.descent, usWinAscent=ref.ascent, usWinDescent=-ref.descent)
    fb.setupPost()
    fb.save(OUT / "FerrousIcons.ttf")
    lines = [
        "// Generated by tools/build_ui_fonts.py. Do not edit by hand.\n",
        "/// Every icon the interface draws. The drawings are Phosphor's (MIT), in one small font.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]",
        "#[allow(dead_code)]",
        "pub enum Icon {", *[f"    {n}," for n in ICONS], "}\n",
        "/// The number of icons in the font.",
        "#[cfg(test)]",
        f"pub const COUNT: u32 = {len(ICONS)};",
    ]
    (ROOT / "app/src/icon_table.rs").write_text("\n".join(lines) + "\n")
    print(len(ICONS), "icons,", (OUT / "FerrousIcons.ttf").stat().st_size, "bytes")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    geist(Path(sys.argv[1]))
    icons(Path(sys.argv[2]))
