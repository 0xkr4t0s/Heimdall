"""geo_terrain (MG.12b, GEO-028, 13 §6.1): the skyline a viewpoint sees, from elevation tiles.

For each viewpoint (a point, and a heading and field of view, or the full circle when the heading
is unknown) it works out the skyline from a digital elevation model and captures the rendered view
as evidence; the result carries the skyline as a profile (azimuth, elevation angle, distance and
height of the skyline point). Given a skyline traced on the picture, it also says how well that
trace lies on each viewpoint's skyline and ranks the viewpoints, so a `mountain_skyline` clue can
be tested against candidates and a `viewpoint` constraint (point and heading) derived from the best.

Elevation tiles come only through `ctx.map_tile`, from an imagery source whose `encoding` is
`terrarium` or `mapbox` (`HEIMDALL_MAP__IMAGERY`, 11): the worker's tile service, its disk cache,
its egress route and its rate limit. Nothing is emitted to the graph, and no case media is involved.

The geometry is in `skyline.py`. Limits to know: the model is bare earth (no buildings or trees),
and its ground resolution falls as `max_distance_km` grows, because a view is drawn from at most
`max_tiles` tiles; nearby relief needs a short range.
"""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from typing import Annotated

import numpy as np
import PIL
from numpy.typing import NDArray
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, MapTile, RunContext, RunSummary, load_meta
from heimdall.adapters.geo_terrain import skyline as sk
from heimdall.core.errors import InvalidInput, NotConfigured

MAX_COLUMNS = 2048  # rays per view, and the rendered image's width
PROFILE_POINTS = 360  # the profile in the result is thinned to about this many points

TracePoint = Annotated[list[float], Field(min_length=2, max_length=2)]


class Viewpoint(BaseModel):
    latitude: float = Field(ge=-85.0, le=85.0, title="Latitude")
    longitude: float = Field(ge=-180, le=180, title="Longitude")
    heading: float | None = Field(
        default=None,
        ge=0,
        lt=360,
        title="Heading",
        description="Where the camera points, degrees clockwise from north. Empty: the full circle.",
    )
    label: str | None = Field(default=None, max_length=120, title="Label")


class TerrainInput(BaseModel):
    viewpoints: list[Viewpoint] = Field(
        min_length=1,
        title="Viewpoints",
        description="Each gets a rendered skyline; with a trace they are ranked",
    )
    fov: float = Field(default=60.0, ge=5, le=360, title="Field of view", description="Horizontal, degrees")
    eye_height_m: float = Field(default=2.0, ge=0, le=10_000, title="Eye height above ground (m)")
    max_distance_km: float = Field(default=60.0, ge=1, le=400, title="How far to look (km)")
    trace: list[TracePoint] | None = Field(
        default=None,
        min_length=3,
        max_length=2000,
        title="Traced skyline",
        description="[x, y] points along the skyline in the picture, each 0..1 from the top-left corner",
    )
    aspect: float = Field(default=1.5, gt=0.1, lt=20, title="Picture width / height (for the trace)")
    heading_tolerance: float = Field(
        default=10.0,
        ge=0,
        le=180,
        title="Heading tolerance",
        description="How far off a heading may be, degrees",
    )
    fov_tolerance: float = Field(
        default=0.0,
        ge=0,
        le=0.5,
        title="Field-of-view tolerance",
        description="0.2 tries fields of view ±20%",
    )
    floor_at_sea_level: bool = Field(
        default=True,
        title="Treat everything below sea level as sea",
        description="Off for land below sea level",
    )
    source: str | None = Field(
        default=None, title="Elevation source", description="Default: the configured one"
    )


class TraceMatch(BaseModel):
    rank: int  # 1 = the viewpoint whose skyline the trace fits best
    rmse_deg: float  # how far the trace lies from the skyline, after removing the vertical offset
    score: float  # 0..1; 0 when the trace has no relief to match
    heading: float  # the camera heading that fits best
    vertical_offset_deg: float  # roughly the camera's pitch
    fov: float


class Skyline(BaseModel):
    index: int  # position in the input's viewpoints
    label: str | None
    latitude: float
    longitude: float
    heading: float | None
    az_left: float  # the view's left edge and width, degrees
    az_span: float
    ground_m: float  # terrain height at the viewpoint
    eye_m: float  # eye height above sea level
    source: str
    zoom: int
    resolution_m: float  # ground size of an elevation pixel at the viewpoint
    tiles: int
    missing: int  # tiles the source doesn't have (taken as sea level)
    sha256: str  # the rendered view (PNG evidence)
    width: int
    height: int
    el_top: float  # elevation angle at the view's top and bottom rows
    el_bottom: float
    max_elevation_deg: float
    max_elevation_azimuth: float
    profile: list[list[float]]  # [azimuth, elevation angle, distance m, height m], left to right
    match: TraceMatch | None = None


@dataclass
class _Scene:
    index: int
    vp: Viewpoint
    az_left: float
    az_span: float
    zoom: int
    resolution_m: float
    tiles: list[MapTile]
    missing: int
    horizon: sk.Horizon
    fit: sk.Fit | None = None
    rank: int | None = None


def check_trace(trace: list[list[float]]) -> None:
    xs = [p[0] for p in trace]
    if not all(0 <= v <= 1 for p in trace for v in p):
        raise InvalidInput("trace points are [x, y] with each between 0 and 1")
    if max(xs) - min(xs) < 0.1:
        raise InvalidInput("the traced skyline must span at least a tenth of the picture's width")
    if len(set(xs)) < 3:
        raise InvalidInput("the traced skyline needs at least three points with different x")


def view_span(heading: float | None, inp: TerrainInput) -> tuple[float, float]:
    """The view's left edge and width: the field of view around the heading, widened by the
    tolerances when a trace is to be slid along it; the full circle when the heading is unknown."""
    span = inp.fov
    if inp.trace is not None:
        span = inp.fov * (1 + inp.fov_tolerance) + 2 * inp.heading_tolerance
    if heading is None or span >= 360.0:
        return 0.0, 360.0
    return (heading - span / 2.0) % 360.0, span


def thin_profile(h: sk.Horizon, az_left: float, points: int = PROFILE_POINTS) -> list[list[float]]:
    """About `points` evenly spaced rays; azimuths count on from the left edge (so they may pass 360)."""
    idx = np.unique(np.linspace(0, len(h.azimuths) - 1, min(points, len(h.azimuths))).round().astype(int))
    unwrapped = az_left + (h.azimuths - az_left) % 360.0
    return [
        [
            round(float(unwrapped[i]), 2),
            round(float(h.elevation[i]), 3),
            round(float(h.distance[i])),
            round(float(h.height[i])),
        ]
        for i in idx
    ]


class GeoTerrain(Adapter):
    meta = load_meta(__file__)
    Input = TerrainInput
    Result = Skyline

    async def run(self, ctx: RunContext, inp: TerrainInput) -> RunSummary:
        cfg = ctx.config
        if len(inp.viewpoints) > int(cfg.get("max_viewpoints", 8)):
            raise InvalidInput(f"at most {cfg.get('max_viewpoints', 8)} viewpoints per run")
        if inp.max_distance_km > float(cfg.get("max_distance_km", 200)):
            raise InvalidInput(f"max_distance_km is at most {cfg.get('max_distance_km', 200)}")
        if inp.trace is not None:
            check_trace(inp.trace)
        source = inp.source or str(cfg.get("source", "terrain"))
        await ctx.rate.acquire()

        dist = sk.ray_distances(inp.max_distance_km * 1000.0)
        fetched: dict[tuple[int, int, int], MapTile | None] = {}
        decoded: dict[tuple[int, int, int], NDArray[np.float32]] = {}
        scenes: list[_Scene] = []
        total = len(inp.viewpoints)
        for index, vp in enumerate(inp.viewpoints):
            az_left, az_span = view_span(vp.heading, inp)
            full = az_span >= 360.0
            columns = int(np.clip(round(az_span / 0.05), 256, MAX_COLUMNS))
            azimuths = sk.azimuth_grid(az_left, az_span, columns)
            rays = await asyncio.to_thread(sk.rays, vp.latitude, vp.longitude, azimuths, dist)
            zoom, need = await asyncio.to_thread(
                sk.plan_zoom,
                rays,
                max_zoom=int(cfg.get("max_zoom", 14)),
                min_zoom=int(cfg.get("min_zoom", 7)),
                max_tiles=int(cfg.get("max_tiles", 64)),
            )
            for done, (x, y) in enumerate(sorted(need), start=1):
                if ctx.cancelled.is_set():
                    raise asyncio.CancelledError
                key = (zoom, x, y)
                if key not in fetched:
                    tile = fetched[key] = await ctx.map_tile(source, zoom, x, y)
                    if tile is not None:
                        if tile.encoding not in sk.ENCODINGS:
                            raise NotConfigured(
                                f"imagery source {tile.source!r} is not an elevation source: "
                                "set its encoding to terrarium or mapbox"
                            )
                        decoded[key] = await asyncio.to_thread(sk.decode_tile, tile.data, tile.encoding)
                if done % 8 == 0 or done == len(need):
                    await ctx.progress(
                        85 * (index + done / len(need)) / total,
                        f"viewpoint {index + 1}/{total}: tile {done}/{len(need)}",
                    )
            tiles = {(x, y): decoded.get((zoom, x, y)) for x, y in need}
            origin_x = int(rays.origin[0] * (1 << zoom)) % (1 << zoom)
            dem = sk.Dem(zoom, tiles, ref_x=origin_x, floor_m=0.0 if inp.floor_at_sea_level else None)
            horizon = await asyncio.to_thread(sk.horizon, dem, rays, inp.eye_height_m)
            fit = None
            if inp.trace is not None:
                fit = await asyncio.to_thread(
                    sk.fit_trace,
                    horizon,
                    step=az_span / columns,
                    full_circle=full,
                    trace=inp.trace,
                    fov=inp.fov,
                    aspect=inp.aspect,
                    heading=None if full else vp.heading,
                    tolerance=inp.heading_tolerance,
                    fov_tolerance=inp.fov_tolerance,
                )
            scenes.append(
                _Scene(
                    index=index,
                    vp=vp,
                    az_left=az_left,
                    az_span=az_span,
                    zoom=zoom,
                    resolution_m=dem.resolution_m(vp.latitude),
                    tiles=[t for x, y in sorted(need) if (t := fetched[(zoom, x, y)]) is not None],
                    missing=sum(1 for x, y in need if fetched[(zoom, x, y)] is None),
                    horizon=horizon,
                    fit=fit,
                )
            )

        if inp.trace is not None:
            for rank, scene in enumerate(
                sorted(scenes, key=lambda s: (s.fit.rmse if s.fit else 0.0, s.index)), start=1
            ):
                scene.rank = rank

        for scene in scenes:
            if ctx.cancelled.is_set():
                raise asyncio.CancelledError
            await ctx.result(await self._capture(ctx, inp, scene))
        await ctx.progress(100, f"{total} skyline{'s' if total != 1 else ''}")
        message = f"{total} skyline{'s' if total != 1 else ''} from {scenes[0].tiles[0].source}"
        if inp.trace is not None:
            best = min(scenes, key=lambda s: s.rank or 0)
            name = best.vp.label or f"viewpoint {best.index + 1}"
            off = best.fit.rmse if best.fit else 0.0
            message += f"; the trace fits {name} best (off by {off:.2f}°)"
        return RunSummary(message=message, results=total, evidence=total)

    async def _capture(self, ctx: RunContext, inp: TerrainInput, scene: _Scene) -> Skyline:
        h, fit = scene.horizon, scene.fit
        vp = scene.vp
        overlay = None
        if fit is not None and inp.trace is not None:
            az, el = sk.trace_angles(inp.trace, fit.fov, inp.aspect)
            overlay = (fit.heading + az, el - fit.vertical_offset)
        view = await asyncio.to_thread(
            sk.render, h, az_left=scene.az_left, az_span=scene.az_span, overlay=overlay
        )
        match = None
        if fit is not None:
            match = TraceMatch(
                rank=scene.rank or 0,
                rmse_deg=round(fit.rmse, 4),
                score=round(fit.score, 4),
                heading=round(fit.heading, 2),
                vertical_offset_deg=round(fit.vertical_offset, 3),
                fov=round(fit.fov, 2),
            )
        top = int(np.argmax(h.elevation))
        source = scene.tiles[0].source
        ref = await ctx.capture(
            view.png,
            mime="image/png",
            source_url=scene.tiles[0].url,
            original_name=f"skyline_{source}_z{scene.zoom}_{vp.latitude:.5f}_{vp.longitude:.5f}.png",
            transform={
                "op": "terrain_skyline",
                "tool": "numpy+pillow",
                "tool_version": f"{np.__version__}+{PIL.__version__}",
                "adapter_version": self.meta.version,
                "source": source,
                "encoding": scene.tiles[0].encoding,
                "zoom": scene.zoom,
                "viewpoint": [vp.longitude, vp.latitude],
                "heading": vp.heading,
                "fov": inp.fov,
                "eye_height_m": inp.eye_height_m,
                "max_distance_m": inp.max_distance_km * 1000.0,
                "floor_at_sea_level": inp.floor_at_sea_level,
                "refraction_k": sk.REFRACTION_K,
                "view": {
                    "width": view.width,
                    "height": view.height,
                    "az_left": round(view.az_left, 4),
                    "az_span": round(view.az_span, 4),
                    "el_top": round(view.el_top, 4),
                    "el_bottom": round(view.el_bottom, 4),
                },
                "trace": inp.trace,
                "match": match.model_dump() if match else None,
                "tiles": [
                    {"z": t.z, "x": t.x, "y": t.y, "url": t.url, "fetched_at": t.fetched_at.isoformat()}
                    for t in scene.tiles
                ],
                "missing_tiles": scene.missing,
            },
        )
        return Skyline(
            index=scene.index,
            label=vp.label,
            latitude=vp.latitude,
            longitude=vp.longitude,
            heading=vp.heading,
            az_left=round(view.az_left, 4),
            az_span=round(view.az_span, 4),
            ground_m=round(h.ground, 1),
            eye_m=round(h.eye, 1),
            source=source,
            zoom=scene.zoom,
            resolution_m=round(scene.resolution_m, 1),
            tiles=len(scene.tiles),
            missing=scene.missing,
            sha256=ref.sha256,
            width=view.width,
            height=view.height + sk.AXIS_PX,
            el_top=round(view.el_top, 3),
            el_bottom=round(view.el_bottom, 3),
            max_elevation_deg=round(float(h.elevation[top]), 3),
            max_elevation_azimuth=round(float(h.azimuths[top]), 2),
            profile=thin_profile(h, scene.az_left),
            match=match,
        )
