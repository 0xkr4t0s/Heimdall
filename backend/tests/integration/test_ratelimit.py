from __future__ import annotations

import asyncio
import itertools
import time

from redis.asyncio import Redis

from heimdall.core.ratelimit import RateLimit, RateLimiter


async def test_nfr005_concurrent_jobs_never_exceed_the_bucket_rate(redis: Redis) -> None:
    # 2 tokens per second, burst 1: grants must be >= 0.5 s apart, even across 4 competing workers.
    limit = RateLimit(rate=2, per_seconds=1, burst=1)
    grants: list[float] = []

    async def worker() -> None:
        limiter = RateLimiter(redis, "test-source", limit)
        for _ in range(2):
            await limiter.acquire()
            grants.append(time.monotonic())

    await asyncio.gather(*(worker() for _ in range(4)))
    grants.sort()
    gaps = [b - a for a, b in itertools.pairwise(grants)]
    assert len(grants) == 8
    assert min(gaps) >= 0.5 - 0.05, gaps


async def test_separate_sources_have_separate_buckets(redis: Redis) -> None:
    limit = RateLimit(rate=1, per_seconds=60, burst=1)
    assert await RateLimiter(redis, "a", limit).try_acquire() == 0
    assert await RateLimiter(redis, "b", limit).try_acquire() == 0
    assert await RateLimiter(redis, "a", limit).try_acquire() > 0
