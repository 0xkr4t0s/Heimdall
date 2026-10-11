"""Fused reverse-search results and the thumbnail proxy (MV-004/005, 06 §5, 07 §2)."""

from __future__ import annotations

from datetime import datetime

from fastapi import APIRouter, Query
from fastapi.responses import FileResponse
from pydantic import BaseModel, ValidationError
from sqlalchemy import select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.core.config import FusionSettings
from heimdall.core.timeutil import utcnow
from heimdall.evidence.models import EvidenceItem
from heimdall.fusion.fuse import HIT_KIND, THUMBS_ADAPTER, FusedGroup, Thumb, fuse
from heimdall.fusion.hits import RevImgHit
from heimdall.jobs.models import TERMINAL_RUN, AdapterRun, Job, RunResult

router = APIRouter(tags=["fusion"], dependencies=[RequireOperator])


class FusionOut(BaseModel):
    job_id: str
    case_id: str
    job_status: str
    hits: int
    thumbnails_pending: bool  # a thumbnail run of this job hasn't finished: groups may still merge
    weights: FusionSettings
    groups: list[FusedGroup]
    computed_at: datetime


async def _thumbs(s: DbSession, case_id: str, urls: set[str]) -> dict[str, Thumb]:
    """The case's copies of these thumbnails (media_thumbs captures), newest first per URL."""
    if not urls:
        return {}
    rows = (
        await s.execute(
            select(EvidenceItem.source_url, EvidenceItem.sha256, EvidenceItem.phash)
            .where(
                EvidenceItem.case_id == case_id,
                EvidenceItem.adapter == THUMBS_ADAPTER,
                EvidenceItem.deleted_at.is_(None),
                EvidenceItem.source_url.in_(urls),
            )
            .order_by(EvidenceItem.captured_at.desc())
        )
    ).all()
    out: dict[str, Thumb] = {}
    for url, sha256, phash in rows:
        if url is not None and url not in out:
            out[url] = Thumb(sha256=sha256, phash=phash)
    return out


@router.get("/fusion/{job_id}", response_model=FusionOut)
async def get_fusion(job_id: str, s: DbSession, state: State) -> FusionOut:
    """The search job's hits from every engine and frame, grouped by page and by thumbnail and
    ranked by the MV-005 score with its breakdown. Computed on each call, so it reflects the
    results so far while the job runs."""
    job = await s.get(Job, job_id)
    if job is None:
        raise Problem(404, "job not found")
    payloads = (
        await s.scalars(
            select(RunResult.payload)
            .join(AdapterRun, AdapterRun.id == RunResult.run_id)
            .where(AdapterRun.job_id == job_id, RunResult.kind == HIT_KIND)
            .order_by(RunResult.id)
        )
    ).all()
    hits: list[RevImgHit] = []
    for payload in payloads:
        try:
            hits.append(RevImgHit.model_validate(payload))
        except ValidationError:
            continue  # a hit stored by an older engine version that no longer validates
    thumbs = await _thumbs(s, job.case_id, {str(h.thumb_url) for h in hits if h.thumb_url})
    statuses = (
        await s.scalars(
            select(AdapterRun.status).where(AdapterRun.job_id == job_id, AdapterRun.adapter == THUMBS_ADAPTER)
        )
    ).all()
    weights = state.settings.fusion
    return FusionOut(
        job_id=job.id,
        case_id=job.case_id,
        job_status=job.status,
        hits=len(hits),
        thumbnails_pending=any(st not in TERMINAL_RUN for st in statuses),
        weights=weights,
        groups=fuse(hits, thumbs, weights),
        computed_at=utcnow(),
    )


@router.get(
    "/thumbs",
    response_class=FileResponse,
    responses={200: {"content": {"image/*": {}}, "description": "The thumbnail's bytes"}},
)
async def get_thumb(
    s: DbSession,
    state: State,
    case_id: str = Query(description="The case whose search listed the thumbnail"),
    url: str = Query(max_length=4096, description="The thumbnail URL as the engine listed it"),
) -> FileResponse:
    """A result thumbnail from the case's copy (06 §5): the browser never contacts the engine's CDN.
    `media_thumbs` fetched it through the egress route; 404 until it has."""
    item = await s.scalar(
        select(EvidenceItem)
        .where(
            EvidenceItem.case_id == case_id,
            EvidenceItem.adapter == THUMBS_ADAPTER,
            EvidenceItem.deleted_at.is_(None),
            EvidenceItem.source_url == url,
        )
        .order_by(EvidenceItem.captured_at.desc())
        .limit(1)
    )
    if item is None or not item.mime.startswith("image/") or item.mime == "image/svg+xml":
        raise Problem(404, "no copy of this thumbnail in the case")
    path = state.store.path(item.sha256)
    if not path.is_file():
        raise Problem(404, "the thumbnail's blob is missing")
    return FileResponse(
        path,
        media_type=item.mime,
        headers={
            "Cache-Control": "private, max-age=86400, immutable",
            "Content-Security-Policy": "default-src 'none'; sandbox",
            "X-Content-Type-Options": "nosniff",
        },
    )
