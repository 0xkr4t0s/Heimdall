# heimdall-adapter-geo-overture

The adapter `geo_overture` (card U3, GEO-029): map features of one kind near others over a whole
country, from Overture Maps' public GeoParquet files, read by range request. Written in Rust; there is
no Python reference. What it takes and gives is in [docs/13 §6.8](../../docs/13-geolocation.md), why it
works this way in [ADR-0051](../../docs/adr/0051-country-wide-search-reads-overture-files-by-range.md).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: rate limit, endpoint, release, byte cap, cache size |
| `src/input.rs` | `OvertureInput` and its schema |
| `src/tags.rs` | Which OpenStreetMap tags are in which Overture table, and which can't be asked for |
| `src/source.rs` | The bucket: releases, file lists, range requests, the byte cap, the cache |
| `src/table.rs` | A Parquet file: its footer, which row groups may matter, columns |
| `src/country.rs`, `src/region.rs` | A country's outline; the area searched |
| `src/shape.rs`, `src/tree.rs` | Geometry: WKB, distances, pieces of lines, an index of boxes |
| `src/search.rs` | The search, stage by stage |
| `src/lib.rs` | The run: results, evidence, summary |
| `tests/adapter.rs`, `tests/common/` | Runs against a made-up bucket |
| `tests/live.rs` | The canary, and a way to try a search of your own |

## Trying a search

```bash
export GEO_OVERTURE_DIR=/tmp/overture && mkdir -p $GEO_OVERTURE_DIR   # the cache and the GeoJSON
export GEO_OVERTURE_INPUT='{"country": "CH", "min_length_m": 1000, "constraint": {"kind": "near_feature",
  "value": {"tags": {"highway": "motorway", "tunnel": "yes"}, "distance_m": 500}}}'
cargo test --release -p heimdall-adapter-geo-overture --test live -- --ignored --nocapture canary_own_input
```

## What to know before changing it

- A stage must ask for its cost (`table::cost`, `Source::afford`) before it reads. That is what makes the
  cap a refusal and not a surprise.
- A hit must never be lost to a shortcut: boxes in the files are rounded, so they are only used to rule
  out what is certainly too far.
- An answer is complete only if every table asked holds every feature of that kind (`tags::complete`).
  The solver rules places out on that word.
