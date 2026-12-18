"""Draws the GRUB start menu (Windows / AerOS) from the wallpapers and Unifont.

Usage: make-boot-menu.py <grubx64.efi> <7z.exe> <output folder>
"""
import pathlib, struct, subprocess, sys
from PIL import Image, ImageChops, ImageDraw, ImageOps, ImageStat

grub, seven, out = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
root = pathlib.Path(__file__).resolve().parent.parent
out.mkdir(parents=True, exist_ok=True)
# The design is 2880x1800. GRUB can't scale the bar's strips with the background,
# so every screen size in assets/bootmenu/grub.cfg gets its own set.
SIZES = [(3840, 2160), (2880, 1800), (2560, 1600), (2560, 1440), (1920, 1200), (1920, 1080),
         (1680, 1050), (1366, 768), (1280, 1024), (1280, 800), (1280, 720), (1024, 768), (800, 600)]
CIRCLE = 582


def unifont():
    image = pathlib.Path(grub).read_bytes()
    at = -1
    while True:
        at = image.index(b"hsqs", at + 1)
        size = struct.unpack("<Q", image[at + 40 : at + 48])[0]
        if struct.unpack("<HH", image[at + 28 : at + 32]) == (4, 0) and at + size <= len(image):
            break
    work = out.parent / "font"
    work.mkdir(exist_ok=True)
    (work / "memdisk.squashfs").write_bytes(image[at : at + size])
    subprocess.run([seven, "e", "-y", f"-o{work}", str(work / "memdisk.squashfs"), "-r", "unicode.pf2"],
                   check=True, stdout=subprocess.DEVNULL)
    return (work / "unicode.pf2").read_bytes()


class Font:
    def __init__(self, data):
        self.data, self.glyphs, at = data, {}, 0
        while at + 8 <= len(data):
            name, size = data[at : at + 4], struct.unpack(">I", data[at + 4 : at + 8])[0]
            body = at + 8
            if name == b"DATA":
                break
            if name == b"ASCE":
                self.ascent = struct.unpack(">H", data[body : body + 2])[0]
            if name == b"CHIX":
                for i in range(body, body + size, 9):
                    point, _, offset = struct.unpack(">IBI", data[i : i + 9])
                    self.glyphs[point] = offset
            at = body + size

    def text(self, words, scale, colour):
        mask, x = Image.new("L", (8 * len(words) + 1, 16)), 0
        for letter in words:
            at = self.glyphs[ord(letter)]
            w, h, dx, dy, step = struct.unpack(">HHhhH", self.data[at : at + 10])
            for i in range(w * h):
                if self.data[at + 10 + i // 8] >> (7 - i % 8) & 1:
                    mask.putpixel((x + dx + i % w, self.ascent - dy - h + i // w), 255)
            x += step
        mask = mask.resize((mask.width * scale, 16 * scale), Image.NEAREST)
        # Thicker strokes, as in the design; at scale 1 it must match GRUB's own text.
        mask = ImageChops.lighter(mask, ImageChops.offset(mask, scale * 2 // 5 or scale // 2, 0))
        picture = Image.new("RGBA", mask.size, colour)
        picture.putalpha(mask)
        return picture


def circle(colour):
    picture = Image.new("RGBA", (CIRCLE * 4, CIRCLE * 4))
    ImageDraw.Draw(picture).ellipse((0, 0, CIRCLE * 4 - 1, CIRCLE * 4 - 1), fill=colour)
    return picture


unit = CIRCLE * 4 / 250
windows = circle("white")
for x, y, w in ((47, 49, 73), (47, 128, 73), (129, 49, 71), (129, 128, 71)):
    ImageDraw.Draw(windows).rectangle([round(v * unit) for v in (x, y, x + w, y + 73)], fill="#005EFF")
aeros = circle("black")
leaf = Image.open(root / "assets/bootmenu/leaf.png").convert("RGBA")
leaf = leaf.resize((round(204.302 * unit), round(171 * unit)), Image.LANCZOS)
aeros.alpha_composite(leaf, (round(24 * unit), round(48 * unit)))
windows, aeros = (p.resize((CIRCLE, CIRCLE), Image.LANCZOS) for p in (windows, aeros))

bar = Image.new("RGBA", (56 * 4, 16 * 4))
ImageDraw.Draw(bar).rounded_rectangle((0, 0, 56 * 4 - 1, 16 * 4 - 1), 16 * 2,
                                      fill="#0A9BFF", outline="#5F7F9C", width=6)
(out / "icons").mkdir(exist_ok=True)

font = Font(unifont())
pill = bar


def draw(path, W, H):
    unit = min(W / 2880, H / 1800)
    x = lambda at: W // 2 + round((at - 1440) * unit)
    y = lambda at: H // 2 + round((at - 900) * unit)
    big = lambda scale: max(1, round(scale * unit))
    WINDOWS_X, AEROS_X, PILL_Y = x(1027), x(1853), y(1310)
    PILL_W, PILL_H = max(24, round(56 * unit)), max(7, round(16 * unit))
    ROW_W, ROW_H = AEROS_X - WINDOWS_X + PILL_W, PILL_H + 8
    MARK_W = ROW_W + 200  # room for the hidden entry name, or GRUB stretches the mark
    bar = pill.resize((PILL_W, PILL_H), Image.LANCZOS)
    round_size = (round(CIRCLE * unit),) * 2
    name_of = f"{path.stem}-{W}x{H}"
    screen = ImageOps.fit(Image.open(path).convert("RGB"), (W, H), Image.LANCZOS).convert("RGBA")

    light = ImageStat.Stat(screen.convert("L")).mean[0] > 120
    ink, faint = ("#1b1b1f", "#5c5c62") if light else ("#ffffff", "#8a8a8f")

    def centred(picture, x, y):
        screen.alpha_composite(picture, (x - picture.width // 2, y - picture.height // 2))

    centred(font.text("Select your Operating system", big(5), ink), W // 2, y(261))
    centred(windows.resize(round_size, Image.LANCZOS), WINDOWS_X, y(901))
    centred(aeros.resize(round_size, Image.LANCZOS), AEROS_X, y(901))
    centred(font.text("Windows", big(2), ink), WINDOWS_X, y(1258))
    centred(font.text("AerOS", big(2), ink), AEROS_X, y(1258))
    screen.alpha_composite(font.text("GNU GRUB 2.14", 1, faint), (W // 40, H - H // 19))
    screen.convert("RGB").save(out / f"{name_of}.jpg", quality=90, subsampling=0)

    # GRUB only lists entries downwards. Both rows sit on top of each other, one pixel apart:
    # the first row's icon shows the bar under Windows, and the mark of the selected row, when
    # it is drawn for the second row, covers that with the bar under AerOS.
    shown = Image.open(out / f"{name_of}.jpg").convert("RGBA")
    for name, wide, at, down in ((f"icons/{name_of}.png", ROW_W, 0, 0),
                                 (f"{name_of}-mark_c.png", MARK_W, AEROS_X - WINDOWS_X, 1)):
        left, top = WINDOWS_X - PILL_W // 2, PILL_Y + down
        strip = shown.crop((left, top, left + wide, top + ROW_H))
        strip.alpha_composite(bar, (at, 4 - down))
        strip.convert("RGB").save(out / name)
    (out / f"{name_of}.txt").write_text(f'''desktop-image: "{name_of}.jpg"
title-text: ""
terminal-font: "Unifont Regular 16"
+ boot_menu {{
  left = {WINDOWS_X - PILL_W // 2}
  top = {PILL_Y}
  width = {MARK_W}
  height = {ROW_H}
  item_height = {ROW_H}
  item_padding = 0
  item_spacing = {1 - ROW_H}
  item_icon_space = 0
  item_color = "#00000000"
  selected_item_color = "#00000000"
  selected_item_pixmap_style = "{name_of}-mark_*.png"
  icon_width = {ROW_W}
  icon_height = {ROW_H}
  scrollbar = false
}}
+ label {{
  id = "__timeout__"
  left = {W - W // 40 - 400}
  top = {H - H // 19}
  width = 400
  align = "right"
  color = "{faint}"
  text = "Starting Windows in %d seconds"
}}
''', newline="\n")


for path in sorted((root / "assets/wallpapers").glob("silk-*.png")):
    for size in SIZES:
        draw(path, *size)
