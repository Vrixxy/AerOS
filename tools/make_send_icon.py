"""Draws the "Send to AerOS" Shortcut icon in the dock's style: one flat,
solid geometric glyph (an arrow dropping into a tray) on a plain tile. Full
square, since iOS rounds home-screen icons itself.

    python tools/make_send_icon.py [out-dir]

Writes send-to-aeros.png (black on white, like the dock) and
send-to-aeros-dark.png (white on black).
"""
import os
import sys

from PIL import Image, ImageDraw

SIZE = 1024
SCALE = 4
S = SIZE * SCALE
u = S / 1024
OUT = sys.argv[1] if len(sys.argv) > 1 else "build/icons"


def glyph(draw, ink):
    cx = 512 * u
    # Arrow: square shaft, sharp head.
    draw.rectangle([cx - 52 * u, 196 * u, cx + 52 * u, 520 * u], fill=ink)
    draw.polygon([(cx - 196 * u, 470 * u), (cx + 196 * u, 470 * u), (cx, 666 * u)], fill=ink)
    # Tray: an open bracket of the same weight as the shaft.
    left, right, top, bottom, weight = 236 * u, 788 * u, 640 * u, 828 * u, 104 * u
    draw.rectangle([left, bottom - weight, right, bottom], fill=ink)
    draw.rectangle([left, top, left + weight, bottom], fill=ink)
    draw.rectangle([right - weight, top, right, bottom], fill=ink)


def make(name, paper, ink):
    canvas = Image.new("RGB", (S, S), paper)
    glyph(ImageDraw.Draw(canvas), ink)
    path = os.path.join(OUT, name)
    canvas.resize((SIZE, SIZE), Image.LANCZOS).save(path)
    print(path)


os.makedirs(OUT, exist_ok=True)
make("send-to-aeros.png", (242, 242, 242), (17, 17, 17))
make("send-to-aeros-dark.png", (17, 17, 17), (242, 242, 242))
