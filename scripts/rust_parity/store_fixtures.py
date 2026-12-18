"""Parity fixtures for the `heimdall-store` crate (ADR-0045), written by the Python reference code.

Two files in `crates/heimdall-store/tests/fixtures/`, which `tests/parity.rs` reads:

- `schema.json`: the database Alembic builds at its head, described by the queries in
  `crates/heimdall-store/tests/describe_schema.sql`. The baseline migration must build the same.
- `audit.json`: audit rows `heimdall.audit.service.append` wrote, as Postgres holds them, and what
  `verify_chain` says about them. The Rust audit log must hash, verify and continue the same chain.

It needs the Postgres of `deploy/docker-compose.test.yml` (PostGIS installed, the two Heimdall roles)
and works in a scratch database it creates and drops, so no other database is touched. From the
repository root:

    PYTHONPATH=backend uv run --project backend python scripts/rust_parity/store_fixtures.py

`--check` writes nothing and fails when the committed files differ from what the reference gives
(the backend CI job runs it, so the fixtures can't drift from Alembic).

The connection defaults are those of `backend/tests/integration/conftest.py`
(`HEIMDALL_TEST_SUPER_URL`, `HEIMDALL_TEST_OWNER_URL`, `HEIMDALL_TEST_APP_URL`). Every value is made
up, and the clock is fixed, so a rerun writes the same files.
"""

from __future__ import annotations

import asyncio
import json
import os
import re
import sys
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

from alembic.config import Config
from alembic.script import ScriptDirectory
from sqlalchemy import text
from sqlalchemy.dialects.postgresql import JSONB
from sqlalchemy.engine import make_url
from sqlalchemy.ext.asyncio import AsyncConnection, AsyncSession, create_async_engine

from alembic import command
from heimdall.audit import service as audit
from heimdall.core.db import Database

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-store" / "tests" / "fixtures"
DESCRIBE = ROOT / "crates" / "heimdall-store" / "tests" / "describe_schema.sql"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_store"

SUPER_URL = os.environ.get(
    "HEIMDALL_TEST_SUPER_URL", "postgresql+asyncpg://postgres:test-superuser@127.0.0.1:55432/heimdall"
)
OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)

# The audit entries, in the order they are appended. They cover what the callers pass today (ids,
# titles, counts, flags) and the shapes that are easy to get wrong: no details, empty details,
# keys out of order, nesting, non-ASCII text, floats, and keys that are redacted wherever they sit.
ENTRIES: list[dict[str, Any]] = [
    {
        "actor": "operator",
        "action": "case.create",
        "case_id": "01JA0000000000000000000001",
        "details": {"title": "A"},
    },
    {"actor": "system", "action": "evidence.verify", "details": {"ok": True, "n": 1.5}},
    {"actor": "operator", "action": "auth.login", "details": {"password": "pw", "user": "op"}},
    {"actor": "operator", "action": "case.archive"},
    {"actor": "system", "action": "audit.verify", "details": {}},
    {
        "actor": "adapter:demo_echo",
        "action": "run.finish",
        "case_id": "01JA0000000000000000000001",
        "subject_type": "adapter_run",
        "subject_id": "01JA0000000000000000000002",
        "details": {
            "zeta": 1,
            "alpha": {"b": [1, 2, {"y": None, "x": False}], "a": "ß"},
            "Beta": "Zürich → 東京 😀",
        },
    },
    {
        "actor": "operator",
        "action": "settings.secret.set",
        "subject_type": "secret",
        "subject_id": "anthropic_api_key",
        "details": {
            "name": "anthropic_api_key",
            "api_key": "made-up",
            "nested": {"token": "t", "hint": "…-up"},
        },
    },
    {
        "actor": "system",
        "action": "ai.spend",
        "details": {
            "usd": 0.1,
            "ratio": 2.0,
            "small": 1e-07,
            "neg": -3.25,
            "count": 0,
            "big": 9007199254740993,
        },
    },
    {
        "actor": "operator",
        "action": "evidence.capture",
        "case_id": "01JA0000000000000000000001",
        "subject_type": "evidence",
        "subject_id": "9f86d081884c7d659a2fbd8ecf14e3d7c7f0f9a6e2d5c3b1a0f9e8d7c6b5a493",
        "details": {"mime": "image/jpeg", "size": 48213, "quote": 'he said "hi"\n\ttab \\ slash', "list": []},
    },
]

# Appended next, still part of the intact chain. Python integers have no upper limit and jsonb keeps
# every digit, so these rows verify; a reader that takes such a number for a float gets another hash.
BIG_INTEGER_ENTRIES: list[dict[str, Any]] = [
    {
        "actor": "system",
        "action": "numbers.big",
        "details": {
            "over_u64": 2**64,
            "huge": 2**70 + 1,
            "under_i64": -(2**63) - 1,
            "in": [2**64 - 1, -(2**63)],
        },
    },
]

# Appended after the chain above has been verified. A float of 1e16 or more is hashed by `append` as
# Python prints it (`1e+16`), kept by jsonb as a decimal and read back as the integer
# 10000000000000000, so the row no longer hashes to what was stored: the reference's own
# `verify_chain` stops at the first of them. The port must give the same verdict, row by row.
QUIRK_ENTRIES: list[dict[str, Any]] = [
    {"actor": "system", "action": "quirk.float", "details": {"n": 1e16}},
    {"actor": "system", "action": "quirk.float", "details": {"n": 1.5e25, "m": [-2e19]}},
    {"actor": "system", "action": "quirk.after"},
]

BASE_TIME = datetime(2026, 10, 3, 12, 0, 0, tzinfo=UTC)
# Whole seconds and microseconds both occur: `isoformat()` prints them differently.
STEPS = [
    timedelta(0),
    timedelta(microseconds=123),
    timedelta(seconds=1),
    timedelta(seconds=61, microseconds=500000),
]


def scratch(url: str) -> str:
    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


class Clock:
    """`utcnow()` for the audit service: a fixed start and a repeating pattern of steps."""

    def __init__(self) -> None:
        self.now = BASE_TIME
        self.calls = 0

    def __call__(self) -> datetime:
        self.now += STEPS[self.calls % len(STEPS)]
        self.calls += 1
        return self.now


async def recreate_database() -> None:
    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
        await conn.execute(text(f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'))
    await engine.dispose()
    # What deploy/postgres/init does in a new database, as the superuser.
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


def queries() -> list[tuple[str, str]]:
    """The named queries of describe_schema.sql, in file order."""
    parts = re.split(r"^-- name: (\w+)\n", DESCRIBE.read_text(), flags=re.MULTILINE)
    return [(parts[i], parts[i + 1]) for i in range(1, len(parts), 2)]


async def describe(conn: AsyncConnection) -> dict[str, list[str]]:
    await conn.execute(text("SELECT set_config('search_path', '', false)"))
    out: dict[str, list[str]] = {}
    for name, sql in queries():
        rows = await conn.exec_driver_sql(sql)
        out[name] = [row[0] for row in rows]
    return out


async def schema_fixture() -> dict[str, Any]:
    engine = create_async_engine(scratch(OWNER_URL))
    async with engine.connect() as conn:
        revision = await conn.scalar(text("SELECT version_num FROM core.alembic_version"))
        described = await describe(conn)
    await engine.dispose()
    head = ScriptDirectory.from_config(Config(str(ALEMBIC_INI))).get_current_head()
    assert revision == head, f"the scratch database is at {revision}, Alembic's head is {head}"
    return {"alembic_head": head, "objects": described}


async def stored_rows(session: AsyncSession, after_id: int) -> list[dict[str, Any]]:
    """Rows as Postgres holds them (`details` as its jsonb text, `ts` as the driver reads it), each
    with the reference's verdict on that row alone: does its content still hash to `row_hash`."""
    rows = await session.execute(
        text(
            "SELECT id, ts, actor, action, case_id, subject_type, subject_id, details, "
            "details::text AS details_text, prev_hash, row_hash "
            "FROM core.audit_log WHERE id > :after ORDER BY id"
        ).columns(details=JSONB),
        {"after": after_id},
    )
    out = []
    for row in rows:
        payload = audit._row_payload(
            ts=row.ts,
            actor=row.actor,
            action=row.action,
            case_id=row.case_id,
            subject_type=row.subject_type,
            subject_id=row.subject_id,
            details=row.details,
            prev_hash=row.prev_hash,
        )
        out.append(
            {
                "id": row.id,
                "ts": row.ts.isoformat(),
                "actor": row.actor,
                "action": row.action,
                "case_id": row.case_id,
                "subject_type": row.subject_type,
                "subject_id": row.subject_id,
                "details": row.details_text,
                "prev_hash": row.prev_hash,
                "row_hash": row.row_hash,
                "verifies": audit.compute_row_hash(row.prev_hash, payload) == row.row_hash,
            }
        )
    return out


def report(chain: audit.ChainReport) -> dict[str, Any]:
    return {
        "ok": chain.ok,
        "checked": chain.checked,
        "broken_at_id": chain.broken_at_id,
        "reason": chain.reason,
    }


async def audit_fixture() -> dict[str, Any]:
    audit.utcnow = Clock()  # type: ignore[assignment]
    db = Database(scratch(APP_URL), pool_size=2)
    try:
        async with db.session() as s, s.begin():
            for entry in ENTRIES + BIG_INTEGER_ENTRIES:
                await audit.append(s, **entry)
        async with db.session() as s:
            rows = await stored_rows(s, 0)
            intact = report(await audit.verify_chain(s))
        async with db.session() as s, s.begin():
            for entry in QUIRK_ENTRIES:
                await audit.append(s, **entry)
        async with db.session() as s:
            quirk_rows = await stored_rows(s, rows[-1]["id"])
            with_quirks = report(await audit.verify_chain(s))
    finally:
        await db.dispose()
    return {
        "genesis": audit.GENESIS,
        "lock_key": audit._LOCK_KEY,
        # What was appended, for the port to append too. JSON can't carry the big integers to a
        # reader with 64-bit numbers, so only their rows are here.
        "entries": ENTRIES,
        "rows": rows,
        "report": intact,
        "quirk_entries": QUIRK_ENTRIES,
        "quirk_rows": quirk_rows,
        "report_with_quirks": with_quirks,
    }


def build() -> dict[str, str]:
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        cfg.attributes["url"] = scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        files = {"schema.json": asyncio.run(schema_fixture()), "audit.json": asyncio.run(audit_fixture())}
    finally:
        asyncio.run(drop_database())
    return {name: json.dumps(value, indent=2, ensure_ascii=False) + "\n" for name, value in files.items()}


def main() -> int:
    files = build()
    if "--check" in sys.argv[1:]:
        stale = [name for name, body in files.items() if (OUT / name).read_text() != body]
        for name in stale:
            sys.stderr.write(
                f"{OUT / name} differs from what the Python reference gives; rerun {Path(__file__).name}\n"
            )
        return 1 if stale else 0
    OUT.mkdir(parents=True, exist_ok=True)
    for name, body in files.items():
        (OUT / name).write_text(body)
        sys.stdout.write(f"wrote {OUT / name}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
