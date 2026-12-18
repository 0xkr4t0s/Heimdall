"""Job orchestration on the API side: create, cancel, resume, finalize (02 §6.1; CORE-003/004/005)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from pydantic import ValidationError
from redis.asyncio import Redis
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import selectinload

from heimdall.adapters.registry import Registry
from heimdall.audit.service import append as audit
from heimdall.cases.models import Case
from heimdall.core.canonical import canonical_json
from heimdall.core.db import Database
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow
from heimdall.jobs import signals
from heimdall.jobs.adapter_state import adapter_state
from heimdall.jobs.events import add_event, publish
from heimdall.jobs.models import TERMINAL_RUN, AdapterRun, Job, RunEvent
from heimdall.jobs.queue import Enqueuer
from heimdall.jobs.status import job_status

MAX_RUNS = 100  # adapters times items in one job
TERMINAL_JOB = frozenset({"succeeded", "partial", "failed", "cancelled"})


class JobRequestError(Exception):
    def __init__(self, detail: str, errors: list[dict[str, Any]] | None = None, *, status: int = 422) -> None:
        super().__init__(detail)
        self.detail = detail
        self.errors = errors or []
        self.status = status


@dataclass
class StagedJob:
    """A job written in the caller's transaction; `launch_job` starts it once that has committed."""

    job: Job
    runs: list[AdapterRun]
    event: RunEvent


async def stage_job(
    s: AsyncSession,
    registry: Registry,
    *,
    case_id: str,
    adapters: list[str],
    input: dict[str, Any],
    each: list[dict[str, Any]] | None = None,
    recipe: str | None = None,
    actor: str = "operator",
    investigation_id: str | None = None,
) -> StagedJob:
    """One run per adapter, or with `each`, one run per adapter per item, each item's fields laid
    over `input` (e.g. every chosen frame by every engine for a reverse video search, MV-001).
    `investigation_id` makes it a round or a tool call of that geolocation investigation (13 §4)."""
    if not adapters:
        raise JobRequestError("choose at least one adapter")
    items = list({canonical_json(i): i for i in each}.values()) if each else [{}]
    names = list(dict.fromkeys(adapters))
    if len(names) * len(items) > MAX_RUNS:
        raise JobRequestError(f"a job runs at most {MAX_RUNS} adapter runs, not {len(names) * len(items)}")
    case = await s.get(Case, case_id)
    if case is None:
        raise JobRequestError("case not found", status=404)
    if case.status != "open":
        raise JobRequestError("case is archived; reopen it to run jobs", status=409)
    job_input = {**input, "each": items} if each else input
    job = Job(
        id=new_id(),
        case_id=case_id,
        recipe=recipe,
        input=job_input,
        status="queued",
        investigation_id=investigation_id,
    )
    s.add(job)
    await s.flush()
    runs: list[AdapterRun] = []
    for i, name in enumerate(names):
        reg = registry.get(name)
        if reg is None:
            raise JobRequestError(
                "unknown adapter", [{"loc": ["adapters", i], "msg": f"no adapter {name!r}"}]
            )
        state = await adapter_state(s, reg)
        if not state.enabled:
            raise JobRequestError(
                "adapter is off", [{"loc": ["adapters", i], "msg": f"{name}: {state.reason}"}], status=409
            )
        for j, item in enumerate(items):
            try:
                validated = reg.adapter.Input.model_validate({**input, **item})
            except ValidationError as exc:
                raise JobRequestError(
                    f"input rejected by {name}",
                    [{"loc": _input_loc(e["loc"], item, j), "msg": e["msg"]} for e in exc.errors()],
                ) from exc
            if reg.adapter.noisy(validated) and not case.noisy_actions:
                raise JobRequestError(
                    "noisy actions are off for this case",
                    [
                        {
                            "loc": ["input"],
                            "msg": f"{name}: this input is visible to third parties (06 §4)",
                        }
                    ],
                    status=409,
                )
            route = state.egress_route
            borrowed = reg.adapter.browser_of(validated)
            if borrowed is not None:
                target = registry.get(borrowed)
                if target is None or target.adapter.meta.kind != "browser":
                    raise JobRequestError(
                        f"input rejected by {name}",
                        [{"loc": ["input"], "msg": f"no browser adapter {borrowed!r}"}],
                    )
                route = (await adapter_state(s, target)).egress_route  # its exit, its profile
            run = AdapterRun(
                id=new_id(),
                job_id=job.id,
                adapter=name,
                adapter_version=reg.adapter.meta.version,
                config_hash=reg.config_hash,
                input=validated.model_dump(mode="json"),
                queue=reg.adapter.meta.queue_name,
                status="queued",
                egress_route=route,
            )
            s.add(run)
            runs.append(run)
    await s.flush()
    details: dict[str, Any] = {"recipe": recipe, "adapters": names, "input": job_input, "runs": len(runs)}
    if investigation_id is not None:
        details["investigation_id"] = investigation_id
    await audit(
        s,
        actor=actor,
        action="job.create",
        case_id=case_id,
        subject_type="job",
        subject_id=job.id,
        details=details,
    )
    event = await add_event(s, job_id=job.id, run_id=None, type_="job_status", payload={"status": "queued"})
    return StagedJob(job, runs, event)


async def launch_job(redis: Redis, enqueuer: Enqueuer, staged: StagedJob) -> None:
    """After the staging transaction has committed: announce the job and queue its runs. A crash
    in between leaves the runs `queued`, and a starting worker re-enqueues those (ADR-0006)."""
    await publish(redis, staged.event, None)
    for run in staged.runs:
        await enqueuer.enqueue(run.id, run.queue, attempt=1)


async def create_job(
    db: Database,
    redis: Redis,
    enqueuer: Enqueuer,
    registry: Registry,
    *,
    case_id: str,
    adapters: list[str],
    input: dict[str, Any],
    each: list[dict[str, Any]] | None = None,
    recipe: str | None = None,
) -> Job:
    async with db.session() as s, s.begin():
        staged = await stage_job(
            s, registry, case_id=case_id, adapters=adapters, input=input, each=each, recipe=recipe
        )
    await launch_job(redis, enqueuer, staged)
    return staged.job


def _input_loc(loc: tuple[int | str, ...], item: dict[str, Any], index: int) -> list[int | str]:
    """Point an error at the `each` item that supplied the field, else at `input`."""
    if loc and loc[0] in item:
        return ["each", index, *loc]
    return ["input", *loc]


async def load_job(session: AsyncSession, job_id: str) -> Job | None:
    return await session.scalar(select(Job).where(Job.id == job_id).options(selectinload(Job.runs)))


async def finalize_job(session: AsyncSession, job: Job) -> list[tuple[RunEvent, str | None]]:
    """Recompute the job status from its runs (CORE-004). Returns events to publish after commit."""
    runs = (await session.scalars(select(AdapterRun.status).where(AdapterRun.job_id == job.id))).all()
    status = job_status(runs, cancel_requested=job.cancel_requested)
    if status == job.status:
        return []
    job.status = status
    if status in ("running",) and job.started_at is None:
        job.started_at = utcnow()
    if status in ("succeeded", "partial", "failed", "cancelled"):
        job.finished_at = utcnow()
        await audit(
            session,
            actor="system",
            action="job.finish",
            case_id=job.case_id,
            subject_type="job",
            subject_id=job.id,
            details={"status": status},
        )
    event = await add_event(
        session, job_id=job.id, run_id=None, type_="job_status", payload={"status": status}
    )
    return [(event, None)]


async def stage_cancel(
    s: AsyncSession, job: Job, *, actor: str = "operator", details: dict[str, Any] | None = None
) -> list[tuple[RunEvent, str | None]]:
    """Cancel a job that isn't finished, in the caller's transaction (`job.runs` loaded): queued runs
    end now, running ones when their worker sees the signal. Returns the events to publish after the
    commit; the caller then also calls `signals.request_cancel`."""
    events: list[tuple[RunEvent, str | None]] = []
    job.cancel_requested = True
    now = utcnow()
    for run in job.runs:
        if run.status == "queued":
            run.status = "cancelled"
            run.finished_at = now
            ev = await add_event(
                s, job_id=job.id, run_id=run.id, type_="run_status", payload={"status": "cancelled"}
            )
            events.append((ev, run.adapter))
    await audit(
        s,
        actor=actor,
        action="job.cancel",
        case_id=job.case_id,
        subject_type="job",
        subject_id=job.id,
        details=details,
    )
    events += await finalize_job(s, job)
    return events


async def cancel_job(db: Database, redis: Redis, job_id: str) -> Job:
    async with db.session() as s, s.begin():
        # Lock order: the job, then its runs, then (in stage_cancel) the audit log. The runner takes
        # them the same way, so a cancel can't deadlock with a run that is ending.
        job = await s.scalar(select(Job).where(Job.id == job_id).with_for_update(key_share=True))
        if job is None:
            raise JobRequestError("job not found", status=404)
        if job.status in TERMINAL_JOB:
            raise JobRequestError(f"job already {job.status}", status=409)
        await s.scalars(
            select(AdapterRun)
            .where(AdapterRun.job_id == job_id)
            .order_by(AdapterRun.id)
            .with_for_update(key_share=True)
        )
        await s.refresh(job, ["runs"])
        events = await stage_cancel(s, job)
    await signals.request_cancel(redis, job_id)  # running runs see this within a second
    for ev, adapter in events:
        await publish(redis, ev, adapter)
    return job


async def resume_run(db: Database, redis: Redis, run_id: str) -> AdapterRun:
    async with db.session() as s, s.begin():
        run = await s.get(AdapterRun, run_id)
        if run is None:
            raise JobRequestError("run not found", status=404)
        if run.status != "needs_human":
            raise JobRequestError(f"run is {run.status}, not waiting for you", status=409)
        job = await s.get(Job, run.job_id)
        assert job is not None
        await audit(
            s,
            actor="operator",
            action="run.resume",
            case_id=job.case_id,
            subject_type="run",
            subject_id=run_id,
        )
    await signals.request_resume(redis, run_id)
    return run


def is_terminal(status: str) -> bool:
    return status in TERMINAL_RUN
