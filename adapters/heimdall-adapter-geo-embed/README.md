# heimdall-adapter-geo-embed

The adapter `geo_embed` (card W1.11, GEO-027, 13 §6.6, ADR-0037): places in an area that look like a
picked patch from above, or that changed between two years, from the public AlphaEarth Foundations
satellite embeddings. One heat layer as PNG evidence, and the best places as results. No account and
no model. Written in Rust from the start; Python never had it.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: source, limits, `max_area_km2`, `max_tiles`, `cache_mb` |
| `src/lib.rs` | The run from input to evidence, and the results `OverheadLayer` and `OverheadMatch` |
| `src/input.rs` | `EmbedInput`: flat numbers and one choice, checked and described for the job form |
| `src/index.rs` | Which file covers which place: the source's Parquet index, read in parts |
| `src/cog.rs` | The files' headers and tiles (BigTIFF, zstd, one band per tile) |
| `src/plan.rs` | The search grid, and where each of its cells lies in which file and tile |
| `src/fetch.rs` | Range requests through `ctx.http`, tied to a file's version, and the cache |
| `src/score.rs` | Sums over squares, the cosine built up band by band, and what a place is |
| `src/render.rs` | The heat layer in Web Mercator |
| `src/utm.rs` | WGS 84 to and from UTM |
| `tests/common/mod.rs` | A small bucket: writes GeoTIFFs and an index, and answers range requests |
| `tests/parts.rs`, `tests/adapter.rs` | The parts on their own, and whole runs on that bucket |
| `tests/live.rs` | The canaries on the real files, `#[ignore = "live: …"]` |
| `tests/fixtures/` | 60 positions converted by PROJ, the header of a real file and the footer of the real index, recorded 2026-12-22 |

## A run

1. Read the index's footer and the parts that cover the area; pick the files of the year (or years).
2. Read each file's header, and choose the finest copy that stays within `max_tiles` tiles per band.
3. For `similar`, read the patch's square in all 64 bands.
4. Read the area band by band, eight requests at a time, and add each band to the comparison.
5. Score every cell, pick the places, draw the layer, capture it, and emit the results.

## Trying it on the real files

```
GEO_EMBED_DIR=/tmp/geo-embed cargo test -p heimdall-adapter-geo-embed --test live -- --ignored --nocapture canary_a
```

`GEO_EMBED_DIR` keeps the downloads (about 400 MB) and the heat layers. A search of your own:
`GEO_EMBED_INPUT='{"west": …, "year": 2024, …}'` with `canary_own_input`.

The crate is compiled with optimisation in development builds (`[profile.dev.package]` in the root
`Cargo.toml`); without it a run spends minutes on the sums.
