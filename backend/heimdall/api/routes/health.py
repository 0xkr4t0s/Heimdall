from __future__ import annotations

import contextlib
from typing import Literal

from fastapi import APIRouter
from pydantic import BaseModel
from sqlalchemy import text

from heimdall import __version__
from heimdall.api.deps import State

router = APIRouter(tags=["health"])


class Health(BaseModel):
    status: Literal["ok", "degraded"]
    version: str
    database: bool
    redis: bool


@router.get("/health", response_model=Health)
async def health(state: State) -> Health:
    """Liveness and dependency status (NFR-006). Public."""
    db_ok = redis_ok = False
    try:
        async with state.db.session() as s:
            await s.execute(text("SELECT 1"))
        db_ok = True
    except Exception:  # noqa: S110 - reported as false
        pass
    with contextlib.suppress(Exception):  # reported as false
        redis_ok = bool(await state.redis.ping())
    return Health(
        status="ok" if db_ok and redis_ok else "degraded", version=__version__, database=db_ok, redis=redis_ok
    )
