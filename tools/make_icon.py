from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]

BOLT = [(9.5, 2.0), (16.5, 2.0), (13.0, 9.5), (18.0, 9.5), (8.5, 22.0), (11.0, 13.0), (6.0, 13.0)]

BG_TOP = (44, 51, 68)
BG_BOTTOM = (16, 19, 28)
BOLT_TOP = (255, 232, 102)
BOLT_BOTTOM = (255, 176, 0)


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(len(a)))


def vertical_gradient(size, top, bottom):
    grad = Image.new("RGBA", (1, size))
    for y in range(size):
        grad.putpixel((0, y), lerp(top, bottom, y / max(1, size - 1)) + (255,))
    return grad.resize((size, size))


def render(px: int) -> Image.Image:
    ss = 8
    s = px * ss
    small = px <= 24
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    inset = 0 if small else round(s * 0.03)
    radius = round(s * (0.24 if small else 0.23))
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle([inset, inset, s - 1 - inset, s - 1 - inset], radius=radius, fill=255)
    img.paste(vertical_gradient(s, BG_TOP, BG_BOTTOM), (0, 0), mask)

    if not small:
        hl = Image.new("L", (s, s), 0)
        ImageDraw.Draw(hl).rounded_rectangle([inset, inset, s - 1 - inset, s - 1 - inset], radius=radius,
                                             outline=70, width=max(1, s // 96))
        fade = Image.new("L", (1, s))
        for y in range(s):
            fade.putpixel((0, y), int(255 * max(0.0, 1.0 - y / (s * 0.55)) ** 1.6))
        fade = fade.resize((s, s))
        hl = Image.composite(hl, Image.new("L", (s, s), 0), fade)
        img.paste(Image.new("RGBA", (s, s), (255, 255, 255, 255)), (0, 0), hl)

    scale = s * (0.80 if small else 0.62) / 24.0
    off_x = (s - 24 * scale) / 2 + s * 0.005
    off_y = (s - 24 * scale) / 2
    pts = [(off_x + x * scale, off_y + y * scale) for x, y in BOLT]

    bolt_mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(bolt_mask).polygon(pts, fill=255)

    if not small:
        glow = bolt_mask.filter(ImageFilter.GaussianBlur(s * 0.06))
        glow = glow.point(lambda v: int(v * 0.55))
        img.paste(Image.new("RGBA", (s, s), BOLT_BOTTOM + (255,)), (0, 0), glow)

    img.paste(vertical_gradient(s, BOLT_TOP, BOLT_BOTTOM), (0, 0), bolt_mask)
    return img.resize((px, px), Image.LANCZOS)


def main():
    frames = [render(p) for p in SIZES]
    out = ROOT / "assets" / "app.ico"
    frames[-1].save(out, format="ICO", sizes=[(p, p) for p in SIZES], append_images=frames[:-1])
    render(256).save(ROOT / "assets" / "icon-256.png")
    render(512).save(ROOT / "docs" / "logo.png")
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
