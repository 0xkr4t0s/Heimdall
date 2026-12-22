# heimdall-adapter-geo-streetlevel

The adapter `geo_streetlevel` (card MG.5c, GEO-017): street-level photos near a point from Mapillary's
API v4, nearest first, the first few captured as evidence. Written in Rust; there is no Python
reference. What it takes and gives is in [docs/13 §6.4](../../docs/13-geolocation.md).

It is off until `HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN` holds a Mapillary client token.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: rate limit, the required token, caps |
| `src/input.rs` | `StreetLevelInput`: numbers only, and its schema |
| `src/parse.rs` | Search boxes, answers to photos, refusals to typed errors; no I/O |
| `src/lib.rs` | The requests, the narrowing search, capture, `StreetLevelImage` |
| `tests/adapter.rs` | Runs against a scripted API, and the live canary |

## To check with a real token

The fixture follows Mapillary's documentation, not a recording. The canary
(`cargo test -p heimdall-adapter-geo-streetlevel -- --ignored canary`) covers the first two:

- the header token is accepted, and the search fields have the documented names and types;
- pictures are served from their signed address without a redirect;
- what a search over a very dense area answers. "Reduce the amount of data" and "smaller bbox" in the
  error text are taken as "too many photos" and narrow the search; any other wording ends the run.
