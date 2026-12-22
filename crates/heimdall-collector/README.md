# heimdall-collector

Layer 3 of the Rust backend (cards W3.3, [ADR-0053](../../docs/adr/0053-flight-sources-are-the-collectors-not-adapters.md), and W3.4, [ADR-0063](../../docs/adr/0063-ships-come-from-open-waters-over-one-connection.md)): the collector process, flight and ship tracking (GEO-001, GEO-002, NFR-010). It asks three ADS-B services about the operator's areas and watched aircraft, listens to an AIS network for the ships in the same areas and the watched ones, keeps the positions, and serves them.

| File | What it holds |
|------|---------------|
| `src/process.rs` | `run_collector(settings, shutdown)` (`heimdall collector`): heartbeat, rounds, the AIS connection, hourly maintenance |
| `src/flights.rs` | `Flights::round()`: what to ask, which source answers, when a source rests |
| `src/source.rs` | The services: URLs, limits, errors. A service of the same format is an entry here |
| `src/adsb.rs` | An answer, read into `Sighting`s |
| `src/ships.rs` | `Ships::run()`: the connection to the AIS network, what it subscribes to, when it is opened again |
| `src/ais.rs` | A message of the network, read into a `Report` |
| `src/area.rs` | An area's polygon, the circle and the box asked for |
| `src/thin.rs` | Which sightings are worth a row |
| `src/store.rs` | The `geo` schema (migration 0018): areas, watches, aircraft |
| `src/fleet.rs` | Its vessels (migration 0020) |
| `src/near.rs` | `tracks()`: every track in a box over a window; `meetings()`: which of them stayed near each other. Pure but for the reading |
| `src/routes.rs` | `router(CollectorState)`: `/aois`, `/watches`, `/geo/tracks`, `/geo/positions`, `/geo/vessel-tracks`, `/geo/vessel-positions`, `/geo/collector` |
| `data/openapi.json` | These routes' part of the API document |

## For the cards after this

- **Ships on the map (left, after W3.4 and W3.5):** the case Map tab (W3.5, `frontend/src/features/map/`) draws every moving thing the same way. For ships add a `MoverKind` with its two converters in `movers.ts` (beside `aircraftTrack` and `aircraftMover`), a shape in `marks.ts`, the queries in `use-movers.ts`, and their rows and the watch form's kind in `tracking-section.tsx`. The slider, playback and track drawing need no change. `/geo/vessel-tracks` and `/geo/vessel-positions` have the rows, and `ships.credits` in `/geo/collector` is what to show with them.
- **Parked aircraft in `/geo/positions`:** they are stored every ten minutes and the route looks five minutes back, so one that isn't watched comes and goes on the map. Watched ones don't: the map reads their tracks.
- **W3.7 (alerts):** read `geo.aircraft_position` and `geo.vessel_position`; new rows are never older than an hour. A ship in port has a row every ten minutes, so one is dark only after more than that. For two that stay near each other use `near::meetings`.
- **A window of time:** `near::tracks` reads the whole positions as far back as they are kept and the samples before that; `fleet::placed_at` answers for a box and a moment. The tables have an index by time, none by place.

## Not obvious

- A position's time is the answer's clock minus its age, so two services give one position slightly different times. Less than a second apart counts as the same.
- adsb.lol's bucket refills at the daily quota less the burst: a full bucket and a day's refill together stay within the quota.
- airplanes.live needs the key of a paid plan. Without it the source stays on the list, isn't asked, and `/geo/collector` says why.
- A question that no source answers is dropped, not queued. The next round asks again.
- A static report of a ship carries the last place the server knows. That says which area it belongs to, but it isn't a position.
- An empty subscription asks the AIS network for every ship there is, so `Plan::message` gives none.
- The network refuses a whole subscription for one box too many and keeps the one before. Any refusal ends the connection here, so what is stored is always what was asked for.
- The rate limits live in Redis under the services' names, so tests use a Redis database each.

## Tests

`cargo test -p heimdall-collector` needs the services of `deploy/docker-compose.test.yml`. `tests/series.rs` runs the retention on TimescaleDB and on a database without it. `tests/live.rs` asks the real services: `cargo test -p heimdall-collector --test live -- --ignored`.
