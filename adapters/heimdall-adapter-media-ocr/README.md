# heimdall-adapter-media-ocr

The adapter `media_ocr` (card A8, MV-016, EVD-008): text in an image of the case, e.g. a keyframe,
with Tesseract. Port of `backend/heimdall/adapters/media_ocr/`. Small images are enlarged with
Pillow's Lanczos filter and turned upright by their EXIF orientation first (a PNG copy in scratch,
never stored); otherwise the evidence file itself goes to Tesseract. Lines below the configured mean
confidence or without a letter or digit are dropped. The text is captured as derived evidence of
the image (`transform` = tool, version, languages and parameters) and an `OcrText` result carries it
with each line's box and confidence. Tesseract runs through the SDK's tool kit with the egress tool
environment (`OMP_THREAD_LIMIT=1`); its version and installed languages are asked once per worker.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | Tesseract's arguments, `--list-langs` and TSV output read into lines: pure, with Python's `splitlines`, `int()`, `float()`, `isalnum`, 3.12 `sum()` and `round` |
| `src/prepare.rs` | `_prepare`: header and EXIF orientation first, pixels only when a copy is needed, Pillow's modes, PNG copy |
| `src/resample.rs` | Pillow's Lanczos resize, copied from `heimdall-imaging` (private there) |
| `src/lib.rs` | `OcrInput` (pydantic's verdicts and messages, its JSON schema), `OcrText`, the run and the health check |
| `tests/adapter.rs` | The Python adapter's tests redone on real Tesseract (skipped without it unless `HEIMDALL_TEST_REQUIRE_SERVICES=1`), the tool cache and health check on the fake; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_ocr_fixtures.py` wrote from the Python adapter |

## Parity

`scripts/rust_parity/media_ocr_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`. Runs use `tests/fixtures/fake-tesseract`, a shell script whose
version, language listing, exit code, stderr and TSV come from files the case puts in the scratch
directory, and which keeps its arguments and a copy of the image it was given. So the fixtures don't
depend on the installed Tesseract; real Tesseract is what `tests/adapter.rs` runs.

- `inputs.json`: pydantic's verdict on 100 raw inputs and the JSON schema.
- `parse.json`: `parse_tsv` / `lines_of` / `text_of` on the recorded TSVs and 150 made-up ones
  (odd integers and confidences, Unicode digits, bidi marks, combining marks, every line break
  `str.splitlines` knows), and `split_languages`, `parse_languages`, `scale_for`, `tesseract_argv`.
- `runs.json`: 106 runs on the Python test kit over 36 test images in `tests/fixtures/images/`
  (JPEG grey/RGB/CMYK, PNG in every mode, GIF, BMP, PPM, WebP, TIFF, the eight EXIF orientations
  and an invalid one, truncated, unidentifiable and over the size limit), configs and fake outcomes:
  summary or error, results, progress, captures, Tesseract's arguments, and the image it read (the
  evidence file's bytes, or the prepared PNG's size and decoded pixels).

`--fuzz N --seed S --out DIR` writes a bigger set; `MEDIA_OCR_PARITY_DIR=DIR cargo test -p
heimdall-adapter-media-ocr --test parity` runs on it (checked with `--fuzz 8 --seed 7`: 520 inputs,
1,275 TSVs, 281 runs, all matching). `--images` draws the test images again.

## Where it differs from the reference

- Images are opened with the `image` crate, not Pillow. Formats Pillow reads and the workspace's
  `image` features don't (PSD, ICNS, PCX, SGI, EPS, JPEG 2000, AVIF, palette TIFF, …) are
  "can't read this image: cannot identify image file '…'" here. For a body that fails to decode,
  the reason after "can't read this image: " is the decoder's own wording; the fixtures compare
  only that prefix there.
- The prepared copy of a grey-with-alpha (`LA`), 16-bit grey (`I;16`) or 1-bit image is one grey
  band here; Pillow makes it RGB. The pixels are the same. The copy is a bare PNG (Pillow carries
  the source's ICC profile and transparent colour into it).
- The EXIF orientation is the first IFD's tag of the EXIF block the decoder finds (JPEG APP1, PNG
  `eXIf` before the image data, WebP `EXIF`) or of a TIFF file itself. Pillow also reads a PNG's
  `eXIf` after the image data and the "Raw profile type exif" text chunks.
- A missing or unreadable config value is the reference's uncaught `KeyError` / `ValueError` /
  `TypeError`: here a panic with the same name, which the job runner records as `InternalError`.
- A TSV integer beyond an i64 makes this port skip the row; Python keeps it.
- The cached version and languages are keyed by `tesseract_bin` (one value per process in the
  reference; a worker has one configuration, so it is the same there).

## What looked wrong in the reference (ported as it is)

- A `languages` config value is checked with Python's `re`, where `$` also matches before a final
  newline: `"eng\n"` passes and the run fails with "no Tesseract data for eng\n" (a job input with it
  is refused by pydantic, whose pattern engine doesn't do that).
- An image that needs no change goes to Tesseract after only its header is read, so a damaged body
  becomes a Tesseract failure (`ParseError`) instead of "can't read this image" (`InvalidInput`).
- `tesseract --list-langs` is read whatever its exit code; `osd` counts as an OCR language, so
  `languages = "osd"` runs and finds nothing.
- The summary prints the mean confidence with Python's `repr`, so a confidence Tesseract never
  writes (e.g. `1e20` from a damaged TSV) shows as `1e+20`; `nan` in a TSV passes the `conf < 0`
  check and is kept.
