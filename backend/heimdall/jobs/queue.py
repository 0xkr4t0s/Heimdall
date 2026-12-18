"""Enqueueing runs on arq queues (ADR-0006). The Protocol lets tests run jobs inline."""

from __future__ import annotations

from typing import Protocol

from arq.connections import ArqRedis
from arq.jobs import Job

TASK = "execute_run"


def arq_queue(queue: str) -> str:
    return f"arq:{queue}"


class Enqueuer(Protocol):
    async def enqueue(self, run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None: ...


class ArqEnqueuer:
    def __init__(self, pool: ArqRedis) -> None:
        self._pool = pool

    async def enqueue(self, run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None:
        # One arq job id per attempt, so a retry is never deduplicated against the previous attempt.
        await self._pool.enqueue_job(
            TASK,
            run_id,
            _queue_name=arq_queue(queue),
            _job_id=f"{run_id}:{attempt}",
            _defer_by=defer_s or None,
        )


# The imagery tile service (13 §8): the API asks the default-queue worker for a tile it hasn't cached.
TILE_TASK = "fetch_tile"


class TileRequester(Protocol):
    async def request(self, source: str, z: int, x: int, y: int, *, timeout_s: float) -> bool:
        """Have the worker fetch and cache the tile. True once it is cached, False when the source has
        none there; raises on failure or after `timeout_s`."""
        ...


class ArqTileRequester:
    def __init__(self, pool: ArqRedis) -> None:
        self._pool = pool

    async def request(self, source: str, z: int, x: int, y: int, *, timeout_s: float) -> bool:
        # Same job id for the same tile, so concurrent misses share one fetch. arq returns None when a
        # job with that id is already queued or running; wait on the existing one then.
        job_id = f"tile:{source}:{z}:{x}:{y}"
        job = await self._pool.enqueue_job(
            TILE_TASK, source, z, x, y, _queue_name=arq_queue("default"), _job_id=job_id, _expires=timeout_s
        )
        if job is None:
            job = Job(job_id, self._pool, _queue_name=arq_queue("default"))
        result = await job.result(timeout=timeout_s, poll_delay=0.1)
        return bool(result)
