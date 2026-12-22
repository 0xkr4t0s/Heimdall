# heimdall-adapter-geo-weather

Card W1.3 (GEO-025). Two adapters on one source, Open-Meteo's weather archive. New in Rust: there is no
Python reference, so both names are in `heimdall_adapters::WITHOUT_REFERENCE`. The rules are
docs/13 §6.6.

- **`geo_weather`**: the weather at a place on past days, and which hours fit what a picture shows
  (sky, precipitation, ground, sun out). A tool of the geolocation agent and of the operator. Run
  results and evidence only.
- **`geo_chronolocate`**: when the media at a confirmed place was taken, from the case's time claims,
  the shadows and weather of accepted clues, and the archive. Writes `timeRange` to the location's
  `HdGeolocation`. Started by `POST /api/geoint/investigations/{id}/chronolocate`, which gathers its
  input (`crates/heimdall-api/src/chronolocation.rs`); not offered to the agent, because it writes to
  the graph.

| File | What it holds |
|------|---------------|
| `adapter.toml`, `chronolocate.toml` | The two manifests; they share the source key, so also the rate limit |
| `src/span.rs` | Spans of time in Unix seconds and sets of them |
| `src/weather.rs` | The request, the answer, what each word for the weather allows, and the hours that fit |
| `src/sun.rs` | When the sun stood where a `sun` constraint says, minute by minute |
| `src/input.rs`, `src/lib.rs` | `geo_weather` |
| `src/chronolocate.rs` | `geo_chronolocate`: input, result, the narrowing, the report |

## Tests

`cargo test -p heimdall-adapter-geo-weather` needs nothing: `ScriptedServer` plays the archive with
made-up weather, and with the real answers in `tests/fixtures/`, recorded on 2026-12-22. `crates/heimdall-api/tests/chronolocation.rs` goes from the request to the graph on the
test Postgres and Redis. The canaries ask the real archive:

```
cargo test -p heimdall-adapter-geo-weather -- --ignored canary
```

The free quota is counted per address, so from a shared exit they can fail with "Daily API request limit
exceeded".
