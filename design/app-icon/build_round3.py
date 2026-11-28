"""YTM-App-Icon, Runde 3: zwischen F0 und F4.

F0 (voller Versatz) und F4 (halber Versatz) aus Runde 2 als Referenz, dazu: der Versatz dazwischen,
sieben Balken, unregelmäßige Pegel und F4 mit eigener Kleinform für 32 und 16 px.

    python design/app-icon/build_round3.py
"""

import subprocess
from pathlib import Path

from build_round1 import DARK, tile
from build_round2 import FIVE, centered, shifted

HERE = Path(__file__).parent
OUT = HERE / "runde-3"

SEVEN = tuple((62 + i * 22, h) for i, h in enumerate((10, 26, 44, 58, 38, 22, 8)))
UNEVEN = ((68, 22), (98, 50), (128, 32), (158, 58), (188, 16))
THREE = ((84, 30), (128, 60), (172, 40))

F4 = shifted(centered(FIVE, 14), 4, 4)

# name, Beschreibung, Inhalt, Inhalt für 32/16 px (None = derselbe)
VARIANTS = {
    "r0-f0": ("F0", "Referenz: voller Versatz, die Stifte stehen als Echo neben den Balken.",
              shifted(centered(FIVE, 12), 7, 7), None),
    "r1-f4": ("F4", "Referenz: halber Versatz, eher Druckfehler als Echo.", F4, None),
    "r2-mitte": ("Mitte", "Versatz zwischen F0 und F4: Echo sichtbar, Balken bleiben Balken.",
                 shifted(centered(FIVE, 13), 5.5, 5.5), None),
    "r3-sieben": ("Sieben Balken", "Sieben schmalere Balken mit feinem Versatz: mehr Welle als Säulen.",
                  shifted(centered(SEVEN, 11), 4, 4), None),
    "r4-unruhig": ("Unruhig", "F4 mit springenden Pegeln, wie mitten im Song statt symmetrisch.",
                   shifted(centered(UNEVEN, 14), 4, 4), None),
    "r5-f4-klein": ("F4 + Kleinform", "Groß F4; ab 32 px drei breite Balken, damit es klein nicht verschwimmt.",
                    F4, shifted(centered(THREE, 20), 7, 7)),
}


def card(key: str, name: str, desc: str, content: str, small_content: str | None) -> str:
    big = tile(name, content)
    small = tile(name, small_content or content)
    sizes = [(64, big), (32, small), (16, small)]
    row = "".join(
        f'<figure><div style="width:{s}px;height:{s}px">{svg}</div><figcaption>{s}px</figcaption></figure>'
        for s, svg in sizes
    )
    row += (
        f'<figure class="dk"><div style="width:64px;height:64px">{tile(name, content, DARK)}</div>'
        f"<figcaption>dunkel</figcaption></figure>"
    )
    return f"""<section class="card">
  <div class="big">{big}</div>
  <div class="sizes">{row}</div>
  <h2>{key.split('-')[0].upper()} · {name}</h2>
  <p>{desc}</p>
</section>"""


def sheet() -> str:
    cards = "\n".join(card(k, *v) for k, v in VARIANTS.items())
    return f"""<!DOCTYPE html>
<html lang="de"><head><meta charset="utf-8"><title>YTM – App-Icon Runde 3</title>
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
<h1>YTM – App-Icon, Runde 3: zwischen F0 und F4</h1>
<p class="sub">R0 und R1 sind F0 und F4 aus Runde 2; R2 bis R5 sind neue Varianten dazwischen und daneben.</p>
<div class="grid">
{cards}
</div>
</body></html>
"""


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for key, (name, _desc, content, small) in VARIANTS.items():
        (OUT / f"{key}-icon.svg").write_text(tile(name, content), encoding="utf-8", newline="\n")
        if small:
            (OUT / f"{key}-klein-icon.svg").write_text(tile(name, small), encoding="utf-8", newline="\n")
    html = OUT / "konzepte-runde-3.html"
    html.write_text(sheet(), encoding="utf-8", newline="\n")
    png = OUT / "konzepte-runde-3.png"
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
