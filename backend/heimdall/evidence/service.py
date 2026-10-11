"""Evidence capture, integrity and tombstone delete (05 §2-5; EVD-001/002/005/007/008).

The blob is hashed and stored first; the metadata row and its audit record are then written in
the caller's transaction (05 §2.4). A failed hash check stores nothing and writes no row.
"""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any, cast

import magic
from sqlalchemy import func, select, tuple_
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.core.imaging import phash_or_none
from heimdall.core.logging import get_logger
from heimdall.core.timeutil import utcnow
from heimdall.evidence.blobstore import FilesystemBlobStore, StoredBlob
from heimdall.evidence.models import ORIGINS, EvidenceItem, IntegrityCheck
from heimdall.evidence.text import MAX_TEXT_BYTES, is_text_mime, searchable_text
from heimdall.evidence.types import EvidenceRef

log = get_logger(module="evidence")


@dataclass(frozen=True)
class Provenance:
    origin: str
    actor: str  # "operator" | "system" | "adapter:<name>"
    source_url: str | None = None
    original_name: str | None = None
    adapter: str | None = None
    adapter_version: str | None = None
    run_id: str | None = None
    derived_from_sha256: str | None = None
    transform: dict[str, Any] | None = None

    def __post_init__(self) -> None:
        if self.origin not in ORIGINS:
            raise ValueError(f"unknown evidence origin {self.origin!r}")
        if self.origin == "derived" and (self.derived_from_sha256 is None or self.transform is None):
            raise ValueError("derived evidence needs derived_from_sha256 and transform (EVD-008)")


def sniff_mime(path: Path) -> str:
    # libmagic, not the file extension (05 §2.3).
    from_file = cast(Any, magic).from_file
    return str(from_file(str(path), mime=True))


def sniff_mime_bytes(data: bytes) -> str:
    from_buffer = cast(Any, magic).from_buffer
    return str(from_buffer(data[:65536], mime=True))


async def capture_file(
    session: AsyncSession,
    store: FilesystemBlobStore,
    *,
    case_id: str,
    path: Path,
    provenance: Provenance,
    expected_sha256: str | None = None,
) -> EvidenceRef:
    """Store a scratch file (consumed) as evidence for a case."""
    mime = await asyncio.to_thread(sniff_mime, path)
    # Both before put_file moves the file.
    phash = await asyncio.to_thread(phash_or_none, path) if _is_image(mime) else None
    text = await asyncio.to_thread(_text_of_file, path, mime)
    blob = await asyncio.to_thread(store.put_file, path, expected_sha256=expected_sha256)
    return await _record(
        session, case_id=case_id, blob=blob, mime=mime, phash=phash, text=text, provenance=provenance
    )


async def capture_bytes(
    session: AsyncSession,
    store: FilesystemBlobStore,
    *,
    case_id: str,
    data: bytes,
    provenance: Provenance,
) -> EvidenceRef:
    mime = sniff_mime_bytes(data)
    phash = await asyncio.to_thread(phash_or_none, data) if _is_image(mime) else None
    text = searchable_text(mime, data)
    blob = await asyncio.to_thread(store.put_bytes, data)
    return await _record(
        session, case_id=case_id, blob=blob, mime=mime, phash=phash, text=text, provenance=provenance
    )


def _is_image(mime: str) -> bool:
    return mime.startswith("image/")


def _text_of_file(path: Path, mime: str) -> str | None:
    if not is_text_mime(mime) or path.stat().st_size > MAX_TEXT_BYTES:
        return None
    return searchable_text(mime, path.read_bytes())


async def _record(
    session: AsyncSession,
    *,
    case_id: str,
    blob: StoredBlob,
    mime: str,
    phash: str | None,
    text: str | None,
    provenance: Provenance,
) -> EvidenceRef:
    existing = await session.get(EvidenceItem, (blob.sha256, case_id))
    if existing is not None and existing.deleted_at is None:
        return EvidenceRef(
            sha256=existing.sha256,
            case_id=case_id,
            size=existing.size,
            mime=existing.mime,
            phash=existing.phash,
        )
    p = provenance
    if existing is None:
        session.add(
            EvidenceItem(
                sha256=blob.sha256,
                case_id=case_id,
                size=blob.size,
                mime=mime,
                original_name=p.original_name,
                captured_at=utcnow(),
                source_url=p.source_url,
                origin=p.origin,
                adapter=p.adapter,
                adapter_version=p.adapter_version,
                run_id=p.run_id,
                derived_from_sha256=p.derived_from_sha256,
                transform=p.transform,
                phash=phash,
                text_content=text,
                archive_urls={},
            )
        )
    else:
        # Re-captured after a tombstone delete: the record comes back, the deletion stays in the audit log.
        existing.deleted_at = None
        existing.tombstone_reason = None
        existing.phash = existing.phash or phash
        if text is not None:
            existing.text_content = text
    await audit(
        session,
        actor=p.actor,
        action="evidence.capture",
        case_id=case_id,
        subject_type="evidence",
        subject_id=blob.sha256,
        details={
            "size": blob.size,
            "mime": mime,
            "origin": p.origin,
            "source_url": p.source_url,
            "adapter": p.adapter,
            "adapter_version": p.adapter_version,
            "run_id": p.run_id,
            "derived_from": p.derived_from_sha256,
            "dedup": not blob.created,
            "restored": existing is not None,
        },
    )
    await session.flush()
    return EvidenceRef(sha256=blob.sha256, case_id=case_id, size=blob.size, mime=mime, phash=phash)


async def record_archive(
    session: AsyncSession,
    *,
    sha256: str,
    case_id: str,
    service: str,
    entry: dict[str, Any],
    actor: str,
    run_id: str | None = None,
) -> None:
    """Add a third-party archive copy to `archive_urls` (EVD-004, 05 §2.6). Metadata only: the
    blob and its hash never change. Audited in the caller's transaction."""
    item = await session.get(EvidenceItem, (sha256, case_id))
    if item is None or item.deleted_at is not None:
        raise EvidenceNotFound(sha256)
    # A new dict, so SQLAlchemy sees the JSONB column change.
    item.archive_urls = {**(item.archive_urls or {}), service: entry}
    await audit(
        session,
        actor=actor,
        action="evidence.archive",
        case_id=case_id,
        subject_type="evidence",
        subject_id=sha256,
        details={"service": service, "run_id": run_id, **entry},
    )
    await session.flush()


@dataclass(frozen=True)
class VerifyOutcome:
    sha256: str
    ok: bool
    observed_sha256: str | None
    detail: str | None


async def verify_blob(session: AsyncSession, store: FilesystemBlobStore, sha256: str) -> VerifyOutcome:
    """Re-hash one blob and record the check (EVD-005). Mismatches are logged as critical."""
    observed = await asyncio.to_thread(store.verify, sha256)
    if observed is None:
        outcome = VerifyOutcome(sha256, False, None, "blob file is missing")
    elif observed != sha256:
        outcome = VerifyOutcome(sha256, False, observed, "content hash does not match")
    else:
        outcome = VerifyOutcome(sha256, True, observed, None)
    session.add(
        IntegrityCheck(
            sha256=sha256,
            checked_at=utcnow(),
            ok=outcome.ok,
            observed_sha256=outcome.observed_sha256,
            detail=outcome.detail,
        )
    )
    if not outcome.ok:
        # Alerts (CORE-009) arrive in M6; until then the critical log line is the alert.
        log.critical("evidence.integrity_failure", sha256=sha256, detail=outcome.detail, observed=observed)
    return outcome


async def verify_all(session: AsyncSession, store: FilesystemBlobStore) -> list[VerifyOutcome]:
    hashes = (
        await session.scalars(
            select(EvidenceItem.sha256)
            .where(EvidenceItem.deleted_at.is_(None))
            .distinct()
            .order_by(EvidenceItem.sha256)
        )
    ).all()
    return [await verify_blob(session, store, h) for h in hashes]


class EvidenceNotFound(LookupError):
    pass


async def tombstone_delete(
    session: AsyncSession,
    store: FilesystemBlobStore,
    *,
    sha256: str,
    case_id: str,
    reason: str,
) -> bool:
    """Operator-only delete (EVD-007). Keeps the row with its hash; removes the blob only when no
    other case still references it. Returns True if the blob file was removed."""
    item = await session.get(EvidenceItem, (sha256, case_id))
    if item is None or item.deleted_at is not None:
        raise EvidenceNotFound(sha256)
    item.deleted_at = utcnow()
    item.tombstone_reason = reason
    others = await session.scalar(
        select(func.count())
        .select_from(EvidenceItem)
        .where(
            EvidenceItem.sha256 == sha256, EvidenceItem.case_id != case_id, EvidenceItem.deleted_at.is_(None)
        )
    )
    remove_blob = (others or 0) == 0
    await audit(
        session,
        actor="operator",
        action="evidence.delete",
        case_id=case_id,
        subject_type="evidence",
        subject_id=sha256,
        details={"reason": reason, "blob_removed": remove_blob},
    )
    await session.flush()
    if remove_blob:
        await asyncio.to_thread(store.delete, sha256)
    return remove_blob


async def list_items(
    session: AsyncSession, case_id: str, *, limit: int = 50, before: tuple[datetime, str] | None = None
) -> list[EvidenceItem]:
    q = select(EvidenceItem).where(EvidenceItem.case_id == case_id, EvidenceItem.deleted_at.is_(None))
    if before is not None:
        q = q.where(tuple_(EvidenceItem.captured_at, EvidenceItem.sha256) < tuple_(*before))
    q = q.order_by(EvidenceItem.captured_at.desc(), EvidenceItem.sha256.desc()).limit(limit)
    return list((await session.scalars(q)).all())


async def index_text(session: AsyncSession, store: FilesystemBlobStore, *, limit: int = 500) -> int:
    """Fill `text_content` for text evidence captured before global search (CORE-007, M2.9), up to
    `limit` blobs per call. Returns how many items were looked at; 0 means none are left."""
    q = (
        select(EvidenceItem)
        .where(
            EvidenceItem.text_content.is_(None),
            EvidenceItem.deleted_at.is_(None),
            EvidenceItem.mime.like("text/%") | (EvidenceItem.mime == "application/xhtml+xml"),
            EvidenceItem.size <= MAX_TEXT_BYTES,
        )
        .order_by(EvidenceItem.captured_at, EvidenceItem.sha256)
        .limit(limit)
    )
    items = list((await session.scalars(q)).all())
    for item in items:
        path = store.path(item.sha256)
        text = await asyncio.to_thread(_text_of_file, path, item.mime) if path.exists() else None
        item.text_content = text if text is not None else ""  # "": looked at, nothing to index
    await session.flush()
    return len(items)
