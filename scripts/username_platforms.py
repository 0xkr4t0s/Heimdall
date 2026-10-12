#!/usr/bin/env python3
"""Regenerate inv_username's platforms.json: Sherlock site name → Maigret site name (INV-001).

Both tools name most platforms the same way, but not all ("Hugging Face" / "HuggingFace"), and a
UserAccount's strong ID is (platform, username), so a hit both tools report must carry one name.
Run it after bumping either tool (deploy/images/tools/), with the two bundled site databases:

    python3 scripts/username_platforms.py <maigret>/resources/data.json <sherlock>/resources/data.json

A Sherlock site maps to the Maigret site of the same name (ignoring case), else to the Maigret site
with the same profile URL template. Sites only Sherlock knows keep their own name.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "backend/heimdall/adapters/inv_username/platforms.json"


def _template(url: str) -> str:
    url = url.lower().replace("http://", "https://").replace("://www.", "://").rstrip("/")
    return url.replace("{username}", "{}")


def main(maigret_db: str, sherlock_db: str) -> int:
    maigret = json.loads(Path(maigret_db).read_text())["sites"]
    sherlock = {k: v for k, v in json.loads(Path(sherlock_db).read_text()).items() if not k.startswith("$")}
    by_name = {name.lower(): name for name in maigret}
    by_url: dict[str, str] = {}
    for name in sorted(maigret):
        if "url" in maigret[name]:
            by_url.setdefault(_template(maigret[name]["url"]), name)
    aliases: dict[str, str] = {}
    for name, site in sorted(sherlock.items()):
        target = by_name.get(name.lower()) or by_url.get(_template(site.get("url", "")))
        if target is not None and target != name:
            aliases[name] = target
    OUT.write_text(json.dumps(aliases, indent=2, ensure_ascii=False, sort_keys=True) + "\n")
    print(f"{len(aliases)} aliases written to {OUT}")  # noqa: T201
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)  # noqa: T201
        sys.exit(2)
    sys.exit(main(sys.argv[1], sys.argv[2]))
