"""Parity fixtures for the `heimdall-ai-eval` crate (card R23, ADR-0043), written by the Python
reference `heimdall/ai_eval/` and the `heimdall ai-eval` command.

The Rust tests in `crates/heimdall-ai-eval/tests/parity.rs` and `crates/heimdall-cli/tests/ai_eval.rs`
read what this writes and must agree with it. Run it from the repository root, on Python 3.12 as the
backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/ai_eval_fixtures.py

(`pyicu` needs `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic.)

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `AI_EVAL_PARITY_DIR` at DIR to
run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `corpus.json`: the corpus in the repository as `corpus.load()` reads it (each document's name,
  source description and text, and the fingerprint); `fold` on made-up values; `expected.jsonl`
  lines, valid and broken, with what `ExpectedDoc.model_validate_json` makes of them (the
  `ValidationError` text when it refuses); small corpora in a scratch directory with what `load`
  says about them.
- `score.json`: made-up answers for corpus documents (an oracle answer, then mutated, plus random
  extractions from `ai_extract_fixtures.py`), split into chunks (each `[offset, length, extraction]`),
  with `asdict(score_doc(...))`;
  `totals` over groups of them; `gate` on made-up totals and baselines.
- `runs.json`: `evaluate` on a scripted provider (answers and errors) with chunk settings and a
  prompt version: the prompts sent (id, and the SHA-256 of each part), the waits, the progress lines
  and the report (`ran_at` masked).
- `cli.json`: `heimdall ai-eval` invocations on a scratch copy of part of the corpus, with the
  providers replaced by a scripted one: arguments, a baseline file before, exit code, output, and the
  baseline and report files after. The scratch path is `{tmp}`, the repository `{root}` and times
  `{ran_at}`.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import random
import re
import shutil
import sys
import tempfile
from dataclasses import asdict
from pathlib import Path
from typing import Any

from typer.testing import CliRunner

sys.path.insert(0, str(Path(__file__).resolve().parent))
from ai_extract_fixtures import INVENTED, an_extraction, snippet, vary, wild

import heimdall.ai_eval.run as run_mod
from heimdall.adapters.ai_extract.parse import SCHEMATA, Extraction, chunks, locate
from heimdall.ai.ledger import SpendCapReached
from heimdall.ai.policy import (
    AiDisabled,
    Providers,
)
from heimdall.ai.testing import FakeProvider
from heimdall.ai.types import ModelRefused
from heimdall.ai_eval import corpus
from heimdall.ai_eval.corpus import RELATION_ENDS, CorpusError, Document, ExpectedDoc
from heimdall.ai_eval.run import RunConfig, evaluate
from heimdall.ai_eval.score import Totals, gate, score_doc, totals
from heimdall.core import errors

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-ai-eval" / "tests" / "fixtures"
CLI_OUT = ROOT / "crates" / "heimdall-cli" / "tests" / "fixtures"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


DOCS = corpus.load()
BY_NAME = {d.name: d for d in DOCS}
EXPECTED_LINES = [
    line for line in (corpus.CORPUS_DIR / corpus.EXPECTED).read_text(encoding="utf-8").splitlines() if line.strip()
]

# ---------- the corpus ----------


def mutate_json(rng: random.Random, value: Any) -> Any:
    """A value nearby: a field dropped, renamed, retyped or added."""
    if isinstance(value, dict) and value and rng.random() < 0.92:
        out = dict(value)
        key = rng.choice(list(out))
        roll = rng.random()
        if roll < 0.2:
            del out[key]
        elif roll < 0.35:
            out[rng.choice(["x", "schemata", "from_", "Doc", "names", "prop", "optional", "schema"])] = out.pop(key)
        elif roll < 0.75:
            out[key] = mutate_json(rng, out[key])
        else:
            out[rng.choice(["extra", "optional", "origin", "source_url", "prop", "to"])] = an_odd_value(rng)
        return out
    if isinstance(value, list) and value and rng.random() < 0.85:
        out = list(value)
        i = rng.randrange(len(out))
        roll = rng.random()
        if roll < 0.2:
            del out[i]
        elif roll < 0.4:
            out.append(an_odd_value(rng))
        else:
            out[i] = mutate_json(rng, out[i])
        return out
    return an_odd_value(rng)


def an_odd_value(rng: random.Random) -> Any:
    return rng.choice(
        [None, True, False, 0, 1, 2, -1, 0.0, 1.0, 0.5, "", "x", "Person", ["Person"], [], {}, [1], "yes", "True",
         "off", " no", "upload", "derived", "web", "a" * 70, "é" * 40, {"id": "p"}, ["Company", "Organization"],
         "FALSE", "n", "on", "1", 3.5e300]
    )  # fmt: skip


def broken_text(rng: random.Random, line: str) -> str:
    roll = rng.random()
    if roll < 0.3:
        cut = rng.randrange(len(line) + 1)
        return line[:cut]
    if roll < 0.5:
        return line + rng.choice([" x", "}", ",", "]", " {}"])
    if roll < 0.7:
        i = rng.randrange(len(line))
        return line[:i] + rng.choice(["'", ",", "", "\\", "\x01"]) + line[i + 1 :]
    return rng.choice(["", " ", "[]", "1", "null", '"doc"', "{", "{}", '{"doc": NaN}', "[1, 2]", "{'doc': 1}",
                       '{"doc": "\\uzz12"}', '{"doc": "\\u12"}', '{"doc": "\\ud800"}', '{"doc": "a\\udc00"}',
                       '{"doc": "a", "x": -Infinity}', '{"doc": "\\x"}', '{"doc": "é", "é": 01}'])  # fmt: skip


def validated(line: str) -> dict[str, Any]:
    try:
        doc = ExpectedDoc.model_validate_json(line)
    except ValueError as exc:
        return {"line": line, "error": str(exc)}
    return {"line": line, "ok": expected_json(doc)}


def expected_json(doc: ExpectedDoc) -> dict[str, Any]:
    return {
        "doc": doc.doc,
        "origin": doc.origin,
        "source_url": doc.source_url,
        "original_name": doc.original_name,
        "entities": [
            {"id": e.id, "schemata": e.schemata, "names": e.names, "optional": e.optional} for e in doc.entities
        ],
        "relations": [
            {"schemata": r.schemata, "prop": r.prop, "from": r.from_, "to": r.to, "optional": r.optional}
            for r in doc.relations
        ],
    }


def line_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = [validated(line) for line in EXPECTED_LINES]
    for _ in range(n):
        line = rng.choice(EXPECTED_LINES)
        if rng.random() < 0.2:
            cases.append(validated(broken_text(rng, line)))
        else:
            value = json.loads(line)
            for _ in range(rng.choice([1, 1, 2, 3])):
                value = mutate_json(rng, value)
            cases.append(validated(json.dumps(value, ensure_ascii=rng.random() < 0.5)))
    return cases + [validated(line) for line in REVIEW_LINES]


# Found by the review's own fuzz: a field name with a dot (pydantic prints it between backticks),
# booleans from integers of 19 digits or more (jiter's big ints) and from whole floats, errors
# reported under the key the field was found by (`from_`, `schemata`), and where jiter stops on
# tokens serde_json refuses (NaN, Infinity, numbers past f64, keywords cut short, a lone surrogate
# overwritten by a duplicate key).
REVIEW_LINES = [
    '{"doc": "a.txt", "x.y": 1, "a b": 2, ".": 3}',
    '{"doc": "a.txt", "entities": [{"id": "p", "schema": "Person", "names": ["a"], "optional": 1000000000000000000}]}',
    '{"doc": "a.txt", "entities": [{"id": "p", "schema": "Person", "names": ["a"], "optional": 999999999999999999}]}',
    '{"doc": "a.txt", "relations": [{"schema": "Family", "from": "a", "to": "b", "optional": -9223372036854775808}]}',
    '{"doc": "a.txt", "relations": [{"schema": "Family", "from": "a", "to": "b", "optional": 2.0}]}',
    '{"doc": "a.txt", "relations": [{"schema": "Family", "from": "a", "to": "b", "optional": 9.3e18}]}',
    '{"doc": "a.txt", "relations": [{"schema": "Family", "from_": 2, "to": "a"}]}',
    '{"doc": "a.txt", "entities": [{"id": "p", "schemata": [3], "names": ["a"]}]}',
    '{"doc": NaN"0"}',
    "1E400[]",
    "-Infinity{}",
    '{"doc": "\\ud800", "doc": "a"}',
    '-Inf"0"',
    "[Inf",
    "NaX",
    "-NaN",
    "1e-Infinity1",
    '{"a": I}',
    '{"doc": "a", "x": 1.Infinity}',
]  # fmt: skip


def fold_cases(rng: random.Random, n: int) -> list[list[str]]:
    values = [n for d in DOCS for e in d.expected.entities for n in e.names][: n * 2]
    values += [vary(rng, wild(rng)) for _ in range(n)]
    values += ["", " ", "@handle", "“Acme Inc.”", "(x)", "\u017f", "STRASSE", "a\u00a0\u2028b", "'@'"]
    return [[v, corpus.fold(v)] for v in values]


TEXTS = {
    "a.txt": "Jane Roe works at Acme Widgets Ltd. She posts as @janeroe.\n",
    "b.html": "<html><title>About</title><body><p>Jane Roe, CEO</p><script>x</script></body></html>",
    "c.vtt": "WEBVTT\n\n00:00.000 --> 00:01.000\nJane Roe speaks.\n",
    "e.txt": "",
    "d.md": "Jane Roe",
}

LINES = [
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]}]},
    {"doc": "b.html", "origin": "capture", "source_url": "https://x.example/about",
     "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]}]},
    {"doc": "c.vtt", "entities": [{"id": "p1", "schema": "Person", "names": ["jane  ROE"]}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["John Doe"]}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Employment", "names": ["Jane Roe"]}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Weapon", "names": ["Jane Roe"]}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                                  {"id": "p1", "schema": "Person", "names": ["Jane Roe"]}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]}],
     "relations": [{"schema": "Employment", "from": "p1", "to": "c9"}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                                  {"id": "c1", "schema": "Company", "names": ["Acme Widgets"], "optional": True}],
     "relations": [{"schema": "Employment", "from": "p1", "to": "c1"}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                                  {"id": "c1", "schema": "Company", "names": ["Acme Widgets"]}],
     "relations": [{"schema": "Person", "prop": "owner", "from": "p1", "to": "c1"}]},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                                  {"id": "c1", "schema": "Company", "names": ["Acme Widgets"]}],
     "relations": [{"schema": "Person", "from": "p1", "to": "c1"}]},
    {"doc": "a.txt", "entities": [{"id": "a1", "schema": "UserAccount", "names": ["@janeroe"]},
                                  {"id": "p1", "schema": "Person", "names": ["Jane Roe"]}],
     "relations": [{"schema": ["UserAccount"], "prop": "owner", "from": "a1", "to": "p1"},
                   {"schema": ["Family", "Associate"], "from": "p1", "to": "a1", "optional": True}]},
    {"doc": "missing.txt"},
    {"doc": "d.md"},
    {"doc": "e.txt"},
    {"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["Ltd."]}]},
]  # fmt: skip


def corpus_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    """Small corpora: a few lines of `LINES`, maybe a duplicate, a blank line or a bad one."""
    cases: list[dict[str, Any]] = []
    sets = [[i] for i in range(len(LINES))] + [[0, 1, 2], [0, 0], [1, 2, 0], []]
    for _ in range(n):
        sets.append(rng.sample(range(len(LINES)), rng.randint(1, 4)))
    for k, chosen in enumerate(sets):
        lines = [json.dumps(LINES[i]) for i in chosen]
        if k % 5 == 3:
            lines.insert(rng.randrange(len(lines) + 1), rng.choice(["", "   ", "\t"]))
        if k % 11 == 7:
            lines.insert(rng.randrange(len(lines) + 1), broken_text(rng, rng.choice(EXPECTED_LINES)))
        sep = rng.choice(["\n", "\r\n", "\n"])
        expected = sep.join(lines) + (sep if rng.random() < 0.7 else "")
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for name, text in TEXTS.items():
                (d / name).write_text(text, encoding="utf-8")
            if k != len(LINES) + 3:  # one corpus without expected.jsonl
                (d / corpus.EXPECTED).write_text(expected, encoding="utf-8", newline="")
            try:
                docs = corpus.load(d)
                result: dict[str, Any] = {
                    "docs": [{"name": x.name, "source": x.source, "text": x.text} for x in docs],
                    "fingerprint": corpus.fingerprint(d),
                }
            except CorpusError as exc:
                result = {"error": str(exc).replace(tmp, "{tmp}")}
        cases.append({"expected": expected if k != len(LINES) + 3 else None, **result})
    return cases


def corpus_file(rng: random.Random, n: int) -> dict[str, Any]:
    return {
        "fingerprint": corpus.fingerprint(),
        "docs": [{"name": d.name, "source": d.source, "text": d.text} for d in DOCS],
        "texts": TEXTS,
        "fold": fold_cases(rng, 40 * n),
        "lines": line_cases(rng, 300 * n),
        "corpora": corpus_cases(rng, 40 * n),
    }


# ---------- scoring ----------

IDENT = {"UserAccount": "username", "HdIpAddress": "ipAddress", "Address": "full"}


def oracle(doc: Document) -> list[dict[str, Any]]:
    """A perfect answer as entity dicts (the test's oracle)."""

    def quote(name: str) -> str:
        span = locate(doc.text, name)
        return doc.text[span[0] : span[1]] if span else name

    ents: dict[str, dict[str, Any]] = {}
    for e in doc.expected.entities:
        schema = e.schemata[0]
        prop = IDENT.get(schema, "name")
        ents[e.id] = {
            "ref": e.id,
            "type": schema,
            "properties": [{"prop": prop, "value": e.names[0], "quote": quote(e.names[0])}],
            "links": [],
        }
    out = list(ents.values())
    for i, r in enumerate(doc.expected.relations):
        schema = r.schemata[0]
        q = quote(next(e.names[0] for e in doc.expected.entities if e.id == r.from_))
        if r.prop:
            ents[r.from_]["links"].append({"prop": r.prop, "ref": r.to, "quote": q})
        else:
            a, b = RELATION_ENDS[schema]
            out.append(
                {
                    "ref": f"r{i}",
                    "type": schema,
                    "properties": [],
                    "links": [{"prop": a, "ref": r.from_, "quote": q}, {"prop": b, "ref": r.to, "quote": q}],
                }
            )
    return out


def mutate_entity(rng: random.Random, doc: Document, ent: dict[str, Any]) -> list[dict[str, Any]]:
    ent = json.loads(json.dumps(ent))
    roll = rng.random()
    expected = {e.id: e for e in doc.expected.entities}
    e = expected.get(ent["ref"])
    if roll < 0.3:
        return [ent]
    if roll < 0.38:
        return []
    if roll < 0.46 and e is not None and len(e.schemata) > 1:
        ent["type"] = rng.choice(e.schemata)
    elif roll < 0.54 and e is not None and len(e.names) > 1 and ent["properties"]:
        name = rng.choice(e.names[1:])
        ent["properties"][0]["value"] = name
    elif roll < 0.62 and ent["properties"]:
        ent["properties"][0]["value"] = vary(rng, ent["properties"][0]["value"])
    elif roll < 0.68 and ent["properties"]:
        ent["properties"][0]["quote"] = vary(rng, ent["properties"][0]["quote"])
    elif roll < 0.74:
        twin = json.loads(json.dumps(ent))
        twin["ref"] = ent["ref"] + "b"
        return [ent, twin]
    elif roll < 0.8 and len(ent["links"]) == 2:
        ent["links"][0]["ref"], ent["links"][1]["ref"] = ent["links"][1]["ref"], ent["links"][0]["ref"]
    elif roll < 0.86 and ent["links"]:
        ent["links"][rng.randrange(len(ent["links"]))]["ref"] = rng.choice(["zz", ent["ref"], *expected])
    elif roll < 0.9:
        ent["type"] = rng.choice(list(SCHEMATA))
    elif roll < 0.95 and ent["properties"]:
        ent["properties"].append(
            {"prop": rng.choice(["alias", "email", "city", "registrationNumber", "country", "birthDate"]),
             "value": rng.choice(INVENTED[:14]), "quote": snippet(rng, doc.text)}
        )  # fmt: skip
    else:
        ent["links"] = []
    return [ent]


def an_answer(rng: random.Random, doc: Document) -> tuple[list[list[Any]], dict[str, Any]]:
    """Chunks of the document, each with an extraction made from the oracle and noise."""
    size = rng.choice([24000, 24000, rng.randint(80, 600), rng.randint(600, 3000)])
    limit = rng.choice([8, 8, 2, 1])
    pieces = chunks(doc.text, size, limit)
    perfect = oracle(doc)
    noise = rng.random()
    out: list[list[Any]] = []
    for offset, piece in pieces:
        ents: list[dict[str, Any]] = []
        for ent in perfect:
            quotes = [v["quote"] for v in ent["properties"]] + [x["quote"] for x in ent["links"]]
            if not any(locate(piece, q) for q in quotes) and rng.random() < 0.9:
                continue
            ents.extend(mutate_entity(rng, doc, ent) if rng.random() < noise else [ent])
        if rng.random() < 0.3:
            ents.extend(an_extraction(rng, piece)["entities"])
        rng.shuffle(ents) if rng.random() < 0.2 else None
        out.append([offset, piece, {"entities": ents}])
    return out, {"chunk_chars": size, "max_chunks": limit}


def score_file(rng: random.Random, n: int) -> dict[str, Any]:
    cases: list[dict[str, Any]] = []
    scores = []
    for _ in range(120 * n):
        doc = rng.choice(DOCS)
        answers, _ = an_answer(rng, doc)
        extractions = [(o, t, Extraction.model_validate(x)) for o, t, x in answers]
        s = score_doc(doc, extractions)
        scores.append(s)
        # A chunk is `text[offset:offset + length]` of the document: written as its length.
        cases.append({"doc": doc.name, "answers": [[o, len(t), x] for o, t, x in answers], "score": asdict(s)})
    groups: list[dict[str, Any]] = []
    for _ in range(30 * n):
        idx = rng.sample(range(len(scores)), rng.randint(0, 12))
        t = totals([scores[i] for i in idx])
        groups.append({"scores": idx, "metrics": t.metrics, "support": t.support})
    return {"cases": cases, "totals": groups, "gate": gate_cases(rng, groups, 200 * n)}


NAMES = ["entity.precision", "entity.recall", "relation.precision", "relation.recall", "citation.validity",
         "entity.Vessel.recall", "entity.Person.precision", "relation.Family.recall", "entity.Company.recall"]  # fmt: skip


def some_totals(rng: random.Random) -> dict[str, Any]:
    metrics: dict[str, float] = {}
    support: dict[str, int] = {}
    for name in rng.sample(NAMES, rng.randint(0, len(NAMES))):
        metrics[name] = rng.choice([1.0, 0.0, 0.85, 0.95, 0.8, 0.75, 0.9, 0.849999, rng.random(), 0.8 - 0.05])
        if rng.random() < 0.9:
            support[name] = rng.choice([1, 4, 5, 6, 50, 0])
    return {"metrics": metrics, "support": support}


def gate_cases(rng: random.Random, groups: list[dict[str, Any]], n: int) -> list[dict[str, Any]]:
    cases = []
    for _ in range(n):
        current = some_totals(rng) if rng.random() < 0.6 else rng.choice(groups)
        base = None if rng.random() < 0.25 else some_totals(rng) if rng.random() < 0.6 else rng.choice(groups)
        if base and rng.random() < 0.3:
            base = {"metrics": {k: max(0.0, v - rng.choice([0.0, 0.05, 0.051, 0.2])) for k, v in current["metrics"].items()},
                    "support": dict(current["support"])}  # fmt: skip
            base, current = current, base
        errors = rng.choice([0, 0, 0, 1, 3])
        failures = gate(
            Totals(current["metrics"], current["support"]),
            Totals(base["metrics"], base["support"]) if base else None,
            errors=errors,
        )
        cases.append({"current": current, "baseline": base, "errors": errors, "failures": failures})
    return cases


# ---------- runs ----------

ERRORS = [
    ("RateLimited", "slow down"),
    ("SourceUnavailable", "502 from the API"),
    ("Timeout", "no answer in 300 s"),
    ("ParseError", "extract_entities.v1: output does not match Extraction"),
    ("NotConfigured", "no key"),
    ("InvalidInput", "the prompt holds a secret"),
    ("ModelRefused", "the model declined"),
    ("AiDisabled", "AI is off for this case"),
    ("SpendCapReached", "daily cap of $5.00 reached"),
]
CLASSES = {
    "ModelRefused": ModelRefused,
    "AiDisabled": AiDisabled,
    "SpendCapReached": SpendCapReached,
}


def raise_error(name: str, message: str) -> Exception:
    cls = CLASSES.get(name) or getattr(errors, name)
    return cls(message)


class ScriptedProvider(FakeProvider):
    """Answers from `replies`, or raises the scripted error where the script says so."""

    def __init__(self, script: list[Any], **kw: Any) -> None:
        super().__init__(replies=[s for s in script if isinstance(s, str)], **kw)
        self.script = list(script)

    async def structured(self, prompt, schema, *, max_tokens=None):  # type: ignore[no-untyped-def,override]
        step = self.script.pop(0)
        if isinstance(step, list):
            self.prompts.append(prompt)
            raise raise_error(*step)
        return await super().structured(prompt, schema, max_tokens=max_tokens)


def a_script(rng: random.Random, docs: list[Document], config: RunConfig) -> list[Any]:
    script: list[Any] = []
    for doc in docs:
        pieces = chunks(doc.text, config.chunk_chars, config.max_chunks)
        for offset, piece in pieces:
            roll = rng.random()
            if roll < 0.12:
                script.append(list(rng.choice(ERRORS)))
                if rng.random() < 0.6:
                    script.append(json.dumps({"entities": []}))
            answers, _ = an_answer(rng, Document(expected=doc.expected, text=piece))
            ents = [e for _, _, x in answers for e in x["entities"]]
            script.append(json.dumps({"entities": ents}, ensure_ascii=rng.random() < 0.5))
    return script


def run_file(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = []
    for k in range(40 * n):
        docs = rng.sample(DOCS, rng.randint(1, 5)) if k else []
        config = RunConfig(
            prompt_version=rng.choice([None, None, 1]),
            chunk_chars=rng.choice([24000, rng.randint(150, 900), rng.randint(900, 4000)]),
            max_chunks=rng.choice([8, 2, 1]),
            interval_s=rng.choice([0.0, 2.0, 0.5]),
        )
        script = a_script(rng, docs, config)
        local = rng.random() < 0.2
        provider = ScriptedProvider(script, name="ollama" if local else "anthropic", hosted=not local,
                                    model=rng.choice(["fake-model", "claude-x"]))  # fmt: skip
        waits: list[float] = []

        async def fake_sleep(s: float, _w: list[float] = waits) -> None:
            _w.append(s)

        run_mod.asyncio.sleep = fake_sleep  # type: ignore[attr-defined]
        lines: list[str] = []
        try:
            report = asyncio.run(evaluate(provider, docs, config, progress=lines.append))
        finally:
            run_mod.asyncio.sleep = REAL_SLEEP  # type: ignore[attr-defined]
        data = json.loads(report.to_json())
        data["ran_at"] = "{ran_at}"
        cases.append(
            {
                "docs": [d.name for d in docs],
                "config": asdict(config),
                "provider": {"name": provider.name, "model": provider.model, "hosted": provider.hosted},
                "script": script,
                # The texts as SHA-256 (they repeat the documents).
                "prompts": [{"id": p.id, "system": sha(p.system), "user": sha(p.user)} for p in provider.prompts],
                "waits": waits,
                "progress": lines,
                "report": data,
            }
        )
    return cases


REAL_SLEEP = asyncio.sleep


def sha(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


# ---------- the command ----------

CLI_DOCS = ["01_news_port_contract.txt", "12_page_company_about.html", "16_transcript_podcast.vtt",
            "26_generic_no_entities.txt"]  # fmt: skip


def perfect(doc: Document) -> str:
    return json.dumps({"entities": oracle(doc)})


def cli_scenarios(rng: random.Random) -> list[dict[str, Any]]:
    docs = [BY_NAME[n] for n in CLI_DOCS]
    good = [perfect(d) for d in docs]
    empty = [json.dumps({"entities": []})] * len(docs)
    half = [perfect(d) if i % 2 else json.dumps({"entities": []}) for i, d in enumerate(docs)]
    flaky = [["RateLimited", "slow down"], good[0], ["Timeout", "late"], ["Timeout", "late again"], *good[2:]]
    base = ["ai-eval", "--interval", "0", "--corpus", "{tmp}/corpus"]
    s: list[dict[str, Any]] = [
        {"name": "first run stores the baseline", "argv": [*base, "--update-baseline", "--out", "{tmp}/report.json"],
         "script": good},
        {"name": "same answers pass against it", "argv": base, "script": good},
        {"name": "nothing found fails the gate", "argv": base, "script": empty},
        {"name": "a regression is not stored", "argv": [*base, "--update-baseline"], "script": empty},
        {"name": "half the answers", "argv": [*base, "--out", "{tmp}/half.json"], "script": half},
        {"name": "a regression stored on purpose", "argv": [*base, "--update-baseline", "--accept-regression"],
         "script": empty},
        {"name": "the good run again over the lower bar", "argv": base, "script": good},
        {"name": "a failed document", "argv": [*base, "--update-baseline", "--accept-regression"], "script": flaky},
        {"name": "one document", "argv": [*base, "--doc", CLI_DOCS[1]], "script": [good[1]]},
        {"name": "two documents, repeated", "argv": [*base, "--doc", CLI_DOCS[2], "--doc", CLI_DOCS[0],
                                                     "--doc", CLI_DOCS[2]], "script": [good[0], good[2]]},
        {"name": "an unknown document", "argv": [*base, "--doc", "nope.txt", "--doc", "a.txt"], "script": []},
        {"name": "a subset can't be the baseline", "argv": [*base, "--doc", CLI_DOCS[0], "--update-baseline"],
         "script": []},
        {"name": "an older prompt version", "argv": [*base, "--prompt-version", "1"], "script": good},
        {"name": "local policy without a local model", "argv": [*base, "--policy", "local_only"], "script": []},
        {"name": "AI disabled", "argv": [*base, "--policy", "disabled"], "script": []},
        {"name": "local model", "argv": [*base, "--policy", "local_only"], "script": half, "local": True},
        {"name": "a baseline file elsewhere", "argv": [*base, "--baseline", "{tmp}/other/b.json", "--update-baseline"],
         "script": good},
        {"name": "a baseline that can't be written", "argv": [*base, "--baseline", "{tmp}/none/b.json",
                                                               "--update-baseline"], "script": good},
        {"name": "a report that can't be written", "argv": [*base, "--out", "{tmp}/none/r.json"], "script": good},
        {"name": "a baseline of another corpus", "before": {"corpus": "0" * 64}, "argv": base, "script": good},
        {"name": "storing over another corpus's baseline", "before": {"corpus": "0" * 64},
         "argv": [*base, "--update-baseline"], "script": empty},
        {"name": "a baseline with more metrics", "before": {"extra": True}, "argv": base, "script": good},
        {"name": "a corrupt baseline", "before": "{not json", "argv": base, "script": good},
        {"name": "a baseline that is a list", "before": "[1, 2]", "argv": base, "script": good},
        {"name": "a baseline without support", "before": '{"metrics": {}}', "argv": base, "script": good},
        {"name": "a baseline in pairs", "before": '{"metrics": [["entity.recall", 0.5]], "support": []}',
         "argv": base, "script": good},
        {"name": "a baseline that isn't UTF-8", "before": b"\xff\xfe{}".decode("latin-1"), "argv": base,
         "script": good, "latin1": True},
        {"name": "a corpus that isn't one", "argv": ["ai-eval", "--interval", "0", "--corpus", "{tmp}/nowhere"],
         "script": []},
        {"name": "the default corpus and baseline", "argv": ["ai-eval", "--interval", "0", "--doc", CLI_DOCS[3]],
         "script": [good[3]]},
        {"name": "a slow first answer is retried", "argv": [*base, "--doc", CLI_DOCS[0], "--doc", CLI_DOCS[1]],
         "script": [["SourceUnavailable", "502"], good[0], ["ModelRefused", "no"]]},
    ]  # fmt: skip
    return s


def run_cli(rng: random.Random) -> list[dict[str, Any]]:
    from heimdall import cli

    out: list[dict[str, Any]] = []
    runner = CliRunner()
    run_mod.RETRY_WAIT_S = 0  # the waits are checked in runs.json
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / "corpus"
        work.mkdir()
        shutil.copy(corpus.CORPUS_DIR / corpus.EXPECTED, work / corpus.EXPECTED)
        keep = [line for line in EXPECTED_LINES if json.loads(line)["doc"] in CLI_DOCS]
        (work / corpus.EXPECTED).write_text("\n".join(keep) + "\n", encoding="utf-8")
        for name in CLI_DOCS:
            shutil.copy(corpus.CORPUS_DIR / name, work / name)
        (Path(tmp) / "other").mkdir()
        baseline = Path(tmp) / "baseline.json"
        for sc in cli_scenarios(rng):
            before = sc.get("before")
            saved = baseline.read_bytes() if isinstance(before, str) else None
            if isinstance(before, dict):
                data = json.loads(baseline.read_text())
                if "corpus" in before:
                    data["corpus"] = before["corpus"]
                if before.get("extra"):
                    data["metrics"]["entity.Vessel.recall"] = 1.0
                    data["support"]["entity.Vessel.recall"] = 9
                    data["metrics"]["entity.Nothing.recall"] = 1.0
                    data["support"]["entity.Nothing.recall"] = 2
                baseline.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
            elif isinstance(before, str):
                if sc.get("latin1"):
                    baseline.write_bytes(before.encode("latin-1"))
                else:
                    baseline.write_text(before)
            before_text = baseline.read_bytes().decode("latin-1") if baseline.exists() else None
            local = sc.get("local", False)
            provider = ScriptedProvider(list(sc["script"]), name="ollama" if local else "anthropic", hosted=not local)

            async def fake_providers(policy: str, _p: Any = provider, _local: bool = local) -> Providers:
                return Providers(local=_p) if _local else Providers(hosted=_p)

            cli._providers = fake_providers  # type: ignore[attr-defined]
            argv = [a.replace("{tmp}", tmp) for a in sc["argv"]]
            result = runner.invoke(cli.app, argv)
            assert result.exception is None or isinstance(result.exception, SystemExit), (sc["name"], result.exception)

            def mask(text: str | None) -> str | None:
                if text is None:
                    return None
                text = text.replace(tmp, "{tmp}").replace(str(ROOT), "{root}")
                return re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+00:00", "{ran_at}", text)

            files = {}
            for rel in ["baseline.json", "report.json", "half.json", "other/b.json"]:
                p = Path(tmp) / rel
                files[rel] = mask(p.read_bytes().decode("latin-1")) if p.exists() else None
            for rel in ["report.json", "half.json"]:
                (Path(tmp) / rel).unlink(missing_ok=True)
            out.append(
                {
                    "name": sc["name"],
                    "argv": sc["argv"],
                    "script": sc["script"],
                    "local": local,
                    "before": mask(before_text),
                    "latin1": sc.get("latin1", False),
                    "exit_code": result.exit_code,
                    "output": mask(result.output),
                    "files": files,
                    "prompts": len(provider.prompts),
                }
            )
            if saved is not None:
                baseline.write_bytes(saved)
    return out


# ---------- main ----------


def build(n: int, seed: int) -> tuple[dict[str, str], dict[str, str]]:
    rng = random.Random(seed)
    files = {
        "corpus.json": dump(corpus_file(rng, n)),
        "score.json": dump(score_file(rng, n)),
        "runs.json": dump(run_file(rng, n)),
    }
    cli_files = {"ai_eval.json": dump(run_cli(rng))}
    return files, cli_files


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261220)
    ap.add_argument("--out", type=Path, default=None)
    args = ap.parse_args()
    files, cli_files = build(args.fuzz, args.seed)
    targets = [(args.out or OUT, files)] + ([] if args.out else [(CLI_OUT, cli_files)])
    if args.check:
        stale = [n for d, fs in targets for n, t in fs.items() if not (d / n).is_file() or (d / n).read_text() != t]
        if stale:
            sys.stderr.write(f"stale ai-eval fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    for d, fs in targets:
        d.mkdir(parents=True, exist_ok=True)
        for name, text in fs.items():
            (d / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
