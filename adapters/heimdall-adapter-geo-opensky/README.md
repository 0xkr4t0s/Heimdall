# heimdall-adapter-geo-opensky

The adapter `geo_opensky` (card W3.3, GEO-008): the flights of one aircraft in the last 30 days and their tracks, from the OpenSky Network, for a time the collector (`heimdall-collector`) has no positions of. Needs the API client of a free account (`docs/10-runbook.md` §2). Answers are evidence, flights are run results, and nothing goes to the graph. It was written in Rust; there is no Python reference.

| File | What it holds |
|------|---------------|
| `src/input.rs` | `OpenskyInput`: address, window, how many tracks |
| `src/flight.rs` | The windows to ask for, `FlightTrack`, reading both answers |
| `src/api.rs` | Requests with typed errors and cancelling, and the shared token |
| `src/lib.rs` | The adapter |

## Not obvious

- **A flight is listed only in a window that holds all of it**, and a window is two days at most. So windows overlap by a day, and start the day before the one asked for.
- **Flights are processed at night.** For today the adapter asks for the track at the window's end (or the live one), which finds at most one flight, without airports.
- **Credits:** a request costs up to 30 of the day's 4,000, counted apart for flights and tracks. A 429 that lasts over 5 minutes is a spent day: the run keeps what it found and isn't retried.
- Altitudes come in metres and are given in feet, as the collector's are.

## Tests

`tests/adapter.rs` runs on the SDK's `ScriptedServer`, with answers after the [REST documentation](https://openskynetwork.github.io/opensky-api/rest.html). Not yet seen against the real service, which needs an account:

```sh
HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_ID=… HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_SECRET=… \
  cargo test -p heimdall-adapter-geo-opensky -- --ignored canary
```
