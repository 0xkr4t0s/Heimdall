"""Parity fixtures for the `heimdall-graph` crate (card R9), written by the Python reference code.

The graph's behaviour is a sequence of database changes, so the fixtures are scenarios: a list of
operations (writes, retractions, merges, undo, split, suggestion decisions, AI proposal decisions,
and reads), what the Python code answered to each, and the state the database was left in
(entities, statements, edges, suggestions, merge log, audit rows). `crates/heimdall-graph/tests/
parity.rs` replays each scenario against the Rust crate on a fresh database and must get the same
answers and the same state.

Files in `crates/heimdall-graph/tests/fixtures/`:

- `pure.json`: statement keys (`key_of`), edges (`edges_for`), default confidences, `compatible`.
- `inputs.json`: what the routes read and write besides the graph: request bodies checked by the
  routes' pydantic models (the errors, or the values read, with dict order kept), `since` query
  values read as pydantic reads a `datetime`, and floats as pydantic writes them in a response.
- `scenarios.json`: hand-written scenarios (the cases of the Python integration tests) and seeded
  random ones that mix every operation over a small pool of names, emails, phones and LEIs, so
  that strong matches, email matches, suggestions, kept-apart pairs and chains of merges meet.

Ids that are random in both implementations (`hd-u-<ulid>` entities, merge and suggestion ids) are
replaced by `U1`, `M1`, `S1`... in the order the rows were created; timestamps are left out
(whether a statement was seen again, retracted or undone is kept). Lists whose order Python leaves
to the database or to random ids are sorted. Statement and edge ids are kept: both implementations
start from an empty database and must insert in the same order.

Needs the Postgres of `deploy/docker-compose.test.yml`; it works in a scratch database it creates
and drops. From the repository root:

    PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/graph_fixtures.py

`--random N` and `--seed S` set the random scenarios (default 40, seed 1); `--out DIR` writes
elsewhere (`GRAPH_PARITY_DIR=DIR cargo test -p heimdall-graph --test parity` replays such a set).
`--check` writes nothing and fails when the committed files differ.
"""

from __future__ import annotations

import argparse
import asyncio
import difflib
import itertools
import json
import os
import random
import re
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

from alembic.config import Config
from sqlalchemy import select, text
from sqlalchemy.engine import make_url
from sqlalchemy.ext.asyncio import AsyncSession, create_async_engine

from alembic import command
from heimdall.core.db import Database
from heimdall.graph import crosscase, proposals, queries, resolution
from heimdall.graph.edges import edges_for
from heimdall.graph.models import Entity, MergeLog, Statement
from heimdall.graph.service import (
    GraphError,
    Source,
    compatible,
    default_confidence,
    key_of,
    retract_statement,
    write_entity,
)

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-graph" / "tests" / "fixtures"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_graph"

SUPER_URL = os.environ.get(
    "HEIMDALL_TEST_SUPER_URL", "postgresql+asyncpg://postgres:test-superuser@127.0.0.1:55432/heimdall"
)
OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)

# The fixed rows every scenario starts with: two cases, an extraction run and a plain adapter run
# in each, and one evidence item per case. The Rust test inserts the same rows (tests/parity.rs).
CASES = {"A": "01JCASEA000000000000000000", "B": "01JCASEB000000000000000000"}
JOBS = {"A": "01JJOBA0000000000000000000", "B": "01JJOBB0000000000000000000"}
RUNS = {
    "A": "01JRUNA0000000000000000001",
    "A2": "01JRUNA0000000000000000002",
    "B": "01JRUNB0000000000000000001",
}
RUN_CASE = {"A": "A", "A2": "A", "B": "B"}
EVIDENCE = {
    "A": "a" * 64,
    "B": "b" * 64,
}
FIXED = set(CASES.values()) | set(JOBS.values()) | set(RUNS.values())

SETUP_SQL = [
    "INSERT INTO core.case (id, title) VALUES ('{A}', 'Case A'), ('{B}', 'Case B')",
    "INSERT INTO jobs.job (id, case_id, input) VALUES ('{JA}', '{A}', '{{}}'), ('{JB}', '{B}', '{{}}')",
    "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue) VALUES "
    "('{RA}', '{JA}', 'ai_extract', '1', 'x', '{{}}', 'ai'), "
    "('{RA2}', '{JA}', 'ai_extract', '1', 'x', '{{}}', 'ai'), "
    "('{RB}', '{JB}', 'ai_extract', '1', 'x', '{{}}', 'ai')",
    "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin) VALUES "
    "('{EA}', '{A}', 1, 'text/plain', now(), 'upload'), ('{EB}', '{B}', 1, 'text/plain', now(), 'upload')",
]
TABLES = (
    "graph.merge_log, graph.merge_suggestion, graph.edge, graph.statement, graph.entity, "
    "evidence.item, jobs.adapter_run, jobs.job, core.case"
)


def setup_sql() -> list[str]:
    values = {
        "A": CASES["A"],
        "B": CASES["B"],
        "JA": JOBS["A"],
        "JB": JOBS["B"],
        "RA": RUNS["A"],
        "RA2": RUNS["A2"],
        "RB": RUNS["B"],
        "EA": EVIDENCE["A"],
        "EB": EVIDENCE["B"],
    }
    return [sql.format(**values) for sql in SETUP_SQL]


def scratch(url: str) -> str:
    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


async def recreate_database() -> None:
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
    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
    await engine.dispose()


# ---- pure functions -------------------------------------------------------------------------

EDGE_CASES: list[tuple[str, str, list[tuple[str, str]]]] = [
    ("Ownership", "own1", [("owner", "p1"), ("asset", "c1"), ("percentage", "60")]),
    (
        "Ownership",
        "own2",
        [("owner", "p1"), ("owner", "p2"), ("asset", "c1"), ("asset", "c2"), ("owner", "p1")],
    ),
    ("Ownership", "own3", [("owner", "p1")]),
    ("Ownership", "own4", [("asset", "c1"), ("proof", "d1"), ("proof", "d2")]),
    ("UserAccount", "acct", [("owner", "p1"), ("username", "jdoe"), ("service", "x")]),
    ("UserAccount", "acct", [("owner", "p1"), ("owner", "p1"), ("owner", "p2")]),
    ("HdResolvesTo", "res", [("domain", "d1"), ("ip", "ip1"), ("ip", "ip2")]),
    ("HdUsesCertificate", "use", [("domain", "d1"), ("certificate", "c1")]),
    ("HdMediaFrame", "frame", [("sourceMedia", "m1"), ("name", "x")]),
    ("Family", "fam", [("person", "p1"), ("relative", "p2"), ("relationship", "sister")]),
    ("UnknownLink", "ul", [("subject", "a"), ("object", "b"), ("role", "x")]),
    ("Person", "p", [("name", "Jane"), ("nosuch", "x")]),
    ("NoSuchSchema", "x", [("owner", "p1")]),
    ("Directorship", "dir", [("director", "p1"), ("organization", "o1")]),
    ("Payment", "pay", [("payer", "a"), ("beneficiary", "b"), ("amount", "5")]),
    ("Membership", "mem", [("member", "a"), ("organization", "b")]),
    ("Associate", "asc", [("person", "a"), ("associate", "b")]),
    ("Documentation", "doc", [("document", "d"), ("entity", "e")]),
    ("HdProfileLink", "pl", [("account", "a"), ("result", "r")]),
]


def edge_schemata() -> list[str]:
    from heimdall.graph.model import model

    return sorted(name for name, schema in model.schemata.items() if schema.edge)


def pure_fixture() -> dict[str, Any]:
    keys = []
    for args in [
        ("hd-1", "name", "Jane", "operator", None, None, None),
        ("hd-1", "name", "Jane", "adapter", "a", "e" * 64, "R"),
        ("hd-1", "name", "Jane", "ai", "ai_extract", "e" * 64, "R1"),
        ("hd-1", "name", "Jane", "ai", "ai_extract", None, None),
        ("hd-1", "email", "jäne@example.com", "adapter", "x", None, None),
        ("hd-u-01J", "note", 'quote "x"\n\\ ☃ 😀', "operator", None, None, "R"),
        ("", "", "", "ai", "", "", ""),
    ]:
        keys.append({"args": list(args), "key": key_of(*args)})
    edges = []
    for schema, entity_id, values in EDGE_CASES:
        specs = edges_for(schema, entity_id, values)
        edges.append(
            {
                "schema": schema,
                "entity_id": entity_id,
                "values": [list(v) for v in values],
                "edges": [
                    [e.source_id, e.target_id, e.rel_entity_id, e.schema, e.prop, e.directed] for e in specs
                ],
            }
        )
    from heimdall.graph.model import model

    names = sorted(model.schemata)
    rng = random.Random(7)  # noqa: S311 (seeded test data)
    pairs = [("Person", "LegalEntity"), ("LegalEntity", "Company"), ("Person", "Company"), ("Thing", "Thing")]
    pairs += [(rng.choice(names), rng.choice(names)) for _ in range(300)]
    pairs += [("Nope", "Person")]
    compat = []
    for a, b in pairs:
        try:
            got = compatible(a, b)
        except KeyError:
            got = "KeyError"
        compat.append([a, b, got])
    return {
        "keys": keys,
        "edges": edges,
        "edge_schemata": edge_schemata(),
        "confidence": {
            kind: default_confidence(kind) for kind in ["api", "browser", "ai", "tool", "media", ""]
        },
        "compatible": compat,
    }


# ---- scenarios ------------------------------------------------------------------------------

ULID = re.compile(r"\b[0-9A-HJKMNP-TV-Z]{26}\b")


class Runner:
    """Runs one scenario's operations against the Python code and records answers and state."""

    def __init__(self, db: Database) -> None:
        self.db = db
        self.saved: dict[str, str] = {}

    async def reset(self) -> None:
        engine = create_async_engine(scratch(OWNER_URL))
        async with engine.begin() as conn:
            await conn.execute(text(f"TRUNCATE {TABLES} RESTART IDENTITY CASCADE"))
            for sql in setup_sql():
                await conn.execute(text(sql))
            self.audit_start = int(
                (await conn.execute(text("SELECT coalesce(max(id), 0) FROM core.audit_log"))).scalar_one()
            )
        await engine.dispose()
        self.saved = {}

    # refs ------------------------------------------------------------------------------------

    async def entity(self, s: AsyncSession, ref: Any) -> str:
        if isinstance(ref, str):
            return ref
        if "saved" in ref:
            return self.saved[ref["saved"]]
        if "u" in ref:  # the k-th entity without a strong identifier, by creation (from 1)
            rows = (
                (
                    await s.execute(
                        text("SELECT id FROM graph.entity WHERE id LIKE 'hd-u-%' ORDER BY created_at, id")
                    )
                )
                .scalars()
                .all()
            )
            return rows[ref["u"] - 1]
        raise ValueError(ref)

    async def statement(self, s: AsyncSession, sel: Any) -> int:
        if isinstance(sel, int):
            return sel
        entity = await self.entity(s, sel["entity"])
        sql = "SELECT id FROM graph.statement WHERE entity_id = :e AND prop = :p"
        params: dict[str, Any] = {"e": entity, "p": sel["prop"]}
        if "value" in sel:
            sql += " AND value = :v"
            params["v"] = sel["value"]
        if "adapter" in sel:
            sql += " AND adapter IS NOT DISTINCT FROM :a"
            params["a"] = sel["adapter"]
        sql += " ORDER BY id"
        rows = (await s.execute(text(sql), params)).scalars().all()
        return rows[sel.get("nth", 0)] if len(rows) > sel.get("nth", 0) else 999999

    async def merge_id(self, s: AsyncSession, ref: Any) -> str:
        if isinstance(ref, str):
            return ref
        rows = (await s.execute(text("SELECT id FROM graph.merge_log ORDER BY ts, id"))).scalars().all()
        return rows[ref["m"] - 1] if len(rows) >= ref["m"] else "01JNOSUCHMERGE000000000000"

    async def suggestion_id(self, s: AsyncSession, ref: Any) -> str:
        if isinstance(ref, str):
            return ref
        a, b = sorted([await self.entity(s, ref["pair"][0]), await self.entity(s, ref["pair"][1])])
        found = await s.scalar(
            text("SELECT id FROM graph.merge_suggestion WHERE entity_a = :a AND entity_b = :b"),
            {"a": a, "b": b},
        )
        return found or "01JNOSUCHSUGGESTION0000000"

    async def props(self, s: AsyncSession, props: dict[str, Any]) -> dict[str, Any]:
        out: dict[str, Any] = {}
        for prop, values in props.items():
            if isinstance(values, list):
                out[prop] = [await self.entity(s, v) if isinstance(v, dict) else v for v in values]
            elif isinstance(values, dict):
                out[prop] = await self.entity(s, values)
            else:
                out[prop] = values
        return out

    # operations -----------------------------------------------------------------------------

    async def run(self, op: dict[str, Any]) -> Any:
        kind = op["op"]
        try:
            async with self.db.session() as s, s.begin():
                return await getattr(self, f"op_{kind}")(s, op)
        except GraphError as exc:
            return {"error": [exc.status, exc.detail]}

    async def op_write(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        src = op.get("source", {"origin": "operator"})
        run = RUNS[src["run"]] if src.get("run") else None
        source = Source(
            origin=src["origin"],
            actor=src.get(
                "actor", "operator" if src["origin"] == "operator" else f"adapter:{src.get('adapter')}"
            ),
            adapter=src.get("adapter"),
            run_id=run,
            evidence_sha256=EVIDENCE[src["evidence"]] if src.get("evidence") else None,
            confidence=src.get("confidence", 1.0),
            ai_status=src.get("ai_status"),
            ai_meta=src.get("ai_meta"),
        )
        invalid: list[str] = []
        entity_id = await self.entity(s, op["entity"]) if "entity" in op else None
        written = await write_entity(
            s,
            case_id=CASES[op.get("case", "A")],
            schema=op["schema"],
            props=await self.props(s, op["props"]),
            source=source,
            entity_id=entity_id,
            citations=op.get("citations"),
            on_invalid=invalid.append if op.get("on_invalid") else None,
            resolve=op.get("resolve", True),
        )
        if "save" in op:
            self.saved[op["save"]] = written.entity.id
        out: dict[str, Any] = {
            "entity": written.entity.id,
            "schema": written.entity.schema,
            "caption": written.entity.caption,
            "created": written.created,
            "new": written.new_statements,
        }
        if op.get("on_invalid"):
            out["invalid"] = invalid
        return out

    async def op_retract(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        sid = await self.statement(s, op["stmt"])
        entity_id = await self.entity(s, op["entity"]) if "entity" in op else None
        st = await retract_statement(s, sid, entity_id=entity_id)
        return {"statement": st.id, "entity": st.entity_id, "retracted": st.retracted_at is not None}

    async def op_merge(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        done = await resolution.merge(s, await self.entity(s, op["keep"]), await self.entity(s, op["merge"]))
        return {
            "log": done.log.id,
            "kept": done.kept.id,
            "schema": done.kept.schema,
            "caption": done.kept.caption,
        }

    async def op_undo(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        log = await resolution.undo_merge(s, await self.merge_id(s, op["merge"]))
        return {"log": log.id, "kept": log.kept_id, "merged": log.merged_id}

    async def op_split(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        ids = [await self.statement(s, sel) for sel in op["stmts"]]
        new = await resolution.split(s, await self.entity(s, op["entity"]), ids)
        if "save" in op:
            self.saved[op["save"]] = new.id
        return {
            "entity": new.id,
            "schema": new.schema,
            "caption": new.caption,
            "fingerprint": new.fingerprint,
        }

    async def op_decide(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        sid = await self.suggestion_id(s, op["suggestion"])
        done = await resolution.decide_suggestion(s, CASES[op.get("case", "A")], sid, accept=op["accept"])
        return {"suggestion": done.id, "status": done.status}

    async def proposal(self, s: AsyncSession, ref: Any) -> str:
        if isinstance(ref, str):
            return ref
        return proposals.proposal_id(RUNS[ref["run"]], await self.entity(s, ref["entity"]))

    async def op_accept(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        pid = await self.proposal(s, op["proposal"])
        ids = None if op.get("stmts") is None else [await self.statement(s, sel) for sel in op["stmts"]]
        edits = {await self.statement(s, sel): value for sel, value in op.get("edits", [])}
        entity = await proposals.accept(s, pid, statement_ids=ids, edits=edits)
        return {"entity": entity.id, "schema": entity.schema, "caption": entity.caption}

    async def op_reject(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        return {"rejected": await proposals.reject(s, await self.proposal(s, op["proposal"]))}

    async def op_read(self, s: AsyncSession, op: dict[str, Any]) -> Any:
        what = op["what"]
        case = CASES[op.get("case", "A")]
        if what == "list_entities":
            got = await queries.list_entities(
                s, case, schemata=op.get("schemata"), q=op.get("q"), limit=op.get("limit", 200)
            )
            return [entity_out(e) for e in got]
        if what == "count_entities":
            return await queries.count_entities(s, case)
        if what == "get_entity":
            return entity_out(await queries.get_entity(s, await self.entity(s, op["entity"])))
        if what == "statements_of":
            got = await queries.statements_of(
                s, await self.entity(s, op["entity"]), include_retracted=op.get("retracted", False)
            )
            return [st.id for st in got]
        if what == "find_by_value":
            hits = await queries.find_by_value(
                s, op["value"], case_id=case if op.get("case") else None, limit=op.get("limit", 200)
            )
            return sorted_json([{"entity": h.entity.id, "prop": h.prop, "value": h.value} for h in hits])
        if what in ("neighbourhood", "case_graph"):
            flt = queries.GraphFilter(sources=tuple(op.get("sources", ())))
            if what == "neighbourhood":
                hood = await queries.neighbourhood(
                    s,
                    case,
                    await self.entity(s, op["root"]),
                    depth=op.get("depth", 1),
                    schemata=op.get("schemata"),
                    limit=op.get("limit", 500),
                    flt=flt,
                )
            else:
                hood = await queries.case_graph(
                    s, case, schemata=op.get("schemata"), limit=op.get("limit", 500), flt=flt
                )
            return {
                "nodes": [[n.entity.id, n.depth] for n in hood.nodes],
                "edges": [
                    [e.id, e.source_id, e.target_id, e.rel_entity_id, e.schema, e.prop, e.directed]
                    for e in hood.edges
                ],
                "truncated": hood.truncated,
                "sort_nodes": what == "neighbourhood",
            }
        if what == "facets":
            f = await queries.facets(s, case)
            return {
                "schemata": f.schemata,
                "sources": f.sources,
                "seen": [f.seen_from is not None, f.seen_to is not None],
            }
        if what == "cross_case":
            entity = await self.entity(s, op["entity"]) if "entity" in op else None
            found = await crosscase.cross_case_matches(s, case, entity_id=entity, limit=op.get("limit", 500))
            return {
                "items": [[m.entity.id, m.other.id, m.other.case_id, m.reason] for m in found.items],
                "truncated": found.truncated,
            }
        if what == "list_suggestions":
            views = await resolution.list_suggestions(s, case, limit=op.get("limit", 200))
            return [
                [v.a.id, v.b.id, v.suggestion.reason, v.suggestion.score, v.suggestion.status] for v in views
            ]
        if what == "merges_of":
            got = await resolution.merges_of(s, await self.entity(s, op["entity"]))
            return [
                [log.id, log.kept_id, log.merged_id, log.actor, log.reason, log.undone_at is not None, e.id]
                for log, e in got
            ]
        if what == "list_proposals":
            found = await proposals.list_proposals(s, case, limit=op.get("limit", 500))
            live = await proposals.live_entities(s, {p.entity.id for p in found})
            return [
                {
                    "id": p.id,
                    "run_id": p.run_id,
                    "entity": p.entity.id,
                    "caption": p.preview_caption,
                    "adapter": p.adapter,
                    "statements": [st.id for st in p.statements],
                    "targets": p.targets,
                    "live": p.entity.id in live,
                }
                for p in found
            ]
        raise ValueError(what)

    # state ----------------------------------------------------------------------------------

    async def state(self) -> dict[str, Any]:
        async with self.db.session() as s:
            entities = (await s.scalars(select(Entity).order_by(Entity.created_at, Entity.id))).all()
            statements = (await s.scalars(select(Statement).order_by(Statement.id))).all()
            edges = (await s.execute(text("SELECT * FROM graph.edge ORDER BY id"))).mappings().all()
            logs = (await s.scalars(select(MergeLog).order_by(MergeLog.ts, MergeLog.id))).all()
            suggestions = (
                (await s.execute(text("SELECT * FROM graph.merge_suggestion ORDER BY created_at, id")))
                .mappings()
                .all()
            )
            audit = (
                (
                    await s.execute(
                        text(
                            "SELECT actor, action, case_id, subject_type, subject_id, details "
                            "FROM core.audit_log "
                            "WHERE id > :start ORDER BY id"
                        ),
                        {"start": self.audit_start},
                    )
                )
                .mappings()
                .all()
            )
        return {
            "entities": [
                [e.id, e.case_id, e.schema, e.base_schema, e.caption, e.fingerprint, e.merged_into]
                for e in entities
            ],
            "statements": [
                [
                    st.id,
                    stored_key(st),
                    st.entity_id,
                    st.case_id,
                    st.prop,
                    st.prop_type,
                    st.value,
                    st.value_norm,
                    st.lang,
                    st.origin,
                    st.adapter,
                    st.run_id,
                    st.evidence_sha256,
                    st.confidence,
                    st.ai_status,
                    st.ai_meta,
                    st.retracted_at is not None,
                    st.last_seen > st.first_seen,
                    st.observed_at == st.first_seen,
                ]
                for st in statements
            ],
            "edges": [
                [
                    e["id"],
                    e["entity_id"],
                    e["source_id"],
                    e["target_id"],
                    e["rel_entity_id"],
                    e["schema"],
                    e["prop"],
                    e["directed"],
                ]
                for e in edges
            ],
            "merge_log": [
                [
                    log.id,
                    log.kept_id,
                    log.merged_id,
                    log.actor,
                    log.reason,
                    log.suggestion_id,
                    log.undone_at is not None,
                ]
                for log in logs
            ],
            "suggestions": [
                [
                    g["id"],
                    g["entity_a"],
                    g["entity_b"],
                    g["reason"],
                    g["score"],
                    g["status"],
                    g["created_at"].isoformat(),
                ]
                for g in suggestions
            ],
            "audit": [dict(row) for row in audit],
        }


def stored_key(st: Statement) -> str:
    """The statement key, or `key_of` when it is the key of its own values: the key hashes the entity
    id, which is random for an entity without a strong identifier."""
    if ("hd-u-" in st.entity_id or "hd-u-" in st.value) and st.key == key_of(
        st.entity_id, st.prop, st.value, st.origin, st.adapter, st.evidence_sha256, st.run_id
    ):
        return "key_of"
    return st.key


def entity_out(e: Entity) -> list[Any]:
    return [e.id, e.schema, e.caption, e.fingerprint, e.merged_into]


def sorted_json(items: list[Any]) -> list[Any]:
    return sorted(items, key=lambda x: json.dumps(x, sort_keys=True))


def mask(results: list[Any], state: dict[str, Any]) -> tuple[list[Any], dict[str, Any]]:
    """Replace random ids by tokens in creation order: entities (U), merges (M), suggestions (S).
    The Rust test masks the same way (tests/parity.rs `mask`)."""
    tokens: dict[str, str] = {}
    for row in state["entities"]:
        if row[0].startswith("hd-u-"):
            tokens.setdefault(row[0][5:], f"U{len([t for t in tokens.values() if t[0] == 'U']) + 1}")
    for row in state["merge_log"]:
        tokens.setdefault(row[0], f"M{len([t for t in tokens.values() if t[0] == 'M']) + 1}")

    def sub(value: Any) -> Any:
        if isinstance(value, str):
            return ULID.sub(
                lambda m: m.group(0) if m.group(0) in FIXED else tokens.get(m.group(0), "?ULID"), value
            )
        if isinstance(value, list):
            return [sub(v) for v in value]
        if isinstance(value, dict):
            return {sub(k): sub(v) for k, v in value.items()}
        return value

    # Suggestions made by one write share their creation time: the pair breaks the tie.
    order = sorted(state["suggestions"], key=lambda g: (g[-1], sub(g[1]), sub(g[2])))
    for row in order:
        tokens.setdefault(row[0], f"S{len([t for t in tokens.values() if t[0] == 'S']) + 1}")
    state = {**state, "suggestions": [g[:-1] for g in state["suggestions"]]}
    masked_state = sub(state)
    masked_state["suggestions"] = sorted_json(masked_state["suggestions"])
    return [canonical(r) for r in sub(results)], masked_state


def canonical(result: Any) -> Any:
    """Sort what Python orders by random ids or leaves to the database."""
    if isinstance(result, dict) and "sort_nodes" in result:
        out = dict(result)
        if out.pop("sort_nodes"):
            out["nodes"] = sorted(out["nodes"], key=lambda n: (n[1], n[0]))
        return out
    return result


def by_score(ops: list[dict[str, Any]], results: list[Any]) -> list[Any]:
    """Suggestions one write made tie on score and creation time, and Python then orders them by
    their random id: write each list by score, then by item, so the file is the same every run.
    The Rust test compares these lists the same way (tests/parity.rs `by_score`)."""
    out = list(results)
    for i, op in enumerate(ops):
        if op.get("what") == "list_suggestions" and isinstance(out[i], list):
            out[i] = sorted(out[i], key=lambda v: (-v[3], json.dumps(v, separators=(",", ":"))))
    return out


# ---- hand-written scenarios (the Python integration tests) ----------------------------------


def adapter(name: str, **kw: Any) -> dict[str, Any]:
    return {"origin": "adapter", "adapter": name, "actor": f"adapter:{name}", **kw}


AI = {
    "origin": "ai",
    "adapter": "ai_extract",
    "actor": "adapter:ai_extract",
    "run": "A",
    "evidence": "A",
    "confidence": 0.7,
    "ai_status": "proposed",
    "ai_meta": {"provider": "anthropic", "model": "claude-test", "prompt": "extract_entities.v1"},
}
LEI = "5493001KJTIIGC8Y1R12"
LEI2 = "529900T8BM49AURSDO55"


def w(schema: str, props: dict[str, Any], save: str | None = None, **kw: Any) -> dict[str, Any]:
    op = {"op": "write", "schema": schema, "props": props, **kw}
    if save:
        op["save"] = save
    return op


def r(what: str, **kw: Any) -> dict[str, Any]:
    return {"op": "read", "what": what, **kw}


S = lambda name: {"saved": name}  # noqa: E731

HAND: dict[str, list[dict[str, Any]]] = {
    "graph002_two_adapters_one_entity_statements_from_both": [
        w(
            "Person",
            {"name": "John Doe", "email": "John@Example.com"},
            "p1",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w(
            "UserAccount",
            {"service": "GitHub", "username": "jdoe", "owner": S("p1"), "email": "john@example.com"},
            "acct",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w(
            "Person",
            {"name": "John Doe", "email": "John@Example.com"},
            "p2",
            source=adapter("emit_b", kind="tool", confidence=0.8, run="A2", evidence="A"),
        ),
        w(
            "UserAccount",
            {"service": "GitHub", "username": "jdoe", "owner": S("p2"), "email": "john@example.com"},
            source=adapter("emit_b", run="A2", evidence="A"),
        ),
        w(
            "Person",
            {"name": "John Doe", "email": "John@Example.com"},
            source=adapter("emit_a", run="A", evidence="A", confidence=0.5),
        ),
        r("list_entities"),
        r("list_entities", schemata=["Person"]),
        r("statements_of", entity=S("p1")),
        r("merges_of", entity=S("p1")),
        r("neighbourhood", root=S("acct"), depth=2),
        r("facets"),
    ],
    "graph002_edges_follow_statements_and_retraction": [
        w("Company", {"name": "Acme Ltd", "jurisdiction": "gb", "registrationNumber": "00445790"}, "acme"),
        w("Person", {"name": "Jane Doe"}, "jane"),
        w("Ownership", {"owner": S("jane"), "asset": S("acme"), "percentage": "60"}, "own"),
        r("case_graph"),
        {"op": "retract", "stmt": {"entity": S("own"), "prop": "owner"}},
        {"op": "retract", "stmt": {"entity": S("own"), "prop": "owner"}},
        {"op": "retract", "stmt": {"entity": S("own"), "prop": "asset"}, "entity": S("jane")},
        {"op": "retract", "stmt": 999999},
        r("statements_of", entity=S("own"), retracted=True),
        r("case_graph"),
    ],
    "ti001_certificate_use_is_one_edge_however_often_it_is_emitted": [
        w("HdDomain", {"name": "www.example.com", "registrableDomain": "example.com"}, "www"),
        w(
            "HdCertificate",
            {
                "sha256": "6e060eb8504f062fdadc1a3c6adc730eba2b8b6b1c01d4ebbe57fc4e1aef145b",
                "serial": "0466bd9284a50e7ab43f5e4c87f1c80d2a1b",
                "issuer": "C=US, O=Let's Encrypt, CN=R11",
                "subject": "www.example.com",
                "sans": ["www.example.com", "*.example.com"],
                "notBefore": "2026-09-20T07:32:51",
                "notAfter": "2026-12-19T07:32:50",
                "ctLogIds": "crt.sh:9001",
            },
            "cert",
        ),
        w("HdUsesCertificate", {"domain": S("www"), "certificate": S("cert")}),
        w("HdUsesCertificate", {"domain": S("www"), "certificate": S("cert")}),
        r("case_graph"),
    ],
    "graph002_references_must_name_an_entity_of_the_case": [
        w("Person", {"name": "Elsewhere"}, "other", case="B"),
        w("UserAccount", {"username": "x", "service": "github", "owner": S("other")}),
        w("Person", {"name": "x", "birthDate": "yesterday"}),
        w("Person", {"name": "x", "nosuch": "y"}),
        w("Thing", {"name": "x"}),
        w("NoSuchSchema", {"name": "x"}),
        w("Person", {"name": ["", "  "]}),
        w("Person", {"name": "ok"}, source={"origin": "operator", "confidence": 1.5}),
        w("Person", {"name": "x"}, source={"origin": "operator", "evidence": "B"}),
        w("Person", {"name": "x"}, entity="hd-nosuch"),
        w("Person", {"name": "Elsewhere"}, entity=S("other")),
        w(
            "Person",
            {"name": "J", "birthDate": "yesterday", "nosuch": "x", "email": "j@example.com"},
            on_invalid=True,
        ),
        w("Company", {"name": "Acme", "leiCode": "not-a-lei"}),
        w("Company", {"name": "Acme", "leiCode": "not-a-lei", "email": "x@acme.example"}, on_invalid=True),
        w("HdDomain", {"name": "Example.COM"}, "dom"),
        w("Person", {"name": "x"}, entity=S("dom")),
        w("Organization", {"name": "Org"}, "org"),
        w("Company", {"name": "More"}, entity=S("org")),
        w("LegalEntity", {"name": "Less"}, entity=S("org")),
        w("Ownership", {"owner": "hd-nosuch1", "asset": "hd-nosuch0"}),
        w("UserAccount", {"username": "jdoe", "service": "github", "note": "x" * 50}, "acc"),
        w("UserAccount", {"username": "JDoe", "service": "GitHub"}),
        w("Person", {"phone": ["07700 900123"], "country": "gb"}),
        w("Person", {"phone": "07700 900123"}),
        r("list_entities"),
        r("count_entities"),
    ],
    "graph_neighbourhood_walks_edges_both_ways": [
        w("Person", {"name": "Jane Doe"}, "jane"),
        w("Company", {"name": "Acme", "leiCode": LEI}, "acme"),
        w("Company", {"name": "Acme Sub", "jurisdiction": "gb", "registrationNumber": "123"}, "sub"),
        w("UserAccount", {"service": "x", "username": "jane", "owner": S("jane")}, "acct"),
        w("Ownership", {"owner": S("jane"), "asset": S("acme")}),
        w("Ownership", {"owner": S("acme"), "asset": S("sub")}),
        w("Person", {"name": "Nobody"}, "lonely"),
        r("neighbourhood", root=S("acme"), depth=1),
        r("neighbourhood", root=S("acme"), depth=2),
        r("neighbourhood", root=S("acme"), depth=0),
        r("neighbourhood", root=S("acme"), depth=9),
        r("neighbourhood", root=S("sub"), depth=3, schemata=["Company"]),
        r("neighbourhood", root=S("jane"), depth=3, limit=2),
        r("neighbourhood", root=S("jane"), depth=3, limit=0),
        r("neighbourhood", root=S("lonely"), depth=2),
        r("neighbourhood", root=S("lonely"), depth=2, case="B"),
        r("neighbourhood", root="hd-nosuch"),
        r("neighbourhood", root=S("acme"), depth=3, sources=["operator"]),
        r("neighbourhood", root=S("acme"), depth=3, sources=["emit_a"]),
        r("case_graph", limit=2),
        r("case_graph", schemata=["Person"]),
        r("list_entities", q="acme"),
        r("list_entities", q="%"),
        r("list_entities", q="_"),
        r("list_entities", q="ACME S"),
        r("list_entities", limit=1),
        r("facets"),
        r("facets", case="B"),
    ],
    "graph_values_are_pivots_across_cases": [
        w("Person", {"name": "A", "email": "Jane.Doe@Example.com"}, "a"),
        w("UserAccount", {"service": "x", "username": "jd", "email": "jane.doe@example.COM"}, "b", case="B"),
        w("HdDomain", {"name": "Example.com"}),
        r("find_by_value", value="JANE.DOE@example.com"),
        r("find_by_value", value="jane.doe@example.com", case="A"),
        r("find_by_value", value="example.com"),
        r("find_by_value", value="   "),
        r("find_by_value", value="@jd"),
    ],
    "graph005_source_and_time_filters": [
        w(
            "Person",
            {"name": "John Doe", "email": "John@Example.com"},
            "p",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w(
            "UserAccount",
            {"service": "GitHub", "username": "jdoe", "owner": S("p"), "email": "john@example.com"},
            "acct",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w("Company", {"name": "Acme", "leiCode": LEI}, "acme"),
        w("Ownership", {"owner": S("p"), "asset": S("acme")}),
        r("case_graph"),
        r("neighbourhood", root=S("acct"), depth=3, sources=["emit_a"]),
        r("neighbourhood", root=S("acct"), depth=3, sources=["operator"]),
        r("case_graph", sources=["operator"]),
        r("case_graph", sources=["ai", "emit_a"]),
        r("facets"),
    ],
    "graph003_two_adapters_emit_the_same_email_one_entity": [
        w(
            "Person",
            {"name": "John Doe", "email": "John@Example.com"},
            "a",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w(
            "UserAccount",
            {"service": "GitHub", "username": "jdoe", "owner": S("a")},
            "acct",
            source=adapter("emit_a", run="A", evidence="A"),
        ),
        w(
            "Person",
            {"name": "John Doe", "email": "john@example.com"},
            "b",
            source=adapter("emit_b", run="A2", evidence="A"),
        ),
        w(
            "UserAccount",
            {"service": "GitHub", "username": "jdoe", "owner": S("b")},
            source=adapter("emit_b", run="A2", evidence="A"),
        ),
        r("list_entities", schemata=["Person"]),
        r("statements_of", entity=S("a")),
        r("case_graph"),
    ],
    "graph003_same_strong_identifier_across_schemata_auto_merges": [
        w("LegalEntity", {"name": "Acme", "leiCode": LEI}, "legal", source=adapter("gleif")),
        w("Company", {"name": "ACME LTD", "leiCode": LEI}, "company", source=adapter("registry")),
        w("Company", {"name": "Other", "leiCode": LEI2}, "other"),
        r("list_entities"),
        w("Person", {"name": "Acme", "email": "info@acme.example"}),
        w("Company", {"name": "Acme 2", "email": "info@acme.example"}),
        r("list_entities"),
        r("list_suggestions"),
    ],
    "graph003_different_strong_identifiers_never_merge_on_email": [
        w("Company", {"leiCode": LEI, "email": "x@group.example"}),
        w("Company", {"leiCode": LEI2, "email": "x@group.example"}),
        r("list_suggestions"),
        r("list_entities"),
    ],
    "graph004_merge_then_undo_restores_the_exact_previous_state": [
        w("Person", {"name": "Jane Doe", "nationality": "gb"}, "jane"),
        w("Person", {"name": "J. Doe"}, "jd"),
        w("Company", {"name": "Acme", "jurisdiction": "gb", "registrationNumber": "1"}, "acme"),
        w("Ownership", {"owner": S("jd"), "asset": S("acme")}, "own"),
        w("UserAccount", {"service": "x", "username": "jd", "owner": S("jd")}, "acct"),
        {"op": "merge", "keep": S("jane"), "merge": S("jd")},
        r("statements_of", entity=S("jane")),
        r("neighbourhood", root=S("jane"), depth=1),
        r("neighbourhood", root=S("jd")),
        r("list_entities", schemata=["Person"]),
        w("Person", {"alias": "JD"}, entity=S("jd")),
        r("get_entity", entity=S("jd")),
        r("merges_of", entity=S("jane")),
        r("merges_of", entity=S("jd")),
        {"op": "undo", "merge": {"m": 1}},
        {"op": "undo", "merge": {"m": 1}},
        {"op": "undo", "merge": "01JNOSUCHMERGE000000000000"},
        {"op": "merge", "keep": S("jane"), "merge": S("jd")},
        r("list_suggestions"),
    ],
    "graph004_manual_merge_rules": [
        w("Person", {"name": "A"}, "person"),
        w("Company", {"name": "B"}, "company"),
        w("Person", {"name": "C"}, "elsewhere", case="B"),
        {"op": "merge", "keep": S("person"), "merge": S("company")},
        {"op": "merge", "keep": S("person"), "merge": S("elsewhere")},
        {"op": "merge", "keep": S("person"), "merge": S("person")},
        {"op": "merge", "keep": S("person"), "merge": "hd-nosuch"},
        {"op": "merge", "keep": "hd-nosuch", "merge": S("person")},
    ],
    "graph003_weak_matches_become_suggestions": [
        w("Person", {"name": "Jane Doe", "birthDate": "1980-02-03"}, "a"),
        w("Person", {"name": "jane  doe", "birthDate": "1980-02-03"}, "b"),
        w("Person", {"name": "Jane Doe", "country": "gb"}, "c"),
        w("Person", {"name": "Jane Doe", "country": "gb", "phone": "+447700900123"}, "d"),
        w("Company", {"name": "Jane Doe", "country": "gb"}),
        w("Person", {"name": "Jane Doe"}),
        r("list_suggestions"),
        r("list_suggestions", limit=1),
        {"op": "decide", "suggestion": {"pair": [S("a"), S("b")]}, "accept": True},
        {"op": "decide", "suggestion": {"pair": [S("c"), S("d")]}, "accept": False},
        w("Person", {"phone": "+447700900123"}, entity=S("c")),
        r("list_suggestions"),
        {"op": "decide", "suggestion": {"pair": [S("a"), S("b")]}, "accept": False},
        {"op": "decide", "suggestion": "01JNOSUCHSUGGESTION0000000", "accept": True},
        {"op": "decide", "suggestion": {"pair": [S("c"), S("d")]}, "accept": True, "case": "B"},
        w("Person", {"name": "Jane Doe", "address": "1 High St"}, "e"),
        w("Person", {"name": "Jane Doe", "address": "1 high st", "phone": "+447700900123"}, "f"),
        w("Person", {"email": "jd@example.com", "name": "Jane Doe", "jurisdiction": "gb"}),
        w(
            "UserAccount",
            {"username": "a", "service": "x", "email": "jd@example.com", "phone": "+447700900123"},
        ),
        r("list_suggestions"),
    ],
    "graph004_split_moves_statements_with_provenance": [
        w("Person", {"name": "Jane Doe", "email": "jane@example.com"}, "jane", source=adapter("a")),
        w("Person", {"email": "jane@example.com"}, source=adapter("b"), entity=S("jane")),
        {
            "op": "split",
            "entity": S("jane"),
            "stmts": [{"entity": S("jane"), "prop": "email", "adapter": "b"}],
            "save": "new",
        },
        r("statements_of", entity=S("new")),
        r("statements_of", entity=S("jane"), retracted=True),
        w("Person", {"email": "jane@example.com"}, source=adapter("c"), entity=S("new")),
        r("get_entity", entity=S("new")),
        {
            "op": "split",
            "entity": S("jane"),
            "stmts": [{"entity": S("jane"), "prop": "name"}, {"entity": S("jane"), "prop": "email"}],
        },
        {"op": "split", "entity": S("jane"), "stmts": [{"entity": S("new"), "prop": "email"}]},
        {"op": "split", "entity": S("jane"), "stmts": []},
        {"op": "split", "entity": "hd-nosuch", "stmts": [1]},
        r("list_suggestions"),
    ],
    "graph004_chained_merges_and_undo_in_any_order": [
        w("LegalEntity", {"name": "A"}, "a"),
        w("Organization", {"name": "B"}, "b"),
        w("Company", {"name": "C"}, "c"),
        {"op": "merge", "keep": S("b"), "merge": S("c")},
        {"op": "merge", "keep": S("a"), "merge": S("b")},
        r("get_entity", entity=S("a")),
        r("statements_of", entity=S("a")),
        r("merges_of", entity=S("a")),
        r("merges_of", entity=S("c")),
        {"op": "undo", "merge": {"m": 1}},
        r("get_entity", entity=S("a")),
        r("get_entity", entity=S("c")),
        {"op": "merge", "keep": S("c"), "merge": S("a")},
        {"op": "merge", "keep": S("b"), "merge": S("a")},
    ],
    "graph004_split_off_strong_identifier_takes_its_fingerprint": [
        w("LegalEntity", {"name": "Acme", "leiCode": LEI}, "acme"),
        {
            "op": "split",
            "entity": S("acme"),
            "stmts": [{"entity": S("acme"), "prop": "leiCode"}],
            "save": "new",
        },
        r("get_entity", entity=S("acme")),
        r("get_entity", entity=S("new")),
        w("LegalEntity", {"leiCode": LEI}, source=adapter("gleif")),
        r("get_entity", entity=S("acme")),
        r("get_entity", entity=S("new")),
        r("cross_case"),
    ],
    "graph003_accepting_a_pair_merged_meanwhile_closes_the_suggestion": [
        w("Person", {"name": "Jane Doe", "birthDate": "1980-02-03"}, "a"),
        w("Person", {"name": "Jane Doe", "birthDate": "1980-02-03"}, "b"),
        {"op": "merge", "keep": S("a"), "merge": S("b")},
        {"op": "decide", "suggestion": {"pair": [S("a"), S("b")]}, "accept": False},
        {"op": "decide", "suggestion": {"pair": [S("a"), S("b")]}, "accept": True},
        r("list_suggestions"),
    ],
    "graph006_cross_case_matches": [
        w("Company", {"name": "Acme", "leiCode": LEI}, "a1"),
        w("Company", {"name": "Acme B", "leiCode": LEI}, "b1", case="B"),
        w("Person", {"name": "Jane", "email": "jane@example.com"}, "a2"),
        w("Person", {"name": "Jane B", "email": "JANE@example.com"}, "b2", case="B"),
        w("UserAccount", {"service": "x", "username": "u", "email": "jane@example.com"}, "b3", case="B"),
        w("Company", {"name": "Grp", "leiCode": LEI2, "email": "info@grp.example"}, "a3"),
        w("Company", {"name": "Grp B", "email": "info@grp.example"}, "b4", case="B"),
        w(
            "LegalEntity",
            {"name": "Grp C", "leiCode": "213800D1EI4B9WTWWD28", "email": "info@grp.example"},
            "b5",
            case="B",
        ),
        w("HdDomain", {"name": "example.com"}, "d1"),
        w("HdDomain", {"name": "EXAMPLE.com"}, "d2", case="B"),
        w("Person", {"name": "Zed"}, "z"),
        w("Person", {"name": "Zed"}, "zb", case="B"),
        r("cross_case"),
        r("cross_case", case="B"),
        r("cross_case", entity=S("a2")),
        r("cross_case", entity=S("z")),
        r("cross_case", limit=1),
        {"op": "retract", "stmt": {"entity": S("b1"), "prop": "leiCode"}},
        r("cross_case"),
        w(
            "Person",
            {"name": "Jane AI", "email": "jane@example.com"},
            case="B",
            source={**AI, "run": "B", "evidence": "B"},
        ),
        r("cross_case"),
    ],
    "ai001_ai002_proposals_accept_edit_and_reject": [
        w(
            "Person",
            {"name": "John Doe", "email": "john@example.com"},
            "person",
            source=AI,
            citations={"name": {"John Doe": {"quote": "John Doe", "start": 0, "end": 8}}},
        ),
        w("UserAccount", {"service": "GitHub", "username": "jdoe", "owner": S("person")}, "acct", source=AI),
        w("Person", {"name": "Jane"}, "jane", source={**AI, "run": "A2"}),
        w("Person", {"name": "John Doe"}, source=AI),
        r("list_entities"),
        r("list_proposals"),
        r("list_proposals", limit=1),
        r("case_graph"),
        r("get_entity", entity=S("acct")),
        {"op": "accept", "proposal": "nodot"},
        {"op": "accept", "proposal": {"run": "A", "entity": "hd-nosuch"}},
        {"op": "accept", "proposal": {"run": "A", "entity": S("acct")}, "stmts": [999999]},
        {
            "op": "accept",
            "proposal": {"run": "A", "entity": S("acct")},
            "stmts": [{"entity": S("acct"), "prop": "service"}],
            "edits": [[{"entity": S("acct"), "prop": "username"}, "x"]],
        },
        {
            "op": "accept",
            "proposal": {"run": "A", "entity": S("acct")},
            "edits": [[{"entity": S("acct"), "prop": "owner"}, "x"]],
        },
        {
            "op": "accept",
            "proposal": {"run": "A", "entity": S("acct")},
            "edits": [[{"entity": S("acct"), "prop": "username"}, "   "]],
        },
        {
            "op": "accept",
            "proposal": {"run": "A", "entity": S("acct")},
            "edits": [
                [{"entity": S("acct"), "prop": "username"}, " JDoe2 "],
                [{"entity": S("acct"), "prop": "service"}, "GitHub"],
            ],
        },
        r("list_proposals"),
        r("list_entities"),
        r("case_graph"),
        {"op": "reject", "proposal": {"run": "A2", "entity": S("jane")}},
        {"op": "reject", "proposal": {"run": "A2", "entity": S("jane")}},
        w("Person", {"name": "Bob"}, "bob", source=AI),
        w("Person", {"name": "Bob"}, "bob2", source={**AI, "run": "A2"}),
        {"op": "reject", "proposal": {"run": "A2", "entity": S("bob")}},
        w(
            "UserAccount",
            {"service": "x", "username": "bob", "owner": S("bob")},
            "bacct",
            source={**AI, "run": "A2"},
        ),
        {"op": "accept", "proposal": {"run": "A2", "entity": S("bacct")}},
        {
            "op": "accept",
            "proposal": {"run": "A2", "entity": S("bacct")},
            "stmts": [{"entity": S("bacct"), "prop": "username"}],
        },
        r("list_proposals"),
        w("Person", {"name": "Live"}, "live"),
        w("Person", {"name": "Live", "email": "l@example.com"}, entity=S("live"), source=AI),
        r("list_proposals"),
    ],
}


# ---- random scenarios -----------------------------------------------------------------------

NAMES = ["Jane Doe", "jane  doe", "John Smith", "Acme", "ACME LTD"]
EMAILS = ["jane@example.com", "JANE@Example.com", "info@acme.example", "x@group.example"]
PHONES = ["+447700900123", "+447700900456"]
LEIS = [LEI, LEI2]
DATES = ["1980-02-03", "1975"]
COUNTRIES = ["gb", "de"]


def random_props(rng: random.Random, schema: str) -> dict[str, Any]:
    props: dict[str, Any] = {}
    if rng.random() < 0.8:
        props["name"] = rng.choice(NAMES)
    if schema in ("Person", "Company", "LegalEntity", "Organization", "UserAccount") and rng.random() < 0.45:
        props["email"] = rng.choice(EMAILS)
    if schema != "UserAccount" and rng.random() < 0.25:
        props["phone"] = rng.choice(PHONES)
    if schema in ("Company", "LegalEntity", "Organization") and rng.random() < 0.35:
        props["leiCode"] = rng.choice(LEIS)
    if schema == "Person" and rng.random() < 0.35:
        props["birthDate"] = rng.choice(DATES)
    if schema != "UserAccount" and rng.random() < 0.3:
        props["country" if rng.random() < 0.7 else "jurisdiction"] = rng.choice(COUNTRIES)
    if schema == "Person" and rng.random() < 0.15:
        props["address"] = "1 High St"
    if schema == "UserAccount":
        props = {k: v for k, v in props.items() if k in ("email", "phone")}
        props["service"] = rng.choice(["x", "github"])
        props["username"] = rng.choice(["jdoe", "jane"])
    if not props:
        props["name"] = rng.choice(NAMES)
    return props


async def random_scenario(runner: Runner, rng: random.Random, n_ops: int) -> tuple[list[Any], list[Any]]:
    """Ops chosen with the database in view (a live statement, an open merge...), recorded as refs
    that resolve the same way on the Rust side."""
    ops: list[dict[str, Any]] = []
    results: list[Any] = []

    async def ref_of(s: AsyncSession, entity_id: str) -> Any:
        if not entity_id.startswith("hd-u-"):
            return entity_id
        rows = (
            (
                await s.execute(
                    text("SELECT id FROM graph.entity WHERE id LIKE 'hd-u-%' ORDER BY created_at, id")
                )
            )
            .scalars()
            .all()
        )
        return {"u": rows.index(entity_id) + 1}

    for _ in range(n_ops):
        async with runner.db.session() as s:
            entities = (
                await s.execute(text("SELECT id, case_id FROM graph.entity ORDER BY created_at, id"))
            ).all()
            live = (
                await s.execute(
                    text("SELECT id, entity_id FROM graph.statement WHERE retracted_at IS NULL ORDER BY id")
                )
            ).all()
            logs = (await s.execute(text("SELECT count(*) FROM graph.merge_log"))).scalar_one()
            suggestions = (
                await s.execute(
                    text(
                        "SELECT entity_a, entity_b, case_id, status FROM graph.merge_suggestion "
                        "ORDER BY entity_a, entity_b"
                    )
                )
            ).all()
            suggestions = [
                (a, b, c) for a, b, c, status in suggestions if status == "open" or rng.random() < 0.1
            ]
            props_open = (
                await s.execute(
                    text(
                        "SELECT DISTINCT run_id, entity_id FROM graph.statement WHERE origin = 'ai' "
                        "AND ai_status = 'proposed' AND retracted_at IS NULL ORDER BY run_id, entity_id"
                    )
                )
            ).all()
            roll = rng.random()
            op: dict[str, Any]
            if roll < 0.45 or not entities:
                schema = rng.choice(
                    ["Person", "Person", "Company", "LegalEntity", "Organization", "UserAccount"]
                )
                case = "A" if rng.random() < 0.8 else "B"
                kind = rng.random()
                if kind < 0.45:
                    source: dict[str, Any] = {"origin": "operator"}
                elif kind < 0.8:
                    source = adapter(rng.choice(["a", "b"]), evidence=case if rng.random() < 0.5 else None)
                    if source["evidence"] is None:
                        del source["evidence"]
                else:
                    source = {**AI, "run": rng.choice(["A", "A2"]) if case == "A" else "B", "evidence": case}
                op = w(schema, random_props(rng, schema), case=case, source=source)
                same_case = [e for e, c in entities if c == CASES[case]]
                if same_case and rng.random() < 0.15:
                    op["entity"] = await ref_of(s, rng.choice(same_case))
                if schema == "UserAccount" and same_case and rng.random() < 0.4:
                    op["props"]["owner"] = await ref_of(s, rng.choice(same_case))
            elif roll < 0.55 and live:
                sid, _owner = rng.choice(live)
                op = {"op": "retract", "stmt": sid}
                if rng.random() < 0.2:
                    op["entity"] = await ref_of(s, rng.choice(entities)[0])
            elif roll < 0.68:
                a, case_id = rng.choice(entities)
                same = [e for e, c in entities if c == case_id and e != a]
                b = rng.choice(same) if same and rng.random() < 0.9 else rng.choice(entities)[0]
                op = {"op": "merge", "keep": await ref_of(s, a), "merge": await ref_of(s, b)}
            elif roll < 0.74 and logs:
                op = {"op": "undo", "merge": {"m": rng.randint(1, logs)}}
            elif roll < 0.8 and live:
                eid = rng.choice(entities)[0]
                mine = [sid for sid, owner in live if owner == eid] or [rng.choice(live)[0]]
                op = {
                    "op": "split",
                    "entity": await ref_of(s, eid),
                    "stmts": rng.sample(mine, k=max(1, len(mine) // 2)),
                }
            elif roll < 0.86 and suggestions:
                a, b, case_id = rng.choice(suggestions)
                op = {
                    "op": "decide",
                    "case": "A" if case_id == CASES["A"] else "B",
                    "suggestion": {"pair": [await ref_of(s, a), await ref_of(s, b)]},
                    "accept": rng.random() < 0.5,
                }
            elif roll < 0.93 and props_open:
                run_id, eid = rng.choice(props_open)
                run = next(k for k, v in RUNS.items() if v == run_id)
                op = {
                    "op": "accept" if rng.random() < 0.7 else "reject",
                    "proposal": {"run": run, "entity": await ref_of(s, eid)},
                }
            else:
                case = rng.choice(["A", "B"])
                what = rng.choice(
                    [
                        "list_entities",
                        "list_suggestions",
                        "cross_case",
                        "case_graph",
                        "facets",
                        "list_proposals",
                    ]
                )
                op = r(what, case=case)
        ops.append(op)
        results.append(await runner.run(op))
    for case in ("A", "B"):
        for what in (
            "list_entities",
            "list_suggestions",
            "cross_case",
            "case_graph",
            "facets",
            "list_proposals",
        ):
            op = r(what, case=case)
            ops.append(op)
            results.append(await runner.run(op))
    return ops, results


async def scenarios_fixture(n_random: int, seed: int) -> list[dict[str, Any]]:
    db = Database(scratch(APP_URL), pool_size=2)
    runner = Runner(db)
    out: list[dict[str, Any]] = []
    try:
        for name, ops in HAND.items():
            await runner.reset()
            results = [await runner.run(op) for op in ops]
            masked, state = mask(results, await runner.state())
            masked = by_score(ops, masked)
            out.append({"name": name, "ops": portable(ops), "results": masked, "state": state})
        rng = random.Random(seed)  # noqa: S311 (seeded test data)
        for i in range(n_random):
            await runner.reset()
            ops, results = await random_scenario(runner, rng, rng.randint(10, 40))
            masked, state = mask(results, await runner.state())
            masked = by_score(ops, masked)
            out.append(
                {"name": f"random-{seed}-{i}", "ops": portable(ops), "results": masked, "state": state}
            )
    finally:
        await db.dispose()
    return out


# ---- route inputs (inputs.json) ----

BODY_MODELS = ("EntityIn", "EntityPatch", "MergeIn", "SplitIn", "AcceptIn")

HAND_BODIES: list[tuple[str, str]] = [
    ("EntityIn", '{"schema": "Person", "properties": {"name": ["Jo"], "email": ["a@b.c", "d@e.f"]}}'),
    ("EntityIn", '{"properties": {"zeta": ["1"], "alpha": ["2"], "mid": []}, "schema": "Person"}'),
    ("EntityIn", '{"schema": "Person", "properties": {"b": ["1"], "a": ["2"], "b": ["3"]}}'),
    ("EntityIn", '{"schema": 5, "properties": {"a": "x", "b": [1, "y"], "c": null}}'),
    ("EntityIn", "{}"),
    ("EntityIn", "[]"),
    ("EntityIn", "null"),
    ("EntityIn", '"text"'),
    ("EntityIn", '{"schema": "Person"}'),
    ("EntityIn", '{"schema": "Person", "properties": []}'),
    ("EntityIn", '{"schema": "Person", "properties": {"name": [true, 1.5, {"a": 1}, ["x"]]}}'),
    ("EntityIn", '{"schema": "Person", "properties": {}, "extra": 1}'),
    ("EntityIn", '{"schema": "' + "S" * 81 + '", "properties": {"n": ["' + "v" * 100001 + '"]}}'),
    ("EntityIn", '{"schema": "' + "\u00e9" * 80 + '", "properties": {"n": ["' + "v" * 100000 + '"]}}'),
    ("EntityIn", '{"schema": "Person", "schema": "Company", "properties": {}}'),
    ("EntityIn", '{"schema": null, "properties": null}'),
    ("EntityPatch", "{}"),
    ("EntityPatch", '{"add": {"name": ["x"], "alias": []}, "retract": [1, "2", 3.0, true, " 4 ", "1_0"]}'),
    ("EntityPatch", '{"add": null, "retract": "1"}'),
    ("EntityPatch", '{"retract": [1.5, "x", null, false, "", "0x10", "-3", "+4", 9223372036854775808]}'),
    ("EntityPatch", '{"retract": [' + ",".join(["1"] * 501) + "]}"),
    ("EntityPatch", '{"retract": [' + ",".join(["1"] * 500) + "]}"),
    ("EntityPatch", '{"retract": [' + ",".join(['"x"'] * 501) + "]}"),
    ("EntityPatch", '{"add": {"name": "x"}, "retract": {}}'),
    ("EntityPatch", "[1]"),
    ("MergeIn", '{"keep": "a", "merge": ["b", "c", "b"]}'),
    ("MergeIn", '{"keep": "a", "merge": []}'),
    ("MergeIn", '{"keep": "' + "x" * 81 + '", "merge": [' + ",".join(['"' + "y" * 81 + '"'] * 51) + "]}"),
    ("MergeIn", '{"keep": "a", "merge": [' + ",".join(['"' + "y" * 81 + '"'] * 3) + "]}"),
    ("MergeIn", '{"keep": 1, "merge": [1, null]}'),
    ("MergeIn", '{"merge": "a"}'),
    ("MergeIn", "{}"),
    ("SplitIn", '{"statement_ids": [3, 1, 2]}'),
    ("SplitIn", '{"statement_ids": []}'),
    ("SplitIn", '{"statement_ids": ["a", 1.0, 2.5]}'),
    ("SplitIn", '{"statement_ids": null}'),
    ("SplitIn", "{}"),
    ("SplitIn", '{"statement_ids": [' + ",".join(["1"] * 501) + "]}"),
    ("AcceptIn", "{}"),
    ("AcceptIn", '{"statement_ids": null, "edits": {}}'),
    ("AcceptIn", '{"statement_ids": [5, "6"], "edits": {"6": "new", "5": "other"}}'),
    ("AcceptIn", '{"edits": {"2": "x", "02": "y", "1": "z", " 2 ": "w"}}'),
    (
        "AcceptIn",
        '{"edits": {"a": 1, "2": "x", "03": "y"}, "statement_ids": ["1", 2.0, true, 2.5, "x", null]}',
    ),
    ("AcceptIn", '{"statement_ids": null, "edits": []}'),
    ("AcceptIn", '{"edits": {" 7 ": "x", "1_0": "y", "\u0661": "z", "-1": "n", "": "e"}}'),
    ("AcceptIn", '{"edits": {"99999999999999999999": "big"}}'),
    ("AcceptIn", '{"statement_ids": [' + ",".join(["1"] * 501) + "]}"),
    ("AcceptIn", '{"statement_ids": "1", "edits": null}'),
]

POOL_VALUES: list[Any] = [
    None,
    True,
    False,
    0,
    1,
    -1,
    7,
    2.0,
    2.5,
    -0.0,
    1e3,
    "",
    " ",
    "x",
    "7",
    " 8 ",
    "1_000",
    "1__0",
    "0x1f",
    "-5",
    "+6",
    "08",
    "\u0663",
    "\uff11",
    "9" * 20,
    [],
    {},
    [1],
    ["a"],
    {"a": ["b"]},
]


def random_bodies(rng: random.Random, n: int) -> list[tuple[str, str]]:
    fields = {
        "EntityIn": ["schema", "properties"],
        "EntityPatch": ["add", "retract"],
        "MergeIn": ["keep", "merge"],
        "SplitIn": ["statement_ids"],
        "AcceptIn": ["statement_ids", "edits"],
    }

    def value() -> Any:
        roll = rng.random()
        if roll < 0.5:
            return rng.choice(POOL_VALUES)
        if roll < 0.75:
            return [rng.choice(POOL_VALUES) for _ in range(rng.randint(0, 4))]
        keys = ["name", "7", "02", "2", "a", " 3 ", "1_0", ""]
        return {
            rng.choice(keys): value() if rng.random() < 0.3 else rng.choice(POOL_VALUES)
            for _ in range(rng.randint(0, 3))
        }

    out = []
    for _ in range(n):
        model = rng.choice(BODY_MODELS)
        body = {f: value() for f in fields[model] if rng.random() < 0.85}
        out.append((model, json.dumps(body)))
    return out


def read_body(model: str, text: str) -> dict[str, Any]:
    from pydantic import ValidationError

    from heimdall.api.routes.ai import AcceptIn
    from heimdall.api.routes.graph import EntityIn, EntityPatch
    from heimdall.api.routes.resolution import MergeIn, SplitIn

    cls = {
        "EntityIn": EntityIn,
        "EntityPatch": EntityPatch,
        "MergeIn": MergeIn,
        "SplitIn": SplitIn,
        "AcceptIn": AcceptIn,
    }[model]
    data = json.loads(text)
    if data is None:  # FastAPI: a JSON null body counts as no body
        return {"errors": [[["body"], "Field required"]]}
    try:
        m = cls.model_validate(data, from_attributes=True)  # as FastAPI validates a body
    except ValidationError as exc:
        return {"errors": [[["body", *e["loc"]], e["msg"]] for e in exc.errors()]}
    if isinstance(m, EntityIn):
        ok: Any = {"schema": m.schema_, "properties": [[k, v] for k, v in m.properties.items()]}
    elif isinstance(m, EntityPatch):
        ok = {"add": [[k, v] for k, v in m.add.items()], "retract": m.retract}
    elif isinstance(m, MergeIn):
        ok = {"keep": m.keep, "merge": m.merge}
    elif isinstance(m, SplitIn):
        ok = {"statement_ids": m.statement_ids}
    else:
        ok = {"statement_ids": m.statement_ids, "edits": [[k, v] for k, v in m.edits.items()]}
    return {"ok": ok}


TIMES = [
    "2026-01-02T03:04:05Z",
    "2026-01-02T03:04:05",
    "2026-01-02 03:04",
    "2026-01-02t03:04:05.5+02:00",
    "2026-01-02T03:04:05.1234567Z",
    "2026-01-02T03:04:05-0130",
    "2026-01-02",
    "1700000000",
    "1700000000000",
    "1700000000.5",
    "-1",
    "0",
    "xx",
    "",
    "2026-13-01",
    "2026-02-30",
    "2026-01-02T25:00",
    "2026-01-02T03:04:05+25:00",
    "2026-01-02X03:04",
    "2026-01-02T03:04:05Zjunk",
    "2026-1-2",
    "20260102",
    "2026-01-02T03",
    "2026-01-02T03:04:60",
    "2026-01-02T03:04:05.Z",
    "9999-12-31T23:59:59Z",
    "0001-01-01T00:00:00Z",
    "2026-01-02_03:04",
    "2026-01-02T03:04:05+00",
    "\uff11\uff17\uff10\uff10",
    "1e9",
    "nan",
]


def read_time(text: str) -> Any:
    from datetime import datetime

    from pydantic import TypeAdapter, ValidationError

    try:
        dt = TypeAdapter(datetime).validate_python(text)
    except ValidationError as exc:
        return {"error": exc.errors()[0]["msg"]}
    return {"utc": (dt if dt.tzinfo else dt.replace(tzinfo=None)).isoformat(), "aware": dt.tzinfo is not None}


FLOATS = [
    0.0,
    -0.0,
    1.0,
    0.1,
    0.7,
    0.9,
    1e-4,
    1e-5,
    1.5e-5,
    -2.5e-5,
    1e-6,
    1.234e-7,
    123.0,
    1e15,
    9.5e15,
    1e16,
    1.5e16,
    1e17,
    1e300,
    5e-324,
    0.699999988079071,
    0.8999999761581421,
    12345.678,
    1 / 3,
]


def inputs_fixture(seed: int) -> dict[str, Any]:
    from pydantic import TypeAdapter

    rng = random.Random(seed)  # noqa: S311 (seeded test data)
    bodies = HAND_BODIES + random_bodies(rng, 400)
    return {
        "bodies": [{"model": m, "text": t, **read_body(m, t)} for m, t in bodies],
        "times": [{"text": t, **read_time(t)} for t in TIMES],
        "floats": [[f, TypeAdapter(float).dump_json(f).decode()] for f in FLOATS],
    }


def portable(ops: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Props as [name, values] pairs: their order decides statement ids, and a JSON object's key
    order isn't kept by every reader."""
    return [{**op, "props": [[k, v] for k, v in op["props"].items()]} if "props" in op else op for op in ops]


def build(n_random: int, seed: int) -> dict[str, str]:
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        cfg.attributes["url"] = scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        files = {
            "pure.json": pure_fixture(),
            "inputs.json": inputs_fixture(seed),
            "scenarios.json": asyncio.run(scenarios_fixture(n_random, seed)),
        }
    finally:
        asyncio.run(drop_database())
    return {name: json.dumps(value, indent=1, ensure_ascii=False) + "\n" for name, value in files.items()}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--random", type=int, default=40)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    files = build(args.random, args.seed)
    if args.check:
        stale = [name for name, body in files.items() if (args.out / name).read_text() != body]
        for name in stale:
            sys.stderr.write(f"{args.out / name} differs from what the Python reference gives\n")
            diff = difflib.unified_diff(
                (args.out / name).read_text().splitlines(),
                files[name].splitlines(),
                "committed",
                "python",
                n=3,
                lineterm="",
            )
            sys.stderr.write("\n".join(itertools.islice(diff, 120)) + "\n")
        return 1 if stale else 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, body in files.items():
        (args.out / name).write_text(body)
        sys.stdout.write(f"wrote {args.out / name}\n")
    return 0


_: Callable[..., Any] = main

if __name__ == "__main__":
    sys.exit(main())
