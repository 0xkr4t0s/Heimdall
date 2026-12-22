# heimdall-adapter-geo-tiles

The adapter `geo_tiles` (MG.4, GEO-003 part, card A12): a `span`×`span` mosaic of imagery tiles
around a point, from the worker's tile service (`ctx.map_tile`: its disk cache, its egress route,
its rate limit), captured as PNG evidence whose `transform` names every tile, its URL and when it
was fetched, the zoom, the extent and the point's pixel. Port of
`backend/heimdall/adapters/geo_tiles/`. Nothing is emitted to the graph.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/lib.rs` | `TilesInput` (pydantic's verdicts and messages, its JSON schema), `TileMosaic`, the run, `py_int` for the config, `tile_bounds` for columns past the antimeridian |
| `src/mosaic.rs` | `tile_pixels`: a tile opened and converted to RGB as Pillow does; `stitch`: the grey canvas and the PNG |
| `src/resample.rs` | Pillow's Lanczos resize, copied from `heimdall-imaging` (private there) |
| `src/png.rs` | An RGB PNG written as Pillow 12 writes it: its per-row filter choice, its deflate settings, 64 KiB IDAT chunks |
| `tests/adapter.rs` | The Python adapter's tests redone on `FakeContext` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_tiles_fixtures.py` wrote from the Python adapter and Pillow |

## How Pillow is followed

- **Opening.** A tile Pillow can't identify or decode stays grey. A PNG's size is read as
  `PngImagePlugin` reads it (chunks up to the first IDAT or IEND, each with its checksum, a mode
  Pillow knows), since the `image` crate wants pixel data first. Past 178,956,970 pixels (twice
  `Image.MAX_IMAGE_PIXELS`) Pillow refuses to open it, which the reference catches: grey. Over
  4096×4096 the run is refused with `InvalidInput("imagery tile too large")`, before any pixel is
  decoded. A JPEG cut off before its end marker is refused, as Pillow does.
- **`convert("RGB")`.** Alpha is dropped, not composited; grey goes to the three bands; a palette
  becomes its colours; 16-bit RGB(A) and 16-bit grey with alpha (which Pillow opens as RGBA) keep
  their high byte; 16-bit grey (Pillow's `I;16`) is clipped at 255.
- **Resize.** A tile that isn't 256×256 is resized with Pillow's Lanczos, pixel for pixel.
- **The PNG.** IHDR, IDAT, IEND; each row filtered as `libImaging/ZipEncode.c` picks (none, Up,
  Sub, Paeth, least sum of distances from zero); deflate at level 6, window 15, memory level 9,
  `Z_FILTERED`, through zlib-rs; IDAT chunks of 65,536 bytes. The decompressed stream is Pillow's
  byte for byte. The compressed bytes depend on the zlib build even in Python (the reference's
  Pillow wheel links the system's libz, whose output differs from zlib-ng's), so they, and the
  evidence's SHA-256, aren't compared.

## Parity

`scripts/rust_parity/geo_tiles_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: pydantic's verdict on 243 raw inputs and the JSON schema, and
76 runs of the adapter on its test kit over 34 tile images made with Pillow or by hand, each with
its tile requests, progress, summary, error or uncaught exception, capture arguments, result and
the mosaic's chunk types, IHDR, decompressed stream and pixels. `--fuzz N --seed S --out DIR` writes
a bigger set; `GEO_TILES_PARITY_DIR=DIR cargo test --release -p heimdall-adapter-geo-tiles --test parity`
runs on it (checked on five seeds, up to 240 runs over 72 images).

## Where it differs from the reference

- The evidence's `transform` names `image` 0.25.10 (the crate that decodes the tiles) instead of
  `pillow` 12.3.0. The mosaic's SHA-256 differs (above).
- Tiles in formats other than PNG, JPEG and WebP (GIF, BMP, TIFF, ICO, PNM, QOI) are decoded and
  converted as the `image` crate does, not checked against Pillow (a GIF's first frame, a BMP's or
  TIFF's mode, a CMYK JPEG may differ). Imagery sources serve PNG, JPEG or WebP.
- A PNG chunk Pillow's handler refuses with an exception it doesn't catch (an IHDR shorter than 13
  bytes is a `ValueError`) crashes the reference's run; here the tile stays grey.
- Not redone from the Python tests: an unconfigured imagery source's `NotConfigured` passing
  through, since `FakeContext`'s tile service can't fail. The run returns `map_tile`'s error as it
  is.

## What looked wrong in the reference (ported as it is)

- A tile over 4096×4096 refuses the whole run, and only after every tile has been fetched; an
  unreadable tile only stays grey.
- The mosaic's `bbox` is not normalised: when its edge columns cross the antimeridian, west is
  below -180 or east above 180, while the tiles themselves wrap.
- A rate token is taken for a cell past the pole too, where no tile is requested.
- The transform lists tiles by column then row, while they are fetched by row then column.
