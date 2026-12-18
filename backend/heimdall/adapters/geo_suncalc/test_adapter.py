"""geo_suncalc (MG.5b, GEO-016): sun position, shadow times and latitudes, with no network."""

from __future__ import annotations

import json
import math
import socket
from datetime import UTC, datetime, timedelta
from pathlib import Path

import httpx
import pytest
from pydantic import TypeAdapter, ValidationError

from heimdall.adapters.geo_suncalc import ADAPTER, solar
from heimdall.adapters.geo_suncalc.adapter import SunInput, SunResult, solar_noon
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput
from heimdall.geoint.types import Constraint, Sun

GOLDEN = json.loads((Path(__file__).parent / "fixtures" / "golden_spa.json").read_text())["cases"]


async def _run(inp: SunInput, ctx: FakeContext | None = None) -> SunResult:
    ctx = ctx or FakeContext(ADAPTER)
    await ADAPTER.run(ctx, inp)
    [res] = ctx.results
    assert isinstance(res, SunResult)
    for c in res.constraints:  # every constraint is one the solver accepts
        TypeAdapter(Constraint).validate_python(c.model_dump(mode="json"))
    return res


def _shadow(lat: float, lon: float, t: datetime) -> tuple[float, float]:
    """A synthetic shadow: (bearing, length / height) for the sun at `t`."""
    p = solar.sun_position(lat, lon, t)
    return (p.azimuth_deg + 180.0) % 360.0, 1.0 / math.tan(math.radians(p.elevation_deg))


def test_golden_cases_cover_hemispheres_seasons_and_the_date_line() -> None:
    assert len(GOLDEN) >= 10
    assert any(c["latitude"] < 0 for c in GOLDEN) and any(c["latitude"] > 0 for c in GOLDEN)
    assert any(abs(c["longitude"]) > 170 for c in GOLDEN)
    months = {datetime.fromisoformat(c["time"]).month for c in GOLDEN}
    assert {3, 6, 9, 12} <= months  # both solstices and both equinox seasons


@pytest.mark.parametrize("case", GOLDEN, ids=[c["name"] for c in GOLDEN])
async def test_position_matches_spa_within_half_a_degree(case: dict) -> None:
    res = await _run(
        SunInput(
            mode="position",
            latitude=case["latitude"],
            longitude=case["longitude"],
            time=datetime.fromisoformat(case["time"]),
        )
    )
    p = res.position
    assert p is not None
    assert abs(p.elevation_deg - case["elevation_deg"]) <= 0.5
    if case["elevation_deg"] < 85:  # azimuth is ill-defined with the sun overhead
        assert solar.angle_diff(p.azimuth_deg, case["azimuth_deg"]) <= 0.5


def test_spa_paper_published_example() -> None:
    # Reda & Andreas (2004), NREL/TP-560-34302, Table A5.1: Golden, Colorado, 2003-10-17 12:30:30 -7h,
    # topocentric zenith 50.11162 deg, azimuth 194.34024 deg.
    t = datetime.fromisoformat("2003-10-17T12:30:30-07:00")
    p = solar.sun_position(39.742476, -105.1786, t)
    assert abs((90 - p.elevation_deg) - 50.11162) <= 0.5
    assert solar.angle_diff(p.azimuth_deg, 194.34024) <= 0.5


async def test_position_draws_the_azimuth_line_and_returns_a_sun_constraint() -> None:
    t = datetime(2025, 6, 21, 15, 0, tzinfo=UTC)
    res = await _run(SunInput(mode="position", latitude=48.8584, longitude=2.2945, time=t))
    assert res.position is not None
    [sun] = res.constraints
    assert sun.kind == "sun" and sun.value.azimuth_deg == res.position.azimuth_deg
    assert sun.value.time_from == sun.value.time_to == t
    [line] = [f for f in res.geojson["features"] if f["properties"]["layer"] == "sun_azimuth"]
    (lon0, lat0), (lon1, lat1) = line["geometry"]["coordinates"]
    bearing = math.degrees(
        math.atan2(
            math.sin(math.radians(lon1 - lon0)) * math.cos(math.radians(lat1)),
            math.cos(math.radians(lat0)) * math.sin(math.radians(lat1))
            - math.sin(math.radians(lat0))
            * math.cos(math.radians(lat1))
            * math.cos(math.radians(lon1 - lon0)),
        )
    )
    assert solar.angle_diff(bearing % 360, res.position.azimuth_deg) < 0.1
    assert res.position.shadow_ratio is not None and res.position.shadow_ratio > 0


async def test_position_at_night_has_no_constraint() -> None:
    res = await _run(
        SunInput(mode="position", latitude=51.5, longitude=0.0, time=datetime(2025, 1, 1, tzinfo=UTC))
    )
    assert res.position is not None and res.position.elevation_deg < 0 and res.position.shadow_ratio is None
    assert res.constraints == []


@pytest.mark.parametrize(
    ("lat", "lon", "t"),
    [
        (48.8584, 2.2945, datetime(2025, 6, 21, 15, 7, tzinfo=UTC)),  # Paris, summer afternoon
        (-33.8568, 151.2153, datetime(2025, 1, 15, 22, 41, tzinfo=UTC)),  # Sydney, southern summer morning
        (1.8721, -157.4278, datetime(2025, 7, 31, 20, 23, tzinfo=UTC)),  # Kiritimati, UTC+14
        (64.1466, -21.9426, datetime(2025, 12, 21, 13, 52, tzinfo=UTC)),  # Reykjavik, low winter sun
    ],
)
async def test_synthetic_shadow_time_is_recovered_within_ten_minutes(
    lat: float, lon: float, t: datetime
) -> None:
    bearing, ratio = _shadow(lat, lon, t)
    res = await _run(
        SunInput(
            mode="times",
            latitude=lat,
            longitude=lon,
            time_from=t - timedelta(days=1),
            time_to=t + timedelta(days=1),
            shadow_bearing_deg=round(bearing) % 360,  # measured to the degree, as from a picture
            shadow_ratio=round(ratio, 2),
            ratio_tolerance=0.05,
        )
    )
    best = min(res.windows, key=lambda w: abs(w.best.time - t))
    assert abs(best.best.time - t) <= timedelta(minutes=10)
    assert best.time_from <= t <= best.time_to + timedelta(minutes=1)
    # Three days hold at most one matching window each: the sun repeats daily, not hourly.
    assert 1 <= res.windows_total <= 3
    [sun] = [c for c in res.constraints if isinstance(c, Sun) and c.value.time_from == best.time_from]
    assert sun.kind == "sun" and solar.angle_diff(sun.value.azimuth_deg, (round(bearing) + 180) % 360) < 1e-6
    assert len([f for f in res.geojson["features"] if f["properties"]["layer"] == "sun_azimuth"]) == len(
        res.windows
    )


async def test_times_accepts_local_offsets_across_the_date_line() -> None:
    # Same local morning on both sides of the date line; the windows come back in UTC.
    for lat, lon, offset in ((-18.1416, 178.4419, "+12:00"), (-13.8333, -171.7667, "+13:00")):
        local = datetime.fromisoformat(f"2026-04-10T08:30:00{offset}")
        bearing, ratio = _shadow(lat, lon, local)
        res = await _run(
            SunInput(
                mode="times",
                latitude=lat,
                longitude=lon,
                time_from=datetime.fromisoformat(f"2026-04-10T00:00:00{offset}"),
                time_to=datetime.fromisoformat(f"2026-04-10T23:59:00{offset}"),
                shadow_bearing_deg=bearing,
                shadow_ratio=ratio,
            )
        )
        [w] = res.windows
        assert abs(w.best.time - local) <= timedelta(minutes=2) and w.best.time.tzinfo == UTC


async def test_times_with_only_a_ratio_finds_morning_and_afternoon() -> None:
    t = datetime(2025, 3, 20, 9, 0, tzinfo=UTC)
    _, ratio = _shadow(51.5007, -0.1246, t)
    res = await _run(
        SunInput(
            mode="times",
            latitude=51.5007,
            longitude=-0.1246,
            time_from=datetime(2025, 3, 20, tzinfo=UTC),
            time_to=datetime(2025, 3, 20, 23, 59, tzinfo=UTC),
            shadow_ratio=ratio,
        )
    )
    assert len(res.windows) == 2
    am, pm = res.windows
    assert abs(am.best.time - t) <= timedelta(minutes=10) and pm.best.time.hour >= 13


async def test_latitudes_along_a_meridian() -> None:
    t = datetime(2025, 9, 1, 11, 0, tzinfo=UTC)
    _, ratio = _shadow(48.8584, 2.2945, t)
    res = await _run(
        SunInput(mode="latitudes", longitude=2.2945, time=t, shadow_ratio=ratio, ratio_tolerance=0.02)
    )
    assert any(lo <= 48.8584 <= hi for lo, hi in res.latitude_bands)
    assert all(hi - lo < 5 for lo, hi in res.latitude_bands)
    assert [c.kind for c in res.constraints] == ["lat_band"] * len(res.latitude_bands)


async def test_latitudes_at_local_noon_gives_both_sides_of_the_sun() -> None:
    lat, lon, day = -33.9249, 18.4241, datetime(2024, 6, 21, 12, 0, tzinfo=UTC)
    noon = solar_noon(day.date(), lon)
    elev = solar.sun_position(lat, lon, noon).elevation_deg
    for lon_in in (None, lon):
        res = await _run(
            SunInput(
                mode="latitudes",
                time=day,
                longitude=lon_in,
                local_noon=True,
                sun_elevation_deg=elev,
                elevation_tolerance_deg=0.5,
            )
        )
        assert any(lo <= lat <= hi for lo, hi in res.latitude_bands), res.latitude_bands
        assert len(res.latitude_bands) == 2  # south of the sun (here) or as far north of it


async def test_latitudes_without_longitude_returns_the_circle_of_equal_elevation() -> None:
    lat, lon, t = 35.6762, 139.6503, datetime(2025, 5, 5, 2, 0, tzinfo=UTC)
    _, ratio = _shadow(lat, lon, t)
    res = await _run(SunInput(mode="latitudes", time=t, shadow_ratio=ratio))
    assert res.subsolar is not None
    [band] = res.latitude_bands
    assert band[0] <= lat <= band[1]
    circle = next(f for f in res.geojson["features"] if f["properties"]["layer"] == "sun_circle")
    pts = [p for line in circle["geometry"]["coordinates"] for p in line]

    def dist(a: list[float], b: list[float]) -> float:
        la1, lo1, la2, lo2 = map(math.radians, (a[1], a[0], b[1], b[0]))
        return math.degrees(
            math.acos(
                min(1.0, math.sin(la1) * math.sin(la2) + math.cos(la1) * math.cos(la2) * math.cos(lo1 - lo2))
            )
        )

    # Tokyo lies on the circle: its nearest circle point is within half a degree.
    assert min(dist(p, [lon, lat]) for p in pts) < 0.5
    assert all(-180 <= p[0] <= 180 for p in pts)


async def test_makes_no_network_call(monkeypatch: pytest.MonkeyPatch) -> None:
    requests: list[httpx.Request] = []

    def record(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(500)

    def refuse(*_a: object, **_k: object) -> None:
        raise AssertionError("geo_suncalc opened a socket")

    monkeypatch.setattr(socket.socket, "connect", refuse)
    monkeypatch.setattr(socket, "create_connection", refuse)
    monkeypatch.setattr(socket, "getaddrinfo", refuse)
    t = datetime(2025, 6, 21, 12, tzinfo=UTC)
    async with httpx.AsyncClient(transport=httpx.MockTransport(record)) as client:
        for inp in (
            SunInput(mode="position", latitude=10, longitude=10, time=t),
            SunInput(
                mode="times",
                latitude=10,
                longitude=10,
                time_from=t,
                time_to=t + timedelta(hours=6),
                shadow_bearing_deg=90,
            ),
            SunInput(mode="latitudes", time=t, shadow_ratio=0.5),
            SunInput(mode="latitudes", time=t, longitude=10, shadow_ratio=0.5),
        ):
            await _run(inp, FakeContext(ADAPTER, http=client))
    assert requests == []
    assert ADAPTER.meta.egress.default_route == "direct" and ADAPTER.meta.kind == "tool"


async def test_refuses_bad_input() -> None:
    with pytest.raises(ValidationError, match="timezone"):
        SunInput(mode="position", latitude=0, longitude=0, time=datetime(2025, 1, 1, 12))  # naive
    with pytest.raises(ValidationError, match="not both"):
        SunInput(mode="times", shadow_bearing_deg=10, sun_azimuth_deg=190)
    t = datetime(2025, 1, 1, tzinfo=UTC)
    with pytest.raises(InvalidInput, match="needs longitude"):
        await _run(SunInput(mode="position", latitude=0, time=t))
    with pytest.raises(InvalidInput, match="at most 366 days"):
        await _run(
            SunInput(
                mode="times",
                latitude=0,
                longitude=0,
                time_from=t,
                time_to=t + timedelta(days=400),
                shadow_ratio=1,
            )
        )
    with pytest.raises(InvalidInput, match="shadow bearing"):
        await _run(
            SunInput(mode="times", latitude=0, longitude=0, time_from=t, time_to=t + timedelta(days=1))
        )
    with pytest.raises(InvalidInput, match="shadow ratio"):
        await _run(SunInput(mode="latitudes", time=t, shadow_bearing_deg=10))
