#!/usr/bin/env python3
"""Render Inter (SIL OFL 1.1) into small alpha atlases the kernel embeds.

Format (little endian): u16 line_height, u16 ascent, then for each char
32..=126: u16 advance, u16 w, u16 h, i16 xoff, i16 yoff (top of bitmap
relative to the baseline), then w*h alpha bytes.
"""
import struct, sys
from PIL import Image, ImageDraw, ImageFont

OUT = sys.argv[1] if len(sys.argv) > 1 else "kernel/src/ui/fonts"
SETS = [
    ("body", "/usr/share/fonts/opentype/inter/Inter-Regular.otf", 20),
    ("bold", "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf", 20),
    ("title", "/usr/share/fonts/opentype/inter/InterDisplay-SemiBold.otf", 72),
]
for name, path, size in SETS:
    f = ImageFont.truetype(path, size)
    ascent, descent = f.getmetrics()
    out = bytearray(struct.pack("<HH", ascent + descent, ascent))
    for c in range(32, 127):
        ch = chr(c)
        adv = round(f.getlength(ch))
        box = f.getbbox(ch, anchor="ls")
        if box[2] <= box[0] or box[3] <= box[1]:
            out += struct.pack("<HHHhh", adv, 0, 0, 0, 0)
            continue
        w, h = box[2] - box[0], box[3] - box[1]
        im = Image.new("L", (w, h), 0)
        ImageDraw.Draw(im).text((-box[0], -box[1]), ch, font=f, fill=255, anchor="ls")
        out += struct.pack("<HHHhh", adv, w, h, box[0], box[1]) + im.tobytes()
    open(f"{OUT}/{name}.bin", "wb").write(out)
    print(name, len(out))
