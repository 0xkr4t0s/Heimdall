"""Browser runs through the real runner (M1.4a): profile leases, persistent profiles, the challenge
hand-off with resume, recycling, and the browser's version on the run (UI-003, NFR-003/012).

Chromium runs headless here; the browser worker runs it headed in Xvfb.
"""

from __future__ import annotations

import asyncio
import json
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from pydantic import BaseModel
from redis.asyncio import Redis
from sqlalchemy import select

from heimdall.adapters.base import Adapter, AdapterMeta, RunContext, RunSummary
from heimdall.adapters.browser_kit import Selectors, capture_page, wait_for_ready
from heimdall.adapters.browser_warmup import ADAPTER as WARMUP
from heimdall.adapters.registry import Registry
from heimdall.adapters.testing import serve_fixtures
from heimdall.browser import liveview
from heimdall.browser.profiles import ProfilePool
from heimdall.browser.runtime import BrowserRuntime
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.errors import Blocked, SourceUnavailable
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.jobs import signals
from heimdall.jobs.models import AdapterRun, Job, RunResult
from heimdall.jobs.runner import Deps
from heimdall.jobs.service import JobRequestError, create_job, load_job
from tests.integration.helpers import InlineEnqueuer, make_case

FIXTURES = Path(__file__).parents[1] / "fixtures" / "browser"
SEL = Selectors.model_validate(
    {
        "version": 1,
        "verified_at": "2026-10-04",
        "consent": ['button:has-text("Accept all")'],
        "challenge": ["form#captcha"],
        "results": {"ready": "#results", "item": "a.result"},
    }
)


class PageInput(BaseModel):
    url: str
    remember: str | None = None  # stored in localStorage, to show the profile persists


class Hit(BaseModel):
    href: str
    remembered: str | None


class FixtureEngine(Adapter):
    """A minimal reverse-image-style browser adapter (04 §5.3) against the fixture pages."""

    meta = AdapterMeta(
        name="fixture_engine",
        version="1.0.0",
        kind="browser",
        title="Fixture engine",
        source_key="fixture",
        timeouts={"run_s": 60},  # pyright: ignore[reportArgumentType]
        egress={"default_route": "direct"},  # pyright: ignore[reportArgumentType]
    )
    Input = PageInput
    Result = Hit

    async def run(self, ctx: RunContext, inp: PageInput) -> RunSummary:
        page = ctx.browser.page
        await page.goto(inp.url)
        if await page.locator("#blocked").count():
            raise Blocked("access denied page")
        remembered = await page.evaluate("localStorage.getItem('remember')")
        if inp.remember:
            await page.evaluate(f"localStorage.setItem('remember', {json.dumps(inp.remember)})")
        await wait_for_ready(ctx, SEL, SEL.at("results.ready"), timeout_s=10)
        await capture_page(ctx)
        hrefs = await page.locator(SEL.at("results.item")).evaluate_all("els => els.map(e => e.href)")
        for href in hrefs:
            await ctx.result(Hit(href=href, remembered=remembered))
        return RunSummary(results=len(hrefs))


@pytest.fixture
def site(tmp_path: Path) -> Iterator[tuple[str, Path]]:
    """The fixture pages, served from a copy so a test can write state.json (the 'solved' flag)."""
    root = tmp_path / "site"
    root.mkdir()
    for page in FIXTURES.glob("*.html"):
        (root / page.name).write_text(page.read_text())
    with serve_fixtures(root) as base:
        yield base, root


@pytest.fixture
def browser_settings(settings: Settings, tmp_path: Path) -> Settings:
    settings.browser.profiles_dir = tmp_path / "profiles"
    settings.browser.headless = True
    # Chromium's sandbox needs unprivileged user namespaces, which GitHub's Ubuntu runners restrict
    # through AppArmor. The browser worker image runs it sandboxed (ADR-0012); these tests cover
    # the runtime around it.
    settings.browser.sandbox = False
    settings.browser.lease_wait_s = 1
    return settings


@pytest.fixture
async def deps(browser_settings: Settings, db: Database, redis: Redis) -> Deps:
    enqueuer = InlineEnqueuer()
    d = Deps(
        db,
        redis,
        FilesystemBlobStore(browser_settings.evidence_dir),
        Registry([FixtureEngine(), WARMUP], environ={}),
        browser_settings,
        enqueuer,
        BrowserRuntime(browser_settings, redis),
    )
    enqueuer.deps = d
    return d


async def run_page(deps: Deps, url: str, **inp: Any) -> str:
    return await start(deps, "fixture_engine", {"url": url, **inp})


async def start(deps: Deps, adapter: str, inp: dict[str, Any]) -> str:
    case_id = await make_case(deps.db)
    job = await create_job(
        deps.db, deps.redis, deps.enqueuer, deps.registry, case_id=case_id, adapters=[adapter], input=inp
    )
    return job.id


async def until_needs_human(deps: Deps, job_id: str) -> AdapterRun:
    deadline = time.monotonic() + 20
    while (run := await the_run(deps, job_id)).status != "needs_human":
        assert time.monotonic() < deadline, f"run never asked for a human: {run.status} {run.error_message}"
        await asyncio.sleep(0.1)
    return run


async def wait_job(deps: Deps, job_id: str, timeout: float = 30) -> Job:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        async with deps.db.session() as s:
            job = await load_job(s, job_id)
        assert job is not None
        if job.status in {"succeeded", "failed", "partial", "cancelled"}:
            return job
        await asyncio.sleep(0.1)
    raise AssertionError(f"job {job_id} did not finish")


async def the_run(deps: Deps, job_id: str) -> AdapterRun:
    async with deps.db.session() as s:
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == job_id))
    assert run is not None
    return run


def pool(deps: Deps) -> ProfilePool:
    assert deps.browsers is not None
    return deps.browsers.pool


async def test_browser_run_uses_a_leased_persistent_profile(deps: Deps, site: tuple[str, Path]) -> None:
    base, _ = site
    first = await run_page(deps, f"{base}/results.html", remember="from run 1")
    assert (await wait_job(deps, first)).status == "succeeded", (await the_run(deps, first)).error_message
    run = await the_run(deps, first)
    assert run.tool_version is not None and run.tool_version.startswith("chromium ")  # NFR-012
    profile = pool(deps).store.get("fixture", 0)
    assert profile.path.is_dir()
    assert await pool(deps).leased_by(profile) is None  # released
    assert (await pool(deps).stats(profile)).runs == 1

    second = await run_page(deps, f"{base}/results.html")
    assert (await wait_job(deps, second)).status == "succeeded"
    results = await _results(deps, second)
    assert [r["remembered"] for r in results] == ["from run 1", "from run 1"]  # same profile, kept state


async def test_ui003_challenge_pauses_for_the_operator_then_resumes(
    deps: Deps, site: tuple[str, Path]
) -> None:
    base, root = site
    job_id = await run_page(deps, f"{base}/challenge.html")
    run = await until_needs_human(deps, job_id)
    address = await liveview.lookup(deps.redis, run.id)  # the live view can find this run's browser
    assert address is not None and address.profile == "fixture/0"
    (root / "state.json").write_text('{"solved": true}')  # the operator solves it in the live view...
    await signals.request_resume(deps.redis, run.id)  # ...and clicks Resume
    assert (await wait_job(deps, job_id)).status == "succeeded"
    assert len(await _results(deps, job_id)) == 1
    assert await liveview.lookup(deps.redis, run.id) is None  # gone with the browser


async def test_blocked_recycles_the_profile(deps: Deps, site: tuple[str, Path]) -> None:
    base, _ = site
    profile = pool(deps).store.get("fixture", 0)
    job_id = await run_page(deps, f"{base}/blocked.html")
    job = await wait_job(deps, job_id)
    assert job.status == "failed" and (await the_run(deps, job_id)).error_class == "Blocked"
    archive = deps.settings.browser.profiles_dir / ".archive"
    assert [p.name.startswith("fixture-0-") for p in archive.iterdir()] == [True]
    assert profile.path.is_dir() and (await pool(deps).stats(profile)).runs == 0


async def test_failures_in_a_row_recycle_the_profile(deps: Deps, site: tuple[str, Path]) -> None:
    base, _ = site
    deps.settings.browser.recycle_after_failures = 2
    for _ in range(2):
        job_id = await run_page(deps, f"{base}/blank.html")  # no results: Timeout
        assert (await wait_job(deps, job_id)).status == "failed"
    archive = deps.settings.browser.profiles_dir / ".archive"
    assert len(list(archive.iterdir())) == 1


async def test_a_profile_is_never_leased_twice(deps: Deps) -> None:
    p = pool(deps)
    first = await p.lease("fixture", min_profiles=1, holder="run-a", ttl_s=60)
    with pytest.raises(SourceUnavailable):
        await p.lease("fixture", min_profiles=1, holder="run-b", ttl_s=60)
    await p.release(first, "run-b")  # someone else's release is ignored
    assert await p.leased_by(first) == "run-a"
    await p.release(first, "run-a")
    assert (await p.lease("fixture", min_profiles=1, holder="run-b", ttl_s=60)) == first


async def test_browser_adapters_fail_outside_the_browser_worker(deps: Deps, site: tuple[str, Path]) -> None:
    base, _ = site
    deps.browsers = None
    job_id = await run_page(deps, f"{base}/results.html")
    assert (await wait_job(deps, job_id)).status == "failed"
    assert (await the_run(deps, job_id)).error_class == "NotConfigured"


async def _results(deps: Deps, job_id: str) -> list[dict[str, Any]]:
    run = await the_run(deps, job_id)
    async with deps.db.session() as s:
        rows = (
            await s.scalars(select(RunResult).where(RunResult.run_id == run.id).order_by(RunResult.id))
        ).all()
    return [r.payload for r in rows]


async def test_warmup_borrows_the_target_adapters_profile_and_route(
    deps: Deps, site: tuple[str, Path]
) -> None:
    base, _ = site
    job_id = await start(
        deps, "browser_warmup", {"adapter": "fixture_engine", "start_url": f"{base}/consent.html"}
    )
    run = await until_needs_human(deps, job_id)
    assert run.egress_route == "direct"  # fixture_engine's route, not the warm-up's own default
    target_profile = pool(deps).store.get("fixture", 0)
    assert await pool(deps).leased_by(target_profile) == run.id
    await signals.request_resume(deps.redis, run.id)
    assert (await wait_job(deps, job_id)).status == "succeeded"
    assert [r["profile"] for r in await _results(deps, job_id)] == ["fixture/0"]


async def test_warmup_of_a_non_browser_adapter_is_rejected(deps: Deps) -> None:
    with pytest.raises(JobRequestError, match="input rejected"):
        await start(deps, "browser_warmup", {"adapter": "no_such_adapter"})
