"""Sun position from date, time and place: the NOAA solar calculator's algorithm (after Meeus).

Pure Python, no network, no dependency. Accurate to about 0.01 degrees in azimuth and elevation
for years 1800-2100 against NREL's SPA, which is more than shadows measured in a picture need.
Longitude is east-positive, azimuth is degrees clockwise from true north, times are UTC.
"""

from __future__ import annotations

import math
from dataclasses import dataclass
from datetime import UTC, datetime

EARTH_RADIUS_M = 6_371_008.8
_J2000 = 2451545.0


@dataclass(frozen=True)
class SunPosition:
    azimuth_deg: float
    """Clockwise from true north, 0 <= az < 360."""
    elevation_deg: float
    """Apparent elevation, corrected for standard atmospheric refraction."""
    geometric_elevation_deg: float
    declination_deg: float
    equation_of_time_min: float
    solar_time_min: float
    """Local apparent solar time, minutes after local midnight (720 = solar noon)."""


@dataclass(frozen=True)
class Subsolar:
    declination_deg: float
    equation_of_time_min: float
    latitude: float
    longitude: float
    """Where the sun is overhead at this instant."""


def julian_day(t: datetime) -> float:
    if t.tzinfo is None:
        raise ValueError("time must be timezone-aware")
    t = t.astimezone(UTC)
    return t.timestamp() / 86400.0 + 2440587.5


def _sun_terms(jd: float) -> tuple[float, float]:
    """Declination (degrees) and equation of time (minutes) at Julian day `jd`."""
    c = (jd - _J2000) / 36525.0
    l0 = (280.46646 + c * (36000.76983 + c * 0.0003032)) % 360.0
    m = 357.52911 + c * (35999.05029 - 0.0001537 * c)
    e = 0.016708634 - c * (0.000042037 + 0.0000001267 * c)
    mr = math.radians(m)
    centre = (
        math.sin(mr) * (1.914602 - c * (0.004817 + 0.000014 * c))
        + math.sin(2 * mr) * (0.019993 - 0.000101 * c)
        + math.sin(3 * mr) * 0.000289
    )
    true_long = l0 + centre
    omega = math.radians(125.04 - 1934.136 * c)
    app_long = math.radians(true_long - 0.00569 - 0.00478 * math.sin(omega))
    eps0 = 23.0 + (26.0 + (21.448 - c * (46.815 + c * (0.00059 - c * 0.001813))) / 60.0) / 60.0
    eps = math.radians(eps0 + 0.00256 * math.cos(omega))
    decl = math.degrees(math.asin(math.sin(eps) * math.sin(app_long)))
    y = math.tan(eps / 2) ** 2
    l0r = math.radians(l0)
    eot = 4.0 * math.degrees(
        y * math.sin(2 * l0r)
        - 2 * e * math.sin(mr)
        + 4 * e * y * math.sin(mr) * math.cos(2 * l0r)
        - 0.5 * y * y * math.sin(4 * l0r)
        - 1.25 * e * e * math.sin(2 * mr)
    )
    return decl, eot


def refraction_deg(geometric_elevation_deg: float) -> float:
    """Standard atmospheric refraction (NOAA's piecewise fit), degrees to add to the true elevation."""
    h = geometric_elevation_deg
    if h > 85.0:
        return 0.0
    te = math.tan(math.radians(h))
    if h > 5.0:
        arcsec = 58.1 / te - 0.07 / te**3 + 0.000086 / te**5
    elif h > -0.575:
        arcsec = 1735.0 + h * (-518.2 + h * (103.4 + h * (-12.79 + h * 0.711)))
    else:
        arcsec = -20.774 / te
    return arcsec / 3600.0


def apparent_to_geometric(apparent_deg: float) -> float:
    """Invert `refraction_deg` (a few fixed-point steps; refraction changes slowly)."""
    h = apparent_deg
    for _ in range(4):
        h = apparent_deg - refraction_deg(h)
    return h


def _minutes_of_day(t: datetime) -> float:
    t = t.astimezone(UTC)
    return t.hour * 60.0 + t.minute + (t.second + t.microsecond / 1e6) / 60.0


def subsolar(t: datetime) -> Subsolar:
    decl, eot = _sun_terms(julian_day(t))
    lon = (720.0 - _minutes_of_day(t) - eot) / 4.0
    lon = (lon + 180.0) % 360.0 - 180.0
    return Subsolar(declination_deg=decl, equation_of_time_min=eot, latitude=decl, longitude=lon)


def sun_position(lat: float, lon: float, t: datetime) -> SunPosition:
    decl, eot = _sun_terms(julian_day(t))
    tst = (_minutes_of_day(t) + eot + 4.0 * lon) % 1440.0
    ha = math.radians(tst / 4.0 - 180.0)
    phi, d = math.radians(lat), math.radians(decl)
    cos_zen = math.sin(phi) * math.sin(d) + math.cos(phi) * math.cos(d) * math.cos(ha)
    zen = math.acos(max(-1.0, min(1.0, cos_zen)))
    geo_elev = 90.0 - math.degrees(zen)
    az = math.degrees(math.atan2(math.sin(ha), math.cos(ha) * math.sin(phi) - math.tan(d) * math.cos(phi)))
    az = (az + 180.0) % 360.0
    return SunPosition(
        azimuth_deg=az,
        elevation_deg=geo_elev + refraction_deg(geo_elev),
        geometric_elevation_deg=geo_elev,
        declination_deg=decl,
        equation_of_time_min=eot,
        solar_time_min=tst,
    )


def angle_diff(a: float, b: float) -> float:
    """Smallest absolute difference between two bearings, degrees."""
    return abs((a - b + 180.0) % 360.0 - 180.0)


def destination(lat: float, lon: float, bearing_deg: float, distance_m: float) -> tuple[float, float]:
    """Great-circle destination point; returns (lat, lon) with lon in [-180, 180)."""
    delta = distance_m / EARTH_RADIUS_M
    phi1, lam1, th = math.radians(lat), math.radians(lon), math.radians(bearing_deg)
    phi2 = math.asin(math.sin(phi1) * math.cos(delta) + math.cos(phi1) * math.sin(delta) * math.cos(th))
    lam2 = lam1 + math.atan2(
        math.sin(th) * math.sin(delta) * math.cos(phi1),
        math.cos(delta) - math.sin(phi1) * math.sin(phi2),
    )
    lon2 = (math.degrees(lam2) + 180.0) % 360.0 - 180.0
    return math.degrees(phi2), lon2


def elevation_from_ratio(shadow_ratio: float) -> float:
    """Sun elevation (degrees) from shadow length / object height on level ground."""
    return math.degrees(math.atan2(1.0, shadow_ratio))
