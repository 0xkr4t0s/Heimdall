#!/usr/bin/env python3
"""Writes deploy/seccomp/chromium.json (ADR-0012): Docker's default seccomp profile plus the
namespace syscalls Chromium's sandbox needs (clone with namespace flags, unshare, setns).

Everything else stays as in Docker's default. Re-run after a Docker Engine upgrade:
    scripts/gen_chromium_seccomp.py docker-v29.5.2
"""

from __future__ import annotations

import json
import sys
import urllib.request
from pathlib import Path

SOURCE = "https://raw.githubusercontent.com/moby/moby/{ref}/vendor/github.com/moby/profiles/seccomp/default.json"
OUT = Path(__file__).resolve().parents[1] / "deploy" / "seccomp" / "chromium.json"


def main(ref: str) -> None:
    with urllib.request.urlopen(SOURCE.format(ref=ref), timeout=30) as response:  # noqa: S310 - fixed https URL
        profile = json.load(response)
    profile["syscalls"].append(
        {
            "names": ["clone", "unshare", "setns"],
            "action": "SCMP_ACT_ALLOW",
            "comment": f"Chromium's namespace sandbox (ADR-0012); base profile: moby {ref}",
        }
    )
    OUT.write_text(json.dumps(profile, indent=2) + "\n")
    print(f"wrote {OUT.relative_to(Path.cwd()) if OUT.is_relative_to(Path.cwd()) else OUT}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "docker-v29.5.2")
