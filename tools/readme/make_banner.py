"""Makes the README banner and the link preview picture from the F5 logo.

    python tools/readme/make_banner.py

Writes images/readme/banner-dark.png, banner-light.png (1280x320) and social-preview.png (1280x640).
Needs Microsoft Edge or Chrome (used without a window to draw the page). Own art only: the F5 logo
(installer/src/assets/f5-logo.svg) and the Deep Space theme's colours and font (Share Tech Mono, OFL).
"""
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "images" / "readme"
LOGO = ROOT / "installer" / "src" / "assets" / "f5-logo.svg"
FONT = ROOT / "themes" / "deep-space" / "fonts" / "ShareTechMono-Regular.ttf"
TITLE = "OptiScaler-F5"
SUBTITLE = "Neural Rendering and frame generation for PC games"

LOOKS = {
    "dark": dict(bg="#071420", bg2="#0e2636", text="#d9f3f4", dim="#7fa9b3", accent="#66dde8", line="#22495b",
                 star="rgba(217,243,244,.55)"),
    "light": dict(bg="#eef4f6", bg2="#dbe8ec", text="#05121c", dim="#3d6470", accent="#12808c", line="#b4cdd4",
                  star="rgba(5,18,28,.0)"),
}

PAGE = """<!doctype html><meta charset="utf-8"><style>
@font-face {{ font-family: stm; src: url("{font}"); }}
html, body {{ margin: 0; background: transparent; }}
.card {{ box-sizing: border-box; width: {w}px; height: {h}px; border-radius: {radius}px; overflow: hidden;
  position: relative; display: flex; align-items: center; gap: {gap}px; padding: 0 {pad}px;
  background: radial-gradient(120% 160% at 85% 0%, {bg2} 0%, {bg} 60%); border: 2px solid {line};
  font-family: stm, monospace; color: {text}; }}
.stars {{ position: absolute; inset: 0; background-image:
  radial-gradient({star} 1px, transparent 1.6px), radial-gradient({star} 1px, transparent 1.4px);
  background-size: 173px 131px, 97px 149px; background-position: 20px 30px, 70px 90px; opacity: .5; }}
.logo {{ width: {logo}px; height: {logo}px; flex: none; position: relative; }}
.words {{ position: relative; }}
.title {{ font-size: {title}px; letter-spacing: 2px; line-height: 1; }}
.rule {{ height: 3px; width: {rule}px; background: {accent}; margin: {space}px 0; }}
.sub {{ font-size: {sub}px; color: {dim}; letter-spacing: 1px; }}
.stripes {{ position: absolute; right: {pad}px; top: {stripe_top}px; width: 96px; height: 20px;
  background: repeating-linear-gradient(115deg, #e8923a 0 12px, transparent 12px 22px); }}
</style><div class="card"><div class="stars"></div><div class="stripes"></div>
<div class="logo">{svg}</div>
<div class="words"><div class="title">{name}</div><div class="rule"></div><div class="sub">{subtitle}</div></div></div>"""

SIZES = {
    "banner": dict(w=1280, h=320, radius=18, gap=48, pad=64, logo=208, title=92, rule=360, space=22, sub=30,
                   stripe_top=40),
    "social": dict(w=1280, h=640, radius=0, gap=64, pad=96, logo=300, title=104, rule=420, space=30, sub=31,
                   stripe_top=80),
}


def browser():
    for name in ("msedge", "chrome"):
        found = shutil.which(name)
        if found:
            return found
    for path in (r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                 r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
                 r"C:\Program Files\Google\Chrome\Application\chrome.exe"):
        if pathlib.Path(path).exists():
            return path
    sys.exit("Microsoft Edge or Chrome not found")


def draw(exe, out, size, look, work):
    svg = re.sub(r'\swidth="\d+"\sheight="\d+"', ' width="100%" height="100%"', LOGO.read_text(encoding="utf-8"), 1)
    page = work / (out.stem + ".html")
    page.write_text(PAGE.format(font=FONT.as_uri(), svg=svg, name=TITLE, subtitle=SUBTITLE, **SIZES[size],
                                **LOOKS[look]), encoding="utf-8")
    s = SIZES[size]
    subprocess.run([exe, "--headless", "--disable-gpu", "--hide-scrollbars", "--default-background-color=00000000",
                    f"--user-data-dir={work / 'profile'}", f"--window-size={s['w']},{s['h']}",
                    f"--screenshot={out}", page.as_uri()], check=True, capture_output=True, timeout=120)
    print(out.relative_to(ROOT), out.stat().st_size // 1024, "KB")


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    exe = browser()
    with tempfile.TemporaryDirectory() as folder:
        work = pathlib.Path(folder)
        draw(exe, OUT / "banner-dark.png", "banner", "dark", work)
        draw(exe, OUT / "banner-light.png", "banner", "light", work)
        draw(exe, OUT / "social-preview.png", "social", "dark", work)


if __name__ == "__main__":
    main()
