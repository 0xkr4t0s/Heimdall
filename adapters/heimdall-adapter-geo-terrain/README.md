# heimdall-adapter-geo-terrain

The adapter `geo_terrain` (card A16, MG.12b, GEO-028, 13 §6.3): the skyline a viewpoint sees,
rendered from elevation tiles as PNG evidence and given as a profile, and, with a skyline traced on
a picture, how well the trace fits each viewpoint's skyline, ranked. Port of
`backend/heimdall/adapters/geo_terrain/`. Tiles come only through `ctx.map_tile`, from an imagery
source whose `encoding` is `terrarium` or `mapbox`; the adapter makes no request of its own.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/lib.rs` | The run, `Skyline` and `TraceMatch`, `check_trace`, `view_span`, `thin_profile`, Python's `int()`, `float()` and `str()` for the config |
| `src/input.rs` | `TerrainInput` and `Viewpoint`: pydantic's verdicts, messages and locations, the JSON schema, the dump |
| `src/skyline.rs` | The geometry of `skyline.py`: tiles decoded as Pillow reads them, Web Mercator, the tile plan, the elevation model, rays, the horizon, trace angles and the trace fit |
| `src/render.rs` | The rendered view, with Pillow's line, polygon and text drawing |
| `src/npy.rs` | numpy's and Python's arithmetic the numbers depend on: pairwise sums, `%`, `//`, `round`, `interp`, `linspace`, glibc's `asinh` |
| `data/axis_labels.json` | The masks Pillow's default font gives each label of the azimuth scale, at each sub-pixel start (written by the generator) |
| `tests/adapter.rs` | The Python adapter's tests redone on `FakeContext`; the canary on the real AWS Terrain Tiles, `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_terrain_fixtures.py` wrote from the Python adapter, numpy and Pillow |
| `tests/common/mod.rs` | The synthetic tiles: the generator's height functions, cut and written as terrarium PNGs |

## How numpy and Pillow are followed

- **The maths, to the last bit.** Every array operation is done element by element in numpy's order,
  with numpy's type rules (the elevation model is float32, and float32 × float64 is float64), its
  pairwise summation for sums and means, its `%`, `rint`, `interp`, `linspace`, `unique` and
  `searchsorted`, and Python's `round()` and `//`. The transcendental functions are the C library's
  (glibc), which is what numpy calls on a CPU without AVX-512; Rust's `asinh` is its own, so
  `npy::asinh` is glibc's. On a CPU with AVX-512, numpy uses its own kernels for `arcsin`,
  `arctan2`, `arcsinh`, `tan` and `log`, which differ from glibc's in the last bit for a few
  percent of values: the generator switches them off, and so the Python reference itself gives
  slightly different numbers from one CPU to another. Rounded output can then differ in its last
  digit and the view by a pixel, rarely.
- **Tiles.** `decode_tile` identifies the format by its signature as `Image.open` would name it
  (PNG, WEBP, JPEG, GIF, BMP, TIFF, ICO, QOI, PPM), applies the decompression-bomb limit, refuses
  lossy formats and odd sizes with the reference's messages, and reads a PNG as Pillow's
  `convert("RGB")` does: palette looked up (an index past the palette is black), low bit depths
  scaled, 16-bit samples by their high byte except 16-bit grey, which is clipped at 255, alpha
  dropped.
- **The view.** Pixel for pixel Pillow's: `ImageDraw.line` of one pixel is Bresenham plus the end
  point, a wider line is a quadrilateral filled by `polygon_generic` in C's float arithmetic, and
  coordinates are truncated to integers first. `ImageDraw.text` in the default font (Aileron
  Regular 10, FreeType, basic layout) draws a label's mask at `int(x)`, chosen by the start's
  sub-pixel position `round(frac(x) · 64)`, and blends it as `fill_mask_L` does.

## Where the port differs

- The PNG's compressed bytes are the `png` crate's, so the evidence's SHA-256 (and the result's
  `sha256`) differ from the reference's; the size and pixels are the same.
- The evidence's `transform` names this crate and its version as the tool, where the reference
  names `numpy+pillow` and their versions.
- Formats Pillow knows that aren't in the list above are "unreadable: UnidentifiedImageError" here,
  not "is <format>, which is lossy". A damaged PNG may fail where Pillow decodes it (the `png` crate
  checks every CRC), and Pillow's `SyntaxError` on some broken chunks, which the reference lets
  escape, is "unreadable: OSError" here. A lossy WebP tile is decoded by `image-webp`, not libwebp,
  so its pixels may differ (the reference doesn't refuse lossy WebP).
- The label masks hold the labels the scale can show: multiples of 5° from 0 to 355.
- `FakeContext`'s tile function can't fail, so the Python test that the source's `NotConfigured`
  passes through is not redone (the adapter passes `map_tile`'s error on with `?`).

## Parity

`scripts/rust_parity/geo_terrain_fixtures.py` writes `tests/fixtures/` and `data/axis_labels.json`
(the command is in its docstring; `--check` compares, `--fuzz N --seed S --out DIR` writes more
random cases for a review, read with `GEO_TERRAIN_PARITY_DIR=DIR`). It restarts itself with
numpy's AVX-512 kernels switched off, so it writes the same files on any runner.
