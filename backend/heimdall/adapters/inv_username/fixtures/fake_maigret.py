# ruff: noqa: T201  (a CLI stand-in: printing is its job)
"""A stand-in for Maigret in contract tests: same CLI shape, scripted by the identifier searched.

    alice_example → the alice_example report (GitHub, Gist, Launchpad, VK and a "similar" match)
    alice-dev     → the alice-dev report (codeberg.org, naming alice3)
    offline       → every site check fails through the proxy, no hits
    crash         → exit 2 with the proxy URL in stderr
    noreport      → exit 0 without a report
    garbled       → site lines in a format the adapter doesn't know, no hits
    bob_example   → one hit naming crash, noreport, a+b and a_b (a_b has a hit of its own)
    hang          → one line, then sleeps
    anything else → no hits

Every call appends its argv, environment and working directory to ../maigret-calls.jsonl.
"""

from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path

FIXTURES = Path(__file__).parent
SITES = ["GitHub", "GitHubGist", "Launchpad", "VK", "Reddit", "Twitter"]


def main(argv: list[str]) -> int:
    if argv == ["--version"]:
        print("maigret 0.6.6\nSocid-extractor:  0.1.1\nAiohttp:  3.14.5")
        return 0
    cwd = Path.cwd()
    with (cwd.parent / "maigret-calls.jsonl").open("a") as fh:
        fh.write(json.dumps({"argv": argv, "env": dict(os.environ), "cwd": str(cwd)}) + "\n")
    line = (cwd / argv[argv.index("--input-file") + 1]).read_text().strip()
    id_type, _, value = line.partition(":")
    out = cwd / argv[argv.index("--folderoutput") + 1]
    print(f"[-] Starting a search on top {len(SITES)} sites from the Maigret database...")
    print(f"[*] Checking {id_type} {value} on:")
    if value == "crash":
        proxy = argv[argv.index("--proxy") + 1] if "--proxy" in argv else "none"
        print(f"Traceback: cannot connect to proxy {proxy}", file=sys.stderr)
        return 2
    if value == "hang":
        sys.stdout.flush()
        time.sleep(60)
        return 0
    if value == "noreport":
        return 0
    fixture = FIXTURES / f"2026-10-12_maigret_{value}.json"
    report = json.loads(fixture.read_text()) if fixture.exists() else {}
    for site in SITES:
        if value == "garbled":
            print(f"{site} -> checked")
        elif site in report:
            print(f"\x1b[1K\r[+] {site}: {report[site]['url_user']}")
            print(" ├─fullname: Alice Example")
        elif value == "offline":
            print(
                f"[?] {site}: Unexpected error: Cannot connect to host via {argv[argv.index('--proxy') + 1]}"
            )
        else:
            print(f"[-] {site}: Not found!")
    out.mkdir(parents=True, exist_ok=True)
    (out / f"report_{value.replace('/', '_')}_simple.json").write_text(json.dumps(report))
    print(f"[-] JSON simple report for {value} saved in {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
