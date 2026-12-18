"""Alembic environment: async engine, all Heimdall schemas, owner credentials."""

from __future__ import annotations

import asyncio

from sqlalchemy.engine import Connection
from sqlalchemy.ext.asyncio import create_async_engine

import heimdall.ai.ledger
import heimdall.audit.models
import heimdall.auth.models
import heimdall.cases.models
import heimdall.core.models
import heimdall.evidence.models
import heimdall.geoint.models
import heimdall.graph.models
import heimdall.jobs.models  # noqa: F401  (register every table on Base.metadata)
from alembic import context
from heimdall.core.config import get_settings
from heimdall.core.db import SCHEMAS, Base

target_metadata = Base.metadata


def _url() -> str:
    override = context.config.attributes.get("url")
    if override:
        return str(override)
    db = get_settings().db
    return (db.migration_url or db.url).get_secret_value()


def _include_name(name: str | None, type_: str, _parent: object) -> bool:
    return name in SCHEMAS if type_ == "schema" else True


def _configure(connection: Connection) -> None:
    context.configure(
        connection=connection,
        target_metadata=target_metadata,
        include_schemas=True,
        include_name=_include_name,
        version_table_schema="core",
        compare_type=True,
    )


def _run_sync(connection: Connection) -> None:
    for schema in SCHEMAS:
        connection.exec_driver_sql(f'CREATE SCHEMA IF NOT EXISTS "{schema}"')
    _configure(connection)
    with context.begin_transaction():
        context.run_migrations()


async def _run_online() -> None:
    engine = create_async_engine(_url())
    async with engine.connect() as connection:
        await connection.run_sync(_run_sync)
        await connection.commit()
    await engine.dispose()


if context.is_offline_mode():
    context.configure(url=_url(), target_metadata=target_metadata, include_schemas=True, literal_binds=True)
    with context.begin_transaction():
        context.run_migrations()
else:
    asyncio.run(_run_online())
