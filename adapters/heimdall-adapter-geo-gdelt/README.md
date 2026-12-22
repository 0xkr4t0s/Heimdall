# heimdall-adapter-geo-gdelt

The adapter `geo_gdelt` (card W3.6, GEO-006): conflict events over an area and a range of days, from
GDELT's public event files. Written in Rust; there is no Python reference. How the files are laid out
and how far to trust them is in [docs/11](../../docs/11-data-sources.md#conflict-events).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: rate limit, endpoint, the biggest file accepted |
| `src/input.rs` | `GdeltInput` and its schema |
| `src/files.rs` | Which files hold a day |
| `src/parse.rs` | The tables: matching rows, and the reports made of them |
| `src/lib.rs` | The run: downloads, evidence, results, entities |
| `tests/adapter.rs` | Runs on real rows behind a scripted server, and the live canary |

## What to know before changing it

- The files hold the whole world, and the area is picked out here, so GDELT never learns it.
- A result is a lead to an article, not a finding. That is why entities are written only when the job
  asks (`add_to_graph`), and why the message and the map say that nobody checked them.
- A missing file is a gap in the source, never "no events": `File::due` says when it should be there.
- The code words in `parse::event_type` are Heimdall's own short names for CAMEO codes, not the
  codebook's text.
