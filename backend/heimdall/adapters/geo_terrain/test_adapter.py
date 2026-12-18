"""geo_terrain (MG.12b, GEO-028): skylines from elevation tiles, through ctx.map_tile only.

The elevation tiles here are synthetic: terrarium PNGs cut from a height function of latitude and
longitude, so the skyline the adapter renders can be checked against the one geometry gives.
"""

from __future__ import annotations

import asyncio
import io
import math
from collections.abc import Callable
from datetime import UTC, datetime

import numpy as np
import pytest
from PIL import Image

from heimdall.adapters.base import MapTile
from heimdall.adapters.geo_terrain import ADAPTER
from heimdall.adapters.geo_terrain import skyline as sk
from heimdall.adapters.geo_terrain.adapter import Skyline, TerrainInput, Viewpoint
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput, NotConfigured, ParseError

Heights = Callable[[np.ndarray, np.ndarray], np.ndarray]  # (lat, lon) grids → metres
M_PER_DEG = math.pi * sk.EARTH_RADIUS_M / 180.0
_PNG: dict[tuple[Heights, int, int, int], bytes] = {}  # tiles already cut, shared by the tests


def synthetic(
    heights: Heights, *, encoding: str = "terrarium", missing: set[tuple[int, int, int]] | None = None
):
    """A tile source whose tiles sample `heights` at their pixel centres."""

    def get(source: str | None, z: int, x: int, y: int) -> MapTile | None:
        if (z, x, y) in (missing or set()):
            return None
        data = _PNG.get((heights, z, x, y))
        if data is None:
            n = 1 << z
            fx = (x + (np.arange(256) + 0.5) / 256) / n
            fy = (y + (np.arange(256) + 0.5) / 256) / n
            lon = fx * 360.0 - 180.0
            lat = np.degrees(np.arctan(np.sinh(math.pi * (1 - 2 * fy))))
            grid = heights(lat[:, None] + 0 * lon[None, :], lon[None, :] + 0 * lat[:, None])
            data = _PNG[(heights, z, x, y)] = sk.encode_terrarium(grid)
        return MapTile(
            source=source or "terrain",
            z=z,
            x=x,
            y=y,
            data=data,
            mime="image/png",
            encoding=encoding,
            url=f"https://dem.example.org/{z}/{x}/{y}.png",
            fetched_at=datetime(2026, 12, 18, tzinfo=UTC),
        )

    return get


def plateau(edge_lat: float, height: float) -> Heights:
    """Flat ground at sea level, and a plateau `height` m high everywhere north of `edge_lat`."""
    return lambda lat, _lon: np.where(lat >= edge_lat, height, 0.0)


PEAKS = [  # lat, lon, height m, width m: an invented range around 46.3 N 8.0 E
    (46.42, 7.92, 2600, 2500),
    (46.45, 8.02, 3400, 1800),
    (46.41, 8.11, 2900, 3000),
    (46.47, 8.20, 3800, 2200),
    (46.36, 7.80, 2200, 2000),
    (46.39, 8.27, 2500, 1500),
    (46.20, 8.05, 1900, 3500),
    (46.24, 7.85, 3100, 2000),
    (46.17, 8.22, 2700, 2600),
]


def massif(lat: np.ndarray, lon: np.ndarray) -> np.ndarray:
    out = np.full(np.broadcast(lat, lon).shape, 400.0)
    for plat, plon, height, width in PEAKS:
        north = (lat - plat) * M_PER_DEG
        east = (lon - plon) * M_PER_DEG * math.cos(math.radians(plat))
        out = out + height * np.exp(-(north**2 + east**2) / (2 * width**2))
    return out


async def run(ctx: FakeContext, **kw: object) -> list[Skyline]:
    await ADAPTER.run(ctx, TerrainInput.model_validate(kw))
    return [r for r in ctx.results if isinstance(r, Skyline)]


def profile(result: Skyline) -> np.ndarray:
    return np.asarray(result.profile)


# --- the rendered skyline against the analytic one -----------------------------------------------------


async def test_skyline_of_a_plateau_edge_matches_geometry() -> None:
    """A 1,000 m plateau whose edge runs east-west 10 km north of the observer: looking `a` degrees
    off north the edge is 10 km / cos(a) away, and its elevation angle follows from the sphere."""
    lat, lon, d_north, height, eye = 46.0, 8.0, 10_000.0, 1000.0, 2.0
    ctx = FakeContext(ADAPTER, tiles=synthetic(plateau(lat + d_north / M_PER_DEG, height)))
    [res] = await run(
        ctx,
        viewpoints=[{"latitude": lat, "longitude": lon, "heading": 0}],
        fov=100,
        max_distance_km=40,
        eye_height_m=eye,
    )
    assert res.ground_m == 0.0 and res.eye_m == eye
    az, elev, dist, top = profile(res).T
    off = np.radians((az + 180.0) % 360.0 - 180.0)
    want_dist = d_north / np.cos(off)
    want = sk.elevation_angle(np.full_like(off, height), eye, want_dist)
    assert np.max(np.abs(elev - want)) < 0.06  # degrees; the edge is one 26 m pixel wide
    assert np.max(np.abs(dist / want_dist - 1)) < 0.012
    assert np.all((top > 0.9 * height) & (top <= height)), top  # on the edge's upper lip
    assert 5.55 < res.max_elevation_deg < 5.75 and abs((res.max_elevation_azimuth + 180) % 360 - 180) < 5


async def test_curvature_and_refraction_lower_far_terrain_and_hide_it() -> None:
    lat, lon = 46.0, 8.0
    far = lat + 100_000.0 / M_PER_DEG
    view = {
        "viewpoints": [{"latitude": lat, "longitude": lon, "heading": 0}],
        "fov": 10,
        "max_distance_km": 130,
    }
    [res] = await run(FakeContext(ADAPTER, tiles=synthetic(plateau(far, 1000.0))), **view)
    # 100 km away the sphere drops 683 m below the observer's horizontal (k = 0.13): 0.18°, not 0.57°.
    drop = 100_000.0**2 / (2 * sk.EFFECTIVE_RADIUS_M)
    want = math.degrees(math.atan2(1000.0 - 2.0 - drop, 100_000.0))
    mid = profile(res)[len(res.profile) // 2]
    assert abs(mid[1] - want) < 0.02 and 0.15 < want < 0.2
    assert abs(mid[2] / 100_000.0 - 1) < 0.02

    # A 500 m plateau there is under the horizon: the skyline is the flat ground's own horizon, the
    # dip of a 2 m eye (-0.04°) about 5 km out.
    [low] = await run(FakeContext(ADAPTER, tiles=synthetic(plateau(far, 500.0))), **view)
    _az, elev, dist, top = profile(low).T
    dip = -math.degrees(math.sqrt(2 * 2.0 / sk.EFFECTIVE_RADIUS_M))
    assert np.all(np.abs(elev - dip) < 0.01) and np.all(top == 0) and np.all((dist > 2_000) & (dist < 12_000))


def test_elevation_angle_is_the_spherical_one() -> None:
    # Level with the eye and close by: no angle. Far away: the flat-earth angle less d / 2R'.
    assert abs(float(sk.elevation_angle(np.array([100.0]), 100.0, np.array([10.0]))[0])) < 1e-3
    d = 50_000.0
    flat = math.degrees(math.atan2(2000.0, d))
    got = float(sk.elevation_angle(np.array([2000.0]), 0.0, np.array([d]))[0])
    assert abs(got - (flat - math.degrees(d / (2 * sk.EFFECTIVE_RADIUS_M)))) < 0.01


# --- a traced skyline: the true viewpoint among decoys -----------------------------------------------------

TRUE = {"latitude": 46.3, "longitude": 8.0, "label": "true"}
DECOYS = [
    {"latitude": 46.3, "longitude": 8.12, "label": "9 km east"},
    {"latitude": 46.3, "longitude": 7.88, "label": "9 km west"},
    {"latitude": 46.345, "longitude": 8.0, "label": "5 km north"},
    {"latitude": 46.26, "longitude": 8.03, "label": "5 km south"},
    {"latitude": 46.52, "longitude": 8.06, "label": "behind the range"},
]


def photograph(
    res: Skyline, *, heading: float, fov: float, aspect: float, pitch: float, noise: float
) -> list[list[float]]:
    """The skyline as a level-ish pinhole camera at the result's viewpoint would record it: [x, y]
    in the picture, with the camera pitched up by `pitch` degrees and `noise` degrees of tracing error."""
    az, elev = profile(res)[:, 0], profile(res)[:, 1]
    rng = np.random.default_rng(7)
    f = 0.5 / math.tan(math.radians(fov) / 2)
    out = []
    for x in np.linspace(0.04, 0.96, 60):
        off = math.degrees(math.atan2(x - 0.5, f))
        e = float(np.interp((heading + off) % 360.0, az, elev)) - pitch + rng.normal(0, noise)
        v = math.tan(math.radians(e)) * math.hypot(x - 0.5, f)
        out.append([round(float(x), 4), round(0.5 - v * aspect, 4)])
    return out


async def test_true_viewpoint_ranks_first_among_decoys() -> None:
    tiles = synthetic(massif)
    [pano] = await run(FakeContext(ADAPTER, tiles=tiles), viewpoints=[TRUE], max_distance_km=40)
    assert pano.az_span == 360.0 and pano.heading is None
    # The camera really pointed at 12°, 3° up, 60° wide; the agent guesses a heading of 5°.
    trace = photograph(pano, heading=12.0, fov=60.0, aspect=1.5, pitch=3.0, noise=0.05)

    ctx = FakeContext(ADAPTER, tiles=tiles)
    viewpoints = [
        Viewpoint.model_validate({**v, "heading": 5.0}) for v in [DECOYS[0], DECOYS[1], TRUE, *DECOYS[2:]]
    ]
    summary = await ADAPTER.run(
        ctx,
        TerrainInput(viewpoints=viewpoints, fov=60, max_distance_km=40, trace=trace, heading_tolerance=15),
    )
    assert "the trace fits true best" in summary.message and summary.evidence == 6
    results = [r for r in ctx.results if isinstance(r, Skyline)]
    ranked = sorted(results, key=lambda r: r.match.rank if r.match else 99)
    assert [r.match.rank for r in ranked if r.match] == [1, 2, 3, 4, 5, 6]
    best, second = ranked[0], ranked[1]
    assert best.label == "true" and best.index == 2 and best.match and second.match
    assert best.match.rmse_deg < 0.15 and best.match.score > 0.9
    assert second.match.rmse_deg > 3 * best.match.rmse_deg
    assert abs(best.match.heading - 12.0) < 0.5 and abs(best.match.vertical_offset_deg + 3.0) < 0.2
    assert best.az_span == 90.0 and best.az_left == 320.0  # 60° widened by the tolerance each side
    # The image shows the trace laid on the skyline, in red.
    img = Image.open(io.BytesIO(ctx.blobs[best.sha256])).convert("RGB")
    assert (np.asarray(img) == (220, 38, 38)).all(axis=2).any()


async def test_unknown_heading_is_found_on_the_full_circle() -> None:
    tiles = synthetic(massif)
    [pano] = await run(FakeContext(ADAPTER, tiles=tiles), viewpoints=[TRUE], max_distance_km=40)
    trace = photograph(pano, heading=350.0, fov=50.0, aspect=1.5, pitch=-1.0, noise=0.03)
    results = await run(
        FakeContext(ADAPTER, tiles=tiles),
        viewpoints=[DECOYS[0], TRUE],
        fov=50,
        max_distance_km=40,
        trace=trace,
    )
    true = next(r for r in results if r.label == "true")
    assert true.match and true.match.rank == 1 and abs((true.match.heading - 350.0 + 180) % 360 - 180) < 0.6


async def test_field_of_view_tolerance_recovers_a_wrong_guess() -> None:
    tiles = synthetic(massif)
    [pano] = await run(FakeContext(ADAPTER, tiles=tiles), viewpoints=[TRUE], max_distance_km=40)
    trace = photograph(pano, heading=12.0, fov=66.0, aspect=1.5, pitch=0.0, noise=0.0)
    view = {"viewpoints": [{**TRUE, "heading": 12.0}], "fov": 60, "max_distance_km": 40, "trace": trace}
    [stiff] = await run(FakeContext(ADAPTER, tiles=tiles), **view)
    [loose] = await run(FakeContext(ADAPTER, tiles=tiles), **view, fov_tolerance=0.2)
    assert stiff.match and loose.match and loose.match.fov == 66.0
    assert loose.match.rmse_deg < 0.1 < stiff.match.rmse_deg


def test_a_flat_trace_scores_nothing() -> None:
    dist = sk.ray_distances(20_000)
    az = sk.azimuth_grid(0, 60, 600)
    r = sk.rays(46.0, 8.0, az, dist)
    z, need = sk.plan_zoom(r, max_zoom=12, min_zoom=7, max_tiles=64)
    get = synthetic(lambda lat, lon: 0 * lat + 0 * lon)
    dem = sk.Dem(
        z,
        {(x, y): sk.decode_tile(t.data, "terrarium") for x, y in need if (t := get(None, z, x, y))},
        ref_x=0,
    )
    fit = sk.fit_trace(
        sk.horizon(dem, r, 2.0),
        step=0.1,
        full_circle=False,
        trace=[[0.1, 0.4], [0.5, 0.4], [0.9, 0.4]],
        fov=10,
        aspect=1.5,
        heading=30,
        tolerance=5,
    )
    assert fit.score == 0.0 and fit.rmse < 0.05  # it "fits", and says nothing


# --- the adapter's contract ---------------------------------------------------------------------------


async def test_view_is_evidence_with_tile_provenance_and_tiles_only_through_the_context() -> None:
    ctx = FakeContext(ADAPTER, tiles=synthetic(massif))  # no http=, no browser=: any other access fails
    summary = await ADAPTER.run(
        ctx,
        TerrainInput(
            viewpoints=[Viewpoint(latitude=46.3, longitude=8.0, heading=10)], fov=60, max_distance_km=25
        ),
    )
    assert summary.results == 1 and summary.evidence == 1 and summary.message == "1 skyline from terrain"
    assert ctx.tile_requests and {s for s, *_ in ctx.tile_requests} == {"terrain"}  # the configured source
    assert len(set(ctx.tile_requests)) == len(ctx.tile_requests) <= 64
    [cap] = ctx.captures
    t = cap["transform"]
    assert cap["mime"] == "image/png" and cap["source_url"].startswith("https://dem.example.org/")
    assert t["op"] == "terrain_skyline" and t["source"] == "terrain" and t["encoding"] == "terrarium"
    assert t["viewpoint"] == [8.0, 46.3] and t["heading"] == 10 and t["refraction_k"] == 0.13
    assert {(tile["z"], tile["x"], tile["y"]) for tile in t["tiles"]} == {
        (z, x, y) for _s, z, x, y in ctx.tile_requests
    }
    assert all(tile["url"] and tile["fetched_at"] for tile in t["tiles"]) and t["missing_tiles"] == 0
    [res] = ctx.results
    assert isinstance(res, Skyline) and res.sha256 == cap["sha256"] and res.match is None
    assert res.zoom == t["zoom"] and res.tiles == len(t["tiles"]) and res.resolution_m < 30
    assert (res.az_left, res.az_span) == (340.0, 60.0) and res.width == 1200
    img = Image.open(io.BytesIO(ctx.blobs[res.sha256]))
    assert img.size == (res.width, res.height)
    az = profile(res)[:, 0]
    assert az[0] > 340 and az[-1] < 400 and np.all(np.diff(az) > 0) and len(res.profile) == 360
    assert res.el_bottom < profile(res)[:, 1].min() and profile(res)[:, 1].max() < res.el_top
    # Sky at the top, ground at the bottom of the view.
    rgb = img.convert("RGB")
    assert rgb.getpixel((600, 2)) == (226, 232, 240) and rgb.getpixel((600, res.height - 30)) != (
        226,
        232,
        240,
    )


async def test_a_longer_view_drops_the_zoom_to_stay_within_the_tile_budget() -> None:
    near = FakeContext(ADAPTER, tiles=synthetic(massif))
    far = FakeContext(ADAPTER, tiles=synthetic(massif))
    [a] = await run(near, viewpoints=[{**TRUE, "heading": 0}], max_distance_km=5)
    [b] = await run(far, viewpoints=[TRUE], max_distance_km=150)
    assert a.zoom == 14 and b.zoom < 11 and len(far.tile_requests) <= 64
    tight = FakeContext(
        ADAPTER, config={**ADAPTER.meta.config, "max_tiles": 4, "min_zoom": 11}, tiles=synthetic(massif)
    )
    with pytest.raises(InvalidInput, match="more than 4 elevation tiles"):
        await run(tight, viewpoints=[TRUE], max_distance_km=150)
    assert tight.tile_requests == []  # refused before any tile was asked for


async def test_missing_tiles_count_as_sea_level_and_none_at_all_is_refused() -> None:
    whole = FakeContext(ADAPTER, tiles=synthetic(massif))
    view = {"viewpoints": [{**TRUE, "heading": 0}], "max_distance_km": 25}
    [res] = await run(whole, **view)
    gone = {(z, x, y) for _s, z, x, y in whole.tile_requests[-3:]}
    [holed] = await run(FakeContext(ADAPTER, tiles=synthetic(massif, missing=gone)), **view)
    assert holed.missing == 3 and holed.tiles == res.tiles - 3
    with pytest.raises(InvalidInput, match="no tiles here"):
        await run(FakeContext(ADAPTER, tiles=lambda *_a: None), **view)


async def test_a_picture_source_is_refused_as_elevation() -> None:
    with pytest.raises(NotConfigured, match="not an elevation source"):
        await run(FakeContext(ADAPTER, tiles=synthetic(massif, encoding="image")), viewpoints=[TRUE])

    def unconfigured(*_a: object) -> MapTile | None:
        raise NotConfigured("no imagery source 'terrain'")

    with pytest.raises(NotConfigured, match="no imagery source"):
        await run(FakeContext(ADAPTER, tiles=unconfigured), viewpoints=[TRUE])
    named = FakeContext(ADAPTER, tiles=synthetic(massif))
    await run(named, viewpoints=[{**TRUE, "heading": 0}], max_distance_km=5, source="dem2")
    assert {s for s, *_ in named.tile_requests} == {"dem2"}


async def test_refuses_bad_input_before_any_tile() -> None:
    ctx = FakeContext(ADAPTER, tiles=synthetic(massif))
    with pytest.raises(InvalidInput, match="at most 8 viewpoints"):
        await run(ctx, viewpoints=[TRUE] * 9)
    with pytest.raises(InvalidInput, match="max_distance_km is at most 200"):
        await run(ctx, viewpoints=[TRUE], max_distance_km=300)
    with pytest.raises(InvalidInput, match="tenth of the picture"):
        await run(ctx, viewpoints=[TRUE], trace=[[0.5, 0.2], [0.52, 0.3], [0.55, 0.3]])
    with pytest.raises(InvalidInput, match="between 0 and 1"):
        await run(ctx, viewpoints=[TRUE], trace=[[0.1, 0.2], [0.5, 1.3], [0.9, 0.3]])
    assert ctx.tile_requests == [] and ctx.captures == []


async def test_cancellation_stops_between_tiles() -> None:
    ctx = FakeContext(ADAPTER, tiles=synthetic(massif))
    ctx.cancelled.set()
    with pytest.raises(asyncio.CancelledError):
        await run(ctx, viewpoints=[TRUE])
    assert ctx.tile_requests == []


async def test_view_across_the_antimeridian() -> None:
    """A ridge along 179.9° W seen from 179.9° E: the tiles wrap, the skyline has no seam."""

    def ridge(lat: np.ndarray, lon: np.ndarray) -> np.ndarray:
        east_m = ((lon + 179.9 + 180) % 360 - 180) * 77_000
        return 1500.0 * np.exp(-((east_m / 1500.0) ** 2)) + 0 * lat

    ctx = FakeContext(ADAPTER, tiles=synthetic(ridge))
    [res] = await run(
        ctx, viewpoints=[{"latitude": 46.0, "longitude": 179.9, "heading": 90}], fov=40, max_distance_km=30
    )
    xs = {x for _s, _z, x, _y in ctx.tile_requests}
    n = 1 << res.zoom
    assert 0 in xs and n - 1 in xs
    az, elev, dist, top = profile(res).T
    mid = len(az) // 2
    assert abs(dist[mid] - 15_500) < 600 and top[mid] > 1400 and 5.0 < elev[mid] < 5.6
    assert np.max(np.abs(np.diff(elev))) < 0.1


# --- tiles -----------------------------------------------------------------------------------------------


def test_decode_both_encodings_and_refuse_lossy_or_odd_tiles() -> None:
    heights = np.linspace(-420.5, 8848.25, 256 * 256).reshape(256, 256)
    back = sk.decode_tile(sk.encode_terrarium(heights), "terrarium")
    assert np.max(np.abs(back - heights)) < 1 / 256 + 1e-3
    # Terrain-RGB: -10000 + (R·65536 + G·256 + B)·0.1; (1, 134, 160) is 0 m, and one more blue is 0.1 m.
    rgb = np.zeros((256, 256, 3), np.uint8)
    rgb[...] = (1, 134, 160)
    rgb[0, 0] = (1, 134, 161)
    out = io.BytesIO()
    Image.fromarray(rgb, "RGB").save(out, format="PNG")
    mapbox = sk.decode_tile(out.getvalue(), "mapbox")
    assert abs(float(mapbox[5, 5])) < 1e-3 and abs(float(mapbox[0, 0]) - 0.1) < 1e-3
    jpeg = io.BytesIO()
    Image.fromarray(rgb, "RGB").save(jpeg, format="JPEG")
    with pytest.raises(ParseError, match="lossy"):
        sk.decode_tile(jpeg.getvalue(), "terrarium")
    small = io.BytesIO()
    Image.new("RGB", (100, 100)).save(small, format="PNG")
    with pytest.raises(ParseError, match="256 or 512"):
        sk.decode_tile(small.getvalue(), "terrarium")
    with pytest.raises(ParseError, match="unreadable"):
        sk.decode_tile(b"<html>blocked</html>", "terrarium")
    with pytest.raises(ParseError, match="unknown elevation encoding"):
        sk.decode_tile(out.getvalue(), "image")


def test_trace_angles_pinhole_and_panorama() -> None:
    az, el = sk.trace_angles([[1.0, 0.5], [0.0, 0.5], [0.5, 0.0]], fov=90, aspect=1.0)
    assert np.allclose(az, [-45, 0, 45]) and np.allclose(el, [0, 45, 0])  # edges of a 90° square picture
    az, el = sk.trace_angles([[0.0, 0.5], [0.75, 0.25], [1.0, 0.5]], fov=360, aspect=4.0)
    assert np.allclose(az, [-180, 90, 180]) and np.allclose(el, [0, 22.5, 0])


# --- canary ------------------------------------------------------------------------------------------------


@pytest.mark.live
async def test_canary_live_matterhorn_from_zermatt() -> None:
    """Real AWS Terrain Tiles (11): from Zermatt the Matterhorn stands at about 235°, 8.6 km away
    and 4,478 m high. The test fetches the tiles itself; in the platform they come from the tile service."""
    import httpx

    with httpx.Client(timeout=30) as client:

        def get(source: str | None, z: int, x: int, y: int) -> MapTile | None:
            url = f"https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png"
            resp = client.get(url)
            if resp.status_code == 404:
                return None
            resp.raise_for_status()
            return MapTile(
                source="terrain", z=z, x=x, y=y, data=resp.content, mime="image/png", encoding="terrarium",
                url=url, fetched_at=datetime.now(UTC),
            )  # fmt: skip

        ctx = FakeContext(ADAPTER, tiles=get)
        [res] = await run(
            ctx,
            viewpoints=[{"latitude": 46.0207, "longitude": 7.7491, "heading": 235}],
            fov=30,
            max_distance_km=30,
        )
    assert 1500 < res.ground_m < 1750 and res.missing == 0
    peak = max((p for p in res.profile if 231 <= p[0] <= 239), key=lambda p: p[1])
    assert 7_500 < peak[2] < 9_500 and 4_300 < peak[3] < 4_500 and 16 < peak[1] < 20
