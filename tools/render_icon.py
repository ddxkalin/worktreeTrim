"""Render the app icon from assets/icon/*.svg into platform formats.

Requires Google Chrome or Chromium (set CHROME to override) and Pillow.
macOS `.icns` additionally needs `iconutil` and is skipped elsewhere.
Outputs are committed, so normal builds do not need this script.
"""

import os
import shutil
import struct
import subprocess
import sys
import tempfile
from io import BytesIO
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
ICON = ROOT / "assets/icon"
CANDIDATES = [
    os.environ.get("CHROME", ""),
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "google-chrome",
    "chromium",
    "chrome",
]


def chrome():
    for c in CANDIDATES:
        if c and (Path(c).is_file() or shutil.which(c)):
            return c
    sys.exit("Chrome or Chromium not found; set CHROME")


def render(svg, out, tmp):
    page = tmp / (svg.stem + ".html")
    page.write_text(
        f'<html><body style="margin:0;background:transparent">'
        f'<img src="{svg.as_uri()}" width="1024" height="1024"></body></html>'
    )
    subprocess.run(
        [chrome(), "--headless", "--disable-gpu", "--hide-scrollbars",
         "--force-device-scale-factor=1", "--default-background-color=00000000",
         "--window-size=1024,1024", f"--screenshot={out}", page.as_uri()],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    return Image.open(out).convert("RGBA")


def sized(full, small, n):
    # Detailed artwork from 64 px up; the simplified variant below.
    return (full if n >= 64 else small).resize((n, n), Image.LANCZOS)


def write_ico(full, small, path, sizes=(16, 24, 32, 48, 64, 128, 256)):
    blobs = []
    for n in sizes:
        buf = BytesIO()
        sized(full, small, n).save(buf, "PNG")
        blobs.append((n, buf.getvalue()))
    offset = 6 + 16 * len(blobs)
    out = struct.pack("<HHH", 0, 1, len(blobs))
    for n, data in blobs:
        out += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    path.write_bytes(out + b"".join(d for _, d in blobs))


def write_icns(full, small, path, tmp):
    iconset = tmp / "worktreetrim.iconset"
    iconset.mkdir()
    for base in (16, 32, 128, 256, 512):
        sized(full, small, base).save(iconset / f"icon_{base}x{base}.png")
        sized(full, small, base * 2).save(iconset / f"icon_{base}x{base}@2x.png")
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", path], check=True)


def main():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        full = render(ICON / "worktreetrim.svg", tmp / "full.png", tmp)
        small = render(ICON / "worktreetrim-small.svg", tmp / "small.png", tmp)
        for n in (256, 512):
            sized(full, small, n).save(ICON / f"worktreetrim-{n}.png")
        write_ico(full, small, ICON / "worktreetrim.ico")
        if shutil.which("iconutil"):
            write_icns(full, small, ICON / "worktreetrim.icns", tmp)
        else:
            print("iconutil unavailable; kept existing worktreetrim.icns")
    print("\n".join(str(p.relative_to(ROOT)) for p in sorted(ICON.iterdir())))


if __name__ == "__main__":
    main()
