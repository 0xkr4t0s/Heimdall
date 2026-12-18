"""Skyline geometry for geo_terrain (13 §6.1): pure functions, no I/O.

From a viewpoint, rays go out along each azimuth. Along a ray the terrain's elevation angle (above the
observer's horizontal, with the earth's curvature and standard refraction) is sampled from the
elevation model; the largest angle on the ray is the skyline in that direction. The running maximum
along the ray also tells which stretch of terrain each pixel of a rendered view shows.

Angles are degrees, azimuths clockwise from north, distances and heights metres.
"""

from __future__ import annotations

import io
import math
from collections.abc import Mapping, Sequence
from dataclasses import dataclass

import numpy as np
from numpy.typing import NDArray
from PIL import Image, ImageDraw

from heimdall.core.errors import InvalidInput, ParseError
from heimdall.core.tilemath import MAX_LAT

EARTH_RADIUS_M = 6_371_008.8
# Standard atmospheric refraction: light bends as if the earth's radius were R / (1 - k).
REFRACTION_K = 0.13
EFFECTIVE_RADIUS_M = EARTH_RADIUS_M / (1 - REFRACTION_K)

ENCODINGS = ("terrarium", "mapbox")
PLAN_TILE_PX = 256  # tiles are planned as 256 px ones; 512 px tiles need no more of them

FloatArray = NDArray[np.float64]
Tiles = Mapping[tuple[int, int], NDArray[np.float32] | None]

# --- elevation tiles --------------------------------------------------------------------------------


def decode_tile(data: bytes, encoding: str) -> NDArray[np.float32]:
    """Heights in metres from one elevation tile (a lossless RGB image, 256 or 512 px square).

    `terrarium`: (R·256 + G + B/256) - 32768. `mapbox` (Terrain-RGB): -10000 + (R·65536 + G·256 + B)·0.1.
    """
    if encoding not in ENCODINGS:
        raise ParseError(f"unknown elevation encoding {encoding!r}")
    try:
        with Image.open(io.BytesIO(data)) as img:
            if img.format not in ("PNG", "WEBP"):
                raise ParseError(f"elevation tile is {img.format}, which is lossy; need PNG or WebP")
            if img.width != img.height or img.width not in (256, 512):
                raise ParseError(f"elevation tile is {img.width}x{img.height}; need 256 or 512 px square")
            rgb = np.asarray(img.convert("RGB"), dtype=np.float64)
    except (Image.DecompressionBombError, OSError) as exc:
        raise ParseError(f"elevation tile unreadable: {type(exc).__name__}") from None
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    if encoding == "terrarium":
        heights = r * 256.0 + g + b / 256.0 - 32768.0
    else:
        heights = -10000.0 + (r * 65536.0 + g * 256.0 + b) * 0.1
    return heights.astype(np.float32)


def encode_terrarium(heights: NDArray[np.floating]) -> bytes:
    """A terrarium PNG of `heights` (metres, square array). Used by tests and fixtures."""
    v = np.clip(np.asarray(heights, dtype=np.float64) + 32768.0, 0, 65535.996)
    rgb = np.stack([np.floor(v / 256), np.floor(v % 256), np.floor((v - np.floor(v)) * 256)], axis=-1)
    out = io.BytesIO()
    Image.fromarray(rgb.astype(np.uint8), "RGB").save(out, format="PNG", compress_level=1)
    return out.getvalue()


def world_fraction(lat: FloatArray, lon: FloatArray) -> tuple[FloatArray, FloatArray]:
    """Web Mercator position as fractions of the world square: x from the antimeridian east, y from
    the northern edge south. Longitudes wrap; latitudes clamp to the Mercator limit."""
    lat = np.clip(lat, -MAX_LAT, MAX_LAT)
    fx = ((lon + 180.0) / 360.0) % 1.0
    fy = (1.0 - np.arcsinh(np.tan(np.radians(lat))) / math.pi) / 2.0
    return fx, fy


PLAN_CELLS = 5  # points are binned to cells of 1/32 of a tile at the deepest zoom before planning


def plan_cells(fx: FloatArray, fy: FloatArray, zoom: int) -> NDArray[np.int64]:
    """The distinct cells (x · n + y at zoom `zoom`) that hold the points."""
    n = 1 << zoom
    x = np.floor((fx % 1.0) * n).astype(np.int64)
    y = np.clip(np.floor(fy * n), 0, n - 1).astype(np.int64)
    return np.unique(x * n + y)


def tiles_needed(cells: NDArray[np.int64], cell_zoom: int, z: int) -> set[tuple[int, int]]:
    """The tiles at zoom `z` that hold the cells, and their neighbours where a cell is close
    enough to an edge for interpolation between pixel centres to reach across it."""
    n, shift = 1 << cell_zoom, cell_zoom - z
    x, y = cells // n, cells % n
    pad = max(1, math.ceil(0.75 * (1 << shift) / PLAN_TILE_PX))  # 0.75 px, in cells
    keys: list[NDArray[np.int64]] = []
    for dx in (-pad, pad):
        for dy in (-pad, pad):
            tx = ((x + dx) % n) >> shift
            ty = np.clip(y + dy, 0, n - 1) >> shift
            keys.append(np.unique(tx * (1 << z) + ty))
    return {(int(k) >> z, int(k) & ((1 << z) - 1)) for k in np.unique(np.concatenate(keys))}


class Dem:
    """Elevation tiles of one zoom laid out as one array around a reference tile column, so the
    antimeridian is no seam. A tile the source doesn't have counts as sea level."""

    def __init__(self, z: int, tiles: Tiles, *, ref_x: int, floor_m: float | None = 0.0) -> None:
        present = {k: v for k, v in tiles.items() if v is not None}
        if not present:
            raise InvalidInput("the elevation source has no tiles here")
        sizes = {v.shape for v in present.values()}
        if len(sizes) != 1:
            raise ParseError("elevation tiles differ in size")
        self.z, self.n = z, 1 << z
        self.tile_px = next(iter(sizes))[0]
        self._ref_x = ref_x
        rel = {k: self._rel(k[0]) for k in tiles}
        self._x0 = min(rel.values())
        self._y0 = min(y for _x, y in tiles)
        cols = max(rel.values()) - self._x0 + 1
        rows = max(y for _x, y in tiles) - self._y0 + 1
        px = self.tile_px
        self._grid = np.zeros((rows * px, cols * px), dtype=np.float32)
        for (x, y), tile in present.items():
            r, c = (y - self._y0) * px, (rel[(x, y)] - self._x0) * px
            self._grid[r : r + px, c : c + px] = tile
        if floor_m is not None:
            np.maximum(self._grid, floor_m, out=self._grid)

    def _rel(self, x: int) -> int:
        half = self.n // 2
        return (x - self._ref_x + half) % self.n - half

    def sample(self, fx: FloatArray, fy: FloatArray) -> NDArray[np.float32]:
        """Heights at world fractions, bilinear between pixel centres."""
        size = self.n * self.tile_px
        half = size / 2.0
        col = (fx * size - self._ref_x * self.tile_px + half) % size - half - self._x0 * self.tile_px - 0.5
        row = fy * size - self._y0 * self.tile_px - 0.5
        h, w = self._grid.shape
        col = np.clip(col, 0, w - 1)
        row = np.clip(row, 0, h - 1)
        c0 = np.minimum(np.floor(col).astype(np.intp), w - 2) if w > 1 else np.zeros(col.shape, np.intp)
        r0 = np.minimum(np.floor(row).astype(np.intp), h - 2) if h > 1 else np.zeros(row.shape, np.intp)
        tc, tr = col - c0, row - r0
        g = self._grid
        top = g[r0, c0] * (1 - tc) + g[r0, c0 + 1] * tc
        bottom = g[r0 + 1, c0] * (1 - tc) + g[r0 + 1, c0 + 1] * tc
        return (top * (1 - tr) + bottom * tr).astype(np.float32)

    def resolution_m(self, lat: float) -> float:
        """Ground size of one elevation pixel at this latitude."""
        return 2 * math.pi * 6_378_137.0 * math.cos(math.radians(lat)) / (self.n * self.tile_px)


# --- rays -------------------------------------------------------------------------------------------


def ray_distances(
    max_m: float, *, start_m: float = 80.0, floor_step_m: float = 20.0, growth: float = 0.004
) -> FloatArray:
    """Sample distances along a ray: steps of `floor_step_m` close by, then `growth` of the distance,
    so angular error stays level with range."""
    out = [start_m]
    while out[-1] < max_m:
        out.append(out[-1] + max(floor_step_m, out[-1] * growth))
    out[-1] = max_m
    return np.asarray(out)


def azimuth_grid(start: float, span: float, count: int) -> FloatArray:
    """`count` azimuths across `span` degrees from `start`: the centres of equal cells."""
    step = span / count
    return np.asarray((start + (np.arange(count) + 0.5) * step) % 360.0, dtype=np.float64)


def cast(lat: float, lon: float, azimuths: FloatArray, dist: FloatArray) -> tuple[FloatArray, FloatArray]:
    """Where each ray is at each distance (great circles on the sphere): (azimuth, distance) grids
    of latitude and longitude."""
    phi, theta = math.radians(lat), np.radians(azimuths)[:, None]
    delta = (dist / EARTH_RADIUS_M)[None, :]
    sin_lat = math.sin(phi) * np.cos(delta) + math.cos(phi) * np.sin(delta) * np.cos(theta)
    lat2 = np.arcsin(np.clip(sin_lat, -1, 1))
    lon2 = math.radians(lon) + np.arctan2(
        np.sin(theta) * np.sin(delta) * math.cos(phi), np.cos(delta) - math.sin(phi) * sin_lat
    )
    return np.degrees(lat2), (np.degrees(lon2) + 180.0) % 360.0 - 180.0


def elevation_angle(height: FloatArray, eye: float, dist: FloatArray) -> FloatArray:
    """The angle above the observer's horizontal of a point `height` m above sea level at ground
    distance `dist`, seen from `eye` m above sea level, on the refraction-adjusted sphere."""
    delta = dist / EFFECTIVE_RADIUS_M
    r = EFFECTIVE_RADIUS_M + height
    return np.degrees(np.arctan2(r * np.cos(delta) - (EFFECTIVE_RADIUS_M + eye), r * np.sin(delta)))


@dataclass(frozen=True)
class Horizon:
    """What one viewpoint sees."""

    azimuths: FloatArray  # (A,) ray directions
    dist: FloatArray  # (D,) sample distances
    cover: NDArray[np.float32]  # (A, D) running maximum of the elevation angle along each ray
    elevation: FloatArray  # (A,) the skyline: the largest elevation angle on each ray
    distance: FloatArray  # (A,) how far the skyline point is
    height: FloatArray  # (A,) the skyline point's height above sea level
    ground: float  # terrain height under the observer
    eye: float  # the observer's eye above sea level


@dataclass(frozen=True)
class Rays:
    azimuths: FloatArray
    dist: FloatArray
    fx: FloatArray  # (A, D) world fractions of every sample
    fy: FloatArray
    origin: tuple[float, float]  # the viewpoint's world fraction


def rays(lat: float, lon: float, azimuths: FloatArray, dist: FloatArray) -> Rays:
    la, lo = cast(lat, lon, azimuths, dist)
    fx, fy = world_fraction(la, lo)
    ox, oy = world_fraction(np.asarray([lat]), np.asarray([lon]))
    return Rays(azimuths=azimuths, dist=dist, fx=fx, fy=fy, origin=(float(ox[0]), float(oy[0])))


def plan_zoom(r: Rays, *, max_zoom: int, min_zoom: int, max_tiles: int) -> tuple[int, set[tuple[int, int]]]:
    """The deepest zoom at which the view needs at most `max_tiles` tiles, and those tiles."""
    cell_zoom = max_zoom + PLAN_CELLS
    cells = plan_cells(np.append(r.fx.ravel(), r.origin[0]), np.append(r.fy.ravel(), r.origin[1]), cell_zoom)
    for z in range(max_zoom, min_zoom - 1, -1):
        need = tiles_needed(cells, cell_zoom, z)
        if len(need) <= max_tiles:
            return z, need
    raise InvalidInput(
        f"this view needs more than {max_tiles} elevation tiles even at zoom {min_zoom}; "
        "shorten max_distance_km or narrow the view"
    )


def horizon(dem: Dem, r: Rays, eye_height_m: float) -> Horizon:
    ground = float(dem.sample(np.asarray([r.origin[0]]), np.asarray([r.origin[1]]))[0])
    eye = ground + eye_height_m
    heights = dem.sample(r.fx, r.fy).astype(np.float64)
    angles = elevation_angle(heights, eye, r.dist[None, :])
    best = np.argmax(angles, axis=1)
    rows = np.arange(len(r.azimuths))
    return Horizon(
        azimuths=r.azimuths,
        dist=r.dist,
        cover=np.maximum.accumulate(angles, axis=1).astype(np.float32),
        elevation=angles[rows, best],
        distance=r.dist[best],
        height=heights[rows, best],
        ground=ground,
        eye=eye,
    )


# --- a traced skyline -------------------------------------------------------------------------------


def trace_angles(
    trace: Sequence[Sequence[float]], fov: float, aspect: float
) -> tuple[FloatArray, FloatArray]:
    """A skyline traced on a picture, as angles from the optical axis.

    `trace` is [x, y] points in the picture, each 0..1 from the top-left corner. `fov` is the
    picture's horizontal field of view and `aspect` its width / height. Up to 120° the picture is
    taken as a level pinhole view; wider, as a panorama with azimuth linear in x.
    Returns (azimuth offsets, elevations), ordered left to right.
    """
    pts = np.asarray(sorted({(float(x), float(y)) for x, y in trace}), dtype=np.float64)
    u, v = pts[:, 0] - 0.5, (0.5 - pts[:, 1]) / aspect  # right and up, in picture widths
    if fov <= 120.0:
        f = 0.5 / math.tan(math.radians(fov) / 2.0)
        az, el = np.degrees(np.arctan2(u, f)), np.degrees(np.arctan2(v, np.hypot(u, f)))
    else:
        az, el = u * fov, v * fov
    az, first = np.unique(az, return_index=True)
    return az, el[first]


@dataclass(frozen=True)
class Fit:
    """How well a traced skyline lies on a viewpoint's skyline, at the best heading."""

    rmse: float  # degrees, after removing the vertical offset
    score: float  # 0..1: 1 - rmse / the trace's own relief; 0 for a featureless trace
    heading: float  # the camera heading that fits best
    vertical_offset: float  # degrees the trace sits above the terrain: the camera's pitch, roughly
    fov: float  # the field of view that fitted


def fit_trace(
    h: Horizon,
    *,
    step: float,
    full_circle: bool,
    trace: Sequence[Sequence[float]],
    fov: float,
    aspect: float,
    heading: float | None,
    tolerance: float,
    fov_tolerance: float = 0.0,
) -> Fit:
    """Slide the trace along the skyline in `step`-degree shifts (the skyline's own spacing) and
    keep the heading, within `tolerance` of `heading`, where it lies closest. The trace may sit
    higher or lower as a whole (the camera's pitch is unknown); only its shape counts."""
    best: Fit | None = None
    scales = [1.0] if fov_tolerance <= 0 else list(np.linspace(1 - fov_tolerance, 1 + fov_tolerance, 5))
    start = (float(h.azimuths[0]) - step / 2.0) % 360.0  # left edge of the first cell
    sky = h.elevation
    for scale in scales:
        az, el = trace_angles(trace, fov * scale, aspect)
        n = max(2, round(float(az[-1] - az[0]) / step))
        if n > len(sky):
            continue
        wanted = az[0] + (np.arange(n) + 0.5) * (az[-1] - az[0]) / n
        t = np.interp(wanted, az, el)
        t0 = t - t.mean()
        relief = float(np.sqrt(np.mean(t0**2)))
        line = np.concatenate([sky, sky[: n - 1]]) if full_circle else sky
        windows = np.lib.stride_tricks.sliding_window_view(line, n)
        offsets = windows.mean(axis=1)
        rmse = np.sqrt(np.mean((windows - offsets[:, None] - t0[None, :]) ** 2, axis=1))
        headings = (start + np.arange(len(rmse)) * step - az[0]) % 360.0
        if heading is not None:
            off = np.abs((headings - heading + 180.0) % 360.0 - 180.0)
            rmse = np.where(off <= tolerance + step, rmse, np.inf)
        k = int(np.argmin(rmse))
        if not np.isfinite(rmse[k]):
            continue
        if best is None or rmse[k] < best.rmse:
            score = 0.0 if relief < 0.05 else max(0.0, 1.0 - float(rmse[k]) / relief)
            best = Fit(
                rmse=float(rmse[k]),
                score=score,
                heading=float(headings[k]),
                vertical_offset=float(t.mean() - offsets[k]),
                fov=fov * scale,
            )
    if best is None:
        raise InvalidInput("the traced skyline is wider than the view it is compared with")
    return best


# --- the rendered view ------------------------------------------------------------------------------

SKY = (226, 232, 240)
NEAR, FAR = 52.0, 196.0  # terrain grey by distance, near to far
EDGE = (20, 24, 32)
TRACE = (220, 38, 38)
AXIS_PX = 16


@dataclass(frozen=True)
class View:
    png: bytes
    width: int
    height: int  # of the view itself; the PNG adds an azimuth scale of AXIS_PX below
    az_left: float
    az_span: float
    el_top: float
    el_bottom: float


def render(
    h: Horizon, *, az_left: float, az_span: float, overlay: tuple[FloatArray, FloatArray] | None
) -> View:
    """The view as an image: one column per ray, equal angles per pixel both ways, terrain shaded
    by distance (far is lighter) with ridge lines where the distance jumps. `overlay` is a traced
    skyline as (azimuths, elevations), drawn in red."""
    width = len(h.azimuths)
    per_px = az_span / width
    lo, hi = float(h.elevation.min()), float(h.elevation.max())
    if overlay is not None and len(overlay[1]):
        lo, hi = min(lo, float(overlay[1].min())), max(hi, float(overlay[1].max()))
    margin = max(1.0, 0.2 * (hi - lo))
    top, bottom = hi + margin, lo - 2 * margin
    height = int(np.clip(round((top - bottom) / per_px), 160, 1024))
    v_per_px = (top - bottom) / height
    row_angles = top - (np.arange(height) + 0.5) * v_per_px  # top row first

    # For each pixel, the first sample along its ray whose running maximum reaches the pixel's angle.
    hit = np.empty((height, width), dtype=np.intp)
    ascending = row_angles[::-1]
    for col in range(width):
        hit[::-1, col] = np.searchsorted(h.cover[col], ascending, side="left")
    samples = len(h.dist)
    sky = hit >= samples
    d = h.dist[np.minimum(hit, samples - 1)]
    shade = NEAR + (FAR - NEAR) * np.log(d / h.dist[0]) / math.log(h.dist[-1] / h.dist[0])
    rgb = np.repeat(shade[..., None], 3, axis=2)
    rgb[sky] = SKY
    # A ridge line: terrain with sky, or much farther terrain, right above it.
    ridge = ~sky & (np.roll(sky, 1, axis=0) | (np.roll(d, 1, axis=0) > d * 1.2))
    ridge[0, :] = False
    rgb[ridge] = EDGE

    canvas = Image.new("RGB", (width, height + AXIS_PX), (255, 255, 255))
    canvas.paste(Image.fromarray(rgb.astype(np.uint8), "RGB"), (0, 0))
    draw = ImageDraw.Draw(canvas)
    if overlay is not None and len(overlay[0]) > 1:
        xs = ((overlay[0] - az_left) % 360.0) / per_px
        ys = (top - overlay[1]) / v_per_px
        draw.line([(float(x), float(y)) for x, y in zip(xs, ys, strict=True)], fill=TRACE, width=2)
    tick = 5 if az_span <= 60 else 10 if az_span <= 180 else 30
    first = math.ceil(az_left / tick) * tick
    for k in range(int(az_span // tick) + 1):
        az = first + k * tick
        x = (az - az_left) / per_px
        if x >= width:
            break
        draw.line([(x, height), (x, height + 4)], fill=EDGE)
        draw.text((x + 2, height + 3), f"{az % 360:.0f}°", fill=EDGE)
    out = io.BytesIO()
    canvas.save(out, format="PNG", optimize=True)
    return View(
        png=out.getvalue(),
        width=width,
        height=height,
        az_left=az_left % 360.0,
        az_span=az_span,
        el_top=top,
        el_bottom=bottom,
    )
