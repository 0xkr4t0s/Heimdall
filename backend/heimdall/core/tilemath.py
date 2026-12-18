"""Web Mercator tile arithmetic (XYZ scheme, as MapLibre and PMTiles use it)."""

from __future__ import annotations

import math
from collections.abc import Iterator
from dataclasses import dataclass

MAX_LAT = 85.0511287798066  # Web Mercator's latitude limit


@dataclass(frozen=True)
class BBox:
    """West, south, east, north in degrees. West > east crosses the antimeridian."""

    west: float
    south: float
    east: float
    north: float

    @classmethod
    def parse(cls, text: str) -> BBox:
        """ "west,south,east,north", e.g. "13.0,52.3,13.8,52.7"."""
        try:
            west, south, east, north = (float(p) for p in text.split(","))
        except ValueError:
            raise ValueError("bbox must be four numbers: west,south,east,north") from None
        box = cls(west, south, east, north)
        box.check()
        return box

    def check(self) -> None:
        if not (-180 <= self.west <= 180 and -180 <= self.east <= 180):
            raise ValueError("bbox longitudes must be within -180..180")
        if not (-90 <= self.south < self.north <= 90):
            raise ValueError("bbox latitudes must be within -90..90 with south < north")


def lonlat_to_tile(lon: float, lat: float, z: int) -> tuple[int, int]:
    """The tile at zoom `z` that holds the point (clamped to the Mercator square)."""
    n = 1 << z
    lat = max(-MAX_LAT, min(MAX_LAT, lat))
    x = int((lon + 180.0) / 360.0 * n)
    rad = math.radians(lat)
    y = int((1.0 - math.asinh(math.tan(rad)) / math.pi) / 2.0 * n)
    return min(max(x, 0), n - 1), min(max(y, 0), n - 1)


def lonlat_to_pixel(lon: float, lat: float, z: int, tile_size: int = 256) -> tuple[float, float]:
    """Global pixel coordinates of a point at zoom `z`."""
    n = (1 << z) * tile_size
    lat = max(-MAX_LAT, min(MAX_LAT, lat))
    rad = math.radians(lat)
    return (lon + 180.0) / 360.0 * n, (1.0 - math.asinh(math.tan(rad)) / math.pi) / 2.0 * n


def tile_bounds(z: int, x: int, y: int) -> BBox:
    """The tile's extent in degrees."""
    n = 1 << z

    def lat(yy: int) -> float:
        return math.degrees(math.atan(math.sinh(math.pi * (1 - 2 * yy / n))))

    return BBox(west=x / n * 360.0 - 180.0, south=lat(y + 1), east=(x + 1) / n * 360.0 - 180.0, north=lat(y))


def valid_tile(z: int, x: int, y: int) -> bool:
    return 0 <= z <= 24 and 0 <= x < (1 << z) and 0 <= y < (1 << z)


def _x_ranges(box: BBox, z: int) -> list[tuple[int, int]]:
    if box.west <= box.east:
        x0, _ = lonlat_to_tile(box.west, 0, z)
        x1, _ = lonlat_to_tile(box.east, 0, z)
        return [(x0, x1)]
    left = BBox(box.west, box.south, 180.0, box.north)
    right = BBox(-180.0, box.south, box.east, box.north)
    return _x_ranges(left, z) + _x_ranges(right, z)


def tile_count(box: BBox, z: int) -> int:
    _, y0 = lonlat_to_tile(0, box.north, z)
    _, y1 = lonlat_to_tile(0, box.south, z)
    return sum(x1 - x0 + 1 for x0, x1 in _x_ranges(box, z)) * (y1 - y0 + 1)


def tiles_in_bbox(box: BBox, z: int) -> Iterator[tuple[int, int]]:
    """(x, y) of every tile at zoom `z` that touches the box."""
    _, y0 = lonlat_to_tile(0, box.north, z)
    _, y1 = lonlat_to_tile(0, box.south, z)
    for x0, x1 in _x_ranges(box, z):
        for x in range(x0, x1 + 1):
            for y in range(y0, y1 + 1):
                yield x, y
