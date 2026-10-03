"""Central token-bucket rate limiter in Redis, one bucket per source key (NFR-005).

All workers share the bucket, so parallel jobs can never exceed a source's rate.
"""

from __future__ import annotations

import asyncio
import time
from dataclasses import dataclass
from typing import Any

from redis.asyncio import Redis

from heimdall.core.errors import Timeout

# KEYS[1] bucket key. ARGV: capacity, refill tokens/sec, ttl (s). Uses Redis's clock, so worker
# clock skew cannot loosen the limit.
# Returns 0 if a token was taken, otherwise the seconds to wait for the next token.
_TAKE = """
local capacity = tonumber(ARGV[1])
local rate = tonumber(ARGV[2])
local ttl = tonumber(ARGV[3])
local t = redis.call('TIME')
local now = tonumber(t[1]) + tonumber(t[2]) / 1000000
local state = redis.call('HMGET', KEYS[1], 'tokens', 'ts')
local tokens = tonumber(state[1])
local ts = tonumber(state[2])
if tokens == nil then tokens = capacity; ts = now end
tokens = math.min(capacity, tokens + (now - ts) * rate)
local wait = 0
if tokens >= 1 then
  tokens = tokens - 1
else
  wait = (1 - tokens) / rate
end
redis.call('HSET', KEYS[1], 'tokens', tokens, 'ts', now)
redis.call('EXPIRE', KEYS[1], ttl)
return tostring(wait)
"""


@dataclass(frozen=True)
class RateLimit:
    rate: float  # tokens added per `per_seconds`
    per_seconds: float
    burst: int = 1

    @property
    def tokens_per_second(self) -> float:
        return self.rate / self.per_seconds


class RateLimiter:
    def __init__(self, redis: Redis, source_key: str, limit: RateLimit, *, max_wait_s: float = 600.0) -> None:
        self._redis = redis
        self._key = f"ratelimit:{source_key}"
        self._limit = limit
        self._max_wait_s = max_wait_s
        self._script: Any = redis.register_script(_TAKE)

    async def try_acquire(self) -> float:
        """Take a token if one is free. Returns 0.0 on success, else seconds until one is."""
        ttl = int(max(60.0, self._limit.per_seconds * 4))
        result: Any = await self._script(
            keys=[self._key],
            args=[self._limit.burst, self._limit.tokens_per_second, ttl],
        )
        return float(result)

    async def acquire(self) -> None:
        deadline = time.monotonic() + self._max_wait_s
        while True:
            wait = await self.try_acquire()
            if wait <= 0:
                return
            if time.monotonic() + wait > deadline:
                raise Timeout(f"rate limit wait for {self._key} exceeded {self._max_wait_s}s")
            await asyncio.sleep(wait)


# KEYS[1] lease set. ARGV: member, limit, lease seconds. Expired leases are dropped first, so a crashed
# worker's slot frees itself after the lease instead of leaking forever.
_LEASE = """
local t = redis.call('TIME')
local now = tonumber(t[1]) + tonumber(t[2]) / 1000000
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
if redis.call('ZSCORE', KEYS[1], ARGV[1]) then
  redis.call('ZADD', KEYS[1], now + tonumber(ARGV[3]), ARGV[1])
  return 1
end
if redis.call('ZCARD', KEYS[1]) < tonumber(ARGV[2]) then
  redis.call('ZADD', KEYS[1], now + tonumber(ARGV[3]), ARGV[1])
  redis.call('EXPIRE', KEYS[1], math.ceil(tonumber(ARGV[3])) + 60)
  return 1
end
return 0
"""


class ConcurrencyLimiter:
    """At most `limit` simultaneous runs per source key, across all workers (adapter.toml concurrency)."""

    def __init__(self, redis: Redis, source_key: str, limit: int, *, lease_s: float) -> None:
        self._redis = redis
        self._key = f"concurrency:{source_key}"
        self._limit = limit
        self._lease_s = lease_s
        self._script: Any = redis.register_script(_LEASE)

    async def try_acquire(self, holder: str) -> bool:
        result: Any = await self._script(keys=[self._key], args=[holder, self._limit, self._lease_s])
        return int(result) == 1

    async def acquire(self, holder: str, *, poll_s: float = 0.5, max_wait_s: float = 3600.0) -> None:
        deadline = time.monotonic() + max_wait_s
        while not await self.try_acquire(holder):
            if time.monotonic() > deadline:
                raise Timeout(f"waited {max_wait_s}s for a free {self._key} slot")
            await asyncio.sleep(poll_s)

    async def release(self, holder: str) -> None:
        await self._redis.zrem(self._key, holder)
