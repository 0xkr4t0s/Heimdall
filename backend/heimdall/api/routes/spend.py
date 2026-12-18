"""AI spend (AI-011): what the ledger holds against the caps, for Settings and the case's AI card,
and the caps and price table themselves."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from fastapi import APIRouter, Response
from pydantic import BaseModel, Field
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.ai import ledger
from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.api.state import AppState
from heimdall.audit.service import append as audit
from heimdall.cases.models import Case

router = APIRouter(tags=["ai"], dependencies=[RequireOperator])


class UsageTotals(BaseModel):
    calls: int
    input_tokens: int
    output_tokens: int
    images: int
    image_tokens: int = Field(description="Our estimate of the pictures' share of the input tokens")
    hosted_tokens: int = Field(description="Input plus output of Claude API calls: what the token caps count")
    local_tokens: int = Field(description="Input plus output of local-model calls: recorded, never capped")
    cost_usd: float = Field(description="By the price table at the time of each call; 0 without prices")
    unpriced_calls: int = Field(description="Claude API calls with no price known, missing from cost_usd")
    pending_calls: int = Field(description="In flight or cut off: counted at the estimate of their prompt")


class AiUsageOut(BaseModel):
    limits: ledger.SpendLimits
    limits_source: Literal["settings", "environment"] = Field(
        description="Saved in Settings (wins whole), or the HEIMDALL_AI__CAP_* defaults"
    )
    hosted_model: str
    hosted_model_priced: bool
    day: UsageTotals = Field(description="All cases since day_started_at")
    day_started_at: datetime = Field(description="Midnight UTC: when the day caps last reset")
    blocked: str | None = Field(description="Why the next Claude API call would be refused, if it would be")


class CaseAiUsageOut(AiUsageOut):
    case: UsageTotals = Field(description="This case, all time")


async def _usage(
    state: AppState, s: AsyncSession, case_id: str | None = None
) -> tuple[AiUsageOut, ledger.Totals]:
    ai = state.settings.ai
    limits, source = await ledger.load_limits(s, ai)
    since = ledger.day_start()
    day = await ledger.totals(s, since=since)
    case = await ledger.totals(s, case_id=case_id) if case_id is not None else ledger.Totals()
    out = AiUsageOut(
        limits=limits,
        limits_source=source,
        hosted_model=ai.model,
        hosted_model_priced=limits.price_for(ai.model) is not None,
        day=UsageTotals(**ledger.as_dict(day)),
        day_started_at=since,
        blocked=ledger.refusal(limits, case=case, day=day, model=ai.model),
    )
    return out, case


@router.get("/ai/usage", response_model=AiUsageOut)
async def get_ai_usage(state: State, s: DbSession) -> AiUsageOut:
    """Today's AI use across all cases against the day caps, with the caps and the price table."""
    return (await _usage(state, s))[0]


@router.put("/ai/spend-limits", response_model=AiUsageOut)
async def set_spend_limits(body: ledger.SpendLimits, state: State, s: DbSession) -> AiUsageOut:
    """Save the caps (per case and per UTC day, in tokens or US dollars; null = no cap) and the price
    table (USD per million tokens by model id). They replace the environment's defaults whole and
    apply from the next AI call, running jobs included. 422 for a dollar cap with no price for the
    hosted model, which would refuse every call."""
    model = state.settings.ai.model
    if (body.case_usd is not None or body.day_usd is not None) and body.price_for(model) is None:
        raise Problem(422, f"a dollar cap needs a price for {model}")
    await ledger.save_limits(s, body)
    await audit(
        s,
        actor="operator",
        action="settings.ai_spend_set",
        subject_type="setting",
        subject_id=ledger.SETTING_KEY,
        details=body.model_dump(mode="json"),
    )
    return (await _usage(state, s))[0]


@router.delete("/ai/spend-limits", status_code=204)
async def clear_spend_limits(s: DbSession) -> Response:
    """Forget the limits saved in Settings; the environment's defaults apply again."""
    if await ledger.clear_limits(s):
        await audit(
            s,
            actor="operator",
            action="settings.ai_spend_clear",
            subject_type="setting",
            subject_id=ledger.SETTING_KEY,
        )
    return Response(status_code=204)


@router.get("/cases/{case_id}/ai/usage", response_model=CaseAiUsageOut)
async def get_case_ai_usage(case_id: str, state: State, s: DbSession) -> CaseAiUsageOut:
    """The case's AI use against the case caps, and today's against the day caps."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    out, case = await _usage(state, s, case_id)
    return CaseAiUsageOut(**out.model_dump(), case=UsageTotals(**ledger.as_dict(case)))
