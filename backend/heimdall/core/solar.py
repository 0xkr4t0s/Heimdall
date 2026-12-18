"""Where the sun is: the subsolar point at a time, and azimuth and elevation seen from a place.

Local arithmetic, no network. The low-precision solar coordinates of the Astronomical Almanac, good
to about 0.01 degrees between 1950 and 2050; refraction is left out (at most 0.6 degrees, at the
horizon). The solver uses it to test `sun` constraints (13 §5.4), and `geo_suncalc` can build on it.

Seen from a place, the sun stands in the direction of the subsolar point: its azimuth is the great-circle
bearing to that point and its elevation is 90 degrees minus the angle to it.
"""

from __future__ import annotations

from datetime import UTC, datetime

import numpy as np
from numpy.typing import NDArray

Floats = NDArray[np.float64]

_J2000_UNIX = 946_728_000.0  # 2000-01-01T12:00:00Z


def unix_seconds(t: datetime) -> float:
    """Seconds since 1970; a datetime without a zone is read as UTC."""
    return (t if t.tzinfo else t.replace(tzinfo=UTC)).timestamp()


def subsolar_points(unix: Floats) -> tuple[Floats, Floats]:
    """Latitude (the sun's declination) and longitude of the subsolar point, in degrees, at each time."""
    n = (unix - _J2000_UNIX) / 86_400.0  # days since J2000.0
    mean_lon = np.radians((280.460 + 0.985_647_4 * n) % 360.0)
    anomaly = np.radians((357.528 + 0.985_600_3 * n) % 360.0)
    ecliptic_lon = mean_lon + np.radians(1.915) * np.sin(anomaly) + np.radians(0.020) * np.sin(2 * anomaly)
    obliquity = np.radians(23.439 - 0.000_000_4 * n)
    declination = np.arcsin(np.sin(obliquity) * np.sin(ecliptic_lon))
    right_ascension = np.arctan2(np.cos(obliquity) * np.sin(ecliptic_lon), np.cos(ecliptic_lon))
    sidereal = np.radians((280.460_618_37 + 360.985_647_366_29 * n) % 360.0)  # Greenwich mean sidereal time
    lon = np.degrees(right_ascension - sidereal)
    return np.degrees(declination), (lon + 180.0) % 360.0 - 180.0


def azimuth_elevation(lat: Floats, lon: Floats, sub_lat: Floats, sub_lon: Floats) -> tuple[Floats, Floats]:
    """The sun's azimuth (degrees clockwise from north, 0-360) and elevation (degrees above the
    horizon) at places `lat`, `lon` for subsolar points `sub_lat`, `sub_lon`. The arrays broadcast."""
    phi, delta = np.radians(lat), np.radians(sub_lat)
    hour = np.radians(lon - sub_lon)  # the local hour angle
    sin_el = np.sin(phi) * np.sin(delta) + np.cos(phi) * np.cos(delta) * np.cos(hour)
    elevation = np.degrees(np.arcsin(np.clip(sin_el, -1.0, 1.0)))
    azimuth = np.degrees(
        np.arctan2(
            -np.sin(hour) * np.cos(delta),
            np.cos(phi) * np.sin(delta) - np.sin(phi) * np.cos(delta) * np.cos(hour),
        )
    )
    return azimuth % 360.0, elevation


def sun_position(lat: float, lon: float, t: datetime) -> tuple[float, float]:
    """Azimuth and elevation of the sun at one place and time, in degrees."""
    sub_lat, sub_lon = subsolar_points(np.array([unix_seconds(t)], dtype=np.float64))
    az, el = azimuth_elevation(
        np.array([lat], dtype=np.float64), np.array([lon], dtype=np.float64), sub_lat, sub_lon
    )
    return float(az[0]), float(el[0])
