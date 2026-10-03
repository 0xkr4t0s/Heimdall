from __future__ import annotations

from datetime import datetime
from typing import Any

from fastapi import APIRouter
from pydantic import BaseModel
from sqlalchemy import func, select

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.audit.service import append as audit
from heimdall.jobs.adapter_state import adapter_state, set_adapter_override
from heimdall.jobs.models import AdapterRun

router = APIRouter(prefix="/adapters", tags=["adapters"], dependencies=[RequireOperator])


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
    return AdapterOut(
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


@router.get("", response_model=list[AdapterOut])
async def list_adapters(s: DbSession, state: State) -> list[AdapterOut]:
    """The adapter registry with state and recent health (CORE-012). Canary results join in M1.12."""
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
