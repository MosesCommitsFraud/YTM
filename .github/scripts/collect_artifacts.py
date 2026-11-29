"""Picks one platform's packages out of cargo-packager's output, names them for the release
and writes the platform's entry for latest.json (`<platform>.platform.json`).

    python3 collect_artifacts.py --dir target/<triple>/release --platform windows-x86_64 \
        --version 2.0.0 --tag v2.0.0 --repo owner/name --out upload
"""

import argparse
import json
import shutil
import sys
import zipfile
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--dir", required=True, type=Path)
parser.add_argument("--platform", required=True)
parser.add_argument("--version", required=True)
parser.add_argument("--tag", required=True)
parser.add_argument("--repo", required=True)
parser.add_argument("--out", required=True, type=Path)
args = parser.parse_args()

out: Path = args.out
out.mkdir(parents=True, exist_ok=True)
system, arch = args.platform.split("-", 1)


def find(pattern: str) -> Path:
    """The newest file matching `pattern`, in the output folder or one level below."""
    hits = sorted(args.dir.glob(pattern)) or sorted(args.dir.glob(f"*/{pattern}"))
    if not hits:
        sys.exit(f"nothing matches {pattern} in {args.dir}")
    return max(hits, key=lambda p: p.stat().st_mtime)


def publish(source: Path, name: str) -> str:
    shutil.copyfile(source, out / name)
    return name


# What installs the app the first time, and what the updater downloads (with its format).
if system == "windows":
    setup = find("*-setup.exe")
    installer = update = publish(setup, f"YTM_{args.version}_x64-setup.exe")
    signature = Path(f"{setup}.sig")
    fmt = "nsis"
    # The plain exe in a zip: for anyone who wants no installer, and for 2.0.0 alphas,
    # whose updater looks for this file.
    with zipfile.ZipFile(out / "ytm-windows-x64.zip", "w", zipfile.ZIP_DEFLATED) as archive:
        archive.write(args.dir / "ytm.exe", "ytm.exe")
elif system == "macos":
    label = "aarch64" if arch == "aarch64" else "x64"
    installer = publish(find("*.dmg"), f"YTM_{args.version}_{label}.dmg")
    bundle = find("*.app.tar.gz")
    update = publish(bundle, f"YTM_{args.version}_{label}.app.tar.gz")
    signature = Path(f"{bundle}.sig")
    fmt = "app"
elif system == "linux":
    image = find("*.AppImage")
    installer = update = publish(image, f"YTM_{args.version}_amd64.AppImage")
    signature = Path(f"{image}.sig")
    fmt = "appimage"
else:
    sys.exit(f"unknown platform {args.platform}")

if not signature.exists():
    sys.exit(f"no signature next to {update}: is YTM_UPDATE_KEY set?")
shutil.copyfile(signature, out / f"{update}.sig")

entry = {
    args.platform: {
        "url": f"https://github.com/{args.repo}/releases/download/{args.tag}/{update}",
        "signature": signature.read_text(encoding="utf-8").strip(),
        "format": fmt,
    }
}
(out / f"{args.platform}.platform.json").write_text(json.dumps(entry, indent=2), encoding="utf-8")
print(f"{args.platform}: installer {installer}, update {update} ({fmt})")
