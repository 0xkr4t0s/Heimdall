"""Sun position maths (`core.solar`), which the solver's `sun` constraint rests on (GEO-012).

The expected values come from an independent ephemeris implementation, without refraction.
"""

from __future__ import annotations

from datetime import UTC, datetime

import numpy as np
import pytest

from heimdall.core import solar

# place, latitude, longitude, time (UTC), azimuth, elevation
REFERENCE = [
    ("Greenwich", 51.4779, -0.0015, "2024-06-20T12:00", 179.16, 61.96),
    ("Sydney", -33.8688, 151.2093, "2024-12-21T01:30", 27.53, 78.39),
    ("Quito", -0.1807, -78.4678, "2024-03-20T17:00", 85.56, 84.71),
    ("Tromso", 69.6492, 18.9553, "2024-06-21T23:00", 3.17, 3.12),
    ("Suva", -18.1416, 178.4419, "2023-09-23T00:30", 336.43, 70.22),
    ("Apia", -13.8333, -171.7667, "2025-01-15T22:00", 110.55, 65.89),
    ("Anchorage", 61.2181, -149.9003, "2022-12-21T21:00", 166.71, 4.54),
    ("Cape Town", -33.9249, 18.4241, "2026-06-21T09:00", 27.94, 27.14),
    ("Tokyo", 35.6762, 139.6503, "2021-11-03T06:00", 235.02, 18.13),
    ("Kyiv", 50.4501, 30.5234, "2022-03-01T07:15", 132.79, 20.73),
    ("McMurdo", -77.8419, 166.6863, "2024-01-01T12:00", 193.26, 11.20),
    ("Nairobi", -1.2921, 36.8219, "2030-09-01T13:45", 279.73, 26.42),
]


@pytest.mark.parametrize(("place", "lat", "lon", "when", "azimuth", "elevation"), REFERENCE)
def test_sun_position_matches_the_reference(
    place: str, lat: float, lon: float, when: str, azimuth: float, elevation: float
) -> None:
    az, el = solar.sun_position(lat, lon, datetime.fromisoformat(when).replace(tzinfo=UTC))
    # near the zenith a small angle on the sky is a large change of azimuth
    az_tolerance = 0.05 / max(np.cos(np.radians(elevation)), 0.05)
    assert abs((az - azimuth + 180.0) % 360.0 - 180.0) <= az_tolerance, place
    assert abs(el - elevation) <= 0.05, place


def test_a_time_without_a_zone_is_utc() -> None:
    naive = datetime(2024, 6, 20, 12, 0)
    assert solar.unix_seconds(naive) == solar.unix_seconds(naive.replace(tzinfo=UTC))
    assert solar.sun_position(10.0, 20.0, naive) == solar.sun_position(10.0, 20.0, naive.replace(tzinfo=UTC))


def test_subsolar_point_through_the_year() -> None:
    def at(when: str) -> tuple[float, float]:
        t = np.array([solar.unix_seconds(datetime.fromisoformat(when))], dtype=np.float64)
        lat, lon = solar.subsolar_points(t)
        return float(lat[0]), float(lon[0])

    assert at("2024-06-20T20:51")[0] == pytest.approx(23.44, abs=0.01)  # June solstice
    assert at("2024-12-21T09:21")[0] == pytest.approx(-23.44, abs=0.01)  # December solstice
    assert abs(at("2024-03-20T03:06")[0]) < 0.02  # March equinox
    # at 12:00 UTC the sun is over Greenwich give or take the equation of time (under 17 minutes)
    for month in range(1, 13):
        assert abs(at(f"2024-{month:02d}-15T12:00")[1]) < 4.3
    # and it goes round once a day, westwards
    assert at("2024-04-15T18:00")[1] == pytest.approx(at("2024-04-15T12:00")[1] - 90.0, abs=0.05)


def test_positions_broadcast_over_places_and_times() -> None:
    hours = [datetime(2024, 6, 20, hour, tzinfo=UTC) for hour in (6, 12, 18)]
    times = np.array([solar.unix_seconds(t) for t in hours], dtype=np.float64)
    sub_lat, sub_lon = solar.subsolar_points(times)
    lats = np.array([[51.4779], [-33.8688]], dtype=np.float64)
    lons = np.array([[-0.0015], [151.2093]], dtype=np.float64)
    az, el = solar.azimuth_elevation(lats, lons, sub_lat, sub_lon)
    assert az.shape == el.shape == (2, 3)
    one_az, one_el = solar.sun_position(-33.8688, 151.2093, datetime(2024, 6, 20, 18, tzinfo=UTC))
    assert az[1, 2] == pytest.approx(one_az)
    assert el[1, 2] == pytest.approx(one_el)
    assert el[0, 1] > 60.0  # noon in London in June
    assert el[1, 1] < 0.0  # night in Sydney
