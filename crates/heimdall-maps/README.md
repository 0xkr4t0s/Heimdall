# heimdall-maps

The map's server side in Rust (card R17, ADR-0043, GEO-003): the PMTiles v3 format, the basemap extract and fetch, the imagery tile service with its disk cache, and the `/map/*` routes. It replaces `backend/heimdall/maps/` (`basemap.py`, `extract.py`, `tiles.py`), the PMTiles reader and writer it uses from the `pmtiles` package (3.8.2), and `api/routes/mapping.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `pmtiles` | Header (127 bytes), Hilbert tile ids, varint directories, `find_tile`, gzip as CPython 3.12 writes it, `Writer` (dedupe, run lengths, leaf directories) | `pmtiles.tile`, `pmtiles.writer` |
| `extract` | `RangeReader`, `plan`, `wanted_ids`, `spans`, `extract()` (header, directories, merged range reads, four at a time), the extract's metadata and header | `maps/extract.py` |
| `basemap` | `MapPaths`, `basemap_info`, `fetch_basemap` (latest build, extract, glyphs and sprites eight at a time, manifest), the retrying `get` | `maps/basemap.py` |
| `tiles` | `TileService` (source check, Redis rate limit `ratelimit:tiles:<name>`, egress client per route), `TileCache` (atomic writes, absent markers), `sniff_image` | `maps/tiles.py` |
| `cover` | Which blocks are asked for in place of one tile, with their three decoys (13 §8.2, ADR-0076) | new |
| `decoys` | Where a region's three decoys are, drawn once and kept | new |
| `flights` | One fetch per block with its decoys, two at a time, a failure remembered for 15 s | new |
| `streets` | The street map read by range from the planet archive, and its blocks on disk | new |
| `streaming` | On or off, the built-in satellite source, the world map that installs itself | new |
| `routes` | `router(MapsState)`: `/map/streaming`, `/map/streets/{z}/{x}/{y}`, `GET /map/config`, `/map/basemap.pmtiles` (ranges), `/map/fonts/{fontstack}/{file}`, `/map/sprites/{name}`, `/map/tiles/{source}/{z}/{x}/{y}` | `api/routes/mapping.py` |
| `pyjson`, `pystr`, `pyfmt`, `urljoin` | The parts of Python's `json`, `str`, number formatting and `urljoin` the above depend on (ordered objects, lone surrogates, `$` before a final newline, Unicode digits) | standard library |

Every request goes through `heimdall-egress`: `fetch_basemap` and the tile service build their clients with `build_http_client(route_for(settings, "basemap" | "tiles"))` after `ensure_route_up`, and fail closed when the route is down. `heimdall-api` (R21) mounts `router(state)` under `/api` behind the operator sign-in, security headers and fallbacks; `MapsState` holds the settings and an `Arc<dyn TileRequester>` (R21 passes a `TileService` on its Redis connection). The CLI (R22) calls `fetch_basemap(&settings, &FetchOptions, say)`. The crate also depends on `heimdall-evidence` (layer 2) for FastAPI's `FileResponse` and the pydantic response writer.

## Checking it against Python

All fixtures are written by the Python reference (`docs/08` §8 rule 2), by `scripts/rust_parity/maps_fixtures.py`:

- `pmtiles.json`: 256 tile ids both ways and the refused ones, 6 directories and 16 headers byte for byte (gzip included), 16 archives written by `pmtiles.writer` from the same tiles.
- `extract.json`: 120 plans, 60 span merges, 59 extracts of archives (tile counts, unique tiles, bytes, range requests, the lines `say` prints, the output's SHA-256, and the errors for damaged archives); the SHA-256 of a large archive with leaf directories (world to zoom 7, Berlin to zoom 9) as `pmtiles.writer` writes it; and 233 JSON loads and dumps.
- `basemap.json`: `urljoin`, build picking, file paths, glyph and sprite names, and 8 `fetch_basemap` runs end to end through a loopback stand-in for the route's proxy (requests made, files written with their SHA-256, the manifest, retries and errors).
- `routes.json`: 28 worlds (basemap present or not, manifests good and bad, imagery settings) with 84 requests through FastAPI's `TestClient`, compared on status, headers and body.
- `tests/maps.rs`: 28 tests redone from `test_maps.py` and this crate's part of `integration/test_map.py` (tile maths, extracts, retries, fetch end to end and fail-closed, traversal, the tile cache, the routes, the tile service on Redis).
- `tests/contract.rs`: the 7 `map/*` exchanges of the API recording (`heimdall-contract`, R7) replay on `router()`.

Regenerate from the repository root (a rerun writes the same files; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)):

```sh
PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/maps_fixtures.py
```

The card also ran a throwaway fuzz (9,000 random JSON documents, 150 random archives and extracts) against Python with no difference. Redis tests use `HEIMDALL_TEST_REDIS_URL` (default `redis://127.0.0.1:56379/0`).

gzip bytes equal Python's because `flate2` is built on C zlib (feature `zlib`) at level 9 with the OS byte set to 3, as CPython 3.12's `gzip.compress(mtime=0)` writes. CPython 3.13 writes OS byte 255; the backend image runs 3.12.

## Where it knowingly differs

- Imagery sources come from `Settings`, a sorted map, so `default_source` and the order in `/map/config` follow name order, not the JSON order of `HEIMDALL_MAP__IMAGERY`.
- JSON nesting deeper than 2,000 is refused. Python's limit depends on the C stack (it parsed 3,000 levels in one process and refused them in another), so the fixtures stay below it.
- Varints over 64 bits and a directory whose first offset would be −1 are refused as format errors; Python reads on with big integers.
- Transport error names in the fetch's messages follow httpx's classes as closely as reqwest's errors allow.
- When several glyph or sprite downloads fail, Python reports the first to finish; the crate reports the first in job order.
- `Writer` deduplicates tiles by SHA-256 rather than Python's `hash()`; the archive bytes are the same.

## Python behaviour ported as it is

Listed for the owner, not fixed (ADR-0043):

- `$` in the name and path regexes lets a trailing newline through: `/api/map/basemap.pmtiles%0A` serves the archive, and `/api/map/sprites/dark.json%0A` serves the JSON labelled `image/png`.
- A manifest that is JSON but not an object, or holds a non-string build or a non-numeric bbox, gives a 500.
- The tile route doesn't check the source's settings (`check_source`), so a source without `{z}/{x}/{y}` in its URL is still requested.
- Unicode digits (Arabic-Indic, fullwidth) pass the glyph range and build key checks and are read as their values.
- A damaged directory in an extract raises a format error, not `ExtractError`.
- When one asset download fails, the others keep running to the end before the error is raised.
