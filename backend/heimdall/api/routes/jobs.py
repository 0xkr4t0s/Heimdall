from __future__ import annotations

import json
from collections.abc import AsyncIterator
from datetime import datetime
from typing import Any

from fastapi import APIRouter, Header, Query, Request
from fastapi.responses import StreamingResponse
from pydantic import BaseModel, ConfigDict, Field, HttpUrl
from sqlalchemy import select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.jobs import service
from heimdall.jobs.agent import AgentRuntime
from heimdall.jobs.events import channel, to_wire
from heimdall.jobs.models import AdapterRun, Job, RunEvent, RunResult
from heimdall.jobs.service import JobRequestError

router = APIRouter(tags=["jobs"], dependencies=[RequireOperator])

TERMINAL_JOB = frozenset({"succeeded", "partial", "failed", "cancelled"})


class JobIn(BaseModel):
    adapters: list[str] = Field(min_length=1, max_length=50)
    input: dict[str, Any]
    # One run per adapter per item, the item's fields laid over `input` (e.g. frames by engines, MV-001).
    each: list[dict[str, Any]] | None = Field(default=None, min_length=1, max_length=50)
    recipe: str | None = None


class JobAccepted(BaseModel):
    job_id: str


class RunOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    adapter: str
    adapter_version: str
    tool_version: str | None
    input: dict[str, Any]  # this run's validated input, e.g. which frame an engine searched
    status: str
    error_class: str | None
    error_message: str | None
    egress_route: str | None
    queue: str  # "browser" runs can be handed off in the live view (UI-003)
    attempts: int
    started_at: datetime | None
    finished_at: datetime | None


class JobOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    case_id: str
    recipe: str | None
    # Set on a geolocation investigation's rounds (`geolocate_round`) and tool calls (`geolocate_tool`).
    investigation_id: str | None
    input: dict[str, Any]
    status: str
    created_at: datetime
    started_at: datetime | None
    finished_at: datetime | None
    runs: list[RunOut]


class JobPage(BaseModel):
    items: list[JobOut]
    next_cursor: str | None


class ResultOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    run_id: str
    kind: str
    payload: dict[str, Any]
    created_at: datetime


def _problem(exc: JobRequestError) -> Problem:
    return Problem(exc.status, exc.detail, errors=exc.errors)


@router.post("/cases/{case_id}/jobs", response_model=JobAccepted, status_code=202)
async def create_job(case_id: str, body: JobIn, state: State) -> JobAccepted:
    """Start a job (CORE-003). Progress arrives over GET /api/jobs/{job_id}/events."""
    try:
        job = await service.create_job(
            state.db,
            state.redis,
            state.enqueuer,
            state.registry,
            case_id=case_id,
            adapters=body.adapters,
            input=body.input,
            each=body.each,
            recipe=body.recipe,
        )
    except JobRequestError as exc:
        raise _problem(exc) from exc
    return JobAccepted(job_id=job.id)


class CaptureIn(BaseModel):
    url: HttpUrl
    archive: bool = Field(
        default=False,
        description="Also submit to the Internet Archive and archive.today; needs the case's noisy_actions",
    )


@router.post("/cases/{case_id}/captures", response_model=JobAccepted, status_code=202)
async def create_capture(case_id: str, body: CaptureIn, state: State) -> JobAccepted:
    """Capture a web page as an evidence bundle (EVD-003), optionally archived (EVD-004): the
    `page_capture` recipe. Progress and the bundle's evidence arrive over the job's events."""
    try:
        job = await service.create_job(
            state.db,
            state.redis,
            state.enqueuer,
            state.registry,
            case_id=case_id,
            adapters=["capture_page"],
            input=body.model_dump(mode="json"),
            recipe="page_capture",
        )
    except JobRequestError as exc:
        raise _problem(exc) from exc
    return JobAccepted(job_id=job.id)


@router.get("/cases/{case_id}/jobs", response_model=JobPage)
async def list_jobs(
    case_id: str, s: DbSession, limit: int = Query(50, ge=1, le=200), cursor: str | None = None
) -> JobPage:
    from sqlalchemy.orm import selectinload

    q = (
        select(Job)
        .where(Job.case_id == case_id)
        .options(selectinload(Job.runs))
        .order_by(Job.id.desc())
        .limit(limit + 1)
    )
    if cursor:
        q = q.where(Job.id < cursor)  # ULIDs sort by time
    jobs = list((await s.scalars(q)).all())
    more = len(jobs) > limit
    jobs = jobs[:limit]
    return JobPage(items=[JobOut.model_validate(j) for j in jobs], next_cursor=jobs[-1].id if more else None)


@router.get("/jobs/{job_id}", response_model=JobOut)
async def get_job(job_id: str, s: DbSession) -> JobOut:
    job = await service.load_job(s, job_id)
    if job is None:
        raise Problem(404, "job not found")
    return JobOut.model_validate(job)


@router.post("/jobs/{job_id}/cancel", response_model=JobOut)
async def cancel_job(job_id: str, state: State, s: DbSession) -> JobOut:
    try:
        cancelled = await service.cancel_job(state.db, state.redis, job_id)
    except JobRequestError as exc:
        raise _problem(exc) from exc
    if cancelled.investigation_id is not None and cancelled.status in service.TERMINAL_JOB:
        # No run was in flight, so no worker will see this job end: tell its investigation (ADR-0033).
        await AgentRuntime(state.db, state.redis, state.enqueuer, state.registry, state.settings).advance(
            cancelled.investigation_id
        )
    job = await service.load_job(s, job_id)
    assert job is not None
    return JobOut.model_validate(job)


@router.post("/runs/{run_id}/resume", status_code=202)
async def resume_run(run_id: str, state: State) -> dict[str, str]:
    """Continue a run that is waiting for you after a browser challenge (UI-003)."""
    try:
        await service.resume_run(state.db, state.redis, run_id)
    except JobRequestError as exc:
        raise _problem(exc) from exc
    return {"run_id": run_id, "status": "resuming"}


@router.get("/jobs/{job_id}/results", response_model=list[ResultOut])
async def job_results(job_id: str, s: DbSession, kind: str | None = None) -> list[ResultOut]:
    q = (
        select(RunResult)
        .join(AdapterRun, AdapterRun.id == RunResult.run_id)
        .where(AdapterRun.job_id == job_id)
        .order_by(RunResult.id)
    )
    if kind:
        q = q.where(RunResult.kind == kind)
    return [ResultOut.model_validate(r) for r in (await s.scalars(q)).all()]


def _sse(data: dict[str, Any]) -> str:
    return f"id: {data['id']}\nevent: run_event\ndata: {json.dumps(data, separators=(',', ':'))}\n\n"


@router.get(
    "/jobs/{job_id}/events",
    response_class=StreamingResponse,
    responses={200: {"content": {"text/event-stream": {}}, "description": "Server-sent run events (07 §4)"}},
)
async def job_events(
    job_id: str,
    request: Request,
    state: State,
    last_event_id: int = Header(0, alias="Last-Event-ID"),
    after: int | None = Query(None, description="Same as Last-Event-ID, for clients that cannot set headers"),
) -> StreamingResponse:
    """Replays stored events after Last-Event-ID, then streams live ones until the job finishes."""
    async with state.db.session() as s:
        job = await s.get(Job, job_id)
        if job is None:
            raise Problem(404, "job not found")
        rows = await s.execute(select(AdapterRun.id, AdapterRun.adapter).where(AdapterRun.job_id == job_id))
        adapters: dict[str, str] = {run_id: name for run_id, name in rows}
    start = after if after is not None else last_event_id

    async def stream() -> AsyncIterator[str]:
        pubsub = state.redis.pubsub()
        await pubsub.subscribe(channel(job_id))  # subscribe before replay, so nothing falls in the gap
        last = start
        finished = False
        try:
            async with state.db.session() as s:
                rows = (
                    await s.scalars(
                        select(RunEvent)
                        .where(RunEvent.job_id == job_id, RunEvent.id > last)
                        .order_by(RunEvent.id)
                    )
                ).all()
                status = await s.scalar(select(Job.status).where(Job.id == job_id))
            for ev in rows:
                yield _sse(to_wire(ev, adapters.get(ev.run_id or "")))
                last = ev.id
            finished = status in TERMINAL_JOB
            while not finished:
                if await request.is_disconnected():
                    return
                msg = await pubsub.get_message(ignore_subscribe_messages=True, timeout=15.0)
                if msg is None:
                    yield ": keep-alive\n\n"
                    continue
                data = json.loads(msg["data"])
                if data["id"] <= last:
                    continue
                last = data["id"]
                yield _sse(data)
                finished = data["type"] == "job_status" and data["payload"].get("status") in TERMINAL_JOB
        finally:
            await pubsub.unsubscribe(channel(job_id))
            await pubsub.aclose()

    return StreamingResponse(
        stream(),
        media_type="text/event-stream",
        headers={"Cache-Control": "no-store", "X-Accel-Buffering": "no"},
    )
