# ruff: noqa: T201  (a CLI stand-in: printing is its job)
"""A stand-in for yt-dlp in parity runs, scripted by `runs_scenarios.json` beside it.

The URL's last path segment names the scenario: the lines it prints on stdout and stderr, the files
it writes into the `-P` directory and its exit code. `--version` prints 2026.08.19. Like
`fake_ytdlp.py` it records its argv to <-P dir>/../ytdlp-call.json.

`scripts/rust_parity/media_ingest_fixtures.py` writes the scenarios and runs the Python adapter on
them; `tests/parity.rs` runs the Rust adapter on the same ones.
"""

from __future__ import annotations

import base64
import json
import os
import sys
from pathlib import Path

SCENARIOS = Path(os.environ.get("MEDIA_INGEST_SCENARIOS") or Path(__file__).with_name("runs_scenarios.json"))


def content(spec: dict[str, str]) -> bytes:
    """`{"b64"}`, `{"fixture"}` (a file beside this script) or `{"info", "patch"}` (a recorded info
    JSON with keys deleted and set, written by `json.dumps`)."""
    if "b64" in spec:
        return base64.b64decode(spec["b64"])
    if "fixture" in spec:
        return Path(__file__).with_name(spec["fixture"]).read_bytes()
    info = json.loads(Path(__file__).with_name(f"2026-10-03_{spec['info']}_info.json").read_text())
    patch = json.loads(spec["patch"])
    for k in patch["del"]:
        info.pop(k, None)
    info.update(patch["set"])
    return json.dumps(info).encode()


def main(argv: list[str]) -> int:
    if argv == ["--version"]:
        print("2026.08.19")
        return 0
    workdir = Path(argv[argv.index("-P") + 1])
    url = argv[-1]
    (workdir.parent / "ytdlp-call.json").write_text(json.dumps({"argv": argv, "pid": os.getpid()}))
    name = url.rstrip("/").rsplit("/", 1)[-1]
    scenario = json.loads(SCENARIOS.read_text())[name]
    for line in scenario["stdout"]:
        sys.stdout.write(line + "\n")
    sys.stdout.flush()
    sys.stderr.write(scenario["stderr"])
    sys.stderr.flush()
    for fname, spec in scenario["files"].items():
        (workdir / fname).write_bytes(content(spec))
    return int(scenario["exit"])


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
