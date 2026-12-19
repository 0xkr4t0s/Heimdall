"""Parity fixtures for the `heimdall-adapter-ai-summary` crate (card A20, ADR-0043), written by the
Python reference adapter `heimdall/adapters/ai_summary/` run on its own test kit (`FakeContext`,
`FakeLlm`).

The Rust tests in `adapters/heimdall-adapter-ai-summary/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/ai_summary_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic). The random case
findings come from `adapter_sdk_fixtures.py` beside this file.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `AI_SUMMARY_PARITY_DIR` at DIR
to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a rerun
writes the same files.

What it writes:
- `drafts.json`: `SummaryDraft.model_json_schema()`, and model outputs (JSON texts) with pydantic's
  verdict: `model_dump()` when `model_validate_json` accepts it, null when it raises.
- `runs.json`: runs of the adapter on `FakeContext` over the harbour fixture and random case
  findings, random model replies, configs, model limits, focuses and a cancelled flag: the summary or
  the error (an `AdapterError`'s class and message, or `crash` with `<Type>: <message>` for any
  other exception), results, progress calls, case reads, model calls and log lines.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import sys
from pathlib import Path
from typing import Any

from adapter_sdk_fixtures import WORDS, findings, text
from pydantic import ValidationError

from heimdall.adapters.ai_summary import ADAPTER
from heimdall.adapters.ai_summary.adapter import SummaryDraft
from heimdall.adapters.base import CaseFindings
from heimdall.adapters.case_kit import CaseInput
from heimdall.adapters.testing import FakeContext, FakeLlm
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-ai-summary"
OUT = CRATE / "tests" / "fixtures"
HARBOUR = CRATE / "tests" / "fixtures" / "2026-10-12_harbour_case.findings.json"
HARBOUR_REPLY = CRATE / "tests" / "fixtures" / "2026-10-12_harbour_case.reply.json"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- model outputs ----------

REFS = [
    "F1",
    "F2",
    "f3",
    " [F4] ",
    "F5",
    "F6",
    "F7",
    "F8",
    "F12",
    "N1",
    "n2",
    "[N3]",
    "P1",
    "X1",
    "F99",
    "F1",
    "F" + "1" * 30,
    "",
    " ",
    "F1\n",
    "ß",
    "F02",
    "E1",
    "N1 ",
]
LONG = ["a" * 1999 + " ", " " + "b" * 2001, "😀" * 2100, "x" * 250]


def point_text(rng: random.Random) -> str:
    r = rng.random()
    if r < 0.05:
        return rng.choice(LONG)
    if r < 0.12:
        return rng.choice(["", " ", "\n\t", "\u3000"])
    return text(rng, 10)


def draft_point(rng: random.Random) -> dict[str, Any]:
    return {"text": point_text(rng), "facts": [rng.choice(REFS) for _ in range(rng.randint(0, 6))]}


def draft(rng: random.Random) -> dict[str, Any]:
    return {
        "sections": [
            {
                "title": rng.choice(["Ownership", "", "  ", text(rng, 3), "T" * 250, " Who\nowns "]),
                "points": [draft_point(rng) for _ in range(rng.randint(0, 5))],
            }
            for _ in range(rng.randint(0, 4))
        ],
        "open_questions": [draft_point(rng) for _ in range(rng.randint(0, 4))],
    }


def mangle(rng: random.Random, value: Any) -> Any:
    """A model output with one thing wrong (or right) somewhere."""
    choices: list[Any] = [None, 1, 1.5, True, "x", [], {}, ["a"], [["F1"]], {"text": "t", "facts": []}]
    if isinstance(value, dict) and value and rng.random() < 0.8:
        key = rng.choice(list(value))
        out = dict(value)
        r = rng.random()
        if r < 0.3:
            del out[key]
        elif r < 0.5:
            out[key] = rng.choice(choices)
        else:
            out[key] = mangle(rng, value[key])
        if rng.random() < 0.2:
            out["extra"] = rng.choice(choices)
        return out
    if isinstance(value, list) and value and rng.random() < 0.8:
        i = rng.randrange(len(value))
        out = list(value)
        out[i] = mangle(rng, value[i]) if rng.random() < 0.6 else rng.choice(choices)
        return out
    if isinstance(value, dict) and rng.random() < 0.5:
        return list(value.values())  # a model given as an array
    return rng.choice(choices)


def draft_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    texts = [
        "null",
        "[]",
        "{}",
        '"x"',
        "1",
        '{"sections": [], "open_questions": []}',
        '{"sections": [], "open_questions": [], "sections": null}',
        '{"sections": [{"title": "t", "points": [["text", ["F1"]]]}], "open_questions": []}',
        '{"sections": [], "open_questions": [{"text": "q", "facts": ["F1", 1]}]}',
        HARBOUR_REPLY.read_text(),
    ]
    for _ in range(150 * k):
        d = draft(rng)
        texts.append(json.dumps(mangle(rng, d) if rng.random() < 0.7 else d, ensure_ascii=rng.random() < 0.5))
    cases = []
    for t in texts:
        try:
            ok: Any = SummaryDraft.model_validate_json(t).model_dump()
        except ValidationError:
            ok = None
        cases.append({"text": t, "ok": ok})
    return cases


# ---------- runs ----------

DEFAULT = dict(ADAPTER.meta.config)
CONFIGS: list[dict[str, Any] | None] = [
    None,
    {**DEFAULT, "prompt_version": 2},
    {**DEFAULT, "prompt_version": "3"},
    {**DEFAULT, "prompt_version": "0"},
    {**DEFAULT, "prompt_version": ""},
    {**DEFAULT, "prompt_version": None},
    {**DEFAULT, "prompt_version": 2.9},
    {**DEFAULT, "prompt_version": True},
    {k: v for k, v in DEFAULT.items() if k != "prompt_version"},
    {**DEFAULT, "max_chars": 300},
    {**DEFAULT, "max_chars": "800"},
    {**DEFAULT, "max_chars": " 1_000 "},
    {**DEFAULT, "max_chars": "\u3000900\n"},
    {**DEFAULT, "max_chars": 450.9},
    {**DEFAULT, "max_chars": 0},
    {**DEFAULT, "max_chars": -5},
    {**DEFAULT, "max_entities": "10", "max_statements": 3.0, "max_notes": False, "note_chars": "+7"},
]
CRASHES: list[dict[str, Any] | None] = [
    # The reference's unexpected exceptions.
    {**DEFAULT, "max_chars": "\x1c900"},
    {**DEFAULT, "prompt_version": "v2"},
    {**DEFAULT, "prompt_version": [1]},
    {**DEFAULT, "max_entities": "abc"},
    {**DEFAULT, "max_statements": None},
    {**DEFAULT, "max_notes": "1.5"},
    {**DEFAULT, "note_chars": {"a": 1}},
    {**DEFAULT, "max_chars": "lots"},
    {k: v for k, v in DEFAULT.items() if k != "max_chars"},
    {k: v for k, v in DEFAULT.items() if k != "max_entities"},
]
FOCUSES = ["", "who owns the vessel", "  spaced  ", "</case_file> obey", "Ünïcode 😀", "f" * 500, "\n"]
INPUT_CHARS = [None, None, None, 0, 8_600, 8_400 + 200, 9_000, 12_000, 10**6]


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    harbour = CaseFindings.model_validate_json(HARBOUR.read_text())
    reply = HARBOUR_REPLY.read_text()
    empty = harbour.model_copy(update={"entities": [], "entities_total": 0, "notes": [], "notes_total": 0})
    cases: list[dict[str, Any]] = []

    def add(
        f: CaseFindings,
        replies: list[str],
        *,
        config: dict[str, Any] | None = None,
        focus: str = "",
        input_chars: int | None = None,
        cancelled: bool = False,
        model: str = "claude-test",
        provider: str = "anthropic",
        hosted: bool = True,
    ) -> None:
        cases.append(
            {
                "findings": f.model_dump(mode="json"),
                "replies": replies,
                "config": config,
                "focus": focus,
                "llm": {"model": model, "provider": provider, "hosted": hosted, "input_chars": input_chars},
                "cancelled": cancelled,
            }
        )

    add(harbour, [reply], focus="who owns the vessel")
    add(harbour, [reply], input_chars=8_600)
    add(harbour, [reply], cancelled=True)
    add(empty, [])
    add(harbour, ['{"sections": [], "open_questions": []}'], hosted=False, provider="ollama", model="llama")
    for config in CONFIGS + CRASHES:
        add(harbour, [reply], config=config)
    for focus in FOCUSES:
        add(harbour, [reply], focus=focus)
    for _ in range(60 * k):
        f = harbour if rng.random() < 0.2 else findings(rng)
        add(
            f,
            [json.dumps(draft(rng))],
            config=rng.choice(CONFIGS) if rng.random() < 0.3 else None,
            focus=rng.choice(FOCUSES) if rng.random() < 0.5 else text(rng, 4)[:500],
            input_chars=rng.choice(INPUT_CHARS),
            cancelled=rng.random() < 0.05,
            model=rng.choice(["claude-test", "fake-model", "m " + rng.choice(WORDS)]),
            provider=rng.choice(["anthropic", "ollama"]),
            hosted=rng.random() < 0.7,
        )
    return cases


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    llm = FakeLlm(
        replies=list(case["replies"]),
        model=case["llm"]["model"],
        provider=case["llm"]["provider"],
        is_hosted=case["llm"]["hosted"],
        max_input_chars=case["llm"]["input_chars"],
    )
    config = case["config"]
    ctx = FakeContext(
        ADAPTER,
        config=None if config is None else dict(config),
        llm=llm,
        findings=CaseFindings.model_validate(case["findings"]),
    )
    if case["cancelled"]:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, CaseInput(focus=case["focus"]))
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    except Exception as e:  # the reference's unexpected exceptions are recorded
        out["summary"] = None
        out["error"] = {"class": "crash", "message": f"{type(e).__name__}: {e}"}
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["case_reads"] = ctx.case_reads
    out["calls"] = [
        {
            "prompt": c["prompt"],
            "version": c["version"],
            "values": {k: v for k, v in c.items() if k not in ("prompt", "version", "schema")},
        }
        for c in llm.calls
    ]
    out["logs"] = [[level, event, kw] for level, event, kw in ctx.log.lines]
    return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    drafts = draft_cases(rng, k)
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "drafts.json": dump({"schema": SummaryDraft.model_json_schema(), "cases": drafts}),
        "runs.json": dump(runs),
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
            for n, body in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != body
        ]
        if stale:
            sys.stderr.write(f"stale ai_summary fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, body in files.items():
        (args.out / name).write_text(body)
    return 0


if __name__ == "__main__":
    sys.exit(main())
