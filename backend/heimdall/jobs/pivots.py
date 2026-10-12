"""Pivots (GRAPH-007): the adapters that can take an entity as input, each with the input that runs
it, so the graph view can start them in one click (as a plain job, 07 §2).

An adapter offers pivots through `[pivot]` in its adapter.toml (04 §4), which maps an input kind to
the field of its input that receives the value:

- `Url`: each URL-typed value of the entity (`HdWebResult.url`, `HyperText.url`, ...).
- `Image`, `Video`, `Audio`, `Evidence`: the case's evidence item an entity stands for, named by its
  SHA-256 in `contentHash` (Document, Image, Video, ...); the kind follows the item's MIME type, and
  `Evidence` takes any live item.
- An FtM or `Hd*` schema name (`HdDomain`, `Person`): the entity's caption, for entities of that
  schema or one extending it.

Only inputs the adapter's input model accepts are offered.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Any

from pydantic import ValidationError
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.registry import Registry
from heimdall.evidence.models import EvidenceItem
from heimdall.graph.model import model
from heimdall.graph.models import Entity, Statement
from heimdall.graph.queries import statements_of
from heimdall.jobs.adapter_state import AdapterState, adapter_state

PIVOT_TYPES = ("url", "checksum")  # statement types that give pivot values besides the caption
SHA256 = re.compile(r"^[0-9a-f]{64}$")
MEDIA_KINDS = {"image/": "Image", "video/": "Video", "audio/": "Audio"}


@dataclass(frozen=True)
class PivotValue:
    kind: str
    value: str


@dataclass(frozen=True)
class Pivot:
    adapter: str
    title: str
    kind: str
    value: str
    input: dict[str, Any]
    enabled: bool
    off_reason: str | None
    noisy: bool


async def pivot_values(
    session: AsyncSession, entity: Entity, *, statements: list[Statement] | None = None
) -> list[PivotValue]:
    """Every value of the entity an adapter could pivot from, by kind. AI proposals and retracted
    statements give none (AI-001). `statements`: the entity's cluster statements, when the caller
    already has them (at least those of `PIVOT_TYPES`)."""
    out: list[PivotValue] = []
    seen: set[tuple[str, str]] = set()

    def add(kind: str, value: str) -> None:
        if (kind, value) not in seen:
            seen.add((kind, value))
            out.append(PivotValue(kind, value))

    schema = model.get(entity.schema)
    if schema is not None and entity.caption:
        for name in sorted(s.name for s in schema.schemata):
            add(name, entity.caption)
    hashes: list[str] = []
    if statements is None:
        statements = await statements_of(session, entity.id)
    for st in statements:
        if st.ai_status not in (None, "accepted"):
            continue
        if st.prop_type == "url":
            add("Url", st.value)
        elif st.prop_type == "checksum" and SHA256.match(st.value.lower()):
            hashes.append(st.value.lower())
    if hashes:
        items = await session.execute(
            select(EvidenceItem.sha256, EvidenceItem.mime).where(
                EvidenceItem.case_id == entity.case_id,
                EvidenceItem.sha256.in_(hashes),
                EvidenceItem.deleted_at.is_(None),
            )
        )
        for sha, mime in sorted(items.all()):
            for prefix, kind in MEDIA_KINDS.items():
                if mime.startswith(prefix):
                    add(kind, sha)
            add("Evidence", sha)
    return out


async def pivots_for(
    session: AsyncSession,
    registry: Registry,
    entity: Entity,
    *,
    statements: list[Statement] | None = None,
    states: dict[str, AdapterState] | None = None,
) -> list[Pivot]:
    """The pivots for an entity, one per (adapter, value), adapters in name order. Adapters that
    are off are listed with the reason, so the operator sees what could run. `statements` as for
    `pivot_values`; `states` caches each adapter's state across calls."""
    values = await pivot_values(session, entity, statements=statements)
    states = {} if states is None else states
    out: list[Pivot] = []
    for reg in registry:
        adapter = reg.adapter
        fields = adapter.meta.pivot
        if not fields:
            continue
        for pv in values:
            field = fields.get(pv.kind)
            if field is None:
                continue
            raw = {field: pv.value}
            try:
                inp = adapter.Input.model_validate(raw)
            except ValidationError:
                continue
            if reg.name not in states:
                states[reg.name] = await adapter_state(session, reg)
            state = states[reg.name]
            out.append(
                Pivot(
                    adapter=reg.name,
                    title=adapter.meta.title,
                    kind=pv.kind,
                    value=pv.value,
                    input=raw,
                    enabled=state.enabled,
                    off_reason=state.reason,
                    noisy=adapter.noisy(inp),
                )
            )
    return out
