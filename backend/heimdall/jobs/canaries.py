"""Live canary results per adapter, stored in core.setting (CORE-012, 08 §5).

`scripts/run_canaries.py` runs each adapter's live canary on the host and records the outcome with
`heimdall canaries record`. Each record keeps the latest outcome, when the canary last passed and
failed, and how many runs in a row have failed; two in a row raise an alert.
"""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, Field
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.core.models import Setting

ALERT_AFTER = 2  # consecutive failures (08 §5)
MESSAGE_MAX = 500

CanaryStatus = Literal["passed", "failed", "skipped"]


def canary_key(name: str) -> str:
    return f"canary:{name}"


class CanaryOutcome(BaseModel):
    """One adapter's result from one canary run."""

    adapter: str = Field(pattern=r"^[a-z0-9_]{1,80}$")
    status: CanaryStatus
    ran_at: datetime
    duration_ms: int = Field(ge=0)
    message: str | None = None  # the first failure, or why it was skipped


class CanaryState(BaseModel):
    """What the adapter health page shows. A skipped run (e.g. a missing key) changes nothing but
    `last_status` and `last_run_at`, so it neither clears nor extends a failure streak."""

    last_status: CanaryStatus
    last_run_at: datetime
    last_duration_ms: int
    last_pass_at: datetime | None = None
    last_failure_at: datetime | None = None
    consecutive_failures: int = 0
    message: str | None = None

    @property
    def alert(self) -> bool:
        return self.consecutive_failures >= ALERT_AFTER


async def canary_state(session: AsyncSession, name: str) -> CanaryState | None:
    row = await session.get(Setting, canary_key(name))
    return CanaryState.model_validate(row.value) if row else None


async def record_canary(session: AsyncSession, outcome: CanaryOutcome) -> CanaryState:
    previous = await canary_state(session, outcome.adapter)
    message = outcome.message[:MESSAGE_MAX] if outcome.message else None
    state = CanaryState(
        last_status=outcome.status,
        last_run_at=outcome.ran_at,
        last_duration_ms=outcome.duration_ms,
        last_pass_at=previous.last_pass_at if previous else None,
        last_failure_at=previous.last_failure_at if previous else None,
        consecutive_failures=previous.consecutive_failures if previous else 0,
        message=message,
    )
    if outcome.status == "passed":
        state.last_pass_at, state.consecutive_failures = outcome.ran_at, 0
    elif outcome.status == "failed":
        state.last_failure_at = outcome.ran_at
        state.consecutive_failures += 1
    value = state.model_dump(mode="json")
    row = await session.get(Setting, canary_key(outcome.adapter))
    if row is None:
        session.add(Setting(key=canary_key(outcome.adapter), value=value))
    else:
        row.value = value
    await session.flush()
    return state
