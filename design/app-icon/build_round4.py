"""YTM-App-Icon, Runde 4: Versatz und Strichstärke von R2, die springenden Pegel von R4.

Einmal pur, einmal mit eigener Kleinform (drei breite Balken) für 32 und 16 px.

    python design/app-icon/build_round4.py
"""

import subprocess
from pathlib import Path

from build_round1 import tile
from build_round2 import centered, shifted
from build_round3 import UNEVEN, card

HERE = Path(__file__).parent
OUT = HERE / "runde-4"

MAIN = shifted(centered(UNEVEN, 13), 5.5, 5.5)
SMALL = shifted(centered(((84, 40), (128, 60), (172, 26)), 20), 7, 7)

VARIANTS = {
    "s1-final": ("R2 × R4", "Versatz und Strich von R2, die unruhigen Pegel von R4, in allen Größen gleich.",
                 MAIN, None),
    "s2-final-klein": ("R2 × R4 + Kleinform", "Wie S1; bei 32 und 16 px drei breite, ebenfalls unruhige Balken.",
                       MAIN, SMALL),
}


def sheet() -> str:
    cards = "\n".join(card(k, *v) for k, v in VARIANTS.items())
    return f"""<!DOCTYPE html>
<html lang="de"><head><meta charset="utf-8"><title>YTM – App-Icon Runde 4</title>
<style>
  body {{ margin:0; padding:48px 56px; background:#f7f7f4; color:#1c1c1e;
         font-family:"Segoe UI Variable Display","Segoe UI",system-ui,sans-serif; }}
  h1 {{ font-size:34px; margin:0 0 6px; letter-spacing:-.01em; }}
  .sub {{ color:#666; margin:0 0 28px; font-size:17px; }}
  .grid {{ display:grid; grid-template-columns:repeat(2, 440px); gap:26px; }}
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
<h1>YTM – App-Icon, Runde 4: R2 × R4</h1>
<p class="sub">Versatz 5,5 px und Strich 13 px aus R2, Pegelhöhen aus R4.</p>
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
    html = OUT / "konzepte-runde-4.html"
    html.write_text(sheet(), encoding="utf-8", newline="\n")
    png = OUT / "konzepte-runde-4.png"
    subprocess.run(
        [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "--headless=new", "--disable-gpu", "--hide-scrollbars",
            "--force-device-scale-factor=1", "--window-size=1040,730",
            f"--screenshot={png}", html.resolve().as_uri(),
        ],
        check=True, capture_output=True,
    )
    print(f"{len(VARIANTS)} Varianten und Vergleichsblatt nach {OUT}")


if __name__ == "__main__":
    main()
