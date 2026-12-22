# 0037 — Overhead search reads the public satellite embeddings by range request

- **Status:** Accepted (card W1.11, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** GEO-027, NFR-005, EVD-001

## Context
GEO-027 asks for places that look like a picked patch from above, and places that changed between two years, without an account and without training a model. AlphaEarth Foundations publishes what that needs: for each year from 2017 to 2025 and each 10 m of land, 64 numbers that describe a year of satellite passes over that spot. Two spots that look and behave alike have numbers that point the same way, so the comparison is a cosine.

The card left open whether the files can be read without an account. They can (checked 2026-12-22): the bucket `alphaearth_foundations` on Cloud Storage answers listings, `HEAD` and range requests over plain HTTPS, with no sign-in and no billing project, although its README still says that the requester pays.

What the files look like decides the rest:

- A year is about 33,000 Cloud Optimized GeoTIFFs of 8,192 × 8,192 pixels, each in its UTM zone. A file is up to 3 GB.
- The 64 bands are stored one after another in tiles of 1,024 × 1,024 pixels, compressed with zstd. One tile of one band is about 0.7 MB, so a 10 km square of ground in all bands is about 46 MB. Each file also holds coarser copies (20 m, 40 m, …).
- The file names say nothing about where a file lies. An index (`aef_index.parquet`, 70 MB) does, one row per file, sorted by place.

## Decision
- **The index is read by range too.** The adapter reads the Parquet footer (21 KB), picks the row groups whose statistics touch the area, and reads only the six columns it needs, about 1.5 MB per group. The `parquet` crate decodes them; the adapter fetches the bytes itself through `ctx.http`.
- **Files are read a band at a time, and compared as they come.** Each cell of the search grid stands for a square of `size_m`, compared by the mean of its cells. The sums run band by band as whole numbers, so memory doesn't grow with the 64 bands and the result doesn't depend on the order of arrival. The means are what the dataset itself uses for its coarser copies.
- **Coarser copies keep a large area affordable.** Without a `resolution_m`, the search takes the finest copy that stays within `max_tiles` tiles per band (9, about 400 MB a year). An area over `max_area_km2` (10,000) is refused before any request.
- **What is fetched is kept in a cache of the adapter's own.** `RunContext::cache_dir()` is new: a directory per adapter on the evidence filesystem (`<evidence>/cache/<adapter>`) that outlives a run, is not evidence, and is left out of the backup. `geo_embed` names an entry by the hash of the file, its version (ETag) and the range, removes the least recently used past `cache_mb` (2,048), and always asks the source for a file's current version first. A second search over the same area needs a handful of requests.
- **Files that change are noticed.** Every range after the first carries `If-Match`. A file replaced during a run fails the run, which can then be repeated, instead of mixing two versions.
- **The evidence is the heat layer, not the embeddings.** The run captures one PNG. Its `transform` holds the whole input, the places found, and for each file read its address, year, ETag, generation, MD5, size, tiles and a SHA-256 over the bytes used. That is enough to repeat the search and to prove that it read the same data; the hundreds of megabytes behind it stay public and are not copied into the case.
- **A place is a connected region, not a peak.** The best cell and all cells joined to it that score at least half way between the ordinary score of the area and its own are one place. Otherwise the twenty best matches are twenty cells of the same solar farm. The place that the patch itself lies in is left out.
- **The picture is in Web Mercator**, transparent where nothing stands out, and carries its corners, so that a map lays it over itself without reprojecting.

## Alternatives considered
- **Earth Engine or another hosted search.** Needs an account and tells the host exactly what is looked for.
- **Capturing the tiles as evidence.** Up to 400 MB per year and search, of public data that the hashes already pin down.
- **Holding the index in the repository, or downloading it whole.** It is 70 MB and can change with a new year. Reading the part for one area costs 1.5 to 3 MB.
- **A GDAL binding.** It reads all of this, but brings its own HTTP client, which the egress rule forbids (04 §3 rule 1), and a large C++ dependency.
- **The tile service (13 §8) as the cache.** It holds pictures by zoom and tile number, not byte ranges of files.
- **Peaks with a minimum distance.** Tried first, and it filled the list with one site.

## Consequences
- Two dependencies: `parquet` (without Arrow) and `zstd`, which builds the C library. The crate is compiled with optimisation in development builds too, because the sums are slow without it.
- Google's storage sees which parts of which files are asked for, so roughly the area searched, through the adapter's egress route. It sees neither the patch nor what the search is for.
- Any adapter can use `cache_dir()`. It is for public data only, and each adapter keeps its own size in bounds.
- The operator can delete `<evidence>/cache` at any time; the next search fetches what it needs again.
- Scores compare places within one search. 0.8 can be a strong match in one landscape and ordinary in another, so each result gives the area's median and its percentile.
- The embeddings describe a whole year, at 10 m. They find land use, large structures and lasting change, not vehicles, single houses or a particular day.
