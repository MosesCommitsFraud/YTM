"""Sets the app's version in Cargo.toml and Cargo.lock: python3 set_version.py 2.1.0"""

import re
import sys
from pathlib import Path

version = sys.argv[1].removeprefix("v")
if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", version):
    sys.exit(f"not a version: {version}")

root = Path(__file__).resolve().parents[2]

manifest = root / "Cargo.toml"
text = manifest.read_text(encoding="utf-8")
# The first `version = ` is the one in [package].
text, count = re.subn(r'(?m)^version = "[^"]*"', f'version = "{version}"', text, count=1)
if count != 1:
    sys.exit("no version in Cargo.toml")
manifest.write_text(text, encoding="utf-8", newline="\n")

lock = root / "Cargo.lock"
text = lock.read_text(encoding="utf-8")
text, count = re.subn(r'(\[\[package\]\]\nname = "ytm"\nversion = )"[^"]*"', rf'\1"{version}"', text, count=1)
if count != 1:
    sys.exit("no ytm entry in Cargo.lock")
lock.write_text(text, encoding="utf-8", newline="\n")

print(f"version {version}")
