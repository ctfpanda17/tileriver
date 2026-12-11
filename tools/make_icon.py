"""Draw the TileRiver (磚河) icon: a cream tile with the gold Star on felt green.

Writes:
  crates/client/icon.ico    multi-size icon embedded into the Windows .exe
  crates/client/icon_64.rgba raw 64x64 RGBA used for the window/taskbar icon

Run from the repo root:  python tools/make_icon.py   (needs Pillow)
"""

import math
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

S = 1024  # draw large, then downscale for clean edges

FELT = (19, 72, 47)
FELT_LIGHT = (32, 104, 68)
TILE = (250, 245, 232)
TILE_EDGE = (214, 204, 182)
GOLD = (242, 168, 13)
GOLD_DARK = (196, 128, 8)


def rounded(draw, box, radius, fill):
    draw.rounded_rectangle(box, radius=radius, fill=fill)


def triangle(cx, cy, r, up):
    pts = []
    for k in range(3):
        a = math.radians((-90 if up else 90) + k * 120)
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts


def draw_icon() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    # Felt background: rounded square with a soft top-to-bottom gradient.
    bg = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        t = y / (S - 1)
        c = tuple(round(FELT_LIGHT[i] * (1 - t) + FELT[i] * t) for i in range(3))
        gd.line([(0, y), (S, y)], fill=c + (255,))
    mask = Image.new("L", (S, S), 0)
    rounded(ImageDraw.Draw(mask), (24, 24, S - 24, S - 24), 200, 255)
    bg.paste(grad, (0, 0), mask)
    img.alpha_composite(bg)

    # Tile with a drop shadow.
    tw, th = 560, 740
    x0, y0 = (S - tw) // 2, (S - th) // 2 - 10
    shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    rounded(ImageDraw.Draw(shadow), (x0 + 18, y0 + 30, x0 + tw + 18, y0 + th + 30), 80, (0, 0, 0, 120))
    img.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(22)))
    d = ImageDraw.Draw(img)
    rounded(d, (x0, y0, x0 + tw, y0 + th), 80, TILE_EDGE)
    rounded(d, (x0 + 10, y0 + 6, x0 + tw - 10, y0 + th - 22), 72, TILE)

    # Gold six-pointed star, same shape as the in-game Star tile.
    cx, cy, r = S / 2, y0 + th / 2 - 8, 230
    for up in (True, False):
        d.polygon(triangle(cx + 6, cy + 10, r, up), fill=GOLD_DARK)
    for up in (True, False):
        d.polygon(triangle(cx, cy, r, up), fill=GOLD)
    return img


def main():
    root = Path(__file__).resolve().parent.parent
    out = root / "crates" / "client"
    big = draw_icon()
    sizes = [256, 128, 64, 48, 32, 24, 16]
    big.resize((256, 256), Image.LANCZOS).save(out / "icon.ico", sizes=[(s, s) for s in sizes])
    (out / "icon_64.rgba").write_bytes(big.resize((64, 64), Image.LANCZOS).tobytes())
    big.resize((256, 256), Image.LANCZOS).save(root / "tools" / "icon_preview.png")
    print("wrote", out / "icon.ico", "and", out / "icon_64.rgba")


if __name__ == "__main__":
    main()
