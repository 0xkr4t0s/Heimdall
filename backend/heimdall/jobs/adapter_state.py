"""Operator overrides for adapters (enabled, egress route), stored in core.setting (CORE-012, 06 §2)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.registry import RegisteredAdapter
from heimdall.core.models import Setting


def setting_key(name: str) -> str:
    return f"adapter:{name}"


@dataclass(frozen=True)
class AdapterState:
    enabled: bool
    egress_route: str
    reason: str | None  # why it is off, when it is


async def adapter_state(session: AsyncSession, reg: RegisteredAdapter) -> AdapterState:
    row = await session.get(Setting, setting_key(reg.name))
    override: dict[str, Any] = row.value if row else {}
    route = str(override.get("egress_route") or reg.adapter.meta.egress.default_route)
    if reg.missing_requirements:
        return AdapterState(False, route, "missing configuration: " + ", ".join(reg.missing_requirements))
    enabled = bool(override.get("enabled", reg.adapter.meta.enabled_by_default))
    return AdapterState(enabled, route, None if enabled else "turned off")


async def set_adapter_override(session: AsyncSession, name: str, **changes: Any) -> dict[str, Any]:
    row = await session.get(Setting, setting_key(name))
    value: dict[str, Any] = dict(row.value) if row else {}
    value.update({k: v for k, v in changes.items() if v is not None})
    if row is None:
        session.add(Setting(key=setting_key(name), value=value))
    else:
        row.value = value
    await session.flush()
    return value
