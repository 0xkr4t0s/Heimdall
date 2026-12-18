"""The imagery tile service (13 §8, ADR-0030): configured XYZ sources, fetched in the worker through
`core.egress`, cached on disk, served by the API from the cache.

The API never calls out. On a cache miss it asks the default-queue worker (`fetch_tile` task, see
`heimdall.jobs.queue.ArqTileRequester`) and waits up to `map.tile_wait_s`. `geo_tiles` runs get
tiles through the same service via `ctx.map_tile`, so they share the cache and the rate limit.

Cache layout: `tiles/<source>/<z>/<x>/<y>` holds the image bytes as received; `<y>.absent` marks a
tile the source answered 404 for. Either is fetched again after the source's `refresh_days`.
"""

from __future__ import annotations

import os
import re
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

import httpx
from redis.asyncio import Redis

from heimdall.core.config import ImagerySource, Settings
from heimdall.core.egress import build_http_client, check_public_url, ensure_route_up, route_for
from heimdall.core.errors import InvalidInput, NotConfigured, RateLimited, SourceUnavailable
from heimdall.core.ratelimit import RateLimit, RateLimiter
from heimdall.core.tilemath import valid_tile

SOURCE_NAME = re.compile(r"^[a-z0-9][a-z0-9_-]{0,31}$")
_MAGIC = ((b"\x89PNG\r\n\x1a\n", "image/png"), (b"\xff\xd8\xff", "image/jpeg"))


def sniff_image(data: bytes) -> str | None:
    """The image type from its leading bytes: PNG, JPEG or WebP, else None."""
    for magic, mime in _MAGIC:
        if data.startswith(magic):
            return mime
    if data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return "image/webp"
    return None


@dataclass(frozen=True)
class Tile:
    data: bytes
    mime: str
    fetched_at: float  # unix seconds
    url: str  # where it came from (the filled template)


def tile_url(source: ImagerySource, z: int, x: int, y: int) -> str:
    return source.url.replace("{z}", str(z)).replace("{x}", str(x)).replace("{y}", str(y))


def check_source(name: str, source: ImagerySource) -> None:
    if not SOURCE_NAME.match(name):
        raise NotConfigured(f"imagery source name {name!r}: use a-z, 0-9, _ and -")
    if not all(p in source.url for p in ("{z}", "{x}", "{y}")):
        raise NotConfigured(f"imagery source {name}: url needs {{z}}, {{x}} and {{y}}")


class TileCache:
    def __init__(self, root: Path) -> None:
        self.root = root

    def _path(self, source: str, z: int, x: int, y: int) -> Path:
        if not SOURCE_NAME.match(source) or not valid_tile(z, x, y):
            raise InvalidInput("bad tile address")
        return self.root / source / str(z) / str(x) / str(y)

    def get(self, source: str, z: int, x: int, y: int, *, max_age_s: float) -> Tile | bool | None:
        """The cached tile; False when the source has no such tile; None when not cached (or stale)."""
        path = self._path(source, z, x, y)
        now = time.time()
        absent = path.with_name(path.name + ".absent")
        try:
            st = path.stat()
        except FileNotFoundError:
            try:
                if now - absent.stat().st_mtime < max_age_s:
                    return False
            except FileNotFoundError:
                pass
            return None
        if now - st.st_mtime >= max_age_s:
            return None
        data = path.read_bytes()
        mime = sniff_image(data)
        if mime is None:  # never written that way; treat as missing
            return None
        return Tile(data=data, mime=mime, fetched_at=st.st_mtime, url="")

    def put(self, source: str, z: int, x: int, y: int, data: bytes) -> None:
        path = self._path(source, z, x, y)
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".part-")
        try:
            with os.fdopen(fd, "wb") as fh:
                fh.write(data)
            os.replace(tmp, path)
        except BaseException:
            Path(tmp).unlink(missing_ok=True)
            raise
        path.with_name(path.name + ".absent").unlink(missing_ok=True)

    def put_absent(self, source: str, z: int, x: int, y: int) -> None:
        path = self._path(source, z, x, y)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.with_name(path.name + ".absent").touch()
        path.unlink(missing_ok=True)


class TileService:
    """Fetches and caches imagery tiles. One per worker process; clients are kept per egress route."""

    def __init__(
        self,
        settings: Settings,
        redis: Redis,
        *,
        cache: TileCache | None = None,
        clients: dict[str, httpx.AsyncClient] | None = None,  # route name → client (tests)
    ) -> None:
        self._settings = settings
        self._redis = redis
        self.cache = cache or TileCache(settings.map_dir / "tiles")
        self._clients: dict[str, httpx.AsyncClient] = dict(clients or {})

    def source(self, name: str) -> ImagerySource:
        source = self._settings.map.imagery.get(name)
        if source is None:
            raise NotConfigured(f"no imagery source {name!r} (HEIMDALL_MAP__IMAGERY)")
        check_source(name, source)
        return source

    def default_source(self) -> str:
        """The first source that holds pictures (elevation sources are asked for by name)."""
        for name, source in self._settings.map.imagery.items():
            if source.encoding == "image":
                return name
        raise NotConfigured("no imagery source is configured (HEIMDALL_MAP__IMAGERY)")

    def cached(self, name: str, z: int, x: int, y: int) -> Tile | bool | None:
        source = self.source(name)
        return self.cache.get(name, z, x, y, max_age_s=source.refresh_days * 86400)

    async def get(self, name: str, z: int, x: int, y: int) -> Tile | None:
        """The tile, from the cache or fetched now; None when the source has none there."""
        source = self.source(name)
        if not valid_tile(z, x, y) or not source.min_zoom <= z <= source.max_zoom:
            raise InvalidInput(f"tile {z}/{x}/{y} is outside source {name}")
        url = tile_url(source, z, x, y)
        hit = self.cache.get(name, z, x, y, max_age_s=source.refresh_days * 86400)
        if hit is False:
            return None
        if isinstance(hit, Tile):
            return Tile(data=hit.data, mime=hit.mime, fetched_at=hit.fetched_at, url=url)
        check_public_url(url)
        client = await self._client(source.route)
        await RateLimiter(
            self._redis,
            f"tiles:{name}",
            RateLimit(rate=source.rate, per_seconds=1, burst=source.burst),
            max_wait_s=30,
        ).acquire()
        try:
            resp = await client.get(
                url, headers={"Accept": "image/avif,image/webp,image/png,image/jpeg;q=0.9"}
            )
        except httpx.TransportError as exc:
            raise SourceUnavailable(f"imagery {name}: {type(exc).__name__}") from None
        if resp.status_code in (204, 404):
            self.cache.put_absent(name, z, x, y)
            return None
        if resp.status_code == 429:
            raise RateLimited(f"imagery {name}: HTTP 429")
        if resp.status_code != 200:
            raise SourceUnavailable(f"imagery {name}: HTTP {resp.status_code}")
        data = resp.content
        if len(data) > source.max_bytes:
            raise SourceUnavailable(f"imagery {name}: tile larger than {source.max_bytes} bytes")
        mime = sniff_image(data)
        if mime is None:
            raise SourceUnavailable(f"imagery {name}: answer is not a PNG, JPEG or WebP image")
        self.cache.put(name, z, x, y, data)
        return Tile(data=data, mime=mime, fetched_at=time.time(), url=url)

    async def _client(self, route_name: str) -> httpx.AsyncClient:
        route = route_for(self._settings, route_name)
        await ensure_route_up(route)  # fail closed: never a direct fallback
        client = self._clients.get(route_name)
        if client is None:
            client = self._clients[route_name] = build_http_client(route, timeout_s=20.0)
        return client

    async def aclose(self) -> None:
        for client in self._clients.values():
            await client.aclose()
        self._clients.clear()
