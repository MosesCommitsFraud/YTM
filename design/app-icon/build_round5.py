"""YTM-App-Icon, Runde 5: Dark-Mode-Varianten des gewählten Icons (S2 aus Runde 4).

Dieselbe Zeichnung, andere Kachel: verschiedene dunkle Gründe, dazu einmal mit aufgehelltem Blau,
weil #3e63dd auf Dunkel fast verschwindet. L0 ist das helle Icon zum Vergleich.

    python design/app-icon/build_round5.py
"""

import subprocess
from pathlib import Path

from build_round1 import PAPER, PENS, tile
from build_round2 import centered
from build_round3 import UNEVEN

HERE = Path(__file__).parent
OUT = HERE / "runde-5"

BRIGHT = ("#7b93f5", "#f06a6e", "#f7b84a")  # dieselben Stifte, aufgehellt für dunklen Grund
SMALL_BARS = ((84, 40), (128, 60), (172, 26))


def drawn(pens, bars, w: float, off: float) -> str:
    body = centered(bars, w)
    return "".join(
        f'<g transform="translate({(i - 1) * off} {(i - 1) * off})">{body.format(c=c)}</g>'
        for i, c in enumerate(pens)
    )


def icon(bg: str, pens) -> tuple[str, str]:
    return drawn(pens, UNEVEN, 13, 5.5), drawn(pens, SMALL_BARS, 20, 7)


# name, Beschreibung, Kachelfarbe, Stifte
VARIANTS = {
    "l0-hell": ("Creme bleibt", "Das Icon aus Runde 4 unverändert: die Creme-Kachel leuchtet auf dunklem Grund.",
                PAPER, PENS),
    "d1-schwarz": ("Tafelschwarz", "Fast schwarz wie Zed und Linear; die Stifte unverändert.", "#19191c", PENS),
    "d2-schwarz-hell": ("Tafelschwarz · hell", "Wie D1, aber die Stifte aufgehellt: das Blau verschwindet nicht.",
                        "#19191c", BRIGHT),
    "d3-espresso": ("Espresso", "Ein warmes Dunkelbraun: die dunkle Schwester der Creme-Kachel.", "#2a2420", BRIGHT),
    "d4-tinte": ("Tinte", "Tiefes Blauschwarz; Blau wird Teil des Grunds, Rot und Orange tragen.", "#161a2b", BRIGHT),
    "d5-graphit": ("Graphit", "Ein helleres Grau statt Schwarz: hebt sich auch von dunklen Taskleisten ab.",
                   "#2e2e33", BRIGHT),
}


def card(key: str, name: str, desc: str, bg: str, pens) -> str:
    full, small = icon(bg, pens)
    big, little = tile(name, full, bg), tile(name, small, bg)
    sizes = "".join(
        f'<figure><div style="width:{s}px;height:{s}px">{svg}</div><figcaption>{s}px</figcaption></figure>'
        for s, svg in ((64, big), (32, little), (16, little))
    )
    return f"""<section class="card">
  <div class="big">{big}</div>
  <div class="sizes">{sizes}</div>
  <h2>{key.split('-')[0].upper()} · {name}</h2>
  <p>{desc}</p>
</section>"""


def sheet() -> str:
    cards = "\n".join(card(k, *v) for k, v in VARIANTS.items())
    return f"""<!DOCTYPE html>
<html lang="de"><head><meta charset="utf-8"><title>YTM – App-Icon Runde 5</title>
<style>
  body {{ margin:0; padding:48px 56px; background:#111113; color:#ececee;
         font-family:"Segoe UI Variable Display","Segoe UI",system-ui,sans-serif; }}
  h1 {{ font-size:34px; margin:0 0 6px; letter-spacing:-.01em; }}
  .sub {{ color:#9a9aa0; margin:0 0 28px; font-size:17px; }}
  .grid {{ display:grid; grid-template-columns:repeat(3, 440px); gap:26px; }}
  .card {{ background:#1c1c1f; border:1px solid #2a2a2e; border-radius:14px; padding:28px; }}
  .big {{ width:280px; height:280px; margin:0 auto 18px; }}
  .big svg, .sizes svg {{ width:100%; height:100%; display:block; }}
  .sizes {{ display:flex; align-items:flex-end; gap:22px; }}
  figure {{ margin:0; display:flex; flex-direction:column; align-items:center; gap:6px; }}
  figcaption {{ font-size:11px; color:#77777d; }}
  h2 {{ font-size:22px; margin:14px 0 6px; }}
  p {{ margin:0; color:#a5a5ab; font-size:15px; line-height:1.45; }}
</style></head><body>
<h1>YTM – App-Icon, Runde 5: Dark Mode</h1>
<p class="sub">Dieselbe Zeichnung wie S2, auf dunklem Grund gezeigt. Ab D2 sind die Stifte aufgehellt.</p>
<div class="grid">
{cards}
</div>
</body></html>
"""


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for key, (name, _desc, bg, pens) in VARIANTS.items():
        full, small = icon(bg, pens)
        (OUT / f"{key}-icon.svg").write_text(tile(name, full, bg), encoding="utf-8", newline="\n")
        (OUT / f"{key}-klein-icon.svg").write_text(tile(name, small, bg), encoding="utf-8", newline="\n")
    html = OUT / "konzepte-runde-5.html"
    html.write_text(sheet(), encoding="utf-8", newline="\n")
    png = OUT / "konzepte-runde-5.png"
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
