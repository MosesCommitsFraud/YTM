"""Exportiert das gewählte App-Icon (Runde 4, S2) und seine dunkle Variante (Runde 5, D1).

Ab 48 px das volle Icon, bei 32 px und kleiner die Kleinform. Schreibt je Variante nach
crates/ytm/resources/: zwei SVGs, PNGs je Größe und eine .ico mit allen Größen (PNG-kodiert).
Die Exe bettet nur das helle app-icon.ico ein (siehe resources/app.rc).

    python design/app-icon/export_final.py
"""

import io
import struct
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

from build_round1 import DARK, PAPER
from build_round4 import MAIN, SMALL

HERE = Path(__file__).parent
OUT = HERE.parents[1] / "crates" / "ytm" / "resources"

SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
SMALL_MAX = 32
CHROME = r"C:\Program Files\Google\Chrome\Application\chrome.exe"


def tile(name: str, content: str, bg: str = PAPER) -> str:
    """Wie die Kachel der Konzeptblätter, aber randlos: sie füllt die ganze Fläche.

    Die Konzeptkacheln lassen 8 px Luft rundherum; auf dunklem Grund wirkt das als dunkler Rand.
    Inhalt und Eckenradius wachsen im selben Verhältnis (256/240) mit.
    """
    k = 256 / 240
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256" role="img">
  <title>YTM – {name}</title>
  <defs><clipPath id="t"><rect width="256" height="256" rx="{56 * k:.1f}"/></clipPath></defs>
  <g clip-path="url(#t)">
    <rect width="256" height="256" fill="{bg}"/>
    <g transform="translate(128 128) scale({k:.4f}) translate(-128 -128)">{content}</g>
  </g>
</svg>
"""


def render(svgs: dict[int, str]) -> dict[int, Image.Image]:
    """Rendert jede SVG in genau ihrer Größe: alle nebeneinander auf einer transparenten Seite."""
    x, cells = 0, []
    for size, svg in svgs.items():
        cells.append((size, x))
        x += size + 8
    fill = '<svg style="width:100%;height:100%;display:block" '
    body = "".join(
        f'<div style="position:absolute;left:{left}px;top:0;width:{s}px;height:{s}px">'
        + svgs[s].replace("<svg ", fill, 1)
        + "</div>"
        for s, left in cells
    )
    html = f'<!DOCTYPE html><html><body style="margin:0;background:transparent">{body}</body></html>'
    with tempfile.TemporaryDirectory() as tmp:
        page, shot = Path(tmp) / "icons.html", Path(tmp) / "icons.png"
        page.write_text(html, encoding="utf-8")
        subprocess.run(
            [
                CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                "--force-device-scale-factor=1", "--default-background-color=00000000",
                f"--window-size={max(x, 800)},{max(SIZES) + 8}",
                f"--screenshot={shot}", page.as_uri(),
            ],
            check=True, capture_output=True,
        )
        sheet = Image.open(shot).convert("RGBA")
        return {s: sheet.crop((left, 0, left + s, s)) for s, left in cells}


def write_ico(path: Path, images: dict[int, Image.Image]) -> None:
    entries, blobs = [], []
    offset = 6 + 16 * len(images)
    for size, img in sorted(images.items()):
        buf = io.BytesIO()
        img.save(buf, format="PNG")
        data = buf.getvalue()
        dim = 0 if size >= 256 else size
        entries.append(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
        blobs.append(data)
        offset += len(data)
    path.write_bytes(struct.pack("<HHH", 0, 1, len(images)) + b"".join(entries) + b"".join(blobs))


# Dateiname, Titel, Kachelfarbe. Die dunkle Variante behält die Stifte unverändert (D1).
VARIANTS = (
    ("app-icon", "App-Icon", PAPER),
    ("app-icon-dark", "App-Icon, dunkel", DARK),
)


def export(stem: str, name: str, bg: str) -> None:
    full, small = tile(name, MAIN, bg), tile(f"{name}, Kleinform", SMALL, bg)
    (OUT / f"{stem}.svg").write_text(full, encoding="utf-8", newline="\n")
    (OUT / f"{stem}-small.svg").write_text(small, encoding="utf-8", newline="\n")

    images = render({s: small if s <= SMALL_MAX else full for s in SIZES})
    png_dir = OUT / stem
    png_dir.mkdir(exist_ok=True)
    for size, img in images.items():
        img.save(png_dir / f"{size}.png")
    write_ico(OUT / f"{stem}.ico", images)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for stem, name, bg in VARIANTS:
        export(stem, name, bg)
    print(f"{len(VARIANTS)} Varianten in {len(SIZES)} Größen nach {OUT}")


if __name__ == "__main__":
    main()
