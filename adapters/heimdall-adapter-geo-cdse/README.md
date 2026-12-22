# heimdall-adapter-geo-cdse

The adapter `geo_cdse` (card W1.8, GEO-004): Sentinel-2 and Sentinel-1 scenes from the Copernicus
Data Space Ecosystem. It searches the catalogue by area, dates and cloud cover, which needs no
account, and draws one scene over an area through Sentinel Hub, which needs the OAuth client of a
free one. Answers and pictures are evidence, scenes and renders are run results, and nothing is
written to the graph. What it does for the operator is in `docs/13-geolocation.md` §6.5, the
source's limits in `docs/11-data-sources.md`, the setup in `docs/10-runbook.md` §2. It was written in
Rust; there is no Python reference.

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

## Not obvious

- **A scene is chosen by time.** Sentinel Hub has no product filter, so the render asks for the scene's
  minutes. A Sentinel-2 name holds the start of its strip, not the tile's own time, hence the window
  from 1 minute before to 40 after; under 50 minutes never holds a second pass.
- **`Retry-After` is in milliseconds** at Sentinel Hub, so the SDK's `osm_kit`, which reads seconds, is
  not used.
- **The token lives in the adapter value**, which the catalogue builds once per process, so all runs
  of a worker share it.
- Radar is orthorectified, which doubles its cost.

## Tests

`tests/adapter.rs` runs on the SDK's `ScriptedServer`. The fixtures are not recordings: their
property values were read from the real catalogue on 2026-12-22 and trimmed by hand, the Sentinel-2
footprints and the scene of 2026-11-09 are made up, and the token and 429 answers follow the
documentation.

Not yet seen against the real service: the search as sent (sort, filter and `fields`), a render of
either satellite, the `x-processingunits-spent` header, what a spent quota answers, and the
`PopularWebMercator256` tile grid. The first canary needs no account:

```sh
cargo test -p heimdall-adapter-geo-cdse -- --ignored canary_finds
HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID=… HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET=… \
  cargo test -p heimdall-adapter-geo-cdse -- --ignored canary_renders
```
