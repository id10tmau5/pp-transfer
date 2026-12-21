#!/usr/bin/env python3
# =============================================================================
# File        : make_brand.py
# Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
# Description : Generates the "Signal" brand assets: app icon (SVG + PNGs +
#               icns/ico/PNG app icons) and the wordmark (SVG with text converted to
#               paths + PNG previews). Re-run after any design tweak.
# Author      : Rocky Cooper (id10tmau5)
# Version     : 1.0.0
# Created     : 2026-12-20
# License     : MIT
# Usage       : python3 design/make_brand.py [path/to/Inter-Bold.otf] [path/to/Inter-Medium.otf]
# Requires    : pip install cairosvg fonttools pillow
# =============================================================================

import io
import os
import sys

import cairosvg
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "brand")
ICONS = os.path.normpath(os.path.join(HERE, "..", "app", "src-tauri", "icons"))

# --- Signal palette (also documented in design/README.md) --------------------
PALETTE = {
    "bg_top": "#0D131A",
    "bg_bottom": "#04060A",
    "teal": "#19E3D8",
    "cyan": "#5CF6FF",
    "teal_deep": "#0B8F8A",
    "ink": "#E8F1F2",
    "muted": "#8A9BA3",
}


def icon_svg(simple=False):
    """Return the app icon as SVG text. simple=True drops fine detail for 16-32 px."""
    p = PALETTE
    stroke = 46 if simple else 30
    brackets = "" if simple else f"""
    <g fill="{p['cyan']}">
      <path d="M246 382h86v26h-60v60h-26z"/>
      <path d="M778 382h-86v26h60v60h26z"/>
      <path d="M246 762h86v-26h-60v-60h-26z"/>
      <path d="M778 762h-86v-26h60v-60h26z"/>
    </g>"""
    seam = "" if simple else f'<path d="M262 472h500" stroke="{p["teal_deep"]}" stroke-width="10" stroke-linecap="round"/>'
    pulse = "M300 600h92l40-86 60 168 52-128 34 46h88"
    glow_layers = "" if simple else f"""
    <path d="{pulse}" fill="none" stroke="{p['teal']}" stroke-opacity="0.10" stroke-width="64" stroke-linecap="round" stroke-linejoin="round"/>
    <path d="{pulse}" fill="none" stroke="{p['teal']}" stroke-opacity="0.20" stroke-width="40" stroke-linecap="round" stroke-linejoin="round"/>"""
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="{p['bg_top']}"/>
      <stop offset="1" stop-color="{p['bg_bottom']}"/>
    </linearGradient>
    <radialGradient id="halo" cx="0.5" cy="0.62" r="0.5">
      <stop offset="0" stop-color="{p['teal']}" stop-opacity="0.22"/>
      <stop offset="1" stop-color="{p['teal']}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect x="100" y="100" width="824" height="824" rx="185" fill="url(#bg)"/>
  <rect x="100" y="100" width="824" height="824" rx="185" fill="url(#halo)"/>
  <rect x="101.5" y="101.5" width="821" height="821" rx="184" fill="none" stroke="#FFFFFF" stroke-opacity="0.06" stroke-width="3"/>
  <!-- road case handle -->
  <rect x="432" y="306" width="160" height="{60 if simple else 46}" rx="22" fill="none" stroke="{p['teal']}" stroke-width="{stroke * 0.8:.0f}"/>
  <!-- road case body -->
  <rect x="262" y="398" width="500" height="348" rx="44" fill="#0A1117" stroke="{p['teal']}" stroke-width="{stroke}"/>
  {seam}{brackets}
  <!-- signal pulse with arrow: the show travelling -->{glow_layers}
  <path d="{pulse}" fill="none" stroke="{p['cyan']}" stroke-width="{34 if simple else 22}" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M676 566l40 34-40 34" fill="none" stroke="{p['cyan']}" stroke-width="{34 if simple else 22}" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
"""


def text_path(font_path, text, size, x, y, tracking=0.0):
    """Convert a string to one SVG path (no live text). Returns (path_d, advance_width)."""
    font = TTFont(font_path)
    glyph_set = font.getGlyphSet()
    cmap = font.getBestCmap()
    scale = size / font["head"].unitsPerEm
    pen = SVGPathPen(glyph_set)
    cursor = 0.0
    for ch in text:
        name = cmap.get(ord(ch))
        if name is None:
            continue
        glyph = glyph_set[name]
        tpen = TransformPen(pen, (scale, 0, 0, -scale, x + cursor, y))
        glyph.draw(tpen)
        cursor += glyph.width * scale + tracking
    return pen.getCommands(), cursor - tracking


def wordmark_svg(bold, medium, dark_background=True):
    """Icon + 'ROADIE' + 'for ProPresenter', all as paths."""
    p = PALETTE
    word, w1 = text_path(bold, "ROADIE", 150, 300, 205, tracking=10)
    sub, w2 = text_path(medium, "for ProPresenter", 56, 304, 285, tracking=1)
    width = int(300 + max(w1, w2) + 60)
    icon = icon_svg().split("\n", 1)[1].rsplit("</svg>", 1)[0]
    background = f'<rect width="{width}" height="340" rx="36" fill="{p["bg_bottom"]}"/>' if dark_background else ""
    word_fill = p["ink"] if dark_background else "#0B1016"
    sub_fill = p["teal"] if dark_background else p["teal_deep"]
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} 340" width="{width}" height="340">
  {background}
  <g transform="translate(20 20) scale(0.293)">{icon}</g>
  <path d="{word}" fill="{word_fill}"/>
  <path d="{sub}" fill="{sub_fill}"/>
</svg>
"""


def render_png(svg_text, size_px, path=None):
    """Render SVG text to a PNG of the given width; returns a PIL image."""
    data = cairosvg.svg2png(bytestring=svg_text.encode(), output_width=size_px)
    if path:
        with open(path, "wb") as fh:
            fh.write(data)
    return Image.open(io.BytesIO(data)).convert("RGBA")


def write(path, text):
    """Write a text file with a trailing newline."""
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(text)


def main():
    bold = sys.argv[1] if len(sys.argv) > 1 else "/usr/share/fonts/opentype/inter/Inter-Bold.otf"
    medium = sys.argv[2] if len(sys.argv) > 2 else "/usr/share/fonts/opentype/inter/Inter-Medium.otf"
    os.makedirs(OUT, exist_ok=True)

    full, simple = icon_svg(), icon_svg(simple=True)
    write(os.path.join(OUT, "icon.svg"), full)
    write(os.path.join(OUT, "icon-small.svg"), simple)
    render_png(full, 1024, os.path.join(OUT, "icon-1024.png"))
    render_png(full, 256, os.path.join(OUT, "icon-256.png"))

    for dark in (True, False):
        svg = wordmark_svg(bold, medium, dark)
        name = "wordmark-dark" if dark else "wordmark-light"
        write(os.path.join(OUT, name + ".svg"), svg)
        render_png(svg, 1200, os.path.join(OUT, name + ".png"))

    # AppIcon.icns: detailed art for 64 px and up, simplified art below that.
    sizes = [16, 32, 64, 128, 256, 512, 1024]
    images = [render_png(simple if s <= 32 else full, s) for s in sizes]
    base = images[-1]
    os.makedirs(ICONS, exist_ok=True)
    base.save(os.path.join(ICONS, "icon.icns"), append_images=images[:-1])
    # Windows .ico and the PNG sizes Tauri bundles.
    base.save(os.path.join(ICONS, "icon.ico"), sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    for name, size in (("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon.png", 512)):
        render_png(simple if size <= 32 else full, size, os.path.join(ICONS, name))
    print("Wrote brand assets to", OUT, "and", ICONS)


if __name__ == "__main__":
    main()
