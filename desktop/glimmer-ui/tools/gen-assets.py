#!/usr/bin/env python3
"""Build the alpha atlases glimmer-ui embeds: text faces and icons.

Fonts: Inter, Source Serif 4 and JetBrains Mono (all SIL OFL 1.1).
Icons: Lucide (ISC license), rasterized with cairosvg.

Font file (little endian): b"GF01", u16 line, u16 ascent, u16 count,
then count x (u32 codepoint, u32 offset), then at each offset:
i32 advance in 1/64 px, u16 w, u16 h, i16 xoff, i16 yoff (bitmap top
relative to baseline), w*h alpha bytes.

Icon file: b"GI01", u16 count, then per icon: u8 name_len, name,
u16 size, size*size alpha bytes.

usage: gen-assets.py OUT_DIR SERIF_DIR LUCIDE_ICON_DIR
"""
import io, struct, sys
from PIL import Image, ImageDraw, ImageFont

OUT, SERIF, ICONS = sys.argv[1], sys.argv[2], sys.argv[3]
INTER = "/usr/share/fonts/opentype/inter/"
MONO = "/usr/share/fonts/truetype/jetbrains-mono/"
CHARS = sorted([c for c in range(32, 127)] + [ord(c) for c in "’‘“”·•…é–×°"])

FACES = [
    # name, file, px
    ("sans-15", INTER + "Inter-Regular.otf", 15),
    ("sans-15-semi", INTER + "Inter-SemiBold.otf", 15),
    ("sans-17", INTER + "Inter-Regular.otf", 17),
    ("sans-17-semi", INTER + "Inter-SemiBold.otf", 17),
    ("sans-20", INTER + "Inter-Regular.otf", 20),
    ("sans-20-semi", INTER + "Inter-SemiBold.otf", 20),
    ("sans-26-semi", INTER + "InterDisplay-SemiBold.otf", 26),
    ("serif-21", SERIF + "/serif-400-normal.ttf", 21),
    ("serif-21-italic", SERIF + "/serif-400-italic.ttf", 21),
    ("serif-26-semi", SERIF + "/serif-600-normal.ttf", 26),
    ("serif-30-italic", SERIF + "/serif-400-italic.ttf", 28),
    ("serif-36-semi", SERIF + "/serif-600-normal.ttf", 36),
    ("serif-48-medium", SERIF + "/serif-500-normal.ttf", 48),
    ("mono-16", MONO + "JetBrainsMono-Regular.ttf", 16),
    ("display-96", INTER + "InterDisplay-SemiBold.otf", 96),
]

def font(name, path, px):
    f = ImageFont.truetype(path, px)
    ascent, descent = f.getmetrics()
    recs = []
    for c in CHARS:
        ch = chr(c)
        # Skip glyphs the face lacks (they render as .notdef boxes).
        try:
            if f.getmask(ch).getbbox() is None and ch != " " and f.getlength(ch) == 0:
                continue
        except Exception:
            continue
        adv = round(f.getlength(ch) * 64)
        box = f.getbbox(ch, anchor="ls")
        if box[2] <= box[0] or box[3] <= box[1]:
            recs.append((c, struct.pack("<iHHhh", adv, 0, 0, 0, 0)))
            continue
        w, h = box[2] - box[0], box[3] - box[1]
        im = Image.new("L", (w, h), 0)
        ImageDraw.Draw(im).text((-box[0], -box[1]), ch, font=f, fill=255, anchor="ls")
        recs.append((c, struct.pack("<iHHhh", adv, w, h, box[0], box[1]) + im.tobytes()))
    head = b"GF01" + struct.pack("<HHH", ascent + descent, ascent, len(recs))
    off = len(head) + 8 * len(recs)
    table, body = b"", b""
    for c, r in recs:
        table += struct.pack("<II", c, off + len(body))
        body += r
    open(f"{OUT}/{name}.gf", "wb").write(head + table + body)
    return len(head + table + body)

ICON_SET = {
    "today": "sunrise", "community": "users", "coach": "message-square-text",
    "lessons": "book-open", "plan": "clipboard-list", "toolkit": "wrench",
    "insights": "chart-column", "weekly": "calendar", "habits": "leaf",
    "challenges": "trophy", "cleaning": "sparkles", "seasonal": "trees",
    "settings": "settings", "search": "search", "plus": "plus",
    "energy": "heart-pulse", "more": "ellipsis", "idea": "lightbulb",
    "account": "circle-user-round", "compose": "square-pen", "up": "arrow-up",
    "down": "arrow-down", "comment": "message-circle", "link": "link",
    "check": "check", "chevron": "chevron-right", "sparkle": "sparkle",
    "key": "key-round", "fingerprint": "fingerprint", "phone": "smartphone",
    "shield": "shield-check", "laptop": "laptop", "close": "x", "send": "send",
    "coins": "coins", "verified": "badge-check", "sidebar": "panel-left",
    "mail": "mail", "play": "play", "lock-open": "lock-open", "moon": "moon",
    "sun": "sun", "qr": "qr-code", "power": "power", "wifi": "wifi",
    "help": "circle-help", "reels": "clapperboard", "videos": "tv",
}

def icons():
    import cairosvg
    out = b""
    n = 0
    for size, sw in ((24, 1.9), (18, 2.0)):
        for name, lucide in ICON_SET.items():
            svg = open(f"{ICONS}/{lucide}.svg").read()
            svg = svg.replace('stroke="currentColor"', 'stroke="#fff"')
            svg = svg.replace('stroke-width="2"', f'stroke-width="{sw}"')
            png = cairosvg.svg2png(bytestring=svg.encode(), output_width=size, output_height=size)
            a = Image.open(io.BytesIO(png)).convert("RGBA").split()[3]
            key = f"{name}-{size}".encode()
            out += struct.pack("<B", len(key)) + key + struct.pack("<H", size) + a.tobytes()
            n += 1
    open(f"{OUT}/icons.gi", "wb").write(b"GI01" + struct.pack("<H", n) + out)

for face in FACES:
    print(face[0], font(*face))
icons()
print("icons ok")
