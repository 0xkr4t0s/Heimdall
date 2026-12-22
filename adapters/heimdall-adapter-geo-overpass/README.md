# heimdall-adapter-geo-overpass

The adapter `geo_overpass` (card A13, GEO-015): OpenStreetMap features that match a `near_feature`
constraint ("a church within 200 m of a river and a rail line"), over a box or a polygon, from an
Overpass API instance. Hits are run results only; nothing goes to the graph. Port of
`backend/heimdall/adapters/geo_overpass/`, laid out as `heimdall-adapter-demo-echo` (card A1).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/input.rs` | `OverpassInput`: pydantic's verdicts (Python mode) on the constraint, box and polygon, the dump, the JSON schema (`src/schema.json`, written by the generator) |
| `src/query.rs` | Pure functions: the Overpass QL, tag quoting, the polygon filter, the area of a ring on the sphere |
| `src/parse.rs` | Pure function: an answer as `json.loads` gives it (`heimdall_adapter_sdk::pyjson`) → hits, remark, data timestamp |
| `src/lib.rs` | The adapter and `pub fn adapter()`; the request goes through the SDK's `osm_kit` |
| `tests/common/mod.rs` | Overpass played by the SDK's `ScriptedServer`, reached as the proxy of `ctx.http` |
| `tests/adapter.rs` | The Python tests redone; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_overpass_fixtures.py` wrote from the Python adapter |
| `tests/fixtures/reference/` | The reference's hand-written answers and golden query, copied |

## Parity

`scripts/rust_parity/geo_overpass_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/parity/`: pydantic's verdict on 409 raw inputs and the JSON
schema; 161 answers through `json.loads` and `parse_answer`, 150 features and areas through
`build_query` and 211 rings through `ring_area_km2` (compared bit for bit: `math.radians` is
`x * (pi / 180)` and both sides take `sin` and `pow` from glibc); and 162 runs of the Python adapter
behind an `httpx.MockTransport` playing Overpass (method, URL, User-Agent and form sent, captures with their
transform, results, progress, summary or error). `--fuzz N --seed S --out DIR` writes a bigger set;
`GEO_OVERPASS_PARITY_DIR=DIR cargo test -p heimdall-adapter-geo-overpass --test parity` runs on it
(checked on two seeds of 4,009 inputs, 1,241 answers, 1,500 queries, 2,011 areas and 1,512 runs).

The adapter refuses loopback endpoints (`check_public_url`), so the Rust runs set the endpoint to
`http://overpass-api.de/api/interpreter` and send `ctx.http` through the scripted server as a proxy;
the tests write `https://` back before comparing URLs with Python's.

## Where it differs from the reference

- OSM IDs are `i64`: an element whose ID is beyond 64 bits is skipped here and kept by Python. The
  generator keeps such IDs out of the fixtures; `tests/adapter.rs` pins the skip.
- NaN and the infinities in a hit (`"lat": NaN` in an answer) are `null` in the result, as
  `serde_json` writes them; pydantic's `model_dump(mode="json")` keeps the floats, which JSON can't
  hold. The generator writes them as `null` too.
- Hit tags are kept sorted by key (a `BTreeMap`); Python keeps Overpass's order. The workspace's
  `serde_json` sorts object keys anyway, so job inputs are read in key order too: errors over several
  keys of one object come in that order (the generator sorts made-up inputs' keys).
- A lone surrogate in an answer's text (`"\ud800"`) becomes U+FFFD; Python keeps it.
- JSON integers past 4,300 digits and nesting past 1,000 levels make Python's `json.loads` raise
  `ValueError` and `RecursionError`, which the reference doesn't catch, and so does `float()` of an
  integer coordinate past the float range (`OverflowError`); here they are a `ParseError` with
  Python's `Type: message` text (CPython's own nesting limit is about 8,000 levels).
- A config value that is missing or not a number is `NotConfigured`; Python raises `KeyError` or
  `ValueError`. A non-text `endpoint` is written as JSON, not as Python's `str()`.
- The form body is encoded by reqwest (`*` kept, `~` as `%7E`) where httpx writes `%2A` and `~`; it
  decodes to the same query, which is what the tests compare.
- The request timeout limits the whole request (reqwest); httpx limits each wait (both from the SDK's
  `osm_kit`, card R13).

## What looked wrong in the reference (ported as it is)

- `isinstance(x, int)` takes `True`: an element with `"id": true` becomes a hit with `osm_id` 1 and
  the URL `…/node/True`, and boolean coordinates read as 1.0 and 0.0.
- Any remark containing "error" in any case ends the run as `InvalidInput`, a remark holding a list
  (`["error"]`) included, after the answer was captured; a remark without "error" (a runtime remark)
  is dropped silently.
- A redirect, a 204 or a 404 from the endpoint is a `ParseError` ("Overpass: HTTP 404"), which the
  runner doesn't retry, while 5xx is retried.
- A negative `max_results` in the config slices from the end (`hits[:-1]`) and asks Overpass for
  `out … 0` or fewer.
