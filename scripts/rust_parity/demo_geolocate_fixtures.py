"""Parity fixtures for the `heimdall-adapter-demo-geolocate` crate (card A18, ADR-0043), written by
the Python reference adapter `heimdall/adapters/demo_geolocate/` run on its own test kit
(`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-demo-geolocate/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/demo_geolocate_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point
`DEMO_GEOLOCATE_PARITY_DIR` at DIR to run the Rust tests on them). Without it every value is made
up and the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `RoundInput.model_json_schema()`, and raw job inputs with pydantic's verdict
  (`model_dump(mode="json")` when accepted, the errors' `loc` and `msg` when refused).
- `scripts.json`: `parse_script(raw)` on made-up `script` configs: `default` for the built-in
  script, the rounds (`model_dump(mode="json")`), or the `InvalidInput` message. `nested` marks a
  refusal with an error inside a clue or a candidate, whose text the port doesn't reproduce (crate
  README).
- `fill.json`: `fill(value, subject=, last_evidence=)` on made-up tool inputs: the value or the
  `ParseError` message.
- `runs.json`: rounds on `FakeContext` under made-up scripts, trails, tool boxes and a cancelled
  flag: the investigation writes (`fake_geoint.calls`), results, and the summary or the error.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import sys
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from pydantic import BaseModel, ValidationError

from heimdall.adapters.demo_geolocate import ADAPTER
from heimdall.adapters.demo_geolocate.adapter import RoundInput
from heimdall.adapters.demo_geolocate.script import DEFAULT_SCRIPT, fill, parse_script
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError
from heimdall.geoint.types import GeointState, InvestigationView, StepView, ToolBox, ToolOffer

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-demo-geolocate" / "tests" / "fixtures"

INV = "01JF6Z0000000000000000000A"
SUBJECT = "a" * 64
AT = datetime(2026, 12, 19, 12, 0, tzinfo=UTC)
WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}
SQUARE = {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]}


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def plain(value: Any) -> Any:
    """`value` as JSON, models dumped as pydantic dumps them."""
    if isinstance(value, BaseModel):
        return value.model_dump(mode="json")
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items()}  # pyright: ignore[reportUnknownVariableType]
    if isinstance(value, list | tuple):
        return [plain(v) for v in value]  # pyright: ignore[reportUnknownVariableType]
    return value


# ---------- inputs ----------

IDS = [
    INV,
    "01ARZ3NDEKTSV4RRFFQ69G5FAV",
    "01arz3ndektsv4rrffq69g5fav",
    "01ARZ3NDEKTSV4RRFFQ69G5FA",
    "",
    "x" * 26,
    "01ARZ3NDEKTSV4RRFFQ69G5FAI",
    "01ARZ3NDEKTSV4RRFFQ69G5FAVV",
    INV + "\n",
    5,
    None,
    [],
    "ÀÀ" * 13,
]
ROUNDS = [
    1,
    2,
    3,
    0,
    -1,
    100,
    2**63 - 1,
    1.0,
    1.5,
    "2",
    " 3 ",
    "1_0",
    "abc",
    "",
    True,
    False,
    None,
    [],
    {},
    1e3,
    1e20,
    "0x1",
    float("inf"),
]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [
        None,
        5,
        "x",
        [],
        {},
        {"investigation_id": INV},
        {"round": 1},
        {"investigation_id": INV, "round": 1, "extra": True},
    ]
    for i in IDS:
        cases.append({"investigation_id": i, "round": 1})
    for r in ROUNDS:
        if (isinstance(r, float) and r != r) or r == float("inf"):
            continue
        cases.append({"investigation_id": INV, "round": r})
    for _ in range(40 * k):
        case: dict[str, Any] = {}
        if rng.random() < 0.9:
            case["investigation_id"] = rng.choice(IDS)
        if rng.random() < 0.9:
            r = rng.choice(ROUNDS)
            if not (isinstance(r, float) and r == float("inf")):
                case["round"] = r
        cases.append(case)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = RoundInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- scripts ----------

CLUES_OK: list[Any] = [
    {"type": "text", "summary": "a street name"},
    {"type": "other"},
    {"type": "script", "value": {"text": "Ulica Długa"}, "confidence": 0.9, "bbox": [0.1, 0.1, 0.5, 0.5]},
    {"type": "driving_side", "constraints": [{"kind": "driving_side", "value": "left"}], "confidence": 1},
    {
        "type": "language",
        "constraints": [{"kind": "country_in", "value": ["pl", "DE"]}],
        "skill": "polish-signs@1.0.0",
        "evidence_sha256": "c" * 64,
    },
    {"type": "vegetation", "constraints": [{"kind": "lat_band", "value": [40, 60]}], "confidence": "0.25"},
]
CLUES_BAD: list[Any] = [
    {"type": "zzz"},
    {"summary": 5},
    {"type": "text", "confidence": 2},
    {"type": "text", "extra": 1},
    "not a clue",
    7,
    None,
    {"type": "text", "constraints": [{"kind": "nope"}]},
    {"type": "text", "bbox": [0.5, 0.5, 0.1, 0.1]},
    {"type": "text", "summary": "s" * 501},
]
CANDIDATES_OK: list[Any] = [
    {"geom": WARSAW, "radius_m": 500, "supports": ["$clues"]},
    {"geom": WARSAW},
    {"geom": SQUARE, "label": "a square", "confidence": 0.1, "reasoning": "why"},
    {"geom": WARSAW, "supports": ["$clues", "clue-9"], "contradicts": ["clue-1"]},
    {"geom": WARSAW, "supports": [], "radius_m": "250.5"},
    {"geom": {"type": "Point", "coordinates": [-0.1276, 51.5072]}, "supports": ["$clues"], "label": "London"},
]
CANDIDATES_BAD: list[Any] = [
    {"geom": {"type": "Point", "coordinates": [1]}},
    {"radius_m": 5},
    {"geom": WARSAW, "radius_m": 0},
    {"geom": WARSAW, "what": 1},
    "here",
    {"geom": {"type": "Line"}},
]
TOOLS_OK: list[Any] = [
    {"tool": "media_crop", "input": {"image_sha256": "$last_evidence", "of": ["$subject"]}},
    {"tool": "media_metadata", "input": {"media_sha256": "$subject"}, "reason": "demo: read metadata"},
    {"tool": "geo_overpass", "input": {"q": {"deep": ["$subject", 1, None, True, 2.5]}}},
    {"tool": "x", "input": {"$subject": "k", "n": "$subjects"}},
    {"tool": "web_search"},
    {"tool": "t" * 80, "reason": "r" * 1000},
    {"tool": "geo_suncalc", "input": {"at": "$last_evidence", "deep": [{"x": ["$last_evidence"]}]}},
]
TOOLS_BAD: list[Any] = [
    {"tool": ""},
    {"tool": "a" * 81},
    {"tool": "t", "input": [1]},
    {"tool": "t", "input": "x"},
    {"tool": "t", "input": None},
    {"tool": "t", "reason": 5},
    {"tool": "t", "reason": None},
    {"tool": "t", "zz": 1},
    {},
    7,
    "media_crop",
    {"tool": 5},
    {"tool": None, "zz": 2, "reason": []},
    {"tool": "t", "reason": "r" * 1001},
    {"tool": "\U0001f525" * 81},
]
NOTES = [
    "",
    "Demo round: look.",
    "a" * 2000,
    "a" * 2001,
    "\U0001f525" * 2000,
    "\U0001f525" * 2001,
    5,
    None,
    ["a"],
    True,
    {"x": 1},
    1.5,
    "é\n\t",
]
TEXTS = [None, "the script is done", "", 3, [], True, "é", "x" * 80, {"k": "v"}, 0.5]
TOKENS = [
    0,
    1200,
    -1,
    1.0,
    1.5,
    "12",
    " 12 ",
    "1_000",
    "abc",
    True,
    False,
    None,
    [],
    1e20,
    "1e3",
    2**63 - 1,
    -0.0,
    "-0",
    float("nan"),
    float("inf"),
    9.5e18,
    {},
    "0x10",
]
WAITS = [
    0,
    0.0,
    600,
    600.5,
    -1,
    "0.5",
    "abc",
    None,
    True,
    False,
    float("nan"),
    float("inf"),
    float("-inf"),
    [],
    -0.0,
    "1e2",
    "600.0001",
    599.9999,
    "",
    {"a": 1},
    "nan",
    "inf",
    " 5 ",
]


def round_case(rng: random.Random, good: float) -> Any:
    if rng.random() < 0.03:
        return rng.choice([5, "round", None, [], 2.5])
    r: dict[str, Any] = {}
    p = 0.35
    if rng.random() < p:
        r["note"] = rng.choice(NOTES) if rng.random() > good else rng.choice(["", "a note", "é" * 30])
    for key, ok, bad in (
        ("clues", CLUES_OK, CLUES_BAD),
        ("candidates", CANDIDATES_OK, CANDIDATES_BAD),
        ("tools", TOOLS_OK, TOOLS_BAD),
    ):
        if rng.random() < p:
            if rng.random() > good and rng.random() < 0.15:
                r[key] = rng.choice([5, "x", {}, None, True])
            else:
                r[key] = [
                    rng.choice(bad) if rng.random() > good else rng.choice(ok)
                    for _ in range(rng.randint(0, 3))
                ]
    if rng.random() < p:
        r["done"] = rng.choice(TEXTS) if rng.random() > good else rng.choice([None, "done"])
    if rng.random() < p:
        r["input_tokens"] = rng.choice(TOKENS) if rng.random() > good else rng.choice([0, 10, 1200])
    if rng.random() < p * 0.5:
        r["fail"] = (
            rng.choice(TEXTS) if rng.random() > good else rng.choice([None, "the model gave no answer"])
        )
    if rng.random() < p * 0.5:
        r["wait_s"] = rng.choice(WAITS) if rng.random() > good else 0
    if rng.random() < 0.05:
        r[rng.choice(["surprise", "Note", "clue", "x" * 60])] = rng.choice([1, "v", None, [1, 2]])
    return r


def script_text(rounds: Any) -> str:
    return json.dumps(rounds, ensure_ascii=False)


RAW_SCRIPTS: list[Any] = [
    None,
    "",
    [],
    "[]",
    "  ",
    "not json",
    '{"note": "a"}',
    '[{"surprise": 1}]',
    '[{"wait_s": -1}]',
    "[1,",
    '[{"note": "a"}] x',
    "nul",
    "NaN",
    "[NaN]",
    '[{"input_tokens": Infinity}]',
    {},
    0,
    False,
    True,
    1.5,
    "0",
    [{"note": "a"}],
    [5],
    {"note": "a"},
    '[{"note": "a", "note": 5}]',
    "\ufeff[]",
    "[" + "1" * 5000 + "]",
    '[{"input_tokens": ' + "1" * 4301 + "}]",
    '[{"input_tokens": ' + "9" * 4300 + "}]",
    '[{"note": "\\u00e9"}]',
    "[{}]\n",
    '[{"wait_s": 1e400}]',
    "[{'note': 'a'}]",
    "[{}, {}, {}]",
    "\n[{}]\t",
]


def script_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = list(RAW_SCRIPTS)
    for good in (1.0, 0.8, 0.5):
        for _ in range(60 * k):
            rounds = [round_case(rng, good) for _ in range(rng.randint(1, 3))]
            if rng.random() < 0.1:
                cases.append(rounds)  # not a string: validated as it is
            else:
                cases.append(script_text(rounds))
    return cases


def big_int_inside(raw: Any) -> bool:
    """A Python int beyond i64 the script would hold (the port reads ints as i64: README)."""
    text = raw if isinstance(raw, str) else json.dumps(raw)
    try:
        value = json.loads(text)
    except (ValueError, RecursionError):
        return False

    def walk(v: Any) -> bool:
        if isinstance(v, bool):
            return False
        if isinstance(v, int):
            return not -(2**63) <= v < 2**63
        if isinstance(v, dict):
            return any(walk(x) for x in v.values())  # pyright: ignore[reportUnknownVariableType, reportUnknownArgumentType]
        if isinstance(v, list):
            return any(walk(x) for x in v)  # pyright: ignore[reportUnknownVariableType]
        return False

    return walk(value)


def script_verdict(raw: Any) -> dict[str, Any] | None:
    if big_int_inside(raw):
        return None
    try:
        rounds = parse_script(raw)
    except AdapterError as e:
        nested = False
        cause = e.__cause__
        if isinstance(cause, ValidationError):
            nested = any(
                len(err["loc"]) > 3 and err["loc"][1] in ("clues", "candidates") for err in cause.errors()
            )
        return {
            "raw": raw,
            "default": False,
            "rounds": None,
            "error": {"class": type(e).__name__, "message": str(e)},
            "nested": nested,
        }
    if rounds is DEFAULT_SCRIPT:
        return {"raw": raw, "default": True, "rounds": None, "error": None, "nested": False}
    try:
        dumped = dump([r.model_dump(mode="json") for r in rounds])
    except ValueError:  # NaN in a value: not JSON
        return None
    return {"raw": raw, "default": False, "rounds": json.loads(dumped), "error": None, "nested": False}


# ---------- fill ----------

FILL_LEAVES: list[Any] = [
    "$subject",
    "$last_evidence",
    "$clues",
    "subject",
    "$subject ",
    "$SUBJECT",
    1,
    2.5,
    None,
    True,
    "",
    "x",
]


def fill_value(rng: random.Random, depth: int = 0) -> Any:
    roll = rng.random()
    if depth < 3 and roll < 0.3:
        return {
            rng.choice(["a", "b", "$subject", "c"]): fill_value(rng, depth + 1)
            for _ in range(rng.randint(0, 3))
        }
    if depth < 3 and roll < 0.5:
        return [fill_value(rng, depth + 1) for _ in range(rng.randint(0, 3))]
    return rng.choice(FILL_LEAVES)


def fill_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for _ in range(80 * k):
        value = fill_value(rng)
        last = rng.choice([None, "b" * 64, "e"])
        try:
            out.append(
                {
                    "value": value,
                    "last_evidence": last,
                    "ok": fill(value, subject=SUBJECT, last_evidence=last),
                    "error": None,
                }
            )
        except AdapterError as e:
            out.append(
                {
                    "value": value,
                    "last_evidence": last,
                    "ok": None,
                    "error": {"class": type(e).__name__, "message": str(e)},
                }
            )
    return out


# ---------- runs ----------

TOOLS_ON_OFFER = ["media_crop", "media_metadata", "geo_overpass", "web_search"]
STATUSES = ["succeeded", "failed", "cancelled", "refused"]


def state(steps: list[StepView]) -> GeointState:
    inv = InvestigationView(
        id=INV,
        case_id="case",
        subject_sha256=SUBJECT,
        subject_kind="image",
        title="t",
        status="running",
        mode="autopilot",
        budget={},
        used={},
        skills=[],
        created_at=AT,
        updated_at=AT,
    )
    return GeointState(investigation=inv, clues=[], candidates=[], steps=steps, steps_total=len(steps))


def toolbox(tools: list[str]) -> ToolBox:
    return ToolBox(
        round=1,
        mode="autopilot",
        tools=[ToolOffer(tool=t, title=t, approval="auto", input_schema={}) for t in tools],
        outside_tools="ask",
        rounds_left=7,
        tool_calls_left=30,
        input_tokens_left=400_000,
    )


def step(seq: int, kind: str, payload: dict[str, Any]) -> dict[str, Any]:
    return StepView(
        id=seq,
        investigation_id=INV,
        seq=seq,
        kind=kind,
        payload=payload,  # type: ignore[arg-type]
        run_id=None,
        job_id=None,
        ts=AT,
    ).model_dump(mode="json")


def random_steps(rng: random.Random) -> list[dict[str, Any]]:
    steps: list[dict[str, Any]] = []
    for seq in range(1, rng.randint(0, 6) + 1):
        if rng.random() < 0.2:
            steps.append(step(seq, rng.choice(["triage", "round", "note"]), {"n": seq, "note": "x"}))
            continue
        r = rng.randint(0, 3)
        evidence = [
            {"sha256": rng.choice("bcdef") * 64, "mime": "image/png", "size": rng.randint(1, 99)}
            for _ in range(rng.choice([0, 0, 1, 2]))
        ]
        steps.append(
            step(
                seq,
                "tool_result",
                {
                    "call_id": f"{r}.{seq}",
                    "round": r,
                    "tool": rng.choice(TOOLS_ON_OFFER),
                    "input": {},
                    "status": rng.choice(STATUSES),
                    "evidence": evidence,
                },
            )
        )
    return steps


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        config: dict[str, Any] | None,
        steps: list[dict[str, Any]],
        tools: list[str],
        round_: int,
        cancelled: bool = False,
    ) -> None:
        cases.append(
            {"config": config, "steps": steps, "tools": tools, "round": round_, "cancelled": cancelled}
        )

    prev = [
        step(
            1,
            "tool_result",
            {
                "call_id": "1.1",
                "round": 1,
                "tool": "media_crop",
                "input": {},
                "status": "succeeded",
                "evidence": [],
            },
        )
    ]
    for r in (1, 2, 3):
        add(None, prev if r == 2 else [], ["media_crop", "media_metadata"], r)
    add({"script": ""}, [], [], 1, True)
    add({"script": "[]"}, [], [], 1)
    add({"script": "not json"}, [], [], 1)
    add({"script": '[{"note": "about to fail", "fail": "the model gave no answer"}]'}, [], [], 1)
    add({"script": '[{"wait_s": 30, "done": "never said"}]'}, [], [], 1, True)
    add({"script": '[{"done": "x", "tools": [{"tool": "t"}]}]'}, [], [], 1)
    add({"script": '[{"note": "an empty fail fails nothing", "fail": "", "done": ""}]'}, [], [], 1)
    for _ in range(160 * k):
        rounds = [round_case(rng, 0.97) for _ in range(rng.randint(1, 3))]
        for r in rounds:
            if isinstance(r, dict) and r.get("wait_s") not in (0, None):  # pyright: ignore[reportUnknownMemberType]
                r["wait_s"] = 0.001  # a real wait would only slow the generator down
        config: dict[str, Any] | None = rng.choice(
            [{"script": script_text(rounds)}] * 6 + [None, {"script": ""}]
        )
        add(
            config,
            random_steps(rng),
            rng.sample(TOOLS_ON_OFFER, rng.randint(0, 4)),
            rng.randint(1, 4),
            rng.random() < 0.12,
        )
    return cases


async def run_one(case: dict[str, Any]) -> dict[str, Any] | None:
    if case["config"] is not None and big_int_inside(case["config"].get("script", "")):
        return None
    steps = [StepView.model_validate(s) for s in case["steps"]]
    ctx = FakeContext(
        ADAPTER, geoint_state=state(steps), toolbox=toolbox(case["tools"]), config=case["config"]
    )
    if case["cancelled"]:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, RoundInput(investigation_id=INV, round=case["round"]))  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    out["calls"] = [[name, inv, plain(args)] for name, inv, args in ctx.fake_geoint.calls]
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    try:
        dump(out)
    except ValueError:  # NaN in a value: not JSON
        return None
    return out


def dumpable(data: Any) -> bool:
    try:
        dump(data)
    except ValueError:  # NaN in a raw value that isn't a string: not JSON
        return False
    return True


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    scripts = [
        v for v in (script_verdict(raw) for raw in script_cases(rng, k)) if v is not None and dumpable(v)
    ]
    runs = [r for r in (asyncio.run(run_one(case)) for case in run_cases(rng, k)) if r is not None]
    return {
        "inputs.json": dump({"schema": RoundInput.model_json_schema(), "cases": inputs}),
        "scripts.json": dump(
            {"default": [r.model_dump(mode="json") for r in DEFAULT_SCRIPT], "cases": scripts}
        ),
        "fill.json": dump({"subject": SUBJECT, "cases": fill_cases(rng, k)}),
        "runs.json": dump({"investigation": state([]).model_dump(mode="json"), "runs": runs}),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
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
            sys.stderr.write(f"stale demo_geolocate fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
