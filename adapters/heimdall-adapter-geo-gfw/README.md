# heimdall-adapter-geo-gfw

The adapter `geo_gfw` (card Q5b, GEO-030): the ships that were in an area on past dates, with their meetings, loitering, port calls and AIS gaps, from Global Fishing Watch. Needs the token of a free account (`docs/10-runbook.md` §2). Answers are evidence, hits are run results, and nothing goes to the graph. It was written in Rust; there is no Python reference. What the source counts as a meeting or a gap is in [docs/11](../../docs/11-data-sources.md#ships-ais).

| File | What it holds |
|------|---------------|
| `src/input.rs` | `GfwInput`: area, window, which activities |
| `src/ship.rs` | `ShipActivity`, and the answers read into it |
| `src/api.rs` | Requests with typed errors, trying again, and the report that takes long |
| `src/lib.rs` | The adapter |

## Not obvious

- **A ship that was present has no place of its own.** The service refuses reports by ship and grid cell since 2026-11-03, so `lat`/`lon` are the middle of the area and `position_within_km` reaches its farthest corner. Whoever needs a better place asks for a smaller area.
- **`position_within_km` and `time_within_minutes` are null when the source doesn't say.** For an AIS gap the place is a mean; `last_signal` and `next_signal` are what was received.
- **The service answers by whole days (UTC)**, so the window is applied again here. For a window over two calendar days a ship counts when its first and last time in the area reach into the window, and `hours` covers the whole days.
- **A part that fails doesn't fail the run**: the message names it. Only when every part fails does the run, before anything is listed.
- `mmsi`, `imo`, `name` and `callsign` are named as in the live ship tracking (W3.4), but are text here: what a ship sends can be anything. `vessel_type` is Global Fishing Watch's guess in words, not the AIS number W3.4 calls `ship_type`.
- The account can make one report at a time, also counting reports made elsewhere with its tokens.

## Tests

`tests/adapter.rs` runs on the SDK's `ScriptedServer`. Not yet seen against the real service, which needs an account:

```sh
HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN=… cargo test -p heimdall-adapter-geo-gfw -- --ignored canary
```

It also checks what the documentation leaves open: that a report by ship is served by the hour.
