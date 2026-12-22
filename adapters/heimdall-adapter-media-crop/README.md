# heimdall-adapter-media-crop

The adapter `media_crop` (card A5, MV-001): a box drawn on an image of the case, cut out and
captured as lossless PNG evidence derived from the source (`derived_from`, and `transform` with the
tool, its version and the box; EVD-008). Port of `backend/heimdall/adapters/media_crop/`. The box is
in the pixels of the image as shown, after its EXIF orientation is applied.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/lib.rs` | `CropInput` (pydantic's verdicts and messages, its JSON schema), `Crop`, the run, `py_int` for the config |
| `src/pillow.rs` | An image opened as Pillow opens it: format, bomb limit, first frame, orientation, mode, transparency, ICC profile |
| `src/crop.rs` | `crop_png`: the checks, the cut and the PNG written as Pillow's writer writes it |
| `tests/adapter.rs` | The Python adapter's tests redone on `FakeContext`, the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_crop_fixtures.py` wrote from the Python adapter and Pillow |

## How Pillow is followed

The reference crops with Pillow, so what it writes depends on how Pillow opens each format:

- **Limits, in Pillow's order.** More than 178,956,970 pixels (twice `Image.MAX_IMAGE_PIXELS`) is
  Pillow's decompression-bomb error, with its message; then the config's `max_pixels`; both before
  any pixel is decoded.
- **The first frame**, of an animated GIF or WebP.
- **Orientation**: EXIF (a TIFF's own tag), else the XMP `tiff:Orientation`, as `getexif` reads it.
- **Mode.** A crop is kept in L, LA, RGB or RGBA and anything else becomes RGB: palette images, 1-bit
  images, 16-bit grey (clipped at 255, as Pillow's `I;16` conversion does), CMYK (Pillow's
  `cmyk2rgb`). 16-bit samples become their high byte, and 16-bit grey with alpha opens as RGBA. A
  GIF whose palette is the grey ramp stays L; a BMP whose palette is grey is L (two entries: RGB);
  a 32-bit BMP is RGBA only when its bit fields carry alpha.
- **Transparency.** Pillow carries a single transparent colour through `convert` and writes it as
  a tRNS chunk: a grey value for L, an RGB value for RGB, the transparent entry's colour for a
  palette image with one fully transparent entry (black past the palette's end); a palette with
  partial alpha loses it.
- **ICC profile**: kept, as an iCCP chunk named "ICC Profile" right after IHDR.

The chunks and pixels of the crop are Pillow's. The compressed pixel data is the `png` crate's, so
the file's bytes, and the SHA-256 of the evidence, are not.

## Parity

`scripts/rust_parity/media_crop_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: pydantic's verdict on 282 raw inputs and the JSON schema;
119 images made with Pillow or by hand (PNG in every colour type and depth with and without tRNS,
ICC and EXIF; JPEG in L, RGB and CMYK with every orientation, ICC and XMP; WebP, GIF, BMP, TIFF,
PPM, PGM, ICO, QOI; animated frames; random sizes; broken, truncated and oversized files) with
`crop_png` on 940 boxes, each the error or the PNG's chunks and decoded pixels; and 27 runs of the
adapter on its test kit. `--fuzz N --seed S --out DIR` writes a bigger set;
`MEDIA_CROP_PARITY_DIR=DIR cargo test -p heimdall-adapter-media-crop --test parity` runs on it
(checked on four seeds, two of them with 287 images and 10,582 crops).

## Where it differs from the reference

- The evidence's `transform` names `image` 0.25.10 (the crate that decodes the source) instead of
  `pillow` 12.3.0, and the summary's `tool_version` is `image 0.25.10`. The crop's SHA-256 differs
  (above).
- Pillow's own reasons for not reading a file ("cannot identify image file <_io.BytesIO object at
  0x…>", "image file is truncated (26 bytes not processed)") are the decoders' here; the prefix
  "can't read the image: " and every message of the adapter's own are the same.
- A palette TIFF can't be read (neither the `image` nor the `tiff` crate reads one); Pillow crops
  it. The parity test holds it as known.
- A JPEG missing only its end-of-image marker is refused, as `heimdall-imaging` refuses it. Pillow
  reads about one in sixty of those (when libjpeg asks for no more data) and refuses the rest.
- Not checked against Pillow: a GIF whose first frame is smaller than the screen (filled with the
  transparent index, else 0, as Pillow fills it), TIFF with associated alpha, a PNG whose EXIF is
  after the image data or in a "Raw profile type exif" text chunk (Pillow reads both), a BMP with
  an OS/2 header. Ints are `i64`, as in every port.
- Damaged files (found in review, 1,500 byte-mutated copies of the fixture images): a PNG with a
  bad checksum in a chunk before the image data is refused by Pillow and cropped here; a bad IDAT
  checksum is ignored by Pillow and refused here. Damaged QOI, ICO, BMP (planes field), TIFF and
  animated WebP files are read or refused by the decoders' own tolerance, which differs from
  Pillow's both ways. Intact files are unaffected.
- EXIF headers Pillow raises on (another magic, little-endian BigTIFF, fewer than 8 bytes) escape
  the reference as `SyntaxError`/`struct.error`; here they carry no orientation. The orientation
  tag itself is read as Pillow reads it (types, counts, offsets, truncated directories; checked in
  review on 200,000 random EXIF blocks).
- Where the reference raises an exception it doesn't catch, the run panics with Python's
  `"<Type>: <message>"`, which `heimdall-jobs` records as `InternalError` with that message.

## What looked wrong in the reference (ported as it is)

- A 1-bit or 16-bit grey PNG with a tRNS chunk crashes the run: Pillow keeps the grey value as
  the transparency of the RGB crop and its PNG writer fails on it ("ValueError: transparency for
  RGB must be list or tuple").
- Transparency goes to RGB, not RGBA: a palette image with partial alpha loses it, and a single
  transparent palette entry becomes a colour key, which also makes any other pixel of that colour
  transparent. An RGBA crop would keep both exactly.
- The tRNS value of a 2- or 4-bit grey PNG is written unscaled into the 8-bit crop, so it names a
  different grey.
- A config value `int()` refuses (`min_side = "2.5"`) crashes the run instead of failing it as
  `NotConfigured`.
