import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
FONTS = Path("C:/Windows/Fonts")
YELLOW, RED = (255, 200, 61), (255, 69, 58)
CAPTION, HINT = (240, 240, 242), (146, 146, 152)


def backdrop(size, glow, at=0.5, power=0.17):
    w, h = size
    ramp = Image.linear_gradient("L").resize(size)
    base = Image.composite(Image.new("RGB", size, (12, 12, 14)), Image.new("RGB", size, (24, 24, 27)), ramp)
    light = Image.new("L", size, 0)
    spot = Image.radial_gradient("L").resize((int(w * 1.3), int(h * 1.1)))
    spot = ImageChops.invert(spot).point(lambda v: int(max(0, v - 74) * power * 1.4))
    light.paste(spot, (int(w * at - spot.width / 2), -spot.height // 2))
    return Image.composite(Image.new("RGB", size, glow), base, light)


def place(canvas, image, xy, radius=24):
    x, y = xy
    w, h = image.size
    mask = Image.new("L", (w * 2, h * 2), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, w * 2 - 1, h * 2 - 1), radius * 2, fill=255)
    mask = mask.resize((w, h), Image.LANCZOS)
    shade = Image.new("L", canvas.size, 0)
    shade.paste(mask.point(lambda v: v * 150 // 255), (x, y + 14))
    canvas.paste((0, 0, 0), (0, 0), shade.filter(ImageFilter.GaussianBlur(26)))
    canvas.paste(image.convert("RGB"), (x, y), mask)
    edge = Image.new("L", (w * 2, h * 2), 0)
    ImageDraw.Draw(edge).rounded_rectangle((0, 0, w * 2 - 1, h * 2 - 1), radius * 2, outline=46, width=4)
    canvas.paste((255, 255, 255), (x, y), edge.resize((w, h), Image.LANCZOS))


def panels(shots, names, glow):
    images = [Image.open(shots / f"{n}.png") for n in names]
    width = 70 + sum(i.width + 70 for i in images)
    canvas = backdrop((width, max(i.height for i in images) + 200), glow)
    x = 70
    for image in images:
        place(canvas, image, (x, 90))
        x += image.width + 70
    return canvas


def settings(shots):
    image = Image.open(shots / "settings-dark.png")
    canvas = backdrop((image.width + 200, image.height + 200), YELLOW)
    place(canvas, image, (100, 90))
    return canvas


def taskbar(shots):
    rows = [
        ("Світло є", "до вимкнення далеко", "taskbar-calm"),
        ("Скоро вимкнуть", "за 30 хв до вимкнення", "taskbar-soon"),
        ("Останні хвилини", "блимає червоним", "taskbar-alert"),
        ("Світла немає", "до коли й скільки ще", "taskbar-off"),
        ("Аварія у вас", "і коли обіцяють світло", "taskbar-outage"),
        ("Аварія на вулиці", "якщо будинок не вказано", "taskbar-outage-street"),
        ("Кілька черг", "кожна своїм рядком", "taskbar-multi"),
        ("Світла тема", "під колір панелі", "taskbar-calm-light"),
    ]
    title = ImageFont.truetype(str(FONTS / "seguisb.ttf"), 30)
    hint = ImageFont.truetype(str(FONTS / "segoeui.ttf"), 24)
    canvas = backdrop((1640, 140 + 130 * len(rows) - 34), YELLOW, 0.95, 0.22)
    draw = ImageDraw.Draw(canvas)
    for i, (name, text, shot) in enumerate(rows):
        y = 70 + 130 * i
        strip = Image.open(shots / f"{shot}.png")
        place(canvas, strip.crop((strip.width - 1080, 0, strip.width, strip.height)), (490, y), 14)
        draw.text((70, y + 36), name, CAPTION, title, anchor="lm")
        draw.text((70, y + 72), text, HINT, hint, anchor="lm")
    return canvas


def main():
    shots, docs = Path(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "docs"
    made = {
        "outage": panels(shots, ["panel-outage", "panel-outage-street", "panel-spared"], RED),
        "settings": settings(shots),
        "taskbar": taskbar(shots),
    }
    for name, image in made.items():
        image.save(docs / f"{name}.png", optimize=True)
        print(name, image.size, (docs / f"{name}.png").stat().st_size // 1024, "KB")


main()
