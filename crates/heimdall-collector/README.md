# heimdall-collector

Layer 3 of the Rust backend (card W3.3, [ADR-0053](../../docs/adr/0053-flight-sources-are-the-collectors-not-adapters.md)): the collector process and flight tracking (GEO-001, NFR-010). It asks three ADS-B services about the operator's areas and watched aircraft, keeps the positions, and serves them. Ships follow with W3.4.

| File | What it holds |
|------|---------------|
| `src/process.rs` | `run_collector(settings, shutdown)` (`heimdall collector`): heartbeat, rounds, hourly maintenance |
| `src/flights.rs` | `Flights::round()`: what to ask, which source answers, when a source rests |
| `src/source.rs` | The services: URLs, limits, errors. A service of the same format is an entry here |
| `src/adsb.rs` | An answer, read into `Sighting`s |
| `src/area.rs` | An area's polygon and the circle asked for |
| `src/thin.rs` | Which sightings are worth a row |
| `src/store.rs` | The `geo` schema (migration 0018), every query |
| `src/routes.rs` | `router(CollectorState)`: `/aois`, `/watches`, `/geo/tracks`, `/geo/positions`, `/geo/collector` |
| `data/openapi.json` | These routes' part of the API document |

## For the cards after this

- **W3.4 (ships):** `geo.watch` already takes `kind = 'vessel'`, `id_type = 'mmsi'`; the routes refuse it until then. Add a loop beside `track` in `process.rs`, and give the vessel series the same pair of tables. `geo.compress_next_chunk` and `geo.series_bytes` name the aircraft tables, so they need the new ones too.
- **Ships on the map (W3.4):** the case Map tab (W3.5, `frontend/src/features/map/`) draws every moving thing the same way. For ships add a `MoverKind` with its two converters in `movers.ts` (beside `aircraftTrack` and `aircraftMover`), a shape in `marks.ts`, the queries in `use-movers.ts`, and their rows and the watch form's kind in `tracking-section.tsx`. The slider, playback and track drawing need no change.
- **Parked aircraft in `/geo/positions`:** they are stored every ten minutes and the route looks five minutes back, so one that isn't watched comes and goes on the map. Watched ones don't: the map reads their tracks.
- **W3.7 (alerts):** read `geo.aircraft_position`; new rows are never older than an hour.

## Not obvious

- A position's time is the answer's clock minus its age, so two services give one position slightly different times. Less than a second apart counts as the same.
- adsb.lol's bucket refills at the daily quota less the burst: a full bucket and a day's refill together stay within the quota.
- airplanes.live needs the key of a paid plan. Without it the source stays on the list, isn't asked, and `/geo/collector` says why.
- A question that no source answers is dropped, not queued. The next round asks again.
- The rate limits live in Redis under the services' names, so tests use a Redis database each.

## Tests

`cargo test -p heimdall-collector` needs the services of `deploy/docker-compose.test.yml`. `tests/series.rs` runs the retention on TimescaleDB and on a database without it. `tests/live.rs` asks the real services: `cargo test -p heimdall-collector --test live -- --ignored`.
