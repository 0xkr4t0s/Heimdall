"""Parity fixtures for the `heimdall-jobs` crate (card R18, ADR-0044), written by the Python reference.

Files the crate reads, in `crates/heimdall-jobs/tests/fixtures/`:

- `adapters.json`: the test adapters both sides register. Each has its `adapter.toml` text, its input
  model's JSON schema (`model_json_schema()`, what `GET /api/adapters` shows) and a short note of
  what its `run`, `noisy` and `browser_of` do. The crate's test builds the same adapters from it.
- `pure.json`: the reference's pure helpers on every or seeded random input: `job_status` (every
  multiset of up to four run statuses, with and without a cancel request), `_classify` (retry or
  fail, with its delay), `_input_loc`, `findings.covers`, `record_canary` over sequences of
  outcomes, and the wire form of an event (`to_wire`, `_sse`).
- `scenario.json`: one scenario on a scratch database that drives the job routes
  (`api/routes/jobs.py`, `adapters.py`, the pivots route of `graph.py` and the extraction route of
  `ai.py`) through FastAPI, and the worker side (`jobs.runner.execute_run`, `recover_orphans`,
  `service.cancel_job`, `service.resume_run`, `findings.read_case`, `pivots.pivots_for`,
  `thumbs.add_thumbs_run` through the runner) as `RUN` steps between them. A `RUN` step's request
  names the operation and its arguments; its answer is the operation's result, the run events,
  audit rows and queue entries it added, and when asked the job's rows as Postgres prints them
  (`state_sql`), so both implementations compare the database's own words. The scenario runs twice
  on two fresh databases and what differs between the runs (ids and times) is written as a
  `{{kind:n}}` variable with the masking of the API recording (`contract_api.py`); the file is in
  `heimdall-contract`'s recording format plus `seed`, `state_sql` and `env`.

The enqueuer records calls instead of running them; arq is not ported (ADR-0044), so a queue entry
is what the Rust runner must make claimable (run, queue, attempt, delay). Redis is still used by
the Python side for signals and the rate limiter: it needs the test Redis, and the test Postgres of
`deploy/docker-compose.test.yml` (PostGIS, the two Heimdall roles). From `backend/`:

    uv run --python 3.12 python ../scripts/rust_parity/jobs_fixtures.py

`--check` writes nothing and fails when the committed files differ. Every value is made up and the
random inputs come from a fixed seed, so a rerun writes the same files.
"""

# Seed SQL built from made-up constants; a seeded RNG.
# ruff: noqa: E501, S311, S608

from __future__ import annotations

import asyncio
import itertools
import json
import os
import random
import sys
import tempfile
import time
import tomllib
from collections.abc import Sequence
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "crates" / "heimdall-jobs" / "tests" / "fixtures"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_jobs"
REDIS_URL = os.environ.get("HEIMDALL_TEST_REDIS_URL", "redis://127.0.0.1:56379/9")
# `vpn` points at a closed local port: the route is down (fail closed, 06 §2).
ENV = {"HEIMDALL_EGRESS__ROUTES": '{"direct":{}, "vpn":{"proxy":"socks5://127.0.0.1:9"}, "tor":{}}'}
os.environ.update(ENV)

import httpx  # noqa: E402
import ulid  # noqa: E402
from alembic.config import Config  # noqa: E402
from fastapi import FastAPI  # noqa: E402
from fastapi.exceptions import RequestValidationError  # noqa: E402
from pydantic import BaseModel, ConfigDict, Field, HttpUrl  # noqa: E402
from redis.asyncio import Redis  # noqa: E402
from sqlalchemy import text  # noqa: E402
from starlette.exceptions import HTTPException as StarletteHTTPException  # noqa: E402

import heimdall.core.ids as ids_module  # noqa: E402
from alembic import command  # noqa: E402
from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary  # noqa: E402
from heimdall.adapters.registry import Registry  # noqa: E402
from heimdall.api.deps import current_operator  # noqa: E402
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation  # noqa: E402
from heimdall.api.routes import adapters as adapter_routes  # noqa: E402
from heimdall.api.routes import ai as ai_routes  # noqa: E402
from heimdall.api.routes import graph as graph_routes  # noqa: E402
from heimdall.api.routes import jobs as job_routes  # noqa: E402
from heimdall.core.config import Settings  # noqa: E402
from heimdall.core.db import Database  # noqa: E402
from heimdall.core.errors import ERROR_CLASSES, AdapterError, RateLimited  # noqa: E402
from heimdall.evidence.blobstore import FilesystemBlobStore  # noqa: E402
from heimdall.jobs import canaries, findings, runner, service, signals  # noqa: E402
from heimdall.jobs.events import to_wire  # noqa: E402
from heimdall.jobs.models import RUN_STATUSES, RunEvent  # noqa: E402
from heimdall.jobs.status import job_status  # noqa: E402

sys.path.insert(0, str(HERE))
import contract_api as rec  # noqa: E402
from store_fixtures import APP_URL, OWNER_URL, SUPER_URL  # noqa: E402

RNG = random.Random(20261218)


# --- ids ----------------------------------------------------------------------------------------
# ULIDs made in the same millisecond sort at random; the reference's order of creation is what the
# fixture records, so ids are made monotonic here (later ids sort after earlier ones). The Rust side
# must make its ids the same way, or order by something else.

_last = [0]


def monotonic_id() -> str:
    value = ulid.ULID().to_int() if hasattr(ulid.ULID(), "to_int") else int(ulid.ULID())
    value = max(value, _last[0] + 1)
    _last[0] = value
    return str(ulid.ULID.from_int(value))


def patch_new_id() -> None:
    original = ids_module.new_id
    for mod in list(sys.modules.values()):
        if mod is not None and getattr(mod, "new_id", None) is original:
            mod.new_id = monotonic_id  # type: ignore[attr-defined]


# --- test adapters ------------------------------------------------------------------------------


def toml(name: str, kind: str = "api", extra: str = "", top: str = "") -> str:
    return f"""name = "{name}"
version = "1.0.0"
kind = "{kind}"
title = "Test {name}"
inputs = ["Text"]
outputs = []
source_key = "{name}"
{top}
[rate_limit]
rate = 100
per_seconds = 1
burst = 100
concurrency = 4

[timeouts]
run_s = 30

[egress]
default_route = "direct"

[retry]
max_attempts = 3
on = ["RateLimited", "SourceUnavailable", "Timeout"]

[config]
prefix = "t"
{extra}"""


class ScriptIn(BaseModel):
    message: str = Field(min_length=1, max_length=200)
    script: list[dict[str, Any]] = Field(default_factory=list)
    loud: bool = False
    browser: str | None = None


class FreeResult(BaseModel):
    model_config = ConfigDict(extra="allow")


_RESULT_TYPES: dict[str, type[FreeResult]] = {}


def result_of(kind: str, payload: dict[str, Any]) -> FreeResult:
    cls = _RESULT_TYPES.setdefault(kind, type(kind, (FreeResult,), {}))
    return cls(**payload)


class Crash(Exception):
    pass


class Scripted(Adapter):
    """Runs the input's `script`: each step is one context call (see SCRIPT_OPS)."""

    Input = ScriptIn
    Result = FreeResult

    def __init__(self, toml_text: str) -> None:
        self.meta = AdapterMeta.model_validate(tomllib.loads(toml_text))  # type: ignore[misc]
        self.toml_text = toml_text

    async def run(self, ctx: RunContext, inp: ScriptIn) -> RunSummary:
        summary = RunSummary(message=f"ran {len(inp.script)} steps")
        for step in inp.script:
            op = step["op"]
            if op == "progress":
                await ctx.progress(step["pct"], step["msg"])
            elif op == "result":
                await ctx.result(result_of(step.get("kind", "TextLine"), step["payload"]))
            elif op == "capture":
                await ctx.capture(
                    step["data"].encode(),
                    mime=step.get("mime"),
                    origin=step.get("origin"),
                    original_name=step.get("name"),
                    source_url=step.get("source_url"),
                )
            elif op == "entity":
                await ctx.emit_entity(step["schema"], step["props"], ai=step.get("ai"))
            elif op == "fail":
                exc = ERROR_CLASSES[step["class"]](step["msg"])
                if "retry_after" in step and isinstance(exc, RateLimited):
                    exc.retry_after = step["retry_after"]
                raise exc
            elif op == "crash":
                raise Crash(step["msg"])
            elif op == "needs_human":
                await ctx.needs_human(step["reason"], timeout_s=step.get("timeout_s", 5))
            elif op == "request_cancel":
                # The API's cancel lands while the run works (its signal not yet seen).
                async with DB_HOLDER[0].session() as s, s.begin():
                    await s.execute(
                        text("UPDATE jobs.job SET cancel_requested = true WHERE id = :j"), {"j": ctx.job_id}
                    )
            elif op == "tool_version":
                summary = summary.model_copy(update={"tool_version": step["value"]})
            else:
                raise AssertionError(op)
        return summary

    def noisy(self, inp: ScriptIn) -> bool:
        return inp.loud

    def browser_of(self, inp: ScriptIn) -> str | None:
        return inp.browser


class UrlIn(BaseModel):
    url: HttpUrl


class DomainIn(BaseModel):
    domain: str = Field(pattern=r"^[a-z0-9.-]+\.[a-z]{2,}$")


class Sha256In(BaseModel):
    sha256: str = Field(pattern=r"^[0-9a-f]{64}$")


class UrlsIn(BaseModel):
    urls: list[str] = Field(min_length=1, max_length=200)


class EvidenceIn(BaseModel):
    evidence_sha256: str = Field(pattern=r"^[0-9a-f]{64}$")


class CaptureIn(BaseModel):
    url: HttpUrl
    archive: bool = False


class Typed(Scripted):
    """An adapter with a plain input model; its run does nothing."""

    def __init__(self, toml_text: str, model: type[BaseModel], noisy_field: str | None = None) -> None:
        super().__init__(toml_text)
        self.Input = model  # type: ignore[misc]
        self.noisy_field = noisy_field

    async def run(self, ctx: RunContext, inp: Any) -> RunSummary:
        return RunSummary(message="done")

    def noisy(self, inp: Any) -> bool:
        return bool(self.noisy_field and getattr(inp, self.noisy_field))

    def browser_of(self, inp: Any) -> str | None:
        return None


_EGRESS_VPN = toml("t_vpn").replace('default_route = "direct"', 'default_route = "vpn"')
ADAPTERS = [
    (Scripted(toml("t_echo")), "scripted; noisy = input.loud; browser_of = input.browser"),
    (Scripted(toml("t_second")), "scripted, as t_echo"),
    (Scripted(_EGRESS_VPN), "scripted, as t_echo; its default route is down"),
    (Scripted(toml("t_off", top="enabled_by_default = false")), "scripted, as t_echo; off by default"),
    (Scripted(toml("t_needs", top='requires = ["T_NEEDS_KEY"]')), "scripted, as t_echo; misses its key"),
    (Scripted(toml("t_browser", kind="browser")), "scripted, as t_echo; a browser adapter"),
    (Typed(toml("t_url", top='[pivot]\nUrl = "url"\n'), UrlIn), "input {url: HttpUrl}; pivots from Url"),
    (
        Typed(toml("t_domain", top='[pivot]\nHdDomain = "domain"\nThing = "domain"\n'), DomainIn),
        "input {domain: pattern}; pivots from HdDomain and Thing captions",
    ),
    (
        Typed(toml("t_image", top='[pivot]\nImage = "sha256"\nEvidence = "sha256"\n'), Sha256In),
        "input {sha256: pattern}; pivots from Image and Evidence",
    ),
    (
        Typed(toml("t_quiet_off", top='enabled_by_default = false\n[pivot]\nUrl = "url"\n'), UrlIn),
        "input {url}; off; pivots from Url",
    ),
    (Typed(toml("media_thumbs", kind="tool"), UrlsIn), "input {urls: 1..200 strings}"),
    (Typed(toml("ai_extract", kind="ai"), EvidenceIn), "input {evidence_sha256}"),
    (
        Typed(toml("capture_page", kind="browser"), CaptureIn, noisy_field="archive"),
        "input {url, archive}; noisy = archive",
    ),
]


def registry() -> Registry:
    return Registry([a for a, _ in ADAPTERS], environ={})


def adapters_fixture() -> dict[str, Any]:
    reg = registry()
    out = []
    for adapter, note in ADAPTERS:
        r = reg.get(adapter.meta.name)
        assert r is not None
        out.append(
            {
                "name": adapter.meta.name,
                "toml": adapter.toml_text,
                "input_schema": adapter.Input.model_json_schema(),
                "note": note,
                "config_hash": r.config_hash,
                "queue": adapter.meta.queue_name,
            }
        )
    return {"environ": {}, "adapters": out}


# --- pure ---------------------------------------------------------------------------------------


def classify_cases() -> list[dict[str, Any]]:
    reg = registry()
    out = []
    for name in ("t_echo", "media_thumbs", None):
        r = reg.get(name) if name else None
        for cls_name, attempts, retry_after in itertools.product(
            sorted(ERROR_CLASSES), (0, 1, 2, 3, 4, 7), (None, 0, 0.5, 9, 120)
        ):
            exc: AdapterError = ERROR_CLASSES[cls_name]("why")
            if retry_after is not None:
                if not isinstance(exc, RateLimited):
                    continue
                exc.retry_after = retry_after
            o = runner._classify(exc, r, attempts)
            out.append(
                {
                    "adapter": name,
                    "error_class": cls_name,
                    "attempts": attempts,
                    "retry_after": retry_after,
                    "status": o.status,
                    "retry_in_s": o.retry_in_s,
                }
            )
    return out


def input_loc_cases() -> list[dict[str, Any]]:
    cases = [
        ((), {}, 0),
        (("message",), {}, 0),
        (("message",), {"message": "x"}, 2),
        (("script", 0, "op"), {"script": []}, 1),
        ((0,), {"0": 1}, 0),
        (("url",), {"urls": []}, 3),
    ]
    return [
        {"loc": list(loc), "item": item, "index": i, "out": service._input_loc(loc, item, i)}
        for loc, item, i in cases
    ]


def covers_cases() -> list[dict[str, Any]]:
    values: list[Any] = [None, 1, 1.0, True, "1", "a", [], [1], {}, {"a": 1}]
    out = []
    for _ in range(300):
        keys = RNG.sample(["a", "b", "c"], RNG.randint(0, 3))
        run = {k: RNG.choice(values) for k in RNG.sample(["a", "b", "c"], RNG.randint(0, 3))}
        wanted = {k: RNG.choice(values) for k in keys}
        if RNG.random() < 0.4:
            wanted = {k: run[k] for k in run if RNG.random() < 0.7}
        out.append({"run": run, "wanted": wanted, "out": findings.covers(run, wanted)})
    return out


def canary_cases() -> list[dict[str, Any]]:
    seqs: list[list[tuple[str, str | None]]] = [
        [("passed", None)],
        [("failed", "x")],
        [("failed", "a"), ("failed", "b")],
        [("failed", "a"), ("skipped", "no key"), ("failed", "b"), ("passed", None)],
        [("skipped", None)],
        [("passed", None), ("failed", "m" * 600)],
    ]
    for _ in range(30):
        seqs.append(
            [
                (RNG.choice(["passed", "failed", "skipped"]), RNG.choice([None, "", "boom", "é" * 501]))
                for _ in range(RNG.randint(1, 6))
            ]
        )
    out = []
    t0 = datetime(2026, 1, 5, 10, 0, tzinfo=UTC)
    for seq in seqs:
        prev: canaries.CanaryState | None = None
        states = []
        for i, (status, msg) in enumerate(seq):
            outcome = canaries.CanaryOutcome(
                adapter="t_echo",
                status=status,
                ran_at=t0 + timedelta(minutes=i),
                duration_ms=10 * i,
                message=msg,
            )
            prev = _record_pure(prev, outcome)
            states.append({**prev.model_dump(mode="json"), "alert": prev.alert})
        out.append(
            {
                "outcomes": [
                    {
                        "status": s,
                        "message": m,
                        "ran_at": (t0 + timedelta(minutes=i)).isoformat(),
                        "duration_ms": 10 * i,
                    }
                    for i, (s, m) in enumerate(seq)
                ],
                "states": states,
            }
        )
    return out


def _record_pure(
    previous: canaries.CanaryState | None, outcome: canaries.CanaryOutcome
) -> canaries.CanaryState:
    """`record_canary` without the database (the same body, so a change there shows as a diff here)."""

    class FakeSession:
        def __init__(self) -> None:
            self.row = SimpleNamespace(value=previous.model_dump(mode="json")) if previous else None

        async def get(self, _model: Any, _key: str) -> Any:
            return self.row

        def add(self, row: Any) -> None:
            self.row = row

        async def flush(self) -> None:
            return None

    return asyncio.run(canaries.record_canary(FakeSession(), outcome))  # type: ignore[arg-type]


def wire_cases() -> list[dict[str, Any]]:
    out = []
    for i, (micro, payload, run_id, adapter) in enumerate(
        [
            (0, {"status": "queued"}, None, None),
            (123456, {"pct": 12.5, "msg": "é 🙂"}, "01JF000000000000000000RUN1", "t_echo"),
            (1, {"nested": {"a": [1, 2.0, None, True]}}, "01JF000000000000000000RUN1", None),
        ]
    ):
        ev = RunEvent(
            id=i + 1,
            job_id="01JF000000000000000000JOB1",
            run_id=run_id,
            type="progress",
            payload=payload,
            ts=datetime(2026, 1, 5, 10, 0, 0, micro, tzinfo=UTC),
        )
        wire = to_wire(ev, adapter)
        out.append({"event": {**wire}, "sse": job_routes._sse(wire)})
    return out


def pure_fixture() -> dict[str, Any]:
    statuses = list(RUN_STATUSES)
    status_cases = []
    for n in range(5):
        for combo in itertools.combinations_with_replacement(statuses, n):
            for cancel in (False, True):
                status_cases.append(
                    {
                        "runs": list(combo),
                        "cancel_requested": cancel,
                        "out": job_status(combo, cancel_requested=cancel),
                    }
                )
    return {
        "job_status": status_cases,
        "classify": classify_cases(),
        "input_loc": input_loc_cases(),
        "covers": covers_cases(),
        "canary": canary_cases(),
        "wire": wire_cases(),
    }


# --- seed ---------------------------------------------------------------------------------------

CASE_A, CASE_B, CASE_ARCH, CASE_LOUD = (
    "01JF0000000000000000000CA1",
    "01JF0000000000000000000CB2",
    "01JF0000000000000000000CC3",
    "01JF0000000000000000000CD4",
)
MISSING = "01HZX0000000000000000000ZZ"
SHA_IMG, SHA_TXT, SHA_GONE, SHA_THUMB = "a" * 64, "b" * 64, "c" * 64, "d" * 64


def q(value: Any) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int | float):
        return repr(value)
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
    for cid, title, status, noisy, policy, minute in (
        (CASE_A, "Harbour fire", "open", False, "hosted", 1),
        (CASE_B, "Second", "open", False, "disabled", 2),
        (CASE_ARCH, "Archived", "archived", False, "hosted", 3),
        (CASE_LOUD, "Loud", "open", True, "local_only", 4),
    ):
        sql.append(
            insert(
                'core."case"',
                {
                    "id": cid,
                    "title": title,
                    "description": "seeded brief",
                    "status": status,
                    "noisy_actions": noisy,
                    "llm_policy": policy,
                    "created_at": at(minute),
                    "updated_at": at(minute),
                },
            )
        )
    sql.append(
        insert(
            "core.note",
            {
                "id": "01JF00000000000000000NOTE1",
                "case_id": CASE_A,
                "body_md": "Tug Volna at berth 7.",
                "created_at": at(5),
                "updated_at": at(5),
            },
        )
    )
    sql.append(
        insert(
            "core.note",
            {
                "id": "01JF00000000000000000NOTE2",
                "case_id": CASE_A,
                "body_md": "   \n ",
                "created_at": at(6),
                "updated_at": at(6),
            },
        )
    )
    for sha, mime, deleted, minute in (
        (SHA_IMG, "image/png", None, 7),
        (SHA_TXT, "text/plain", None, 8),
        (SHA_GONE, "image/jpeg", at(9), 9),
        (SHA_THUMB, "image/jpeg", None, 10),
    ):
        sql.append(
            insert(
                "evidence.item",
                {
                    "sha256": sha,
                    "case_id": CASE_A,
                    "size": 10,
                    "mime": mime,
                    "origin": "upload",
                    "captured_at": at(minute),
                    "deleted_at": deleted,
                },
            )
        )
    # Entities: a domain, a web page with a URL and two hashes, a merged one, a person.
    ents = [
        ("hd-u-01JF00000000000000000ENT01", "HdDomain", "example.org", None, 20),
        ("hd-u-01JF00000000000000000ENT02", "HdWebResult", "Fire at the terminal", None, 21),
        ("hd-u-01JF00000000000000000ENT03", "HdWebResult", "Old copy", "hd-u-01JF00000000000000000ENT02", 22),
        ("hd-u-01JF00000000000000000ENT04", "Person", "Jo Volna", None, 23),
    ]
    for eid, schema, caption, merged, minute in ents:
        sql.append(
            insert(
                "graph.entity",
                {
                    "id": eid,
                    "case_id": CASE_A,
                    "schema": schema,
                    "base_schema": schema,
                    "caption": caption,
                    "merged_into": merged,
                    "created_at": at(minute),
                    "updated_at": at(minute),
                },
            )
        )
    stmts = [
        ("ENT01", "name", "name", "example.org", "operator", None, None, 30),
        ("ENT02", "title", "string", "Fire at the terminal", "operator", None, None, 31),
        ("ENT02", "url", "url", "https://news.example/fire", "operator", None, None, 32),
        ("ENT02", "contentHash", "checksum", SHA_IMG, "operator", None, None, 33),
        ("ENT02", "contentHash", "checksum", SHA_GONE, "operator", None, None, 34),
        ("ENT02", "contentHash", "checksum", "E" * 64, "operator", None, None, 35),
        ("ENT03", "url", "url", "https://news.example/old", "operator", None, None, 36),
        ("ENT03", "url", "url", "https://news.example/proposed", "ai", "proposed", None, 37),
        ("ENT03", "url", "url", "https://news.example/retracted", "operator", None, at(50), 38),
        ("ENT04", "name", "name", "Jo Volna", "operator", None, None, 39),
        ("ENT04", "associate", "entity", "hd-u-01JF00000000000000000ENT03", "operator", None, None, 40),
        ("ENT04", "notes", "text", "x" * 600, "ai", "accepted", None, 41),
    ]
    for i, (ent, prop, ptype, value, origin, ai_status, retracted, minute) in enumerate(stmts):
        row: dict[str, Any] = {
            "id": 9000 + i,
            "key": f"{i:040d}",
            "case_id": CASE_A,
            "entity_id": f"hd-u-01JF00000000000000000{ent}",
            "prop": prop,
            "prop_type": ptype,
            "value": value,
            "origin": origin,
            "confidence": 1.0,
            "observed_at": at(minute),
            "first_seen": at(minute),
            "last_seen": at(minute),
            "ai_status": ai_status,
            "retracted_at": retracted,
        }
        if origin == "ai":
            row["ai_meta"] = {"quote": "Jo Volna", "model": "m"}
        sql.append(insert("graph.statement", row))
    # A finished reverse-search job: one engine run with hits, a thumbnail run that fetched one.
    sql.append(
        insert(
            "jobs.job",
            {
                "id": "01JF000000000000000000JOB1",
                "case_id": CASE_A,
                "input": {},
                "status": "succeeded",
                "created_at": at(42),
            },
        )
    )
    for rid, adapter, status, inp, minute in (
        ("01JF000000000000000000RUN1", "t_echo", "succeeded", {"message": "seed"}, 43),
        (
            "01JF000000000000000000RUN2",
            "media_thumbs",
            "succeeded",
            {"urls": ["https://img.example/1.jpg"]},
            44,
        ),
        ("01JF000000000000000000RUN3", "t_url", "failed", {"url": "https://news.example/old"}, 45),
        ("01JF000000000000000000RUN4", "t_image", "succeeded", {"sha256": SHA_IMG}, 46),
    ):
        sql.append(
            insert(
                "jobs.adapter_run",
                {
                    "id": rid,
                    "job_id": "01JF000000000000000000JOB1",
                    "adapter": adapter,
                    "adapter_version": "1.0.0",
                    "config_hash": "0" * 64,
                    "input": inp,
                    "status": status,
                    "error_class": "ParseError" if status == "failed" else None,
                    "queue": "default",
                    "started_at": at(minute),
                    "finished_at": at(minute, 500000),
                    "attempts": 1,
                },
            )
        )
    sql.append(
        insert(
            "jobs.run_result",
            {
                "id": "01JF00000000000000000RES01",
                "run_id": "01JF000000000000000000RUN2",
                "kind": "Thumbnail",
                "payload": {"url": "https://img.example/1.jpg", "sha256": SHA_THUMB},
                "created_at": at(47),
            },
        )
    )
    sql.append(
        insert(
            "jobs.run_event",
            {
                "job_id": "01JF000000000000000000JOB1",
                "run_id": None,
                "type": "job_status",
                "payload": {"status": "succeeded"},
                "ts": at(48),
            },
        )
    )
    sql.append(
        insert(
            "jobs.run_event",
            {
                "job_id": "01JF000000000000000000JOB1",
                "run_id": "01JF000000000000000000RUN1",
                "type": "progress",
                "payload": {"pct": 50.0, "msg": "half"},
                "ts": at(48, 1),
            },
        )
    )
    # A canary record for one adapter.
    sql.append(
        insert(
            "core.setting",
            {
                "key": "canary:t_url",
                "value": {
                    "last_status": "failed",
                    "last_run_at": "2026-01-05T09:00:00Z",
                    "last_duration_ms": 1200,
                    "last_pass_at": None,
                    "last_failure_at": "2026-01-05T09:00:00Z",
                    "consecutive_failures": 2,
                    "message": "selector gone",
                },
            },
        )
    )
    return sql


# --- state queries (carried in the fixture; both sides run them) --------------------------------

STATE_SQL = {
    "job": "SELECT to_jsonb(j) - 'investigation_id' AS row FROM jobs.job j WHERE id = $1",
    # The run-claim columns of migration 0021 (ADR-0044) exist only in the Rust schema.
    "runs": "SELECT coalesce(jsonb_agg(to_jsonb(r) - 'available_at' - 'claim_attempt' - 'claimed_by' - 'claimed_at' ORDER BY r.id), '[]') AS rows FROM jobs.adapter_run r WHERE job_id = $1",
    "results": "SELECT coalesce(jsonb_agg(jsonb_build_object('run_id', x.run_id, 'kind', x.kind, 'payload', x.payload) ORDER BY x.id), '[]') AS rows FROM jobs.run_result x JOIN jobs.adapter_run r ON r.id = x.run_id WHERE r.job_id = $1",
    "events_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('id', e.id, 'job_id', e.job_id, 'run_id', e.run_id, 'type', e.type, 'payload', e.payload) ORDER BY e.id), '[]') AS rows FROM jobs.run_event e WHERE e.id > $1",
    "audit_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('actor', a.actor, 'action', a.action, 'case_id', a.case_id, 'subject_type', a.subject_type, 'subject_id', a.subject_id, 'details', a.details) ORDER BY a.id), '[]') AS rows FROM core.audit_log a WHERE a.id > $1",
    "max_event": "SELECT coalesce(max(id), 0) AS n FROM jobs.run_event",
    "max_audit": "SELECT coalesce(max(id), 0) AS n FROM core.audit_log",
    # Run durations are wall-clock; before the metrics are read, every finished run is given a
    # made-up one (7 ms times its place in id order) so both sides read the same percentiles.
    "set_durations": (
        "UPDATE jobs.adapter_run r SET finished_at = r.started_at + n.k * interval '7 milliseconds' "
        "FROM (SELECT id, row_number() OVER (ORDER BY id) AS k FROM jobs.adapter_run "
        "WHERE started_at IS NOT NULL AND finished_at IS NOT NULL) AS n WHERE r.id = n.id"
    ),
}


def asyncpg_sql(sql: str) -> str:
    return sql.replace("$1", ":p")


# --- scenario -----------------------------------------------------------------------------------

DB_HOLDER: list[Database] = []


class RecordingEnqueuer:
    def __init__(self) -> None:
        self.calls: list[dict[str, Any]] = []

    async def enqueue(self, run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None:
        self.calls.append({"run_id": run_id, "queue": queue, "attempt": attempt, "defer_s": float(defer_s)})


def app_for(state: SimpleNamespace) -> FastAPI:
    app = FastAPI()
    app.state.heimdall = state
    app.add_exception_handler(Problem, handle_problem)  # type: ignore[arg-type]
    app.add_exception_handler(RequestValidationError, handle_validation)  # type: ignore[arg-type]
    app.add_exception_handler(StarletteHTTPException, handle_http)  # type: ignore[arg-type]
    for r in (job_routes.router, adapter_routes.router, graph_routes.router, ai_routes.router):
        app.include_router(r, prefix="/api")
    app.dependency_overrides[current_operator] = lambda: None
    return app


def echo(*script: dict[str, Any], **extra: Any) -> dict[str, Any]:
    return {"message": "hello", "script": list(script), **extra}


P = lambda pct, msg: {"op": "progress", "pct": pct, "msg": msg}  # noqa: E731
R = lambda **payload: {"op": "result", "payload": payload}  # noqa: E731
F = lambda cls, msg="nope", **kw: {"op": "fail", "class": cls, "msg": msg, **kw}  # noqa: E731
HIT = lambda url, thumb: {  # noqa: E731
    "op": "result",
    "kind": "RevImgHit",
    "payload": {"engine": "t", "page_url": url, "canonical_url": url, "thumb_url": thumb, "rank": 1},
}


def steps() -> list[dict[str, Any]]:
    """The scenario: HTTP steps (method, path, body) and RUN steps (op, args). `{name}` in a path
    or an argument is a job id an earlier step saved (`save`); `{name.runs[i]}` a run of it."""
    s: list[dict[str, Any]] = []

    def http(
        name: str,
        method: str,
        path: str,
        body: Any = ...,
        *,
        query: list[tuple[str, str]] | None = None,
        save: str | None = None,
        headers: list[tuple[str, str]] | None = None,
    ) -> None:
        s.append(
            {
                "kind": "http",
                "name": name,
                "method": method,
                "path": path,
                "json": body,
                "query": query or [],
                "save": save,
                "headers": headers or [],
            }
        )
        if save:  # the job's rows, which also name its runs for later steps
            s.append(
                {
                    "kind": "run",
                    "name": f"run/state-{save}-created",
                    "op": "state",
                    "args": {"job": "{" + save + "}"},
                }
            )

    def run(name: str, op: str, **args: Any) -> None:
        s.append({"kind": "run", "name": name, "op": op, "args": args})

    jobs = f"/api/cases/{CASE_A}/jobs"
    # Creating jobs: refusals first.
    http("jobs/create-no-adapters", "POST", jobs, {"adapters": [], "input": {}})
    http("jobs/create-no-body", "POST", jobs)
    http("jobs/create-no-input", "POST", jobs, {"adapters": ["t_echo"]})
    http("jobs/create-input-list", "POST", jobs, {"adapters": ["t_echo"], "input": []})
    http("jobs/create-51-adapters", "POST", jobs, {"adapters": ["t_echo"] * 51, "input": {}})
    http("jobs/create-each-empty", "POST", jobs, {"adapters": ["t_echo"], "input": {}, "each": []})
    http(
        "jobs/create-missing-case",
        "POST",
        f"/api/cases/{MISSING}/jobs",
        {"adapters": ["t_echo"], "input": echo()},
    )
    http(
        "jobs/create-archived",
        "POST",
        f"/api/cases/{CASE_ARCH}/jobs",
        {"adapters": ["t_echo"], "input": echo()},
    )
    http("jobs/create-unknown", "POST", jobs, {"adapters": ["t_echo", "nope"], "input": echo()})
    http("jobs/create-off", "POST", jobs, {"adapters": ["t_off"], "input": echo()})
    http("jobs/create-missing-config", "POST", jobs, {"adapters": ["t_needs"], "input": echo()})
    http(
        "jobs/create-bad-input",
        "POST",
        jobs,
        {"adapters": ["t_echo"], "input": {"message": "", "loud": "maybe"}},
    )
    http(
        "jobs/create-each-bad",
        "POST",
        jobs,
        {
            "adapters": ["t_echo"],
            "input": {"message": "x"},
            "each": [{"message": "ok"}, {"message": 5}, {"other": 1}],
        },
    )
    http(
        "jobs/create-too-many-runs",
        "POST",
        jobs,
        {
            "adapters": ["t_echo", "t_second", "t_vpn"],
            "input": {},
            "each": [{"message": str(i)} for i in range(34)],
        },
    )
    http("jobs/create-noisy-off", "POST", jobs, {"adapters": ["t_echo"], "input": echo(loud=True)})
    http(
        "jobs/create-borrow-unknown", "POST", jobs, {"adapters": ["t_echo"], "input": echo(browser="t_echo")}
    )
    http("jobs/create-borrow-missing", "POST", jobs, {"adapters": ["t_echo"], "input": echo(browser="none")})
    # Adapters.
    http("adapters/list", "GET", "/api/adapters")
    http("adapters/patch-route", "PATCH", "/api/adapters/t_browser", {"egress_route": "tor"})
    http("adapters/patch-bad-route", "PATCH", "/api/adapters/t_browser", {"egress_route": "nowhere"})
    http("adapters/patch-missing", "PATCH", "/api/adapters/nope", {"enabled": True})
    http("adapters/patch-enable", "PATCH", "/api/adapters/t_off", {"enabled": True})
    http("adapters/patch-nothing", "PATCH", "/api/adapters/t_off", {})
    http("adapters/patch-null", "PATCH", "/api/adapters/t_off", {"enabled": None, "egress_route": None})
    http("adapters/patch-disable-needs", "PATCH", "/api/adapters/t_needs", {"enabled": True})
    # A job that works: progress, results, evidence, an entity.
    http(
        "jobs/create-echo",
        "POST",
        jobs,
        {
            "adapters": ["t_echo", "t_echo"],
            "input": echo(
                P(10.0, "start"),
                R(text="line 1", n=1),
                {"op": "capture", "data": "hello evidence", "mime": "text/plain", "name": "m.txt"},
                {"op": "entity", "schema": "HdDomain", "props": {"name": "example.net"}},
                P(150.25, "past the end"),
                {"op": "tool_version", "value": "faketool 1.2.3"},
            ),
            "recipe": "demo",
        },
        save="echo",
    )
    run("run/echo", "execute_run", run="{echo.runs[0]}")
    run("run/echo-again", "execute_run", run="{echo.runs[0]}")
    run("run/state-echo", "state", job="{echo}")
    http("jobs/get-echo", "GET", "/api/jobs/{echo}")
    http("jobs/results-echo", "GET", "/api/jobs/{echo}/results")
    http("jobs/results-echo-kind", "GET", "/api/jobs/{echo}/results", query=[("kind", "TextLine")])
    http("jobs/results-echo-other-kind", "GET", "/api/jobs/{echo}/results", query=[("kind", "Nope")])
    http("jobs/events-echo", "GET", "/api/jobs/{echo}/events")
    # Retries, then failure; a blocked run; a crash: a partial job.
    http(
        "jobs/create-mixed",
        "POST",
        jobs,
        {
            "adapters": ["t_echo", "t_second"],
            "input": {"message": "x"},
            "each": [
                {"script": [R(text="kept"), F("SourceUnavailable", "down")]},
                {"script": [F("RateLimited", "slow down", retry_after=7)]},
                {"script": [F("Blocked", "blocked")]},
                {"script": [{"op": "crash", "msg": "boom"}]},
                {"script": [F("Timeout", "slow")]},
            ],
        },
        save="mixed",
    )
    for i in range(10):
        run(f"run/mixed-{i}", "execute_run", run=f"{{mixed.runs[{i}]}}")
    for i in (0, 1, 4, 5, 6, 9):
        run(f"run/mixed-retry-{i}", "execute_run", run=f"{{mixed.runs[{i}]}}")
    for i in (0, 1, 4, 5, 6, 9):
        run(f"run/mixed-retry2-{i}", "execute_run", run=f"{{mixed.runs[{i}]}}")
    run("run/state-mixed", "state", job="{mixed}")
    http("jobs/events-mixed-after", "GET", "/api/jobs/{mixed}/events", query=[("after", "{event_mark}")])
    http(
        "jobs/events-mixed-header",
        "GET",
        "/api/jobs/{mixed}/events",
        headers=[("last-event-id", "{event_mark}")],
    )
    # Route down: fails closed.
    http("jobs/create-vpn", "POST", jobs, {"adapters": ["t_vpn"], "input": echo(R(text="never"))}, save="vpn")
    run("run/vpn", "execute_run", run="{vpn.runs[0]}")
    run("run/state-vpn", "state", job="{vpn}")
    # Browser adapter outside the browser worker; a borrowed browser takes the target's route.
    http("jobs/create-browser", "POST", jobs, {"adapters": ["t_browser"], "input": echo()}, save="browser")
    run("run/browser", "execute_run", run="{browser.runs[0]}")
    http(
        "jobs/create-borrow",
        "POST",
        jobs,
        {"adapters": ["t_echo"], "input": echo(browser="t_browser")},
        save="borrow",
    )
    run("run/state-borrow", "state", job="{borrow}")
    # Noisy on a case that allows it.
    http(
        "jobs/create-noisy",
        "POST",
        f"/api/cases/{CASE_LOUD}/jobs",
        {"adapters": ["t_echo"], "input": echo(loud=True)},
        save="loud",
    )
    # Cancel: one run done, one queued.
    http(
        "jobs/create-cancel",
        "POST",
        jobs,
        {"adapters": ["t_echo", "t_second"], "input": echo()},
        save="cancel",
    )
    run("run/cancel-first", "execute_run", run="{cancel.runs[0]}")
    http("jobs/cancel", "POST", "/api/jobs/{cancel}/cancel")
    http("jobs/cancel-again", "POST", "/api/jobs/{cancel}/cancel")
    run("run/cancel-second", "execute_run", run="{cancel.runs[1]}")
    run("run/state-cancel", "state", job="{cancel}")
    http("jobs/cancel-missing", "POST", f"/api/jobs/{MISSING}/cancel")
    # Cancel before anything ran.
    http("jobs/create-cancel-early", "POST", jobs, {"adapters": ["t_echo"], "input": echo()}, save="early")
    http("jobs/cancel-early", "POST", "/api/jobs/{early}/cancel")
    # Cancel lands while a run works, then the run asks for a retry: it ends cancelled.
    http(
        "jobs/create-cancel-mid",
        "POST",
        jobs,
        {"adapters": ["t_echo"], "input": echo({"op": "request_cancel"}, F("SourceUnavailable"))},
        save="mid",
    )
    run("run/cancel-mid", "execute_run", run="{mid.runs[0]}")
    run("run/state-mid", "state", job="{mid}")
    # Needs a human: the resume is already waiting.
    http(
        "jobs/create-human",
        "POST",
        jobs,
        {"adapters": ["t_echo"], "input": echo({"op": "needs_human", "reason": "solve it"}, R(text="after"))},
        save="human",
    )
    run("run/human-resume-early", "request_resume", run="{human.runs[0]}")
    run("run/human", "execute_run", run="{human.runs[0]}")
    run("run/state-human", "state", job="{human}")
    http("jobs/resume-not-waiting", "POST", "/api/runs/{human.runs[0]}/resume")
    http("jobs/resume-missing", "POST", f"/api/runs/{MISSING}/resume")
    run("run/set-needs-human", "set_run_status", run="{human.runs[0]}", status="needs_human")
    http("jobs/resume", "POST", "/api/runs/{human.runs[0]}/resume")
    # Thumbnails: an engine finds hits; one thumbnail is already in the case.
    http(
        "jobs/create-revimg",
        "POST",
        jobs,
        {
            "adapters": ["t_echo", "t_second"],
            "input": echo(
                HIT("https://a.example/p", "https://img.example/1.jpg"),
                HIT("https://b.example/p", "https://img.example/2.jpg"),
                HIT("https://c.example/p", "https://img.example/2.jpg"),
                HIT("https://d.example/p", None),
                HIT("https://e.example/p", ""),
                HIT("https://f.example/p", "https://img.example/3.jpg"),
            ),
        },
        save="revimg",
    )
    run("run/revimg-first", "execute_run", run="{revimg.runs[0]}")
    run("run/revimg-second", "execute_run", run="{revimg.runs[1]}")
    run("run/state-revimg", "state", job="{revimg}")
    run("run/thumbs", "execute_run", run="{revimg.runs[2]}")
    # Orphans: a queued run and a running one whose worker died long ago.
    http(
        "jobs/create-orphans",
        "POST",
        jobs,
        {"adapters": ["t_echo", "t_second", "t_browser"], "input": echo()},
        save="orphans",
    )
    run(
        "run/orphan-running-fresh",
        "set_run_status",
        run="{orphans.runs[1]}",
        status="running",
        started_minutes_ago=1,
    )
    run(
        "run/orphan-running-stale",
        "set_run_status",
        run="{orphans.runs[0]}",
        status="running",
        started_minutes_ago=60,
    )
    run("run/recover", "recover_orphans", queues=["default"])
    run("run/state-orphans", "state", job="{orphans}")
    # Captures and extraction create jobs through the same path.
    http(
        "jobs/capture",
        "POST",
        f"/api/cases/{CASE_A}/captures",
        {"url": "https://news.example/fire"},
        save="capture",
    )
    http(
        "jobs/capture-archive-quiet",
        "POST",
        f"/api/cases/{CASE_A}/captures",
        {"url": "https://news.example/fire", "archive": True},
    )
    http("jobs/capture-bad-url", "POST", f"/api/cases/{CASE_A}/captures", {"url": "not a url"})
    http(
        "ai/extract-evidence",
        "POST",
        f"/api/cases/{CASE_A}/ai/extract",
        {"evidence_sha256": SHA_TXT},
        save="extract",
    )
    http(
        "ai/extract-note",
        "POST",
        f"/api/cases/{CASE_A}/ai/extract",
        {"note_id": "01JF00000000000000000NOTE1"},
    )
    http(
        "ai/extract-empty-note",
        "POST",
        f"/api/cases/{CASE_A}/ai/extract",
        {"note_id": "01JF00000000000000000NOTE2"},
    )
    http("ai/extract-missing-note", "POST", f"/api/cases/{CASE_A}/ai/extract", {"note_id": MISSING})
    http(
        "ai/extract-both",
        "POST",
        f"/api/cases/{CASE_A}/ai/extract",
        {"note_id": "x", "evidence_sha256": SHA_TXT},
    )
    http("ai/extract-neither", "POST", f"/api/cases/{CASE_A}/ai/extract", {})
    http("ai/extract-gone", "POST", f"/api/cases/{CASE_A}/ai/extract", {"evidence_sha256": SHA_GONE})
    http("ai/extract-disabled", "POST", f"/api/cases/{CASE_B}/ai/extract", {"evidence_sha256": SHA_TXT})
    http("ai/extract-missing-case", "POST", f"/api/cases/{MISSING}/ai/extract", {"evidence_sha256": SHA_TXT})
    # Pivots and case findings.
    for ent in ("ENT01", "ENT02", "ENT03", "ENT04"):
        http(f"graph/pivots-{ent}", "GET", f"/api/entities/hd-u-01JF00000000000000000{ent}/pivots")
    http("graph/pivots-missing", "GET", f"/api/entities/{MISSING}/pivots")
    run("run/read-case", "read_case", case=CASE_A, pivots=True)
    run(
        "run/read-case-small",
        "read_case",
        case=CASE_A,
        pivots=False,
        max_entities=2,
        max_statements=1,
        max_notes=0,
        note_chars=5,
    )
    run("run/read-case-missing", "read_case", case=MISSING, pivots=False)
    # Listing and reading.
    http("jobs/list", "GET", jobs)
    http("jobs/list-page", "GET", jobs, query=[("limit", "2")])
    http("jobs/list-limit-0", "GET", jobs, query=[("limit", "0")])
    http("jobs/list-limit-201", "GET", jobs, query=[("limit", "201")])
    http("jobs/list-cursor", "GET", jobs, query=[("limit", "3"), ("cursor", "{loud}")])
    http("jobs/list-other-case", "GET", f"/api/cases/{CASE_B}/jobs")
    http("jobs/get-seeded", "GET", "/api/jobs/01JF000000000000000000JOB1")
    http("jobs/get-missing", "GET", f"/api/jobs/{MISSING}")
    http("jobs/events-seeded", "GET", "/api/jobs/01JF000000000000000000JOB1/events")
    http("jobs/events-missing", "GET", f"/api/jobs/{MISSING}/events")
    http(
        "jobs/events-bad-after", "GET", "/api/jobs/01JF000000000000000000JOB1/events", query=[("after", "x")]
    )
    run("run/set-durations", "set_durations")
    http("adapters/list-after", "GET", "/api/adapters")
    return s


def fill(value: Any, saved: dict[str, Any]) -> Any:
    if isinstance(value, str):
        out = value
        for key, v in saved.items():
            out = out.replace("{" + key + "}", str(v))
        return out
    if isinstance(value, list):
        return [fill(v, saved) for v in value]
    if isinstance(value, dict):
        return {k: fill(v, saved) for k, v in value.items()}
    return value


async def scalar(db: Database, name: str, p: Any = None) -> Any:
    async with db.session() as s:
        return (await s.execute(text(asyncpg_sql(STATE_SQL[name])), {"p": p})).scalar()


async def json_text(db: Database, name: str, p: Any) -> Any:
    async with db.session() as s:
        # As text, so numbers come back as Postgres wrote them (jsonb numbers, R1's finding).
        wrapped = f"SELECT v::text FROM ({asyncpg_sql(STATE_SQL[name])}) AS t(v)"
        row = (await s.execute(text(wrapped), {"p": p})).scalar()
    return None if row is None else json.loads(row)


async def run_op(deps: runner.Deps, step: dict[str, Any]) -> Any:
    op, a = step["op"], step["args"]
    db = deps.db
    if op == "state":
        return {
            "job": await json_text(db, "job", a["job"]),
            "runs": await json_text(db, "runs", a["job"]),
            "results": await json_text(db, "results", a["job"]),
        }
    if op == "execute_run":
        return await runner.execute_run(deps, a["run"])
    if op == "recover_orphans":
        return await runner.recover_orphans(deps, a["queues"])
    if op == "request_resume":
        await signals.request_resume(deps.redis, a["run"])
        return None
    if op == "set_run_status":
        async with db.session() as s, s.begin():
            started = None
            if "started_minutes_ago" in a:
                started = datetime.now(UTC) - timedelta(minutes=a["started_minutes_ago"])
            await s.execute(
                text(
                    "UPDATE jobs.adapter_run SET status = :st, started_at = coalesce(:t, started_at) WHERE id = :r"
                ),
                {"st": a["status"], "t": started, "r": a["run"]},
            )
        return None
    if op == "set_durations":
        async with db.session() as s, s.begin():
            await s.execute(text(STATE_SQL["set_durations"]))
        return None
    if op == "read_case":
        async with db.session() as s:
            try:
                out = await findings.read_case(
                    s,
                    deps.registry,
                    a["case"],
                    max_entities=a.get("max_entities", 150),
                    max_statements=a.get("max_statements", 40),
                    max_notes=a.get("max_notes", 40),
                    note_chars=a.get("note_chars", 2000),
                    pivots=a["pivots"],
                )
            except AdapterError as exc:
                return {"error_class": exc.error_class, "message": exc.message}
        return out.model_dump(mode="json")
    raise AssertionError(op)


async def run_steps(db: Database, redis: Redis, store_dir: Path) -> list[rec.Raw]:
    enqueuer = RecordingEnqueuer()
    settings = Settings(evidence_dir=store_dir)
    reg = registry()
    store = FilesystemBlobStore(store_dir)
    deps = runner.Deps(db, redis, store, reg, settings, enqueuer)
    state = SimpleNamespace(
        db=db, redis=redis, enqueuer=enqueuer, registry=reg, settings=settings, store=store
    )
    app = app_for(state)
    saved: dict[str, Any] = {}
    raws: list[rec.Raw] = []
    mark_event = await scalar(db, "max_event")
    mark_audit = await scalar(db, "max_audit")
    transport = httpx.ASGITransport(app=app, raise_app_exceptions=False)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        for st in steps():
            if os.environ.get("JOBS_FIXTURES_VERBOSE"):
                sys.stderr.write(f"step {st['name']}\n")
            if st["kind"] == "http":
                saved["event_mark"] = mark_event
                path = fill(st["path"], saved)
                query = [(k, fill(v, saved)) for k, v in st["query"]]
                headers = [(k, fill(v, saved)) for k, v in st["headers"]]
                content: bytes | None = None
                body: dict[str, Any] = {"kind": "none"}
                if st["json"] is not ...:
                    headers.append(("content-type", "application/json"))
                    content = json.dumps(st["json"]).encode()
                    body = {"kind": "json", "json": st["json"]}
                r = await client.request(
                    st["method"], path, params=query or None, headers=headers, content=content
                )
                raw = rec.Raw(
                    name=st["name"],
                    method=st["method"],
                    path=path,
                    query=query,
                    headers=headers,
                    body=body,
                    poll=False,
                )
                raw.status = r.status_code
                raw.response_headers = [
                    (k.lower(), v)
                    for k, v in r.headers.items()
                    if k.lower() in ("content-type", "cache-control", "x-accel-buffering")
                ]
                raw.response_body = r.content
                raws.append(raw)
                if st["save"] and r.status_code == 202:
                    job_id = r.json()["job_id"]
                    saved[st["save"]] = job_id
                    async with db.session() as s:
                        run_ids = (
                            (
                                await s.execute(
                                    text("SELECT id FROM jobs.adapter_run WHERE job_id = :j ORDER BY id"),
                                    {"j": job_id},
                                )
                            )
                            .scalars()
                            .all()
                        )
                    for i, rid in enumerate(run_ids):
                        saved[f"{st['save']}.runs[{i}]"] = rid
                continue
            # A RUN step.
            args = fill(st["args"], saved)
            enqueuer.calls.clear()
            out = await run_op(deps, {"op": st["op"], "args": args})
            if st["op"] == "execute_run":
                # A thumbnail run added to the job: name it for later steps.
                job = next((k for k, v in saved.items() if v == args["run"] and ".runs[" in k), None)
                if job:
                    base = job.split(".runs[")[0]
                    async with db.session() as s:
                        run_ids = (
                            (
                                await s.execute(
                                    text("SELECT id FROM jobs.adapter_run WHERE job_id = :j ORDER BY id"),
                                    {"j": saved[base]},
                                )
                            )
                            .scalars()
                            .all()
                        )
                    for i, rid in enumerate(run_ids):
                        saved[f"{base}.runs[{i}]"] = rid
            answer = {
                "out": out,
                "events": await json_text(db, "events_after", mark_event),
                "audit": await json_text(db, "audit_after", mark_audit),
                "enqueued": list(enqueuer.calls),
            }
            mark_event = await scalar(db, "max_event")
            mark_audit = await scalar(db, "max_audit")
            raw = rec.Raw(
                name=st["name"],
                method="RUN",
                path=f"/{st['op']}",
                query=[],
                headers=[("content-type", "application/json")],
                body={"kind": "json", "json": args},
                poll=False,
            )
            raw.status = 200
            raw.response_headers = [("content-type", "application/json")]
            raw.response_body = json.dumps(answer, ensure_ascii=False).encode()
            raws.append(raw)
        # HTTP steps' writes since the last RUN step, so nothing goes unchecked.
        tail = {
            "out": None,
            "events": await json_text(db, "events_after", mark_event),
            "audit": await json_text(db, "audit_after", mark_audit),
            "enqueued": [],
        }
        raw = rec.Raw(
            name="run/tail",
            method="RUN",
            path="/state",
            query=[],
            headers=[("content-type", "application/json")],
            body={"kind": "json", "json": {}},
            poll=False,
        )
        raw.status = 200
        raw.response_headers = [("content-type", "application/json")]
        raw.response_body = json.dumps(tail, ensure_ascii=False).encode()
        raws.append(raw)
    return raws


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


async def one_run(seed_sql: list[str]) -> list[rec.Raw]:
    owner = Database(scratch(OWNER_URL), pool_size=1)
    try:
        async with owner.session() as s, s.begin():
            for stmt in seed_sql:
                await s.execute(text(stmt))
    finally:
        await owner.engine.dispose()
    db = Database(scratch(APP_URL), pool_size=4)
    DB_HOLDER[:] = [db]
    redis = Redis.from_url(REDIS_URL)
    await redis.flushdb()
    try:
        with tempfile.TemporaryDirectory() as tmp:
            return await run_steps(db, redis, Path(tmp))
    finally:
        await redis.flushdb()
        await redis.aclose()
        await db.engine.dispose()


def fresh_run(seed_sql: list[str]) -> list[rec.Raw]:
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        cfg.attributes["url"] = scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        return asyncio.run(one_run(seed_sql))
    finally:
        asyncio.run(drop_database())


def scenario_fixture() -> dict[str, Any]:
    seed_sql = seed()
    a = fresh_run(seed_sql)
    time.sleep(0.01)
    b = fresh_run(seed_sql)
    atoms_a, atoms_b = rec.Atoms(), rec.Atoms()
    for index, (ra, rb) in enumerate(zip(a, b, strict=True)):
        if (ra.name, ra.status) != (rb.name, rb.status):
            raise rec.Refused(f"{ra.name}: the two runs differ")
        rec.find_atoms(rec.body_tree(ra), rec.body_tree(rb), atoms_a, atoms_b, (index, "$"))
    out_a, out_b = rec.masked(a, atoms_a), rec.masked(b, atoms_b)
    if rec.dump_json(out_a, 1) != rec.dump_json(out_b, 1):
        raise rec.Refused("the two runs still differ after masking")
    rec.check_bound_before_use(out_a)
    return {
        "version": rec.Num("1"),
        "about": "Written by scripts/rust_parity/jobs_fixtures.py from the Python reference. Rerun it; don't edit.",
        "operator": {"username": "operator", "password": "unused"},
        "coverage": {},
        "env": ENV,
        "seed": seed_sql,
        "state_sql": STATE_SQL,
        "exchanges": out_a,
    }


# --- output -------------------------------------------------------------------------------------


def build(parts: Sequence[str]) -> dict[Path, str]:
    patch_new_id()
    files: dict[Path, str] = {}
    if "adapters" in parts:
        files[OUT / "adapters.json"] = json.dumps(adapters_fixture(), indent=1, ensure_ascii=False) + "\n"
    if "pure" in parts:
        files[OUT / "pure.json"] = json.dumps(pure_fixture(), indent=1, ensure_ascii=False) + "\n"
    if "scenario" in parts:
        files[OUT / "scenario.json"] = rec.dump_json(scenario_fixture(), 1) + "\n"
    return files


def main() -> int:
    args = sys.argv[1:]
    parts = [p for p in ("adapters", "pure", "scenario") if f"--{p}" in args] or [
        "adapters",
        "pure",
        "scenario",
    ]
    files = build(parts)
    if "--check" in args:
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
