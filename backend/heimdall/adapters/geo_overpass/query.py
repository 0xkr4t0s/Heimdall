"""Overpass QL for a `near_feature` constraint (13 §5.4), and the size of a search area.

Pure functions, no I/O (04 §3 rule 2), so the query text is fixed by a golden test.

A `near_feature` names a main feature (its OSM tags) and up to five features that must co-occur,
each within its own `distance_m` of the main one: "a church within 200 m of a river and a rail
line" is `{"tags": {"amenity": "place_of_worship", "religion": "christian"},
"co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 200},
{"tags": {"railway": "rail"}, "distance_m": 200}]}`. The query collects each feature over the area
into its own set, keeps the main features that have each co-occurring set within its distance, and
prints them with their tags and a centre point, one more than the cap so a cut list shows.
The main feature's own `distance_m` is not part of the query: it is the radius around a hit within
which the picture may have been taken, and it is returned with each hit.
"""

from __future__ import annotations

import math
from collections.abc import Sequence
from itertools import pairwise

from heimdall.core.errors import InvalidInput
from heimdall.geoint.types import FeatureFilter, NearFeatureValue

EARTH_RADIUS_KM = 6371.0088
MAX_RING_POSITIONS = 500  # a polygon filter longer than this is refused; simplify it first
MAX_TAG_CHARS = 255  # OSM's own limit for keys and values


def bbox_ring(bbox: Sequence[float]) -> list[list[float]]:
    """A closed lon/lat ring for [west, south, east, north]."""
    west, south, east, north = bbox
    return [[west, south], [east, south], [east, north], [west, north], [west, south]]


def ring_area_km2(ring: Sequence[Sequence[float]]) -> float:
    """Area of a closed lon/lat ring on the sphere, in km² (Chamberlain and Duquette, 2007).
    Accurate to well under 1% at the sizes this adapter accepts."""
    total = 0.0
    for (lon1, lat1, *_), (lon2, lat2, *_) in pairwise(ring):
        total += math.radians(lon2 - lon1) * (2 + math.sin(math.radians(lat1)) + math.sin(math.radians(lat2)))
    return abs(total) * EARTH_RADIUS_KM**2 / 2


def _num(value: float) -> str:
    return f"{value:.6f}"


def _quote(text: str) -> str:
    if not text or len(text) > MAX_TAG_CHARS:
        raise InvalidInput(f"OSM tag keys and values are 1 to {MAX_TAG_CHARS} characters: {text[:40]!r}")
    if any(ord(c) < 32 for c in text):
        raise InvalidInput(f"OSM tag {text[:40]!r} has a control character")
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def tag_filter(feature: FeatureFilter) -> str:
    """`["key"="value"]` per tag, `["key"]` for a key with any value; sorted, so the text is stable."""
    parts: list[str] = []
    for key in sorted(feature.tags):
        value = feature.tags[key]
        parts.append(f"[{_quote(key)}]" if value is None else f"[{_quote(key)}={_quote(value)}]")
    return "".join(parts)


def poly_filter(ring: Sequence[Sequence[float]]) -> str:
    """`(poly:"lat lon …")`: Overpass takes latitude first and one ring, without holes."""
    if len(ring) > MAX_RING_POSITIONS:
        raise InvalidInput(f"the polygon has {len(ring)} positions; at most {MAX_RING_POSITIONS}")
    return '(poly:"' + " ".join(f"{_num(lat)} {_num(lon)}" for lon, lat, *_ in ring) + '")'


def build_query(
    feature: NearFeatureValue,
    *,
    bbox: Sequence[float] | None = None,
    ring: Sequence[Sequence[float]] | None = None,
    max_results: int,
    timeout_s: int,
    maxsize_bytes: int,
) -> str:
    """The Overpass QL for `feature` over a [west, south, east, north] box or one closed lon/lat
    ring (exactly one of them)."""
    if (bbox is None) == (ring is None):
        raise InvalidInput("search over either a bbox or a polygon")
    settings = f"[out:json][timeout:{int(timeout_s)}][maxsize:{int(maxsize_bytes)}]"
    area = ""
    if bbox is not None:
        west, south, east, north = bbox
        settings += f"[bbox:{_num(south)},{_num(west)},{_num(north)},{_num(east)}]"
    else:
        assert ring is not None
        area = poly_filter(ring)
    lines = [settings + ";"]
    filters = [feature, *feature.co_occurs]
    for i, f in enumerate(filters):
        lines.append(f"nwr{tag_filter(f)}{area}->.f{i};")
    for i, f in enumerate(feature.co_occurs, start=1):
        lines.append(f"nwr.f0(around.f{i}:{f.distance_m:g})->.f0;")
    lines.append(f".f0 out tags center {int(max_results) + 1};")
    return "\n".join(lines) + "\n"
