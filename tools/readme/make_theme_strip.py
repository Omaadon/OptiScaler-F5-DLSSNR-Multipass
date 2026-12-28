"""Makes images/readme/themes.png: the Compact view in each shipped theme, side by side.

    python tools/readme/make_theme_strip.py path/to/theme_preview.exe

theme_preview draws the real panel without a game, with sample values (tools/theme_preview).
"""
import pathlib
import subprocess
import sys
import tempfile

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[2]
THEMES = ["tech", "deep-space", "grimoire", "street", "white-armour"]
WIDTH, GAP, BACK = 1280, 12, (0, 0, 0, 0)


def panel(exe, theme, work):
    shot = work / f"{theme}.png"
    subprocess.run([exe, str(ROOT / "themes" / theme), "--shot", str(shot), "2"], check=True, capture_output=True)
    picture = Image.open(shot).convert("RGB")
    back = picture.getpixel((2, 2))
    differs = Image.merge("RGB", [c.point(lambda v, b=b: 255 if abs(v - b) > 6 else 0)
                                  for c, b in zip(picture.split(), back)]).convert("L")
    # The picture holds two panels with empty columns between them: keep the last one, the Compact view.
    used = [differs.crop((x, 0, x + 1, picture.height)).getbbox() is not None for x in range(picture.width)]
    right = max(x for x, on in enumerate(used) if on) + 1
    left = max(x for x in range(right) if not used[x]) + 1
    top, bottom = differs.crop((left, 0, right, picture.height)).getbbox()[1::2]
    return picture.crop((left, top, right, bottom))


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    exe = sys.argv[1]
    with tempfile.TemporaryDirectory() as folder:
        panels = [panel(exe, theme, pathlib.Path(folder)) for theme in THEMES]
    each = (WIDTH - GAP * (len(panels) - 1)) // len(panels)
    panels = [p.resize((each, round(p.height * each / p.width)), Image.LANCZOS) for p in panels]
    strip = Image.new("RGBA", (WIDTH, max(p.height for p in panels)), BACK)
    for index, p in enumerate(panels):
        strip.paste(p, (index * (each + GAP), 0))
    out = ROOT / "images" / "readme" / "themes.png"
    strip.save(out, optimize=True)
    print(out.relative_to(ROOT), out.stat().st_size // 1024, "KB")


if __name__ == "__main__":
    main()
