"""FastAPI application (07). Serves /api and, when built, the SPA."""

from __future__ import annotations

from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from pathlib import Path

from arq import create_pool
from arq.connections import RedisSettings
from fastapi import FastAPI, Request, Response
from fastapi.exceptions import RequestValidationError
from fastapi.responses import FileResponse
from redis.asyncio import Redis
from starlette.exceptions import HTTPException as StarletteHTTPException
from starlette.middleware.base import BaseHTTPMiddleware, RequestResponseEndpoint

from heimdall import __version__
from heimdall.adapters.registry import Registry
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation, problem_response
from heimdall.api.routes import (
    adapters,
    ai,
    auth,
    cases,
    evidence,
    fusion,
    geoint,
    graph,
    health,
    jobs,
    liveview,
    mapping,
    resolution,
    search,
    spend,
)
from heimdall.api.state import AppState
from heimdall.core.config import Settings, get_settings
from heimdall.core.db import Database
from heimdall.core.logging import configure_logging
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.jobs.queue import ArqEnqueuer, ArqTileRequester, Enqueuer, TileRequester

# 06 §5: no inline scripts; images from the API itself, blob: and data: only.
SPA_CSP = (
    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; "
    "media-src 'self' blob:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; "
    "form-action 'self'"
)


class SecurityHeaders(BaseHTTPMiddleware):
    async def dispatch(self, request: Request, call_next: RequestResponseEndpoint) -> Response:
        response = await call_next(request)
        response.headers.setdefault("Content-Security-Policy", SPA_CSP)
        response.headers.setdefault("X-Content-Type-Options", "nosniff")
        response.headers.setdefault("Referrer-Policy", "no-referrer")
        response.headers.setdefault("X-Frame-Options", "DENY")
        return response


def create_app(
    settings: Settings | None = None,
    *,
    registry: Registry | None = None,
    enqueuer: Enqueuer | None = None,
    tiles: TileRequester | None = None,
) -> FastAPI:
    cfg = settings or get_settings()

    @asynccontextmanager
    async def lifespan(app: FastAPI) -> AsyncIterator[None]:
        configure_logging(cfg.log_level, json=cfg.log_json)
        db = Database(cfg.db.url.get_secret_value(), pool_size=cfg.db.pool_size)
        redis: Redis = Redis.from_url(cfg.redis_url.get_secret_value())
        pool = None
        enq, tiler = enqueuer, tiles
        if enq is None or tiler is None:
            pool = await create_pool(RedisSettings.from_dsn(cfg.redis_url.get_secret_value()))
            enq = enq or ArqEnqueuer(pool)
            tiler = tiler or ArqTileRequester(pool)
        app.state.heimdall = AppState(
            settings=cfg,
            db=db,
            redis=redis,
            store=FilesystemBlobStore(cfg.evidence_dir),
            registry=registry or Registry.discover(),
            enqueuer=enq,
            tiles=tiler,
        )
        try:
            yield
        finally:
            if pool is not None:
                await pool.aclose()
            await redis.aclose()
            await db.dispose()

    app = FastAPI(
        title="Heimdall API",
        version=__version__,
        lifespan=lifespan,
        openapi_url="/api/openapi.json",
        docs_url="/api/docs",
        redoc_url=None,
        # Operation ids = route function names, so the generated client reads listCases(), createJob(), ...
        generate_unique_id_function=lambda route: route.name,
    )
    app.add_middleware(SecurityHeaders)
    app.add_exception_handler(Problem, handle_problem)
    app.add_exception_handler(RequestValidationError, handle_validation)
    app.add_exception_handler(StarletteHTTPException, handle_http)
    routers = (
        health,
        auth,
        cases,
        adapters,
        jobs,
        liveview,
        evidence,
        graph,
        resolution,
        ai,
        spend,
        fusion,
        search,
        geoint,
        mapping,
    )
    for module in routers:
        app.include_router(module.router, prefix="/api")

    @app.api_route(
        "/api/{path:path}", methods=["GET", "POST", "PUT", "PATCH", "DELETE"], include_in_schema=False
    )
    async def api_not_found(path: str) -> Response:
        return problem_response(404, f"no API route /api/{path}")

    if cfg.web_dist is not None and (cfg.web_dist / "index.html").is_file():
        _mount_spa(app, cfg.web_dist)
    return app


def _mount_spa(app: FastAPI, dist: Path) -> None:
    root = dist.resolve()

    @app.get("/{path:path}", include_in_schema=False)
    async def spa(path: str) -> FileResponse:
        candidate = (root / path).resolve()
        if path and candidate.is_file() and candidate.is_relative_to(root):
            return FileResponse(candidate)
        return FileResponse(root / "index.html", headers={"Cache-Control": "no-store"})
