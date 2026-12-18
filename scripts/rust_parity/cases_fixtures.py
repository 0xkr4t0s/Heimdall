"""Parity fixtures for the `heimdall-cases` crate (card R15, ADR-0043), written by the Python reference.

Files the crate reads, in `crates/heimdall-cases/tests/fixtures/`:

- `pure.json`: what the reference's pure helpers answer, on hand-picked and seeded random inputs:
  `_clean_tags`, `str.strip` of a title, `_note_title`, `segments` (the snippet runs of a
  `ts_headline`), and the search cursor (`_encode_cursor`, and `_decode_cursor`'s offset or its 400).
- `scenario.json`: the case, note and search routes (`api/routes/cases.py`, `api/routes/search.py`)
  driven through FastAPI over a scratch database that holds made-up seed rows (cases, notes,
  entities and statements, evidence text, job results): every request and answer, then the audit
  rows the requests left. The scenario runs twice, on two fresh databases, and whatever differs
  between the runs (ids and times the requests made) is written as a `{{kind:n}}` variable, with
  the masking of the API recording (`contract_api.py`), so the file is in the format of
  `heimdall-contract`'s recording and is compared with its harness. The seed rows have fixed ids
  and times; the crate's test inserts the same `seed` statements before it replays.

Needs the Postgres of `deploy/docker-compose.test.yml` (PostGIS, the two Heimdall roles). From
`backend/`:

    uv run --python 3.12 python ../scripts/rust_parity/cases_fixtures.py

`--check` writes nothing and fails when the committed files differ. Every value is made up and the
random inputs come from a fixed seed, so a rerun writes the same files.
"""

# Test inputs: look-alike and whitespace characters on purpose, a seeded RNG, and seed SQL built
# from made-up constants.
# ruff: noqa: E501, PT017, RUF001, S311, S608

from __future__ import annotations

import asyncio
import base64
import json
import random
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import httpx
from alembic.config import Config
from fastapi import FastAPI
from fastapi.exceptions import RequestValidationError
from sqlalchemy import text
from starlette.exceptions import HTTPException as StarletteHTTPException

from alembic import command
from heimdall.api.deps import current_operator
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation
from heimdall.api.routes import cases as case_routes
from heimdall.api.routes import search as search_routes
from heimdall.cases import service as case_service
from heimdall.core.db import Database
from heimdall.search import service as search_service

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import contract_api as rec  # noqa: E402
from store_fixtures import APP_URL, OWNER_URL, SUPER_URL  # noqa: E402

ROOT = HERE.parents[1]
OUT = ROOT / "crates" / "heimdall-cases" / "tests" / "fixtures"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_cases"
START, STOP = "\ue000", "\ue001"

# Characters the helpers treat specially: Python's whitespace (with the four separators Rust's
# `char::is_whitespace` leaves out), line breaks `splitlines` knows, the markers `_note_title` strips,
# letters whose lower case is longer or depends on context, and the search markers.
POOL = (
    list("abcXYZ019 #>*-_.,;:!?\"'")
    + list(
        "\t\n\r\x0b\x0c\x1c\x1d\x1e\x1f\x85\xa0\u1680\u2000\u2007\u200a\u200b\u2028\u2029\u202f\u205f\u3000\u180e\ufeff"
    )
    + list("İIΣσςẞßǅÅΩKﬁ")
    + ["е", "ö", "日", "🙂", "\u0301", START, STOP]
)
RNG = random.Random(20261218)


def rand_text(n: int) -> str:
    return "".join(RNG.choice(POOL) for _ in range(RNG.randint(0, n)))


# --- pure ---------------------------------------------------------------------------------------

TAG_CASES: list[list[str]] = [
    [],
    ["Media", "media", " "],
    ["  Port ", "PORT", "port", "Harbour"],
    ["", "\t", "\u3000"],
    ["\x1cA\x1f", "a"],
    ["İstanbul", "ISTANBUL", "istanbul"],
    ["ΟΔΟΣ", "οδος", "ὈΔΌΣ"],
    ["ẞ", "ß", "SS"],
    ["ǅ", "ǆ", "Ǆ"],
    ["\u200btag\u200b", "tag"],
    ["\ufefftag", "tag"],
    ["a b", "A  B", "a b"],
]

TITLE_CASES = [
    "",
    " x ",
    "\t\nTitle\r\n",
    "\x1c\x1dSep\x1e\x1f",
    "\u200bZero\u200b",
    "\ufeffBom",
    "\u3000Ideo\u3000",
    "\x85Nel\xa0",
]

NOTE_CASES = [
    "",
    "# Berth 7\n\nCrane signage near the grain terminal.",
    "\n\n   \n## > * - Heading",
    "#>*- ",
    "- - - item",
    "plain line\nsecond",
    "first\r\nsecond",
    "first\rsecond",
    "a\u2028b",
    "a\x1cb",
    "a\x85b",
    "\x0bfirst\x0csecond",
    "x" * 120,
    "y" * 121,
    "#" + "é" * 130,
    "🙂" * 125,
    "  #  spaced  ",
    "\u3000# ideographic",
    "#\u3000ideographic after",
    "**bold** title",
    ">quote",
    "\t\t- tab item",
]

HEADLINE_CASES = [
    "",
    "plain words",
    f"{START}Volna{STOP}",
    f"Tug {START}Volna{STOP}, berth",
    f"a {START}one{STOP} b {START}two{STOP} c",
    f"{START}{STOP}",
    f"stray {STOP} stop",
    f"{START}open but not closed",
    f"x{START}a{START}b{STOP}y",
    f"  many \n\t spaces {START}  m  a  {STOP}  \u3000 end ",
    f"{START}\x1c{STOP}",
    f"a\u2028b{START}c\xa0d{STOP}e",
    f"{STOP}{STOP}{START}{STOP}{STOP}",
]

CURSOR_PAIRS: list[tuple[str, str]] = [
    ("", "volna"),
    ("not base64!", "volna"),
    ("W10=", "volna"),  # []
]


def b64(value: Any) -> str:
    return base64.urlsafe_b64encode(json.dumps(value).encode()).decode()


def decode(cursor: str, q: str) -> int | None:
    try:
        return int(search_routes._decode_cursor(cursor, q))
    except Problem as exc:
        assert exc.status == 400
        return None


def cursor_cases() -> list[dict[str, Any]]:
    values: list[tuple[str, str]] = list(CURSOR_PAIRS)
    for v in (
        [0, "volna"],
        [20, "volna"],
        [-1, "volna"],
        [2, "other"],
        [2.0, "volna"],
        [True, "volna"],
        [False, "volna"],
        ["2", "volna"],
        [2, "volna", 3],
        [2],
        {"a": 1, "b": 2},
        "ab",
        2,
        None,
        [None, "volna"],
        [9223372036854775807, "volna"],
        [3, "Volna"],
        [4, "вол на"],
    ):
        q = "вол на" if v == [4, "вол на"] else "volna"
        values.append((b64(v), q))
    values += [
        (base64.urlsafe_b64encode(b'[5, "volna"]').decode().rstrip("="), "volna"),  # padding dropped
        (base64.urlsafe_b64encode(json.dumps([6, "volna"]).encode("utf-16")).decode(), "volna"),
        (" " + b64([7, "volna"]) + "\n", "volna"),
        (b64([8, "volna"]).replace("=", ""), "volna"),
        ("WzksICJ2b2xuYSJd", "volna"),  # [9, "volna"]
        ("W zksI CJ2b2xu YSJd", "volna"),
        ("Wzk$sICJ2b2xuYSJd", "volna"),
    ]
    return [{"cursor": c, "q": q, "offset": decode(c, q)} for c, q in values]


def pure_fixture(n: int = 400) -> dict[str, Any]:
    tags = TAG_CASES + [[rand_text(8) for _ in range(RNG.randint(0, 5))] for _ in range(n)]
    titles = TITLE_CASES + [rand_text(12) for _ in range(n)]
    notes = NOTE_CASES + [rand_text(40) for _ in range(n * 3 // 2)]
    headlines = HEADLINE_CASES + [rand_text(40) for _ in range(n * 3 // 2)]
    encode = [(o, q) for o in (0, 2, 20, 120) for q in ("volna", "вол на", '"a" -b', "🙂")]
    return {
        "clean_tags": [{"tags": t, "out": case_service._clean_tags(t)} for t in tags],
        "strip": [{"text": t, "out": t.strip()} for t in titles],
        "note_title": [{"body": b, "out": search_service._note_title(b)} for b in notes],
        "segments": [
            {"headline": h, "out": [[s.text, s.match] for s in search_service.segments(h)]} for h in headlines
        ],
        "encode_cursor": [
            {"offset": o, "q": q, "out": search_routes._encode_cursor(o, q)} for o, q in encode
        ],
        "decode_cursor": cursor_cases(),
    }


# --- seed ---------------------------------------------------------------------------------------

CASE_A, CASE_B, CASE_C = (
    "01JF0000000000000000000CA1",
    "01JF0000000000000000000CB2",
    "01JF0000000000000000000CC3",
)
T0 = "2026-01-05 10:00:00+00"


def q(value: Any) -> str:
    """A SQL literal for a made-up seed value."""
    if value is None:
        return "NULL"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int | float):
        return repr(value)
    if isinstance(value, tuple):  # a text[]
        return "ARRAY[" + ", ".join(q(v) for v in value) + "]::text[]"
    if isinstance(value, dict | list):
        return q(json.dumps(value, ensure_ascii=False)) + "::jsonb"
    return "'" + str(value).replace("'", "''") + "'"


def insert(table: str, row: dict[str, Any]) -> str:
    cols = ", ".join(f'"{c}"' for c in row)
    return f"INSERT INTO {table} ({cols}) VALUES ({', '.join(q(v) for v in row.values())})"


def at(minute: int, micro: int = 0) -> str:
    return f"2026-01-05 10:{minute:02d}:00.{micro:06d}+00"


def seed() -> list[str]:
    sql: list[str] = []
    for cid, title, minute in (
        (CASE_A, "Harbour fire", 1),
        (CASE_B, "Unrelated", 2),
        (CASE_C, "Locked case", 3),
    ):
        row = {
            "id": cid,
            "title": title,
            "description": "seeded",
            "tags": ("seed",),
            "created_at": at(minute),
            "updated_at": at(minute),
        }
        sql.append(insert('core."case"', row))
    notes = [
        (CASE_A, "# Berth 7\n\nCrane signage near the grain terminal.", 10),
        (CASE_B, "A terminal in another case.", 11),
        (CASE_A, "\n\n  ## > - Vessel sighting at the terminal " + "long " * 40, 12),
        (CASE_A, "Vessel sighting one", 13),
        (CASE_A, "Vessel sighting two\r\nsecond line", 14),
        (CASE_A, "Vessel sighting three", 15),
        (CASE_A, "Пароход Волна у причала", 16),
        (CASE_A, "Tug *Volna* left berth 7 at dawn; the tugs were running late.", 17),
    ]
    for i, (cid, body, minute) in enumerate(notes):
        sql.append(
            insert(
                "core.note",
                {
                    "id": f"01JF00000000000000000NOTE{i}",
                    "case_id": cid,
                    "body_md": body,
                    "created_at": at(minute),
                    "updated_at": at(minute, i),
                },
            )
        )
    # Entities and their statements.
    entities = [
        ("hd-u-01JF00000000000000000ENT01", CASE_A, "Vessel", "Grain Runner", None, 20),
        ("hd-u-01JF00000000000000000ENT02", CASE_A, "Person", "Grain Proposal", None, 21),
        ("hd-u-01JF00000000000000000ENT03", CASE_A, "HdWebResult", "Fire at the terminal", None, 22),
        (
            "hd-u-01JF00000000000000000ENT04",
            CASE_A,
            "Person",
            "Merged Grain",
            "hd-u-01JF00000000000000000ENT01",
            23,
        ),
        ("hd-u-01JF00000000000000000ENT05", CASE_B, "Organization", "", None, 24),
        ("hd-u-01JF00000000000000000ENT06", CASE_A, "Person", "Jo Volna", None, 25),
    ]
    for eid, cid, schema, caption, merged, minute in entities:
        sql.append(
            insert(
                "graph.entity",
                {
                    "id": eid,
                    "case_id": cid,
                    "schema": schema,
                    "base_schema": schema,
                    "caption": caption,
                    "merged_into": merged,
                    "created_at": at(minute),
                    "updated_at": at(minute),
                },
            )
        )
    statements = [
        ("hd-u-01JF00000000000000000ENT01", CASE_A, "name", "name", "Grain Runner", "operator", None, None),
        (
            "hd-u-01JF00000000000000000ENT01",
            CASE_A,
            "imoNumber",
            "identifier",
            "IMO 9074729",
            "operator",
            None,
            None,
        ),
        (
            "hd-u-01JF00000000000000000ENT01",
            CASE_A,
            "notes",
            "text",
            "Seen at the grain terminal",
            "operator",
            None,
            None,
        ),
        ("hd-u-01JF00000000000000000ENT02", CASE_A, "name", "name", "Grain Proposal", "ai", "proposed", None),
        (
            "hd-u-01JF00000000000000000ENT02",
            CASE_A,
            "notes",
            "text",
            "accepted grain note",
            "ai",
            "accepted",
            None,
        ),
        (
            "hd-u-01JF00000000000000000ENT02",
            CASE_A,
            "alias",
            "name",
            "rejected grain alias",
            "ai",
            "rejected",
            None,
        ),
        (
            "hd-u-01JF00000000000000000ENT03",
            CASE_A,
            "title",
            "string",
            "Fire at the terminal",
            "operator",
            None,
            None,
        ),
        (
            "hd-u-01JF00000000000000000ENT03",
            CASE_A,
            "canonicalUrl",
            "url",
            "https://news.example/fire",
            "operator",
            None,
            None,
        ),
        (
            "hd-u-01JF00000000000000000ENT03",
            CASE_A,
            "summary",
            "text",
            "retracted fire summary",
            "operator",
            None,
            "2026-01-05 11:00:00+00",
        ),
        (
            "hd-u-01JF00000000000000000ENT03",
            CASE_A,
            "publisher",
            "entity",
            "hd-u-01JF00000000000000000ENT06",
            "operator",
            None,
            None,
        ),
        ("hd-u-01JF00000000000000000ENT04", CASE_A, "name", "name", "Merged Grain", "operator", None, None),
        (
            "hd-u-01JF00000000000000000ENT05",
            CASE_B,
            "name",
            "name",
            "Terminal Holdings",
            "adapter",
            None,
            None,
        ),
        ("hd-u-01JF00000000000000000ENT06", CASE_A, "name", "name", "Jo Volna", "operator", None, None),
        ("hd-u-01JF00000000000000000ENT06", CASE_A, "alias", "name", "Volna", "operator", None, None),
        ("hd-u-01JF00000000000000000ENT06", CASE_A, "alias", "name", "J. Volna", "operator", None, None),
    ]
    for i, (eid, cid, prop, ptype, value, origin, ai_status, retracted) in enumerate(statements):
        sql.append(
            insert(
                "graph.statement",
                {
                    "id": 1000 + i,
                    "key": f"{i:040d}",
                    "entity_id": eid,
                    "case_id": cid,
                    "prop": prop,
                    "prop_type": ptype,
                    "value": value,
                    "origin": origin,
                    "ai_status": ai_status,
                    "retracted_at": retracted,
                    "observed_at": T0,
                    "first_seen": T0,
                    "last_seen": T0,
                },
            )
        )
    # Evidence with search text.
    ocr = "ПОРТ ОДЕСА\nGrain Terminal 3\nميناء"
    items = [
        ("a" * 64, CASE_A, "image/png", None, "upload", None, None, None, None, None, 30),
        (
            "b" * 64,
            CASE_A,
            "text/plain",
            "frame.ocr.txt",
            "derived",
            "media_ocr",
            "a" * 64,
            {"op": "ocr"},
            ocr,
            None,
            31,
        ),
        (
            "c" * 64,
            CASE_A,
            "text/vtt",
            "clip.vtt",
            "derived",
            "media_transcribe",
            "a" * 64,
            {"op": "transcribe"},
            "The tugs were running late at the grain terminal. Smoke over berth seven.",
            None,
            32,
        ),
        (
            "d" * 64,
            CASE_A,
            "text/plain",
            None,
            "upload",
            None,
            None,
            None,
            "Harbour log: tug Volna sighted near the terminal",
            None,
            33,
        ),
        (
            "e" * 64,
            CASE_A,
            "text/plain",
            "deleted.txt",
            "upload",
            None,
            None,
            None,
            "deleted terminal text",
            "2026-01-05 12:00:00+00",
            34,
        ),
        (
            "f" * 64,
            CASE_B,
            "text/html",
            "page.html",
            "adapter",
            "capture_page",
            None,
            {"note": "no op"},
            "Terminal page from another case",
            None,
            35,
        ),
        (
            "d" * 64,
            CASE_B,
            "text/plain",
            "same-bytes.txt",
            "upload",
            None,
            None,
            None,
            "Harbour log: tug Volna sighted near the terminal",
            None,
            36,
        ),
    ]
    for sha, cid, mime, name, origin, adapter, derived, transform, txt, deleted, minute in items:
        sql.append(
            insert(
                "evidence.item",
                {
                    "sha256": sha,
                    "case_id": cid,
                    "size": 10,
                    "mime": mime,
                    "original_name": name,
                    "captured_at": at(minute),
                    "origin": origin,
                    "adapter": adapter,
                    "derived_from_sha256": derived,
                    "transform": transform,
                    "text_content": txt,
                    "deleted_at": deleted,
                    "tombstone_reason": "wrong frame" if deleted else None,
                },
            )
        )
    # Jobs and results.
    jobs = [("01JF000000000000000000JOB1", CASE_A), ("01JF000000000000000000JOB2", CASE_B)]
    for jid, cid in jobs:
        sql.append(
            insert(
                "jobs.job",
                {"id": jid, "case_id": cid, "input": {}, "status": "succeeded", "created_at": at(40)},
            )
        )
    runs = [
        ("01JF000000000000000000RUN1", "01JF000000000000000000JOB1", "revimg_yandex"),
        ("01JF000000000000000000RUN2", "01JF000000000000000000JOB1", "media_ocr"),
        ("01JF000000000000000000RUN3", "01JF000000000000000000JOB2", "web_search"),
    ]
    for rid, jid, adapter in runs:
        sql.append(
            insert(
                "jobs.adapter_run",
                {
                    "id": rid,
                    "job_id": jid,
                    "adapter": adapter,
                    "adapter_version": "1.0.0",
                    "config_hash": "0" * 64,
                    "input": {},
                    "queue": "default",
                    "status": "succeeded",
                },
            )
        )
    results = [
        (
            "01JF000000000000000000RES1",
            "01JF000000000000000000RUN1",
            "RevImgHit",
            {"title": "Fire at the grain terminal", "page_url": "https://news.example/fire", "rank": 1},
            41,
        ),
        (
            "01JF000000000000000000RES2",
            "01JF000000000000000000RUN2",
            "OcrText",
            {"text": "Grain Terminal 3", "lines": []},
            42,
        ),
        (
            "01JF000000000000000000RES3",
            "01JF000000000000000000RUN1",
            "RevImgHit",
            {"title": "Vessel Volna", "nested": {"deep": ["terminal crane", 3, True, None]}, "n": 2.5},
            43,
        ),
        (
            "01JF000000000000000000RES4",
            "01JF000000000000000000RUN3",
            "WebHit",
            {"title": "Terminal news elsewhere", "snippet": "grain prices"},
            44,
        ),
    ]
    for rid, run, kind, payload, minute in results:
        sql.append(
            insert(
                "jobs.run_result",
                {"id": rid, "run_id": run, "kind": kind, "payload": payload, "created_at": at(minute)},
            )
        )
    return sql


# --- scenario -----------------------------------------------------------------------------------


def app_for(db: Database) -> FastAPI:
    app = FastAPI()
    app.state.heimdall = SimpleNamespace(db=db)
    app.add_exception_handler(Problem, handle_problem)  # type: ignore[arg-type]
    app.add_exception_handler(RequestValidationError, handle_validation)  # type: ignore[arg-type]
    app.add_exception_handler(StarletteHTTPException, handle_http)  # type: ignore[arg-type]
    app.include_router(case_routes.router, prefix="/api")
    app.include_router(search_routes.router, prefix="/api")
    app.dependency_overrides[current_operator] = lambda: None
    return app


MISSING = "01HZX0000000000000000000ZZ"


def steps() -> list[dict[str, Any]]:
    """The requests, in order. `{name}` in a path or body is the id an earlier answer gave."""
    long_title = "T" * 300
    s: list[dict[str, Any]] = []

    def add(
        name: str,
        method: str,
        path: str,
        *,
        json_body: Any = ...,
        raw: tuple[str, str] | None = None,
        query: list[tuple[str, str]] | None = None,
        save: str | None = None,
    ) -> None:
        s.append(
            {
                "name": name,
                "method": method,
                "path": path,
                "json": json_body,
                "raw": raw,
                "query": query or [],
                "save": save,
            }
        )

    # Cases.
    add("cases/list-seeded", "GET", "/api/cases")
    add(
        "cases/create",
        "POST",
        "/api/cases",
        json_body={
            "title": "  New fire\t",
            "description": "d",
            "tags": ["Media", "media", " ", "Port", "İzmir"],
        },
        save="new",
    )
    add("cases/create-defaults", "POST", "/api/cases", json_body={"title": "x"}, save="bare")
    add(
        "cases/create-local",
        "POST",
        "/api/cases",
        json_body={"title": "\x1cSep\x1f", "llm_policy": "local_only", "tags": []},
        save="local",
    )
    add("cases/create-blank-title", "POST", "/api/cases", json_body={"title": "   "}, save="blank")
    add("cases/create-long-title", "POST", "/api/cases", json_body={"title": long_title})
    add(
        "cases/create-too-long",
        "POST",
        "/api/cases",
        json_body={"title": long_title + "T", "description": "d" * 20001},
    )
    add("cases/create-empty-title", "POST", "/api/cases", json_body={"title": ""})
    add("cases/create-no-title", "POST", "/api/cases", json_body={})
    add(
        "cases/create-wrong-types",
        "POST",
        "/api/cases",
        json_body={"title": 7, "description": None, "tags": "x", "llm_policy": "any"},
    )
    add(
        "cases/create-bad-tags",
        "POST",
        "/api/cases",
        json_body={"title": "t", "tags": ["ok", 3, None, ["x"]]},
    )
    add(
        "cases/create-too-many-tags",
        "POST",
        "/api/cases",
        json_body={"title": "t", "tags": [str(i) for i in range(51)]},
    )
    add(
        "cases/create-extra-field",
        "POST",
        "/api/cases",
        json_body={"title": "Extra", "status": "archived", "noisy_actions": True, "id": "nope"},
    )
    add("cases/create-list-body", "POST", "/api/cases", json_body=[{"title": "x"}])
    add("cases/create-null-body", "POST", "/api/cases", json_body=None)
    add("cases/create-no-body", "POST", "/api/cases")
    add("cases/create-not-json", "POST", "/api/cases", raw=("text/plain", '{"title": "x"}'))
    add("cases/create-bad-json", "POST", "/api/cases", raw=("application/json", '{"title": "x"'))
    add(
        "cases/create-json-suffix",
        "POST",
        "/api/cases",
        raw=("application/vnd.api+json", '{"title": "suffix"}'),
    )
    add(
        "cases/create-dup-keys",
        "POST",
        "/api/cases",
        raw=("application/json", '{"title": "first", "title": "second"}'),
    )
    add("cases/get", "GET", "/api/cases/{new}")
    add("cases/get-seeded", "GET", f"/api/cases/{CASE_A}")
    add("cases/get-missing", "GET", f"/api/cases/{MISSING}")
    add(
        "cases/update-title",
        "PATCH",
        "/api/cases/{new}",
        json_body={"title": " Renamed ", "noisy_actions": True},
    )
    add(
        "cases/update-description",
        "PATCH",
        "/api/cases/{new}",
        json_body={"description": "", "tags": ["B", "b", "a"]},
    )
    add("cases/update-nothing", "PATCH", "/api/cases/{new}", json_body={})
    add(
        "cases/update-nulls",
        "PATCH",
        "/api/cases/{new}",
        json_body={
            "title": None,
            "description": None,
            "tags": None,
            "status": None,
            "noisy_actions": None,
            "llm_policy": None,
        },
    )
    add("cases/update-policy", "PATCH", "/api/cases/{new}", json_body={"llm_policy": "disabled"})
    add("cases/update-bad-policy", "PATCH", "/api/cases/{new}", json_body={"llm_policy": "default"})
    add(
        "cases/update-bad-all",
        "PATCH",
        "/api/cases/{new}",
        json_body={
            "title": "",
            "description": 3,
            "tags": [1],
            "status": "closed",
            "noisy_actions": "maybe",
            "llm_policy": 0,
        },
    )
    add("cases/update-lax-bool", "PATCH", "/api/cases/{bare}", json_body={"noisy_actions": "yes"})
    add("cases/update-lax-bool-int", "PATCH", "/api/cases/{bare}", json_body={"noisy_actions": 0})
    add("cases/update-bool-float", "PATCH", "/api/cases/{bare}", json_body={"noisy_actions": 1.5})
    add("cases/update-reopen-open", "PATCH", "/api/cases/{bare}", json_body={"status": "open"})
    add(
        "cases/archive",
        "PATCH",
        "/api/cases/{local}",
        json_body={"status": "archived", "title": "Archived local"},
    )
    add("cases/archive-again", "PATCH", "/api/cases/{local}", json_body={"status": "archived"})
    add("cases/update-missing", "PATCH", f"/api/cases/{MISSING}", json_body={"title": "x"})
    add("cases/update-missing-bad-body", "PATCH", f"/api/cases/{MISSING}", json_body={"title": ""})
    add("cases/update-no-body", "PATCH", "/api/cases/{new}")
    add("cases/list", "GET", "/api/cases")
    add("cases/list-open", "GET", "/api/cases", query=[("status", "open")])
    add("cases/list-archived", "GET", "/api/cases", query=[("status", "archived")])
    add("cases/list-bad-status", "GET", "/api/cases", query=[("status", "closed")])
    add("cases/list-empty-status", "GET", "/api/cases", query=[("status", "")])
    add("cases/list-two-status", "GET", "/api/cases", query=[("status", "closed"), ("status", "archived")])
    # Notes.
    add(
        "notes/create",
        "POST",
        "/api/cases/{new}/notes",
        json_body={"body_md": "# Berth 9\nTug Volna again"},
        save="note1",
    )
    add(
        "notes/create-second",
        "POST",
        "/api/cases/{new}/notes",
        json_body={"body_md": "\u00e9t\u00e9 🙂 " * 3},
        save="note2",
    )
    add(
        "notes/create-on-entity",
        "POST",
        f"/api/cases/{CASE_A}/notes",
        json_body={"body_md": "on the vessel", "entity_id": "hd-u-01JF00000000000000000ENT01"},
        save="note3",
    )
    add(
        "notes/create-on-merged-entity",
        "POST",
        f"/api/cases/{CASE_A}/notes",
        json_body={"body_md": "on merged", "entity_id": "hd-u-01JF00000000000000000ENT04"},
        save="note4",
    )
    add(
        "notes/create-on-foreign-entity",
        "POST",
        f"/api/cases/{CASE_A}/notes",
        json_body={"body_md": "x", "entity_id": "hd-u-01JF00000000000000000ENT05"},
    )
    add(
        "notes/create-on-missing-entity",
        "POST",
        f"/api/cases/{CASE_A}/notes",
        json_body={"body_md": "x", "entity_id": MISSING},
    )
    add(
        "notes/create-null-entity",
        "POST",
        "/api/cases/{new}/notes",
        json_body={"body_md": "null entity", "entity_id": None},
        save="note5",
    )
    add("notes/create-empty", "POST", "/api/cases/{new}/notes", json_body={"body_md": ""})
    add(
        "notes/create-wrong-types", "POST", "/api/cases/{new}/notes", json_body={"body_md": 5, "entity_id": 7}
    )
    add("notes/create-too-long", "POST", "/api/cases/{new}/notes", json_body={"body_md": "z" * 200001})
    add("notes/create-missing-case", "POST", f"/api/cases/{MISSING}/notes", json_body={"body_md": "x"})
    add("notes/create-missing-case-bad-body", "POST", f"/api/cases/{MISSING}/notes", json_body={})
    add(
        "notes/update",
        "PATCH",
        "/api/notes/{note1}",
        json_body={"body_md": "# Berth 9 signage\nTug Volna again"},
    )
    add("notes/update-empty", "PATCH", "/api/notes/{note1}", json_body={"body_md": ""})
    add("notes/update-no-field", "PATCH", "/api/notes/{note1}", json_body={"entity_id": "x"})
    add("notes/update-missing", "PATCH", f"/api/notes/{MISSING}", json_body={"body_md": "x"})
    add("notes/list", "GET", "/api/cases/{new}/notes")
    add("notes/list-seeded", "GET", f"/api/cases/{CASE_A}/notes")
    add(
        "notes/list-of-entity",
        "GET",
        f"/api/cases/{CASE_A}/notes",
        query=[("entity_id", "hd-u-01JF00000000000000000ENT01")],
    )
    add("notes/list-of-missing-entity", "GET", f"/api/cases/{CASE_A}/notes", query=[("entity_id", "nope")])
    add("notes/list-of-empty-entity", "GET", f"/api/cases/{CASE_A}/notes", query=[("entity_id", "")])
    add("notes/list-missing-case", "GET", f"/api/cases/{MISSING}/notes")
    add("notes/delete", "DELETE", "/api/notes/{note2}")
    add("notes/delete-again", "DELETE", "/api/notes/{note2}")
    add("notes/delete-missing", "DELETE", f"/api/notes/{MISSING}")
    # Deleting cases.
    add("cases/delete-with-notes", "DELETE", "/api/cases/{new}")
    add("cases/get-deleted", "GET", "/api/cases/{new}")
    add("notes/update-of-deleted-case", "PATCH", "/api/notes/{note1}", json_body={"body_md": "gone"})
    add("cases/delete-with-evidence", "DELETE", f"/api/cases/{CASE_A}")
    add("cases/delete-with-jobs", "DELETE", f"/api/cases/{CASE_B}")
    add("cases/delete-empty", "DELETE", f"/api/cases/{CASE_C}")
    add("cases/delete-missing", "DELETE", f"/api/cases/{MISSING}")
    add("cases/delete-blank", "DELETE", "/api/cases/{blank}")
    # Search.
    sq = lambda name, query: add(name, "GET", "/api/search", query=query)  # noqa: E731
    sq("search/notes-ocr-results", [("q", "grain terminal"), ("case_id", CASE_A)])
    sq("search/all-cases", [("q", "terminal")])
    sq("search/kind-note", [("q", "terminal"), ("case_id", CASE_A), ("kind", "note")])
    sq("search/kind-evidence", [("q", "terminal"), ("case_id", CASE_A), ("kind", "evidence")])
    sq("search/kind-result", [("q", "terminal"), ("case_id", CASE_A), ("kind", "result")])
    sq("search/kind-entity", [("q", "grain terminal"), ("case_id", CASE_A), ("kind", "entity")])
    sq("search/kinds-two", [("q", "terminal"), ("kind", "result"), ("kind", "note"), ("kind", "result")])
    sq("search/cyrillic", [("q", "одеса")])
    sq("search/cyrillic-note", [("q", "волна")])
    sq("search/arabic", [("q", "ميناء")])
    sq("search/stemmed", [("q", "run")])
    sq("search/phrase", [("q", '"berth seven"')])
    sq("search/minus", [("q", "terminal -smoke")])
    sq("search/or", [("q", "smoke or volna")])
    sq("search/punctuation-only", [("q", "!!!")])
    sq("search/stop-words-only", [("q", "the and of")])
    sq("search/grain", [("q", "grain"), ("case_id", CASE_A)])
    sq("search/fire", [("q", "fire"), ("case_id", CASE_A)])
    sq("search/entity-id", [("q", "hd-u-01JF00000000000000000ENT01")])
    sq("search/volna", [("q", "volna")])
    sq("search/page-1", [("q", "vessel"), ("limit", "2")])
    sq("search/limit-1", [("q", "terminal"), ("limit", "1")])
    sq("search/limit-100", [("q", "terminal"), ("limit", "100")])
    sq("search/empty-case", [("q", "terminal"), ("case_id", "")])
    sq("search/missing-case", [("q", "terminal"), ("case_id", MISSING)])
    sq("search/empty-query", [("q", "")])
    sq("search/no-query", [])
    sq("search/long-query", [("q", "a" * 501)])
    sq("search/max-query", [("q", "terminal " + "b" * 491)])
    sq("search/unknown-kind", [("q", "x"), ("kind", "case"), ("kind", "note"), ("kind", "Note")])
    sq("search/bad-limit", [("q", "x"), ("limit", "0")])
    sq("search/big-limit", [("q", "x"), ("limit", "101")])
    sq("search/text-limit", [("q", "x"), ("limit", "ten")])
    sq("search/all-bad", [("limit", "-1"), ("kind", "x")])
    sq("search/bad-cursor", [("q", "terminal"), ("cursor", "nope")])
    sq("search/empty-cursor", [("q", "terminal"), ("cursor", ""), ("limit", "1")])
    sq("search/cursor-offset", [("q", "terminal"), ("cursor", b64([2, "terminal"])), ("limit", "2")])
    sq("search/cursor-past-end", [("q", "terminal"), ("cursor", b64([500, "terminal"]))])
    sq("search/cursor-other-query", [("q", "smoke"), ("cursor", b64([2, "terminal"]))])
    sq("search/cursor-bool", [("q", "terminal"), ("cursor", b64([True, "terminal"])), ("limit", "3")])
    sq("search/cursor-u64", [("q", "terminal"), ("cursor", b64([9223372036854775808, "terminal"]))])
    return s


async def run_steps(db: Database) -> list[rec.Raw]:
    app = app_for(db)
    ids: dict[str, str] = {}
    raws: list[rec.Raw] = []
    transport = httpx.ASGITransport(app=app, raise_app_exceptions=False)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        plan = steps()
        i = 0
        while i < len(plan):
            st = plan[i]
            i += 1
            path = st["path"].format(**ids) if "{" in st["path"] else st["path"]
            headers: list[tuple[str, str]] = []
            content: bytes | None = None
            body: dict[str, Any] = {"kind": "none"}
            if st["raw"] is not None:
                ctype, data = st["raw"]
                headers.append(("content-type", ctype))
                content = data.encode()
                body = {"kind": "text", "text": data}
            elif st["json"] is not ...:
                headers.append(("content-type", "application/json"))
                content = json.dumps(st["json"]).encode()
                body = {"kind": "json", "json": st["json"]}
            r = await client.request(
                st["method"], path, params=st["query"] or None, headers=headers, content=content
            )
            raw = rec.Raw(
                name=st["name"],
                method=st["method"],
                path=path,
                query=list(st["query"]),
                headers=headers,
                body=body,
                poll=False,
            )
            raw.status = r.status_code
            raw.response_headers = [
                (k.lower(), v) for k, v in r.headers.items() if k.lower() in ("content-type",)
            ]
            raw.response_body = r.content
            raws.append(raw)
            if st["save"] and r.status_code == 201:
                ids[st["save"]] = r.json()["id"]
            # Follow the next page of a paged search to its end.
            if st["name"].startswith("search/page-") and r.status_code == 200:
                nxt = r.json()["next_cursor"]
                if nxt:
                    n = int(st["name"].rsplit("-", 1)[1]) + 1
                    query = [(k, v) for k, v in st["query"] if k != "cursor"] + [("cursor", nxt)]
                    plan.insert(i, {**st, "name": f"search/page-{n}", "query": query})
    return raws


async def audit_rows(db: Database) -> list[dict[str, Any]]:
    async with db.session() as s:
        rows = await s.execute(
            text(
                "SELECT actor, action, case_id, subject_type, subject_id, details::text AS details FROM core.audit_log ORDER BY id"
            )
        )
        return [{**dict(r._mapping), "details": json.loads(r.details)} for r in rows]


def scratch(url: str) -> str:
    from sqlalchemy.engine import make_url

    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


async def recreate_database() -> None:
    from sqlalchemy.ext.asyncio import create_async_engine

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
        await conn.execute(text(f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'))
    await engine.dispose()
    engine = create_async_engine(scratch(SUPER_URL), isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS postgis"))
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS pg_trgm"))
        await conn.execute(text(f'REVOKE ALL ON DATABASE "{SCRATCH}" FROM PUBLIC'))
        await conn.execute(text(f'GRANT CONNECT ON DATABASE "{SCRATCH}" TO heimdall_app'))
    await engine.dispose()


async def drop_database() -> None:
    from sqlalchemy.ext.asyncio import create_async_engine

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
    await engine.dispose()


async def one_run(seed_sql: list[str]) -> tuple[list[rec.Raw], list[dict[str, Any]]]:
    owner = Database(scratch(OWNER_URL), pool_size=1)
    try:
        async with owner.session() as s, s.begin():
            for stmt in seed_sql:
                await s.execute(text(stmt))
    finally:
        await owner.dispose()
    db = Database(scratch(APP_URL), pool_size=2)
    try:
        raws = await run_steps(db)
        audit = await audit_rows(db)
    finally:
        await db.dispose()
    return raws, audit


def fresh_run(seed_sql: list[str]) -> tuple[list[rec.Raw], list[dict[str, Any]]]:
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        cfg.attributes["url"] = scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        return asyncio.run(one_run(seed_sql))
    finally:
        asyncio.run(drop_database())


def audit_raw(rows: list[dict[str, Any]]) -> rec.Raw:
    """The audit rows as one more answer, so they are masked with the same variables."""
    raw = rec.Raw(
        name="audit", method="GET", path="/audit", query=[], headers=[], body={"kind": "none"}, poll=False
    )
    raw.status = 200
    raw.response_headers = [("content-type", "application/json")]
    raw.response_body = json.dumps(rows, ensure_ascii=False).encode()
    return raw


def scenario_fixture() -> dict[str, Any]:
    seed_sql = seed()
    a_raws, a_audit = fresh_run(seed_sql)
    b_raws, b_audit = fresh_run(seed_sql)
    a = [*a_raws, audit_raw(a_audit)]
    b = [*b_raws, audit_raw(b_audit)]
    atoms_a, atoms_b = rec.Atoms(), rec.Atoms()
    for index, (ra, rb) in enumerate(zip(a, b, strict=True)):
        if (ra.name, ra.status) != (rb.name, rb.status):
            raise rec.Refused(f"{ra.name}: the two runs differ")
        rec.find_atoms(rec.body_tree(ra), rec.body_tree(rb), atoms_a, atoms_b, (index, "$"))
    out_a, out_b = rec.masked(a, atoms_a), rec.masked(b, atoms_b)
    if rec.dump_json(out_a, 1) != rec.dump_json(out_b, 1):
        raise rec.Refused("the two runs still differ after masking")
    rec.check_bound_before_use(out_a)
    *exchanges, audit = out_a
    return {
        "version": rec.Num("1"),
        "about": "Written by scripts/rust_parity/cases_fixtures.py from the Python routes. Rerun it; don't edit.",
        "operator": {"username": "operator", "password": "unused"},
        "coverage": {},
        "seed": seed_sql,
        "exchanges": exchanges,
        "audit": audit["response"]["body"]["json"],
    }


# --- output -------------------------------------------------------------------------------------


def build() -> dict[Path, str]:
    pure = json.dumps(pure_fixture(), indent=1, ensure_ascii=False) + "\n"
    scenario = rec.dump_json(scenario_fixture(), 1) + "\n"
    return {OUT / "pure.json": pure, OUT / "scenario.json": scenario}


def main() -> int:
    args = sys.argv[1:]
    if "--fuzz" in args:
        # A bigger set of the pure cases for a review: `--fuzz N --out FILE`, read by tests/parity.rs
        # through CASES_PURE_FIXTURE. The seed is taken from the clock unless --seed is given.
        n = int(args[args.index("--fuzz") + 1])
        RNG.seed(int(args[args.index("--seed") + 1]) if "--seed" in args else None)
        Path(args[args.index("--out") + 1]).write_text(json.dumps(pure_fixture(n), ensure_ascii=False))
        return 0
    files = build()
    if "--check" in sys.argv[1:]:
        stale = [p for p, body in files.items() if not p.exists() or p.read_text() != body]
        for p in stale:
            sys.stderr.write(
                f"{p} differs from what the Python reference gives; rerun {Path(__file__).name}\n"
            )
        return 1 if stale else 0
    for path, body in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        sys.stdout.write(f"wrote {path.relative_to(ROOT)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
