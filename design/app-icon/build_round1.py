"""YTM-App-Icon, Runde 1: der Drei-Stifte-Stil aus Kladde, mit Player-Motiven.

Creme-Kachel, jedes Motiv dreimal gezogen (Blau, Rot, Orange), jeweils diagonal versetzt.
Schreibt je Variante eine SVG nach runde-1/ und ein Vergleichsblatt (HTML + PNG).

    python design/app-icon/build_round1.py
"""

import subprocess
from pathlib import Path

HERE = Path(__file__).parent
OUT = HERE / "runde-1"

PAPER = "#f6efe2"
DARK = "#19191c"
PENS = ("#3e63dd", "#e5484d", "#f5a524")  # hinten -> vorne
OFF = 7  # Versatz je Stift in px (256er Kachel)


def pens(body: str, off: float = OFF) -> str:
    """Zeichnet `body` (mit {c} als Farbe) dreimal, versetzt von oben links nach unten rechts."""
    out = []
    for i, c in enumerate(PENS):
        d = (i - 1) * off
        out.append(f'<g transform="translate({d} {d})">{body.format(c=c)}</g>')
    return "".join(out)


def line(d: str, w: float = 11) -> str:
    return (
        f'<path d="{d}" fill="none" stroke="{{c}}" stroke-width="{w}" '
        f'stroke-linecap="round" stroke-linejoin="round"/>'
    )


def tile(name: str, content: str, bg: str = PAPER) -> str:
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256" role="img">
  <title>YTM – {name} (App-Icon)</title>
  <defs><clipPath id="t"><rect x="8" y="8" width="240" height="240" rx="56"/></clipPath></defs>
  <g clip-path="url(#t)">
    <rect x="8" y="8" width="240" height="240" fill="{bg}"/>
    {content}
  </g>
</svg>
"""


VARIANTS = {
    "a-play": (
        "Play",
        "Das Play-Dreieck, dreimal gezogen. Sofort lesbar, auch bei 16 px.",
        pens(line("M106 82 L178 128 L106 174 Z", 12)),
    ),
    "b-play-strich": (
        "Play · Strich",
        "Ein Zug ohne Absetzen: der Strich schießt unten über den Anfang hinaus.",
        pens(line("M106 172 L106 84 L178 128 L96 180", 12)),
    ),
    "c-welle-play": (
        "Welle → Play",
        "Eine Schallwelle läuft in das Play-Dreieck und wird selbst dazu.",
        pens(
            line(
                "M52 128 C62 128 64 106 74 106 C84 106 86 150 96 150 C106 150 108 128 136 128 "
                "L136 90 L194 128 L136 166 L136 128",
                11,
            )
        ),
    ),
    "d-noten": (
        "Noten",
        "Zwei Achtelnoten mit Balken; die Köpfe gefüllt, der Rest Strich.",
        pens(
            line("M106 168 L106 86 L170 72 L170 154", 11)
            + '<ellipse cx="90" cy="170" rx="18" ry="14" transform="rotate(-20 90 170)" fill="{c}"/>'
            + '<ellipse cx="154" cy="156" rx="18" ry="14" transform="rotate(-20 154 156)" fill="{c}"/>'
        ),
    ),
    "e-welle": (
        "Welle",
        "Nur die Schallwelle: der Kringel von Kladde, als Ton gedacht.",
        pens(
            line(
                "M48 128 C60 128 62 96 76 96 C92 96 92 168 110 168 "
                "C128 168 126 84 146 84 C164 84 164 152 180 152 C194 152 196 128 208 128",
                11,
            )
        ),
    ),
    "f-equalizer": (
        "Equalizer",
        "Fünf Pegelbalken, wie sie beim Abspielen springen.",
        pens(
            "".join(
                line(f"M{x} {128 - h} L{x} {128 + h}", 12)
                for x, h in ((68, 16), (98, 40), (128, 58), (158, 30), (188, 10))
            )
        ),
    ),
    "g-kopfhoerer": (
        "Kopfhörer",
        "Bügel als Strich, Muscheln als dicke Striche.",
        pens(
            line("M78 160 L78 132 C78 66 178 66 178 132 L178 160", 11)
            + line("M84 148 L84 172", 26)
            + line("M172 148 L172 172", 26)
        ),
    ),
    "h-platte": (
        "Schallplatte",
        "Platte, Rille und Label: drei Platten übereinander.",
        pens(
            '<circle cx="128" cy="128" r="62" fill="none" stroke="{c}" stroke-width="11"/>'
            + line("M128 96 A32 32 0 0 1 160 128", 8)
            + '<circle cx="128" cy="128" r="11" fill="{c}"/>'
        ),
    ),
    "i-repeat": (
        "Repeat",
        "Der Wiederholen-Pfeil als Schleife: der Song läuft nochmal.",
        pens(
            line("M78 140 L78 116 C78 96 90 88 110 88 L168 88", 11)
            + line("M154 72 L172 88 L154 104", 11)
            + line("M178 116 L178 140 C178 160 166 168 146 168 L88 168", 11)
            + line("M102 152 L84 168 L102 184", 11)
        ),
    ),
}


def card(key: str, name: str, desc: str, content: str) -> str:
    big = tile(name, content)
    dark = tile(name, content, DARK)
    small = "".join(
        f'<figure><div style="width:{s}px;height:{s}px">{big}</div><figcaption>{s}px</figcaption></figure>'
        for s in (64, 32, 16)
    )
    small += f'<figure class="dk"><div style="width:64px;height:64px">{dark}</div><figcaption>dunkel</figcaption></figure>'
    letter = key[0].upper()
    return f"""<section class="card">
  <div class="big">{big}</div>
  <div class="sizes">{small}</div>
  <h2>{letter} · {name}</h2>
  <p>{desc}</p>
</section>"""


def sheet() -> str:
    cards = "\n".join(card(k, n, d, c) for k, (n, d, c) in VARIANTS.items())
    return f"""<!DOCTYPE html>
<html lang="de"><head><meta charset="utf-8"><title>YTM – App-Icon Runde 1</title>
<style>
  body {{ margin:0; padding:48px 56px; background:#f7f7f4; color:#1c1c1e;
         font-family:"Segoe UI Variable Display","Segoe UI",system-ui,sans-serif; }}
  h1 {{ font-size:34px; margin:0 0 6px; letter-spacing:-.01em; }}
  .sub {{ color:#666; margin:0 0 28px; font-size:17px; }}
  .grid {{ display:grid; grid-template-columns:repeat(3, 440px); gap:26px; }}
  .card {{ background:#fff; border:1px solid #e8e6e0; border-radius:14px; padding:28px; }}
  .big {{ width:280px; height:280px; margin:0 auto 18px; }}
  .big svg, .sizes svg {{ width:100%; height:100%; display:block; }}
  .sizes {{ display:flex; align-items:flex-end; gap:22px; }}
  figure {{ margin:0; display:flex; flex-direction:column; align-items:center; gap:6px; }}
  figure.dk {{ margin-left:auto; }}
  figcaption {{ font-size:11px; color:#888; }}
  h2 {{ font-size:22px; margin:14px 0 6px; }}
  p {{ margin:0; color:#555; font-size:15px; line-height:1.45; }}
</style></head><body>
<h1>YTM – App-Icon, Runde 1: Drei Stifte, Player-Motive</h1>
<p class="sub">Stil aus Kladde G: Creme-Kachel #f6efe2, jedes Motiv dreimal in Blau, Rot, Orange gezogen. Rechts unten je eine Vorschau auf Dunkel.</p>
<div class="grid">
{cards}
</div>
</body></html>
"""


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for key, (name, _desc, content) in VARIANTS.items():
        (OUT / f"{key}-icon.svg").write_text(tile(name, content), encoding="utf-8", newline="\n")
    html = OUT / "konzepte-runde-1.html"
    html.write_text(sheet(), encoding="utf-8", newline="\n")
    png = OUT / "konzepte-runde-1.png"
    browser = r"C:\Program Files\Google\Chrome\Application\chrome.exe"
    subprocess.run(
        [
            browser, "--headless=new", "--disable-gpu", "--hide-scrollbars",
            "--force-device-scale-factor=1", "--window-size=1500,1840",
            f"--screenshot={png}", html.resolve().as_uri(),
        ],
        check=True, capture_output=True,
    )
    print(f"{len(VARIANTS)} Varianten und Vergleichsblatt nach {OUT}")


if __name__ == "__main__":
    main()
