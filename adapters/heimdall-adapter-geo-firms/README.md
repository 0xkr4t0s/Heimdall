# heimdall-adapter-geo-firms

The adapter `geo_firms` (card Q5a, GEO-030): fires that satellites saw around a point or in an area, over a window of time, from NASA FIRMS. Written in Rust; there is no Python reference. It needs a free map key (`docs/10-runbook.md` §2). What the source holds and how exact it is: [docs/11](../../docs/11-data-sources.md#fires).

| File | What it holds |
|------|---------------|
| `src/input.rs` | `FirmsInput`: point, box or polygon, and the window |
| `src/plan.rs` | Which product has which days, the boxes to ask for, what lies in the place |
| `src/parse.rs` | The tables, and `FireDetection` |
| `src/lib.rs` | The run: requests, evidence, results |
| `tests/adapter.rs` | Runs against a scripted server, and the live canary |

## Not obvious

- **The key is part of every address.** An address is kept with `MAP_KEY` in its place, and no error quotes an address or an answer.
- **"No fire" and "no data" are different answers.** FIRMS answers both with an empty table, so the run asks first which days each product holds, asks only for those, and names the rest. A day a satellite lost inside that span can't be told apart from a day without fires.
- **A result is a pixel, not a fire.** `position_error_m` is half its diagonal: about 265 m at best for VIIRS, 2.6 km at worst for MODIS. Around a point, a pixel counts when the fire can lie within the radius; in a box or polygon, when its middle is inside.
- **`seen_at` is the pass, not the fire.** FIRMS gives the start of the scanned strip, so the place was seen up to `seen_at_error_s` later. A pass that may have fallen in the window counts.
- **For Q5d:** `point` + `radius_km` + `from` + `to` (times with a zone) is the search it needs; `distance_m`, `position_error_m`, `seen_at` and `seen_at_error_s` are what it shows. The satellites without data are in the run's message and in the evidence's `no_data`.
