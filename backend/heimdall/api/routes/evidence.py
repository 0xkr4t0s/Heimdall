from __future__ import annotations

import base64
import hashlib
import json
from dataclasses import asdict
from datetime import datetime
from typing import Any

from fastapi import APIRouter, Query, UploadFile
from fastapi.responses import FileResponse
from pydantic import BaseModel, ConfigDict
from sqlalchemy import select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.cases.models import Case
from heimdall.evidence import neardup, service
from heimdall.evidence.blobstore import CHUNK, IntegrityError
from heimdall.evidence.models import EvidenceItem

router = APIRouter(tags=["evidence"], dependencies=[RequireOperator])

INLINE_TYPES = ("image/", "video/")


class EvidenceOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    sha256: str
    case_id: str
    size: int
    mime: str
    original_name: str | None
    captured_at: datetime
    source_url: str | None
    origin: str
    adapter: str | None
    adapter_version: str | None
    run_id: str | None
    derived_from_sha256: str | None
    transform: dict[str, Any] | None
    phash: str | None  # images: 64-bit perceptual hash, 16 hex digits
    archive_urls: dict[str, Any]


class EvidencePage(BaseModel):
    items: list[EvidenceOut]
    next_cursor: str | None


class NearDuplicateMatch(BaseModel):
    sha256: str
    case_id: str
    case_title: str
    distance: int  # Hamming distance between the two pHashes, 0-64
    mime: str
    original_name: str | None
    captured_at: datetime
    origin: str
    derived_from_sha256: str | None


class NearDuplicatesOut(BaseModel):
    sha256: str
    total: int
    matches: list[NearDuplicateMatch]


class VerifyOut(BaseModel):
    sha256: str
    ok: bool
    observed_sha256: str | None
    detail: str | None


def _encode_cursor(item: EvidenceItem) -> str:
    raw = json.dumps([item.captured_at.isoformat(), item.sha256]).encode()
    return base64.urlsafe_b64encode(raw).decode()


def _decode_cursor(cursor: str) -> tuple[datetime, str]:
    try:
        ts, sha = json.loads(base64.urlsafe_b64decode(cursor.encode()))
        return datetime.fromisoformat(ts), str(sha)
    except (ValueError, TypeError) as exc:
        raise Problem(400, "cursor is not valid") from exc


@router.post("/cases/{case_id}/evidence", response_model=EvidenceOut, status_code=201)
async def upload_evidence(case_id: str, file: UploadFile, s: DbSession, state: State) -> EvidenceOut:
    """Upload a file as evidence (EVD-001/002). It is hashed while it is received and stored untouched."""
    case = await s.get(Case, case_id)
    if case is None:
        raise Problem(404, "case not found")
    cfg = state.settings
    declared_video = (file.content_type or "").startswith("video/")
    limit = cfg.upload_max_bytes_video if declared_video else cfg.upload_max_bytes_other
    tmp = state.store.temp_path()
    digest = hashlib.sha256()
    size = 0
    try:
        with tmp.open("wb") as out:
            while chunk := await file.read(CHUNK):
                size += len(chunk)
                if size > limit:
                    raise Problem(413, f"file is larger than the {limit // 1024**2} MB limit")
                digest.update(chunk)
                out.write(chunk)
        mime = service.sniff_mime(tmp)
        if not mime.startswith("video/") and size > cfg.upload_max_bytes_other:
            raise Problem(413, f"only video may exceed {cfg.upload_max_bytes_other // 1024**2} MB")
        ref = await service.capture_file(
            s,
            state.store,
            case_id=case_id,
            path=tmp,
            expected_sha256=digest.hexdigest(),
            provenance=service.Provenance(origin="upload", actor="operator", original_name=file.filename),
        )
    except IntegrityError as exc:
        raise Problem(500, "the upload changed while it was being stored; nothing was saved") from exc
    finally:
        tmp.unlink(missing_ok=True)
    item = await s.get(EvidenceItem, (ref.sha256, case_id))
    return EvidenceOut.model_validate(item)


@router.get("/cases/{case_id}/evidence", response_model=EvidencePage)
async def list_evidence(
    case_id: str, s: DbSession, limit: int = Query(50, ge=1, le=200), cursor: str | None = None
) -> EvidencePage:
    before = _decode_cursor(cursor) if cursor else None
    items = await service.list_items(s, case_id, limit=limit + 1, before=before)
    more = len(items) > limit
    items = items[:limit]
    return EvidencePage(
        items=[EvidenceOut.model_validate(i) for i in items],
        next_cursor=_encode_cursor(items[-1]) if more else None,
    )


@router.get("/cases/{case_id}/near-duplicates", response_model=list[NearDuplicatesOut])
async def list_near_duplicates(
    case_id: str,
    s: DbSession,
    max_distance: int = Query(neardup.DEFAULT_MAX_DISTANCE, ge=0, le=neardup.MAX_DISTANCE_LIMIT),
) -> list[NearDuplicatesOut]:
    """Images and frames in the case that are near-duplicates of other evidence in any case (MV-014)."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    found = await neardup.find_for_case(s, case_id, max_distance=max_distance)
    case_ids = {m.case_id for g in found for m in g.matches}
    titles = dict((await s.execute(select(Case.id, Case.title).where(Case.id.in_(case_ids)))).tuples().all())
    return [
        NearDuplicatesOut(
            sha256=g.sha256,
            total=g.total,
            matches=[NearDuplicateMatch(**asdict(m), case_title=titles[m.case_id]) for m in g.matches],
        )
        for g in found
    ]


async def _item(s: DbSession, sha256: str, case_id: str | None) -> EvidenceItem:
    q = select(EvidenceItem).where(EvidenceItem.sha256 == sha256, EvidenceItem.deleted_at.is_(None))
    if case_id:
        q = q.where(EvidenceItem.case_id == case_id)
    item = await s.scalar(q.limit(1))
    if item is None:
        raise Problem(404, "evidence not found")
    return item


@router.get("/evidence/{sha256}", response_model=EvidenceOut)
async def get_evidence(sha256: str, s: DbSession, case_id: str | None = None) -> EvidenceOut:
    return EvidenceOut.model_validate(await _item(s, sha256, case_id))


@router.get("/evidence/{sha256}/content", response_class=FileResponse)
async def evidence_content(
    sha256: str, s: DbSession, state: State, case_id: str | None = None
) -> FileResponse:
    item = await _item(s, sha256, case_id)
    inline = item.mime.startswith(INLINE_TYPES)
    name = item.original_name or sha256
    return FileResponse(
        state.store.path(sha256),
        media_type=item.mime,
        filename=name,
        content_disposition_type="inline" if inline else "attachment",
        headers={
            "X-Content-Type-Options": "nosniff",
            "Content-Security-Policy": "default-src 'none'; sandbox",  # captured content never runs (06 §8)
            "Cache-Control": "private, max-age=31536000, immutable",
        },
    )


@router.post("/evidence/{sha256}/verify", response_model=VerifyOut)
async def verify_evidence(sha256: str, s: DbSession, state: State) -> VerifyOut:
    """Re-hash the stored file now (EVD-005)."""
    await _item(s, sha256, None)
    outcome = await service.verify_blob(s, state.store, sha256)
    return VerifyOut(
        sha256=sha256, ok=outcome.ok, observed_sha256=outcome.observed_sha256, detail=outcome.detail
    )


@router.delete("/evidence/{sha256}", status_code=204)
async def delete_evidence(
    sha256: str, s: DbSession, state: State, case_id: str, reason: str = Query(min_length=3, max_length=2000)
) -> None:
    """Delete with a reason (EVD-007). The record and its hash stay; the file goes if no case uses it."""
    try:
        await service.tombstone_delete(s, state.store, sha256=sha256, case_id=case_id, reason=reason)
    except service.EvidenceNotFound as exc:
        raise Problem(404, "evidence not found") from exc
