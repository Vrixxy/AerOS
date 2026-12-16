# Draws assets/permission/stop.svg (the badge on permission prompts) as
# 112 x 112 RGBA in assets/permission/stop.rgba. Knows only what that file
# uses: rect, circle and one path of absolute M, L, H, V, C and Z.
import math, os, re
from PIL import Image, ImageChops, ImageDraw
root = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "assets", "permission")
svg = open(os.path.join(root, "stop.svg"), encoding="utf-8").read()
SIZE, OVER = 112, 8
k = SIZE * OVER / 28
image = Image.new("RGBA", (SIZE * OVER, SIZE * OVER), (0, 0, 0, 0))
draw = ImageDraw.Draw(image)
near = lambda *v: [x * k for x in v]
draw.rounded_rectangle(near(0, 0, 28, 28), 8 * k, fill="#868686")
draw.rounded_rectangle(near(1, 1, 27, 27), 7 * k, fill="#CC0202")
draw.ellipse(near(5, 5, 23, 23), fill="white")
draw.ellipse(near(6, 6, 22, 22), fill="#FF0000")
parts = re.findall(r"([MLHVCZ])([^MLHVCZ]*)", re.search(r'<path d="([^"]+)"', svg)[1])
mask = Image.new("1", image.size)
x = y = 0.0
points = []
for kind, rest in parts:
    n = [float(v) for v in re.findall(r"-?\d*\.?\d+", rest)]
    if kind == "Z":
        one = Image.new("1", image.size)
        ImageDraw.Draw(one).polygon([(px * k, py * k) for px, py in points], fill=1)
        mask = ImageChops.logical_xor(mask, one)  # counters of O and P
        points = []
    elif kind in "ML":
        x, y = n
        points.append((x, y))
    elif kind == "H":
        x = n[0]
        points.append((x, y))
    elif kind == "V":
        y = n[0]
        points.append((x, y))
    else:
        for i in range(0, len(n), 6):
            x1, y1, x2, y2, x3, y3 = n[i:i + 6]
            for s in range(1, 9):
                t = s / 8
                u = 1 - t
                points.append((u**3 * x + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t**3 * x3,
                               u**3 * y + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t**3 * y3))
            x, y = x3, y3
image.paste((255, 255, 255, 255), (0, 0), mask.convert("L"))
image = image.convert("RGBa").resize((SIZE, SIZE), Image.BOX).convert("RGBA")
open(os.path.join(root, "stop.rgba"), "wb").write(image.tobytes())
image.save(os.path.join(root, "..", "..", "build", "permission-ui", "stop.png"))
