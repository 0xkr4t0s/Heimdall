"""Executes one adapter run in a worker (02 §6.1; CORE-003/004/005, NFR-003/005).

Flow: mark running → check egress route (fail closed) → take a concurrency slot → run the adapter
under a supervisor that enforces cancellation and the timeout → record the outcome → retry or
finish → recompute the job status.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Any

from redis.asyncio import Redis
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.base import RunSummary
from heimdall.adapters.registry import RegisteredAdapter, Registry
from heimdall.ai.policy import Providers, load_providers
from heimdall.audit.service import append as audit
from heimdall.browser.runtime import BrowserLease, BrowserRuntime
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.egress import ResolvedRoute, ensure_route_up, route_for
from heimdall.core.errors import AdapterError, NotConfigured, Timeout
from heimdall.core.logging import get_logger
from heimdall.core.ratelimit import ConcurrencyLimiter, RateLimiter
from heimdall.core.timeutil import utcnow
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.geoint.registry import SkillRegistry
from heimdall.jobs import signals
from heimdall.jobs.agent import AgentRuntime
from heimdall.jobs.context import WorkerRunContext
from heimdall.jobs.events import add_event, publish
from heimdall.jobs.models import TERMINAL_RUN, AdapterRun, Job, RunEvent
from heimdall.jobs.queue import Enqueuer
from heimdall.jobs.service import TERMINAL_JOB, finalize_job
from heimdall.jobs.thumbs import add_thumbs_run
from heimdall.maps.tiles import TileService

log = get_logger(module="jobs.runner")

CANCEL_GRACE_S = 3.0  # cooperative stop window before the adapter task is cancelled (CORE-005: ≤10 s)
POLL_S = 0.25


class RunCancelled(Exception):
    pass


@dataclass
class Deps:
    db: Database
    redis: Redis
    store: FilesystemBlobStore
    registry: Registry
    settings: Settings
    enqueuer: Enqueuer
    browsers: BrowserRuntime | None = None  # only in the browser worker
    # LLMs for ai adapters; default: the settings, with the key stored in Settings (core.vault)
    providers: Callable[[], Awaitable[Providers]] | None = None
    tiles: TileService | None = None  # imagery tile service (13 §8), for ctx.map_tile
    # Geolocation skills for ctx.skills (13 §5); default: the pack at HEIMDALL_GEOINT__EXTRA_SKILLS_DIR
    skills: Callable[[], SkillRegistry] | None = None

    @property
    def agent(self) -> AgentRuntime:
        """The geolocation agent runtime (13 §4), on this process's resources."""
        return AgentRuntime(self.db, self.redis, self.enqueuer, self.registry, self.settings)


@dataclass(frozen=True)
class Outcome:
    status: str  # succeeded | failed | cancelled | retry
    error_class: str | None = None
    error_message: str | None = None
    summary: RunSummary | None = None
    retry_in_s: float = 0.0
    tool_version: str | None = None  # e.g. the Chromium version of a browser run (NFR-012)


async def execute_run(deps: Deps, run_id: str) -> str:
    """Run one adapter run to a terminal state (or re-queue it for retry). Returns the run status."""
    started = await _start(deps, run_id)
    if started is None:
        return "skipped"
    run, job_id, case_id, reg = started
    ctx: WorkerRunContext | None = None
    slot: ConcurrencyLimiter | None = None
    lease: BrowserLease | None = None
    outcome: Outcome | None = None
    try:
        if reg is None:
            raise NotConfigured(f"adapter {run.adapter} is not installed in this worker")
        meta = reg.adapter.meta
        route = route_for(deps.settings, run.egress_route or meta.egress.default_route)
        await ensure_route_up(route)  # 06 §2: fail closed, never fall back to direct
        slot = ConcurrencyLimiter(
            deps.redis, meta.source_key, meta.rate_limit.concurrency, lease_s=meta.timeouts.run_s + 120
        )
        await slot.acquire(run_id)
        ctx = _context(deps, reg, run_id, job_id, case_id, route)
        inp = reg.adapter.Input.model_validate(run.input)
        if meta.kind == "browser":
            if deps.browsers is None:
                raise NotConfigured("browser adapters run only in the browser worker")
            profiles = meta
            if (borrowed := reg.adapter.browser_of(inp)) is not None:
                target = deps.registry.get(borrowed)
                if target is None or target.adapter.meta.kind != "browser":
                    raise NotConfigured(f"no browser adapter {borrowed!r}")
                profiles = target.adapter.meta
            lease = await deps.browsers.start(
                source_key=profiles.source_key,
                min_profiles=profiles.rate_limit.concurrency,
                route=route,
                run_id=run_id,
                run_s=meta.timeouts.run_s,
            )
            ctx.attach_browser(lease.session)
        summary = await _supervise(deps.redis, ctx, reg.adapter.run(ctx, inp), job_id, meta.timeouts.run_s)
        outcome = Outcome("succeeded", summary=summary)
    except RunCancelled:
        outcome = Outcome("cancelled")
    except AdapterError as exc:
        outcome = _classify(exc, reg, run.attempts)
    except Exception as exc:
        log.exception("run.crashed", run_id=run_id)
        outcome = Outcome("failed", "InternalError", f"{type(exc).__name__}: {exc}")
    finally:
        if lease is not None and deps.browsers is not None:
            await _finish_browser(deps.browsers, lease, outcome)
        if ctx is not None:
            await ctx.aclose()
        if slot is not None:
            await slot.release(run_id)
    assert outcome is not None  # every path through the try assigns it
    if lease is not None:
        outcome = dataclasses.replace(outcome, tool_version=lease.session.browser_version)
    await _finish(deps, run_id, outcome, reg)
    return outcome.status


async def _finish_browser(browsers: BrowserRuntime, lease: BrowserLease, outcome: Outcome | None) -> None:
    """Close the browser and apply the profile recycle policy. Cancelled runs don't count."""
    if outcome is None or outcome.status == "cancelled":
        await browsers.finish(lease, ok=True, error_class=None, record=False)
    else:
        ok = outcome.status == "succeeded"
        await browsers.finish(lease, ok=ok, error_class=outcome.error_class)


def _context(
    deps: Deps, reg: RegisteredAdapter, run_id: str, job_id: str, case_id: str, route: ResolvedRoute
) -> WorkerRunContext:
    meta = reg.adapter.meta
    return WorkerRunContext(
        db=deps.db,
        redis=deps.redis,
        store=deps.store,
        reg=reg,
        run_id=run_id,
        job_id=job_id,
        case_id=case_id,
        route=route,
        limiter=RateLimiter(deps.redis, meta.source_key, meta.rate_limit.limit()),
        providers=deps.providers or (lambda: load_providers(deps.db, deps.settings)),
        registry=deps.registry,
        tiles=deps.tiles,
        agent=deps.agent,
        skills=deps.skills,
        ai_settings=deps.settings.ai,
    )


async def _start(deps: Deps, run_id: str) -> tuple[AdapterRun, str, str, RegisteredAdapter | None] | None:
    events: list[tuple[RunEvent, str | None]] = []
    settled: str | None = None
    async with deps.db.session() as s, s.begin():
        locked = await _lock_job_and_run(s, run_id)
        if locked is None or locked[1].status in TERMINAL_RUN:
            return None
        job, run = locked
        reg = deps.registry.get(run.adapter)
        if job.cancel_requested:
            run.status, run.finished_at = "cancelled", utcnow()
            events.append((await _status_event(s, run, "cancelled"), run.adapter))
            events += await finalize_job(s, job)
            started = None
            settled = _investigation_to_advance(job)
        else:
            run.status = "running"
            run.started_at = utcnow()
            run.attempts += 1
            run.error_class = run.error_message = None
            await audit(
                s,
                actor="system",
                action="adapter_run.start",
                case_id=job.case_id,
                subject_type="run",
                subject_id=run.id,
                details={
                    "adapter": run.adapter,
                    "adapter_version": run.adapter_version,
                    "config_hash": run.config_hash,
                    "egress_route": run.egress_route,
                    "attempt": run.attempts,
                },
            )
            events.append((await _status_event(s, run, "running", attempt=run.attempts), run.adapter))
            events += await finalize_job(s, job)
            started = (run, job.id, job.case_id, reg)
    for ev, adapter in events:
        await publish(deps.redis, ev, adapter)
    await _advance_investigation(deps, settled)
    return started


async def _lock_job_and_run(s: AsyncSession, run_id: str) -> tuple[Job, AdapterRun] | None:
    """The run and its job, both row-locked, the job first: every transaction that locks both takes
    them in that order (and the audit log's lock after), so a cancel and a finishing run can't
    deadlock. The locks are `FOR NO KEY UPDATE`: they serialise status changes without blocking a
    sibling run that inserts an event or evidence referring to the job while it holds the audit lock."""
    job_id = await s.scalar(select(AdapterRun.job_id).where(AdapterRun.id == run_id))
    if job_id is None:
        return None
    job = await s.scalar(select(Job).where(Job.id == job_id).with_for_update(key_share=True))
    run = await s.scalar(select(AdapterRun).where(AdapterRun.id == run_id).with_for_update(key_share=True))
    if job is None or run is None:
        return None
    return job, run


def _investigation_to_advance(job: Job) -> str | None:
    """The job's investigation, once the job has ended: its runtime decides what happens next."""
    return job.investigation_id if job.status in TERMINAL_JOB else None


async def _advance_investigation(deps: Deps, investigation_id: str | None) -> None:
    """ADR-0033: the worker that ends an investigation's job moves the investigation along. A
    failure here is logged, not raised: the run itself is done, and the sweep tries again."""
    if investigation_id is None:
        return
    try:
        await deps.agent.advance(investigation_id)
    except Exception:
        log.exception("investigation.advance_failed", investigation_id=investigation_id)


async def _supervise(redis: Redis, ctx: WorkerRunContext, coro: Any, job_id: str, run_s: float) -> RunSummary:
    """Run the adapter; stop it on cancellation (CORE-005) or when its active time exceeds run_s (NFR-003).
    Time spent waiting for a human hand-off does not count towards the timeout."""
    task: asyncio.Task[RunSummary] = asyncio.create_task(coro)
    t0 = time.monotonic()
    cancel_seen_at: float | None = None
    try:
        while True:
            done, _ = await asyncio.wait({task}, timeout=POLL_S)
            if done:
                if cancel_seen_at is not None:
                    raise RunCancelled
                return task.result()
            now = time.monotonic()
            if cancel_seen_at is None and await signals.is_cancelled(redis, job_id):
                ctx.cancelled.set()
                cancel_seen_at = now
            if cancel_seen_at is not None and now - cancel_seen_at > CANCEL_GRACE_S:
                await _hard_cancel(task)
                raise RunCancelled
            if now - t0 - ctx.human_wait_s > run_s:
                await _hard_cancel(task)
                raise Timeout(f"run exceeded its {run_s:g}s timeout")
    finally:
        if not task.done():
            await _hard_cancel(task)


async def _hard_cancel(task: asyncio.Task[Any]) -> None:
    task.cancel()
    with contextlib.suppress(asyncio.CancelledError, TimeoutError, Exception):  # the task is discarded
        await asyncio.wait_for(task, timeout=5)


def _classify(exc: AdapterError, reg: RegisteredAdapter | None, attempts: int) -> Outcome:
    retry = reg.adapter.meta.retry if reg else None
    if retry and exc.error_class in retry.on and attempts < retry.max_attempts:
        delay = getattr(exc, "retry_after", None) or min(60.0, 2.0**attempts)
        return Outcome("retry", exc.error_class, exc.message, retry_in_s=float(delay))
    return Outcome("failed", exc.error_class, exc.message)


async def _finish(deps: Deps, run_id: str, outcome: Outcome, reg: RegisteredAdapter | None) -> None:
    events: list[tuple[RunEvent, str | None]] = []
    thumbs: AdapterRun | None = None
    async with deps.db.session() as s, s.begin():
        locked = await _lock_job_and_run(s, run_id)
        assert locked is not None
        job, run = locked
        run.error_class, run.error_message = outcome.error_class, outcome.error_message
        if outcome.summary and outcome.summary.tool_version:
            run.tool_version = outcome.summary.tool_version
        elif outcome.tool_version:
            run.tool_version = outcome.tool_version
        if outcome.status == "retry" and not job.cancel_requested:
            run.status = "queued"
            payload = {"retry_in_s": outcome.retry_in_s, "error_class": outcome.error_class}
            events.append((await _status_event(s, run, "queued", **payload), run.adapter))
        else:
            status = "cancelled" if outcome.status == "retry" else outcome.status
            run.status, run.finished_at = status, utcnow()
            await audit(
                s,
                actor="system",
                action="adapter_run.finish",
                case_id=job.case_id,
                subject_type="run",
                subject_id=run.id,
                details={
                    "status": status,
                    "error_class": outcome.error_class,
                    "adapter_version": run.adapter_version,
                    "tool_version": run.tool_version,
                    "attempts": run.attempts,
                },
            )
            payload = {"error_class": outcome.error_class, "error_message": outcome.error_message}
            if outcome.summary:
                payload["summary"] = outcome.summary.message
            events.append((await _status_event(s, run, status, **payload), run.adapter))
            if status == "succeeded":  # fusion needs its hits' thumbnails (M1.9)
                thumbs = await add_thumbs_run(s, deps.registry, job, run)
                if thumbs is not None:
                    events.append((await _status_event(s, thumbs, "queued"), thumbs.adapter))
        events += await finalize_job(s, job)
        requeue = run.status == "queued"
        attempt, queue = run.attempts + 1, run.queue
        settled = _investigation_to_advance(job)
    for ev, adapter in events:
        await publish(deps.redis, ev, adapter)
    if requeue:
        await deps.enqueuer.enqueue(run_id, queue, attempt=attempt, defer_s=outcome.retry_in_s)
    if thumbs is not None:
        await deps.enqueuer.enqueue(thumbs.id, thumbs.queue, attempt=1)
    await _advance_investigation(deps, settled)
    log.info(
        "run.finished",
        run_id=run_id,
        status=outcome.status,
        error_class=outcome.error_class,
        error_message=outcome.error_message,
    )


async def _status_event(s: Any, run: AdapterRun, status: str, **extra: Any) -> RunEvent:
    payload = {"status": status, **{k: v for k, v in extra.items() if v is not None}}
    return await add_event(s, job_id=run.job_id, run_id=run.id, type_="run_status", payload=payload)


async def recover_orphans(deps: Deps, queues: list[str], *, grace_s: float = 120) -> int:
    """ADR-0006: Redis is volatile. On worker start, re-enqueue runs that are still queued, and runs
    stuck in `running` well past their timeout (their worker died)."""
    count = 0
    async with deps.db.session() as s, s.begin():
        rows = (
            await s.scalars(
                select(AdapterRun).where(
                    AdapterRun.queue.in_(queues), AdapterRun.status.in_(("queued", "running"))
                )
            )
        ).all()
        now = utcnow()
        to_enqueue: list[tuple[str, str, int]] = []
        for run in rows:
            if run.status == "running":
                reg = deps.registry.get(run.adapter)
                limit = (reg.adapter.meta.timeouts.run_s if reg else 300) + grace_s
                if run.started_at is None or (now - run.started_at).total_seconds() < limit:
                    continue
                run.status = "queued"
            to_enqueue.append((run.id, run.queue, run.attempts + 1))
    for run_id, queue, attempt in to_enqueue:
        await deps.enqueuer.enqueue(run_id, queue, attempt=attempt)
        count += 1
    return count
