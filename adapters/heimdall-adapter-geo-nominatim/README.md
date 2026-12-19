# heimdall-adapter-geo-nominatim

The adapter `geo_nominatim` (card A14, GEO-015): port of `backend/heimdall/adapters/geo_nominatim/`.
Geocodes a place name (forward, `query`, optionally limited to countries or a box) or names the
place at a point (reverse, `latitude` and `longitude`) with a Nominatim instance. Each answer is
captured as evidence, each place is a run result, and nothing is written to the graph. Identical
requests are answered from memory for `cache_ttl_s` (the instance's policy blocks clients that
repeat a query); the answer is still captured.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/input.rs` | `NominatimInput`: pydantic's checks, error texts and order, and the schema (`src/schema.json`, written by the generator) |
| `src/parse.rs` | `parse_search`, `parse_reverse`, `parse_place` over `heimdall_adapter_sdk::pyjson` values; `NominatimPlace` |
| `src/lib.rs` | `request_url` (`urlencode` as `quote_plus`), `error_text` (`_error`), the answer cache, the adapter |
| `tests/adapter.rs` | The Python tests redone on `FakeContext` (recorded answers in `tests/fixtures/reference/`, copies of the reference's) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_nominatim_fixtures.py` wrote |

The HTTP request goes through the SDK's `osm_kit::request` (shared with `geo_overpass`), so
statuses map to the same typed errors and a cancelled run stops waiting at once.

## Parity

The generator (command in its docstring) writes `tests/fixtures/parity/`: pydantic's verdict on 414
raw inputs and the JSON schema; `parse_search`/`parse_reverse` on 197 made-up and broken answers;
150 request URLs; `_error` on 54 refusal bodies; 133 scenarios of one to four runs on one answer
cache (274 runs: requests with their User-Agent and Accept, captures, results, summary or error).
`--fuzz N --seed S --out DIR` writes a bigger set; `GEO_NOMINATIM_PARITY_DIR=DIR cargo test -p
heimdall-adapter-geo-nominatim --test parity` runs on it (checked on four seeds at `--fuzz 8`).

Tests reach the SDK's `ScriptedServer` as the proxy of `ctx.http`: `osm_kit` refuses loopback
URLs, so the endpoint is the real host over plain HTTP, and URLs are compared after swapping the
scheme back to the reference's `https`.

## Differences from the reference

- **The answer cache lives in the adapter value**, not a module global. The catalogue builds the
  adapter once per process, so the worker keeps one cache as before; two values (two tests) don't
  share answers. The eviction order is the dict's: the oldest inserted goes first, and a refreshed
  entry keeps its place.
- **OSM ids and place ranks outside 64 bits are `None`.** Python keeps any integer; the URL still
  carries the id's digits. Nominatim's ids are far below that.
- **A job input integer past `u64`** reaches the adapter as a float (`serde_json`), so `limit` or
  `zoom` of `99999999999999999999` as a JSON number is refused with pydantic's "exceeded maximum
  size" text instead of "less than or equal to". As a string it gets pydantic's text.
- **A lone surrogate** in an answer's strings is U+FFFD in results and summaries (the SDK's `PyStr`).
- **A bad config value** (`cache_ttl_s = "abc"`) fails the run as `ParseError` carrying Python's
  exception text; the reference raises the exception uncaught (an internal error).

## What looked wrong in the reference (ported as it is)

- `osm_id: true` is accepted as the id `1` (`isinstance(True, int)`), and the place's URL reads
  `https://www.openstreetmap.org/node/True`.
- A coordinate, importance or bounding-box value that is an integer too big for a float raises
  `OverflowError` out of `_float` (it only catches `TypeError`/`ValueError`), so the run ends as an
  internal error rather than a `ParseError`. The same goes for `_error` on a refusal body whose JSON
  nests too deep or has an integer past Python's digit limit.
- The answer is cached before it is parsed: a 200 answer that isn't JSON, or isn't a place list, is
  served from the cache for `cache_ttl_s` (a day by default), so retries fail the same way without
  asking Nominatim again.
- A cancelled run whose request is in the cache isn't stopped: the cancel check sits in
  `osm_kit.request`, which a cache hit skips.
