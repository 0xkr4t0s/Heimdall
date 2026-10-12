# ruff: noqa: T201  (a CLI stand-in: printing is its job)
"""A stand-in for Sherlock in contract tests: same CLI shape, scripted by the username.

    alice_example, alice-dev → the recorded-shape CSV reports
    anything else            → every site "Available"
    --fail (first argument)  → exit 1 without a report

Every call appends its argv and environment to ../sherlock-calls.jsonl.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

FIXTURES = Path(__file__).parent


def main(argv: list[str]) -> int:
    if "--version" in argv:
        print("Sherlock v0.16.2")
        return 0
    cwd = Path.cwd()
    with (cwd.parent / "sherlock-calls.jsonl").open("a") as fh:
        fh.write(json.dumps({"argv": argv, "env": dict(os.environ), "cwd": str(cwd)}) + "\n")
    if argv[0] == "--fail":
        print("ERROR:  Problem while attempting to access data file", file=sys.stderr)
        return 1
    username = argv[-1]
    out = cwd / argv[argv.index("--folderoutput") + 1]
    fixture = FIXTURES / f"2026-10-12_sherlock_{username}.csv"
    text = (
        fixture.read_text()
        if fixture.exists()
        else "username,name,url_main,url_user,exists,http_status,response_time_s\n"
        f"{username},GitHub,https://www.github.com/,https://www.github.com/{username},Available,404,0.2\n"
    )
    for row in text.splitlines()[1:]:
        cells = row.split(",")
        print(f"[+] {cells[1]}: {cells[3]}" if cells[4] == "Claimed" else f"[-] {cells[1]}: Not Found!")
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{username}.csv").write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
