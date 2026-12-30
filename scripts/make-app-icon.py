#!/usr/bin/env python3
"""Render the WorkDive macOS app icon as an .icns from the shared voice mark.

The mark is the same three-bar voice glyph drawn by every platform
(`voice_bars` in `src/overlay/render.rs` and `voiceBars` in the Android app):
a graphite rounded tile carrying two short ink bars flanking a tall orange
centre bar. Requires Pillow and macOS `iconutil`.

    python3 scripts/make-app-icon.py [--output assets/AppIcon.icns]
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

SUPERSAMPLE = 4
CANVAS = 1024

# Shared voice glyph, in its 24-unit design grid (see `voice_bars`).
INK = (244, 241, 234)
ORANGE = (255, 149, 0)
# (dx, half-length, stroke width): two short ink side bars + tall orange centre.
BARS = (
    (-5.0, 4.0, 2.4),
    (5.0, 4.0, 2.4),
    (0.0, 7.0, 3.2),
)
# Glyph unit as a fraction of the tile size, matching the HUD/Android glyph.
UNIT_RATIO = 0.029


def capsule(
    draw: ImageDraw.ImageDraw,
    cx: float,
    cy: float,
    half: float,
    width: float,
    fill: tuple[int, int, int, int],
) -> None:
    """A round-capped vertical bar: `half` is the segment half-length."""
    r = width / 2
    top = cy - half - r
    bottom = cy + half + r
    draw.rounded_rectangle((cx - r, top, cx + r, bottom), radius=r, fill=fill)


def build_icon(size: int) -> Image.Image:
    s = size * SUPERSAMPLE
    # Graphite rounded tile, slightly lighter at the top.
    gradient = Image.new("RGB", (1, s))
    top, bottom = (34, 36, 42), (14, 15, 17)
    for y in range(s):
        t = y / (s - 1)
        gradient.putpixel(
            (0, y), tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
        )
    gradient = gradient.resize((s, s))
    inset = round(size * 100 / 1024 * SUPERSAMPLE)
    radius = round(size * 186 / 1024 * SUPERSAMPLE)
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (inset, inset, s - inset - 1, s - inset - 1), radius=radius, fill=255
    )
    tile = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    tile.paste(gradient, (0, 0), mask)

    rim = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(rim).rounded_rectangle(
        (inset, inset, s - inset - 1, s - inset - 1),
        radius=radius,
        outline=(255, 255, 255, 26),
        width=max(1, round(3 * size / 1024 * SUPERSAMPLE)),
    )
    tile = Image.alpha_composite(tile, rim)

    unit = size * UNIT_RATIO * SUPERSAMPLE
    cx, cy = s / 2, s / 2

    # Soft drop shadow under the bars, clipped to the tile.
    shadow = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    dy = round(12 * size / 1024 * SUPERSAMPLE)
    for dx, half, width in BARS:
        capsule(sd, cx + dx * unit, cy + dy, half * unit, width * unit, (0, 0, 0, 120))
    shadow = shadow.filter(ImageFilter.GaussianBlur(18 * size / 1024 * SUPERSAMPLE))
    shadow.putalpha(Image.composite(shadow.getchannel("A"), Image.new("L", (s, s), 0), mask))
    tile = Image.alpha_composite(tile, shadow)

    mark = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    md = ImageDraw.Draw(mark)
    for dx, half, width in BARS:
        fill = ORANGE if dx == 0 else INK
        capsule(md, cx + dx * unit, cy, half * unit, width * unit, fill + (255,))
    mark.putalpha(Image.composite(mark.getchannel("A"), Image.new("L", (s, s), 0), mask))
    tile = Image.alpha_composite(tile, mark)
    return tile.resize((size, size), Image.LANCZOS)


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", default=str(root / "assets" / "AppIcon.icns"))
    args = parser.parse_args()

    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    master = build_icon(CANVAS)

    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "AppIcon.iconset"
        iconset.mkdir()
        for points in (16, 32, 128, 256, 512):
            master.resize((points, points), Image.LANCZOS).save(
                iconset / f"icon_{points}x{points}.png", "PNG"
            )
            master.resize((points * 2, points * 2), Image.LANCZOS).save(
                iconset / f"icon_{points}x{points}@2x.png", "PNG"
            )
        iconutil = shutil.which("iconutil")
        if not iconutil:
            print("iconutil not found; this runs on macOS only", file=sys.stderr)
            return 1
        subprocess.run(
            [iconutil, "-c", "icns", str(iconset), "-o", str(output)], check=True
        )
    print(f"wrote {output} ({output.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
