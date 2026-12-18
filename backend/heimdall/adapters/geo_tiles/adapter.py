"""geo_tiles (MG.4, 13 §6): a mosaic of imagery tiles around a point, captured as evidence.

The geolocation agent and the operator use it to compare a candidate location with the picture, and
a confirmed geolocation's verification bundle cites it. Tiles come from a configured imagery source
(`HEIMDALL_MAP__IMAGERY`) through `ctx.map_tile`, that is through the worker's tile service: its disk
cache, its egress route and its rate limit, which the map in the UI shares. Nothing is emitted to the
graph; the mosaic is a reference image, and its `transform` names every tile, its URL and when it was
fetched, the zoom and the mosaic's extent.

The mosaic is `span`x`span` tiles centred on the tile holding the point; a tile the source doesn't
have is left grey. The point's pixel position in the mosaic is in the result and the transform.
"""

from __future__ import annotations

import asyncio
import io

import PIL
from PIL import Image
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, MapTile, RunContext, RunSummary, load_meta
from heimdall.core.errors import InvalidInput
from heimdall.core.tilemath import lonlat_to_pixel, lonlat_to_tile, tile_bounds

TILE_PX = 256
MISSING_GREY = (128, 128, 128)


class TilesInput(BaseModel):
    latitude: float = Field(ge=-85.05, le=85.05, title="Latitude")
    longitude: float = Field(ge=-180, le=180, title="Longitude")
    zoom: int = Field(default=18, ge=1, le=22, title="Zoom")
    span: int = Field(default=3, ge=1, le=9, title="Tiles per side", description="Odd: 1, 3, 5 …")
    source: str | None = Field(
        default=None, title="Imagery source", description="Default: the first configured"
    )


class TileMosaic(BaseModel):
    sha256: str
    source: str
    zoom: int
    width: int
    height: int
    bbox: list[float]  # west, south, east, north of the mosaic
    point_px: list[float]  # the point's x, y in the mosaic's pixels
    tiles: int
    missing: int


def stitch(tiles: dict[tuple[int, int], MapTile | None], span: int) -> bytes:
    """Lay `tiles` ((col, row) → tile, None for a missing one) on a spanxspan grid; PNG bytes."""
    canvas = Image.new("RGB", (span * TILE_PX, span * TILE_PX), MISSING_GREY)
    for (col, row), tile in tiles.items():
        if tile is None:
            continue
        try:
            with Image.open(io.BytesIO(tile.data)) as img:
                if img.width * img.height > 4096 * 4096:
                    raise InvalidInput("imagery tile too large")
                part = img.convert("RGB")
        except (Image.DecompressionBombError, OSError):
            continue  # an unreadable tile stays grey; the transform still lists it
        if part.size != (TILE_PX, TILE_PX):
            part = part.resize((TILE_PX, TILE_PX), Image.Resampling.LANCZOS)
        canvas.paste(part, (col * TILE_PX, row * TILE_PX))
    out = io.BytesIO()
    canvas.save(out, format="PNG")
    return out.getvalue()


class GeoTiles(Adapter):
    meta = load_meta(__file__)
    Input = TilesInput
    Result = TileMosaic

    async def run(self, ctx: RunContext, inp: TilesInput) -> RunSummary:
        if inp.span % 2 == 0:
            raise InvalidInput("span must be odd, so the point's tile is in the middle")
        if inp.span > int(ctx.config.get("max_span", 5)):
            raise InvalidInput(f"span is at most {ctx.config.get('max_span', 5)} tiles")
        z, half, n = inp.zoom, inp.span // 2, 1 << inp.zoom
        cx, cy = lonlat_to_tile(inp.longitude, inp.latitude, z)
        grid: dict[tuple[int, int], tuple[int, int] | None] = {}
        for row in range(inp.span):
            for col in range(inp.span):
                y = cy - half + row
                grid[(col, row)] = ((cx - half + col) % n, y) if 0 <= y < n else None
        fetched: dict[tuple[int, int], MapTile | None] = {}
        for done, (cell, xy) in enumerate(grid.items(), start=1):
            if ctx.cancelled.is_set():
                raise asyncio.CancelledError
            await ctx.rate.acquire()
            fetched[cell] = None if xy is None else await ctx.map_tile(inp.source, z, xy[0], xy[1])
            await ctx.progress(90 * done / len(grid), f"tile {done}/{len(grid)}")
        tiles = [t for t in fetched.values() if t is not None]
        if not tiles:
            raise InvalidInput(f"the imagery source has no tiles at zoom {z} around this point")
        source = tiles[0].source
        png = await asyncio.to_thread(stitch, fetched, inp.span)

        nw = tile_bounds(z, cx - half, cy - half) if cy - half >= 0 else tile_bounds(z, cx - half, 0)
        se = tile_bounds(z, cx + half, min(cy + half, n - 1))
        bbox = [nw.west, se.south, se.east, nw.north]
        px, py = lonlat_to_pixel(inp.longitude, inp.latitude, z, TILE_PX)
        point = [round(px - (cx - half) * TILE_PX, 1), round(py - (cy - half) * TILE_PX, 1)]
        centre = fetched[(half, half)]
        listed = [
            {
                "col": col,
                "row": row,
                "z": t.z,
                "x": t.x,
                "y": t.y,
                "url": t.url,
                "fetched_at": t.fetched_at.isoformat(),
            }
            for (col, row), t in sorted(fetched.items())
            if t is not None
        ]
        ref = await ctx.capture(
            png,
            mime="image/png",
            source_url=centre.url if centre is not None else tiles[0].url,
            original_name=f"tiles_{source}_z{z}_{inp.latitude:.5f}_{inp.longitude:.5f}.png",
            transform={
                "op": "tile_mosaic",
                "tool": "pillow",
                "tool_version": PIL.__version__,
                "source": source,
                "zoom": z,
                "span": inp.span,
                "center": [inp.longitude, inp.latitude],
                "bbox": bbox,
                "point_px": point,
                "tiles": listed,
            },
        )
        size = inp.span * TILE_PX
        missing = len(grid) - len(tiles)
        await ctx.result(
            TileMosaic(
                sha256=ref.sha256,
                source=source,
                zoom=z,
                width=size,
                height=size,
                bbox=bbox,
                point_px=point,
                tiles=len(tiles),
                missing=missing,
            )
        )
        await ctx.progress(100, f"{len(tiles)} tiles from {source}")
        return RunSummary(
            message=f"{inp.span}x{inp.span} tiles at z{z} from {source}"
            + (f", {missing} missing" if missing else ""),
            results=1,
            evidence=1,
        )
