"""The map (MG.4, GEO-003 part) through the real app and Redis: basemap and asset routes, imagery
tiles from the cache, the worker's tile service and the API → worker request. No network."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import httpx
import pytest
from arq.connections import ArqRedis, RedisSettings, create_pool
from arq.worker import Worker, func
from fastapi import FastAPI

from heimdall.adapters.registry import Registry
from heimdall.api.app import create_app
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings, get_settings
from heimdall.core.db import Database
from heimdall.core.errors import RateLimited, SourceUnavailable
from heimdall.jobs.queue import TILE_TASK, ArqTileRequester, arq_queue
from heimdall.maps.basemap import MapPaths
from heimdall.maps.tiles import TileCache, TileService
from heimdall.workers.worker import fetch_tile_task
from tests.integration.conftest import REDIS_URL
from tests.integration.helpers import InlineEnqueuer
from tests.unit.test_maps import PNG, build_source

PASSWORD = "correct horse battery staple"
JPEG = b"\xff\xd8\xff\xe0" + b"\x00" * 64


@pytest.fixture
def map_settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, settings: Settings) -> Settings:
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct": {}}')
    monkeypatch.setenv(
        "HEIMDALL_MAP__IMAGERY",
        '{"terrain": {"url": "https://dem.example.org/{z}/{x}/{y}.png", "route": "direct", "max_zoom": 15,'
        ' "encoding": "terrarium"},'
        ' "sat": {"url": "https://tiles.example.org/{z}/{y}/{x}.jpg", "route": "direct", "max_zoom": 18,'
        ' "title": "Satellite", "attribution": "Example imagery", "rate": 100, "burst": 100}}',
    )
    get_settings.cache_clear()
    return get_settings()


class FakeTiles:
    """Stands in for the worker: writes the tile into the cache (or not) when asked."""

    def __init__(self, settings: Settings, outcome: str = "ok") -> None:
        self.cache = TileCache(settings.map_dir / "tiles")
        self.outcome = outcome
        self.calls: list[tuple[str, int, int, int]] = []

    async def request(self, source: str, z: int, x: int, y: int, *, timeout_s: float) -> bool:
        self.calls.append((source, z, x, y))
        if self.outcome == "ok":
            self.cache.put(source, z, x, y, JPEG)
            return True
        if self.outcome == "absent":
            self.cache.put_absent(source, z, x, y)
            return False
        if self.outcome == "timeout":
            raise TimeoutError
        raise SourceUnavailable("imagery sat: HTTP 502")


@pytest.fixture
async def client(
    map_settings: Settings, db: Database, redis: Any
) -> AsyncIterator[tuple[httpx.AsyncClient, FakeTiles]]:
    import pyotp

    async with db.session() as s, s.begin():
        op = await create_operator(s, username="operator", password=PASSWORD)
    tiles = FakeTiles(map_settings)
    app: FastAPI = create_app(
        map_settings, registry=Registry([], environ={}), enqueuer=InlineEnqueuer(), tiles=tiles
    )
    async with app.router.lifespan_context(app):
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as c:
            r = await c.post(
                "/api/auth/login",
                json={"username": "operator", "password": PASSWORD, "totp": pyotp.TOTP(op.totp_secret).now()},
            )
            assert r.status_code == 200
            yield c, tiles


async def test_map_routes_need_sign_in(map_settings: Settings, db: Database, redis: Any) -> None:
    app = create_app(
        map_settings,
        registry=Registry([], environ={}),
        enqueuer=InlineEnqueuer(),
        tiles=FakeTiles(map_settings),
    )
    async with app.router.lifespan_context(app):
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as c:
            for url in ("/api/map/config", "/api/map/basemap.pmtiles", "/api/map/tiles/sat/1/0/0"):
                assert (await c.get(url)).status_code == 401


async def test_config_without_basemap(client: tuple[httpx.AsyncClient, FakeTiles]) -> None:
    c, _ = client
    body = (await c.get("/api/map/config")).json()
    assert body["basemap"] is None
    assert body["imagery"] == [
        {
            "name": "sat",
            "title": "Satellite",
            "attribution": "Example imagery",
            "min_zoom": 0,
            "max_zoom": 18,
            "tiles": "/api/map/tiles/sat/{z}/{x}/{y}",
        }
    ]
    r = await c.get("/api/map/basemap.pmtiles")
    assert r.status_code == 404 and "fetch-basemap" in r.json()["detail"]


async def test_basemap_with_range_requests_and_assets(
    client: tuple[httpx.AsyncClient, FakeTiles], map_settings: Settings
) -> None:
    c, _ = client
    paths = MapPaths.of(map_settings)
    paths.root.mkdir(parents=True, exist_ok=True)
    build_source(paths.basemap, max_zoom=8)
    (paths.fonts / "Noto Sans Regular").mkdir(parents=True)
    (paths.fonts / "Noto Sans Regular" / "0-255.pbf").write_bytes(b"glyphs")
    paths.sprites.mkdir(parents=True)
    (paths.sprites / "dark.json").write_text('{"a": {}}')
    (paths.sprites / "dark@2x.png").write_bytes(PNG)

    cfg = (await c.get("/api/map/config")).json()
    bm = cfg["basemap"]
    assert bm["url"] == "/api/map/basemap.pmtiles" and (bm["min_zoom"], bm["max_zoom"]) == (0, 8)
    assert bm["glyphs"] == "/api/map/fonts/{fontstack}/{range}.pbf" and bm["sprites"] == ["dark"]
    assert "OpenStreetMap" in cfg["attribution"]

    r = await c.get(bm["url"], headers={"Range": "bytes=0-126"})
    assert r.status_code == 206 and r.content[:7] == b"PMTiles" and len(r.content) == 127
    assert r.headers["content-range"].startswith("bytes 0-126/")

    r = await c.get("/api/map/fonts/Noto Sans Regular,Arial Unicode MS Regular/0-255.pbf")
    assert r.status_code == 200 and r.content == b"glyphs" and "private" in r.headers["cache-control"]
    assert (await c.get("/api/map/fonts/Noto Sans Regular/256-511.pbf")).status_code == 404
    assert (await c.get("/api/map/fonts/..%2F..%2Fbasemap/0-255.pbf")).status_code == 404
    assert (await c.get("/api/map/sprites/dark.json")).json() == {"a": {}}
    r = await c.get("/api/map/sprites/dark@2x.png")
    assert r.status_code == 200 and r.headers["content-type"] == "image/png"
    assert (await c.get("/api/map/sprites/dark.svg")).status_code == 404
    assert (await c.get("/api/map/sprites/..%2Fbasemap.json")).status_code == 404


async def test_tiles_from_cache_then_from_the_worker(client: tuple[httpx.AsyncClient, FakeTiles]) -> None:
    c, tiles = client
    r = await c.get("/api/map/tiles/sat/3/1/2")
    assert r.status_code == 200 and r.headers["content-type"] == "image/jpeg" and r.content == JPEG
    assert tiles.calls == [("sat", 3, 1, 2)]
    r = await c.get("/api/map/tiles/sat/3/1/2")
    assert r.status_code == 200 and tiles.calls == [("sat", 3, 1, 2)]  # served from the cache

    tiles.outcome = "absent"
    assert (await c.get("/api/map/tiles/sat/3/1/3")).status_code == 204
    tiles.outcome = "timeout"
    assert (await c.get("/api/map/tiles/sat/3/1/4")).status_code == 504
    tiles.outcome = "error"
    r = await c.get("/api/map/tiles/sat/3/1/5")
    assert r.status_code == 503 and "502" in r.json()["detail"]


async def test_tile_requests_outside_the_source(client: tuple[httpx.AsyncClient, FakeTiles]) -> None:
    c, tiles = client
    assert (await c.get("/api/map/tiles/nope/3/1/2")).status_code == 404
    assert (await c.get("/api/map/tiles/sat/19/1/2")).status_code == 404  # above max_zoom
    assert (await c.get("/api/map/tiles/sat/3/8/2")).status_code == 404  # x outside z3
    assert (await c.get("/api/map/tiles/..%2F..%2Fx/3/1/2")).status_code == 404
    assert tiles.calls == []


# ---------- the worker's tile service ----------


def imagery_server(answers: dict[str, httpx.Response]) -> tuple[httpx.AsyncClient, list[str]]:
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(str(request.url))
        return answers.get(str(request.url), httpx.Response(404))

    return httpx.AsyncClient(transport=httpx.MockTransport(handler)), seen


async def test_tile_service_fetches_caches_and_marks_absent(map_settings: Settings, redis: Any) -> None:
    http, seen = imagery_server(
        {
            "https://tiles.example.org/3/2/1.jpg": httpx.Response(200, content=JPEG),
            "https://tiles.example.org/3/2/2.jpg": httpx.Response(200, content=b"<html>blocked</html>"),
            "https://tiles.example.org/3/2/3.jpg": httpx.Response(429),
            "https://tiles.example.org/3/2/4.jpg": httpx.Response(200, content=JPEG + b"\x00" * 3_000_000),
        }
    )
    svc = TileService(map_settings, redis, clients={"direct": http})
    tile = await svc.get("sat", 3, 1, 2)
    assert (
        tile is not None and tile.mime == "image/jpeg" and tile.url == "https://tiles.example.org/3/2/1.jpg"
    )
    again = await svc.get("sat", 3, 1, 2)
    assert again is not None and again.data == JPEG and len(seen) == 1  # cached
    assert await svc.get("sat", 3, 0, 0) is None  # 404 → absent, remembered
    assert await svc.get("sat", 3, 0, 0) is None and len(seen) == 2
    with pytest.raises(SourceUnavailable, match="not a PNG"):
        await svc.get("sat", 3, 2, 2)
    with pytest.raises(RateLimited):
        await svc.get("sat", 3, 3, 2)
    with pytest.raises(SourceUnavailable, match="larger"):
        await svc.get("sat", 3, 4, 2)
    assert await redis.exists("ratelimit:tiles:sat")  # every fetch took a token of the source's bucket
    await svc.aclose()


async def test_elevation_source_is_no_map_layer_and_never_the_default(
    client: tuple[httpx.AsyncClient, FakeTiles], map_settings: Settings, redis: Any
) -> None:
    """An imagery source with an elevation encoding (13 §6.1) serves geo_terrain through the same
    tile service; the map isn't offered it and `ctx.map_tile(None, ...)` doesn't pick it."""
    c, _ = client
    assert [i["name"] for i in (await c.get("/api/map/config")).json()["imagery"]] == ["sat"]
    http, seen = imagery_server({"https://dem.example.org/9/266/180.png": httpx.Response(200, content=PNG)})
    svc = TileService(map_settings, redis, clients={"direct": http})
    try:
        assert svc.default_source() == "sat"  # though `terrain` is configured first
        assert svc.source("terrain").encoding == "terrarium" and svc.source("sat").encoding == "image"
        tile = await svc.get("terrain", 9, 266, 180)
        assert (
            tile is not None
            and tile.mime == "image/png"
            and seen == ["https://dem.example.org/9/266/180.png"]
        )
        assert await redis.exists("ratelimit:tiles:terrain")
    finally:
        await svc.aclose()


async def test_api_asks_the_worker_through_arq(map_settings: Settings, redis: Any) -> None:
    http, seen = imagery_server({"https://tiles.example.org/5/9/7.jpg": httpx.Response(200, content=JPEG)})
    svc = TileService(map_settings, redis, clients={"direct": http})
    pool: ArqRedis = await create_pool(RedisSettings.from_dsn(REDIS_URL))

    class D:
        tiles = svc

    worker = Worker(
        functions=[func(fetch_tile_task, name=TILE_TASK, keep_result=10, max_tries=1)],
        queue_name=arq_queue("default"),
        redis_pool=pool,
        burst=True,
        poll_delay=0.05,
        ctx={"deps": D()},
        handle_signals=False,
    )
    try:
        requester = ArqTileRequester(pool)
        ask = asyncio.create_task(requester.request("sat", 5, 7, 9, timeout_s=10))
        twin = asyncio.create_task(requester.request("sat", 5, 7, 9, timeout_s=10))  # shares the job
        await asyncio.sleep(0.2)
        await worker.main()
        assert await ask is True and await twin is True
        assert seen == ["https://tiles.example.org/5/9/7.jpg"]
        assert TileCache(map_settings.map_dir / "tiles").get("sat", 5, 7, 9, max_age_s=60)
    finally:
        await worker.close()
        await pool.aclose()
        await svc.aclose()
