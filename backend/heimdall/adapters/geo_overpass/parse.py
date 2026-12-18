"""Pure parsing of Overpass JSON answers (`[out:json]`, `out tags center`) into hits (04 §3 rule 2)."""

from __future__ import annotations

from typing import Any, Literal

from pydantic import BaseModel

from heimdall.core.errors import ParseError

OsmType = Literal["node", "way", "relation"]


class OverpassHit(BaseModel):
    """One OSM feature that matched, as a point: a node's position or a way's or relation's centre."""

    osm_type: OsmType
    osm_id: int
    lat: float
    lon: float
    tags: dict[str, str]
    radius_m: float  # the main feature's distance_m: where around the hit the picture may be
    url: str  # the feature on openstreetmap.org


class OverpassAnswer(BaseModel):
    hits: list[OverpassHit]
    remark: str | None = None  # Overpass reports runtime errors (timeouts, memory) here, with HTTP 200
    osm_timestamp: str | None = None  # how fresh the instance's data is


def parse_answer(data: Any, *, radius_m: float) -> OverpassAnswer:
    if not isinstance(data, dict) or not isinstance(data.get("elements"), list):
        raise ParseError("not an Overpass JSON answer (no elements list)")
    hits: list[OverpassHit] = []
    for el in data["elements"]:
        if not isinstance(el, dict):
            continue
        kind, osm_id = el.get("type"), el.get("id")
        if kind not in ("node", "way", "relation") or not isinstance(osm_id, int):
            continue
        where = el if kind == "node" else el.get("center")
        if not isinstance(where, dict):
            continue  # a way or relation without geometry (e.g. all its members outside the data)
        lat, lon = where.get("lat"), where.get("lon")
        if not isinstance(lat, int | float) or not isinstance(lon, int | float):
            continue
        raw_tags = el.get("tags")
        tags = {str(k): str(v) for k, v in raw_tags.items()} if isinstance(raw_tags, dict) else {}
        hits.append(
            OverpassHit(
                osm_type=kind,
                osm_id=osm_id,
                lat=float(lat),
                lon=float(lon),
                tags=tags,
                radius_m=radius_m,
                url=f"https://www.openstreetmap.org/{kind}/{osm_id}",
            )
        )
    remark = data.get("remark")
    osm3s = data.get("osm3s")
    stamp = osm3s.get("timestamp_osm_base") if isinstance(osm3s, dict) else None
    return OverpassAnswer(
        hits=hits,
        remark=str(remark) if remark else None,
        osm_timestamp=str(stamp) if stamp else None,
    )
