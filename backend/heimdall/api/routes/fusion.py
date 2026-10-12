"""Fused reverse-search results and the thumbnail proxy (MV-004/005, 06 §5, 07 §2)."""

from __future__ import annotations

from datetime import datetime

from fastapi import APIRouter, Query
from fastapi.responses import FileResponse
from pydantic import BaseModel, Field
from sqlalchemy import select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.core.config import FusionSettings
from heimdall.core.timeutil import utcnow
from heimdall.fusion.fuse import THUMBS_ADAPTER, FusedGroup, fuse
from heimdall.graph.service import GraphError
from heimdall.jobs import promote
from heimdall.jobs.models import TERMINAL_RUN, AdapterRun, Job
from heimdall.jobs.thumbs import case_thumbnails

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


class AddToGraphIn(BaseModel):
    key: str = Field(max_length=4096, description="The fused group's `key`")


class WebResultOut(BaseModel):
    id: str
    caption: str
    created: bool = Field(description="The entity is new; otherwise statements were added or seen again")


class AddToGraphOut(BaseModel):
    entities: list[WebResultOut]


async def _job(s: DbSession, job_id: str) -> Job:
    job = await s.get(Job, job_id)
    if job is None:
        raise Problem(404, "job not found")
    return job


@router.get("/fusion/{job_id}", response_model=FusionOut)
async def get_fusion(job_id: str, s: DbSession, state: State) -> FusionOut:
    """The search job's hits from every engine and frame, grouped by page and by thumbnail and
    ranked by the MV-005 score with its breakdown. Computed on each call, so it reflects the
    results so far while the job runs. `entity_ids` lists the group's pages already in the graph."""
    job = await _job(s, job_id)
    hits = [h.hit for h in await promote.job_hits(s, job_id)]
    thumbs = await promote.thumbnails(s, job.case_id, hits)
    statuses = (
        await s.scalars(
            select(AdapterRun.status).where(AdapterRun.job_id == job_id, AdapterRun.adapter == THUMBS_ADAPTER)
        )
    ).all()
    weights = state.settings.fusion
    groups = fuse(hits, thumbs, weights)
    await promote.mark_in_graph(s, job.case_id, groups)
    return FusionOut(
        job_id=job.id,
        case_id=job.case_id,
        job_status=job.status,
        hits=len(hits),
        thumbnails_pending=any(st not in TERMINAL_RUN for st in statuses),
        weights=weights,
        groups=groups,
        computed_at=utcnow(),
    )


@router.post("/fusion/{job_id}/graph", response_model=AddToGraphOut)
async def add_to_graph(job_id: str, body: AddToGraphIn, s: DbSession, state: State) -> AddToGraphOut:
    """Add to graph (MV-009): each page of the fused group becomes an `HdWebResult`, with every
    engine hit as a statement citing its run and results page. Repeating it adds nothing new."""
    job = await _job(s, job_id)
    stored = await promote.job_hits(s, job_id)
    hits = [h.hit for h in stored]
    thumbs = await promote.thumbnails(s, job.case_id, hits)
    group = next((g for g in fuse(hits, thumbs, state.settings.fusion) if g.key == body.key), None)
    if group is None:
        raise Problem(404, "no such result group in this search")
    try:
        written = await promote.add_group(
            s, case_id=job.case_id, group=group, hits=stored, thumbs=thumbs, registry=state.registry
        )
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
    return AddToGraphOut(
        entities=[WebResultOut(id=w.entity.id, caption=w.entity.caption, created=w.created) for w in written]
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
    found = (await case_thumbnails(s, case_id, {url})).get(url)
    item = found.item if found is not None else None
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
