"""Parity fixtures for the `heimdall-agent` crate (card R20), written by the Python reference.

Files the crate reads, in `crates/heimdall-agent/tests/fixtures/`:

- `adapters.json`: the test adapters both sides register: a scripted round adapter (`ai_georound`,
  kind `ai`), tools named as the tool list names them (`geo_suncalc`, `geo_overpass`, `web_search`,
  `revimg_test`, `media_crop`, `geo_tiles` that is off) and one adapter that is not a tool
  (`t_echo`). Each has its `adapter.toml` text and its input model's JSON schema.
- `rules.json`: the database-free rules of `geoint/agent.py` on hand-picked and seeded random
  inputs: `matches`, `is_tool`, `is_auto`, `unique_requests`, `cut` and `cut_result`. A
  `cut_result` case gives the payload as Postgres prints the `jsonb` it was stored as, which is
  what the runtime reads it from.
- `scenario.json`: the runtime (`jobs/agent.py`) driven through the agent's routes, the
  investigation routes of `api/routes/geoint.py` and the worker (`runner.execute_run`, which ends
  a job and advances its investigation, `AgentRuntime.advance` and `sweep`) on a scratch database.
  Every step is followed by a `RUN /state` step whose answer is what changed since the step before:
  new trail steps, new jobs and their runs, run events, audit rows, the investigations' status,
  agent state and use, the runs made claimable and the cancel signals set. The scenario runs twice
  on two fresh databases and is masked as `contract_api.py` masks the API recording.

The round adapter runs a plan given with each `execute_run` step: ask for the tools on offer
(`tools`), end the round (`finish`, with tool calls or `done`), or fail. What it saw (the tool box,
the refusals `finish_round` gave it) is in the step's answer as `log`.

Needs the test Postgres and Redis of `deploy/docker-compose.test.yml`. From `backend/`:

    uv run --python 3.12 python ../scripts/rust_parity/agent_fixtures.py

`--check` writes nothing and fails when the committed files differ. `--rules-fuzz N --seed S --out
FILE` writes a bigger random rules set; `AGENT_RULES_FIXTURE=FILE cargo test -p heimdall-agent --test
rules` runs on it. Every value is made up and the
random inputs come from a fixed seed, so a rerun writes the same files.
"""

# Seed SQL built from made-up constants; a seeded RNG.
# ruff: noqa: E501, S311, S608

from __future__ import annotations

import asyncio
import json
import os
import random
import sys
import tempfile
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "crates" / "heimdall-agent" / "tests" / "fixtures"
sys.path.insert(0, str(HERE))

ENV = {
    "HEIMDALL_EGRESS__ROUTES": '{"direct":{}, "vpn":{"proxy":"socks5://127.0.0.1:9"}, "tor":{}}',
    "HEIMDALL_GEOINT__AGENT_ADAPTER": "ai_georound",
    "HEIMDALL_GEOINT__AUTO_TOOLS": '["geo_*", "media_crop", "web_search"]',
}
os.environ.update(ENV)

import contract_api as rec  # noqa: E402
import httpx  # noqa: E402
import jobs_fixtures as jf  # noqa: E402
from alembic.config import Config  # noqa: E402
from fastapi import FastAPI  # noqa: E402
from fastapi.exceptions import RequestValidationError  # noqa: E402
from pydantic import BaseModel, Field  # noqa: E402
from redis.asyncio import Redis  # noqa: E402
from sqlalchemy import text  # noqa: E402
from starlette.exceptions import HTTPException as StarletteHTTPException  # noqa: E402
from store_fixtures import APP_URL, OWNER_URL, SUPER_URL  # noqa: E402

from alembic import command  # noqa: E402
from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary  # noqa: E402
from heimdall.adapters.registry import Registry  # noqa: E402
from heimdall.api.deps import current_operator  # noqa: E402
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation  # noqa: E402
from heimdall.api.routes import geoint as geoint_routes  # noqa: E402
from heimdall.core.config import Settings  # noqa: E402
from heimdall.core.db import Database  # noqa: E402
from heimdall.core.errors import ERROR_CLASSES, AdapterError  # noqa: E402
from heimdall.evidence.blobstore import FilesystemBlobStore  # noqa: E402
from heimdall.geoint import agent as rules  # noqa: E402
from heimdall.geoint.types import ToolRequest  # noqa: E402
from heimdall.jobs import runner  # noqa: E402
from heimdall.jobs.agent import AgentRuntime  # noqa: E402

RNG = random.Random(20261218)
SCRATCH = "heimdall_parity_agent"
REDIS_URL = os.environ.get("HEIMDALL_TEST_REDIS_URL", "redis://127.0.0.1:56379/9")
jf.SCRATCH = SCRATCH  # its database helpers read the name when called

# --- test adapters ------------------------------------------------------------------------------


class RoundIn(BaseModel):
    investigation_id: str = Field(min_length=1)
    round: int = Field(ge=1)


PLAN: list[list[dict[str, Any]]] = [[]]
LOG: list[dict[str, Any]] = []


class Round(Adapter):
    """The round adapter: runs `PLAN[0]`, logging what the runtime answered."""

    Input = RoundIn
    Result = jf.FreeResult

    def __init__(self, toml_text: str) -> None:
        import tomllib

        self.meta = AdapterMeta.model_validate(tomllib.loads(toml_text))  # type: ignore[misc]
        self.toml_text = toml_text

    async def run(self, ctx: RunContext, inp: RoundIn) -> RunSummary:
        inv = inp.investigation_id
        for step in PLAN[0]:
            op = step["op"]
            if op == "tools":
                try:
                    box = await ctx.geoint.tools(step.get("investigation_id", inv))
                    LOG.append({"tools": box.model_dump(mode="json")})
                except AdapterError as exc:
                    LOG.append({"tools": exc.error_class, "message": exc.message})
            elif op == "finish":
                try:
                    await ctx.geoint.finish_round(
                        step.get("investigation_id", inv),
                        tool_calls=[ToolRequest.model_validate(c) for c in step.get("calls", [])],
                        done=step.get("done"),
                    )
                    LOG.append({"finish": "ok"})
                except AdapterError as exc:
                    LOG.append({"finish": exc.error_class, "message": exc.message})
            elif op == "fail":
                raise ERROR_CLASSES[step["class"]](step["msg"])
            else:
                raise AssertionError(op)
        return RunSummary(message=f"round {inp.round}")

    def noisy(self, inp: RoundIn) -> bool:
        return False

    def browser_of(self, inp: RoundIn) -> str | None:
        return None


ADAPTERS: list[tuple[Adapter, str]] = [
    (
        Round(jf.toml("ai_georound", kind="ai")),
        "the round adapter: input {investigation_id, round}; runs the step's plan",
    ),
    (jf.Scripted(jf.toml("geo_suncalc", kind="tool")), "scripted; an auto tool"),
    (jf.Scripted(jf.toml("geo_overpass")), "scripted; an auto tool"),
    (jf.Scripted(jf.toml("web_search")), "scripted; an auto tool, outside when input.loud"),
    (jf.Scripted(jf.toml("revimg_test")), "scripted; an outside tool (not in the auto list)"),
    (jf.Typed(jf.toml("media_crop", kind="tool"), jf.Sha256In), "input {sha256: pattern}; an auto tool"),
    (jf.Scripted(jf.toml("geo_tiles", top="enabled_by_default = false")), "scripted; a tool that is off"),
    (jf.Scripted(jf.toml("t_echo")), "scripted; not a tool"),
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
                "toml": adapter.toml_text,  # type: ignore[attr-defined]
                "input_schema": adapter.Input.model_json_schema(),
                "note": note,
                "config_hash": r.config_hash,
            }
        )
    return {"environ": {}, "adapters": out}


# --- the rules ----------------------------------------------------------------------------------

ODD_CHARS = [
    "a",
    "Z",
    " ",
    "\t",
    "\n",
    "\x0b",
    "\x1c",
    "\x1f",
    "\x85",
    "\xa0",
    "\u2003",
    "\u3000",
    "é",
    "…",
    "😀",
    "\x00",
    '"',
    "\\",
    "\u200b",
]


def rand_text(n: int) -> str:
    return "".join(RNG.choice(ODD_CHARS) for _ in range(n))


def rand_value(depth: int = 0) -> Any:
    r = RNG.random()
    if depth > 2 or r < 0.5:
        return RNG.choice(
            [
                RNG.randint(-(10**6), 10**6),
                RNG.random() * 10 ** RNG.randint(-8, 20),
                RNG.choice([0.1, 1.5, 2.0, -0.0, 1e16, 1e-7, 123456789.125]),
                True,
                False,
                None,
                rand_text(RNG.randint(0, 12)),
                "x" * RNG.randint(0, 900),
            ]
        )
    if r < 0.75:
        return [rand_value(depth + 1) for _ in range(RNG.randint(0, 5))]
    return {
        rand_text(RNG.randint(0, 6)).replace("\x00", "") or "k": rand_value(depth + 1)
        for _ in range(RNG.randint(0, 5))
    }


async def jsonb_text(conn: Any, value: Any) -> str:
    return (await conn.execute(text("SELECT CAST(:v AS jsonb)::text"), {"v": json.dumps(value)})).scalar()


def scrub(value: Any) -> Any:
    """Postgres refuses `\\u0000` in jsonb text."""
    if isinstance(value, str):
        return value.replace("\x00", "")
    if isinstance(value, list):
        return [scrub(v) for v in value]
    if isinstance(value, dict):
        return {scrub(k): scrub(v) for k, v in value.items()}
    return value


async def rules_fixture_async(n: int = 250) -> dict[str, Any]:
    from sqlalchemy.ext.asyncio import create_async_engine

    names = [
        "media_crop",
        "geo_x",
        "geo_",
        "geo",
        "revimg_",
        "revimg_bing",
        "web_search",
        "web_searcher",
        "t_echo",
        "",
        "*",
        "MEDIA_CROP",
    ]
    pattern_sets = [
        [],
        ["*"],
        ["geo_*"],
        ["geo_*", "media_crop"],
        ["web_search"],
        ["revimg_*", "t_*"],
        ["geo"],
        ["*geo"],
    ]
    matches = [
        {
            "name": n,
            "patterns": p,
            "matches": rules.matches(n, p),
            "is_tool": rules.is_tool(n),
            "is_auto": rules.is_auto(n, p),
        }
        for n in names
        for p in pattern_sets
    ]
    reqs = []
    pool = [
        {"tool": "geo_suncalc", "input": {"a": 1}},
        {"tool": "geo_suncalc", "input": {"a": 1.0}},
        {"tool": "geo_suncalc", "input": {"a": True}},
        {"tool": "geo_suncalc", "input": {"a": -0.0}},
        {"tool": "geo_suncalc", "input": {"a": 0.0}},
        {"tool": "geo_suncalc", "input": {"b": [1, 2], "a": 1}},
        {"tool": "geo_suncalc", "input": {"a": 1, "b": [1, 2]}},
        {"tool": "media_crop", "input": {"a": 1}},
        {"tool": "media_crop", "input": {"é": "ü"}},
        {"tool": "media_crop", "input": {}},
    ]
    for _ in range(150):
        picked = [dict(RNG.choice(pool)) for _ in range(RNG.randint(0, 8))]
        for p in picked:
            p["reason"] = rand_text(RNG.randint(0, 4))
        out = rules.unique_requests([ToolRequest.model_validate(p) for p in picked])
        reqs.append({"requests": picked, "unique": [r.model_dump(mode="json") for r in out]})
    cuts = []
    for limit in (500, 1000, 1, 2, 5):
        for _ in range(60):
            s = (
                rand_text(RNG.randint(0, 8))
                + "y" * RNG.choice([0, 3, limit - 2, limit - 1, limit, limit + 1, limit + 5])
                + rand_text(RNG.randint(0, 8))
            )
            cuts.append({"text": s, "limit": limit, "cut": rules.cut(s, limit)})
    cuts.append({"text": None, "limit": 500, "cut": rules.cut(None)})
    results = []
    engine = create_async_engine(SUPER_URL)
    async with engine.connect() as conn:
        payloads: list[Any] = [
            {},
            {"a": 1},
            {"text": "x" * 3980},
            {"text": "x" * 3981},
            {"text": "é" * 700},
            {"text": "😀" * 400},
            {"a": 1.50, "bb": 1e16, "c": 1e-7, "d": -0.0, "e": [True, None], "long_key_first": "z"},
            {"n": 12345678901234567890},
        ]
        payloads += [scrub({f"k{i}": rand_value() for i in range(RNG.randint(1, 30))}) for _ in range(n)]
        for payload in payloads:
            stored = await jsonb_text(conn, payload)
            kind = RNG.choice(["TextLine", "Hit", "OsmFeature"])
            results.append({"kind": kind, "jsonb": stored, "cut": rules.cut_result(kind, json.loads(stored))})
    await engine.dispose()
    return {
        "limits": {
            "results_max": rules.RESULTS_MAX,
            "result_chars": rules.RESULT_CHARS,
            "evidence_max": rules.EVIDENCE_MAX,
            "detail_chars": rules.DETAIL_CHARS,
        },
        "matches": matches,
        "unique_requests": reqs,
        "cut": cuts,
        "cut_result": results,
    }


# --- seed ---------------------------------------------------------------------------------------

CASE_A, CASE_B, CASE_C = (
    "01JF0000000000000000000CA1",
    "01JF0000000000000000000CB2",
    "01JF0000000000000000000CC3",
)
PNG = "a" * 63 + "1"
PNG_B = "b" * 63 + "2"
PNG_C = "c" * 63 + "3"


def seed() -> list[str]:
    sql = [
        jf.insert(
            'core."case"',
            {
                "id": CASE_A,
                "title": "Street photos",
                "noisy_actions": True,
                "created_at": jf.at(1),
                "updated_at": jf.at(1),
            },
        ),
        jf.insert(
            'core."case"',
            {
                "id": CASE_B,
                "title": "Quiet",
                "noisy_actions": False,
                "created_at": jf.at(2),
                "updated_at": jf.at(2),
            },
        ),
        jf.insert(
            'core."case"',
            {
                "id": CASE_C,
                "title": "Third",
                "noisy_actions": True,
                "created_at": jf.at(3),
                "updated_at": jf.at(3),
            },
        ),
    ]
    for i, (sha, cid) in enumerate(((PNG, CASE_A), (PNG_B, CASE_B), (PNG_C, CASE_C))):
        sql.append(
            jf.insert(
                "evidence.item",
                {
                    "sha256": sha,
                    "case_id": cid,
                    "size": 10,
                    "mime": "image/png",
                    "original_name": f"p{i}.png",
                    "captured_at": jf.at(10 + i),
                    "origin": "upload",
                },
            )
        )
    return sql


# --- the scenario -------------------------------------------------------------------------------

STATE_SQL = {
    "steps_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('investigation_id', s.investigation_id, 'seq', s.seq, 'kind', s.kind, 'payload', s.payload, 'run_id', s.run_id, 'job_id', s.job_id) ORDER BY s.id), '[]') FROM geoint.step s WHERE s.id > $1",
    "jobs_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('id', j.id, 'case_id', j.case_id, 'investigation_id', j.investigation_id, 'recipe', j.recipe, 'input', j.input, 'runs', (SELECT coalesce(jsonb_agg(jsonb_build_object('id', r.id, 'adapter', r.adapter, 'queue', r.queue, 'input', r.input) ORDER BY r.id), '[]') FROM jobs.adapter_run r WHERE r.job_id = j.id)) ORDER BY j.id), '[]') FROM jobs.job j WHERE j.id > $1",
    "events_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('job_id', e.job_id, 'run_id', e.run_id, 'type', e.type, 'payload', e.payload) ORDER BY e.id), '[]') FROM jobs.run_event e WHERE e.id > $1",
    "audit_after": "SELECT coalesce(jsonb_agg(jsonb_build_object('actor', a.actor, 'action', a.action, 'case_id', a.case_id, 'subject_type', a.subject_type, 'subject_id', a.subject_id, 'details', a.details) ORDER BY a.id), '[]') FROM core.audit_log a WHERE a.id > $1",
    "investigations": "SELECT coalesce(jsonb_agg(jsonb_build_object('id', i.id, 'status', i.status, 'agent', i.agent, 'used', i.used) ORDER BY i.id), '[]') FROM geoint.investigation i WHERE CAST($1 AS text) IS NOT NULL",
    "max_step": "SELECT coalesce(max(id), 0) FROM geoint.step",
    "max_event": "SELECT coalesce(max(id), 0) FROM jobs.run_event",
    "max_audit": "SELECT coalesce(max(id), 0) FROM core.audit_log",
    "max_job": "SELECT coalesce(max(id), '') FROM jobs.job",
    "ledger": "INSERT INTO core.ai_usage (case_id, job_id, adapter, provider, model, prompt, hosted, input_tokens, output_tokens, pending) SELECT case_id, id, 'ai_georound', 'fake', 'm', 'geolocate_round.v1', true, $2, $3, false FROM jobs.job WHERE id = (SELECT job_id FROM jobs.adapter_run WHERE id = $1)",
}


def tool(name: str, inp: dict[str, Any] | None = None, reason: str = "") -> dict[str, Any]:
    return {"tool": name, "input": inp if inp is not None else {"message": f"{name} call"}, "reason": reason}


def script(*ops: dict[str, Any], **extra: Any) -> dict[str, Any]:
    return {"message": "go", "script": list(ops), **extra}


R = lambda kind="TextLine", **payload: {"op": "result", "kind": kind, "payload": payload}  # noqa: E731
CAP = lambda data, mime="text/plain": {"op": "capture", "data": data, "mime": mime}  # noqa: E731
FAIL = lambda cls, msg="nope": {"op": "fail", "class": cls, "msg": msg}  # noqa: E731


def steps() -> list[dict[str, Any]]:
    """HTTP steps (method, path, json, save) and RUN steps (op, args). `{inv1}` is an investigation an
    earlier answer gave; `{round:inv1}` the first run of its newest round, `{tool:inv1:geo_suncalc}` its newest run of that tool."""
    s: list[dict[str, Any]] = []

    def http(name: str, method: str, path: str, body: Any = ..., save: str | None = None) -> None:
        s.append({"kind": "http", "name": name, "method": method, "path": path, "json": body, "save": save})

    def run(name: str, op: str, **args: Any) -> None:
        s.append({"kind": "run", "name": name, "op": op, "args": args})

    def inv(n: str) -> str:
        return f"/api/geoint/investigations/{{{n}}}"

    def create(name: str, case: str, sha: str, mode: str, budget: dict[str, int], save: str) -> None:
        http(
            name,
            "POST",
            f"/api/cases/{case}/geoint/investigations",
            {"subject_sha256": sha, "title": save, "mode": mode, "budget": budget},
            save,
        )

    budget = {"max_rounds": 8, "max_tool_calls": 7, "max_input_tokens": 5000}

    # --- inv1: autopilot through the whole state machine ---
    create("inv1/create", CASE_A, PNG, "autopilot", budget, "inv1")
    http("inv1/tools", "GET", inv("inv1") + "/tools")
    http("inv1/pause-idle", "POST", inv("inv1") + "/pause")
    http("inv1/cancel-idle", "POST", inv("inv1") + "/cancel")
    http("inv1/resume-idle", "POST", inv("inv1") + "/resume")
    http("inv1/withdraw-none", "POST", inv("inv1") + "/outside-tools/withdraw")
    http("inv1/run", "POST", inv("inv1") + "/run")
    http("inv1/run-again", "POST", inv("inv1") + "/run")
    http("inv1/next-busy", "POST", inv("inv1") + "/next")
    http("missing/run", "POST", "/api/geoint/investigations/01HZX0000000000000000000ZZ/run")
    http("missing/tools", "GET", "/api/geoint/investigations/01HZX0000000000000000000ZZ/tools")
    run("missing/advance", "advance", investigation="01HZX0000000000000000000ZZ")
    run(
        "inv1/round1",
        "execute_run",
        run="{round:inv1}",
        plan=[
            {"op": "tools"},
            {"op": "finish", "calls": [tool("geo_suncalc")], "done": "too soon"},
            {
                "op": "finish",
                "calls": [
                    tool("geo_suncalc", reason=str(i)) | {"input": {"message": f"m{i}"}} for i in range(21)
                ],
            },
            {"op": "finish", "investigation_id": "01HZX0000000000000000000ZZ", "calls": []},
            {
                "op": "finish",
                "calls": [
                    tool(
                        "geo_suncalc",
                        script(R(text="sun"), R(kind="Hit", text="x" * 5000), CAP("shadow notes")),
                        "the shadows",
                    ),
                    tool(
                        "geo_suncalc",
                        script(R(text="sun"), R(kind="Hit", text="x" * 5000), CAP("shadow notes")),
                        "again",
                    ),
                    tool("media_crop", {"sha256": "nope"}, "bad input"),
                    tool("media_crop", {}, "no input"),
                    tool("t_echo", reason="not a tool"),
                    tool("geo_tiles", reason="off"),
                    tool("nowhere_tool", reason="not installed"),
                    tool("revimg_test", script(R(kind="Hit", url="https://example.test/a")), "outside"),
                    tool("web_search", script(R(text="q")) | {"loud": True}, "loud search"),
                    tool("web_search", script(R(text="quiet")), "quiet search"),
                ],
            },
        ],
    )
    run("inv1/sun", "execute_run", run="{tool:inv1:geo_suncalc}")
    run("inv1/quiet-search", "execute_run", run="{tool:inv1:web_search}")
    http("inv1/tools-held", "GET", inv("inv1") + "/tools")
    run("inv1/advance-waiting", "advance", investigation="{inv1}")
    http("inv1/allow", "POST", inv("inv1") + "/outside-tools/allow")
    http("inv1/allow-again", "POST", inv("inv1") + "/outside-tools/allow")
    http("inv1/tools-allowed", "GET", inv("inv1") + "/tools")
    run("inv1/revimg", "execute_run", run="{tool:inv1:revimg_test}")
    run("inv1/loud", "execute_run", run="{tool:inv1:web_search}")
    run("inv1/ledger2", "ledger", run="{round:inv1}", input=1200, output=300)
    run(
        "inv1/round2",
        "execute_run",
        run="{round:inv1}",
        plan=[
            {"op": "tools"},
            {
                "op": "finish",
                "calls": [
                    tool("revimg_test", script(R(text="r2"))),
                    tool("geo_overpass", script(*[R(n=i) for i in range(25)])),
                ],
            },
        ],
    )
    http("inv1/withdraw", "POST", inv("inv1") + "/outside-tools/withdraw")
    http("inv1/pause", "POST", inv("inv1") + "/pause")
    http("inv1/pause-again", "POST", inv("inv1") + "/pause")
    run("inv1/revimg-cancelled", "execute_run", run="{tool:inv1:revimg_test}")
    run("inv1/overpass", "execute_run", run="{tool:inv1:geo_overpass}")
    http("inv1/resume", "POST", inv("inv1") + "/resume")
    run(
        "inv1/round3-fails",
        "execute_run",
        run="{round:inv1}",
        plan=[{"op": "fail", "class": "SourceUnavailable", "msg": "model down"}],
    )
    run(
        "inv1/round3-retry",
        "execute_run",
        run="{round:inv1}",
        plan=[{"op": "fail", "class": "ParseError", "msg": "bad answer\nfrom the model"}],
    )
    http("inv1/resume-after-fail", "POST", inv("inv1") + "/resume")
    run(
        "inv1/round4-done",
        "execute_run",
        run="{round:inv1}",
        plan=[{"op": "finish", "done": "  a shortlist of two  "}],
    )
    http("inv1/next", "POST", inv("inv1") + "/next")
    run(
        "inv1/round5",
        "execute_run",
        run="{round:inv1}",
        plan=[
            {
                "op": "finish",
                "calls": [
                    tool("media_crop", {"sha256": PNG}),
                    tool("geo_suncalc", script()),
                    tool("geo_overpass", script()),
                ],
            }
        ],
    )
    run("inv1/crop", "execute_run", run="{tool:inv1:media_crop}")
    http("inv1/resume-budget", "POST", inv("inv1") + "/resume")
    run("inv1/ledger6", "ledger", run="{round:inv1}", input=4000, output=10)
    run(
        "inv1/round6",
        "execute_run",
        run="{round:inv1}",
        plan=[{"op": "tools"}, {"op": "finish", "calls": []}],
    )
    http("inv1/run-over-budget", "POST", inv("inv1") + "/run")
    http(
        "inv1/raise-budget",
        "PATCH",
        inv("inv1"),
        {"budget": {"max_rounds": 8, "max_tool_calls": 7, "max_input_tokens": 20000}},
    )
    http("inv1/run-again2", "POST", inv("inv1") + "/run")
    http("inv1/cancel", "POST", inv("inv1") + "/cancel")
    run("inv1/cancelled-round", "execute_run", run="{round:inv1}", plan=[{"op": "finish", "calls": []}])
    run("sweep/1", "sweep")

    # --- inv2: step mode, cancel and close while tools run ---
    create("inv2/create", CASE_A, PNG, "step", budget, "inv2")
    http("inv2/run", "POST", inv("inv2") + "/run")
    run(
        "inv2/round1",
        "execute_run",
        run="{round:inv2}",
        plan=[
            {
                "op": "finish",
                "calls": [
                    tool("geo_suncalc", script(R(text="a"))),
                    tool("geo_overpass", script(R(text="b"))),
                ],
            }
        ],
    )
    http("inv2/next-busy", "POST", inv("inv2") + "/next")
    http("inv2/cancel", "POST", inv("inv2") + "/cancel")
    run("inv2/sun-cancelled", "execute_run", run="{tool:inv2:geo_suncalc}")
    http("inv2/next", "POST", inv("inv2") + "/next")
    run(
        "inv2/round2",
        "execute_run",
        run="{round:inv2}",
        plan=[{"op": "finish", "calls": [tool("geo_suncalc", script(R(text="c")))]}],
    )
    http("inv2/close", "PATCH", inv("inv2"), {"status": "closed"})
    run("inv2/sun-after-close", "execute_run", run="{tool:inv2:geo_suncalc}")
    run("inv2/advance-closed", "advance", investigation="{inv2}")
    http("inv2/run-closed", "POST", inv("inv2") + "/run")
    http("inv2/allow-closed", "POST", inv("inv2") + "/outside-tools/allow")
    http("inv2/reopen", "PATCH", inv("inv2"), {"status": "open"})
    http("inv2/run-reopened", "POST", inv("inv2") + "/run")
    run("inv2/round3", "execute_run", run="{round:inv2}", plan=[{"op": "finish", "calls": []}])

    # --- inv3: a case with noisy actions off ---
    create("inv3/create", CASE_B, PNG_B, "step", budget, "inv3")
    http("inv3/allow-quiet", "POST", inv("inv3") + "/outside-tools/allow")
    http("inv3/tools", "GET", inv("inv3") + "/tools")
    http("inv3/run", "POST", inv("inv3") + "/run")
    run(
        "inv3/round1",
        "execute_run",
        run="{round:inv3}",
        plan=[
            {"op": "tools"},
            {"op": "finish", "calls": [tool("revimg_test"), tool("web_search", script() | {"loud": True})]},
        ],
    )
    run("inv3/llm-off", "sql", stmt=f"UPDATE core.\"case\" SET llm_policy = 'disabled' WHERE id = '{CASE_B}'")
    http("inv3/next-llm-off", "POST", inv("inv3") + "/next")
    run("inv3/llm-on", "sql", stmt=f"UPDATE core.\"case\" SET llm_policy = 'hosted' WHERE id = '{CASE_B}'")

    # --- inv4: going on without the held calls; a round in another case ---
    create("inv4/create", CASE_C, PNG_C, "step", budget, "inv4")
    http("inv4/run", "POST", inv("inv4") + "/run")
    run(
        "inv4/wrong-case",
        "execute_run",
        run="{round:inv4}",
        plan=[
            {"op": "tools", "investigation_id": "{inv1}"},
            {"op": "finish", "investigation_id": "{inv1}", "calls": []},
            {"op": "finish", "calls": [tool("revimg_test"), tool("geo_suncalc", script())]},
        ],
    )
    run("inv4/sun", "execute_run", run="{tool:inv4:geo_suncalc}")
    http("inv4/next-declines", "POST", inv("inv4") + "/next")
    http("inv4/tools-declined", "GET", inv("inv4") + "/tools")
    http("inv4/allow-after-decline", "POST", inv("inv4") + "/outside-tools/allow")
    http("inv4/next2", "POST", inv("inv4") + "/next")
    run(
        "inv4/round2",
        "execute_run",
        run="{round:inv4}",
        plan=[{"op": "finish", "calls": [tool("revimg_test", script(R(text="now")))]}],
    )
    http("inv4/pause", "POST", inv("inv4") + "/pause")
    run(
        "inv4/revimg-gone",
        "sql",
        stmt="DELETE FROM jobs.job WHERE id = (SELECT job_id FROM jobs.adapter_run WHERE adapter = 'revimg_test' ORDER BY id DESC LIMIT 1)",
    )
    run("inv4/advance-gone", "advance", investigation="{inv4}")
    http("inv4/resume", "POST", inv("inv4") + "/resume")

    # --- inv5: autopilot; the case is archived under a running round ---
    create(
        "inv5/create",
        CASE_C,
        PNG_C,
        "autopilot",
        {"max_rounds": 2, "max_tool_calls": 1, "max_input_tokens": 1000},
        "inv5",
    )
    http("inv5/run", "POST", inv("inv5") + "/run")
    run("inv5/archive", "sql", stmt=f"UPDATE core.\"case\" SET status = 'archived' WHERE id = '{CASE_C}'")
    run(
        "inv5/round1",
        "execute_run",
        run="{round:inv5}",
        plan=[{"op": "finish", "investigation_id": "{inv4}", "calls": []}, {"op": "finish", "calls": []}],
    )
    run("inv5/unarchive", "sql", stmt=f"UPDATE core.\"case\" SET status = 'open' WHERE id = '{CASE_C}'")
    http("inv5/resume", "POST", inv("inv5") + "/resume")
    run(
        "inv5/job-gone",
        "sql",
        stmt="DELETE FROM jobs.job WHERE id = (SELECT agent->>'round_job_id' FROM geoint.investigation WHERE title = 'inv5')",
    )
    run("inv5/advance-gone", "advance", investigation="{inv5}")
    http("inv5/resume-again", "POST", inv("inv5") + "/resume")
    http("inv4/next-final", "POST", inv("inv4") + "/next")
    run("sweep/2", "sweep")
    return s


def fill(value: Any, saved: dict[str, str]) -> Any:
    return jf.fill(value, saved)


async def scalar(db: Database, name: str, p: Any = None) -> Any:
    async with db.session() as s:
        return (await s.execute(text(jf.asyncpg_sql(STATE_SQL[name])), {"p": p})).scalar()


async def json_text(db: Database, name: str, p: Any) -> Any:
    async with db.session() as s:
        wrapped = f"SELECT v::text FROM ({jf.asyncpg_sql(STATE_SQL[name])}) AS t(v)"
        row = (await s.execute(text(wrapped), {"p": p})).scalar()
    return None if row is None else json.loads(row)


async def name_jobs(db: Database, saved: dict[str, str]) -> None:
    """`{round:inv1}`: the first run of inv1's newest round; `{tool:inv1:geo_suncalc}`: the newest
    run of that tool in a job of inv1."""
    async with db.session() as s:
        rows = (
            await s.execute(
                text(
                    "SELECT i.title, r.adapter, r.id, (j.id = i.agent->>'round_job_id') FROM jobs.adapter_run r "
                    "JOIN jobs.job j ON j.id = r.job_id JOIN geoint.investigation i ON i.id = j.investigation_id ORDER BY r.id"
                )
            )
        ).all()
    for title, adapter, run_id, is_round in rows:
        saved[f"tool:{title}:{adapter}"] = run_id
        if is_round:
            saved[f"round:{title}"] = run_id


async def run_op(deps: runner.Deps, agent: AgentRuntime, op: str, a: dict[str, Any]) -> Any:
    db = deps.db
    if op == "execute_run":
        PLAN[0] = a.get("plan", [])
        return await runner.execute_run(deps, a["run"])
    if op == "advance":
        return await agent.advance(a["investigation"])
    if op == "sweep":
        return await agent.sweep()
    if op == "ledger":
        async with db.session() as s, s.begin():
            await s.execute(
                text(STATE_SQL["ledger"].replace("$1", ":j").replace("$2", ":i").replace("$3", ":o")),
                {"j": a["run"], "i": a["input"], "o": a["output"]},
            )
        return None
    if op == "sql":
        owner = Database(jf.scratch(OWNER_URL), pool_size=1)
        try:
            async with owner.session() as s, s.begin():
                await s.execute(text(a["stmt"]))
        finally:
            await owner.engine.dispose()
        return None
    raise AssertionError(op)


def run_raw(name: str, op: str, args: Any, answer: Any) -> rec.Raw:
    raw = rec.Raw(
        name=name,
        method="RUN",
        path=f"/{op}",
        query=[],
        headers=[("content-type", "application/json")],
        body={"kind": "json", "json": args},
        poll=False,
    )
    raw.status = 200
    raw.response_headers = [("content-type", "application/json")]
    raw.response_body = json.dumps(answer, ensure_ascii=False).encode()
    return raw


async def cancel_keys(redis: Redis) -> list[str]:
    keys = sorted(k.decode() for k in await redis.keys("cancel:job:*"))
    await redis.delete(*keys) if keys else None
    return keys


async def run_steps(db: Database, redis: Redis, store_dir: Path) -> list[rec.Raw]:
    enqueuer = jf.RecordingEnqueuer()
    settings = Settings(evidence_dir=store_dir)
    reg = registry()
    store = FilesystemBlobStore(store_dir)
    deps = runner.Deps(db, redis, store, reg, settings, enqueuer)
    agent = deps.agent
    state = SimpleNamespace(
        db=db, redis=redis, enqueuer=enqueuer, registry=reg, settings=settings, store=store
    )
    app = FastAPI()
    app.state.heimdall = state
    app.add_exception_handler(Problem, handle_problem)  # type: ignore[arg-type]
    app.add_exception_handler(RequestValidationError, handle_validation)  # type: ignore[arg-type]
    app.add_exception_handler(StarletteHTTPException, handle_http)  # type: ignore[arg-type]
    app.include_router(geoint_routes.router, prefix="/api")
    app.dependency_overrides[current_operator] = lambda: None
    saved: dict[str, str] = {}
    raws: list[rec.Raw] = []
    marks = {k: await scalar(db, k) for k in ("max_step", "max_event", "max_audit", "max_job")}

    async def snapshot(out: Any) -> dict[str, Any]:
        answer = {
            "out": out,
            "log": list(LOG),
            "steps": await json_text(db, "steps_after", marks["max_step"]),
            "jobs": await json_text(db, "jobs_after", marks["max_job"]),
            "events": await json_text(db, "events_after", marks["max_event"]),
            "audit": await json_text(db, "audit_after", marks["max_audit"]),
            "investigations": await json_text(db, "investigations", "x"),
            "enqueued": list(enqueuer.calls),
            "cancels": await cancel_keys(redis),
        }
        LOG.clear()
        enqueuer.calls.clear()
        for k in marks:
            marks[k] = await scalar(db, k)
        await name_jobs(db, saved)
        return answer

    transport = httpx.ASGITransport(app=app, raise_app_exceptions=False)
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        for st in steps():
            if os.environ.get("AGENT_FIXTURES_VERBOSE"):
                sys.stderr.write(f"step {st['name']}\n")
            if st["kind"] == "http":
                path = fill(st["path"], saved)
                headers: list[tuple[str, str]] = []
                content: bytes | None = None
                body: dict[str, Any] = {"kind": "none"}
                if st["json"] is not ...:
                    headers.append(("content-type", "application/json"))
                    content = json.dumps(st["json"]).encode()
                    body = {"kind": "json", "json": st["json"]}
                r = await client.request(st["method"], path, headers=headers, content=content)
                raw = rec.Raw(
                    name=st["name"],
                    method=st["method"],
                    path=path,
                    query=[],
                    headers=headers,
                    body=body,
                    poll=False,
                )
                raw.status = r.status_code
                raw.response_headers = [
                    (k.lower(), v) for k, v in r.headers.items() if k.lower() == "content-type"
                ]
                raw.response_body = r.content
                raws.append(raw)
                if st["save"]:
                    saved[st["save"]] = r.json()["id"]
                raws.append(run_raw(f"{st['name']}/state", "state", {}, await snapshot(None)))
                continue
            args = fill(st["args"], saved)
            out = await run_op(deps, agent, st["op"], args)
            raws.append(run_raw(st["name"], st["op"], args, await snapshot(out)))
    return raws


async def one_run(seed_sql: list[str]) -> list[rec.Raw]:
    owner = Database(jf.scratch(OWNER_URL), pool_size=1)
    try:
        async with owner.session() as s, s.begin():
            for stmt in seed_sql:
                await s.execute(text(stmt))
    finally:
        await owner.engine.dispose()
    db = Database(jf.scratch(APP_URL), pool_size=4)
    jf.DB_HOLDER[:] = [db]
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
    asyncio.run(jf.recreate_database())
    try:
        cfg = Config(str(jf.ALEMBIC_INI))
        cfg.attributes["url"] = jf.scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        return asyncio.run(one_run(seed_sql))
    finally:
        asyncio.run(jf.drop_database())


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
        "about": "Written by scripts/rust_parity/agent_fixtures.py from the Python reference. Rerun it; don't edit.",
        "operator": {"username": "operator", "password": "unused"},
        "coverage": {},
        "env": ENV,
        "seed": seed_sql,
        "state_sql": STATE_SQL,
        "exchanges": out_a,
    }


def build(parts: list[str]) -> dict[Path, str]:
    jf.patch_new_id()
    from heimdall.geoint import service as geoint_service

    geoint_service.new_id = jf.monotonic_id  # type: ignore[assignment]
    files: dict[Path, str] = {}
    if "adapters" in parts:
        files[OUT / "adapters.json"] = json.dumps(adapters_fixture(), indent=1, ensure_ascii=False) + "\n"
    if "rules" in parts:
        files[OUT / "rules.json"] = (
            json.dumps(asyncio.run(rules_fixture_async()), indent=1, ensure_ascii=False) + "\n"
        )
    if "scenario" in parts:
        files[OUT / "scenario.json"] = rec.dump_json(scenario_fixture(), 1) + "\n"
    return files


def main() -> int:
    args = sys.argv[1:]
    if "--rules-fuzz" in args:
        n = int(args[args.index("--rules-fuzz") + 1])
        RNG.seed(int(args[args.index("--seed") + 1]) if "--seed" in args else 1)
        out = Path(args[args.index("--out") + 1])
        out.write_text(json.dumps(asyncio.run(rules_fixture_async(n)), indent=1, ensure_ascii=False) + "\n")
        return 0
    parts = [p for p in ("adapters", "rules", "scenario") if f"--{p}" in args] or [
        "adapters",
        "rules",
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
