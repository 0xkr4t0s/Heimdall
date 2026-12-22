# heimdall-adapter-geo-cdse

The adapter `geo_cdse` (card W1.8, GEO-004): Sentinel-2 and Sentinel-1 scenes from the Copernicus
Data Space Ecosystem. It searches the catalogue by area, dates and cloud cover, which needs no
account, and draws one scene over an area through Sentinel Hub, which needs the OAuth client of a
free one. Answers and pictures are evidence, scenes and renders are run results, and nothing is
written to the graph. What it does for the operator is in `docs/13-geolocation.md` §6.5, the
source's limits in `docs/11-data-sources.md`, the setup in `docs/10-runbook.md` §2. It was written in
Rust; there is no Python reference.

The crate also holds `geo_satellite_history` (card W1.9, GEO-005, `docs/13-geolocation.md` §6.9): one place
at several dates, on the same frame. It is a second adapter here because adapter crates can't use each
other, and it needs this one's search, renders and account.

| File | What it holds |
|------|---------------|
| `src/input.rs` | `CdseInput`: `Search` or `Render`, checked field by field |
| `src/scene.rs` | What a scene's name says: time window, radar mode and polarisation; the styles |
| `src/area.rs` | The area, the share of it a footprint covers, and the frame of a render |
| `src/catalogue.rs` | The STAC request, `SentinelScene`, the tile address |
| `src/render.rs` | The Sentinel Hub request, `SentinelRender`, reading the picture |
| `src/evalscripts/` | The scripts Sentinel Hub runs per pixel, one per style |
| `src/api.rs` | Requests with typed errors and cancelling, and the shared token |
| `src/lib.rs` | The adapter |
| `src/history.rs`, `history.toml` | `geo_satellite_history` |

## Not obvious

- **A scene is chosen by time.** Sentinel Hub has no product filter, so the render asks for the scene's
  minutes. A Sentinel-2 name holds the start of its strip, not the tile's own time, hence the window
  from 1 minute before to 40 after; under 50 minutes never holds a second pass.
- **`Retry-After` is in milliseconds** at Sentinel Hub, so the SDK's `osm_kit`, which reads seconds, is
  not used.
- **The token lives in the adapter value**, which the catalogue builds once per process, so all runs
  of a worker share it. `geo_satellite_history` keeps its own.
- **`watch` isn't in the schema.** `heimdall-monitors` sets it: the search covers the last 30 days up to
  today, whatever dates the input has (GEO-031).
- Radar is orthorectified, which doubles its cost.
- **One account, two adapters.** `history.toml` has `config_from = "geo_cdse"`, so it reads
  `HEIMDALL_ADAPTER__GEO_CDSE__*`.
- **A history that fails after its first picture succeeds** with what it has: a retry would pay for
  the pictures again and list them twice.

## Tests

`tests/adapter.rs` runs on the SDK's `ScriptedServer`. The catalogue's fixtures were recorded on
2026-12-22: two searches and a refused one as they came, and two scenes without their file list and
links. The token and 429 answers follow the documentation, and the pictures are drawn by the test.

Seen against the real service on 2026-12-22: the searches (the first canary, and 201 scenes at once over
a polygon), an unknown scene (404), and that the login and Sentinel Hub refuse a wrong client and a
missing token with 401. Not yet seen, because they need an account: a render of either satellite, the
`x-processingunits-spent` header, what a spent quota answers, and the `PopularWebMercator256` tile
grid. The first canary needs no account:

```sh
cargo test -p heimdall-adapter-geo-cdse -- --ignored canary_finds
HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID=… HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET=… \
  cargo test -p heimdall-adapter-geo-cdse -- --ignored canary_renders
```

`tests/history.rs` does the same for `geo_satellite_history`; `canary_draws` is its live check and needs
the account too.
