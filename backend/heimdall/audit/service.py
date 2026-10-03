"""Append-only, hash-chained audit log (05 §3, CORE-006).

row_hash = SHA-256(prev_hash || canonical_json(row without row_hash)).
Appends take a transaction-scoped advisory lock so concurrent writers cannot fork the chain.
Callers append inside the same transaction as the change they record.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from datetime import datetime
from typing import Any

from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.models import AuditLog
from heimdall.core.canonical import canonical_json, sha256_hex
from heimdall.core.logging import redact
from heimdall.core.timeutil import utcnow

GENESIS = "0" * 64
_LOCK_KEY = 0x48454D44  # "HEMD": one chain, one lock


def _row_payload(
    *,
    ts: datetime,
    actor: str,
    action: str,
    case_id: str | None,
    subject_type: str | None,
    subject_id: str | None,
    details: Mapping[str, Any],
    prev_hash: str,
) -> dict[str, Any]:
    return {
        "ts": ts.isoformat(),
        "actor": actor,
        "action": action,
        "case_id": case_id,
        "subject_type": subject_type,
        "subject_id": subject_id,
        "details": dict(details),
        "prev_hash": prev_hash,
    }


def compute_row_hash(prev_hash: str, payload: Mapping[str, Any]) -> str:
    return sha256_hex(prev_hash + canonical_json(payload))


async def append(
    session: AsyncSession,
    *,
    actor: str,
    action: str,
    case_id: str | None = None,
    subject_type: str | None = None,
    subject_id: str | None = None,
    details: Mapping[str, Any] | None = None,
) -> AuditLog:
    await session.execute(text("SELECT pg_advisory_xact_lock(:k)"), {"k": _LOCK_KEY})
    prev = await session.scalar(select(AuditLog.row_hash).order_by(AuditLog.id.desc()).limit(1))
    prev_hash = prev or GENESIS
    clean: dict[str, Any] = redact(dict(details or {}))
    ts = utcnow()
    payload = _row_payload(
        ts=ts,
        actor=actor,
        action=action,
        case_id=case_id,
        subject_type=subject_type,
        subject_id=subject_id,
        details=clean,
        prev_hash=prev_hash,
    )
    row = AuditLog(
        ts=ts,
        actor=actor,
        action=action,
        case_id=case_id,
        subject_type=subject_type,
        subject_id=subject_id,
        details=clean,
        prev_hash=prev_hash,
        row_hash=compute_row_hash(prev_hash, payload),
    )
    session.add(row)
    await session.flush()
    return row


@dataclass(frozen=True)
class ChainReport:
    ok: bool
    checked: int
    broken_at_id: int | None = None
    reason: str | None = None


async def verify_chain(session: AsyncSession, *, batch: int = 1000) -> ChainReport:
    """Walk the whole chain in id order and report the first break."""
    expected_prev = GENESIS
    checked = 0
    last_id = 0
    while True:
        rows = (
            await session.scalars(
                select(AuditLog).where(AuditLog.id > last_id).order_by(AuditLog.id).limit(batch)
            )
        ).all()
        if not rows:
            return ChainReport(ok=True, checked=checked)
        for row in rows:
            if row.prev_hash != expected_prev:
                return ChainReport(False, checked, row.id, "prev_hash does not match the previous row")
            payload = _row_payload(
                ts=row.ts,
                actor=row.actor,
                action=row.action,
                case_id=row.case_id,
                subject_type=row.subject_type,
                subject_id=row.subject_id,
                details=row.details,
                prev_hash=row.prev_hash,
            )
            if compute_row_hash(row.prev_hash, payload) != row.row_hash:
                return ChainReport(False, checked, row.id, "row content does not match row_hash")
            expected_prev = row.row_hash
            checked += 1
            last_id = row.id
