from __future__ import annotations

import pytest
from sqlalchemy import text
from sqlalchemy.exc import DBAPIError
from sqlalchemy.ext.asyncio import create_async_engine

from heimdall.audit.service import append, verify_chain
from heimdall.core.db import Database


async def test_core006_chain_verifies_after_appends(db: Database) -> None:
    async with db.session() as s, s.begin():
        await append(s, actor="operator", action="case.create", case_id="c1", details={"title": "A"})
        await append(s, actor="system", action="evidence.verify", details={"ok": True, "n": 1.5})
    async with db.session() as s:
        report = await verify_chain(s)
    assert report.ok and report.checked >= 2


async def test_core006_details_are_redacted(db: Database) -> None:
    async with db.session() as s, s.begin():
        row = await append(s, actor="operator", action="auth.login", details={"password": "pw", "user": "op"})
    assert row.details == {"password": "[redacted]", "user": "op"}


async def test_core006_runtime_role_cannot_modify_audit_rows(db: Database) -> None:
    async with db.session() as s, s.begin():
        await append(s, actor="operator", action="case.create")
    for statement in ("UPDATE core.audit_log SET action = 'x'", "DELETE FROM core.audit_log"):
        async with db.session() as s:
            with pytest.raises(DBAPIError):
                await s.execute(text(statement))


async def test_core006_tampering_is_reported_at_the_exact_row(db: Database, superuser_url: str) -> None:
    async with db.session() as s, s.begin():
        await append(s, actor="operator", action="case.create", details={"title": "before"})
        target = await append(s, actor="operator", action="case.update", details={"title": "original"})
        await append(s, actor="operator", action="case.archive")
    engine = create_async_engine(superuser_url)
    tamper = "UPDATE core.audit_log SET details = :d WHERE id = :id"
    try:
        async with engine.begin() as conn:
            await conn.execute(text("ALTER TABLE core.audit_log DISABLE TRIGGER audit_log_no_update_delete"))
            await conn.execute(text(tamper), {"d": '{"title": "forged"}', "id": target.id})
        async with db.session() as s:
            report = await verify_chain(s)
        assert not report.ok
        assert report.broken_at_id == target.id
        assert report.reason == "row content does not match row_hash"
    finally:
        # Restore the row so the shared chain stays valid for other tests.
        async with engine.begin() as conn:
            await conn.execute(text(tamper), {"d": '{"title": "original"}', "id": target.id})
            await conn.execute(text("ALTER TABLE core.audit_log ENABLE TRIGGER audit_log_no_update_delete"))
        await engine.dispose()
    async with db.session() as s:
        assert (await verify_chain(s)).ok
