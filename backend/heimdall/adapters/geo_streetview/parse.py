"""Pure helpers for geo_streetview (04 §3 rule 2): viewer addresses in and out, capture dates, and
the geometry of a walk. No browser, no network."""

from __future__ import annotations

import math
import re
from dataclasses import dataclass
from typing import Literal
from urllib.parse import unquote

EARTH_RADIUS_M = 6_371_008.8
_MONTHS = {
    m: i + 1
    for i, m in enumerate(
        ("jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec")
    )
}
_CAPTURE = re.compile(
    r"(?:image capture|street view|captured)\s*[:\-\u2013]?\s*(?:on\s+)?([A-Za-z]{3,9})\.?\s+(\d{4})", re.I
)
_MONTH_YEAR = re.compile(r"\b([A-Za-z]{3,9})\.?\s+((?:19|20)\d{2})\b")


@dataclass(frozen=True)
class ViewState:
    """What a viewer's address says it is showing. `pano`: a panorama, with its id, its own position
    and the camera; `none`: the viewer has settled without a panorama (its street view without an
    id, or the plain map); `other`: not settled yet, or another page."""

    kind: Literal["pano", "none", "other"]
    lat: float | None = None
    lon: float | None = None
    heading: float | None = None
    pitch: float | None = None
    fov: float | None = None
    pano_id: str | None = None
    contributed: bool = False  # a visitor's photo sphere, not the viewer's own coverage


OTHER = ViewState("other")

# Seen live 2026-12-18 (the number before `a` varies: 0a, 3a, 33a):
#   .../maps/@48.8583946,2.3400275,33a,90y,90h,90t/data=!3m7!1e1!3m5!1s9lllHbMj-DP8Np1lJIEKiA!2e0!6shttps:...
#   .../maps/@47.5,-35,0a,90y,90h,90t/data=!3m3!1e1!3m1!6shttps:...   (no panorama there: no !1s)
_GOOGLE_AT = re.compile(r"/maps/(?:[^@?]*/)?@(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?),([^/?#]*)")
_GOOGLE_PANO = re.compile(r"!1s([^!/?#]+)")
_GOOGLE_KIND = re.compile(r"!2e(\d+)")
_NUMBER = re.compile(r"^(-?\d+(?:\.\d+)?)([a-z])$")
PANO_ID = re.compile(r"[A-Za-z0-9_\-]{8,128}")


def google_state(url: str) -> ViewState:
    """Google Maps: an `a` field marks street view (`y` field of view, `h` heading, `t` tilt, 90 =
    level); `!1s` in the data part carries the panorama's id and `!2e` who made it (0 = Google's own).
    Street view without an id means there is no panorama at the position; `z` or `m` is the plain map."""
    at = _GOOGLE_AT.search(url)
    if at is None:
        return OTHER
    lat, lon = float(at.group(1)), float(at.group(2))
    fields: dict[str, float] = {}
    for token in at.group(3).split(","):
        number = _NUMBER.match(token)
        if number:
            fields[number.group(2)] = float(number.group(1))
    if "a" not in fields:
        return ViewState("none", lat, lon) if fields.keys() & {"z", "m"} else OTHER
    data = url.split("/data=", 1)[1] if "/data=" in url else ""
    pano = _GOOGLE_PANO.search(data)
    if pano is None:
        return ViewState("none", lat, lon)
    made_by = _GOOGLE_KIND.search(data)
    return ViewState(
        "pano",
        lat,
        lon,
        heading=fields.get("h", 0.0) % 360,
        pitch=fields.get("t", 90.0) - 90,
        fov=fields.get("y"),
        pano_id=unquote(pano.group(1)),
        contributed=made_by is not None and made_by.group(1) != "0",
    )


STATE_READERS = {"google": google_state}


def view_url(
    template: str,
    *,
    lat: float,
    lon: float,
    heading: float,
    pitch: float,
    fov: float,
    pano_id: str | None = None,
) -> str:
    """The viewer address for a camera: formatted numbers, plus (for a sweep) the id of a panorama
    the viewer itself named. An id that isn't a plain token is refused."""
    if pano_id is not None and not PANO_ID.fullmatch(pano_id):
        raise ValueError("not a panorama id")
    return template.format(
        lat=f"{lat:.7f}",
        lon=f"{lon:.7f}",
        heading=f"{heading:.2f}",
        pitch=f"{pitch:.2f}",
        fov=f"{fov:.1f}",
        pano_id=pano_id,
    )


def fov_for_zoom(zoom: float) -> float:
    """Zoom 1 is a 90° wide view; each doubling halves the width of what is seen. Viewers take 10 to 100°."""
    fov = math.degrees(2 * math.atan(1 / zoom))
    return min(100.0, max(10.0, fov))


def capture_date(text: str | None, *, labelled_only: bool = False) -> str | None:
    """ "Image capture: May 2019" → "2019-05". A bare "May 2019" counts only when no labelled date is
    there and `labelled_only` is off (use it on for a whole page's text). None when there is no date."""
    if not text:
        return None
    for pattern in (_CAPTURE,) if labelled_only else (_CAPTURE, _MONTH_YEAR):
        for match in pattern.finditer(text):
            month = _MONTHS.get(match.group(1)[:3].lower())
            if month:
                return f"{int(match.group(2)):04d}-{month:02d}"
    return None


def distance_m(lat1: float, lon1: float, lat2: float, lon2: float) -> float:
    p1, p2 = math.radians(lat1), math.radians(lat2)
    a = (
        math.sin((p2 - p1) / 2) ** 2
        + math.cos(p1) * math.cos(p2) * math.sin(math.radians(lon2 - lon1) / 2) ** 2
    )
    return 2 * EARTH_RADIUS_M * math.asin(min(1.0, math.sqrt(a)))


def bearing_deg(lat1: float, lon1: float, lat2: float, lon2: float) -> float:
    """Compass bearing from the first point to the second, 0 to 360."""
    p1, p2, dl = math.radians(lat1), math.radians(lat2), math.radians(lon2 - lon1)
    y = math.sin(dl) * math.cos(p2)
    x = math.cos(p1) * math.sin(p2) - math.sin(p1) * math.cos(p2) * math.cos(dl)
    return math.degrees(math.atan2(y, x)) % 360


def destination(lat: float, lon: float, bearing: float, metres: float) -> tuple[float, float]:
    """The point `metres` from (lat, lon) along `bearing`."""
    d, b, p1 = metres / EARTH_RADIUS_M, math.radians(bearing), math.radians(lat)
    p2 = math.asin(math.sin(p1) * math.cos(d) + math.cos(p1) * math.sin(d) * math.cos(b))
    l2 = math.radians(lon) + math.atan2(
        math.sin(b) * math.sin(d) * math.cos(p1), math.cos(d) - math.sin(p1) * math.sin(p2)
    )
    return math.degrees(p2), (math.degrees(l2) + 540) % 360 - 180


def turn_deg(a: float, b: float) -> float:
    """The smaller angle between two bearings, 0 to 180."""
    return abs((a - b + 180) % 360 - 180)


def sweep_headings(heading: float, count: int) -> list[float]:
    """`count` headings spread evenly around the full circle, starting at `heading`."""
    return [(heading + i * 360 / count) % 360 for i in range(count)]
