"""The AI spend ledger and its caps (AI-011).

Every call `ctx.llm` makes to a provider is a row of `core.ai_usage`: who asked (case, job, run,
adapter), which model answered, and the tokens it counted. The row is written *before* the provider
is called, holding an estimate of the prompt, and settled with the provider's own numbers after. So
a call that was in flight when a worker died still counts, and the caps hold across restarts: they
are sums over this table, never a counter in memory.

Caps are per case (all time) and per UTC day (all cases). They count hosted calls only: a local model
costs nothing, so its tokens are recorded and shown but never refused. A cap is in tokens (input plus
output) or in US dollars; dollars need a price for the model (`prices`, USD per million tokens),
and a dollar cap with no price for the case's model refuses the call rather than letting it through
uncounted. Checking and reserving happen under one advisory lock, so parallel runs can't each slip
under the same cap.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field
from sqlalchemy import (
    BigInteger,
    ForeignKey,
    Identity,
    Index,
    Integer,
    ScalarSelect,
    String,
    delete,
    func,
    select,
    text,
)
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import Mapped, mapped_column

from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.types import Usage
from heimdall.core.config import AiSettings
from heimdall.core.db import Base, created_at_col
from heimdall.core.errors import AdapterError
from heimdall.core.models import Setting
from heimdall.core.timeutil import utcnow

SETTING_KEY = "ai.spend"
_LOCK_KEY = 0x41495350  # "AISP": one ledger, one lock for check-and-reserve
CHARS_PER_TOKEN = 3  # cautious, as the Ollama provider counts: English runs nearer 4
PIXELS_PER_IMAGE_TOKEN = 750  # Claude's rule of thumb for an image: width x height / 750
MICROS = 1_000_000


class SpendCapReached(AdapterError):
    """A spend cap (AI-011) would be crossed; the provider was not called. Not retried."""


class AiUsage(Base):
    __tablename__ = "ai_usage"
    __table_args__ = (
        # The day cap sums hosted rows since midnight UTC.
        Index("ix_ai_usage_ts_hosted", "ts", postgresql_where=text("hosted")),
        {"schema": "core"},
    )

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    ts: Mapped[datetime] = created_at_col()
    # SET NULL, not CASCADE: what was spent stays spent when its case or job is gone.
    case_id: Mapped[str | None] = mapped_column(ForeignKey("core.case.id", ondelete="SET NULL"), index=True)
    job_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.job.id", ondelete="SET NULL"), index=True)
    run_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.adapter_run.id", ondelete="SET NULL"))
    adapter: Mapped[str] = mapped_column(String(80))
    provider: Mapped[str] = mapped_column(String(20))
    model: Mapped[str] = mapped_column(String(120))  # the model that answered, once settled
    prompt: Mapped[str] = mapped_column(String(120))  # prompt id with version
    hosted: Mapped[bool]
    images: Mapped[int] = mapped_column(Integer, default=0, server_default="0")
    # The provider counts a picture's tokens inside its input tokens; this is our own estimate of
    # that share, kept so the cost of vision is visible.
    image_tokens: Mapped[int] = mapped_column(BigInteger, default=0, server_default="0")
    input_tokens: Mapped[int] = mapped_column(BigInteger, default=0, server_default="0")
    output_tokens: Mapped[int] = mapped_column(BigInteger, default=0, server_default="0")
    cost_micros: Mapped[int | None] = mapped_column(BigInteger)  # USD x 1e6; null = no price known
    # True from the reservation until the provider's numbers are in: the tokens are an estimate.
    pending: Mapped[bool] = mapped_column(default=True, server_default="true")


class TokenPrice(BaseModel):
    """USD per million tokens."""

    model_config = ConfigDict(extra="forbid")
    input: float = Field(ge=0, le=100_000)
    output: float = Field(ge=0, le=100_000)

    def micros(self, input_tokens: int, output_tokens: int) -> int:
        # USD per million tokens x tokens is micro-dollars.
        return round(input_tokens * self.input + output_tokens * self.output)


class SpendLimits(BaseModel):
    """The caps and the price table. None = no cap."""

    model_config = ConfigDict(extra="forbid")
    case_tokens: int | None = Field(default=None, ge=0, le=10**13)
    day_tokens: int | None = Field(default=None, ge=0, le=10**13)
    case_usd: float | None = Field(default=None, ge=0, le=10**7)
    day_usd: float | None = Field(default=None, ge=0, le=10**7)
    prices: dict[str, TokenPrice] = Field(default_factory=dict[str, TokenPrice], max_length=50)

    @property
    def capped(self) -> bool:
        return any(v is not None for v in (self.case_tokens, self.day_tokens, self.case_usd, self.day_usd))

    def price_for(self, model: str) -> TokenPrice | None:
        """The model's price: its exact id, else the longest listed id it starts with (so
        `claude-opus-5-5` prices `claude-opus-5-5-20260301`)."""
        if model in self.prices:
            return self.prices[model]
        fits = [name for name in self.prices if name and model.startswith(name)]
        return self.prices[max(fits, key=len)] if fits else None


LimitsSource = Literal["settings", "environment"]


def env_limits(ai: AiSettings) -> SpendLimits:
    return SpendLimits(
        case_tokens=ai.cap_case_tokens,
        day_tokens=ai.cap_day_tokens,
        case_usd=ai.cap_case_usd,
        day_usd=ai.cap_day_usd,
        prices={name: TokenPrice(input=p.input, output=p.output) for name, p in ai.prices.items()},
    )


async def load_limits(session: AsyncSession, ai: AiSettings) -> tuple[SpendLimits, LimitsSource]:
    """The limits saved in Settings, whole; without any, the environment's (HEIMDALL_AI__CAP_*)."""
    row = await session.get(Setting, SETTING_KEY)
    if row is None:
        return env_limits(ai), "environment"
    return SpendLimits.model_validate(row.value), "settings"


async def save_limits(session: AsyncSession, limits: SpendLimits) -> None:
    value = limits.model_dump(mode="json")
    row = await session.get(Setting, SETTING_KEY)
    if row is None:
        session.add(Setting(key=SETTING_KEY, value=value))
    else:
        row.value = value
    await session.flush()


async def clear_limits(session: AsyncSession) -> bool:
    row = await session.get(Setting, SETTING_KEY)
    if row is None:
        return False
    await session.delete(row)
    await session.flush()
    return True


@dataclass(frozen=True)
class Totals:
    calls: int = 0
    input_tokens: int = 0
    output_tokens: int = 0
    images: int = 0
    image_tokens: int = 0
    hosted_tokens: int = 0  # input + output of hosted calls: what the token caps count
    local_tokens: int = 0
    cost_micros: int = 0
    unpriced_calls: int = 0  # hosted calls with no price known, missing from the cost
    pending_calls: int = 0  # in flight, or cut off by a worker that died: counted at their estimate

    @property
    def cost_usd(self) -> float:
        return self.cost_micros / MICROS


def day_start(now: datetime | None = None) -> datetime:
    """Midnight UTC: the day cap's window."""
    return (now or utcnow()).replace(hour=0, minute=0, second=0, microsecond=0)


async def totals(
    session: AsyncSession,
    *,
    case_id: str | None = None,
    since: datetime | None = None,
    job_ids: Sequence[str] | ScalarSelect[str] | None = None,
) -> Totals:
    """What the ledger holds for a case, since a time, or for some jobs (a list of ids or a
    subquery of them: the agent runtime reads an investigation's token budget this way)."""
    u = AiUsage
    tokens = u.input_tokens + u.output_tokens
    stmt = select(
        func.count(),
        func.coalesce(func.sum(u.input_tokens), 0),
        func.coalesce(func.sum(u.output_tokens), 0),
        func.coalesce(func.sum(u.images), 0),
        func.coalesce(func.sum(u.image_tokens), 0),
        func.coalesce(func.sum(tokens).filter(u.hosted), 0),
        func.coalesce(func.sum(tokens).filter(~u.hosted), 0),
        func.coalesce(func.sum(u.cost_micros), 0),
        func.count().filter(u.hosted, u.cost_micros.is_(None)),
        func.count().filter(u.pending),
    )
    if case_id is not None:
        stmt = stmt.where(u.case_id == case_id)
    if since is not None:
        stmt = stmt.where(u.ts >= since)
    if job_ids is not None:
        stmt = stmt.where(u.job_id.in_(list(job_ids) if isinstance(job_ids, Sequence) else job_ids))
    row = (await session.execute(stmt)).one()
    return Totals(*(int(v) for v in row))


def estimate_input_tokens(prompt: RenderedPrompt) -> tuple[int, int]:
    """(prompt tokens, of which images), before the provider has counted them."""
    image_tokens = sum(-(-(i.width * i.height) // PIXELS_PER_IMAGE_TOKEN) for i in prompt.images)
    chars = len(prompt.system) + len(prompt.user) + sum(len(i.label) for i in prompt.images)
    return -(-chars // CHARS_PER_TOKEN) + image_tokens, image_tokens


def _usd(micros: int) -> str:
    return f"${micros / MICROS:,.2f}"


def refusal(
    limits: SpendLimits,
    *,
    case: Totals,
    day: Totals,
    model: str,
    input_tokens: int = 0,
) -> str | None:
    """Why a hosted call of about `input_tokens` to `model` would be refused now, or None."""
    if not limits.capped:
        return None
    checks = (
        ("this case", limits.case_tokens, limits.case_usd, case),
        ("today (UTC)", limits.day_tokens, limits.day_usd, day),
    )
    price = limits.price_for(model)
    for scope, cap_tokens, cap_usd, used in checks:
        if cap_tokens is not None and used.hosted_tokens + input_tokens > cap_tokens:
            return (
                f"the AI token cap for {scope} is reached: {used.hosted_tokens:,} of {cap_tokens:,} tokens "
                f"used, and this call needs about {input_tokens:,} more; raise the cap in Settings"
            )
        if cap_usd is not None:
            if price is None:
                return (
                    f"a dollar cap is set but there is no price for {model}; add its price in Settings, "
                    "or remove the dollar cap"
                )
            cap_micros = round(cap_usd * MICROS)
            if used.cost_micros + price.micros(input_tokens, 0) > cap_micros:
                return (
                    f"the AI spend cap for {scope} is reached: {_usd(used.cost_micros)} of "
                    f"{_usd(cap_micros)} used; raise the cap in Settings"
                )
    return None


@dataclass(frozen=True)
class Call:
    """Who is asking, for the ledger row."""

    case_id: str
    job_id: str | None
    run_id: str | None
    adapter: str
    provider: str
    model: str
    hosted: bool


async def reserve(session: AsyncSession, ai: AiSettings, call: Call, prompt: RenderedPrompt) -> int:
    """Check the caps and write the call's row with an estimate of its prompt, in one step. Raises
    `SpendCapReached` when a hosted call would cross a cap. The caller commits before it calls the
    provider, so the reservation outlives the worker."""
    limits, _ = await load_limits(session, ai)
    input_tokens, image_tokens = estimate_input_tokens(prompt)
    price = limits.price_for(call.model) if call.hosted else None
    if call.hosted and limits.capped:
        await session.execute(text("SELECT pg_advisory_xact_lock(:k)"), {"k": _LOCK_KEY})
        why = refusal(
            limits,
            case=await totals(session, case_id=call.case_id),
            day=await totals(session, since=day_start()),
            model=call.model,
            input_tokens=input_tokens,
        )
        if why is not None:
            raise SpendCapReached(why)
    row = AiUsage(
        case_id=call.case_id,
        job_id=call.job_id,
        run_id=call.run_id,
        adapter=call.adapter,
        provider=call.provider,
        model=call.model,
        prompt=prompt.id,
        hosted=call.hosted,
        images=len(prompt.images),
        image_tokens=image_tokens,
        input_tokens=input_tokens,
        output_tokens=0,
        cost_micros=price.micros(input_tokens, 0) if price else None,
        pending=True,
    )
    session.add(row)
    await session.flush()
    return row.id


async def settle(
    session: AsyncSession,
    ai: AiSettings,
    row_id: int,
    *,
    model: str | None = None,
    usage: Usage | None = None,
) -> None:
    """Replace the estimate with what the provider counted. Without `usage` (the provider answered
    but gave no numbers) the estimate stands. The price is the answering model's, else the price of
    the model that was asked."""
    row = await session.get(AiUsage, row_id)
    if row is None:
        return
    asked = row.model
    if model:
        row.model = model[:120]
    if usage is not None:
        if usage.input_tokens is not None:
            row.input_tokens = usage.input_tokens
            row.image_tokens = min(row.image_tokens, usage.input_tokens)
        if usage.output_tokens is not None:
            row.output_tokens = usage.output_tokens
    if row.hosted:
        limits, _ = await load_limits(session, ai)
        price = limits.price_for(row.model) or limits.price_for(asked)
        row.cost_micros = price.micros(row.input_tokens, row.output_tokens) if price else None
    row.pending = False
    await session.flush()


async def release(session: AsyncSession, row_id: int) -> None:
    """Drop a reservation whose call never reached the model (route down, timeout, bad key)."""
    await session.execute(delete(AiUsage).where(AiUsage.id == row_id, AiUsage.pending))


def as_dict(t: Totals) -> dict[str, Any]:
    return {
        "calls": t.calls,
        "input_tokens": t.input_tokens,
        "output_tokens": t.output_tokens,
        "images": t.images,
        "image_tokens": t.image_tokens,
        "hosted_tokens": t.hosted_tokens,
        "local_tokens": t.local_tokens,
        "cost_usd": t.cost_usd,
        "unpriced_calls": t.unpriced_calls,
        "pending_calls": t.pending_calls,
    }
