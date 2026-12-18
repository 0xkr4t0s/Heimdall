"""arq worker processes, one per queue (ADR-0006): default, media, ai, browser.

The default-queue worker also runs the weekly integrity cron (EVD-005, 05 §3) and the imagery tile
service the API calls on a cache miss (13 §8). The ai-queue worker also sweeps geolocation
investigations once a minute and when it starts (13 §4, ADR-0033).
"""

from __future__ import annotations

from typing import Any

from arq import cron
from arq.connections import RedisSettings
from redis.asyncio import Redis

from heimdall.adapters.registry import Registry
from heimdall.audit.service import verify_chain
from heimdall.browser.runtime import BrowserRuntime
from heimdall.core.config import get_settings
from heimdall.core.db import Database
from heimdall.core.logging import configure_logging, get_logger
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.service import verify_all
from heimdall.jobs.queue import TASK, TILE_TASK, ArqEnqueuer, arq_queue
from heimdall.jobs.runner import Deps, execute_run, recover_orphans
from heimdall.maps.tiles import TileService

QUEUES = ("default", "media", "ai", "browser")
log = get_logger(module="worker")


async def execute_run_task(ctx: dict[str, Any], run_id: str) -> str:
    return await execute_run(ctx["deps"], run_id)


async def fetch_tile_task(ctx: dict[str, Any], source: str, z: int, x: int, y: int) -> bool:
    """Fetch and cache one imagery tile for the API. True when cached, False when the source has none."""
    deps: Deps = ctx["deps"]
    assert deps.tiles is not None
    return await deps.tiles.get(source, z, x, y) is not None


async def advance_investigations_task(ctx: dict[str, Any]) -> int:
    """ADR-0033's safety net: move along any geolocation investigation whose job ended while no
    worker was there to tell it (a crash between a run's end and the runtime's next step)."""
    deps: Deps = ctx["deps"]
    return await deps.agent.sweep()


async def verify_integrity_task(ctx: dict[str, Any]) -> dict[str, Any]:
    deps: Deps = ctx["deps"]
    async with deps.db.session() as s, s.begin():
        outcomes = await verify_all(s, deps.store)
        chain = await verify_chain(s)
    failed = [o.sha256 for o in outcomes if not o.ok]
    if not chain.ok:
        log.critical("audit.chain_broken", broken_at_id=chain.broken_at_id, reason=chain.reason)
    log.info("integrity.done", checked=len(outcomes), failed=len(failed), chain_ok=chain.ok)
    return {"checked": len(outcomes), "failed": failed, "chain_ok": chain.ok}


def worker_settings(queue: str) -> type:
    if queue not in QUEUES:
        raise ValueError(f"queue must be one of {', '.join(QUEUES)}")
    settings = get_settings()

    async def startup(ctx: dict[str, Any]) -> None:
        configure_logging(settings.log_level, json=settings.log_json)
        redis = Redis.from_url(settings.redis_url.get_secret_value())
        deps = Deps(
            db=Database(settings.db.url.get_secret_value(), pool_size=settings.db.pool_size),
            redis=redis,
            store=FilesystemBlobStore(settings.evidence_dir),
            registry=Registry.discover(),
            settings=settings,
            enqueuer=ArqEnqueuer(ctx["redis"]),
            browsers=BrowserRuntime(settings, redis) if queue == "browser" else None,
            tiles=TileService(settings, redis),
        )
        ctx["deps"] = deps
        recovered = await recover_orphans(deps, [queue])
        if queue == "ai":
            await deps.agent.sweep()
        log.info("worker.started", queue=queue, adapters=len(deps.registry), recovered=recovered)

    async def shutdown(ctx: dict[str, Any]) -> None:
        deps: Deps | None = ctx.get("deps")
        if deps is not None:
            if deps.tiles is not None:
                await deps.tiles.aclose()
            await deps.redis.aclose()
            await deps.db.dispose()

    from arq.worker import func

    attrs: dict[str, Any] = {
        "functions": [func(execute_run_task, name=TASK)]
        + (
            [func(fetch_tile_task, name=TILE_TASK, keep_result=10, max_tries=1)] if queue == "default" else []
        ),
        "queue_name": arq_queue(queue),
        "redis_settings": RedisSettings.from_dsn(settings.redis_url.get_secret_value()),
        "on_startup": startup,
        "on_shutdown": shutdown,
        # The run supervisor enforces adapter timeouts; arq's limit only catches a wedged worker.
        "job_timeout": 4 * 3600,
        "keep_result": 3600,
        "max_jobs": 1 if queue == "browser" else 10,
        "health_check_key": f"arq:health-check:{queue}",
    }
    if queue == "default":
        attrs["cron_jobs"] = [
            cron(verify_integrity_task, weekday="sun", hour=3, minute=0, run_at_startup=False)
        ]
    if queue == "ai":  # rounds run here; one worker sweeping is enough
        attrs["cron_jobs"] = [cron(advance_investigations_task, second=20, run_at_startup=False)]
    return type(f"WorkerSettings_{queue}", (), attrs)
