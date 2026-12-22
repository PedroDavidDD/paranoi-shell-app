#!/usr/bin/env python3
"""Builds the Paranoi icons and prints the braille art for shared/banner.rs.

Usage: build-art.py <paranoi-logo.png> [preview.png]   (needs Pillow)
"""
import io, re, struct, sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageEnhance, ImageFilter, ImageOps

ROOT = Path(__file__).resolve().parents[2]
art = Image.open(sys.argv[1]).convert("RGBA")
art = art.crop(art.getchannel("A").point(lambda a: 255 if a > 40 else 0).getbbox())
bust = art.crop((0, 0, art.width, round(art.height * 0.56)))
bust = bust.crop(bust.getbbox())

# Icon: the bust over a dark tile with the amber glow of the Paranoi theme.
N = 1024
tile = Image.new("RGBA", (N, N), "#1a0f08")
glow = Image.new("RGBA", (N, N), "#1a0f08")
ImageDraw.Draw(glow).ellipse((160, 120, 864, 824), fill="#F39C12")
tile = Image.blend(tile, glow.filter(ImageFilter.GaussianBlur(120)), 0.75)
scale = min(900 / bust.width, 900 / bust.height)
figure = bust.resize((round(bust.width * scale), round(bust.height * scale)), Image.LANCZOS)
tile.alpha_composite(figure, ((N - figure.width) // 2, N - figure.height))
mask = Image.new("L", (N, N), 0)
ImageDraw.Draw(mask).rounded_rectangle((32, 32, N - 32, N - 32), 210, fill=255)
icon = Image.new("RGBA", (N, N))
icon.paste(tile, (0, 0), mask)
icons = ROOT / "packaging" / "icons"
icon.save(icons / "icon-1024.png", optimize=True)
icon.resize((512, 512), Image.LANCZOS).save(icons / "icon-512.png", optimize=True)
blobs = []
for side in (16, 24, 32, 48, 64, 128, 256):
    buffer = io.BytesIO()
    icon.resize((side, side), Image.LANCZOS).save(buffer, "PNG", optimize=True)
    blobs.append((side, buffer.getvalue()))
offset = 6 + 16 * len(blobs)
entries = b""
for side, data in blobs:
    entries += struct.pack("<BBBBHHII", side % 256, side % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
(icons / "icon.ico").write_bytes(struct.pack("<HHH", 0, 1, len(blobs)) + entries + b"".join(d for _, d in blobs))

# Banner: one tone, so the drawing is dithered light and each cell has a shade.
ROWS = 24
h = ROWS * 4
w = round(bust.width * h / bust.height / 2) * 2
small = bust.resize((w, h), Image.LANCZOS)
alpha = small.getchannel("A")
grey = Image.new("RGBA", bust.size, "black")
grey.alpha_composite(bust)
grey = ImageOps.autocontrast(grey.convert("L").resize((w, h), Image.LANCZOS), cutoff=2)
grey = ImageEnhance.Contrast(grey).enhance(1.35).filter(ImageFilter.UnsharpMask(1, 160, 0))
dots = grey.convert("1")
BITS = {(0, 0): 0, (0, 1): 1, (0, 2): 2, (1, 0): 3, (1, 1): 4, (1, 2): 5, (0, 3): 6, (1, 3): 7}
rose, shades = [], []
for row in range(ROWS):
    line = shade = ""
    for col in range(w // 2):
        code, light = 0, []
        for (dx, dy), bit in BITS.items():
            at = (col * 2 + dx, row * 4 + dy)
            if dots.getpixel(at) and alpha.getpixel(at) > 90:
                code |= 1 << bit
                light.append(grey.getpixel(at))
        line += chr(0x2800 + code) if code else " "
        shade += str(min(9, 2 + round(sum(light) / len(light) / 255 * 7))) if code else " "
    rose.append(line.rstrip()); shades.append(shade.rstrip())
path = ROOT / "crates/app/src/shared/banner.rs"
text = path.read_bytes().decode()
eol = "\r\n" if "\r\n" in text else "\n"
for name, lines in (("ROSE", rose), ("ROSE_SHADE", shades)):
    body = eol.join(f'    "{line}",' for line in lines)
    text = re.sub(rf"(const {name}: &\[&str\] = &\[\r?\n).*?(\r?\n\];)", lambda m: m[1] + body + m[2], text, count=1, flags=re.S)
path.write_bytes(text.encode())

if len(sys.argv) > 2:
    view = Image.new("RGB", (w * 8 + 560, max(h * 8, 540)), "#0d0805")
    draw = ImageDraw.Draw(view)
    for y in range(h):
        for x in range(w):
            if dots.getpixel((x, y)) and alpha.getpixel((x, y)) > 90:
                k = 0.55 + 0.075 * int(shades[y // 4][x // 2])
                draw.rectangle((x * 8, y * 8, x * 8 + 4, y * 8 + 4), fill=tuple(min(255, int(c * k)) for c in (243, 156, 18)))
    view.paste(icon.resize((512, 512)), (w * 8 + 24, 14), icon.resize((512, 512)))
    view.save(sys.argv[2])
