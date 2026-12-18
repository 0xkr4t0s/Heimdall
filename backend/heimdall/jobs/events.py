"""Run events: persisted to jobs.run_event, then published on Redis channel job:{id} (02 §6.1, 07 §4)."""

from __future__ import annotations

import json
from typing import Any

from redis.asyncio import Redis
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.core.db import Database
from heimdall.jobs.models import RunEvent

EVENT_TYPES = frozenset(
    {
        "job_status",
        "run_status",
        "progress",
        "result",
        "evidence",
        "entity",
        "needs_human",
        "log",
        "waiting_for_input",
        "geoint",
    }
)


def channel(job_id: str) -> str:
    return f"job:{job_id}"


def to_wire(event: RunEvent, adapter: str | None) -> dict[str, Any]:
    return {
        "id": event.id,
        "job_id": event.job_id,
        "run_id": event.run_id,
        "adapter": adapter,
        "type": event.type,
        "ts": event.ts.isoformat().replace("+00:00", "Z"),
        "payload": event.payload,
    }


async def add_event(
    session: AsyncSession, *, job_id: str, run_id: str | None, type_: str, payload: dict[str, Any]
) -> RunEvent:
    """Stage an event in the caller's transaction. Call `publish` after commit."""
    if type_ not in EVENT_TYPES:
        raise ValueError(f"unknown event type {type_}")
    event = RunEvent(job_id=job_id, run_id=run_id, type=type_, payload=payload)
    session.add(event)
    await session.flush()
    await session.refresh(event, ["ts"])
    return event


async def publish(redis: Redis, event: RunEvent, adapter: str | None) -> None:
    await redis.publish(channel(event.job_id), json.dumps(to_wire(event, adapter)))


class EventEmitter:
    """Persist-then-publish in its own short transaction (used by the worker)."""

    def __init__(
        self, db: Database, redis: Redis, *, job_id: str, run_id: str | None, adapter: str | None
    ) -> None:
        self._db = db
        self._redis = redis
        self.job_id = job_id
        self.run_id = run_id
        self.adapter = adapter

    async def emit(self, type_: str, payload: dict[str, Any]) -> None:
        async with self._db.session() as s, s.begin():
            event = await add_event(s, job_id=self.job_id, run_id=self.run_id, type_=type_, payload=payload)
        await publish(self._redis, event, self.adapter)
