"""The AI spend ledger and caps through the API, the job runner and `ctx.llm` (08 §3 AI; AI-011).
The model is a scripted FakeProvider: no network."""

from __future__ import annotations

import asyncio
import json
from typing import Any

import pytest
from pydantic import BaseModel, ValidationError
from sqlalchemy import select

from heimdall.adapters.base import RunContext, RunSummary
from heimdall.adapters.demo_geolocate.adapter import DemoGeolocate, RoundInput
from heimdall.adapters.demo_geolocate.script import RoundScript
from heimdall.ai import ledger
from heimdall.ai.ledger import AiUsage, Call, SpendCapReached, SpendLimits, TokenPrice
from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.testing import FakeProvider, fixed_providers
from heimdall.ai.types import ModelRefused, Structured, Usage, with_usage
from heimdall.core.config import AiSettings
from heimdall.core.db import Database
from heimdall.core.errors import SourceUnavailable
from heimdall.core.ratelimit import RateLimit, RateLimiter
from heimdall.jobs.llm import WorkerLlm
from heimdall.jobs.models import AdapterRun
from tests.integration.helpers import make_case
from tests.integration.test_ai_summary import api, model, routes, run_job, seed  # noqa: F401  (fixtures)
from tests.integration.test_api import Api
from tests.integration.test_geoint_agent import World, make_world  # noqa: F401  (fixture)
from tests.integration.test_jobs import wait_for

SUMMARY = json.dumps({"sections": [], "open_questions": []})
SUGGEST = json.dumps(
    {"suggestions": [{"option": "P1", "why": "The site may name directors.", "facts": ["N1"]}]}
)
PROMPT = RenderedPrompt(id="case_summary.v1", system="s" * 30, user="u" * 270)  # about 100 tokens


class Out(BaseModel):
    ok: bool


@pytest.fixture
def one_prompt(monkeypatch: pytest.MonkeyPatch) -> None:
    """`ctx.llm.structured("any", Out)` sends PROMPT, whatever the prompt files say."""
    monkeypatch.setattr("heimdall.jobs.llm.prompts.load", lambda name, version=None: name)
    monkeypatch.setattr("heimdall.jobs.llm.prompts.render", lambda loaded, **values: PROMPT)


def worker(db: Database, redis: object, case_id: str, provider: FakeProvider, ai: AiSettings) -> WorkerLlm:
    return WorkerLlm(
        db=db,
        case_id=case_id,
        rate=RateLimiter(redis, "test-ai", RateLimit(rate=100, per_seconds=1, burst=100)),  # type: ignore[arg-type]
        providers=fixed_providers(hosted=provider),
        adapter="ai_summary",
        settings=ai,
    )


async def rows(db: Database) -> list[AiUsage]:
    async with db.session() as s:
        return list(await s.scalars(select(AiUsage).order_by(AiUsage.id)))


def call(case_id: str, *, hosted: bool = True, model: str = "claude-test") -> Call:  # noqa: F811
    return Call(
        case_id=case_id,
        job_id=None,
        run_id=None,
        adapter="ai_summary",
        provider="anthropic" if hosted else "ollama",
        model=model,
        hosted=hosted,
    )


async def test_ai011_usage_is_recorded_for_extract_summary_and_suggest(
    api: Api,  # noqa: F811
    db: Database,
    model: FakeProvider,  # noqa: F811
) -> None:
    model.usage = Usage(input_tokens=1000, output_tokens=200)
    case_id = await make_case(db)
    await seed(api, model, case_id)  # one ai_extract run
    model.replies += [SUMMARY, SUGGEST]
    summary_job = await run_job(api, f"/api/cases/{case_id}/ai/summary")
    await run_job(api, f"/api/cases/{case_id}/ai/suggestions")

    recorded = await rows(db)
    assert [(r.adapter, r.prompt) for r in recorded] == [
        ("ai_extract", "extract_entities.v1"),
        ("ai_summary", "case_summary.v1"),
        ("ai_suggest", "suggest_pivots.v1"),
    ]
    for r in recorded:
        assert (r.case_id, r.provider, r.model, r.hosted, r.pending) == (
            case_id,
            "anthropic",
            "claude-test",
            True,
            False,
        )
        assert (r.input_tokens, r.output_tokens, r.cost_micros) == (1000, 200, None)
    async with db.session() as s:
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == summary_job))
        assert run is not None and (recorded[1].job_id, recorded[1].run_id) == (summary_job, run.id)
        # What an investigation's budget reads: the ledger, by job.
        assert (await ledger.totals(s, job_ids=[summary_job])).hosted_tokens == 1200

    body = (await api.client.get(f"/api/cases/{case_id}/ai/usage")).json()
    assert body["case"]["calls"] == 3 and body["case"]["hosted_tokens"] == 3600
    assert body["case"]["unpriced_calls"] == 3 and body["case"]["cost_usd"] == 0
    assert body["day"]["hosted_tokens"] == 3600 and body["blocked"] is None
    assert body["limits_source"] == "environment" and body["limits"]["case_tokens"] is None
    assert (await api.client.get("/api/cases/nope/ai/usage")).status_code == 404


async def test_ai011_a_run_that_would_cross_the_case_cap_fails_before_the_provider_is_called(
    api: Api,  # noqa: F811
    db: Database,
    model: FakeProvider,  # noqa: F811
) -> None:
    model.usage = Usage(input_tokens=1000, output_tokens=200)
    case_id = await make_case(db)
    await seed(api, model, case_id)  # 1,200 tokens
    r = await api.put("/api/ai/spend-limits", json={"case_tokens": 1500})
    assert r.status_code == 200, r.text
    assert r.json()["limits_source"] == "settings" and r.json()["limits"]["case_tokens"] == 1500

    asked = len(model.prompts)
    model.replies.append(SUMMARY)
    r = await api.post(f"/api/cases/{case_id}/ai/summary", json={})
    job = await wait_for(api.deps, r.json()["job_id"], {"succeeded", "failed", "partial"})  # type: ignore[attr-defined]
    assert job.status == "failed"
    assert len(model.prompts) == asked  # nothing was sent
    (run,) = job.runs
    assert run.error_class == "SpendCapReached" and run.attempts == 1  # not retried
    message = run.error_message or ""
    assert "token cap for this case" in message and "1,200 of 1,500" in message
    assert len(await rows(db)) == 1  # the refused call left no row

    # Another case has its own allowance, and the first one works again once the cap is raised.
    model.replies.clear()
    other = await make_case(db, "Other")
    await seed(api, model, other)
    model.replies.append(SUMMARY)
    assert (await api.put("/api/ai/spend-limits", json={"case_tokens": 100_000})).status_code == 200
    await run_job(api, f"/api/cases/{case_id}/ai/summary")
    assert model.replies == []


async def test_ai011_day_cap_in_dollars_counts_every_case(
    api: Api,  # noqa: F811
    db: Database,
    model: FakeProvider,  # noqa: F811
) -> None:
    model.usage = Usage(input_tokens=100_000, output_tokens=10_000)
    # A dollar cap can't be saved without a price for the hosted model: it would refuse everything.
    r = await api.put("/api/ai/spend-limits", json={"day_usd": 2.0})
    assert r.status_code == 422 and "price" in r.json()["detail"]
    limits = {"day_usd": 2.0, "prices": {"claude-test": {"input": 5, "output": 25}}}
    # The hosted model of this deployment is the default; price it too so the cap can be saved.
    limits["prices"][AiSettings().model] = {"input": 5, "output": 25}  # type: ignore[index]
    assert (await api.put("/api/ai/spend-limits", json=limits)).status_code == 200

    first = await make_case(db, "First")
    await seed(api, model, first)  # one extraction: $0.50 in, $0.25 out
    (row,) = await rows(db)
    assert row.cost_micros == 750_000
    usage = (await api.client.get("/api/ai/usage")).json()
    assert usage["day"]["cost_usd"] == pytest.approx(0.75) and usage["blocked"] is None
    assert usage["hosted_model_priced"] is True

    second = await make_case(db, "Second")
    await seed(api, model, second)  # $1.50 today
    model.replies.append(SUMMARY)
    await run_job(api, f"/api/cases/{second}/ai/summary")  # $2.25: over, but only known afterwards
    r = await api.post(f"/api/cases/{first}/ai/summary", json={})
    job = await wait_for(api.deps, r.json()["job_id"], {"succeeded", "failed", "partial"})  # type: ignore[attr-defined]
    assert job.status == "failed" and job.runs[0].error_class == "SpendCapReached"
    assert "$2.25 of $2.00" in (job.runs[0].error_message or "")
    usage = (await api.client.get(f"/api/cases/{first}/ai/usage")).json()
    assert "spend cap for today" in usage["blocked"] and usage["case"]["cost_usd"] == pytest.approx(0.75)

    # Forgetting the saved limits goes back to the environment's: no cap.
    assert (await api.delete("/api/ai/spend-limits")).status_code == 204
    assert (await api.client.get("/api/ai/usage")).json()["limits_source"] == "environment"
    model.replies.append(SUMMARY)
    await run_job(api, f"/api/cases/{first}/ai/summary")


async def test_ai011_caps_hold_across_a_worker_restart(db: Database, redis: object, one_prompt: None) -> None:
    """Nothing is kept in memory: a new `WorkerLlm` (a restarted worker) sees what the old one spent,
    including a call that was in flight when the worker died."""
    case_id = await make_case(db)
    ai = AiSettings(cap_case_tokens=2500)
    before = FakeProvider(replies=['{"ok": true}'], usage=Usage(input_tokens=1000, output_tokens=200))
    reply = await worker(db, redis, case_id, before, ai).structured("any", Out)
    assert (reply.input_tokens, reply.output_tokens) == (1000, 200)
    # The worker dies mid-call: its reservation was committed before the provider was called.
    async with db.session() as s, s.begin():
        await ledger.reserve(s, ai, call(case_id), RenderedPrompt(id="p.v1", system="", user="u" * 3000))
    used = await rows(db)
    assert [(r.pending, r.input_tokens + r.output_tokens) for r in used] == [(False, 1200), (True, 1000)]

    # 2,200 used; the next prompt is about 100 tokens, so three more calls of 100 fit and no fourth.
    after = FakeProvider(replies=['{"ok": true}'] * 4, usage=Usage(input_tokens=90, output_tokens=10))
    restarted = worker(db, redis, case_id, after, ai)
    for _ in range(3):
        await restarted.structured("any", Out)
    with pytest.raises(SpendCapReached, match="2,500 of 2,500"):
        await restarted.structured("any", Out)
    assert len(after.prompts) == 3


async def test_ai011_ledger_rules(db: Database) -> None:
    case_id = await make_case(db)
    ai = AiSettings(
        cap_case_tokens=1000,
        prices={"claude-test": {"input": 10, "output": 50}},  # type: ignore[dict-item]
    )

    async def reserve(c: Call, prompt: RenderedPrompt = PROMPT) -> int:
        async with db.session() as s, s.begin():
            return await ledger.reserve(s, ai, c, prompt)

    # A local model is recorded and never refused, and costs nothing.
    for _ in range(3):
        row_id = await reserve(
            call(case_id, hosted=False, model="llama"), RenderedPrompt("p.v1", "", "u" * 3000)
        )
        async with db.session() as s, s.begin():
            await ledger.settle(s, ai, row_id, usage=Usage(input_tokens=900, output_tokens=100))
    async with db.session() as s:
        t = await ledger.totals(s, case_id=case_id)
    assert (t.local_tokens, t.hosted_tokens, t.cost_micros, t.unpriced_calls) == (3000, 0, 0, 0)

    # A fallback model that answered is priced by its own id, else as the model that was asked.
    row_id = await reserve(call(case_id))
    async with db.session() as s, s.begin():
        await ledger.settle(
            s, ai, row_id, model="claude-other", usage=Usage(input_tokens=100, output_tokens=10)
        )
    last = (await rows(db))[-1]
    assert (last.model, last.cost_micros, last.pending) == ("claude-other", 1500, False)

    # A call that never reached the model is taken back out; a settled row can't be released.
    row_id = await reserve(call(case_id))
    async with db.session() as s, s.begin():
        await ledger.release(s, row_id)
        await ledger.release(s, last.id)
    assert [r.id for r in await rows(db)][-1] == last.id

    # Parallel runs can't each slip under the cap: 110 used, 100 a call, cap 1,000 → 8 more fit.
    results = await asyncio.gather(*(reserve(call(case_id)) for _ in range(12)), return_exceptions=True)
    assert sum(isinstance(r, SpendCapReached) for r in results) == 4
    assert sum(isinstance(r, int) for r in results) == 8


class Failing(FakeProvider):
    error: Exception | None = None

    async def structured[T: BaseModel](
        self, prompt: RenderedPrompt, schema: type[T], *, max_tokens: int | None = None
    ) -> Structured[T]:
        assert self.error is not None
        raise self.error


async def test_ai011_failed_calls(db: Database, redis: object, one_prompt: None) -> None:
    """A reply that was refused was paid for and stays; a call that never arrived is taken out."""
    case_id = await make_case(db)
    provider = Failing()
    llm = worker(db, redis, case_id, provider, AiSettings())
    provider.error = SourceUnavailable("Claude API unreachable")
    with pytest.raises(SourceUnavailable):
        await llm.structured("any", Out)
    assert await rows(db) == []
    provider.error = with_usage(ModelRefused("declined"), Usage(input_tokens=700, output_tokens=5))
    with pytest.raises(ModelRefused):
        await llm.structured("any", Out)
    (row,) = await rows(db)
    assert (row.input_tokens, row.output_tokens, row.pending) == (700, 5, False)


def test_limits_and_prices() -> None:
    limits = SpendLimits(
        prices={"claude-opus-5-5": TokenPrice(input=5, output=25), "claude": TokenPrice(input=1, output=1)}
    )
    assert limits.price_for("claude-opus-5-5-20260301") == TokenPrice(input=5, output=25)  # longest prefix
    assert limits.price_for("claude-haiku") == TokenPrice(input=1, output=1)
    assert limits.price_for("llama3.1:8b") is None and not limits.capped
    assert TokenPrice(input=5, output=25).micros(1_000_000, 100_000) == 7_500_000
    with pytest.raises(ValidationError):
        SpendLimits(case_tokens=-1)


class ThinkingAgent(DemoGeolocate):
    """The scripted agent, but each round asks the model once first, as `ai_geolocate` will."""

    async def run(self, ctx: RunContext, inp: RoundInput) -> RunSummary:
        await ctx.llm.structured("any", Out)
        return await super().run(ctx, inp)


async def test_ai011_the_investigation_budget_reads_the_ledger(
    make_world: Any,  # noqa: F811
    one_prompt: None,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The runtime counts an investigation's tokens from the ledger rows of its jobs, and a round's
    own report of the same calls isn't added on top."""
    monkeypatch.setattr("tests.integration.test_geoint_agent.DemoGeolocate", ThinkingAgent)
    script = [RoundScript(input_tokens=999), RoundScript(input_tokens=999), RoundScript()]
    w: World = await make_world(script)
    thinker = FakeProvider(replies=['{"ok": true}'] * 3, usage=Usage(input_tokens=1500, output_tokens=100))
    w.deps.providers = fixed_providers(hosted=thinker)
    _cid, _sha, inv = await w.open(max_input_tokens=2500)
    await w.act(inv, "run")
    state = await w.settle(inv, "budget.input_tokens")
    assert await w.rounds(inv) == [1, 2]  # the second started under the limit, the third did not
    assert len(thinker.prompts) == 2
    used = state["investigation"]["used"]
    assert (used["input_tokens"], used["output_tokens"]) == (3000, 200)
    box = (await w.api.client.get(f"/api/geoint/investigations/{inv}/tools")).json()
    assert box["input_tokens_left"] == 0
    recorded = await rows(db=w.db)
    assert {r.job_id for r in recorded} == {j.id for j in await w.jobs(inv) if j.recipe == "geolocate_round"}
