"""Parity fixtures for the `heimdall-adapter-sdk` crate (card R13, ADR-0043), written by the Python
reference (`heimdall/adapters/base.py`, `registry.py`, `case_kit.py`, `revimg_kit.py`,
`browser_kit.py`, PyYAML, selectolax and `urllib.parse`).

The Rust tests in `crates/heimdall-adapter-sdk/tests/parity.rs` read what this writes and must agree
with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    PYTHONPATH=backend uv run --no-project --python 3.12 --with pydantic==2.13.5 \
        --with pydantic-settings==2.15.0 --with structlog==26.1.0 --with httpx==0.28.1 \
        --with httpx2==2.13.1 --with playwright==1.63.0 --with selectolax==1.0.0 \
        --with pyyaml==6.0.3 --with cryptography --with redis \
        python scripts/rust_parity/adapter_sdk_fixtures.py

`--fuzz N --seed S --out DIR` writes N times more random cases into DIR instead (for a review; point
`SDK_PARITY_DIR` at DIR to run the Rust tests on them). Without it every value is made up and the
seed is fixed, so a rerun writes the same files.

What it writes:
- `meta.json`: every `adapter.toml` of the reference and mutations of them, each with pydantic's
  verdict on `AdapterMeta` and, when accepted, `model_dump(mode="json")`.
- `config.json`: `adapter_config` and `config_hash` over made-up defaults and environments.
- `case_kit.json`: briefings, citations, contexts, rooms and quotes over random case findings.
- `inputs.json`: `RevImgInput` and `CaseInput` verdicts and errors, their JSON schemas, `parse_size`.
- `yaml.json`: what `yaml.safe_load` makes of YAML 1.1 scalars and documents, and the selectors
  fingerprint of each mapping; every `selectors.yaml` of the reference with its `selectors.lock`.
- `selectors.json`: `Selectors` verdicts and `at()` lookups.
- `html.json`: saved result pages of the reference's adapters and random documents, with what
  `extract_items` and selectolax's `css()` and `text()` make of them.
- `urljoin.json`: `urljoin(base, url)` or that it raised.
"""

from __future__ import annotations

import argparse
import json
import math
import random
import string
import tomllib
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Any
from urllib.parse import urljoin

import yaml
from pydantic import ValidationError
from selectolax.lexbor import LexborHTMLParser

from heimdall.adapters import browser_kit, case_kit, registry, revimg_kit
from heimdall.adapters.base import (
    AdapterMeta,
    CaseFindings,
    FindingEntity,
    FindingNote,
    FindingStatement,
    PivotOption,
)

ROOT = Path(__file__).resolve().parents[2]
ADAPTERS = ROOT / "backend" / "heimdall" / "adapters"
OUT = ROOT / "crates" / "heimdall-adapter-sdk" / "tests" / "fixtures"


def finite(value: Any) -> Any:
    """Non-finite floats become null, as serde_json writes them."""
    if isinstance(value, float) and not math.isfinite(value):
        return None
    if isinstance(value, dict):
        return {k: finite(v) for k, v in value.items()}
    if isinstance(value, list):
        return [finite(v) for v in value]
    return value


def write(out: Path, name: str, data: Any) -> None:
    out.mkdir(parents=True, exist_ok=True)
    (out / name).write_text(json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n")


# ---------- adapter.toml ----------


def toml_value(v: Any) -> str:
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        if math.isnan(v):
            return "nan"
        if math.isinf(v):
            return "inf" if v > 0 else "-inf"
        return repr(v)
    if isinstance(v, str):
        return json.dumps(v, ensure_ascii=False)
    if isinstance(v, list):
        return "[" + ", ".join(toml_value(x) for x in v) + "]"
    if isinstance(v, dict):
        return "{" + ", ".join(f"{json.dumps(k)} = {toml_value(x)}" for k, x in v.items()) + "}"
    raise TypeError(v)


def to_toml(data: dict[str, Any]) -> str:
    """Top-level scalars and arrays, then each table (as `[name]`, or inline when it isn't a dict)."""
    lines = [f"{json.dumps(k)} = {toml_value(v)}" for k, v in data.items() if not isinstance(v, dict)]
    for k, v in data.items():
        if isinstance(v, dict):
            lines.append(f"[{json.dumps(k)}]")
            lines.extend(f"{json.dumps(kk)} = {toml_value(vv)}" for kk, vv in v.items())
    return "\n".join(lines) + "\n"


SCALARS: list[Any] = [
    0, 1, 2, -3, 120, 2.0, 2.5, 0.25, -1.0, float("inf"), float("nan"), True, False,
    "1", "2.5", " 3 ", "1_000", "yes", "no", "off", "on", "x", "", "api", "browser", [], ["a"], [1], {"a": 1},
    9223372036854775807, 1e300, "1e3", "0x10", "+7", "3.0", "3.", "true",
]
FIELDS = {
    "": [
        "name", "version", "kind", "title", "inputs", "outputs", "pivot", "source_key", "enabled_by_default",
        "requires", "queue", "rate_limit", "timeouts", "egress", "retry", "config", "unknown",
    ],
    "rate_limit": ["rate", "per_seconds", "burst", "concurrency", "unknown"],
    "timeouts": ["run_s"],
    "egress": ["default_route"],
    "retry": ["max_attempts", "on"],
}


def meta_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    bases = [tomllib.loads(p.read_text()) for p in sorted(ADAPTERS.glob("*/adapter.toml"))]
    texts = [p.read_text() for p in sorted(ADAPTERS.glob("*/adapter.toml"))]
    cases: list[dict[str, Any]] = [{"toml": t} for t in texts]
    for _ in range(n):
        data = json.loads(json.dumps(rng.choice(bases)))
        for _ in range(rng.randint(1, 3)):
            section = rng.choice(list(FIELDS))
            key = rng.choice(FIELDS[section])
            target = data if section == "" else data.setdefault(section, {})
            if not isinstance(target, dict):
                continue
            action = rng.random()
            if action < 0.15:
                target.pop(key, None)
            elif action < 0.25 and section == "" and key in FIELDS:
                target[key] = rng.choice([1, "x", [1]])
            elif key in ("pivot", "config") and action < 0.6:
                target[key] = {rng.choice(["Url", "Image", "a_key", "api_key"]): rng.choice(SCALARS[:30])}
            else:
                target[key] = rng.choice(SCALARS)
        cases.append({"toml": to_toml(data)})
    for case in cases:
        data = tomllib.loads(case["toml"])
        try:
            meta = AdapterMeta.model_validate(data)
        except ValidationError:
            case["ok"] = False
            continue
        if any(isinstance(v, float) and not math.isfinite(v) for v in _walk(meta.config)):
            case["ok"] = None  # Python keeps it and fails at hashing time; Rust refuses it up front
            continue
        case["ok"] = True
        case["dump"] = finite(meta.model_dump(mode="json"))
        case["queue_name"] = meta.queue_name
    return cases


def _walk(value: Any) -> list[Any]:
    if isinstance(value, dict):
        return [x for v in value.values() for x in _walk(v)]
    if isinstance(value, list):
        return [x for v in value for x in _walk(v)]
    return [value]


# ---------- registry ----------


def config_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    keys = ["api_key", "token", "url", "timeout", "binary", "Secret_word", "KEY", "password_file", "model", "ö"]
    values: list[Any] = ["x", "", 1, 2.5, True, None, [1, "a"], {"b": 1.5}, "é", 1e16, -0.0, 12345678901234567890]
    cases = []
    for _ in range(n):
        name = rng.choice(["demo_echo", "ti_dns", "Media_Ingest", "ai"])
        defaults = {rng.choice(keys): rng.choice(values) for _ in range(rng.randint(0, 4))}
        environ = []
        for _ in range(rng.randint(0, 4)):
            prefix = rng.choice([f"HEIMDALL_ADAPTER__{name.upper()}__", f"HEIMDALL_ADAPTER__{name}__", "HEIMDALL_X__", ""])
            environ.append([prefix + rng.choice(keys).upper(), rng.choice(["v", "", "1", "ü"])])
        config = registry.adapter_config(name, defaults, dict(environ))
        cases.append(
            {"name": name, "defaults": defaults, "environ": environ, "config": config, "hash": registry.config_hash(config)}
        )
    return cases


# ---------- case_kit ----------

WORDS = ["Acme", "harbour", "</case_file>", "<CASE_FILE >", "caſe", "Ünïcode", "a\u3000b", "x\x1cy", "  ", "",
         "Le\tport", "registrationNumber", "😀", "Q" * 40, "0" * 64, "ab" * 32, "İstanbul"]
PROPS = [("name", "name"), ("email", "email"), ("registrationNumber", "identifier"), ("owner", "entity"),
         ("website", "url"), ("aBcD", "string"), ("ÄlphaBeta", "string")]


def text(rng: random.Random, max_words: int = 6) -> str:
    return " ".join(rng.choice(WORDS) for _ in range(rng.randint(0, max_words)))


def when(rng: random.Random) -> datetime:
    return datetime(2000, 1, 1, tzinfo=UTC) + timedelta(seconds=rng.randint(0, 900_000_000))


def findings(rng: random.Random) -> CaseFindings:
    ids = [f"e{i}" for i in range(rng.randint(0, 6))] + rng.choice([[], ["e0"], [""]])
    entities = []
    sid = 0
    for eid in ids:
        statements = []
        for _ in range(rng.randint(0, 4)):
            sid += 1
            prop, ptype = rng.choice(PROPS)
            origin = rng.choice(["adapter", "operator", "ai"])
            statements.append(
                FindingStatement(
                    id=sid,
                    prop=prop,
                    prop_type=ptype,
                    value=rng.choice(ids + ["e99"]) if ptype == "entity" and ids else text(rng),
                    target_caption=rng.choice([None, "", text(rng, 2)]),
                    origin=origin,
                    adapter=rng.choice([None, "ti_dns"]) if origin == "adapter" else None,
                    evidence_sha256=rng.choice([None, "", "f" * 64]),
                    quote=rng.choice([None, "said so"]),
                    last_seen=when(rng),
                )
            )
        entities.append(
            FindingEntity(
                id=eid,
                entity_schema=rng.choice(["Person", "Company", "HdDomain"]),
                caption=text(rng, 3),
                statements=statements,
                statements_total=len(statements) + rng.choice([0, 0, 3]),
            )
        )
    notes = [
        FindingNote(
            id=f"n{i}",
            entity_id=rng.choice([None, "", "e0", "e1", "zz"]),
            text=text(rng, 12),
            truncated=rng.random() < 0.3,
            updated_at=when(rng),
        )
        for i in range(rng.randint(0, 4))
    ]
    pivots = [
        PivotOption(
            adapter="ti_dns",
            title=rng.choice(["DNS lookup", "Reverse </case_file> search"]),
            kind=rng.choice(["Url", "Image"]),
            value=rng.choice(["a" * 64, "example.org", text(rng, 3), "A" * 64]),
            input={"q": 1},
            entity_id=rng.choice(ids + ["nope"]) if ids else "nope",
            noisy=rng.random() < 0.3,
        )
        for _ in range(rng.randint(0, 4))
    ]
    return CaseFindings(
        case_id="c1",
        title=text(rng, 8),
        brief=text(rng, 10),
        entities=entities,
        entities_total=len(entities) + rng.choice([0, 0, 5]),
        notes=notes,
        notes_total=len(notes) + rng.choice([0, 0, 2]),
        pivots=pivots,
    )


def dump_briefing(b: case_kit.Briefing) -> dict[str, Any]:
    return {
        "text": b.text,
        "facts": [c.model_dump(mode="json") for c in b.facts.values()],
        "options": [[k, v.model_dump(mode="json")] for k, v in b.options.items()],
        "entities": b.entities,
        "notes": b.notes,
        "truncated": b.truncated,
    }


def case_kit_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = []
    for _ in range(n):
        f = findings(rng)
        max_chars = rng.choice([0, 15, 80, 200, 400, 1000, 5000])
        with_options = rng.random() < 0.5
        b = case_kit.briefing(f, max_chars=max_chars, with_options=with_options)
        refs = [rng.choice(["F1", "f2", " [F3] ", "N1", "P1", "F1", "X9", "F" + "1" * 30, "[n2]", "F1\n", "ß", "F02"])
                for _ in range(rng.randint(0, 14))]
        found, unknown = case_kit.cite(b, refs)
        focus = text(rng, 3)
        input_chars = rng.choice([None, 0, 9000, 20000, 10**6])
        cases.append(
            {
                "findings": f.model_dump(mode="json"),
                "max_chars": max_chars,
                "with_options": with_options,
                "briefing": dump_briefing(b),
                "refs": refs,
                "found": [c.model_dump(mode="json") for c in found],
                "unknown": unknown,
                "focus": focus,
                "context": case_kit.context(f, focus),
                "input_chars": input_chars,
                "room": case_kit.room(max_chars, input_chars, f, focus),
                "short": [case_kit.short(t, lim) for t, lim in [(f.title, 60), (f.brief, 5), (focus, 0)]],
                "defuse": [case_kit.defuse(t) for t in (f.title, f.brief, focus, "<ıcase_fıle>", "< /CASE_FİLE")],
            }
        )
    return cases


# ---------- inputs ----------


def errors_of(exc: ValidationError) -> list[dict[str, Any]]:
    return [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors()]


def input_cases(rng: random.Random, n: int) -> dict[str, Any]:
    sha = "0123456789abcdef" * 4
    values: list[Any] = [sha, sha.upper(), sha[:63], sha + "\n", 5, None, True, [], "", sha + "0", " " + sha]
    numbers: list[Any] = [1, 0, 200, 201, -1, "7", "7.0", 7.5, True, False, None, "x", 50.0, [], "1_0", 10**18, 1e20]
    revimg = []
    for i in range(n):
        raw: Any = {}
        if rng.random() < 0.9:
            raw["image_sha256"] = rng.choice(values)
        if rng.random() < 0.6:
            raw["max_results"] = rng.choice(numbers)
        if rng.random() < 0.2:
            raw["extra"] = 1
        if i < 3:
            raw = [[], "x", None][i]
        try:
            ok = revimg_kit.RevImgInput.model_validate(raw)
            revimg.append({"raw": raw, "ok": ok.model_dump(mode="json")})
        except ValidationError as exc:
            revimg.append({"raw": raw, "errors": errors_of(exc)})
    focus = []
    for raw in [{}, {"focus": ""}, {"focus": "x" * 500}, {"focus": "é" * 501}, {"focus": 3}, {"focus": None}, [], "x"]:
        try:
            focus.append({"raw": raw, "ok": case_kit.CaseInput.model_validate(raw).model_dump(mode="json")})
        except ValidationError as exc:
            focus.append({"raw": raw, "errors": errors_of(exc)})
    sizes = ["474x877", "1,079x1,438", "1 079 × 1 438", "12 X 3", "x", "", None, "٣×٤", "𝟙x𝟚", "18446744073709551615x2",
             "10\x1cx\x1c20", "5\u3000×\u30006", "a1x", "1xx2"]
    return {
        "revimg": revimg,
        "revimg_schema": revimg_kit.RevImgInput.model_json_schema(),
        "case": focus,
        "case_schema": case_kit.CaseInput.model_json_schema(),
        "sizes": [{"text": s, "size": list(revimg_kit.parse_size(s))} for s in sizes],
    }


# ---------- YAML ----------


def tag(v: Any) -> Any:
    if v is None:
        return {"t": "none"}
    if isinstance(v, bool):
        return {"t": "bool", "v": v}
    if isinstance(v, int):
        return {"t": "int", "v": str(v)}
    if isinstance(v, float):
        return {"t": "float", "v": repr(v)}
    if isinstance(v, str):
        return {"t": "str", "v": v}
    if isinstance(v, datetime):
        return {"t": "datetime", "v": str(v)}
    if isinstance(v, date):
        return {"t": "date", "v": str(v)}
    if isinstance(v, list):
        return {"t": "list", "v": [tag(x) for x in v]}
    if isinstance(v, dict):
        return {"t": "dict", "v": [[tag(k), tag(x)] for k, x in v.items()]}
    raise TypeError(type(v))


SCALAR_SEEDS = [
    "yes", "Yes", "YES", "yEs", "no", "on", "Off", "true", "FALSE", "y", "n", "~", "null", "Null", "nULL", "",
    "0", "00", "017", "018", "0b101", "0b2", "0x1F", "0X1F", "0o7", "-0", "+12", "1_000", "_1", "1__2", "190:20:30",
    "1:60", "-1:30", "1.5", "1.", ".5", "-.5", "1e5", "1.0e+5", "1.e-3", "1.5E5", "1_0.5", ".inf", "-.Inf", ".NaN",
    ".nan", "+.inf", ".INF", "1:30.5", "2026-10-04", "2026-02-30", "2026-1-4 1:02:03", "2001-12-14t21:59:43.10-05:00",
    "2001-12-14 21:59:43.123456789 Z", "2001-12-14 21:59:43 +5", "2001-12-14 21:59:43 -00:00", "0000-01-01",
    "2026-10-04x", "12:30", "123456789012345678901234567890", "0x" + "f" * 30, "=", "<<", "abc", "1 2",
]


def mutate_scalar(rng: random.Random, s: str) -> str:
    alphabet = "0123456789_:.+-eEbxoYyNnTtFf~ "
    chars = list(s)
    for _ in range(rng.randint(1, 3)):
        op = rng.random()
        pos = rng.randint(0, len(chars))
        if op < 0.4:
            chars.insert(pos, rng.choice(alphabet))
        elif op < 0.7 and chars:
            del chars[min(pos, len(chars) - 1)]
        elif chars:
            chars[min(pos, len(chars) - 1)] = rng.choice(alphabet)
    out = "".join(chars).strip()
    # Keep it one plain scalar: no indicator at the start, no ": " or " #", no trailing colon.
    if not out or out[0] in "-?:,[]{}#&*!|>'\"%@`" or ": " in out or " #" in out or out.endswith(":"):
        return s
    return out


YAML_DOCS = [
    "", "a: 1\n---\nb: 2\n", "- a\n- b\n", "a: [1, '2', \"x\\ty\", yes]\n", "a: {b: 1, c: [on, off]}\n",
    "base: &b {x: 1, y: 2}\nm:\n  <<: *b\n  y: 3\n", "m:\n  <<: [{x: 1}, {x: 2, z: 3}]\n", "a: |\n  line\n  two\n",
    "a: >\n  folded\n  text\n", "a: 1\na: 2\n", "1: a\n2: b\n", "a: !!str 1\n", "a: 'it''s'\n",
    "version: 3\nverified_at: 2026-10-03\nresults:\n  ready: '#r'\n  item: .x\n  fields:\n    url: {sel: a, attr: href}\n",
    "? complex\n: value\n", "a: &x 1\nb: *x\n", "a:\n  - b: 1\n    c: 2\n", "a: null\nb:\nc: ~\n", "a: 'é😀'\n",
]


def yaml_cases(rng: random.Random, n: int) -> dict[str, Any]:
    scalars = list(SCALAR_SEEDS)
    for _ in range(n):
        scalars.append(mutate_scalar(rng, rng.choice(SCALAR_SEEDS)))
    docs = [f"k: {s}\n" for s in dict.fromkeys(scalars)] + YAML_DOCS
    out = []
    for doc in docs:
        try:
            data = yaml.safe_load(doc)
        except Exception:  # noqa: BLE001 - any refusal counts
            out.append({"yaml": doc, "ok": False})
            continue
        case: dict[str, Any] = {"yaml": doc, "ok": True, "value": tag(data)}
        if isinstance(data, dict):
            try:
                case["fingerprint"] = browser_kit.fingerprint(data)
            except Exception:  # noqa: BLE001 - mixed keys can't be sorted
                case["fingerprint"] = None
        out.append(case)
    adapters = [
        {"name": p.parent.name, "yaml": p.read_text(), "lock": (p.parent / "selectors.lock").read_text()}
        for p in sorted(ADAPTERS.glob("*/selectors.yaml"))
    ]
    return {"docs": out, "adapters": adapters}


def selectors_cases() -> list[dict[str, Any]]:
    docs = [
        {"version": 1, "verified_at": "2026-10-04", "results": {"ready": "#r"}},
        {"version": "2", "verified_at": date(2026, 1, 2), "consent": ["a"], "challenge": []},
        {"version": 1.0, "verified_at": datetime(2026, 1, 2)},
        {"version": 1.5, "verified_at": "2026-10-04"},
        {"version": True, "verified_at": "2026-10-04"},
        {"version": 1, "verified_at": "2026-13-04"},
        {"version": 1, "verified_at": datetime(2026, 1, 2, 3)},
        {"version": 1},
        {"verified_at": "2026-10-04"},
        {"version": 1, "verified_at": "2026-10-04", "consent": "x"},
        {"version": 1, "verified_at": "2026-10-04", "consent": [1]},
        {"version": 1, "verified_at": "2026-10-04", "start": {"ready": "x", "list": [1, 2]}, "n": None},
    ]
    paths = ["results.ready", "results.item", "start.ready", "start", "version", "verified_at", "consent", "n", "n.x",
             "start.list", "results"]
    out = []
    for doc in docs:
        try:
            sel = browser_kit.Selectors.model_validate(doc)
        except ValidationError:
            out.append({"value": tag(doc), "ok": False})
            continue
        lookups = []
        for path in paths:
            try:
                lookups.append({"path": path, "value": tag(sel.at(path))})
            except Exception as exc:  # noqa: BLE001 - NotConfigured
                lookups.append({"path": path, "error": str(exc)})
        out.append({"value": tag(doc), "ok": True, "version": sel.version, "lookups": lookups})
    return out


# ---------- HTML ----------

PAGES = [
    ("revimg_yandex/fixtures/2026-10-04_sites_eiffel.html", "revimg_yandex", "https://yandex.com/images/search"),
    ("revimg_yandex/fixtures/2026-10-04_sites_noise.html", "revimg_yandex", "https://yandex.com/images/search"),
    ("revimg_yandex/fixtures/2026-10-04_results_eiffel.html", "revimg_yandex", "https://yandex.com/images/search"),
    ("revimg_google_lens/fixtures/2026-10-04_exact_eiffel.html", "revimg_google_lens", "https://www.google.com/search?q=x"),
    ("revimg_google_lens/fixtures/2026-10-04_exact_noise.html", "revimg_google_lens", "https://www.google.com/search"),
    ("web_search/fixtures/2026-12-18_results_cafe_sperl.html", "web_search", "https://html.duckduckgo.com/html/"),
    ("web_search/fixtures/2026-12-18_no_results.html", "web_search", "https://html.duckduckgo.com/html/"),
]
TAGS = ["div", "p", "span", "a", "ul", "li", "b", "section", "template", "table", "tr", "td", "img", "svg", "Rect"]
CLASSES = ["a", "b", "c", "A", "r", "r--ad", "item"]
SELECTORS = [
    "div", "p", "a", ".a", ".A", "#x", "#X", "div p", "div > p", "p + span", "p ~ b", "li.item", "ul li:first-child",
    "li:last-child", "li:nth-child(2n+1)", "li:nth-of-type(2)", "p:empty", ":root", "a[href]", "a[href^='/goto']",
    "a[href$='.png']", "a[href*=x]", "[data-x=v]", "[data-x=V i]", "[type=TEXT]", "[class~=b]", "[lang|=en]",
    ".item:not(.r--ad)", "div:has(> a)", "section:has(b)", "td", "tr td", "rect", "svg rect", "*", "div, p", "span:only-child",
    "p:is(.a, .b)", "b:first-of-type", "li:nth-last-child(1)", "template p",
]


def random_html(rng: random.Random, depth: int = 0) -> str:
    out = []
    for _ in range(rng.randint(0, 4 if depth < 3 else 1)):
        r = rng.random()
        if r < 0.3:
            out.append(rng.choice(["text", " ", "é  x", "\n", "a&amp;b", "😀", "x\u00a0y", "<!-- c -->", "&lt;p&gt;"]))
            continue
        t = rng.choice(TAGS)
        attrs = []
        if rng.random() < 0.5:
            attrs.append(f'class="{" ".join(rng.sample(CLASSES, rng.randint(1, 2)))}"')
        if rng.random() < 0.2:
            attrs.append(f"id={rng.choice(['x', 'X', 'y'])}")
        if t in ("a", "img") or rng.random() < 0.1:
            attr = "href" if t != "img" else "src"
            attrs.append(f'{attr}="{rng.choice(["/goto?u=1", "x.png", "//cdn.example/x", " ", "", "../up", "http://[::1]/a", "#f", "?q=1", "mailto:a@b"])}"')
        if rng.random() < 0.1:
            attrs.append(f"data-x={rng.choice(['v', 'V'])}")
        if rng.random() < 0.1:
            attrs.append(f"type={rng.choice(['text', 'TEXT'])}")
        if rng.random() < 0.05:
            attrs.append("lang=en-GB")
        open_tag = f"<{t}{' ' if attrs else ''}{' '.join(attrs)}>"
        if t == "img":
            out.append(open_tag)
            continue
        close = f"</{t}>" if rng.random() < 0.9 else ""
        out.append(open_tag + random_html(rng, depth + 1) + close)
    return "".join(out)


def node_text(node: Any) -> str:
    return " ".join(node.text(deep=True, separator=" ").split())


def html_cases(rng: random.Random, n: int) -> dict[str, Any]:
    pages = []
    for rel, adapter, base in PAGES:
        sel = browser_kit.load_selectors(str(ADAPTERS / adapter / "adapter.py"))
        html = (ADAPTERS / rel).read_text()
        item = sel.at("results.item")
        fields = sel.at("results.fields")
        rows = browser_kit.extract_items(html, item, fields, base_url=base)
        pages.append({"adapter": adapter, "html": html, "base_url": base, "item": item, "fields": fields, "rows": rows})
    docs = []
    for i in range(n):
        body = random_html(rng)
        html = ("<!DOCTYPE html>" if i % 2 else "") + f"<html><body>{body}</body></html>"
        parser = LexborHTMLParser(html)
        queries = []
        for selector in rng.sample(SELECTORS, 6):
            nodes = parser.css(selector)
            queries.append({"selector": selector, "count": len(nodes), "texts": [node_text(x) for x in nodes][:5]})
        fields = {
            "href": {"sel": "a", "attr": "href"},
            "src": {"sel": "img", "attr": "src"},
            "self": {"sel": "", "attr": "class"},
            "text": {"sel": "", "text": True},
            "first": {"sel": ".a", "text": True},
        }
        item = rng.choice(["div", "li", "p, span", ".a", "section"])
        try:
            rows = browser_kit.extract_items(html, item, fields, base_url="https://example.org/a/b?q=1")
            extract: Any = {"item": item, "rows": rows}
        except ValueError as exc:
            extract = {"item": item, "error": str(exc)}
        docs.append({"html": html, "queries": queries, "extract": extract, "fields": fields})
    return {"pages": pages, "docs": docs}


def selector_files() -> dict[str, str]:
    return {p.parent.name: p.read_text() for p in sorted(ADAPTERS.glob("*/selectors.yaml"))}


# ---------- urljoin ----------

URL_PARTS = ["", "/", "//", "a", "../", "./", "..", ".", "?q=1", "#f", ";p", "http:", "https://h", "//h:80", "x/y",
             "mailto:", "%2e", "[::1]", "//[::1", "//h]", " ", "\t", "\n", "ftp://f/", "a:b", "//ü.com", "//℀/x",
             "file:///", "data:x", "javascript:1", "HTTP://H/"]
BASES = ["https://example.org/a/b/c?q=1#x", "https://example.org", "https://example.org/a/", "http://h/a;p?q",
         "", "file:///tmp/x", "mailto:x@y", "https://yandex.com/images/search", "//h/a"]


def urljoin_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    out = []
    for _ in range(n):
        base = rng.choice(BASES)
        url = "".join(rng.choice(URL_PARTS) for _ in range(rng.randint(0, 4)))
        try:
            out.append({"base": base, "url": url, "joined": urljoin(base, url)})
        except ValueError:
            out.append({"base": base, "url": url, "joined": None})
    return out


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--fuzz", type=int, default=1)
    ap.add_argument("--seed", type=int, default=13)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    k = args.fuzz
    rng = random.Random(args.seed)
    write(args.out, "meta.json", meta_cases(rng, 400 * k))
    write(args.out, "config.json", config_cases(rng, 200 * k))
    write(args.out, "case_kit.json", case_kit_cases(rng, 120 * k))
    write(args.out, "inputs.json", input_cases(rng, 200 * k))
    write(args.out, "yaml.json", yaml_cases(rng, 400 * k))
    write(args.out, "selectors.json", {"cases": selectors_cases(), "files": selector_files()})
    write(args.out, "html.json", html_cases(rng, 150 * k))
    write(args.out, "urljoin.json", urljoin_cases(rng, 600 * k))


if __name__ == "__main__":
    main()
