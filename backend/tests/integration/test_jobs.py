"""Job lifecycle (08 §3 Core/jobs): CORE-003/004/005, NFR-003, UI-003, NFR-009 fail-closed."""

from __future__ import annotations

import asyncio
import time
from datetime import timedelta
from typing import Any

import pytest
from pydantic import BaseModel
from redis.asyncio import Redis
from sqlalchemy import func, select

from heimdall.adapters.base import Adapter, RunContext, RunSummary
from heimdall.adapters.demo_echo import DemoEcho
from heimdall.adapters.registry import Registry
from heimdall.api.routes.adapters import _metrics  # pyright: ignore[reportPrivateUsage]
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.errors import ParseError
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.models import EvidenceItem
from heimdall.jobs.models import AdapterRun, Job, RunEvent, RunResult
from heimdall.jobs.runner import Deps, recover_orphans
from heimdall.jobs.service import JobRequestError, cancel_job, create_job, load_job, resume_run
from tests.integration.helpers import InlineEnqueuer, make_case


def variant(name: str, **meta_updates: Any) -> DemoEcho:
    """A DemoEcho with a different name and metadata, for multi-adapter jobs."""
    base = DemoEcho.meta

    class Variant(DemoEcho):
        meta = base.model_copy(
            update={"name": name, "source_key": name, **meta_updates.pop("top", {})}, deep=True
        )

    for section, values in meta_updates.items():
        setattr(Variant.meta, section, getattr(Variant.meta, section).model_copy(update=values))
    return Variant()


class AlwaysFails(Adapter):
    meta = DemoEcho.meta.model_copy(update={"name": "always_fails", "source_key": "always_fails"}, deep=True)
    Input = DemoEcho.Input
    Result = DemoEcho.Result

    async def run(self, ctx: RunContext, inp: BaseModel) -> RunSummary:
        raise ParseError("page layout changed")


class ToolBacked(DemoEcho):
    """Stands in for an adapter wrapping a CLI tool, which reports the tool's version."""

    meta = DemoEcho.meta.model_copy(update={"name": "tool_backed", "source_key": "tool_backed"}, deep=True)

    async def run(self, ctx: RunContext, inp: BaseModel) -> RunSummary:
        summary = await super().run(ctx, inp)  # type: ignore[arg-type]
        return summary.model_copy(update={"tool_version": "faketool 1.2.3"})


@pytest.fixture
def routes(monkeypatch: pytest.MonkeyPatch) -> None:
    # vpn points at a closed local port: the route is down.
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct":{}, "vpn":{"proxy":"socks5://127.0.0.1:9"}}')


@pytest.fixture
def registry() -> Registry:
    return Registry(
        [
            DemoEcho(),
            variant("echo_b"),
            variant("echo_slow", timeouts={"run_s": 1}),
            variant("echo_vpn", egress={"default_route": "vpn"}),
            AlwaysFails(),
            ToolBacked(),
        ],
        environ={},
    )


@pytest.fixture
async def deps(routes: None, settings: Settings, db: Database, redis: Redis, registry: Registry) -> Deps:
    enqueuer = InlineEnqueuer()
    d = Deps(db, redis, FilesystemBlobStore(settings.evidence_dir), registry, settings, enqueuer)
    enqueuer.deps = d
    return d


async def start(deps: Deps, adapters: list[str], **inp: Any) -> str:
    case_id = await make_case(deps.db)
    job = await create_job(
        deps.db,
        deps.redis,
        deps.enqueuer,
        deps.registry,
        case_id=case_id,
        adapters=adapters,
        input={"message": "hello", "delay_s": 0.01, **inp},
    )
    return job.id


async def wait_for(deps: Deps, job_id: str, statuses: set[str], timeout: float = 15) -> Job:
    deadline = time.monotonic() + timeout
    job: Job | None = None
    while time.monotonic() < deadline:
        async with deps.db.session() as s:
            job = await load_job(s, job_id)
        assert job is not None
        if job.status in statuses:
            return job
        await asyncio.sleep(0.1)
    raise AssertionError(f"job {job_id} did not reach {statuses}; last status {job and job.status}")


async def run_status(deps: Deps, job_id: str, adapter: str) -> AdapterRun:
    async with deps.db.session() as s:
        run = await s.scalar(
            select(AdapterRun).where(AdapterRun.job_id == job_id, AdapterRun.adapter == adapter)
        )
    assert run is not None
    return run


async def test_core003_job_streams_progress_results_and_evidence(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], steps=3)
    job = await wait_for(deps, job_id, {"succeeded", "failed"})
    assert job.status == "succeeded" and job.finished_at is not None
    async with deps.db.session() as s:
        types = (
            await s.scalars(select(RunEvent.type).where(RunEvent.job_id == job_id).order_by(RunEvent.id))
        ).all()
        results = await s.scalar(select(func.count()).select_from(RunResult))
        evidence = (await s.scalars(select(EvidenceItem))).all()
    assert types[0] == "job_status" and types[-1] == "job_status"
    assert types.count("progress") == 3 and types.count("result") == 3 and "evidence" in types
    assert results == 3
    assert len(evidence) == 1 and evidence[0].adapter == "demo_echo" and evidence[0].origin == "api"


async def test_core004_one_failed_run_makes_the_job_partial(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo", "echo_b", "always_fails"])
    job = await wait_for(deps, job_id, {"succeeded", "partial", "failed"})
    assert job.status == "partial"
    failed = await run_status(deps, job_id, "always_fails")
    assert failed.status == "failed" and failed.error_class == "ParseError"
    assert failed.error_message == "page layout changed"


async def test_retryable_errors_retry_then_fail(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], fail_with="SourceUnavailable")
    job = await wait_for(deps, job_id, {"failed", "succeeded"})
    run = await run_status(deps, job_id, "demo_echo")
    assert job.status == "failed" and run.attempts == 2 and run.error_class == "SourceUnavailable"


async def test_blocked_is_never_retried(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], fail_with="Blocked")
    await wait_for(deps, job_id, {"failed"})
    run = await run_status(deps, job_id, "demo_echo")
    assert run.attempts == 1 and run.error_class == "Blocked"


async def test_partial_output_survives_a_later_failure(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], steps=4, fail_with="ParseError", fail_after_step=2)
    await wait_for(deps, job_id, {"failed"})
    async with deps.db.session() as s:
        assert await s.scalar(select(func.count()).select_from(RunResult)) == 2


async def test_core005_cancel_stops_a_running_run_within_10s(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], hang=True)
    await wait_for(deps, job_id, {"running"})
    t0 = time.monotonic()
    await cancel_job(deps.db, deps.redis, job_id)
    job = await wait_for(deps, job_id, {"cancelled"}, timeout=12)
    assert time.monotonic() - t0 <= 10
    assert job.status == "cancelled"
    assert (await run_status(deps, job_id, "demo_echo")).status == "cancelled"


async def test_nfr003_hung_run_is_killed_at_its_timeout_others_complete(deps: Deps) -> None:
    # echo_slow has run_s = 1 and hangs. A healthy run alongside it must still finish normally.
    healthy = await start(deps, ["demo_echo"], steps=2)
    hung = await start(deps, ["echo_slow"], hang=True)
    assert (await wait_for(deps, healthy, {"succeeded", "failed"})).status == "succeeded"
    job = await wait_for(deps, hung, {"failed", "succeeded"})
    run = await run_status(deps, hung, "echo_slow")
    assert job.status == "failed" and run.error_class == "Timeout"
    assert run.attempts == 2  # Timeout is retryable once (max_attempts = 2), then fails


async def test_ui003_needs_human_pauses_until_resume(deps: Deps) -> None:
    job_id = await start(deps, ["demo_echo"], ask_human=True)
    deadline = time.monotonic() + 10
    run = await run_status(deps, job_id, "demo_echo")
    while run.status != "needs_human" and time.monotonic() < deadline:
        await asyncio.sleep(0.1)
        run = await run_status(deps, job_id, "demo_echo")
    assert run.status == "needs_human"
    await resume_run(deps.db, deps.redis, run.id)
    job = await wait_for(deps, job_id, {"succeeded", "failed"})
    assert job.status == "succeeded"


async def test_nfr009_route_down_fails_closed(deps: Deps) -> None:
    job_id = await start(deps, ["echo_vpn"])
    await wait_for(deps, job_id, {"failed"})
    run = await run_status(deps, job_id, "echo_vpn")
    assert run.error_class == "SourceUnavailable" and run.error_message == "egress route vpn down"
    async with deps.db.session() as s:
        assert await s.scalar(select(func.count()).select_from(RunResult)) == 0


async def test_invalid_input_is_rejected_with_locations(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    with pytest.raises(JobRequestError) as exc_info:
        await create_job(
            deps.db,
            deps.redis,
            deps.enqueuer,
            deps.registry,
            case_id=case_id,
            adapters=["demo_echo"],
            input={"steps": 0},
        )
    locs = [e["loc"] for e in exc_info.value.errors]
    assert ["input", "message"] in locs and ["input", "steps"] in locs
    assert exc_info.value.status == 422


async def test_mv001_each_fans_out_one_run_per_adapter_per_item(deps: Deps) -> None:
    """A reverse video search is one job: every chosen frame by every engine (02 §6.2)."""
    case_id = await make_case(deps.db)
    job = await create_job(
        deps.db,
        deps.redis,
        deps.enqueuer,
        deps.registry,
        case_id=case_id,
        adapters=["demo_echo", "always_fails"],  # always_fails captures nothing, so no evidence races
        input={"delay_s": 0.01, "steps": 1},
        each=[{"message": "frame a"}, {"message": "frame b"}, {"message": "frame a"}],  # a repeat
        recipe="reverse_video_search",
    )
    done = await wait_for(deps, job.id, {"succeeded", "partial", "failed"})
    assert done.status == "partial"
    assert done.input["each"] == [{"message": "frame a"}, {"message": "frame b"}]
    pairs = sorted((r.adapter, r.input["message"]) for r in done.runs)
    assert pairs == [
        ("always_fails", "frame a"),
        ("always_fails", "frame b"),
        ("demo_echo", "frame a"),
        ("demo_echo", "frame b"),
    ]
    assert all(r.input["steps"] == 1 for r in done.runs)


async def test_each_errors_point_at_the_item_and_runs_are_capped(deps: Deps) -> None:
    case_id = await make_case(deps.db)

    async def create(**kw: Any) -> None:
        await create_job(
            deps.db, deps.redis, deps.enqueuer, deps.registry, case_id=case_id, adapters=["demo_echo"], **kw
        )

    with pytest.raises(JobRequestError) as exc_info:
        await create(input={"steps": 2}, each=[{"message": "ok"}, {"message": ""}])
    assert [e["loc"] for e in exc_info.value.errors] == [["each", 1, "message"]]
    with pytest.raises(JobRequestError, match="at most 100 adapter runs, not 101"):
        await create(input={}, each=[{"message": str(n)} for n in range(101)])
    async with deps.db.session() as s:
        assert await s.scalar(select(func.count()).select_from(Job)) == 0


async def test_adr0006_orphaned_runs_are_re_enqueued(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    paused = InlineEnqueuer()  # records, never runs
    paused.enqueue = _record_only(paused)  # type: ignore[method-assign]
    job = await create_job(
        deps.db,
        deps.redis,
        paused,
        deps.registry,
        case_id=case_id,
        adapters=["demo_echo"],
        input={"message": "x"},
    )
    assert await recover_orphans(deps, ["default"]) == 1
    done = await wait_for(deps, job.id, {"succeeded"})
    assert done.status == "succeeded"


def _record_only(enqueuer: InlineEnqueuer) -> Any:
    async def enqueue(run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None:
        enqueuer.calls.append((run_id, queue, attempt, defer_s))

    return enqueue


async def test_nfr012_run_records_adapter_tool_and_config_versions(deps: Deps) -> None:
    job_id = await start(deps, ["tool_backed"], steps=1)
    assert (await wait_for(deps, job_id, {"succeeded", "failed"})).status == "succeeded"
    run = await run_status(deps, job_id, "tool_backed")
    reg = deps.registry.get("tool_backed")
    assert reg is not None
    assert run.adapter_version == ToolBacked.meta.version
    assert run.tool_version == "faketool 1.2.3"
    assert run.config_hash == reg.config_hash and len(run.config_hash) == 64


async def test_nfr006_adapter_metrics_over_the_window(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    now = utcnow()
    job = Job(id=new_id(), case_id=case_id, input={})
    common = {"adapter": "demo_echo", "adapter_version": "1", "config_hash": "x" * 64, "input": {}}

    def run(status: str, ms: int, age: timedelta = timedelta(hours=1)) -> AdapterRun:
        end = now - age
        return AdapterRun(
            id=new_id(), job_id=job.id, status=status, queue="default",
            started_at=end - timedelta(milliseconds=ms), finished_at=end, **common,
        )  # fmt: skip

    async with deps.db.session() as s, s.begin():
        s.add(job)
        await s.flush()
        s.add_all(
            [
                *(run("succeeded", ms) for ms in (100, 200, 300, 400)),
                run("failed", 50),
                run("cancelled", 10),
                run("succeeded", 9000, age=timedelta(days=8)),  # outside the window
                AdapterRun(id=new_id(), job_id=job.id, status="running", queue="default", **common),
            ]
        )
    async with deps.db.session() as s:
        m = await _metrics(s, "demo_echo")
        empty = await _metrics(s, "echo_b")
    assert (m.runs, m.succeeded, m.failed) == (6, 4, 1)
    assert m.success_rate == pytest.approx(0.8)
    assert m.latency_p50_ms == 250 and m.latency_p95_ms == 385
    assert empty.runs == 0 and empty.success_rate is None and empty.latency_p50_ms is None
