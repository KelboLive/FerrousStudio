#!/usr/bin/env python3
"""Builds the repository's share card and README hero images.

- docs/social-preview.png: the 1280x640 card GitHub shows when the repository is linked. Upload it
  under Settings -> Social preview; GitHub has no API for that image.
- docs/hero.png: the 1600x900 framed screenshot at the top of the README.

Both use the application screenshot and the icon's warm accent.

    python tools/social_preview.py
"""

import os

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WIDTH, HEIGHT = 1280, 640
BACKGROUND = (10, 9, 16)
TEXT = (244, 241, 250)
MUTED = (169, 162, 186)
ACCENT = (255, 122, 47)


def font(name, size):
    return ImageFont.truetype(os.path.join("C:\\Windows\\Fonts", name), size)


def glow(canvas, centre, radius, colour, alpha):
    """A soft radial patch, added in its own layer so it can be blurred."""
    layer = Image.new("RGBA", canvas.size, (0, 0, 0, 0))
    x, y = centre
    ImageDraw.Draw(layer).ellipse((x - radius, y - radius, x + radius, y + radius), fill=(*colour, alpha))
    canvas.alpha_composite(layer.filter(ImageFilter.GaussianBlur(radius / 2)))


def gradient(width, height, stops):
    """A horizontal black gradient: `stops` is a list of (x, alpha) from left to right."""
    strip = Image.new("L", (width, 1))
    pixels = strip.load()
    for x in range(width):
        alpha = 0
        for (x0, a0), (x1, a1) in zip(stops, stops[1:]):
            if x0 <= x <= x1:
                t = (x - x0) / max(1, x1 - x0)
                alpha = round(a0 + (a1 - a0) * t)
                break
        pixels[x, 0] = alpha
    return strip.resize((width, height))


def hero():
    """The README hero: the screenshot in a soft rounded frame over the brand backdrop."""
    card = Image.new("RGBA", (1600, 900), BACKGROUND)
    glow(card, (250, 120), 520, (109, 59, 232), 60)
    glow(card, (1450, 820), 460, ACCENT, 45)

    shot = Image.open(os.path.join(ROOT, "docs", "screenshot.png")).convert("RGBA")
    width = 1440
    height = round(shot.height * width / shot.width)
    shot = shot.resize((width, height), Image.LANCZOS)
    x, y = (1600 - width) // 2, (900 - height) // 2

    # A soft drop shadow, then the screenshot, clipped to rounded corners, then a hairline edge.
    shadow = Image.new("RGBA", card.size, (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((x - 6, y + 10, x + width + 6, y + height + 18), 26, fill=(0, 0, 0, 190))
    card.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(26)))

    mask = Image.new("L", shot.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, width - 1, height - 1), 16, fill=255)
    shot.putalpha(mask)
    card.alpha_composite(shot, (x, y))
    ImageDraw.Draw(card).rounded_rectangle((x, y, x + width - 1, y + height - 1), 16, outline=(255, 255, 255, 30), width=1)

    out = os.path.join(ROOT, "docs", "hero.png")
    card.convert("RGB").save(out, optimize=True)
    print(f"wrote {out} ({os.path.getsize(out) / 1024:.0f} KB)")


def main():
    social()
    hero()


def social():
    card = Image.open(os.path.join(ROOT, "docs", "screenshot.png")).convert("RGBA")
    # Fill the card with the screenshot, cropping a little top and bottom.
    scale = WIDTH / card.width
    card = card.resize((WIDTH, round(card.height * scale)), Image.LANCZOS)
    top = max(0, (card.height - HEIGHT) // 2)
    card = card.crop((0, top, WIDTH, top + HEIGHT))

    # Darken it into a backdrop: the interface stays recognisable without competing with the text.
    card.alpha_composite(Image.new("RGBA", card.size, (*BACKGROUND, 190)))
    glow(card, (170, 120), 420, (109, 59, 232), 70)
    glow(card, (1120, 560), 380, ACCENT, 55)
    # More black on the left, where the text is.
    shade = Image.new("RGBA", card.size, (0, 0, 0, 0))
    shade.putalpha(gradient(WIDTH, HEIGHT, [(0, 235), (520, 200), (800, 90), (WIDTH, 40)]))
    card.alpha_composite(shade)

    draw = ImageDraw.Draw(card)
    icon = Image.open(os.path.join(ROOT, "docs", "icon.png")).convert("RGBA").resize((112, 112), Image.LANCZOS)
    card.alpha_composite(icon, (80, 80))

    draw.text((80, 232), "OPEN SOURCE  ·  WINDOWS", font=font("segoeuib.ttf", 19), fill=ACCENT)
    draw.text((76, 262), "Ferrous Studio", font=font("seguisb.ttf", 78), fill=TEXT)
    draw.rectangle((82, 372, 154, 377), fill=ACCENT)
    draw.text((80, 402), "Record and stream with less CPU and GPU.", font=font("segoeui.ttf", 30), fill=TEXT)
    draw.text((80, 450), "GPU compositing  ·  zero-copy encoding  ·  vertical canvas", font=font("segoeui.ttf", 23), fill=MUTED)
    draw.text((80, 548), "github.com/KelboLive/FerrousStudio", font=font("segoeuil.ttf", 20), fill=MUTED)

    out = os.path.join(ROOT, "docs", "social-preview.png")
    card.convert("RGB").save(out, optimize=True)
    print(f"wrote {out} ({os.path.getsize(out) / 1024:.0f} KB)")


if __name__ == "__main__":
    main()
