"""Global search (07 §2, CORE-007, M2.9)."""

from __future__ import annotations

import base64
import json
from datetime import datetime
from typing import Annotated, Literal

from fastapi import APIRouter, Query
from pydantic import BaseModel, Field

from heimdall.api.deps import DbSession, RequireOperator
from heimdall.api.problems import Problem
from heimdall.search import service

router = APIRouter(tags=["search"], dependencies=[RequireOperator])

HitKind = Literal["entity", "note", "evidence", "result"]


class SnippetPart(BaseModel):
    text: str
    match: bool = Field(description="One of the words searched for")


class SearchHit(BaseModel):
    kind: HitKind
    id: str = Field(description="Entity ID, note ID, evidence sha256 or job result ID")
    case_id: str
    case_title: str
    title: str
    snippet: list[SnippetPart]
    rank: float
    ts: datetime = Field(description="Entity or note updated, evidence captured or result recorded")
    # entities
    entity_schema: str | None = Field(default=None, description="FtM schema: Person, HdWebResult, ...")
    # evidence
    mime: str | None = None
    op: str | None = Field(default=None, description="For derived evidence: ocr, transcribe, crop, ...")
    derived_from_sha256: str | None = None
    # results (and the adapter that captured evidence)
    adapter: str | None = None
    result_kind: str | None = None
    job_id: str | None = None
    run_id: str | None = None


class SearchPage(BaseModel):
    items: list[SearchHit]
    next_cursor: str | None = None


def _encode_cursor(offset: int, q: str) -> str:
    return base64.urlsafe_b64encode(json.dumps([offset, q]).encode()).decode()


def _decode_cursor(cursor: str, q: str) -> int:
    try:
        offset, for_q = json.loads(base64.urlsafe_b64decode(cursor.encode()))
        if not isinstance(offset, int) or offset < 0 or for_q != q:
            raise ValueError(cursor)
    except (ValueError, TypeError) as exc:
        raise Problem(400, "cursor is not valid for this query") from exc
    return offset


@router.get("/search", response_model=SearchPage)
async def search(
    s: DbSession,
    q: str = Query(min_length=1, max_length=500, description='Words; "a phrase", or, -word'),
    case_id: str | None = None,
    kind: Annotated[list[HitKind] | None, Query(description="Only these kinds (default: all)")] = None,
    limit: int = Query(20, ge=1, le=service.MAX_LIMIT),
    cursor: str | None = None,
) -> SearchPage:
    """Search entities, notes, evidence text (OCR, transcripts, page text) and job results, best
    first (CORE-007)."""
    offset = _decode_cursor(cursor, q) if cursor else 0
    page = await service.search(s, q, case_id=case_id, kinds=kind, limit=limit, offset=offset)
    return SearchPage(
        items=[
            SearchHit(
                kind=h.kind,
                id=h.id,
                case_id=h.case_id,
                case_title=h.case_title,
                title=h.title,
                snippet=[SnippetPart(text=p.text, match=p.match) for p in h.snippet],
                rank=h.rank,
                ts=h.ts,
                **h.detail,
            )
            for h in page.items
        ],
        next_cursor=_encode_cursor(page.next_offset, q) if page.next_offset is not None else None,
    )
