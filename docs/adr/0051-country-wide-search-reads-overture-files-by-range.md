# 0051 — Country-wide feature search reads Overture's public files by range request

- **Status:** Accepted (card U3 of the upgrades the owner chose on 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** GEO-029, GEO-012, GEO-015, NFR-003

## Context
A `near_feature` constraint ("a rail bridge over 100 m that crosses a river") is only as useful as the area it can be checked over. `geo_overpass` asks a shared public server and refuses areas over 2,500 km², so the agent had to guess a region first. Early in an investigation the question is about a country.

Overture Maps publishes OpenStreetMap's roads, railways, water, buildings and points of interest every month as GeoParquet files on a public bucket, without an account. The files are large (the transportation segments alone are 73 GB) but sorted by place, in row groups of some ten thousand rows that carry the bounds of what they hold. A reader that asks for byte ranges needs a small part of them.

## Decision
- **A new adapter, `geo_overture`, reads the files itself**, by range request through `ctx.http`, with the `parquet` crate's column readers on the bytes it fetched. No database, no account, no copy of the planet.
- **It fetches in stages, and stops asking early.** The bounds in a file's footer rule out files and row groups; the kind and box of each row rule out rows; only then are geometries read, those of the smaller side first, so that the other side is read only where it can still match. Distances are exact, between the shapes and not their boxes.
- **The input is `geo_overpass`'s**: a `near_feature` constraint in OpenStreetMap tags, over a country, a box or a polygon, with an optional least length. The adapter knows which Overture table holds which tag and refuses a tag Overture doesn't carry, naming what it does carry and `geo_overpass`. It never answers "nothing" to a question the data can't answer.
- **The bytes a run may read are capped** (`max_read_mb`, 12,000). The cost of each stage is known from the footers before it is read, so a search over the cap stops with the amount it would need. A cache on the evidence volume (`ctx.cache_dir()`, `cache_mb`, 2,048) keeps parts between runs; a part is named by its file's version, and every request says `If-Match`.
- **The evidence is one GeoJSON file**: every hit, the area searched, whether the answer is complete, the release, and each file with the bytes read. The releases themselves are taken down after 60 days, so the file has to stand on its own.
- **The solver gets the hits and the searched area.** Places outside every hit are ruled out only when the answer is complete. It isn't when a least length was asked for, when hits were left out, or when a table is known to lack some features of that kind (points of interest).

## Alternatives considered
- **DuckDB with its spatial extension**: answers this in a few lines of SQL, but brings its own HTTP client, which would go around egress, and a large C++ build.
- **`parquet` with Arrow, or GeoArrow and GDAL**: Arrow adds some twenty crates for a dozen columns that the low-level readers give directly.
- **A local copy** (an OpenStreetMap extract in PostGIS): fast afterwards, but hours of import and hundreds of gigabytes for a planet, and it has to be kept up to date.
- **Overpass in tiles over a country**: hundreds of heavy queries on a server run for the community.

## Consequences
- Measured from a data centre on release 2026-12-16.0, for rail bridges of at least 100 m within 30 m of a river: Luxembourg 82 MB in 12 s, Germany 2.5 GB in 34 s, the United States 10.3 GB in 139 s. On a home line the bytes decide: 10 GB at 100 Mbit/s take about 14 minutes, within the run's 30.
- Overture is a month behind OpenStreetMap and keeps part of its tags. `geo_overpass` stays for small areas, rare tags and today's data.
- The layout belongs to Overture. A renamed column or table ends a run with a `ParseError` that names it; the live canary shows it first.
- The bucket sees which files and parts are read, so roughly which region is of interest, and nothing about a case.
