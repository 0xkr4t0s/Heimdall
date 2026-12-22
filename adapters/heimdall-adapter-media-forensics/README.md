# heimdall-adapter-media-forensics

The adapter `media_forensics` (card W1.7, MV-011): forensic checks of an image in the case, computed
here with no outside tool or service. Each check gives a `ForensicCheck` result and, when there is
something to show, an overlay captured as derived PNG evidence (EVD-008: `derived_from`, and
`transform` with the check, its parameters and the version). **The results are advisory**: they point
at places worth a closer look and prove nothing by themselves, and every result says so. There is no
Python adapter to match.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest: limits, and the `Image` pivot |
| `src/lib.rs` | `ForensicsInput` (an image and four switches, all on), `ForensicCheck`, the run and what each check says |
| `src/picture.rs` | The decoded image, its orientation, and overlays written as displayed |
| `src/ela.rs` | Error levels: the image saved again at `ela_quality`, and the difference amplified |
| `src/noise.rs` | The noise level of 16-pixel cells, against the image's usual level |
| `src/clones.rs` | Areas that appear twice |
| `src/jpeg.rs` | Quantisation tables of a file, the quality they stand for, and the DCT |
| `src/ghost.rs` | JPEG ghosts: areas that were saved at a lower quality before |
| `src/grid.rs`, `src/draw.rs` | Box sums and connected areas; tints and colour scales |
| `tests/checks.rs` | Each check on made-up photos with a known edit |
| `tests/adapter.rs` | The run on `FakeContext`; the canary is `#[ignore = "live: …"]` |

## What each check does

- **Error levels.** A round trip through JPEG at quality 90, without chroma subsampling. The
  difference is amplified so that its 99th percentile is bright.
- **Noise.** The finest diagonal Haar band of the luma. The strongest values of each cell are left
  out, so that an edge does not count as noise.
- **Copied areas.** Windows of 16×16 pixels are sorted by what they look like, and neighbours in that
  order vote for the distance between them. For each distance with enough votes the whole image is
  compared with itself. A match must be nearly exact, have detail in both directions (a straight edge
  matches itself anywhere along it), and not repeat at a short distance as a pattern does. Images
  over `clone_max_edge` pixels a side are compared at a reduced size.
- **JPEG history.** The file's own quality from its quantisation tables, then Farid's JPEG ghosts
  (2009): for each lower quality, how much less rounding to its steps changes an area than the
  qualities either side would suggest.

## How well they work

Measured while building on photos from scikit-image (not in the repository), edited by a script:

| Check | Found | False alarms |
|-------|-------|--------------|
| A whole photo saved twice | 109 of 112, the earlier quality within 2 for 107 | 0 of 70 photos saved once |
| A foreign piece in a resaved photo | 110 of 112, 103 with the area placed well | |
| A resaved piece in a clean photo | 102 of 112, 90 with the area placed well | |
| A copied piece (PNG, JPEG 95, 85, 75) | 50 of 56 | 0 of 27 untouched photos; the 28th matches because it really holds a retouched area |

All four checks and their overlays take about 3 seconds of computing for a photo of 12 megapixels and
about 7 for one of 48, on one core.

## Limits

- Error levels and noise are pictures to read; the adapter names no areas from them.
- Copied areas that were turned, mirrored, resized or smooth are not found. Print, screen graphics and
  machine-made patterns that repeat by themselves can match.
- A ghost needs the block grid of the earlier save: cropping by anything but whole blocks, or resizing,
  erases it. An earlier save shows only when it was at least 4 quality steps lower, and from quality 57.
- Formats are those of the `image` crate. An animation is checked by its first frame.
- An overlay has the image's size up to 4,096 pixels a side and is a whole number of times smaller
  above that. Areas are always in the displayed image's own pixels, as `media_crop` takes them.
