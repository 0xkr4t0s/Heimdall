"""Build the solver's bundled layers (13 §5.4, GEO-012): countries and biomes.

Run from the repository root when a source is updated:

    uv run --no-project --python 3.12 --with pyshp --with shapely==2.2.0 \
        python scripts/build_geoint_data.py \
        --countries ne_10m_admin_0_countries.geojson \
        --subunits ne_10m_admin_0_map_subunits.geojson \
        --disputed ne_10m_admin_0_disputed_areas.geojson \
        --ecoregions Ecoregions2017.shp

It reads local files only; download them first from the URLs in SOURCES (docs/11-data-sources.md).
It writes `crates/heimdall-solver/data/{countries,biomes}[_coarse].wkb.gz` and `layers.json` (sources,
input hashes, the country codes of every polygon, the biome of every polygon, output hashes).

Countries: Natural Earth admin-0 at 1:10m, one polygon per unit, with ISO 3166-1 alpha-2 codes.
A unit may carry more than one code, and units may overlap: a place counts as every code of every
unit it lies in. That covers ISO codes Natural Earth files under another country (French Guiana is
`GF` and `FR`), features with no code of their own, and areas where more than one country's signs,
plates or administration are plausible (OVERLAPS).

Biomes: RESOLVE Ecoregions 2017, dissolved to the 14 biome numbers and generalised.

Each layer comes at two levels. The solver tests candidates against the full one. It draws the
candidate space from the coarse one (countries generalised to about 5 km, polygon for polygon;
biomes to about 10 km without patches under about 100 km2), and checks an empty result against the
full one.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import shapely
from shapely.geometry import shape
from shapely.geometry.base import BaseGeometry

SOURCES = {
    "countries": {
        "name": "Natural Earth 5.1.2, Admin 0 - Countries, 1:10m",
        "url": "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_10m_admin_0_countries.geojson",
        "licence": "Public domain",
    },
    "subunits": {
        "name": "Natural Earth 5.1.2, Admin 0 - Map Subunits, 1:10m",
        "url": "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_10m_admin_0_map_subunits.geojson",
        "licence": "Public domain",
    },
    "disputed": {
        "name": "Natural Earth 5.1.2, Admin 0 - Breakaway, Disputed Areas, 1:10m",
        "url": "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_10m_admin_0_disputed_areas.geojson",
        "licence": "Public domain",
    },
    "ecoregions": {
        "name": "RESOLVE Ecoregions 2017",
        "url": "https://storage.googleapis.com/teow2016/Ecoregions2017.zip",
        "licence": "CC BY 4.0",
        "attribution": "Dinerstein et al. (2017), An Ecoregion-Based Approach to Protecting Half the "
        "Terrestrial Realm, BioScience 67(6). Ecoregions 2017 (c) Resolve.",
    },
}

GRID = 1e-4  # coordinates snap to this (about 11 m), which also makes the build repeatable
BIOME_TOLERANCE = 0.02  # degrees; ecoregion borders are generalised to about 2 km
COARSE_COUNTRY_TOLERANCE = 0.05  # degrees; the candidate space is drawn at about 5 km
COARSE_BIOME_TOLERANCE = 0.1
COARSE_BIOME_MIN_AREA = 0.01  # square degrees; smaller patches are left out of the drawn space

# Natural Earth features that have no ISO code of their own (by ADM0_A3) and the codes they count for.
UNCODED: dict[str, list[str]] = {
    "ESB": ["CY", "GB"],  # Dhekelia
    "WSB": ["CY", "GB"],  # Akrotiri
    "CYN": ["CY"],  # northern Cyprus
    "CNM": ["CY"],  # Cyprus buffer zone
    "SOL": ["SO"],  # Somaliland
    "USG": ["CU", "US"],  # Guantanamo Bay
    "KAS": ["IN", "PK"],  # Siachen Glacier
    "SPI": ["AR", "CL"],  # Southern Patagonian Ice Field
    "BRT": ["EG", "SD"],  # Bir Tawil
}
# Reefs and banks with no code and no settlement: left out.
DROPPED = {"PGA", "BJN", "SER", "SCR"}

# ISO codes Natural Earth's countries layer files under another country, by SU_A3 of the map subunit
# that outlines them. Polygons of the countries layer inside the subunit get the code as well.
SUBUNIT_CODES: dict[str, str] = {
    "GUF": "GF",
    "GLP": "GP",
    "MTQ": "MQ",
    "REU": "RE",
    "MYT": "YT",
    "NLY": "BQ",
    "NSV": "SJ",
    "NJM": "SJ",
    "BVT": "BV",
    "TKL": "TK",
    "CXR": "CX",
    "CCK": "CC",
}

# Areas of the disputed layer (by BRK_A3) that also count for the listed codes.
OVERLAPS: dict[str, list[str]] = {
    "B89": ["UA"],  # Crimea
    "B05": ["PK"],
    "C01": ["PK"],
    "B08": ["IN"],
    "B09": ["IN"],
    "B06": ["IN"],
    "B07": ["IN"],
    "B00": ["CN"],
    "B01": ["CN"],
    "B02": ["CN"],
    "B03": ["CN"],
    "B04": ["CN"],
    "B16": ["SY"],  # Golan Heights
    "B58": ["LB"],  # Shebaa Farms
    "B98": ["PS"],  # East Jerusalem
    "B78": ["PS"],
    "B79": ["PS"],
    "B99": ["PS"],
    "B54": ["IL"],  # West Bank
    "B28": ["MA"],  # Western Sahara
    "B19": ["EH", "MA"],
    "B57": ["RS"],  # Kosovo
    "B38": ["AM"],  # Nagorno-Karabakh
    "B13": ["SS"],  # Abyei
    "B93": ["SD"],  # Halayib Triangle
    "B17": ["SS"],  # Ilemi Triangle
}


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _polygons(geom: BaseGeometry) -> list[BaseGeometry]:
    """The polygons of a geometry, snapped to the grid and made valid; empty ones dropped."""
    snapped = shapely.set_precision(shapely.make_valid(geom), GRID)
    parts = shapely.get_parts(snapped) if snapped.geom_type != "Polygon" else [snapped]
    out: list[BaseGeometry] = []
    for part in parts:
        if part.geom_type == "Polygon" and not part.is_empty:
            out.append(part)
        elif part.geom_type in ("MultiPolygon", "GeometryCollection"):
            out.extend(p for p in shapely.get_parts(part) if p.geom_type == "Polygon" and not p.is_empty)
    return out


def _features(path: Path) -> list[dict[str, Any]]:
    return json.loads(path.read_text(encoding="utf-8"))["features"]


def build_countries(
    countries: Path, subunits: Path, disputed: Path
) -> tuple[list[BaseGeometry], list[list[str]], list[int]]:
    """The country polygons, the codes of each, and which of them are overlays (areas laid over
    the polygons of the countries layer that count for further codes)."""
    extra: list[tuple[str, BaseGeometry]] = []
    for f in _features(subunits):
        code = SUBUNIT_CODES.get(f["properties"]["SU_A3"])
        if code:
            extra.append((code, shape(f["geometry"]).buffer(0.01)))
    if {c for c, _ in extra} != set(SUBUNIT_CODES.values()):
        raise SystemExit("a subunit named in SUBUNIT_CODES is missing from the subunits layer")

    units: list[tuple[list[str], BaseGeometry, bool]] = []
    for f in _features(countries):
        p = f["properties"]
        a3 = p["ADM0_A3"]
        if a3 in DROPPED:
            continue
        code = p["ISO_A2_EH"]
        codes = UNCODED.get(a3) or ([code] if len(code) == 2 and code.isalpha() else None)
        if codes is None:
            raise SystemExit(f"{p['ADMIN']} ({a3}) has no ISO code: add it to UNCODED or DROPPED")
        for poly in _polygons(shape(f["geometry"])):
            point = poly.representative_point()
            also = sorted({c for c, area in extra if area.contains(point)} - set(codes))
            units.append((sorted([*codes, *also]), poly, False))

    seen: set[str] = set()
    for f in _features(disputed):
        brk = f["properties"]["BRK_A3"]
        if brk in OVERLAPS:
            seen.add(brk)
            units.extend((sorted(OVERLAPS[brk]), poly, True) for poly in _polygons(shape(f["geometry"])))
    if seen != set(OVERLAPS):
        raise SystemExit(f"not in the disputed layer: {sorted(set(OVERLAPS) - seen)}")

    # A stable order: by codes, then by position.
    units.sort(key=lambda u: (u[0], u[1].bounds, u[1].wkb_hex))
    return [u[1] for u in units], [u[0] for u in units], [i for i, u in enumerate(units) if u[2]]


def build_biomes(ecoregions: Path) -> tuple[list[BaseGeometry], list[int]]:
    import shapefile  # pyshp; only this script needs it

    by_biome: dict[int, list[BaseGeometry]] = {}
    reader = shapefile.Reader(str(ecoregions), encoding="latin1")
    for sr in reader.iterShapeRecords():
        biome = int(sr.record["BIOME_NUM"])
        if not 1 <= biome <= 14:
            continue  # rock and ice has no biome
        geom = shapely.make_valid(shape(sr.shape.__geo_interface__))
        by_biome.setdefault(biome, []).append(shapely.simplify(geom, BIOME_TOLERANCE, preserve_topology=True))
    geoms: list[BaseGeometry] = []
    biomes: list[int] = []
    for biome in sorted(by_biome):
        merged = shapely.simplify(shapely.union_all(by_biome[biome]), BIOME_TOLERANCE, preserve_topology=True)
        parts = sorted(_polygons(merged), key=lambda g: (g.bounds, g.wkb_hex))
        geoms.extend(parts)
        biomes.extend([biome] * len(parts))
    return geoms, biomes


def coarse_countries(geoms: list[BaseGeometry]) -> list[BaseGeometry]:
    """The same polygons in the same order, generalised; none may vanish."""
    out = list(shapely.simplify(geoms, COARSE_COUNTRY_TOLERANCE, preserve_topology=True))
    for i, g in enumerate(out):
        if g.is_empty or not g.is_valid or g.geom_type != "Polygon":
            out[i] = geoms[i]
    return out


def coarse_biomes(geoms: list[BaseGeometry], biomes: list[int]) -> tuple[list[BaseGeometry], list[int]]:
    out_g: list[BaseGeometry] = []
    out_b: list[int] = []
    for g, b in zip(geoms, biomes, strict=True):
        if g.area < COARSE_BIOME_MIN_AREA:
            continue
        s = shapely.simplify(g, COARSE_BIOME_TOLERANCE, preserve_topology=True)
        if s.is_empty or not s.is_valid or s.geom_type != "Polygon":
            s = g
        out_g.append(s)
        out_b.append(b)
    return out_g, out_b


def _write(out: Path, name: str, geoms: list[BaseGeometry]) -> dict[str, Any]:
    wkb = shapely.to_wkb(shapely.GeometryCollection(geoms), byte_order=1)
    path = out / f"{name}.wkb.gz"
    with (
        path.open("wb") as raw,
        gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz,
    ):
        gz.write(wkb)
    return {
        "file": path.name,
        "sha256": _sha256(path),
        "bytes": path.stat().st_size,
        "polygons": len(geoms),
        "vertices": int(shapely.get_num_coordinates(shapely.GeometryCollection(geoms))),
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for name in ("countries", "subunits", "disputed", "ecoregions"):
        ap.add_argument(f"--{name}", type=Path, required=True)
    ap.add_argument("--out", type=Path, default=Path("crates/heimdall-solver/data"))
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    country_geoms, codes, overlay = build_countries(args.countries, args.subunits, args.disputed)
    biome_geoms, biomes = build_biomes(args.ecoregions)
    coarse_biome_geoms, coarse_biome = coarse_biomes(biome_geoms, biomes)
    manifest = {
        "built": datetime.now(UTC).date().isoformat(),
        "tools": {"shapely": shapely.__version__, "geos": ".".join(map(str, shapely.geos_version))},
        "grid_deg": GRID,
        "sources": {
            name: {**meta, "sha256": _sha256(getattr(args, name)), "file": getattr(args, name).name}
            for name, meta in SOURCES.items()
        },
        "countries": {**_write(args.out, "countries", country_geoms), "codes": codes, "overlay": overlay},
        "countries_coarse": {
            **_write(args.out, "countries_coarse", coarse_countries(country_geoms)),
            "tolerance_deg": COARSE_COUNTRY_TOLERANCE,
        },
        "biomes": {
            **_write(args.out, "biomes", biome_geoms),
            "tolerance_deg": BIOME_TOLERANCE,
            "biome": biomes,
        },
        "biomes_coarse": {
            **_write(args.out, "biomes_coarse", coarse_biome_geoms),
            "tolerance_deg": COARSE_BIOME_TOLERANCE,
            "min_area_deg2": COARSE_BIOME_MIN_AREA,
            "biome": coarse_biome,
        },
    }
    (args.out / "layers.json").write_text(
        json.dumps(manifest, separators=(",", ":")) + "\n", encoding="utf-8"
    )
    for layer in ("countries", "countries_coarse", "biomes", "biomes_coarse"):
        m = manifest[layer]
        print(f"{layer}: {m['polygons']} polygons, {m['vertices']} vertices, {m['bytes'] / 1e6:.1f} MB")  # noqa: T201


if __name__ == "__main__":
    main()
