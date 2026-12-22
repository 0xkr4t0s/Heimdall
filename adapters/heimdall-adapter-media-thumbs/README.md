# heimdall-adapter-media-thumbs

The adapter `media_thumbs` (card A6, M1.9, MV-004): port of `backend/heimdall/adapters/media_thumbs/`.
It fetches reverse-search result thumbnails into the case, so fusion can compare them by pHash and
`GET /api/thumbs` can serve them without hot-linking the engines' CDNs (ADR-0021). Each thumbnail is
an evidence item (`origin` download, `source_url` the URL as the engine listed it) and a
`Thumbnail` result (URL, SHA-256, pHash, width, height).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | Pure parts: the `HttpUrl` check, `image_kind` (Pillow's verdict on a thumbnail), the redirect arithmetic, Python's `int()` for config values |
| `src/lib.rs` | `ThumbsInput`, `Thumbnail`, the run and the hand-made redirect loop |
| `tests/adapter.rs` | The Python tests redone; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_thumbs_fixtures.py` wrote from the Python adapter |
| `tests/common/` | A made-up CDN on loopback, reached as the run's proxy (the adapter refuses loopback URLs) |

## How a run goes

The URLs are deduplicated in order. For each one: stop if the run is cancelled; GET it with
redirects off and follow each redirect by hand (up to `max_redirects`), checking every hop with
`check_public_url` (06 §8); 429 ends the run as `RateLimited`; 5xx and network errors are retryable
skips; any other non-200, a body over `max_bytes`, an internal host or too many redirects are plain
skips. A body is kept when it is a JPEG, PNG, WebP, GIF or BMP of at most `max_pixels` pixels that
decodes in full. Skips are logged (`thumb.skipped`, URL and reason). The run fails with
`SourceUnavailable` only when every URL was a retryable skip.

## Parity

`scripts/rust_parity/media_thumbs_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: pydantic's verdict on 264 raw inputs and the JSON schema;
`image_kind`'s verdict on 85 thumbnails drawn by Pillow (every accepted format in several modes,
refused formats, non-images, broken files, headers claiming huge sizes, 20 files cut short) under six
`max_pixels` limits; and 133 runs of the Python adapter against a made-up CDN (statuses, redirects of
every kind including to internal hosts, connection errors, configs as numbers and as strings,
cancellation, random mixes): the URLs requested, results, progress, captures, log lines, and the
summary or error. Checked also on two seeds of `--fuzz 20` (4,064 inputs, 465 images of which 400 cut
short, 1,273 runs each). Review rerun on 2026-12-19: two more seeds at `--fuzz 20`, and
`image_kind` on media_crop's 119 fixture images (every format, mode, orientation and oversized
header) under the six limits, all matching.

A skip's log reason is compared exactly, except where the text is a Python library's own: why Pillow
refused an image (`not an image: …` or `not a supported image (…)`, compared as one kind) and an
httpx exception's name (compared as being one word).

## Where it differs from the reference

- An uncaught exception ends the reference's run as `InternalError` (`InvalidURL: …` for a redirect
  to `javascript:x`, `mailto:a@b` or `localhost:8080/x`, below; `ValueError: …` from `urljoin`).
  The port ends the run with `ParseError` and the same message: an adapter can't raise
  `InternalError`, and panicking on purpose would be worse.
- httpx's URL parser decides which `Location` it can't read (a retryable skip, `RemoteProtocolError`);
  here the WHATWG parser stands in for it. They agree on the fixtures; a `Location` with a space in
  its host or a port over 65535 is read by httpx and refused here.
- Pillow and the `image` crate are different decoders. They agree on every fixture, files cut short
  included (the port emulates what Pillow tolerates: a PNG missing what follows its pixels, and what
  it doesn't: a WebP shorter than its RIFF header says, a GIF whose first frame is cut, a JPEG without
  its end marker, a JPEG with an MPF index of several images, which Pillow calls MPO). Files with a
  changed byte are not in the fixtures: about one in twenty single-byte changes is judged differently
  (Pillow doesn't check the CRC of IDAT chunks; libjpeg and libwebp refuse some corruption the Rust
  decoders let through).
- Which check refuses a broken thumbnail first can differ when it is also over `max_pixels` (the
  `image` crate reads more of the header before the size is known), so the log reason differs; the
  outcome doesn't.
- An image format Pillow reads and the `image` crate doesn't recognise (PCX, TGA…) is logged as
  `not an image: cannot identify image file` instead of `not a supported image (PCX)`.
- httpx's `timeout=20` limits each wait; here 20 s limits the whole request.
- A config value that isn't an integer ends the run as `NotConfigured`; Python's `int()` raises and the
  run ends as `InternalError`.

## What looked wrong in the reference (ported as it is)

- A redirect whose `Location` has a scheme but no `//` authority and a relative path
  (`javascript:alert(1)`, `mailto:…`, `localhost:8080/x`) crashes the whole run: httpx builds the
  redirect request even with `follow_redirects=False` and raises `InvalidURL`, which the adapter
  doesn't catch. Earlier thumbnails stay captured; the rest of the list is not tried. One hostile CDN
  answer stops the run.
- `max_redirects` below 0 skips every URL as "too many redirects" without a request.
- A CDN answering 429 for one thumbnail ends the run for all of them (retried as a whole by the
  runner), while 5xx only skips that one.
