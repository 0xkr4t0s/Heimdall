# heimdall-adapter-geo-adsb-archive

The adapter `geo_adsb_archive` (card Q5c, GEO-030, GEO-008): which aircraft were in an area on a past
date, from the archive adsb.lol puts out each night. Written in Rust; there is no Python reference. How
the archive is laid out and how exact its times and positions are is in
[docs/11](../../docs/11-data-sources.md#flights-ads-b).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: rate limit, addresses, the biggest snapshot accepted |
| `src/input.rs` | `AdsbArchiveInput` and its schema; whether a position is in the place |
| `src/archive.rs` | Which releases hold a day, and finding the snapshots in a release's tar by range request |
| `src/snapshot.rs` | The snapshot format: the aircraft in the place, their positions and callsigns |
| `src/lib.rs` | The run: half hours, evidence, results, what the message says |
| `tests/adapter.rs` | Runs on real records in a stand-in archive, and the live canary |

## What to know before changing it

- A day is a tar of up to 4 GB without an index. The 48 half-hour snapshots lie side by side in it, but
  where changes from day to day. `Archive::snapshots` reads headers from the start and, when the traces
  come first, looks at 16 places and closes in. That costs at most 10 to 20 MB on top of the snapshots.
- The snapshots hold the whole world, and the place is picked out here, so GitHub learns the time asked
  about and never the place.
- A half hour the archive lacks is a gap and is named; it is never "no aircraft". A snapshot without a
  single position counts as missing.
- A position is the first one received in the ten seconds from its time on (`within_s`; 30 seconds in
  early 2023). Between two of them an airliner flies about 2.5 km, so the nearest listed position isn't the
  nearest the aircraft came.

## For Q5d

One run per question: `lat`, `lon`, `radius_m` (or `bbox`, `polygon`), `from`, `to`. Each `AircraftSeen`
has `nearest` (`distance_m` and the position, only around a point), `first_seen`, `last_seen`, and
`points` with the field names of `/api/geo/tracks`. How exact: `within_s` for the times, and `by` of each
point for the position (`adsb`, `adsr`, `adsc`, `mlat`, `tisb`, `other`). `icao24` is written as the
collector writes it, `~` included, so the two can be joined.

`cargo test -p heimdall-adapter-geo-adsb-archive -- --ignored canary` reads five real days (about 110 MB).
