#!/usr/bin/env python3
"""Render the app icon from docs/design/icon/*.svg into every file that ships it.

    python tools/app_icon.py

Needs rsvg-convert (librsvg). Three drawings, because fine detail turns to dust when it is small:
`icon.svg` for 48 px and up, `icon-small.svg` with a few large embers below that, and
`icon-tiny.svg` without any for 16 and 20 px. The running app only ever shows its icon small (title
bar, taskbar, tray, top bar), so it embeds the small drawing.
"""

import os
import struct
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ART = os.path.join(ROOT, "docs", "design", "icon")
# 20 and 40 are what Windows asks for at 125 % scaling.
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def png(size, name=None):
    name = name or ("icon-tiny" if size < 24 else "icon-small" if size < 48 else "icon")
    art = os.path.join(ART, f"{name}.svg")
    return subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size), art], check=True, capture_output=True
    ).stdout


def rgba(size):
    from io import BytesIO

    from PIL import Image

    return Image.open(BytesIO(png(size, "icon-small"))).convert("RGBA").tobytes()


def ico():
    images = [png(size) for size in ICO_SIZES]
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in zip(ICO_SIZES, images):
        side = size % 256  # 256 is written as 0
        out += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(images)


def write(path, data):
    with open(os.path.join(ROOT, *path.split("/")), "wb") as f:
        f.write(data)
    print(f"wrote {path} ({len(data) / 1024:.0f} KB)")


if __name__ == "__main__":
    write("app/windows/ferrous.ico", ico())
    write("app/assets/icon-128.rgba", rgba(128))
    write("app/assets/logo-52.rgba", rgba(52))
    write("app/assets/icon-256.png", png(256))
    write("docs/icon.png", png(256))
