# ruff: noqa: T201  (a CLI stand-in: printing is its job)
"""A scripted stand-in for Maigret and Sherlock in the parity runs (card A17). The first argument is
the tool's name; the scenario file (`INV_USERNAME_SCENARIOS`, baked into the wrapper) says what it
does for each identifier:

    {"<scenario>": {"version": [lines, exit], "maigret": {"<value>": step}, "sherlock": {...}}}
    step = {"stdout": [lines], "stderr": text, "exit": n, "report": base64 or null,
            "report_name": name or null, "sleep": seconds}

The scenario name comes from `INV_USERNAME_SCENARIO`. Maigret's identifier is the value of the
`--input-file` line (after the first colon); Sherlock's is the last argument. An identifier with no
step prints nothing and writes `{}` as its report. Every call appends its argv, its working directory's
name, the input file's text and the proxy variables to `../<tool>-calls.jsonl`.
"""

from __future__ import annotations

import base64
import json
import os
import sys
import time
from pathlib import Path


def main(tool: str, argv: list[str]) -> int:
    scenario = json.loads(Path(os.environ["INV_USERNAME_SCENARIOS"]).read_text())[os.environ["INV_USERNAME_SCENARIO"]]
    if argv == ["--version"]:
        lines, code = scenario["version"][tool]
        for line in lines:
            print(line)
        return code
    cwd = Path.cwd()
    ids = None
    if tool == "maigret":
        ids = (cwd / argv[argv.index("--input-file") + 1]).read_text()
        value = ids.rstrip("\n").partition(":")[2]
        name = f"report_{value}_simple.json"
    else:
        value = argv[-1]
        name = f"{value}.csv"
    with (cwd.parent / f"{tool}-calls.jsonl").open("a") as fh:
        env = {k: os.environ.get(k) for k in ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "HOME", "LANG")}
        secret = sorted(k for k in os.environ if k.startswith(("HEIMDALL_", "CARGO")))
        fh.write(json.dumps({"argv": argv, "cwd": cwd.name, "ids": ids, "env": env, "leaked": secret}) + "\n")
    step = scenario[tool].get(value, {"stdout": [], "stderr": "", "exit": 0, "report": "e30=", "sleep": 0})
    for line in step["stdout"]:
        print(line)
    sys.stdout.flush()
    if step["stderr"]:
        sys.stderr.write(step["stderr"])
    if step.get("sleep"):
        time.sleep(step["sleep"])
    if step["report"] is not None:
        out = cwd / argv[argv.index("--folderoutput") + 1]
        out.mkdir(parents=True, exist_ok=True)
        (out / (step.get("report_name") or name)).write_bytes(base64.b64decode(step["report"]))
    return step["exit"]


if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2:]))
