"""Draws AerOS's icon set from exact geometry.

Every icon is built from signed-distance shapes on a 64x64 grid and
anti-aliased analytically, so edges are crisp and uniform. Writes
assets/icons/src/<name>.png; tools/build-desktop-icons.ps1 then packs them
into assets/desktop-icons.bin. passwords.png, trash.png,
trash-full.png, parcel.png, feather.png and the Files sidebar art (fx-*.png) are hand-made and left
alone.

Run: python tools/make-icons.py [--sheet out.png]
"""

import math
import os
import sys

import numpy as np
from PIL import Image

N = 64
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "assets", "icons", "src")

INK = (18, 21, 26)
BLUE = (48, 132, 255)
GREEN = (48, 200, 100)
AMBER = (255, 182, 0)
GREY = (70, 76, 86)
WHITE = (255, 255, 255)
RED = (255, 72, 60)
PAPER = (236, 238, 242)
STROKE = 5.0

_ys, _xs = np.mgrid[0:N, 0:N].astype(np.float64)
PX, PY = _xs + 0.5, _ys + 0.5


# --- shapes (distance in pixels, negative inside) -------------------------

def circle(cx, cy, r):
    return np.hypot(PX - cx, PY - cy) - r


def ring(cx, cy, r, w=STROKE):
    return np.abs(np.hypot(PX - cx, PY - cy) - r) - w / 2


def box(x0, y0, x1, y1, r=0.0, px=None, py=None):
    px = PX if px is None else px
    py = PY if py is None else py
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    hx, hy = (x1 - x0) / 2 - r, (y1 - y0) / 2 - r
    qx, qy = np.abs(px - cx) - hx, np.abs(py - cy) - hy
    outside = np.hypot(np.maximum(qx, 0), np.maximum(qy, 0))
    return outside + np.minimum(np.maximum(qx, qy), 0) - r


def box_outline(x0, y0, x1, y1, r, w=STROKE):
    h = w / 2
    return np.abs(box(x0 + h, y0 + h, x1 - h, y1 - h, max(r - h, 0))) - h


def segment(ax, ay, bx, by, w=STROKE):
    pax, pay = PX - ax, PY - ay
    bax, bay = bx - ax, by - ay
    t = np.clip((pax * bax + pay * bay) / (bax * bax + bay * bay), 0, 1)
    return np.hypot(pax - bax * t, pay - bay * t) - w / 2


def polyline(points, w=STROKE):
    return union(*[segment(*a, *b, w) for a, b in zip(points, points[1:])])


def arc(cx, cy, r, start, end, w=STROKE):
    """Arc from `start` to `end` degrees, clockwise on screen (0 = right,
    90 = down), with round caps."""
    angle = np.degrees(np.arctan2(PY - cy, PX - cx)) % 360
    span = (end - start) % 360
    inside = ((angle - start) % 360) <= span
    on = np.abs(np.hypot(PX - cx, PY - cy) - r)
    ends = []
    for a in (start, end):
        ex = cx + r * math.cos(math.radians(a))
        ey = cy + r * math.sin(math.radians(a))
        ends.append(np.hypot(PX - ex, PY - ey))
    return np.where(inside, on, np.minimum(*ends)) - w / 2


def polygon(points):
    d = np.full(PX.shape, np.inf)
    sign = np.ones(PX.shape)
    count = len(points)
    for i in range(count):
        ax, ay = points[i]
        bx, by = points[i - 1]
        ex, ey = bx - ax, by - ay
        wx, wy = PX - ax, PY - ay
        t = np.clip((wx * ex + wy * ey) / (ex * ex + ey * ey), 0, 1)
        d = np.minimum(d, np.hypot(wx - ex * t, wy - ey * t))
        c1 = PY >= ay
        c2 = PY < by
        c3 = ex * wy > ey * wx
        flip = (c1 & c2 & c3) | (~c1 & ~c2 & ~c3)
        sign = np.where(flip, -sign, sign)
    return sign * d


def inset(points, r):
    """A convex polygon with every edge moved `r` inwards."""
    cx = sum(p[0] for p in points) / len(points)
    cy = sum(p[1] for p in points) / len(points)
    lines = []
    for (ax, ay), (bx, by) in zip(points, points[1:] + points[:1]):
        dx, dy = bx - ax, by - ay
        length = math.hypot(dx, dy)
        nx, ny = -dy / length, dx / length
        if (cx - ax) * nx + (cy - ay) * ny < 0:
            nx, ny = -nx, -ny
        lines.append((ax + nx * r, ay + ny * r, dx, dy))
    out = []
    for (ax, ay, adx, ady), (bx, by, bdx, bdy) in zip(lines[-1:] + lines[:-1], lines):
        t = ((bx - ax) * bdy - (by - ay) * bdx) / (adx * bdy - ady * bdx)
        out.append((ax + adx * t, ay + ady * t))
    return out


def rpoly(points, r):
    """Convex polygon with corners rounded to radius `r`, same outline size."""
    return polygon(inset(points, r)) - r


def smin(a, b, k):
    h = np.clip(0.5 + 0.5 * (b - a) / k, 0, 1)
    return b * (1 - h) + a * h - k * h * (1 - h)


def smax(a, b, k):
    return -smin(-a, -b, k)


def ellipse(cx, cy, rx, ry):
    k = np.hypot((PX - cx) / rx, (PY - cy) / ry)
    return (k - 1) * min(rx, ry)


def rotated(fn, cx, cy, degrees):
    """Evaluates shape builder `fn` in a frame rotated by `degrees`."""
    global PX, PY
    saved = PX, PY
    a = math.radians(-degrees)
    dx, dy = PX - cx, PY - cy
    PX = cx + dx * math.cos(a) - dy * math.sin(a)
    PY = cy + dx * math.sin(a) + dy * math.cos(a)
    try:
        return fn()
    finally:
        PX, PY = saved


def union(*shapes):
    return np.minimum.reduce(shapes)


def cut(shape, *holes):
    return np.maximum(shape, -union(*holes))


def gear_shape(cx, cy, outer, inner, hole, teeth=8):
    tooth = []
    for i in range(teeth):
        deg = i * 360 / teeth
        tooth.append(rotated(
            lambda: box(cx - 5, cy - outer, cx + 5, cy, 2.5), cx, cy, deg))
    body = circle(cx, cy, inner)
    for t in tooth:
        body = smin(body, t, 2.5)
    return cut(body, circle(cx, cy, hole))


# --- canvas -----------------------------------------------------------------

class Icon:
    def __init__(self):
        self.rgb = np.zeros((N, N, 3))
        self.alpha = np.zeros((N, N))

    def paint(self, shape, colour, opacity=1.0):
        cover = np.clip(0.5 - shape, 0, 1) * opacity
        c = np.array(colour, dtype=np.float64) / 255
        out_a = cover + self.alpha * (1 - cover)
        safe = np.where(out_a > 0, out_a, 1)
        self.rgb = (c * cover[..., None]
                    + self.rgb * (self.alpha * (1 - cover))[..., None]) / safe[..., None]
        self.alpha = out_a
        return self

    def erase(self, shape):
        self.alpha = self.alpha * (1 - np.clip(0.5 - shape, 0, 1))
        return self

    def image(self):
        rgba = np.dstack([self.rgb * 255, self.alpha * 255])
        return Image.fromarray(np.clip(np.round(rgba), 0, 255).astype(np.uint8), "RGBA")


# --- glass and solid helpers ------------------------------------------------

TO_LIGHT = (-0.38, -0.92)


def _normals(d):
    gy, gx = np.gradient(d)
    length = np.hypot(gx, gy) + 1e-9
    return gx / length, gy / length


def glass(icon, d):
    """Dark clear glass: an almost flat body and one hairline of light where
    the edge faces the light, fading to nothing on the far side."""
    nx, ny = _normals(d)
    facing = np.clip(nx * TO_LIGHT[0] + ny * TO_LIGHT[1], 0, 1)
    under = np.clip(ny, 0, 1)
    t = np.clip(PY / N, 0, 1)[..., None]
    body = np.array((32, 34, 39)) * (1 - t) + np.array((17, 18, 21)) * t
    icon.paint(d, body, 0.96)
    edge = np.clip(0.5 - (np.abs(d + 0.6) - 0.55), 0, 1)
    icon.paint(-np.ones_like(d), WHITE, edge * (0.07 + 0.6 * facing ** 3 + 0.06 * under))
    return icon


def solid(icon, d, colour):
    """A flat inlay with the same hairline of light."""
    nx, ny = _normals(d)
    facing = np.clip(nx * TO_LIGHT[0] + ny * TO_LIGHT[1], 0, 1)
    icon.paint(d, colour)
    edge = np.clip(0.5 - (np.abs(d + 0.6) - 0.5), 0, 1)
    icon.paint(-np.ones_like(d), WHITE, edge * 0.35 * facing ** 3)
    return icon


def terminal():
    i = glass(Icon(), box(4, 8, 60, 56, 12))
    i.paint(segment(5, 19.5, 59, 19.5, 1), WHITE, 0.10)
    for x in (12, 19, 26):
        i.paint(circle(x, 14, 2.1), WHITE, 0.38)
    i.paint(polyline([(16, 28), (25.5, 35.5), (16, 43)], 5.5), WHITE)
    return solid(i, box(30, 38, 45, 44, 2), GREEN)


# --- app icons: dark glass with solid inlays ---------------------------------

def apps():
    i = Icon()
    for row in range(2):
        for col in range(2):
            x, y = 7 + col * 27, 7 + row * 27
            if (row, col) == (0, 1):
                solid(i, circle(x + 11, y + 11, 11), BLUE)
            else:
                glass(i, box(x, y, x + 22, y + 22, 7))
    return i


def folder():
    i = glass(Icon(), smin(box(4, 10, 60, 50, 9), box(4, 6, 28, 20, 6), 3))
    solid(i, box(10, 14, 54, 40, 4), PAPER)
    return solid(i, box(4, 24, 60, 57, 9), BLUE)


def browser():
    i = glass(Icon(), circle(32, 32, 28))

    def needle(half):
        diamond = rpoly([(32, 12), (40, 32), (32, 52), (24, 32)], 2)
        return np.maximum(diamond, box(0, 0, 64, 32) if half else box(0, 32, 64, 64))
    solid(i, rotated(lambda: needle(False), 32, 32, 45), RED)
    i.paint(rotated(lambda: needle(True), 32, 32, 45), WHITE)
    return i.paint(circle(32, 32, 3), INK)


def notes():
    i = glass(Icon(), box(9, 4, 55, 60, 11))
    solid(i, cut(box(9, 4, 55, 60, 11), box(0, 17, 64, 64)), AMBER)
    for y, end in ((29, 45), (38, 45), (47, 36)):
        i.paint(segment(19, y, end, y, 4), WHITE)
    return i


def store():
    i = Icon()
    glass(i, cut(arc(32, 22, 10, 180, 360, 6), box(0, 21, 64, 64)))
    glass(i, box(8, 21, 56, 60, 10))
    i.paint(segment(32, 31, 32, 48, 5), WHITE)
    return i.paint(polyline([(25, 41), (32, 48), (39, 41)], 5), WHITE)


def linux():
    i = glass(Icon(), box(18, 6, 60, 42, 9))
    glass(i, box(4, 20, 48, 58, 9))
    for x, colour in ((13, AMBER), (20, WHITE), (27, WHITE)):
        solid(i, circle(x, 29, 2.6), colour)
    i.paint(segment(13, 41, 38, 41, 4), WHITE)
    return i.paint(segment(13, 49, 30, 49, 4), WHITE, 0.6)


def settings_app():
    i = glass(Icon(), gear_shape(32, 32, 29, 21, 9, 8))
    return solid(i, circle(32, 32, 5), BLUE)


# --- corner buttons (white, sit on the wallpaper) ---------------------------

def gear_white():
    return Icon().paint(gear_shape(32, 32, 28, 21, 9, 8), WHITE)


# --- system glyphs (blue line icons, one stroke weight) ---------------------

def wifi():
    i = Icon().paint(circle(32, 52, 5), BLUE)
    for r in (15, 27, 39):
        i.paint(arc(32, 54, r, 225, 315, 6), BLUE)
    return i


def bluetooth():
    return Icon().paint(polyline(
        [(19, 21), (44, 43), (32, 55), (32, 9), (44, 21), (19, 43)], 6), BLUE)


def power():
    i = Icon().paint(arc(32, 35, 21, 300, 240, 6), BLUE)
    return i.paint(segment(32, 8, 32, 30, 6), BLUE)


def battery():
    i = Icon().paint(box_outline(4, 18, 54, 46, 9, 5), BLUE)
    i.paint(box(55, 26, 60, 38, 2.5), BLUE)
    return i.paint(box(11, 25, 36, 39, 3.5), BLUE)


def airplane():
    def plane():
        return union(
            segment(32, 7, 32, 50, 8),
            rpoly([(32, 20), (59, 36), (59, 43), (32, 35)], 2.5),
            rpoly([(32, 20), (32, 35), (5, 43), (5, 36)], 2.5),
            rpoly([(32, 45), (44, 52), (44, 58), (32, 55)], 2),
            rpoly([(32, 45), (32, 55), (20, 58), (20, 52)], 2))
    return Icon().paint(rotated(plane, 32, 32, 45), BLUE)


def monitor():
    i = Icon().paint(box_outline(4, 9, 60, 45, 8), BLUE)
    i.paint(segment(32, 46, 32, 53), BLUE)
    return i.paint(segment(19, 55, 45, 55), BLUE)


def display():
    i = monitor()
    i.paint(rpoly([(12, 39), (25, 23), (38, 39)], 2), BLUE)
    i.paint(rpoly([(29, 39), (40, 26), (52, 39)], 2), BLUE)
    return i.paint(circle(44, 19, 3.5), BLUE)


def speaker():
    i = Icon().paint(box(5, 23, 18, 41, 3), BLUE)
    i.paint(rpoly([(14, 23), (31, 10), (31, 54), (14, 41)], 3), BLUE)
    i.paint(arc(32, 32, 10, 300, 60, 5), BLUE)
    return i.paint(arc(32, 32, 21, 305, 55, 5), BLUE)


def keyboard():
    i = Icon().paint(box_outline(4, 14, 60, 50, 8), BLUE)
    for row, y in enumerate((24, 32)):
        for k in range(5 - row):
            x = 15 + k * 8.5 + row * 4.25
            i.paint(box(x - 2.5, y - 2.5, x + 2.5, y + 2.5, 1.8), BLUE)
    return i.paint(segment(22, 41, 42, 41, 5), BLUE)


def clock():
    i = Icon().paint(ring(32, 32, 25, 5), BLUE)
    i.paint(segment(32, 32, 32, 17, 5), BLUE)
    return i.paint(segment(32, 32, 42, 38, 5), BLUE)


def person():
    i = Icon().paint(circle(32, 20, 11), BLUE)
    return i.paint(cut(ellipse(32, 60, 24, 22), box(0, 56, 64, 64)), BLUE)


def info():
    i = Icon().paint(ring(32, 32, 26, 5), BLUE)
    i.paint(circle(32, 20, 3.5), BLUE)
    return i.paint(segment(32, 29, 32, 45, 6), BLUE)


ICONS = {
    "apps": apps,
    "terminal": terminal,
    "files-dock": folder,
    "browser": browser,
    "notes": notes,
    "files-grid": folder,
    "gear": gear_white,
    "qs-wifi": wifi,
    "qs-bluetooth": bluetooth,
    "qs-power": power,
    "qs-battery": battery,
    "qs-airplane": airplane,
    "set-6": speaker,
    "set-7": display,
    "set-8": keyboard,
    "set-9": clock,
    "set-10": power,
    "set-11": person,
    "set-12": info,
    "store": store,
    "linux-tux": linux,
    "settings": settings_app,
}


def main():
    os.makedirs(OUT, exist_ok=True)
    images = {}
    for name, build in ICONS.items():
        images[name] = build().image()
        images[name].save(os.path.join(OUT, name + ".png"))
    if "--sheet" in sys.argv:
        path = sys.argv[sys.argv.index("--sheet") + 1]
        cols, cell = 9, 100
        rows = (len(images) + cols - 1) // cols
        sheet = Image.new("RGBA", (cols * cell, rows * cell * 2), (255, 255, 255, 255))
        for k, (name, im) in enumerate(images.items()):
            x, y = (k % cols) * cell, (k // cols) * cell
            dark = Image.new("RGBA", (cell, cell), (58, 70, 92, 255))
            sheet.paste(dark, (x, rows * cell + y))
            big = im.resize((80, 80), Image.LANCZOS)
            sheet.alpha_composite(big, (x + 10, y + 10))
            sheet.alpha_composite(big, (x + 10, rows * cell + y + 10))
        sheet.save(path)
    print(f"wrote {len(images)} icons to {OUT}")


if __name__ == "__main__":
    main()
