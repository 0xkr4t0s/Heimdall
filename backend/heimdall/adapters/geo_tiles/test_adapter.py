"""geo_tiles (MG.4): a mosaic of imagery tiles around a point, through ctx.map_tile."""

from __future__ import annotations

import io
from datetime import UTC, datetime

import pytest
from PIL import Image

from heimdall.adapters.base import MapTile
from heimdall.adapters.geo_tiles import ADAPTER
from heimdall.adapters.geo_tiles.adapter import TileMosaic, TilesInput
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput, NotConfigured
from heimdall.core.tilemath import lonlat_to_tile


def _png(colour: tuple[int, int, int], size: int = 256) -> bytes:
    out = io.BytesIO()
    Image.new("RGB", (size, size), colour).save(out, format="PNG")
    return out.getvalue()


def tiles(missing: set[tuple[int, int]] | None = None, size: int = 256):
    def get(source: str | None, z: int, x: int, y: int) -> MapTile | None:
        if (x, y) in (missing or set()):
            return None
        return MapTile(
            source=source or "sat",
            z=z,
            x=x,
            y=y,
            data=_png(((x * 40) % 256, (y * 40) % 256, 90), size),
            mime="image/png",
            url=f"https://t.example.org/{z}/{x}/{y}.png",
            fetched_at=datetime(2026, 12, 18, tzinfo=UTC),
        )

    return get


async def test_mosaic_is_captured_with_tile_provenance() -> None:
    ctx = FakeContext(ADAPTER, tiles=tiles())
    lat, lon = 52.5163, 13.3777
    summary = await ADAPTER.run(ctx, TilesInput(latitude=lat, longitude=lon, zoom=17, span=3))
    cx, cy = lonlat_to_tile(lon, lat, 17)
    assert len(ctx.tile_requests) == 9 and (None, 17, cx, cy) in ctx.tile_requests
    assert summary.evidence == 1 and "3x3 tiles at z17 from sat" in summary.message
    [cap] = ctx.captures
    t = cap["transform"]
    assert t["op"] == "tile_mosaic" and t["source"] == "sat" and t["zoom"] == 17 and len(t["tiles"]) == 9
    assert cap["source_url"] == f"https://t.example.org/17/{cx}/{cy}.png"
    [res] = ctx.results
    assert isinstance(res, TileMosaic) and res.width == res.height == 768 and res.missing == 0
    west, south, east, north = res.bbox
    assert west < lon < east and south < lat < north
    assert 256 <= res.point_px[0] < 512 and 256 <= res.point_px[1] < 512  # in the middle tile
    img = Image.open(io.BytesIO(ctx.blobs[cap["sha256"]]))
    assert img.size == (768, 768)
    assert img.getpixel((384, 384)) == ((cx * 40) % 256, (cy * 40) % 256, 90)


async def test_missing_tiles_stay_grey_and_are_counted() -> None:
    lat, lon = 10.0, 10.0
    cx, cy = lonlat_to_tile(lon, lat, 12)
    ctx = FakeContext(ADAPTER, tiles=tiles(missing={(cx - 1, cy - 1)}, size=512))  # and 512 px tiles
    await ADAPTER.run(ctx, TilesInput(latitude=lat, longitude=lon, zoom=12, span=3, source="sat"))
    [res] = ctx.results
    assert isinstance(res, TileMosaic) and res.missing == 1 and res.tiles == 8
    img = Image.open(io.BytesIO(ctx.blobs[ctx.captures[0]["sha256"]]))
    assert img.getpixel((10, 10)) == (128, 128, 128)
    assert ctx.tile_requests[0][0] == "sat"


async def test_mosaic_wraps_the_antimeridian() -> None:
    ctx = FakeContext(ADAPTER, tiles=tiles())
    await ADAPTER.run(ctx, TilesInput(latitude=0.0, longitude=179.99, zoom=3, span=3))
    assert {x for _s, _z, x, _y in ctx.tile_requests} == {6, 7, 0}


async def test_refuses_even_or_too_wide_span_and_no_tiles() -> None:
    ctx = FakeContext(ADAPTER, tiles=tiles())
    with pytest.raises(InvalidInput, match="odd"):
        await ADAPTER.run(ctx, TilesInput(latitude=0, longitude=0, span=2))
    with pytest.raises(InvalidInput, match="at most"):
        await ADAPTER.run(ctx, TilesInput(latitude=0, longitude=0, span=7))
    empty = FakeContext(ADAPTER, tiles=lambda *_a: None)
    with pytest.raises(InvalidInput, match="no tiles"):
        await ADAPTER.run(empty, TilesInput(latitude=0, longitude=0, span=1))


async def test_unconfigured_source_propagates() -> None:
    def boom(*_a: object) -> MapTile | None:
        raise NotConfigured("no imagery source 'x'")

    with pytest.raises(NotConfigured):
        await ADAPTER.run(
            FakeContext(ADAPTER, tiles=boom), TilesInput(latitude=0, longitude=0, span=1, source="x")
        )
