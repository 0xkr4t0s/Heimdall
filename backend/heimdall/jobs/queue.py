"""Enqueueing runs on arq queues (ADR-0006). The Protocol lets tests run jobs inline."""

from __future__ import annotations

from typing import Protocol

from arq.connections import ArqRedis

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
