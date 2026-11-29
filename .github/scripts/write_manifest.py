"""Joins the platform entries into latest.json, the file the in-app updater reads.

    python3 write_manifest.py --version 2.0.0 --notes notes.md --parts parts --out latest.json
"""

import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--version", required=True)
parser.add_argument("--notes", required=True, type=Path)
parser.add_argument("--parts", required=True, type=Path)
parser.add_argument("--out", required=True, type=Path)
args = parser.parse_args()

platforms = {}
for part in sorted(args.parts.glob("*.platform.json")):
    platforms.update(json.loads(part.read_text(encoding="utf-8")))
if not platforms:
    sys.exit("no platform built, so there is nothing to update to")

manifest = {
    "version": args.version,
    "notes": args.notes.read_text(encoding="utf-8").strip(),
    "pub_date": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
    "platforms": platforms,
}
args.out.write_text(json.dumps(manifest, indent=2, ensure_ascii=False), encoding="utf-8")
print("platforms:", ", ".join(sorted(platforms)))
