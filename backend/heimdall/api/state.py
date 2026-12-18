"""Process-wide resources for the API, created in the app lifespan."""

from __future__ import annotations

from dataclasses import dataclass

from redis.asyncio import Redis

from heimdall.adapters.registry import Registry
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.jobs.queue import Enqueuer, TileRequester


@dataclass
class AppState:
    settings: Settings
    db: Database
    redis: Redis
    store: FilesystemBlobStore
    registry: Registry
    enqueuer: Enqueuer
    tiles: TileRequester
