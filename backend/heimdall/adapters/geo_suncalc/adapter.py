"""geo_suncalc (MG.5b, GEO-016, 13 §6): sun and shadow checks, computed locally with no network.

Three modes:

- `position`: the sun's azimuth and elevation at a place and time.
- `times`: at a known place, the times in a window when the sun matched what the picture shows:
  a shadow bearing (or the sun's azimuth) and/or a shadow-to-object ratio (or the sun's elevation).
- `latitudes`: at a known UTC time (or at local solar noon on a date), the latitudes where the sun
  stood at the elevation a shadow ratio implies; along one meridian if the longitude is given,
  otherwise the whole circle of places that saw the sun at that elevation.

Each run returns constraints in the solver's vocabulary (`sun` and `lat_band`, `geoint/types.py`)
and a GeoJSON FeatureCollection for the map (the sun-azimuth line, the latitude bands or the circle
of equal elevation). Shadow bearings are true-north bearings from the object's foot to the tip of
its shadow; a ratio is shadow length over object height on level ground. Nothing is captured and
nothing is emitted to the graph: the result is a calculation on the operator's or agent's
measurement, and the run records its input.
"""

from __future__ import annotations

import asyncio
import math
from datetime import UTC, date, datetime, time, timedelta
from typing import Annotated, Any, Literal

from pydantic import AwareDatetime, BaseModel, Field, model_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.geo_suncalc import solar
from heimdall.core.errors import InvalidInput
from heimdall.geoint.types import LatBand, Sun, SunValue

Mode = Literal["position", "times", "latitudes"]
STEP_S = 60  # `times` scans the window minute by minute
LAT_STEP = 0.01  # `latitudes` scans a meridian in 0.01-degree steps (about 1.1 km)
CIRCLE_POINTS = 360


class SunInput(BaseModel):
    mode: Mode = Field(title="Mode")
    latitude: float | None = Field(default=None, ge=-90, le=90, title="Latitude")
    longitude: float | None = Field(default=None, ge=-180, le=180, title="Longitude")
    time: AwareDatetime | None = Field(
        default=None, title="Time", description="With a timezone or offset (position, latitudes)"
    )
    time_from: AwareDatetime | None = Field(default=None, title="From (times)")
    time_to: AwareDatetime | None = Field(default=None, title="To (times)")
    local_noon: bool = Field(
        default=False,
        title="At local solar noon (latitudes)",
        description="The picture was taken at local solar noon on the date of `time`",
    )
    shadow_bearing_deg: float | None = Field(
        default=None, ge=0, lt=360, title="Shadow bearing", description="True north, object → shadow tip"
    )
    sun_azimuth_deg: float | None = Field(default=None, ge=0, lt=360, title="Sun azimuth")
    azimuth_tolerance_deg: float = Field(default=5.0, gt=0, le=90, title="Azimuth tolerance")
    shadow_ratio: float | None = Field(
        default=None, gt=0, le=1000, title="Shadow ratio", description="Shadow length / object height"
    )
    ratio_tolerance: float = Field(
        default=0.1, gt=0, lt=1, title="Ratio tolerance", description="Fraction of the ratio, 0.1 = ±10%"
    )
    sun_elevation_deg: float | None = Field(default=None, gt=0, le=90, title="Sun elevation")
    elevation_tolerance_deg: float = Field(default=2.0, gt=0, le=45, title="Elevation tolerance")

    @model_validator(mode="after")
    def _shape(self) -> SunInput:
        if self.shadow_bearing_deg is not None and self.sun_azimuth_deg is not None:
            raise ValueError("give a shadow bearing or a sun azimuth, not both")
        if self.shadow_ratio is not None and self.sun_elevation_deg is not None:
            raise ValueError("give a shadow ratio or a sun elevation, not both")
        return self

    def azimuth(self) -> float | None:
        """The sun's azimuth the measurement implies (a shadow points away from the sun)."""
        if self.shadow_bearing_deg is not None:
            return (self.shadow_bearing_deg + 180.0) % 360.0
        return self.sun_azimuth_deg

    def elevation_band(self) -> tuple[float, float, float] | None:
        """(nominal, low, high) apparent elevation the measurement implies, degrees."""
        if self.shadow_ratio is not None:
            r, t = self.shadow_ratio, self.ratio_tolerance
            return (
                solar.elevation_from_ratio(r),
                solar.elevation_from_ratio(r * (1 + t)),
                solar.elevation_from_ratio(r * (1 - t)),
            )
        if self.sun_elevation_deg is not None:
            e, t = self.sun_elevation_deg, self.elevation_tolerance_deg
            return e, max(0.0, e - t), min(90.0, e + t)
        return None


class SunSample(BaseModel):
    time: datetime
    azimuth_deg: float
    elevation_deg: float
    solar_time: str
    """Local apparent solar time, HH:MM."""
    shadow_bearing_deg: float
    shadow_ratio: float | None
    """Shadow length / object height; None when the sun is at or below the horizon."""


class SunWindow(BaseModel):
    time_from: datetime
    time_to: datetime
    best: SunSample
    """The minute in the window that fits the measurement best."""
    error_deg: float
    """How far the best minute is from the measured azimuth (or elevation, without one), degrees."""


class SunResult(BaseModel):
    mode: Mode
    position: SunSample | None = None
    windows: list[SunWindow] = []
    windows_total: int = 0
    latitude_bands: list[list[float]] = []
    subsolar: list[float] | None = None
    """[lon, lat] of the point where the sun was overhead (latitudes mode)."""
    constraints: list[Annotated[Sun | LatBand, Field(discriminator="kind")]] = []
    geojson: dict[str, Any]


def _r(x: float, nd: int = 3) -> float:
    return round(x, nd)


def _az(x: float) -> float:
    return round(x, 3) % 360.0


def _solar_time(minutes: float) -> str:
    m = round(minutes) % 1440
    return f"{m // 60:02d}:{m % 60:02d}"


def _ratio(elevation: float) -> float | None:
    return None if elevation <= 0 else _r(1.0 / math.tan(math.radians(elevation)), 4)


def sample(lat: float, lon: float, t: datetime) -> SunSample:
    p = solar.sun_position(lat, lon, t)
    return SunSample(
        time=t.astimezone(UTC),
        azimuth_deg=_az(p.azimuth_deg),
        elevation_deg=_r(p.elevation_deg),
        solar_time=_solar_time(p.solar_time_min),
        shadow_bearing_deg=_az(p.azimuth_deg + 180.0),
        shadow_ratio=_ratio(p.elevation_deg),
    )


def _azimuth_line(lat: float, lon: float, s: SunSample, length_m: float) -> dict[str, Any]:
    end = solar.destination(lat, lon, s.azimuth_deg, length_m)
    return {
        "type": "Feature",
        "geometry": {"type": "LineString", "coordinates": [[lon, lat], [_r(end[1], 6), _r(end[0], 6)]]},
        "properties": {
            "layer": "sun_azimuth",
            "time": s.time.isoformat(),
            "azimuth_deg": s.azimuth_deg,
            "elevation_deg": s.elevation_deg,
        },
    }


def _point(lat: float, lon: float, **props: Any) -> dict[str, Any]:
    return {"type": "Feature", "geometry": {"type": "Point", "coordinates": [lon, lat]}, "properties": props}


def _collection(features: list[dict[str, Any]]) -> dict[str, Any]:
    return {"type": "FeatureCollection", "features": features}


def _need(inp: SunInput, *fields: str) -> None:
    missing = [f for f in fields if getattr(inp, f) is None]
    if missing:
        raise InvalidInput(f"{inp.mode} needs {', '.join(missing)}")


# --- position ---------------------------------------------------------------------------------


def run_position(inp: SunInput, line_m: float) -> SunResult:
    _need(inp, "latitude", "longitude", "time")
    assert inp.latitude is not None
    assert inp.longitude is not None
    assert inp.time is not None
    s = sample(inp.latitude, inp.longitude, inp.time)
    constraints: list[Sun | LatBand] = []
    features = [_point(inp.latitude, inp.longitude, layer="sun_observer")]
    if s.elevation_deg > 0:
        features.append(_azimuth_line(inp.latitude, inp.longitude, s, line_m))
        constraints.append(
            Sun(
                kind="sun",
                value=SunValue(
                    azimuth_deg=s.azimuth_deg,
                    elevation_deg=s.elevation_deg,
                    tolerance_deg=inp.azimuth_tolerance_deg,
                    time_from=s.time,
                    time_to=s.time,
                ),
            )
        )
    return SunResult(mode="position", position=s, constraints=constraints, geojson=_collection(features))


# --- times ------------------------------------------------------------------------------------


def run_times(inp: SunInput, max_days: float, max_windows: int, line_m: float) -> SunResult:
    _need(inp, "latitude", "longitude", "time_from", "time_to")
    assert inp.latitude is not None
    assert inp.longitude is not None
    assert inp.time_from is not None
    assert inp.time_to is not None
    lat, lon = inp.latitude, inp.longitude
    az_target, band = inp.azimuth(), inp.elevation_band()
    if az_target is None and band is None:
        raise InvalidInput(
            "times needs a shadow bearing or sun azimuth, a shadow ratio or sun elevation, or both"
        )
    start, end = inp.time_from.astimezone(UTC), inp.time_to.astimezone(UTC)
    if end <= start:
        raise InvalidInput("time_to must be after time_from")
    if (end - start) > timedelta(days=max_days):
        raise InvalidInput(f"the window is at most {max_days:g} days")
    az_tol = inp.azimuth_tolerance_deg

    def error(p: solar.SunPosition) -> float | None:
        """Largest miss in units of each tolerance (<= 1 matches), or None when the sun is down."""
        if p.elevation_deg <= 0:
            return None
        worst = 0.0
        if az_target is not None:
            worst = max(worst, solar.angle_diff(p.azimuth_deg, az_target) / az_tol)
        if band is not None:
            nominal, lo, hi = band
            e = p.elevation_deg
            if e < lo or e > hi:
                return 2.0
            half = (hi - nominal) if e >= nominal else (nominal - lo)
            worst = max(worst, abs(e - nominal) / half if half > 0 else 0.0)
        return worst

    windows: list[tuple[datetime, datetime, datetime, float]] = []  # from, to, best, best error
    current: list[Any] | None = None
    steps = int((end - start).total_seconds() // STEP_S)
    for i in range(steps + 1):
        t = start + timedelta(seconds=i * STEP_S)
        err = error(solar.sun_position(lat, lon, t))
        if err is not None and err <= 1.0:
            if current is None:
                current = [t, t, t, err]
            else:
                current[1] = t
                if err < current[3]:
                    current[2], current[3] = t, err
        elif current is not None:
            windows.append((current[0], current[1], current[2], current[3]))
            current = None
    if current is not None:
        windows.append((current[0], current[1], current[2], current[3]))

    total = len(windows)
    windows.sort(key=lambda w: w[3])
    kept = sorted(windows[:max_windows], key=lambda w: w[0])
    out: list[SunWindow] = []
    constraints: list[Sun | LatBand] = []
    features = [_point(lat, lon, layer="sun_observer")]
    for w_from, w_to, best_t, _err in kept:
        best = sample(lat, lon, best_t)
        first, last = sample(lat, lon, w_from), sample(lat, lon, w_to)
        # A window's azimuth spread widens the constraint's tolerance so it covers every minute in it.
        spread = max(
            solar.angle_diff(first.azimuth_deg, best.azimuth_deg),
            solar.angle_diff(last.azimuth_deg, best.azimuth_deg),
        )
        az = best.azimuth_deg if az_target is None else az_target
        tol = min(90.0, max(az_tol if az_target is not None else 0.5, spread + 0.5))
        constraints.append(
            Sun(
                kind="sun",
                value=SunValue(
                    azimuth_deg=_az(az),
                    elevation_deg=_r(band[0]) if band is not None else best.elevation_deg,
                    tolerance_deg=_r(tol),
                    time_from=w_from,
                    time_to=w_to,
                ),
            )
        )
        if az_target is not None:
            miss = solar.angle_diff(best.azimuth_deg, az_target)
        else:
            assert band is not None
            miss = abs(best.elevation_deg - band[0])
        out.append(SunWindow(time_from=w_from, time_to=w_to, best=best, error_deg=_r(miss)))
        features.append(_azimuth_line(lat, lon, best, line_m))
    return SunResult(
        mode="times", windows=out, windows_total=total, constraints=constraints, geojson=_collection(features)
    )


# --- latitudes --------------------------------------------------------------------------------


def _bands(points: list[tuple[float, bool]]) -> list[list[float]]:
    """Contiguous runs of matching latitudes → [[lo, hi], …]."""
    bands: list[list[float]] = []
    for lat, ok in points:
        if ok and bands and abs(bands[-1][1] - (lat - LAT_STEP)) < LAT_STEP / 2:
            bands[-1][1] = lat
        elif ok:
            bands.append([lat, lat])
    return [[_r(max(-90.0, lo - LAT_STEP / 2), 3), _r(min(90.0, hi + LAT_STEP / 2), 3)] for lo, hi in bands]


def _circle(lat0: float, lon0: float, radius_deg: float) -> list[list[list[float]]]:
    """Small circle of angular radius `radius_deg` around (lat0, lon0), split at the antimeridian."""
    dist = math.radians(radius_deg) * solar.EARTH_RADIUS_M
    pts = [solar.destination(lat0, lon0, 360.0 * k / CIRCLE_POINTS, dist) for k in range(CIRCLE_POINTS + 1)]
    lines: list[list[list[float]]] = [[]]
    prev: float | None = None
    for la, lo in pts:
        if prev is not None and abs(lo - prev) > 180.0:
            lines.append([])
        lines[-1].append([_r(lo, 4), _r(la, 4)])
        prev = lo
    return [ln for ln in lines if len(ln) > 1]


def run_latitudes(inp: SunInput) -> SunResult:
    _need(inp, "time")
    assert inp.time is not None
    band = inp.elevation_band()
    if band is None:
        raise InvalidInput("latitudes needs a shadow ratio or a sun elevation")
    nominal, lo, hi = band
    features: list[dict[str, Any]] = []
    lat_bands: list[list[float]]
    sub: list[float] | None = None

    if inp.local_noon:
        # At local apparent noon the sun is on the meridian: elevation = 90 - |lat - declination|.
        day = inp.time.date() if inp.longitude is None else _local_date(inp.time, inp.longitude)
        if inp.longitude is None:
            noon = datetime.combine(day, time(12), tzinfo=UTC)
        else:
            noon = solar_noon(day, inp.longitude)
        decl = solar.subsolar(noon).declination_deg
        z_lo, z_hi = 90.0 - solar.apparent_to_geometric(hi), 90.0 - solar.apparent_to_geometric(lo)
        lat_bands = []
        for sign in (1, -1):  # sun to the south (observer north of it) or to the north
            a, b = sorted((decl + sign * z_lo, decl + sign * z_hi))
            if b < -90 or a > 90:
                continue
            lat_bands.append([_r(max(-90.0, a)), _r(min(90.0, b))])
        lat_bands = _merge(lat_bands)
        if inp.longitude is not None:
            features += [_meridian(inp.longitude, b) for b in lat_bands]
    elif inp.longitude is not None:
        lon = inp.longitude
        n = round(180.0 / LAT_STEP)
        pts = []
        for i in range(1, n):
            lat = -90.0 + i * LAT_STEP
            e = solar.sun_position(lat, lon, inp.time).elevation_deg
            pts.append((round(lat, 4), lo <= e <= hi))
        lat_bands = _bands(pts)
        features += [_meridian(lon, b) for b in lat_bands]
    else:
        # Every place that saw the sun at this elevation lies on a circle around the subsolar point.
        ss = solar.subsolar(inp.time)
        sub = [_r(ss.longitude, 4), _r(ss.latitude, 4)]
        z_nom = 90.0 - solar.apparent_to_geometric(nominal)
        z_lo, z_hi = 90.0 - solar.apparent_to_geometric(hi), 90.0 - solar.apparent_to_geometric(lo)
        lat_bands = [[_r(max(-90.0, ss.latitude - z_hi)), _r(min(90.0, ss.latitude + z_hi))]]
        when = inp.time.astimezone(UTC).isoformat()
        for name, z in (("sun_circle", z_nom), ("sun_circle_inner", z_lo), ("sun_circle_outer", z_hi)):
            ring = _circle(ss.latitude, ss.longitude, z)
            features.append(
                {
                    "type": "Feature",
                    "geometry": {"type": "MultiLineString", "coordinates": ring},
                    "properties": {"layer": name, "elevation_deg": _r(90.0 - z), "time": when},
                }
            )
        features.append(_point(ss.latitude, ss.longitude, layer="subsolar_point"))

    constraints: list[Sun | LatBand] = [LatBand(kind="lat_band", value=b) for b in lat_bands if b[0] <= b[1]]
    return SunResult(
        mode="latitudes",
        latitude_bands=lat_bands,
        subsolar=sub,
        constraints=constraints,
        geojson=_collection(features),
    )


def _merge(bands: list[list[float]]) -> list[list[float]]:
    out: list[list[float]] = []
    for a, b in sorted(bands):
        if out and a <= out[-1][1]:
            out[-1][1] = max(out[-1][1], b)
        else:
            out.append([a, b])
    return out


def _meridian(lon: float, band: list[float]) -> dict[str, Any]:
    return {
        "type": "Feature",
        "geometry": {"type": "LineString", "coordinates": [[lon, band[0]], [lon, band[1]]]},
        "properties": {"layer": "sun_latitude_band", "lat_min": band[0], "lat_max": band[1]},
    }


def _local_date(t: datetime, lon: float) -> date:
    """The calendar date at mean solar time for `lon`, which is what 'that day' means at the place."""
    return (t.astimezone(UTC) + timedelta(hours=lon / 15.0)).date()


def solar_noon(day: date, lon: float) -> datetime:
    """UTC instant of local apparent noon at `lon` on `day` (two refinements of the equation of time)."""
    t = datetime.combine(day, time(12), tzinfo=UTC) - timedelta(hours=lon / 15.0)
    for _ in range(2):
        eot = solar.subsolar(t).equation_of_time_min
        t = datetime.combine(day, time(12), tzinfo=UTC) - timedelta(minutes=4.0 * lon + eot)
    return t


class GeoSuncalc(Adapter):
    meta = load_meta(__file__)
    Input = SunInput
    Result = SunResult

    async def run(self, ctx: RunContext, inp: SunInput) -> RunSummary:
        await ctx.rate.acquire()
        line_m = float(ctx.config.get("line_km", 5)) * 1000.0
        if inp.mode == "position":
            res = run_position(inp, line_m)
            p = res.position
            assert p is not None
            msg = f"sun at azimuth {p.azimuth_deg:.1f}°, elevation {p.elevation_deg:.1f}°"
        elif inp.mode == "times":
            res = await asyncio.to_thread(
                run_times,
                inp,
                float(ctx.config.get("max_days", 366)),
                int(ctx.config.get("max_windows", 50)),
                line_m,
            )
            msg = f"{res.windows_total} matching time window(s)" + (
                f", best {len(res.windows)} kept" if res.windows_total > len(res.windows) else ""
            )
        else:
            res = await asyncio.to_thread(run_latitudes, inp)
            msg = "latitudes " + (", ".join(f"{a:.2f}…{b:.2f}" for a, b in res.latitude_bands) or "none")
        await ctx.result(res)
        await ctx.progress(100, msg)
        return RunSummary(message=msg, results=1, evidence=0, tool_version=f"noaa-solar/{self.meta.version}")
