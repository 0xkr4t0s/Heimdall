"""The constraint solver (13 §4.1, GEO-012): code, not the model, decides where the picture can be.

`solve()` takes an investigation's clues and candidates and returns

- the **candidate space**: what is left of the world once every enforced constraint is applied,
- for each candidate, **eliminated** (naming the one constraint that rules it out) or **ranked** with
  a score and its parts,
- **conflicts**: pairs of constraints that leave nowhere when combined.

It is a pure function: no database, no network, no clock. The same input gives the same output.

How constraints count
---------------------
A constraint of an accepted clue is *enforced*. One of a proposed clue is enforced when the clue's
confidence reaches `Options.enforce_min_confidence`, and *soft* below that: a soft constraint never
eliminates, it lowers the score of candidates that break it. Rejected clues are ignored. Enforced
constraints are applied in order of weight (accepted first, then by confidence). One that would
leave nothing is a conflict: a proposed one is *set aside*, an accepted one empties the space.
`near_feature` waits for feature hits and `sun` for a time window; until then they are *unresolved*.

Two levels of geometry
----------------------
Candidates are tested against the full-resolution layers, each constraint on its own, with a
tolerance per kind (borders and biome edges are not exact). The space is drawn from the coarse
layers, and an empty result is checked against the full ones before it is called a conflict.

Longitudes are -180..180. Shapes that cross the antimeridian are split there; circles that hold a
pole become caps.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import math
import threading
from collections import OrderedDict
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import UTC, datetime
from functools import lru_cache
from itertools import pairwise
from pathlib import Path
from typing import Any, cast

import numpy as np
import shapely
from numpy.typing import NDArray
from pydantic import TypeAdapter, ValidationError
from shapely.geometry import shape
from shapely.geometry.base import BaseGeometry

from heimdall.core import solar
from heimdall.geoint.types import (
    Biome,
    CandidateScore,
    CandidateView,
    ClueView,
    Constraint,
    ConstraintRole,
    CountryIn,
    CountryNotIn,
    DrivingSide,
    FeatureHits,
    LatBand,
    NearFeature,
    NearFeatureValue,
    NotWithin,
    SolverConflict,
    SolverConstraint,
    SolverElimination,
    SolverFacts,
    SolverRanked,
    SolverSpace,
    SolverSummary,
    SolverTime,
    Sun,
    TimeRange,
    Viewpoint,
    Within,
)

DATA_DIR = Path(__file__).parent / "data"
EARTH_RADIUS_M = 6_371_008.8
MAX_COUNTRIES_LISTED = 100  # a space touching more countries than this reports only how many
_WORLD = shapely.box(-180.0, -90.0, 180.0, 90.0)
_CONSTRAINT: TypeAdapter[Any] = TypeAdapter(Constraint)
Geoms = NDArray[np.object_]
Mask = NDArray[np.bool_]


class SolverDataError(RuntimeError):
    """A bundled layer is missing or doesn't match its recorded hash."""


@dataclass(frozen=True)
class Options:
    """Weights and tolerances. The defaults are the documented behaviour (13 §4.1)."""

    proposed_weight: float = 0.5
    """A proposed clue counts for this share of its confidence; an accepted clue counts 1."""
    enforce_min_confidence: float = 0.7
    """A proposed clue at or above this confidence has its constraints enforced."""
    w_support: float = 1.0
    w_contradict: float = 1.0
    w_soft: float = 1.0
    w_confidence: float = 1.0
    w_prior: float = 0.0
    """The learned prior's slot; 0 while GEO-018 is deferred."""
    country_tolerance_m: float = 5_000.0
    biome_tolerance_m: float = 25_000.0
    viewpoint_radius_m: float = 1_000.0
    """How far from a `viewpoint`'s point a candidate may be."""
    max_space_vertices: int = 20_000
    """The drawn space is generalised until it has at most this many vertices."""


DEFAULT_OPTIONS = Options()


# ---------- bundled layers ----------


@dataclass(frozen=True)
class _Tier:
    units: Geoms  # country polygons, one per unit
    unit_tree: shapely.STRtree
    biomes: Geoms
    biome_of: NDArray[np.int64]
    biome_tree: shapely.STRtree


@dataclass(frozen=True)
class Layers:
    codes: tuple[frozenset[str], ...]  # ISO codes of each country unit
    overlay: Mask  # units laid over others: areas that count for further codes
    fine: _Tier
    coarse: _Tier
    left: frozenset[str]  # countries that drive on the left
    manifest: dict[str, Any]

    def units_with_any(self, wanted: frozenset[str]) -> Mask:
        return np.fromiter((bool(c & wanted) for c in self.codes), dtype=np.bool_, count=len(self.codes))

    def units_all_in(self, wanted: frozenset[str]) -> Mask:
        return np.fromiter((c <= wanted for c in self.codes), dtype=np.bool_, count=len(self.codes))


def _read_layer(name: str, meta: Mapping[str, Any]) -> Geoms:
    path = DATA_DIR / str(meta["file"])
    try:
        raw = path.read_bytes()
    except OSError as exc:
        raise SolverDataError(f"solver layer {name} is missing: {path}") from exc
    if hashlib.sha256(raw).hexdigest() != meta["sha256"]:
        raise SolverDataError(f"solver layer {name} doesn't match the hash in layers.json")
    parts = shapely.get_parts(shapely.from_wkb(gzip.decompress(raw)))
    if len(parts) != meta["polygons"]:
        raise SolverDataError(f"solver layer {name} has {len(parts)} polygons, not {meta['polygons']}")
    shapely.prepare(parts)
    return cast(Geoms, parts)


@lru_cache(maxsize=1)
def layers() -> Layers:
    """The bundled layers, read once per process (about a quarter of a second)."""
    try:
        manifest = json.loads((DATA_DIR / "layers.json").read_text(encoding="utf-8"))
        driving = json.loads((DATA_DIR / "driving_side.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise SolverDataError(f"solver data is missing or unreadable in {DATA_DIR}") from exc

    def tier(countries: str, biomes: str) -> _Tier:
        units = _read_layer(countries, manifest[countries])
        parts = _read_layer(biomes, manifest[biomes])
        return _Tier(
            units=units,
            unit_tree=shapely.STRtree(units),
            biomes=parts,
            biome_of=np.asarray(manifest[biomes]["biome"], dtype=np.int64),
            biome_tree=shapely.STRtree(parts),
        )

    codes = tuple(frozenset(c) for c in manifest["countries"]["codes"])
    overlay = np.zeros(len(codes), dtype=np.bool_)
    overlay[manifest["countries"]["overlay"]] = True
    out = Layers(
        codes=codes,
        overlay=overlay,
        fine=tier("countries", "biomes"),
        coarse=tier("countries_coarse", "biomes_coarse"),
        left=frozenset(driving["left"]),
        manifest=manifest,
    )
    if len(out.coarse.units) != len(codes):
        raise SolverDataError("the coarse country layer doesn't line up with the full one")
    return out


# ---------- geometry on the sphere ----------


def _polygons(geoms: Any) -> Geoms:
    """Every non-empty polygon in the given geometries, flattened."""
    flat = shapely.get_parts(shapely.get_parts(np.atleast_1d(np.asarray(geoms, dtype=object))))
    keep = (shapely.get_type_id(flat) == 3) & ~shapely.is_empty(flat)
    return cast(Geoms, flat[keep])


def _shift(geom: BaseGeometry, dlon: float) -> BaseGeometry:
    return shapely.transform(geom, lambda c: c + np.array([dlon, 0.0]))


def _east_of_greenwich(coords: NDArray[np.float64]) -> NDArray[np.float64]:
    """Western longitudes counted on past 180, so a shape over the antimeridian is in one piece."""
    return np.column_stack([np.where(coords[:, 0] < 0.0, coords[:, 0] + 360.0, coords[:, 0]), coords[:, 1]])


def _wrap(geom: BaseGeometry) -> BaseGeometry:
    """Bring a shape drawn with longitudes beyond ±180 back into -180..180, split at the antimeridian."""
    minx, _, maxx, _ = geom.bounds
    if minx >= -180.0 and maxx <= 180.0:
        return geom
    parts = [geom.intersection(_WORLD)]
    if maxx > 180.0:
        parts.append(_shift(geom.intersection(shapely.box(180.0, -90.0, 540.0, 90.0)), -360.0))
    if minx < -180.0:
        parts.append(_shift(geom.intersection(shapely.box(-540.0, -90.0, -180.0, 90.0)), 360.0))
    return shapely.union_all(_polygons(parts))


def area_geometry(geojson: Mapping[str, Any]) -> BaseGeometry:
    """A GeoJSON Polygon or MultiPolygon as a valid shape in -180..180. A polygon whose longitudes
    span more than 180 degrees is read as crossing the antimeridian (the short way round)."""
    geom = shape(dict(geojson))
    out: list[BaseGeometry] = []
    for poly in _polygons([geom]):
        minx, _, maxx, _ = poly.bounds
        if maxx - minx > 180.0:
            poly = _wrap(shapely.transform(poly, _east_of_greenwich))
        out.extend(_polygons([shapely.make_valid(poly)]))
    return shapely.union_all(out) if out else shapely.Polygon()


def geodesic_circle(lon: float, lat: float, radius_m: float, segments: int = 64) -> BaseGeometry:
    """Everything within `radius_m` of a point, as polygons in lon/lat. The outline is drawn just
    outside the true circle, so nothing within the radius is left out."""
    d = min(radius_m / math.cos(math.pi / segments) / EARTH_RADIUS_M, 0.49 * math.pi)
    phi = math.radians(lat)
    theta = np.linspace(0.0, 2.0 * math.pi, segments, endpoint=False)
    lat2 = np.arcsin(
        np.clip(math.sin(phi) * math.cos(d) + math.cos(phi) * math.sin(d) * np.cos(theta), -1, 1)
    )
    dlon = np.arctan2(np.sin(theta) * math.sin(d) * math.cos(phi), math.cos(d) - math.sin(phi) * np.sin(lat2))
    lats = np.degrees(lat2)
    north, south = phi + d >= math.pi / 2, phi - d <= -math.pi / 2
    if north or south:  # the circle holds a pole: a cap bounded by one line across all longitudes
        lons = (lon + np.degrees(dlon) + 180.0) % 360.0 - 180.0
        order = np.argsort(lons)
        lons, lats = lons[order], lats[order]
        gap = lons[0] + 360.0 - lons[-1]
        edge = lats[-1] + (lats[0] - lats[-1]) * ((180.0 - lons[-1]) / gap if gap > 0 else 0.0)
        pole = 90.0 if north else -90.0
        ring = [(-180.0, edge), *zip(lons.tolist(), lats.tolist(), strict=True), (180.0, edge)]
        return shapely.make_valid(shapely.Polygon([*ring, (180.0, pole), (-180.0, pole)]))
    return _wrap(shapely.Polygon(np.column_stack([lon + np.degrees(dlon), lats])))


def _haversine_m(lon1: float, lat1: float, lon2: float, lat2: float) -> float:
    p1, p2 = math.radians(lat1), math.radians(lat2)
    a = (
        math.sin((p2 - p1) / 2) ** 2
        + math.cos(p1) * math.cos(p2) * math.sin(math.radians(lon2 - lon1) / 2) ** 2
    )
    return 2 * EARTH_RADIUS_M * math.asin(min(1.0, math.sqrt(a)))


def _area_km2(parts: Geoms) -> float:
    """Area on the sphere: planar area in the cylindrical equal-area projection."""
    if len(parts) == 0:
        return 0.0
    projected = shapely.transform(
        parts, lambda c: np.column_stack([np.radians(c[:, 0]), np.sin(np.radians(c[:, 1]))])
    )
    return float(shapely.area(projected).sum()) * (EARTH_RADIUS_M / 1000.0) ** 2


def lon_lat_bbox(parts: Geoms) -> list[float] | None:
    """West, south, east, north of the shapes, the short way round: west > east means the box
    crosses the antimeridian (as `core.tilemath.BBox`)."""
    if len(parts) == 0:
        return None
    b = shapely.bounds(parts)
    south, north = float(b[:, 1].min()), float(b[:, 3].max())
    spans = sorted(zip(b[:, 0].tolist(), b[:, 2].tolist(), strict=True))
    merged: list[list[float]] = []
    for lo, hi in spans:
        if merged and lo <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], hi)
        else:
            merged.append([lo, hi])
    west, east = merged[0][0], merged[-1][1]
    widest = west + 360.0 - east  # the gap that holds the antimeridian
    for (_, a_hi), (b_lo, _) in pairwise(merged):
        if b_lo - a_hi > widest:
            widest, west, east = b_lo - a_hi, b_lo, a_hi
    return [round(west, 5), round(south, 5), round(east, 5), round(north, 5)]


# ---------- soups: sets of polygons that stand for a region ----------


def _intersect(a: Geoms | None, b: Geoms) -> Geoms:
    if a is None:
        return b
    if len(a) == 0 or len(b) == 0:
        return cast(Geoms, np.empty(0, dtype=object))
    ia, ib = shapely.STRtree(b).query(a, predicate="intersects")
    return _polygons(shapely.intersection(a[ia], b[ib]))


def _subtract(a: Geoms | None, b: Geoms) -> Geoms:
    if a is None:
        a = cast(Geoms, np.array([_WORLD], dtype=object))
    if len(a) == 0 or len(b) == 0:
        return a
    ia, ib = shapely.STRtree(b).query(a, predicate="intersects")
    out: list[BaseGeometry] = []
    for i in range(len(a)):
        hits = ib[ia == i]
        out.append(a[i] if len(hits) == 0 else shapely.difference(a[i], shapely.union_all(b[hits])))
    return _polygons(out)


# ---------- constraints ----------


@dataclass
class _Item:
    """One constraint of one clue, as the solver sees it."""

    ref: str
    clue_id: str
    index: int
    kind: str
    model: Any  # the parsed constraint, None when invalid
    accepted: bool
    confidence: float
    weight: float
    role: ConstraintRole
    note: str = ""
    # filled for spatial kinds:
    in_codes: frozenset[str] | None = None  # country_in / driving side left
    out_codes: frozenset[str] | None = None  # country_not_in / driving side right
    positive: Callable[[_Tier], Geoms] | None = None  # the region as a soup
    negative: Geoms | None = None  # a region to subtract
    key: str = ""  # identifies the region for caching

    @property
    def spatial(self) -> bool:
        return (
            self.in_codes is not None
            or self.out_codes is not None
            or self.positive is not None
            or (self.negative is not None)
        )

    def view(self) -> SolverConstraint:
        return SolverConstraint(
            ref=self.ref,
            clue_id=self.clue_id,
            index=self.index,
            kind=self.kind,
            role=self.role,
            weight=round(self.weight, 6),
            note=self.note,
        )


def feature_key(value: NearFeatureValue) -> str:
    """Identifies a `near_feature` value, so hits find the constraints they answer."""
    return json.dumps(value.model_dump(mode="json"), sort_keys=True, separators=(",", ":"))


@dataclass(frozen=True)
class _Hits:
    points: NDArray[np.float64]  # lon, lat rows
    searched: BaseGeometry
    complete: bool


def _merge_hits(facts: SolverFacts | None) -> dict[str, _Hits]:
    """Every search for the same feature combined: the points found and the area covered."""
    grouped: dict[str, list[FeatureHits]] = {}
    for hit in facts.near_feature if facts else []:
        grouped.setdefault(feature_key(hit.value), []).append(hit)
    out: dict[str, _Hits] = {}
    for key, hits in grouped.items():
        points = sorted({(float(p[0]), float(p[1])) for h in hits for p in h.points})
        out[key] = _Hits(
            points=np.asarray(points, dtype=np.float64).reshape(-1, 2),
            searched=shapely.union_all([area_geometry(h.searched.model_dump()) for h in hits]),
            complete=not any(h.truncated for h in hits),
        )
    return out


def _collect(clues: Sequence[ClueView], hits: Mapping[str, _Hits], lay: Layers, opt: Options) -> list[_Item]:
    """Every constraint of every clue that isn't rejected, strongest first, with its role and region."""
    items: list[_Item] = []
    for clue in clues:
        if clue.status == "rejected":
            continue
        accepted = clue.status == "accepted"
        weight = 1.0 if accepted else opt.proposed_weight * clue.confidence
        for index, raw in enumerate(clue.constraints):
            item = _Item(
                ref=f"{clue.id}#{index}",
                clue_id=clue.id,
                index=index,
                kind=str(raw.get("kind", "?")),
                model=None,
                accepted=accepted,
                confidence=clue.confidence,
                weight=weight,
                role="enforced" if accepted or clue.confidence >= opt.enforce_min_confidence else "soft",
            )
            try:
                item.model = _CONSTRAINT.validate_python(raw)
            except ValidationError:
                item.role, item.note = "invalid", "not a constraint of 13 §5.4"
            else:
                _region(item, hits, lay, opt)
            items.append(item)
    # Accepted before proposed, then by confidence; the clue ID (a ULID, so its age) breaks ties.
    items.sort(key=lambda it: (not it.accepted, -it.confidence, it.clue_id, it.index))
    return items


def _region(item: _Item, hits: Mapping[str, _Hits], lay: Layers, opt: Options) -> None:
    c = item.model
    if isinstance(c, CountryIn):
        item.in_codes = frozenset(c.value)
    elif isinstance(c, CountryNotIn):
        item.out_codes = frozenset(c.value)
    elif isinstance(c, DrivingSide):
        if c.value == "left":
            item.in_codes = lay.left
        else:
            item.out_codes = lay.left
    elif isinstance(c, Within):
        soup = _polygons([area_geometry(c.value.model_dump())])
        item.positive, item.key = (lambda _tier: soup), f"within:{item.ref}"
    elif isinstance(c, NotWithin):
        item.negative, item.key = _polygons([area_geometry(c.value.model_dump())]), f"not_within:{item.ref}"
    elif isinstance(c, LatBand):
        lo, hi = c.value
        band = _polygons([shapely.box(-180.0, max(-90.0, lo - 1e-6), 180.0, min(90.0, hi + 1e-6))])
        item.positive, item.key = (lambda _tier: band), f"lat_band:{lo}:{hi}"
    elif isinstance(c, Biome):
        wanted = sorted(set(c.value))
        item.positive = lambda tier: cast(Geoms, tier.biomes[np.isin(tier.biome_of, wanted)])
        item.key = f"biome:{wanted}"
    elif isinstance(c, NearFeature):
        found = hits.get(feature_key(c.value))
        if found is None:
            item.role, item.note = "unresolved", "waits for a feature search"
        elif not found.complete:
            item.role, item.note = "unresolved", "the feature search was cut short; its hits rule nothing out"
        else:
            circles = [geodesic_circle(float(x), float(y), c.value.distance_m) for x, y in found.points]
            near = shapely.union_all(circles).intersection(found.searched) if circles else shapely.Polygon()
            soup = _polygons([near, _WORLD.difference(found.searched)])
            item.positive, item.key = (lambda _tier: soup), f"near_feature:{item.ref}"
            item.note = f"{len(found.points)} hit{'' if len(found.points) == 1 else 's'}"
    elif isinstance(c, Viewpoint):
        soup = _polygons([geodesic_circle(c.value.point[0], c.value.point[1], opt.viewpoint_radius_m)])
        item.positive, item.key = (lambda _tier: soup), f"viewpoint:{item.ref}"
    # sun and time_range have no region; `_Run` handles them.


# ---------- the space ----------


@dataclass(frozen=True)
class _Space:
    """What is left: country units still in, whether places outside every unit are still in, and
    the constraints with a shape, in the order they were applied."""

    mask: Mask | None = None
    ocean: bool = True
    shaped: tuple[_Item, ...] = ()
    allowed: frozenset[str] | None = None  # codes every country_in agreed on
    banned: frozenset[str] = frozenset()

    def add(self, item: _Item, lay: Layers) -> _Space:
        mask, ocean, allowed, banned = self.mask, self.ocean, self.allowed, self.banned
        if item.in_codes is not None:
            m = lay.units_with_any(item.in_codes)
            mask, ocean = (m if mask is None else mask & m), False
            allowed = item.in_codes if allowed is None else allowed & item.in_codes
        elif item.out_codes is not None:
            m = ~lay.units_all_in(item.out_codes)
            mask = m if mask is None else mask & m
            banned = banned | item.out_codes
        else:
            return _Space(mask, ocean, (*self.shaped, item), allowed, banned)
        return _Space(mask, ocean, self.shaped, allowed, banned)


class _Folder:
    """Materialises spaces, remembering the soups it has already built."""

    def __init__(self, lay: Layers) -> None:
        self.lay = lay
        self._soups: dict[tuple[str, tuple[str, ...]], Geoms | None] = {}

    def _shaped(self, shaped: tuple[_Item, ...], tier_name: str) -> Geoms | None:
        """The intersection of the shaped constraints; None for the whole world."""
        key = (tier_name, tuple(it.key for it in shaped))
        if key not in self._soups:
            if not shaped:
                self._soups[key] = None
            else:
                tier = self.lay.fine if tier_name == "fine" else self.lay.coarse
                before, last = self._shaped(shaped[:-1], tier_name), shaped[-1]
                if last.negative is not None:
                    self._soups[key] = _subtract(before, last.negative)
                else:
                    assert last.positive is not None
                    self._soups[key] = _intersect(before, last.positive(tier))
        return self._soups[key]

    def materialise(self, space: _Space, tier_name: str) -> Geoms | None:
        """The space as polygons; None for the whole world."""
        tier = self.lay.fine if tier_name == "fine" else self.lay.coarse
        soup = self._shaped(space.shaped, tier_name)
        if space.mask is None:
            return soup
        if not space.ocean:
            return _intersect(soup, cast(Geoms, tier.units[space.mask]))
        # Only exclusions so far: the world without the units that are out. An area laid over an
        # excluded unit that still counts for another country stays in.
        out = _subtract(soup, cast(Geoms, tier.units[~space.mask]))
        kept = cast(Geoms, tier.units[space.mask & self.lay.overlay])
        if len(kept):
            back = _intersect(soup, kept)
            out = cast(Geoms, np.concatenate([_subtract(out, back), back]))
        return out

    def empty(self, space: _Space) -> bool:
        """Nothing left? Decided on the coarse layers, and checked on the full ones before saying yes."""
        if space.mask is not None and not space.mask.any() and not space.ocean:
            return True
        return all(self._empty_at(space, tier_name) for tier_name in ("coarse", "fine"))

    def _empty_at(self, space: _Space, tier_name: str) -> bool:
        """`materialise(...)` has no area, found without building all of it."""
        tier = self.lay.fine if tier_name == "fine" else self.lay.coarse
        soup = self._shaped(space.shaped, tier_name)
        if soup is None:
            return False  # some unit is in, or the seas are
        if space.mask is None:
            return not _has_area(soup)
        if not space.ocean:
            units = cast(Geoms, tier.units[space.mask])
            ia, ib = shapely.STRtree(units).query(soup, predicate="intersects")
            return not any(
                _has_area(shapely.intersection(soup[a], units[b])) for a, b in zip(ia, ib, strict=True)
            )
        out = cast(Geoms, tier.units[~space.mask])
        if len(out) == 0:
            return not _has_area(soup)
        ia, ib = shapely.STRtree(out).query(soup, predicate="intersects")
        kept = cast(Geoms, tier.units[space.mask & self.lay.overlay])
        for i in range(len(soup)):
            hits = ib[ia == i]
            left = soup[i] if len(hits) == 0 else shapely.difference(soup[i], shapely.union_all(out[hits]))
            if _has_area(left):
                return False  # the excluded units don't cover this part
            if len(kept) and _has_area(shapely.intersection(soup[i], kept)):
                return False  # an area laid over an excluded unit still counts for another country
        return True


def _has_area(geoms: Any) -> bool:
    if geoms is None:
        return True
    return bool(np.any(shapely.area(geoms) > 0.0))


# ---------- candidates ----------


class _Cand:
    """A candidate's footprint: a point with a radius, or an area."""

    def __init__(self, view: CandidateView) -> None:
        self.view = view
        geom = view.geom
        if geom.get("type") == "Point":
            self.lon, self.lat = float(geom["coordinates"][0]), float(geom["coordinates"][1])
            self.radius = float(view.radius_m or 0.0)
            self.area: BaseGeometry | None = None
        else:
            self.area = area_geometry(geom)
            centre = self.area.representative_point() if not self.area.is_empty else shapely.Point(0, 0)
            self.lon, self.lat, self.radius = float(centre.x), float(centre.y), 0.0
        self._shapes: dict[float, BaseGeometry] = {}
        self._codes: dict[float, frozenset[str]] = {}

    def codes(self, lay: Layers, extra_m: float) -> frozenset[str]:
        """ISO codes of every country unit within `extra_m` of the footprint."""
        if extra_m not in self._codes:
            self._codes[extra_m] = _codes_at(self.shape(extra_m), lay)
        return self._codes[extra_m]

    def shape(self, extra_m: float = 0.0) -> BaseGeometry:
        """The footprint grown by `extra_m`."""
        if extra_m not in self._shapes:
            if self.area is None:
                r = self.radius + extra_m
                g = geodesic_circle(self.lon, self.lat, r) if r > 0 else shapely.Point(self.lon, self.lat)
            elif extra_m > 0:
                _, south, _, north = self.area.bounds
                widest = max(abs(south), abs(north))
                shrink = max(math.cos(math.radians(min(widest, 89.0))), 0.01)
                grown = self.area.buffer(math.degrees(extra_m / EARTH_RADIUS_M) / shrink)
                g = shapely.union_all(_polygons([_wrap(grown).intersection(_WORLD)]))
            else:
                g = self.area
            self._shapes[extra_m] = g
        return self._shapes[extra_m]


def _codes_at(geom: BaseGeometry, lay: Layers) -> frozenset[str]:
    out: set[str] = set()
    for i in lay.fine.unit_tree.query(geom, predicate="intersects"):
        out |= lay.codes[int(i)]
    return frozenset(out)


def _biomes_at(geom: BaseGeometry, lay: Layers) -> frozenset[int]:
    idx = lay.fine.biome_tree.query(geom, predicate="intersects")
    return frozenset(int(b) for b in lay.fine.biome_of[idx])


# ---------- the run ----------


@dataclass
class Solution:
    """What `solve()` returns. `summary` is what the trail keeps; `scores` is what goes on the candidates."""

    summary: SolverSummary
    scores: list[CandidateScore]
    space: Geoms | None
    """The space as polygons at drawing resolution; None for the whole world."""
    countries: dict[str, list[str]] = field(default_factory=dict)
    """ISO codes at each candidate (within the country tolerance)."""

    def space_geojson(self) -> dict[str, Any] | None:
        """The space as a GeoJSON MultiPolygon; None for the whole world."""
        if self.space is None:
            return None
        return cast(dict[str, Any], json.loads(shapely.to_geojson(shapely.MultiPolygon(list(self.space)))))


class _Run:
    """Everything that depends on the clues alone: roles, conflicts, the time window and the space."""

    def __init__(self, clues: Sequence[ClueView], facts: SolverFacts | None, opt: Options) -> None:
        self.lay = layers()
        self.opt = opt
        self.clues = {c.id: c for c in clues}
        self.hits = _merge_hits(facts)
        self.items = _collect(clues, self.hits, self.lay, opt)
        self.conflicts: list[SolverConflict] = []
        self.folder = _Folder(self.lay)
        self.time = self._fold_time()
        self._resolve_sun()
        self.space = self._fold_space()
        self.drawn, self.space_info = self._draw()
        self.constraints = [it.view() for it in self.items]

    # --- time ---

    def _fold_time(self) -> SolverTime | None:
        """The window every enforced `time_range` allows. It narrows `sun`; it rules out no place."""
        lo: datetime | None = None
        hi: datetime | None = None
        lo_ref = hi_ref = ""
        seen = False
        self._time_refs = ("", "")  # set even when an accepted clash returns early
        for it in self.items:
            if not isinstance(it.model, TimeRange) or it.role != "enforced":
                continue
            e, latest = _utc(it.model.value.earliest), _utc(it.model.value.latest)
            new_lo, new_lo_ref = (e, it.ref) if e and (lo is None or e > lo) else (lo, lo_ref)
            new_hi, new_hi_ref = (latest, it.ref) if latest and (hi is None or latest < hi) else (hi, hi_ref)
            if new_lo and new_hi and new_lo > new_hi:
                other = new_hi_ref if new_lo_ref == it.ref else new_lo_ref
                self.conflicts.append(SolverConflict(a=other, b=it.ref, what="time", pairwise=True))
                if it.accepted:
                    return SolverTime(earliest=new_lo, latest=new_hi, empty=True)
                it.role, it.note = "set_aside", f"leaves no time with {other}"
                continue
            lo, lo_ref, hi, hi_ref, seen = new_lo, new_lo_ref, new_hi, new_hi_ref, True
        self._time_refs = (lo_ref, hi_ref)
        return SolverTime(earliest=lo, latest=hi) if seen else None

    def _resolve_sun(self) -> None:
        """A `sun` constraint can be tested once it has a time window: its own, cut to the time range."""
        self.sun_windows: dict[str, tuple[float, float]] = {}
        window = self.time if self.time and not self.time.empty else None
        for it in self.items:
            if not isinstance(it.model, Sun) or it.role not in ("enforced", "soft"):
                continue
            v = it.model.value
            starts = [t for t in (_utc(v.time_from), window.earliest if window else None) if t]
            ends = [t for t in (_utc(v.time_to), window.latest if window else None) if t]
            if not starts or not ends:
                it.role, it.note = "unresolved", "waits for a time window (its own, or a time_range)"
                continue
            start, end = max(starts), min(ends)
            if start > end:
                clash = self._time_refs[0] if start != _utc(v.time_from) else self._time_refs[1]
                if clash:
                    self.conflicts.append(SolverConflict(a=clash, b=it.ref, what="time", pairwise=True))
                it.role, it.note = "set_aside", "its time window lies outside the time range"
                continue
            self.sun_windows[it.ref] = (start.timestamp(), end.timestamp())

    # --- space ---

    def _fold_space(self) -> _Space:
        space = _Space()
        applied: list[_Item] = []
        emptied = False
        for it in self.items:
            if it.role != "enforced" or not it.spatial:
                continue
            if emptied:
                continue  # nothing is left to narrow; the constraint still tests candidates
            nxt = space.add(it, self.lay)
            if not self.folder.empty(nxt):
                space = nxt
                applied.append(it)
                continue
            partner, pairwise = self._partner(applied, it)
            self.conflicts.append(SolverConflict(a=partner.ref, b=it.ref, what="space", pairwise=pairwise))
            if it.accepted:
                space, emptied = nxt, True
                applied.append(it)
            else:
                it.role, it.note = "set_aside", f"leaves nowhere with {partner.ref}"
        self.emptied = emptied
        return space

    def _partner(self, applied: Sequence[_Item], item: _Item) -> tuple[_Item, bool]:
        """What `item` clashes with: the first applied constraint it excludes on its own, or else the
        one at which the constraints before it, taken together, leave it nowhere."""
        for other in applied:
            if self.folder.empty(_Space().add(other, self.lay).add(item, self.lay)):
                return other, True
        space = _Space()
        for other in applied:
            space = space.add(other, self.lay)
            if self.folder.empty(space.add(item, self.lay)):
                return other, False
        return applied[-1], False  # not reached: the whole set was just found empty

    # --- candidates ---

    def _violates(self, it: _Item, cand: _Cand) -> bool:
        """Does the candidate break this constraint, on the full-resolution layers and within the
        kind's tolerance?"""
        c, opt, lay = it.model, self.opt, self.lay
        if it.in_codes is not None:
            return not (cand.codes(lay, opt.country_tolerance_m) & it.in_codes)
        if it.out_codes is not None:
            at = cand.codes(lay, opt.country_tolerance_m)
            return bool(at) and at <= it.out_codes
        if isinstance(c, Within):
            assert it.positive is not None
            return not bool(shapely.intersects(it.positive(lay.fine), cand.shape()).any())
        if isinstance(c, NotWithin):
            assert it.negative is not None
            return bool(shapely.union_all(it.negative).covers(cand.shape()))
        if isinstance(c, LatBand):
            _, south, _, north = cand.shape().bounds
            return north < c.value[0] or south > c.value[1]
        if isinstance(c, Biome):
            return not (_biomes_at(cand.shape(opt.biome_tolerance_m), lay) & set(c.value))
        if isinstance(c, NearFeature):
            found = self.hits[feature_key(c.value)]
            if not found.searched.covers(cand.shape()):
                return False  # at least partly outside what was searched: unknown
            if len(found.points) == 0:
                return True
            reach = cand.shape(c.value.distance_m)
            return not bool(shapely.intersects(reach, shapely.points(found.points)).any())
        if isinstance(c, Viewpoint):
            point = shapely.Point(c.value.point[0], c.value.point[1])
            return not cand.shape(opt.viewpoint_radius_m).intersects(point)
        if isinstance(c, Sun):
            return not self._sun_ok(it, cand)
        return False

    def _sun_ok(self, it: _Item, cand: _Cand) -> bool:
        """Is the sun at the constraint's azimuth (and elevation) at the candidate at some moment
        of the window? Sampled every 5 minutes (15 over more than two days, a year at most), and a
        moment between two samples counts when they straddle the azimuth."""
        v = it.model.value
        start, end = self.sun_windows[it.ref]
        end = min(end, start + 366 * 86_400.0)
        step = 300.0 if end - start <= 2 * 86_400.0 else 900.0
        times = np.arange(start, end + step, step, dtype=np.float64)
        times[-1] = end
        sub_lat, sub_lon = solar.subsolar_points(times)
        az, el = solar.azimuth_elevation(np.array([cand.lat]), np.array([cand.lon]), sub_lat, sub_lon)
        # A wide footprint sees the sun at slightly different angles across it.
        slack = math.degrees(cand.radius / EARTH_RADIUS_M)
        tol = v.tolerance_deg + slack
        diff = (az - v.azimuth_deg + 180.0) % 360.0 - 180.0
        if v.elevation_deg is None:
            el_ok = el > -0.833  # the sun is up (its upper limb, with refraction)
            el_between = (el[:-1] > -0.833) | (el[1:] > -0.833)
        else:
            el_ok = np.abs(el - v.elevation_deg) <= tol
            lo, hi = np.minimum(el[:-1], el[1:]) - tol, np.maximum(el[:-1], el[1:]) + tol
            el_between = (lo <= v.elevation_deg) & (v.elevation_deg <= hi)
        if bool(((np.abs(diff) <= tol) & el_ok).any()):
            return True
        crossing = (diff[:-1] * diff[1:] < 0) & (np.abs(diff[:-1]) + np.abs(diff[1:]) < 180.0)
        return bool((crossing & el_between).any())

    def _weight(self, clue_id: str) -> float:
        clue = self.clues.get(clue_id)
        if clue is None or clue.status == "rejected":
            return 0.0
        return 1.0 if clue.status == "accepted" else self.opt.proposed_weight * clue.confidence

    def judge(
        self, candidates: Sequence[CandidateView], prior: Mapping[str, float]
    ) -> tuple[list[CandidateScore], list[SolverElimination], dict[str, list[str]], int]:
        """Scores for every candidate, the eliminations, the countries at each candidate, and how
        many candidates are in play (not rejected or confirmed by the operator)."""
        opt = self.opt
        cands = [_Cand(c) for c in sorted(candidates, key=lambda c: c.id)]
        enforced = [it for it in self.items if it.role == "enforced" and it.model is not None]
        enforced = [it for it in enforced if not isinstance(it.model, TimeRange)]
        soft = [it for it in self.items if it.role == "soft" and not isinstance(it.model, TimeRange)]
        scores: list[CandidateScore] = []
        gone: list[SolverElimination] = []
        countries: dict[str, list[str]] = {}
        for cand in cands:
            v = cand.view
            countries[v.id] = sorted(cand.codes(self.lay, opt.country_tolerance_m))
            decided = v.status in ("rejected", "confirmed")  # the operator's; the solver leaves them be
            by = None if decided else next((it for it in enforced if self._violates(it, cand)), None)
            broken = {it.clue_id for it in soft if self._violates(it, cand)} - set(v.contradicts)
            parts = {
                "support": opt.w_support * sum(self._weight(c) for c in dict.fromkeys(v.supports)),
                "contradict": -opt.w_contradict * sum(self._weight(c) for c in dict.fromkeys(v.contradicts)),
                "soft_constraints": -opt.w_soft * sum(self._weight(c) for c in sorted(broken)),
                "confidence": opt.w_confidence * v.confidence,
                "prior": opt.w_prior * float(prior.get(v.id, 0.0)),
            }
            parts = {k: round(x, 6) + 0.0 for k, x in parts.items()}
            score = round(sum(parts.values()), 6) + 0.0
            eliminated_by = f"{by.ref}:{by.kind}" if by else None
            if by:
                gone.append(SolverElimination(id=v.id, by=by.ref, clue_id=by.clue_id, kind=by.kind))
            scores.append(
                CandidateScore(id=v.id, score=score, score_parts=parts, eliminated_by=eliminated_by)
            )
        # Rank what is still in play: not ruled out, and not already decided by the operator.
        live = [
            (sc, c.view)
            for sc, c in zip(scores, cands, strict=True)
            if sc.eliminated_by is None and c.view.status not in ("rejected", "confirmed")
        ]
        in_play = sum(1 for c in cands if c.view.status not in ("rejected", "confirmed"))
        live.sort(key=lambda pair: (-(pair[0].score or 0.0), -pair[1].confidence, pair[1].id))
        for rank, (sc, _) in enumerate(live, start=1):
            sc.rank = rank
        return scores, gone, countries, in_play

    # --- output ---

    def _draw(self) -> tuple[Geoms | None, SolverSpace]:
        space = self.space
        if space.mask is None and not space.shaped:
            return None, SolverSpace(constrained=False, empty=False)
        soup = None if self.emptied else self.folder.materialise(space, "coarse")
        if self.emptied or soup is None or len(soup) == 0 or float(shapely.area(soup).sum()) == 0.0:
            if not self.emptied:
                # The coarse layers lost a sliver the full ones still have: draw that.
                soup = self.folder.materialise(space, "fine")
            if self.emptied or soup is None or len(soup) == 0:
                empty = cast(Geoms, np.empty(0, dtype=object))
                return empty, SolverSpace(constrained=True, empty=True, country_count=0, countries=[])
        countries = self._countries(space, soup)
        info = SolverSpace(
            constrained=True,
            empty=False,
            bbox=lon_lat_bbox(soup),
            area_km2=round(_area_km2(soup), 1),
            country_count=len(countries),
            countries=countries if len(countries) <= MAX_COUNTRIES_LISTED else None,
        )
        return _generalise(soup, self.opt.max_space_vertices), info

    def _countries(self, space: _Space, soup: Geoms) -> list[str]:
        """ISO codes the space touches and no country constraint has ruled out."""
        lay = self.lay
        if space.shaped:
            idx = np.unique(lay.fine.unit_tree.query(soup, predicate="intersects")[1])
            mask = np.zeros(len(lay.codes), dtype=np.bool_)
            mask[idx] = True
            if space.mask is not None:
                mask &= space.mask
        else:
            assert space.mask is not None
            mask = space.mask
        codes: set[str] = set()
        for i in np.flatnonzero(mask):
            codes |= lay.codes[int(i)]
        if space.allowed is not None:
            codes &= space.allowed
        return sorted(codes - space.banned)


def _utc(t: datetime | None) -> datetime | None:
    return None if t is None else (t if t.tzinfo else t.replace(tzinfo=UTC)).astimezone(UTC)


def _generalise(soup: Geoms, max_vertices: int) -> Geoms:
    """The soup with at most `max_vertices` vertices: outlines are simplified step by step, and
    polygons that vanish at a step are dropped. Small spaces come back untouched."""
    out = soup
    for tolerance in (0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0):
        if int(shapely.get_num_coordinates(out).sum()) <= max_vertices:
            break
        out = _polygons(shapely.make_valid(shapely.simplify(soup, tolerance, preserve_topology=False)))
    return out


def _digest(payload: Mapping[str, Any]) -> str:
    return hashlib.sha256(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def _text(total: int, gone: Sequence[SolverElimination], conflicts: Sequence[SolverConflict]) -> str:
    if total == 0:
        line = "no candidates yet"
    elif not gone:
        line = f"ranked {total} candidate{'s' if total != 1 else ''}; none eliminated"
    else:
        reasons: dict[tuple[str, str], int] = {}
        for g in gone:
            reasons[(g.kind, g.clue_id)] = reasons.get((g.kind, g.clue_id), 0) + 1
        ordered = sorted(reasons.items(), key=lambda kv: (-kv[1], kv[0]))
        why = "; ".join(f"{n} by {kind} from clue {clue}" for (kind, clue), n in ordered[:3])
        more = f"; and {len(ordered) - 3} more reasons" if len(ordered) > 3 else ""
        line = f"eliminated {len(gone)} of {total} candidates: {why}{more}"
    if conflicts:
        line += f"; {len(conflicts)} conflict{'s' if len(conflicts) != 1 else ''} between constraints"
    return line


_RUNS: OrderedDict[str, _Run] = OrderedDict()
_RUNS_LOCK = threading.Lock()
_RUNS_KEPT = 16


def _run(clues: Sequence[ClueView], facts: SolverFacts | None, options: Options) -> _Run:
    """The clue-only part of a pass. It is the costly part and changes less often than the
    candidates do, so the newest few are kept."""
    key = _digest(
        {
            "clues": [
                c.model_dump(mode="json", include={"id", "status", "confidence", "constraints"})
                for c in sorted(clues, key=lambda c: c.id)
            ],
            "facts": facts.model_dump(mode="json") if facts else None,
            "options": repr(options),
        }
    )
    with _RUNS_LOCK:
        if key in _RUNS:
            _RUNS.move_to_end(key)
            return _RUNS[key]
    run = _Run(clues, facts, options)
    with _RUNS_LOCK:
        _RUNS[key] = run
        while len(_RUNS) > _RUNS_KEPT:
            _RUNS.popitem(last=False)
    return run


def solve(
    clues: Sequence[ClueView],
    candidates: Sequence[CandidateView],
    *,
    facts: SolverFacts | None = None,
    prior: Mapping[str, float] | None = None,
    options: Options = DEFAULT_OPTIONS,
) -> Solution:
    """Combine the clues' constraints, eliminate and rank the candidates (13 §4.1, GEO-012).

    `facts` is tool output the solver can't work out itself (feature hits for `near_feature`).
    `prior` maps candidate IDs to a learned prior in 0..1; its weight is 0 for now (GEO-018).
    """
    run = _run(clues, facts, options)
    scores, gone, countries, in_play = run.judge(candidates, prior or {})
    ranked = sorted((sc for sc in scores if sc.rank is not None), key=lambda sc: sc.rank or 0)
    body = {
        "constraints": [c.model_dump(mode="json") for c in run.constraints],
        "conflicts": [c.model_dump(mode="json") for c in run.conflicts],
        "space": run.space_info.model_dump(mode="json"),
        "time": run.time.model_dump(mode="json") if run.time else None,
        "scores": [sc.model_dump(mode="json") for sc in scores],
    }
    summary = SolverSummary(
        digest=_digest(body),
        text=_text(in_play, gone, run.conflicts),
        constraints=run.constraints,
        conflicts=run.conflicts,
        space=run.space_info,
        time=run.time,
        candidates=in_play,
        ranked=[SolverRanked(id=sc.id, rank=sc.rank or 0, score=sc.score or 0.0) for sc in ranked[:50]],
        eliminated=gone[:500],
    )
    return Solution(summary=summary, scores=scores, space=run.drawn, countries=countries)


def clear_cache() -> None:
    """Forget kept passes (tests)."""
    with _RUNS_LOCK:
        _RUNS.clear()
