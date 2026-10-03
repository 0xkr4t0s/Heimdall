"""Redis keys the API sets and running workers poll: cancellation (CORE-005) and hand-off resume (UI-003)."""

from __future__ import annotations

from redis.asyncio import Redis

TTL_S = 24 * 3600


def cancel_key(job_id: str) -> str:
    return f"cancel:job:{job_id}"


def resume_key(run_id: str) -> str:
    return f"resume:run:{run_id}"


async def request_cancel(redis: Redis, job_id: str) -> None:
    await redis.set(cancel_key(job_id), "1", ex=TTL_S)


async def is_cancelled(redis: Redis, job_id: str) -> bool:
    return bool(await redis.exists(cancel_key(job_id)))


async def request_resume(redis: Redis, run_id: str) -> None:
    await redis.set(resume_key(run_id), "1", ex=TTL_S)


async def take_resume(redis: Redis, run_id: str) -> bool:
    return bool(await redis.delete(resume_key(run_id)))
