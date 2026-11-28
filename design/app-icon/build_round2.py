"""YTM-App-Icon, Runde 2: Varianten des Equalizers (F aus Runde 1).

In Runde 1 griffen die versetzten Stifte zwischen die Balken, sodass aus fünf Balken optisch
fünfzehn wurden. Hier: anderer Versatz, weniger Balken, Pegel mit Spitzen, Balken als Play.

    python design/app-icon/build_round2.py
"""

import subprocess
from pathlib import Path

from build_round1 import DARK, PAPER, PENS, line, tile

HERE = Path(__file__).parent
OUT = HERE / "runde-2"


def bar(x: float, y1: float, y2: float, w: float) -> str:
    return line(f"M{x} {y1} L{x} {y2}", w)


def shifted(body: str, dx: float, dy: float) -> str:
    """Jeder Stift um (dx, dy) weiter verschoben: Blau hinten, Orange vorn."""
    return "".join(
        f'<g transform="translate({(i - 1) * dx} {(i - 1) * dy})">{body.format(c=c)}</g>'
        for i, c in enumerate(PENS)
    )


def centered(bars, w: float) -> str:
    return "".join(bar(x, 128 - h, 128 + h, w) for x, h in bars)


FIVE = ((68, 16), (98, 40), (128, 58), (158, 30), (188, 10))


def peak_meter() -> str:
    """Balken vom Boden: Orange ist der Pegel, Rot und Blau stehen als Spitzen darüber."""
    base, w = 184, 16
    levels = ((76, 58), (110, 98), (144, 74), (178, 40))
    out = []
    for i, c in enumerate(PENS):
        k = (1.0, 0.8, 0.6)[i]
        for x, h in levels:
            top = base - h * k  # gleiche Basis, nach vorn kürzer
            out.append(
                f'<path d="M{x} {base} L{x} {top:.1f}" stroke="{c}" stroke-width="{w}" '
                f'stroke-linecap="round" fill="none"/>'
            )
    return "".join(out)


def play_bars() -> str:
    """Sechs Balken, deren Höhen die Silhouette eines Play-Dreiecks bilden."""
    xs = [80 + i * 20 for i in range(6)]
    h0, h1 = 56, 8
    bars = [(x, h0 - (h0 - h1) * i / 5) for i, x in enumerate(xs)]
    return shifted(centered(bars, 10), 4, 4)


VARIANTS = {
    "f0-runde-1": (
        "Runde 1",
        "Zum Vergleich: diagonal versetzt, die Stifte greifen zwischen die Balken.",
        shifted(centered(FIVE, 12), 7, 7),
    ),
    "f1-senkrecht": (
        "Senkrecht",
        "Nur senkrecht versetzt: fünf saubere Balken, oben Blau, unten Orange.",
        shifted(centered(FIVE, 14), 0, 8),
    ),
    "f2-pegel": (
        "Pegel",
        "Vom Boden aus: Orange ist der Pegel, Rot und Blau stehen als Spitzen darüber.",
        peak_meter(),
    ),
    "f3-drei": (
        "Drei Balken",
        "Nur drei breite Balken mit dem diagonalen Versatz: kräftig, auch bei 16 px.",
        shifted(centered(((84, 30), (128, 60), (172, 40)), 18), 7, 7),
    ),
    "f4-feiner": (
        "Feiner Versatz",
        "Die fünf Balken aus Runde 1, mit halbem Versatz: eher Druckfehler als Echo.",
        shifted(centered(FIVE, 14), 4, 4),
    ),
    "f5-play": (
        "Play-Pegel",
        "Die Balken fallen von links nach rechts ab und ergeben zusammen ein Play-Dreieck.",
        play_bars(),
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
    return f"""<section class="card">
  <div class="big">{big}</div>
  <div class="sizes">{small}</div>
  <h2>{key.split('-')[0].upper()} · {name}</h2>
  <p>{desc}</p>
</section>"""


def sheet() -> str:
    cards = "\n".join(card(k, n, d, c) for k, (n, d, c) in VARIANTS.items())
    return f"""<!DOCTYPE html>
<html lang="de"><head><meta charset="utf-8"><title>YTM – App-Icon Runde 2</title>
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
<h1>YTM – App-Icon, Runde 2: Equalizer</h1>
<p class="sub">Varianten von F: anderer Versatz, weniger Balken, Pegel mit Spitzen, Balken als Play. F0 ist der Stand aus Runde 1.</p>
<div class="grid">
{cards}
</div>
</body></html>
"""


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for key, (name, _desc, content) in VARIANTS.items():
        (OUT / f"{key}-icon.svg").write_text(tile(name, content), encoding="utf-8", newline="\n")
    html = OUT / "konzepte-runde-2.html"
    html.write_text(sheet(), encoding="utf-8", newline="\n")
    png = OUT / "konzepte-runde-2.png"
    subprocess.run(
        [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "--headless=new", "--disable-gpu", "--hide-scrollbars",
            "--force-device-scale-factor=1", "--window-size=1500,1290",
            f"--screenshot={png}", html.resolve().as_uri(),
        ],
        check=True, capture_output=True,
    )
    print(f"{len(VARIANTS)} Varianten und Vergleichsblatt nach {OUT}")


if __name__ == "__main__":
    main()
