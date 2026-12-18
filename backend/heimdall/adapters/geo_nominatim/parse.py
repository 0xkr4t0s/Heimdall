"""Pure parsing of Nominatim `format=jsonv2` answers (`/search` and `/reverse`) into places (04 §3 rule 2)."""

from __future__ import annotations

from typing import Any

from pydantic import BaseModel

from heimdall.core.errors import ParseError


class NominatimPlace(BaseModel):
    osm_type: str | None = None  # node, way or relation; None for places Nominatim made up (postcodes)
    osm_id: int | None = None
    name: str | None = None
    display_name: str
    lat: float
    lon: float
    category: str | None = None  # the main OSM tag key, e.g. "amenity"
    type: str | None = None  # its value, e.g. "place_of_worship"
    place_rank: int | None = None  # 4 country … 30 a building or POI
    importance: float | None = None
    bbox: list[float] | None = None  # [west, south, east, north]
    address: dict[str, str] = {}
    url: str | None = None  # the feature on openstreetmap.org


def _float(value: Any) -> float | None:
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


def parse_place(item: Any) -> NominatimPlace:
    if not isinstance(item, dict):
        raise ParseError("a Nominatim place is not an object")
    lat, lon = _float(item.get("lat")), _float(item.get("lon"))
    if lat is None or lon is None or not item.get("display_name"):
        raise ParseError("a Nominatim place without position or display name")
    bbox: list[float] | None = None
    box = item.get("boundingbox")  # [south, north, west, east], as strings
    if isinstance(box, list) and len(box) == 4:
        values = [v for v in (_float(x) for x in box) if v is not None]
        if len(values) == 4:
            south, north, west, east = values
            bbox = [west, south, east, north]
    osm_type = item.get("osm_type") if item.get("osm_type") in ("node", "way", "relation") else None
    osm_id = item.get("osm_id") if isinstance(item.get("osm_id"), int) else None
    raw_address = item.get("address")
    address = {str(k): str(v) for k, v in raw_address.items()} if isinstance(raw_address, dict) else {}
    rank = item.get("place_rank")
    return NominatimPlace(
        osm_type=osm_type,
        osm_id=osm_id,
        name=str(item["name"]) if item.get("name") else None,
        display_name=str(item["display_name"]),
        lat=lat,
        lon=lon,
        category=str(item["category"]) if item.get("category") else None,
        type=str(item["type"]) if item.get("type") else None,
        place_rank=rank if isinstance(rank, int) else None,
        importance=_float(item.get("importance")),
        bbox=bbox,
        address=address,
        url=f"https://www.openstreetmap.org/{osm_type}/{osm_id}" if osm_type and osm_id else None,
    )


def parse_search(data: Any) -> list[NominatimPlace]:
    """`/search` answers a list, empty when nothing matched."""
    if not isinstance(data, list):
        raise ParseError("Nominatim search answer is not a list")
    return [parse_place(item) for item in data]


def parse_reverse(data: Any) -> NominatimPlace | None:
    """`/reverse` answers one place, or `{"error": "Unable to geocode"}` where there is nothing
    (open sea): None."""
    if isinstance(data, dict) and "error" in data and "display_name" not in data:
        return None
    return parse_place(data)
