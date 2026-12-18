"""Integration fixtures: real Postgres + Redis from deploy/docker-compose.test.yml (08 §2.6).

Locally, tests skip when the services are down. CI sets HEIMDALL_TEST_REQUIRE_SERVICES=1 so a
missing service fails the run instead.
"""

from __future__ import annotations

import asyncio
import os
import socket
from collections.abc import AsyncIterator, Iterator
from pathlib import Path

import pytest
from alembic.config import Config
from redis.asyncio import Redis
from sqlalchemy import text
from sqlalchemy.ext.asyncio import create_async_engine

from alembic import command
from heimdall.core.config import Settings, get_settings
from heimdall.core.db import Database

OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)
SUPER_URL = os.environ.get(
    "HEIMDALL_TEST_SUPER_URL", "postgresql+asyncpg://postgres:test-superuser@127.0.0.1:55432/heimdall"
)
REDIS_URL = os.environ.get("HEIMDALL_TEST_REDIS_URL", "redis://127.0.0.1:56379/0")

# Truncated between tests. core.audit_log is append-only and is never truncated; its chain simply grows.
DATA_TABLES = (
    "geoint.step",
    "geoint.candidate",
    "geoint.clue",
    "geoint.investigation",
    "core.note",
    "graph.merge_log",
    "graph.merge_suggestion",
    "graph.edge",
    "graph.statement",
    "graph.entity",
    "core.session",
    "core.operator",
    "core.setting",
    "core.ai_usage",
    "jobs.run_result",
    "jobs.run_event",
    "jobs.adapter_run",
    "jobs.job",
    "evidence.integrity_check",
    "evidence.item",
    "core.case",
)

pytestmark = pytest.mark.integration


def _reachable(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
            return True
    except OSError:
        return False


@pytest.fixture(scope="session", autouse=True)
def _services() -> None:
    if not (_reachable(55432) and _reachable(56379)):
        msg = "integration services down: docker compose -f deploy/docker-compose.test.yml up -d --wait"
        if os.environ.get("HEIMDALL_TEST_REQUIRE_SERVICES") == "1":
            pytest.fail(msg)
        pytest.skip(msg)
    cfg = Config(str(Path(__file__).parents[2] / "alembic.ini"))
    cfg.attributes["url"] = OWNER_URL
    command.downgrade(cfg, "base")
    command.upgrade(cfg, "head")


@pytest.fixture
def settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Settings]:
    monkeypatch.setenv("HEIMDALL_DB__URL", APP_URL)
    monkeypatch.setenv("HEIMDALL_REDIS_URL", REDIS_URL)
    monkeypatch.setenv("HEIMDALL_EVIDENCE_DIR", str(tmp_path / "evidence"))
    monkeypatch.setenv("HEIMDALL_LOG_JSON", "false")
    get_settings.cache_clear()
    yield get_settings()
    get_settings.cache_clear()


@pytest.fixture
async def db(settings: Settings) -> AsyncIterator[Database]:
    owner = create_async_engine(OWNER_URL)
    async with owner.begin() as conn:
        await conn.execute(text(f"TRUNCATE {', '.join(DATA_TABLES)} RESTART IDENTITY CASCADE"))
    await owner.dispose()
    database = Database(settings.db.url.get_secret_value(), pool_size=5)
    yield database
    await database.dispose()


@pytest.fixture
async def redis() -> AsyncIterator[Redis]:
    client: Redis = Redis.from_url(REDIS_URL)
    await client.flushdb()
    yield client
    await client.aclose()


@pytest.fixture
def superuser_url() -> str:
    return SUPER_URL


@pytest.fixture
def anyio_backend() -> str:
    return "asyncio"


__all__ = ["asyncio"]
