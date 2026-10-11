from __future__ import annotations

from datetime import datetime, timedelta
from typing import Any

from fastapi import APIRouter
from pydantic import BaseModel
from sqlalchemy import func, select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.audit.service import append as audit
from heimdall.core.timeutil import utcnow
from heimdall.jobs.adapter_state import adapter_state, set_adapter_override
from heimdall.jobs.canaries import CanaryStatus, canary_state
from heimdall.jobs.models import AdapterRun

router = APIRouter(prefix="/adapters", tags=["adapters"], dependencies=[RequireOperator])

METRICS_WINDOW = timedelta(days=7)


class AdapterMetrics(BaseModel):
    """Finished runs in the last `window_days` (NFR-006). Cancelled runs count as runs but not in the rate."""

    window_days: int
    runs: int
    succeeded: int
    failed: int
    success_rate: float | None  # succeeded / (succeeded + failed); null with neither
    latency_p50_ms: int | None  # started→finished of succeeded runs, incl. any hand-off wait
    latency_p95_ms: int | None


class CanaryOut(BaseModel):
    """The adapter's live canary (08 §5), as scripts/run_canaries.py last recorded it."""

    last_status: CanaryStatus
    last_run_at: datetime
    last_duration_ms: int
    last_pass_at: datetime | None
    last_failure_at: datetime | None
    consecutive_failures: int
    alert: bool  # failed twice or more in a row: follow the broken-adapter runbook (10 §5)
    message: str | None


class AdapterOut(BaseModel):
    name: str
    title: str
    version: str
    kind: str
    inputs: list[str]
    outputs: list[str]
    source_key: str
    enabled: bool
    off_reason: str | None
    egress_route: str
    default_route: str
    last_success_at: datetime | None
    last_failure_at: datetime | None
    last_failure_class: str | None
    metrics: AdapterMetrics
    canary: CanaryOut | None  # null until the canary has run
    input_schema: dict[str, Any]  # JSON Schema of the adapter input, for generic forms


class AdapterPatch(BaseModel):
    enabled: bool | None = None
    egress_route: str | None = None


async def _describe(s: DbSession, state: State, name: str) -> AdapterOut:
    reg = state.registry.get(name)
    if reg is None:
        raise Problem(404, f"no adapter {name!r}")
    meta = reg.adapter.meta
    st = await adapter_state(s, reg)
    last_ok = await s.scalar(
        select(func.max(AdapterRun.finished_at)).where(
            AdapterRun.adapter == name, AdapterRun.status == "succeeded"
        )
    )
    last_fail = (
        await s.execute(
            select(AdapterRun.finished_at, AdapterRun.error_class)
            .where(AdapterRun.adapter == name, AdapterRun.status == "failed")
            .order_by(AdapterRun.finished_at.desc())
            .limit(1)
        )
    ).first()
    canary = await canary_state(s, name)
    return AdapterOut(
        metrics=await _metrics(s, name),
        canary=(CanaryOut.model_validate({**canary.model_dump(), "alert": canary.alert}) if canary else None),
        name=name,
        title=meta.title,
        version=meta.version,
        kind=meta.kind,
        inputs=meta.inputs,
        outputs=meta.outputs,
        source_key=meta.source_key,
        enabled=st.enabled,
        off_reason=st.reason,
        egress_route=st.egress_route,
        default_route=meta.egress.default_route,
        last_success_at=last_ok,
        last_failure_at=last_fail[0] if last_fail else None,
        last_failure_class=last_fail[1] if last_fail else None,
        input_schema=reg.adapter.Input.model_json_schema(),
    )


async def _metrics(s: DbSession, name: str) -> AdapterMetrics:
    ok = AdapterRun.status == "succeeded"
    elapsed_ms = func.extract("epoch", AdapterRun.finished_at - AdapterRun.started_at) * 1000
    row = (
        await s.execute(
            select(
                func.count(),
                func.count().filter(ok),
                func.count().filter(AdapterRun.status == "failed"),
                func.percentile_cont(0.5).within_group(elapsed_ms).filter(ok),
                func.percentile_cont(0.95).within_group(elapsed_ms).filter(ok),
            ).where(
                AdapterRun.adapter == name,
                AdapterRun.status.in_(("succeeded", "failed", "cancelled")),
                AdapterRun.finished_at >= utcnow() - METRICS_WINDOW,
            )
        )
    ).one()
    runs, succeeded, failed, p50, p95 = row
    decided = succeeded + failed
    return AdapterMetrics(
        window_days=METRICS_WINDOW.days,
        runs=runs,
        succeeded=succeeded,
        failed=failed,
        success_rate=succeeded / decided if decided else None,
        latency_p50_ms=round(p50) if p50 is not None else None,
        latency_p95_ms=round(p95) if p95 is not None else None,
    )


@router.get("", response_model=list[AdapterOut])
async def list_adapters(s: DbSession, state: State) -> list[AdapterOut]:
    """The adapter registry with state, recent health and canary results (CORE-012)."""
    return [await _describe(s, state, reg.name) for reg in state.registry]


@router.patch("/{name}", response_model=AdapterOut)
async def update_adapter(name: str, body: AdapterPatch, s: DbSession, state: State) -> AdapterOut:
    if state.registry.get(name) is None:
        raise Problem(404, f"no adapter {name!r}")
    if body.egress_route is not None and body.egress_route not in state.settings.egress_routes:
        raise Problem(
            422,
            f"unknown egress route {body.egress_route!r}",
            errors=[{"loc": ["egress_route"], "msg": "not configured"}],
        )
    value = await set_adapter_override(s, name, enabled=body.enabled, egress_route=body.egress_route)
    await audit(
        s, actor="operator", action="settings.adapter", subject_type="adapter", subject_id=name, details=value
    )
    return await _describe(s, state, name)
