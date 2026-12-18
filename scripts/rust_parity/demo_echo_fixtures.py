"""Parity fixtures for the `heimdall-adapter-demo-echo` crate (card A1, ADR-0043), written by the
Python reference adapter `heimdall/adapters/demo_echo/` run on its own test kit (`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-demo-echo/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/demo_echo_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `DEMO_ECHO_PARITY_DIR` at DIR
to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a rerun
writes the same files.

What it writes:
- `inputs.json`: `EchoInput.model_json_schema()`, and raw job inputs with pydantic's verdict:
  `model_dump(mode="json")` when accepted, the errors' `loc` and `msg` when refused.
- `runs.json`: runs of the adapter on `FakeContext` (no delay) under made-up inputs, configs and a
  cancelled flag: results, progress calls, captures, rate tokens, hand-offs, and the summary or the
  error's class and message.
- `echo_lines.json`: `echo_lines(message, steps, prefix)` on made-up arguments.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import sys
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.demo_echo import ADAPTER
from heimdall.adapters.demo_echo.adapter import EchoInput
from heimdall.adapters.demo_echo.parse import echo_lines
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-demo-echo" / "tests" / "fixtures"

I64_MAX = 2**63 - 1
FAILS = ["RateLimited", "SourceUnavailable", "Timeout", "Blocked", "ParseError"]


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

# Values each field may be handed. Python ints beyond 64 bits are left out: the port reads ints as
# i64 (the crate's README lists it).
TEXTS = [
    "harbour fire",
    "x",
    "",
    " ",
    "\u00e9t\u00e9",
    "\U0001f525 fire",
    "a" * 1999,
    "a" * 2000,
    "a" * 2001,
    "\U0001f525" * 2000,
    "\U0001f525" * 2001,
    "line\nbreak",
    "\x00",
]
INTS = [
    0,
    1,
    2,
    3,
    49,
    50,
    51,
    -1,
    -50,
    100,
    I64_MAX,
    -I64_MAX - 1,
    3.0,
    3.5,
    -0.0,
    1e3,
    1e20,
    "3",
    " 3 ",
    "3.0",
    "3.5",
    "1_0",
    "_1",
    "abc",
    "",
    True,
    False,
    None,
    [],
    {},
    "0x10",
    "+5",
    "-2",
]
FLOATS = [
    0,
    0.0,
    -0.0,
    0.2,
    10,
    10.0,
    10.000001,
    -0.000001,
    5,
    1e-300,
    "0.5",
    " 1 ",
    "1e1",
    "1e2",
    "nan",
    "inf",
    "-inf",
    "NaN",
    "abc",
    "",
    "1_0",
    True,
    False,
    None,
    [],
    {},
    I64_MAX,
]
LITERALS = [
    *FAILS,
    None,
    "rateLimited",
    "RATELIMITED",
    "",
    "Unknown",
    "NotConfigured",
    "InvalidInput",
    "ChallengeRequired",
    1,
    0,
    True,
    False,
    [],
    {},
    " Timeout",
]
BOOLS = [
    True,
    False,
    0,
    1,
    2,
    -1,
    0.0,
    -0.0,
    1.0,
    1.5,
    0.5,
    2.0,
    2**63,  # beyond i64 as an integer: "a valid boolean"
    -(2.0**63),  # -2^63 as a float is not read as an integer either
    9.2e18,
    -1.0,
    1e300,
    1e-300,
    "true",
    "false",
    "True",
    "FALSE",
    "yes",
    "no",
    "on",
    "off",
    "y",
    "n",
    "t",
    "f",
    "1",
    "0",
    "",
    " true",
    "maybe",
    None,
    [],
    {},
]
FIELDS: dict[str, list[Any]] = {
    "message": [*TEXTS, 1, 1.5, True, None, [], {}, ["a"]],
    "steps": INTS,
    "delay_s": FLOATS,
    "fail_with": LITERALS,
    "fail_after_step": INTS,
    "hang": BOOLS,
    "ask_human": BOOLS,
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "message", 1, True, [["message", "x"]], {}]
    cases.append({"message": "harbour fire", "steps": 3, "delay_s": 0})
    cases.append({"message": "hi", "extra": "ignored", "steps": 2})
    # Each value of each field, alone on a valid input.
    for name, values in FIELDS.items():
        for value in values:
            base: dict[str, Any] = {"message": "hi"}
            base[name] = value
            cases.append(base)
    # The field missing (every field but message has a default).
    for name in FIELDS:
        cases.append({n: FIELDS[n][0] for n in FIELDS if n != name})
    # Random mixes, several fields wrong at once.
    for _ in range(300 * k):
        raw: dict[str, Any] = {}
        for name, values in FIELDS.items():
            if rng.random() < 0.8:
                raw[name] = rng.choice(values)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = EchoInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- runs ----------

CONFIGS: list[dict[str, Any] | None] = [
    None,
    {},
    {"prefix": "custom"},
    {"prefix": ""},
    {"prefix": "\u00e9cho \U0001f525"},
    {"prefix": 5},
    {"prefix": -12},
    {"prefix": True},
    {"prefix": False},
    {"prefix": None},
    {"prefix": 1.5},
    {"prefix": 1e16},
    {"prefix": 1e-5},
    {"prefix": 0.1},
    {"prefix": -0.0},
    {"prefix": 100.0},
    {"prefix": ["a", 1, None, True, 2.5]},
    {"prefix": {"k": "v", "n": [1, "it's"]}},
    {"prefix": 'it\'s "q"'},
    {"prefix": []},
    {"prefix": {}},
    {"other": "x"},
]


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(inp: dict[str, Any], config: dict[str, Any] | None = None, cancelled: bool = False) -> None:
        cases.append({"input": {"delay_s": 0, **inp}, "config": config, "cancelled": cancelled})

    add({"message": "hi", "steps": 2})
    add({"message": "harbour fire"})
    add({"message": "x", "steps": 1}, {"prefix": "custom"})
    add({"message": "hi", "steps": 5}, cancelled=True)
    add({"message": "hi", "steps": 3, "hang": True}, cancelled=True)
    add({"message": "hi", "steps": 2, "ask_human": True})
    add({"message": "hi", "steps": 2, "ask_human": True, "fail_with": "Blocked"})
    add({"message": "\U0001f525 \u00e9t\u00e9\n", "steps": 7})
    add({"message": "a" * 2000, "steps": 3})
    add({"message": "a", "steps": 50})
    for fail in FAILS:
        for after in (-3, 0, 1, 2, 3, 4):
            add({"message": "hi", "steps": 3, "fail_with": fail, "fail_after_step": after})
    add({"message": "hi", "steps": 3, "fail_with": "Timeout"}, cancelled=True)
    for config in CONFIGS:
        add({"message": "m", "steps": 2}, config)
    for _ in range(40 * k):
        inp: dict[str, Any] = {
            "message": rng.choice([*TEXTS[:7], "random " + str(rng.random())]) or "z",
            "steps": rng.randint(1, 50),
        }
        if rng.random() < 0.4:
            inp["fail_with"] = rng.choice(FAILS)
            inp["fail_after_step"] = rng.randint(-2, 52)
        if rng.random() < 0.2:
            inp["ask_human"] = True
        cancelled = rng.random() < 0.15
        if cancelled and rng.random() < 0.5:
            inp["hang"] = True
        add(inp, rng.choice(CONFIGS), cancelled)
    return cases


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    inp = EchoInput.model_validate(case["input"])
    ctx = FakeContext(ADAPTER, config=case["config"])
    if case["cancelled"]:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["captures"] = [
        {
            "data": c["data"].decode(),
            "sha256": c["sha256"],
            "mime": c.get("mime"),
            "origin": c.get("origin"),
            "original_name": c.get("original_name"),
        }
        for c in ctx.captures
    ]
    out["tokens"] = ctx.tokens
    out["handoffs"] = list(ctx.handoffs)
    return out


# ---------- echo_lines ----------


def lines_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for steps in (-5, -1, 0, 1, 2, 3, 50, 120):
        for message, prefix in (("harbour fire", "echo"), ("", ""), ("\U0001f525", "pr\u00e9fixe")):
            cases.append({"message": message, "steps": steps, "prefix": prefix})
    for _ in range(30 * k):
        cases.append(
            {"message": rng.choice(TEXTS[:6]), "steps": rng.randint(-3, 60), "prefix": rng.choice(TEXTS[:6])}
        )
    return [
        {**c, "texts": [r.model_dump(mode="json") for r in echo_lines(c["message"], c["steps"], c["prefix"])]}
        for c in cases
    ]


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": EchoInput.model_json_schema(), "cases": inputs}),
        "runs.json": dump(runs),
        "echo_lines.json": dump(lines_cases(rng, k)),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261218)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale demo_echo fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
