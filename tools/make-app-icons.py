"""Draws the AerOS app icons in the Liquid Glass style.

Each icon is a full-bleed squircle in one flat colour, with layered, bevelled
glass glyphs that refract (and slightly split) whatever is behind
them. Glyph geometry uses the distance helpers in tools/make-icons.py.

Writes assets/icons/app/<name>.png and assets/app-icons.bin: one 160x160
straight-alpha RGBA tile per draw_icon kind (0..=9) in kernel/src/desktop.rs.
Kind 6 (Trash, the user's own art) stays blank and keeps its white tile.

Run: python3 tools/make-app-icons.py [--sheet out.png]
"""

import importlib.util
import math
import os
import sys

import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
_spec = importlib.util.spec_from_file_location("mk", os.path.join(HERE, "make-icons.py"))
mk = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mk)

OUT = 160
SS = 2
R = OUT * SS
U = 64 / R
_ys, _xs = np.mgrid[0:R, 0:R].astype(np.float64)
mk.PX, mk.PY = (_xs + 0.5) * U, (_ys + 0.5) * U
X, Y = mk.PX, mk.PY
box, circle, segment, polyline = mk.box, mk.circle, mk.segment, mk.polyline
union, cut, rotated, rpoly, smin = mk.union, mk.cut, mk.rotated, mk.rpoly, mk.smin

WHITE = np.array((1.0, 1.0, 1.0))
LIGHT = np.array((-0.25, -0.75, 0.6))
LIGHT = LIGHT / np.linalg.norm(LIGHT)
HALF = LIGHT + np.array((0, 0, 1.0))
HALF = HALF / np.linalg.norm(HALF)


def rgb(hex_colour):
    return np.array([int(hex_colour[i:i + 2], 16) / 255 for i in (1, 3, 5)])


def cover(d):
    return np.clip(0.5 - d / U, 0, 1)


def blur(a, sigma):
    """Separable Gaussian blur of a 2-D array; `sigma` in icon units."""
    s = sigma / U
    radius = int(math.ceil(s * 3))
    k = np.exp(-0.5 * (np.arange(-radius, radius + 1) / s) ** 2)
    k /= k.sum()
    for axis in (0, 1):
        pad = [(radius, radius) if i == axis else (0, 0) for i in (0, 1)]
        padded = np.pad(a, pad, mode="edge")
        a = sum(w * np.take(padded, range(j, j + R), axis=axis) for j, w in enumerate(k))
    return a


def blur3(img, sigma):
    return np.dstack([blur(img[..., i], sigma) for i in range(3)])


def sample(img, sx, sy):
    """Bilinear lookup of a single channel at pixel coordinates."""
    sx = np.clip(sx, 0, R - 1.001)
    sy = np.clip(sy, 0, R - 1.001)
    x0, y0 = sx.astype(int), sy.astype(int)
    fx, fy = sx - x0, sy - y0
    top = img[y0, x0] * (1 - fx) + img[y0, x0 + 1] * fx
    bottom = img[y0 + 1, x0] * (1 - fx) + img[y0 + 1, x0 + 1] * fx
    return top * (1 - fy) + bottom * fy


def norm_d(f):
    """Turns an implicit function into an approximate distance (units)."""
    gy, gx = np.gradient(f)
    return f / (np.hypot(gx, gy) / U + 1e-9)


def squircle(n=4.2):
    k = (np.abs((X - 32) / 32) ** n + np.abs((Y - 32) / 32) ** n) ** (1 / n)
    return norm_d(k - 1)


def ellipse_ring(cx, cy, rx, ry, degrees, w):
    a = math.radians(degrees)
    dx, dy = X - cx, Y - cy
    u = dx * math.cos(a) + dy * math.sin(a)
    v = -dx * math.sin(a) + dy * math.cos(a)
    return np.abs(norm_d(np.hypot(u / rx, v / ry) - 1)) - w / 2


def gear(cx, cy, outer, inner, hole, teeth, tooth_w, spin=0.0):
    body = circle(cx, cy, inner)
    for i in range(teeth):
        deg = spin + i * 360 / teeth
        t = rotated(lambda: box(cx - tooth_w / 2, cy - outer, cx + tooth_w / 2, cy, tooth_w * 0.3),
                    cx, cy, deg)
        body = smin(body, t, 1.4)
    return cut(body, circle(cx, cy, hole))


class Canvas:
    def __init__(self, colour, dark):
        self.dark = rgb(dark)
        self.shape = squircle()
        self.rgb = np.ones((R, R, 3)) * rgb(colour)
        self.alpha = cover(self.shape)

    def over(self, colour, a):
        a = np.clip(a, 0, 1)[..., None]
        self.rgb = colour * a + self.rgb * (1 - a)

    def shadow(self, d, sigma=2.2, drop=2.4, strength=0.35):
        fall = np.roll(blur(cover(d), sigma), int(round(drop / U)), axis=0)
        self.over(self.dark * 0.25, fall * strength)

    def glass(self, d, frost=0.3, tint=None, bevel=3.0, bend=7.0, shade=0.35, clear=0.0):
        """Bevelled glass: refracts and splits what is behind it, frosted
        towards white, with a specular rim and a bright lower caustic."""
        if shade:
            self.shadow(d, strength=shade)
        a = cover(d)
        depth = np.clip(-d / bevel, 0, 1)
        h = np.sqrt(1 - (1 - depth) ** 2)
        gy, gx = np.gradient(h)
        gx, gy = gx / U * bevel * 0.5, gy / U * bevel * 0.5
        n = np.dstack([-gx, -gy, np.ones_like(gx)])
        n /= np.linalg.norm(n, axis=2, keepdims=True)
        behind = blur3(self.rgb, 0.9 + 1.6 * (1 - clear))
        shift = bend / 64 * R / 6
        seen = np.dstack([
            sample(behind[..., c], _xs + n[..., 0] * shift * k, _ys + n[..., 1] * shift * k)
            for c, k in enumerate((0.92, 1.0, 1.1))])
        body = seen * (1 - frost) + WHITE * frost
        if tint is not None:
            body = body * (1 - 0.45) + rgb(tint) * 0.45
        fres = (1 - n[..., 2]) ** 1.5
        body = body + (1 - body) * fres[..., None] * 0.35
        spec = np.clip((n * HALF).sum(axis=2), 0, 1) ** 60 * 0.9
        body = body + (1 - body) * spec[..., None]
        self.rgb = body * a[..., None] + self.rgb * (1 - a[..., None])
        edge = cover(np.abs(d + 0.35) - 0.3)
        up = np.clip(-n[..., 1] * 1.4 - n[..., 0] * 0.4, 0, 1)
        self.over(WHITE, edge * (0.25 + 0.7 * up))
        down = np.clip(n[..., 1] * 1.5, 0, 1)
        self.over(WHITE, cover(np.abs(d + 1.0) - 0.8) * down * 0.28)

    def solid(self, d, colour, glow=0.0, shine=0.5):
        c = rgb(colour)
        if glow:
            halo = blur(cover(d), 2.5)
            self.over(c, halo * glow)
        a = cover(d)
        self.rgb = c * a[..., None] + self.rgb * (1 - a[..., None])
        gy, gx = np.gradient(d)
        up = np.clip(gy / (np.hypot(gx, gy) + 1e-9) * -1, 0, 1)
        self.over(WHITE, cover(np.abs(d + 0.3) - 0.25) * up * shine)

    def back(self, d, tint):
        """The dark tinted plane at the back (the Files folder's back)."""
        self.glass(d, frost=0.12, tint=tint, bevel=2.4, bend=5)

    def front(self, d):
        """The frosted plane in front (the Files folder's flap)."""
        self.glass(d, frost=0.16, bevel=3.4, bend=10)

    def rim(self):
        d = self.shape
        gy, gx = np.gradient(d)
        length = np.hypot(gx, gy) + 1e-9
        ny = gy / length
        self.over(WHITE, cover(np.abs(d + 0.5) - 0.4) * (0.10 + 0.5 * np.clip(-ny, 0, 1) ** 2))
        self.over(self.dark * 0.4, cover(np.abs(d + 1.4) - 1.2) * np.clip(ny, 0, 1) ** 2 * 0.35)

    def image(self):
        self.rim()
        rgba = np.dstack([np.clip(self.rgb, 0, 1) * 255, self.alpha * 255])
        big = Image.fromarray(np.round(rgba).astype(np.uint8), "RGBA")
        return big.resize((OUT, OUT), Image.LANCZOS)


def apps():
    c = Canvas("#4F38E6", "#20157A")
    c.back(box(11.5, 11.5, 30.5, 30.5, 6), "#24158F")
    c.solid(box(33.5, 11.5, 52.5, 30.5, 6), "#FFFFFF", shine=0.2)
    c.solid(box(11.5, 33.5, 30.5, 52.5, 6), "#FFFFFF", shine=0.2)
    c.front(box(24, 24, 55, 55, 8.5))
    return c


def terminal():
    c = Canvas("#1B1E24", "#060709")
    c.glass(box(9, 12, 55, 52, 8), frost=0.08, bevel=3.2, bend=9, clear=1.0)
    c.over(WHITE, cover(segment(12, 21, 52, 21, 0.5)) * 0.18)
    for x, colour in ((15.5, "#FF5F57"), (20.5, "#FEBC2E"), (25.5, "#28C840")):
        c.solid(circle(x, 16.6, 1.6), colour, shine=0.3)
    c.solid(polyline([(17, 29), (25, 35.5), (17, 42)], 3.6), "#F4F7FA")
    c.solid(box(29, 39.5, 41, 43.5, 1.2), "#30E08A", glow=0.55)
    return c


def settings():
    c = Canvas("#5E6672", "#22262D")
    big = gear(28, 29, 20.5, 15.5, 7, 8, 8)
    c.shadow(big, strength=0.3)
    c.solid(big, "#FFFFFF", shine=0.2)
    c.front(gear(42.5, 43.5, 14, 10.5, 4.2, 8, 5.8, 22.5))
    return c


def files():
    c = Canvas("#1A6CF0", "#0A2E8A")
    c.glass(smin(box(9, 16, 55, 49, 6), box(9, 12, 28, 21, 4.5), 2.5),
            frost=0.12, tint="#0B3C9E", bevel=2.4, bend=5)
    c.solid(rotated(lambda: box(15, 17, 45, 42, 2.5), 30, 30, -6), "#DDE6F2", shine=0.2)
    c.solid(box(19, 20, 49, 44, 2.5), "#FFFFFF", shine=0.2)
    for y in (26, 31):
        c.over(rgb("#9DB6D8"), cover(segment(23.5, y, 42, y, 1.6)))
    c.glass(box(9, 28, 55, 53, 6.5), frost=0.16, bevel=3.4, bend=10)
    return c


def browser():
    c = Canvas("#0A9DB8", "#06405E")
    globe = circle(32, 28.5, 19)
    lines = union(ellipse_ring(32, 28.5, 8.5, 19, 0, 1.7), segment(12, 28.5, 52, 28.5, 1.7),
                  segment(32, 9, 32, 48, 1.7), segment(12, 19, 52, 19, 1.7))
    c.back(globe, "#06506E")
    c.solid(cut(circle(32, 28.5, 17.6), lines), "#FFFFFF", shine=0.2)
    c.front(box(8.5, 32.5, 55.5, 50.5, 9))
    c.solid(circle(18, 41.5, 2.6), "#FFFFFF", shine=0)
    c.solid(segment(25.5, 41.5, 45.5, 41.5, 3), "#FFFFFF", shine=0)
    return c


def notes():
    c = Canvas("#F79A0C", "#A84C00")
    page = box(12.5, 10, 46.5, 53, 6)
    c.shadow(page, strength=0.25)
    c.solid(page, "#FFFFFF", shine=0.2)
    for y, end in ((20, 39), (27.5, 39), (35, 29)):
        c.over(rgb("#F2B65A"), cover(segment(19, y, end, y, 2.6)))
    pencil = [(38, 15), (47, 15), (47, 45), (42.5, 56), (38, 45)]
    c.front(rotated(lambda: rpoly(pencil, 1.3), 42.5, 34, 42))
    nib = rotated(lambda: np.maximum(rpoly(pencil, 1.3), box(0, 50, 64, 64)), 42.5, 34, 42)
    c.solid(nib, "#A84C00", shine=0)
    return c


def store():
    c = Canvas("#E02A66", "#7A0A35")
    bag = [(13, 23), (51, 23), (53.5, 54), (10.5, 54)]
    c.back(rotated(lambda: rpoly([(14, 19), (50, 19), (52, 48), (12, 48)], 6), 32, 34, 7),
           "#7A0A35")
    handle = cut(np.abs(norm_d(np.hypot((X - 32) / 10, (Y - 25) / 13.5) - 1)) - 2,
                 box(0, 32, 64, 64))
    c.shadow(handle, strength=0.25)
    c.solid(handle, "#FFFFFF", shine=0.2)
    c.front(rpoly(bag, 6.5))
    c.solid(union(segment(32, 32, 32, 45, 3.6), polyline([(26, 39.5), (32, 45.5), (38, 39.5)], 3.6)),
            "#FFFFFF", shine=0)
    return c


def linux():
    c = Canvas("#F26A12", "#8A2C02")
    c.glass(box(21, 10, 55, 38, 6.5), frost=0.2, tint="#B8360A", bevel=2.6, bend=6)
    for x in (26, 30.5, 35):
        c.solid(circle(x, 15.5, 1.4), "#FFD9B8", shine=0)
    c.glass(box(9, 22, 45, 54, 6.5), frost=0.18, bevel=3.4, bend=11)
    c.solid(box(14, 27, 33, 40, 2.5), "#FFFFFF", shine=0.3)
    c.over(rgb("#F28A3C"), cover(segment(14.5, 30.5, 32.5, 30.5, 0.6)))
    c.solid(box(17, 45.5, 37, 50, 2.25), "#FFE3C4", glow=0.25, shine=0)
    for x in (21, 27, 33):
        c.solid(circle(x, 47.75, 1.2), "#F26A12", shine=0)
    return c


KINDS = [
    ("apps", apps),
    ("terminal", terminal),
    ("settings", settings),
    ("files", files),
    ("browser", browser),
    ("notes", notes),
    ("trash", None),
    ("files", files),
    ("store", store),
    ("linux", linux),
]


def main():
    out_dir = os.path.join(ROOT, "assets", "icons", "app")
    os.makedirs(out_dir, exist_ok=True)
    only = sys.argv[sys.argv.index("--only") + 1].split(",") if "--only" in sys.argv else None
    images, blob = {}, bytearray()
    for name, build in KINDS:
        if build is None:
            blob += bytes(OUT * OUT * 4)
            continue
        if name not in images:
            if only and name not in only:
                images[name] = Image.open(os.path.join(out_dir, name + ".png")).convert("RGBA")
            else:
                images[name] = build().image()
                images[name].save(os.path.join(out_dir, name + ".png"))
        blob += images[name].tobytes()
    with open(os.path.join(ROOT, "assets", "app-icons.bin"), "wb") as f:
        f.write(blob)
    if "--sheet" in sys.argv:
        path = sys.argv[sys.argv.index("--sheet") + 1]
        cell = 190
        sheet = Image.new("RGBA", (len(images) * cell, cell * 2), (255, 255, 255, 255))
        backs = [(242, 242, 245), (24, 26, 32)]
        for k, im in enumerate(images.values()):
            for row, back in enumerate(backs):
                tile = Image.new("RGBA", (cell, cell), back + (255,))
                tile.alpha_composite(im, (15, 15))
                if row == 1:
                    small = im.resize((56, 56), Image.LANCZOS)
                    tile.alpha_composite(small, (cell - 60, cell - 60))
                sheet.paste(tile, (k * cell, row * cell))
        sheet.save(path)
    print(f"wrote {len(images)} icons, {len(blob)} bytes")


if __name__ == "__main__":
    main()
