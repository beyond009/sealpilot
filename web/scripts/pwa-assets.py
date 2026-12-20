#!/usr/bin/env python3
"""Generate the installable-app images in web/public from logo.svg: the maskable icon, shortcut icons, the
notification badge and the iOS launch images (src/pwa/splash.ts lists the screens).

Needs headless Chromium (CHROMIUM, default /usr/bin/chromium) and Pillow. The output is committed; run it again only
when the logo or the colours change:  python3 web/scripts/pwa-assets.py
"""

import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image

WEB = Path(__file__).resolve().parent.parent
PUBLIC = WEB / "public"
CHROMIUM = os.environ.get("CHROMIUM", "/usr/bin/chromium")

src = (WEB / "src/pwa/splash.ts").read_text()
SCREENS = [tuple(int(x) for x in m) for m in re.findall(r"\[(\d+), (\d+), (\d+)\],", src)]
THEME = dict(re.findall(r'(light|dark): "(#[0-9a-f]{6})"', src))
LOGO = (PUBLIC / "logo.svg").read_text()
# The logo's own disc colour: the maskable icon's full-bleed background.
DISC = "#e6eff5"
INK = "#24344a"

# Line icons from src/icons.tsx (24-unit grid), for the manifest shortcuts.
GLYPHS = {
    "live": '<path d="M3 12h4l3-8 4 16 3-8h4" />',
    "trades": '<path d="M8 6h13M8 12h13M8 18h13" /><path d="M3.5 6h.01M3.5 12h.01M3.5 18h.01" />',
    "ai": '<path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1M5.6 18.4l2.1-2.1M16.3 7.7l2.1-2.1" />',
}


def shot(html: str, w: int, h: int, out: Path, dpr: int = 1, transparent: bool = False, colors: int = 0):
    with tempfile.TemporaryDirectory() as d:
        page = Path(d) / "p.html"
        page.write_text(f"<!doctype html><meta charset=utf-8><style>html,body{{margin:0;width:{w}px;height:{h}px;overflow:hidden}}</style>{html}")
        raw = Path(d) / "s.png"
        args = [CHROMIUM, "--headless", "--no-sandbox", "--disable-gpu", "--hide-scrollbars", f"--window-size={w},{h}",
                f"--force-device-scale-factor={dpr}", f"--screenshot={raw}", f"--user-data-dir={d}/u"]
        if transparent:
            args.append("--default-background-color=00000000")
        subprocess.run(args + [page.as_uri()], check=True, capture_output=True)
        img = Image.open(raw)
        img.load()
    out.parent.mkdir(parents=True, exist_ok=True)
    if colors:
        img = img.convert("RGB").quantize(colors=colors, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    img.save(out, optimize=True)
    print(f"{out.relative_to(WEB)}  {out.stat().st_size // 1024} KB")


def logo(size: float) -> str:
    return f'<div style="width:{size}px;height:{size}px">{LOGO.replace("<svg ", f"<svg width={size} height={size} ", 1)}</div>'


def main():
    # Maskable: full bleed, the logo inside the 80% safe circle.
    shot(f'<div style="width:512px;height:512px;background:{DISC};display:grid;place-items:center">{logo(372)}</div>',
         512, 512, PUBLIC / "icon-maskable-512.png", colors=96)
    # Shortcut icons: a glyph on the logo's disc colour.
    for name, g in GLYPHS.items():
        svg = f'<svg width="56" height="56" viewBox="0 0 24 24" fill="none" stroke="{INK}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">{g}</svg>'
        shot(f'<div style="width:96px;height:96px;border-radius:22px;background:{DISC};display:grid;place-items:center">{svg}</div>',
             96, 96, PUBLIC / "icons" / f"shortcut-{name}.png", transparent=True)
    # Notification badge (Android): only the alpha counts; a white seal silhouette.
    shot(f'<div style="filter:brightness(0) invert(1)">{logo(96)}</div>', 96, 96, PUBLIC / "icons" / "badge-96.png", transparent=True)
    # iOS launch images: the page colour with the logo and the name, light and dark.
    for w, h, dpr in SCREENS:
        for scheme in ("light", "dark"):
            bg = THEME[scheme]
            fg = "#0e1b24" if scheme == "light" else "#dce6e8"
            size = round(min(w, h) * 0.26)
            html = (f'<div style="width:{w}px;height:{h}px;background:{bg};display:flex;flex-direction:column;align-items:center;'
                    f'justify-content:center;gap:{round(size * 0.22)}px;font:700 {round(size * 0.24)}px system-ui,sans-serif;color:{fg};'
                    f'letter-spacing:-0.01em;padding-bottom:{round(h * 0.04)}px;box-sizing:border-box">{logo(size)}<span>SealPilot</span></div>')
            shot(html, w, h, PUBLIC / "splash" / f"{w * dpr}x{h * dpr}-{scheme}.png", dpr=dpr, colors=48)


if __name__ == "__main__":
    sys.exit(main())
