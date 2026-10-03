"""Collector process (GEO-001/002). Ingest loops arrive in M5; until then it reports liveness only."""

from __future__ import annotations

import asyncio
import time

from redis.asyncio import Redis

from heimdall.core.config import get_settings
from heimdall.core.logging import configure_logging, get_logger

HEARTBEAT_KEY = "collector:heartbeat"


async def run_collector(interval_s: float = 30.0) -> None:
    settings = get_settings()
    configure_logging(settings.log_level, json=settings.log_json)
    log = get_logger(module="collector")
    redis: Redis = Redis.from_url(settings.redis_url.get_secret_value())
    log.info("collector.started", loops=0)
    try:
        while True:
            await redis.set(HEARTBEAT_KEY, str(time.time()), ex=int(interval_s * 4))
            await asyncio.sleep(interval_s)
    finally:
        await redis.aclose()
