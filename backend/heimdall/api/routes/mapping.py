"""The map (13 §8, MG.4): the local basemap, its label assets and cached imagery tiles.

The UI makes no third-party requests (12 §10): MapLibre reads everything from here. The basemap is a
local PMTiles file served with range requests. Imagery tiles are served from the worker's cache; on
a miss the API asks the worker's tile service and waits for it, and never calls out itself.
"""

from __future__ import annotations

import asyncio
import re
from typing import Annotated

from fastapi import APIRouter, Path, Response
from fastapi.responses import FileResponse
from pydantic import BaseModel

from heimdall.api.deps import RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.core.errors import AdapterError
from heimdall.core.logging import get_logger
from heimdall.core.tilemath import valid_tile
from heimdall.maps.basemap import MapPaths, basemap_info
from heimdall.maps.tiles import SOURCE_NAME, Tile, TileCache, check_source

router = APIRouter(tags=["map"], dependencies=[RequireOperator])
log = get_logger(module="api.map")

# Tiles and assets change rarely; the browser may keep them, never a shared cache.
ASSET_CACHE = "private, max-age=86400"
TILE_CACHE = "private, max-age=3600"
SPRITE_FILE = re.compile(r"^(?P<flavor>[A-Za-z0-9_-]{1,64})(?P<retina>@2x)?\.(?P<ext>json|png)$")


class BasemapOut(BaseModel):
    url: str  # PMTiles archive, range requests
    min_zoom: int
    max_zoom: int
    bounds: list[float]  # west, south, east, north
    center: list[float]  # lon, lat, zoom
    detail_bbox: list[float] | None  # the area fetched to street level, if any
    build: str | None
    fetched_at: str | None
    glyphs: str | None  # MapLibre glyphs URL template, when label fonts are present
    sprite: str | None  # MapLibre sprite URL prefix without the flavour, when sprites are present
    sprites: list[str]  # flavours present, e.g. ["dark", "light"]


class ImageryOut(BaseModel):
    name: str
    title: str
    attribution: str
    min_zoom: int
    max_zoom: int
    tiles: str  # XYZ URL template


class MapConfig(BaseModel):
    basemap: BasemapOut | None  # None until `heimdall map fetch-basemap` has run
    imagery: list[ImageryOut]
    attribution: str


@router.get("/map/config")
async def get_map_config(state: State) -> MapConfig:
    paths = MapPaths.of(state.settings)
    info = await asyncio.to_thread(basemap_info, paths)
    basemap = None
    if info is not None:
        basemap = BasemapOut(
            url="/api/map/basemap.pmtiles",
            min_zoom=info.min_zoom,
            max_zoom=info.max_zoom,
            bounds=list(info.bounds),
            center=[info.center[0], info.center[1], float(info.center[2])],
            detail_bbox=list(info.detail_bbox) if info.detail_bbox else None,
            build=info.build,
            fetched_at=info.fetched_at,
            glyphs="/api/map/fonts/{fontstack}/{range}.pbf" if info.fonts else None,
            sprite="/api/map/sprites/" if info.sprites else None,
            sprites=info.sprites,
        )
    imagery = []
    for name, source in state.settings.map.imagery.items():
        if source.encoding != "image":
            continue  # elevation tiles (13 §6.3) are data for geo_terrain, not a map layer
        try:
            check_source(name, source)
        except AdapterError as exc:
            log.warning("map.imagery_misconfigured", source=name, error=str(exc))
            continue
        imagery.append(
            ImageryOut(
                name=name,
                title=source.title or name,
                attribution=source.attribution,
                min_zoom=source.min_zoom,
                max_zoom=source.max_zoom,
                tiles=f"/api/map/tiles/{name}/{{z}}/{{x}}/{{y}}",
            )
        )
    return MapConfig(
        basemap=basemap,
        imagery=imagery,
        attribution="© OpenStreetMap contributors · Protomaps" if basemap else "",
    )


@router.get(
    "/map/basemap.pmtiles",
    response_class=FileResponse,
    responses={200: {"content": {"application/octet-stream": {}}}, 206: {"description": "Partial content"}},
)
async def get_basemap(state: State) -> FileResponse:
    path = MapPaths.of(state.settings).basemap
    if not path.is_file():
        raise Problem(404, "no basemap yet: run `heimdall map fetch-basemap`")
    return FileResponse(
        path, media_type="application/octet-stream", headers={"Cache-Control": "private, no-cache"}
    )


@router.get("/map/fonts/{fontstack}/{glyph_range}.pbf", response_class=FileResponse)
async def get_glyphs(state: State, fontstack: str, glyph_range: str) -> FileResponse:
    path = MapPaths.of(state.settings).glyph(fontstack, glyph_range)
    if path is None:
        raise Problem(404, "no such glyph range")
    return FileResponse(path, media_type="application/x-protobuf", headers={"Cache-Control": ASSET_CACHE})


@router.get("/map/sprites/{name}", response_class=FileResponse)
async def get_sprite(state: State, name: str) -> FileResponse:
    m = SPRITE_FILE.match(name)
    path = MapPaths.of(state.settings).sprite(m["flavor"], bool(m["retina"]), m["ext"]) if m else None
    if path is None:
        raise Problem(404, "no such sprite")
    media = "application/json" if name.endswith(".json") else "image/png"
    return FileResponse(path, media_type=media, headers={"Cache-Control": ASSET_CACHE})


TileCoord = Annotated[int, Path(ge=0, le=1 << 24)]


@router.get(
    "/map/tiles/{source}/{z}/{x}/{y}",
    response_class=Response,
    responses={200: {"content": {"image/png": {}, "image/jpeg": {}, "image/webp": {}}}},
)
async def get_tile(
    state: State, source: str, z: Annotated[int, Path(ge=0, le=24)], x: TileCoord, y: TileCoord
) -> Response:
    cfg = state.settings.map.imagery.get(source) if SOURCE_NAME.match(source) else None
    if cfg is None:
        raise Problem(404, f"no imagery source {source!r}")
    if not valid_tile(z, x, y) or not cfg.min_zoom <= z <= cfg.max_zoom:
        raise Problem(404, "tile outside the source's range")
    cache = TileCache(state.settings.map_dir / "tiles")
    max_age = cfg.refresh_days * 86400
    hit = await asyncio.to_thread(cache.get, source, z, x, y, max_age_s=max_age)
    if hit is None:
        try:
            await state.tiles.request(source, z, x, y, timeout_s=state.settings.map.tile_wait_s)
        except TimeoutError:
            raise Problem(504, "the tile service did not answer in time") from None
        except AdapterError as exc:
            raise Problem(503, f"imagery unavailable: {exc}") from None
        except Exception as exc:  # the worker's error, re-raised by arq
            log.warning("map.tile_failed", source=source, z=z, error=type(exc).__name__)
            raise Problem(503, "imagery unavailable") from None
        hit = await asyncio.to_thread(cache.get, source, z, x, y, max_age_s=max_age)
    if hit is False or hit is None:
        return Response(status_code=204, headers={"Cache-Control": TILE_CACHE})
    assert isinstance(hit, Tile)
    return Response(hit.data, media_type=hit.mime, headers={"Cache-Control": TILE_CACHE})
