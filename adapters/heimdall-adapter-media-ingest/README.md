# heimdall-adapter-media-ingest

The adapter `media_ingest` (card A10, MV-008): a video or image into a case, port of
`backend/heimdall/adapters/media_ingest/`. Given a `url`, yt-dlp downloads the best available media
with its platform metadata, and the media file and yt-dlp's info JSON (cookies removed) become
evidence; a URL no extractor supports is fetched once through `ctx.http` and kept only if it is an
image. Given an `evidence_sha256`, an uploaded item is checked and described without any network.

yt-dlp runs through the SDK's tool kit (`run_tool_lines`): a scrubbed environment from `tool_env`,
the route's proxy as `--proxy` (`""` on a direct route, never an ambient proxy), its own process
group, killed on cancellation. One rate-limit token per download.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | `MediaItem`, `item_from_info`, `classify_error`, `parse_progress`, `pick_media_file` and the other pure functions |
| `src/lib.rs` | `IngestInput` (pydantic's verdicts and messages, its JSON schema), the yt-dlp run and the direct-image fallback |
| `tests/adapter.rs` | The Python adapter's tests, on the same fake yt-dlp (`tests/fixtures/fake_ytdlp.py`) started as a real process and a scripted web on loopback; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_ingest_fixtures.py` wrote from the Python adapter |

The tests start Python scripts as yt-dlp, so `python3` must be on `PATH`.

## Parity

`scripts/rust_parity/media_ingest_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`:

- `inputs.json`: pydantic's verdict on 113 raw inputs and the JSON schema.
- `parse.json`: `item_from_info` on 260 info dicts (the three recorded ones under each kind of
  download, and mutations with odd types, dates, timestamps at the `datetime` limits, NaN and
  unbounded ints), 68 raw info JSON files through `json.loads` + `scrub_info` + `canonical_json`
  (UTF-8/16/32, BOMs, `NaN`, big ints, lone surrogates, broken JSON), `classify_error` on 188
  stderr texts (every line separator `splitlines` knows), `no_file_error`, `parse_progress`,
  `pick_media_file`, `_original_name`, `_basename` and `_mb`.
- `runs_scenarios.json` and `runs.json`: 62 runs of the Python adapter against
  `tests/fixtures/fake_ytdlp_scenario.py` (a yt-dlp scripted per run: progress and other stdout
  lines, stderr with and without the proxy URL, files written or not, exit codes) and, for
  unsupported URLs, a scripted web (images, HTML, 404/403/429/500, redirects): the argv yt-dlp got,
  results, progress, captures, the HTTP descriptor, log events, URLs fetched, and the summary or
  error. The Rust test runs the same scenarios through the same script.

The people in `2026-10-03_archiveorg_info.json` (the uploader's address, the commenters' names, and an
address and two sites in the comments) are made up; the rest is as recorded. Its uploader and canonical
SHA-256 values in `parse.json` and `runs.json` were changed to match (card H1).

`--fuzz N --seed S --out DIR` writes a bigger set; `MEDIA_INGEST_PARITY_DIR=DIR cargo test -p
heimdall-adapter-media-ingest --test parity` runs on it (two seeds at `--fuzz 8`, about 2,000 info
dicts, 1,200 stderr texts and 480 runs each, all matching).

## Where it differs from the reference

- yt-dlp is the tools image's `yt-dlp` on `PATH` (`tools/py/yt-dlp`, card R24) when `ytdlp_bin`
  is empty, where the reference ran `python -m yt_dlp` from its own environment. `PATH` is
  `tool_env`'s (the worker's, or `/usr/local/bin:/usr/bin:/bin`), not prefixed with the
  interpreter's directory; the tools image links `yt-dlp` and `deno` into `/usr/local/bin`.
- The version is the first line `yt-dlp --version` prints (the reference kept all of it,
  stripped). A yt-dlp that can't be started is `SourceUnavailable` ("yt-dlp is not installed or
  does not start"; for the download itself the tool kit's message), where the reference raised an
  uncaught `FileNotFoundError` (and the health detail was its `[Errno 2]` text).
- An exception the reference doesn't catch ends the run with a panic `"<Exception>: <message>"`,
  which the job runner records as an internal error, as it records the exception. The type matches
  the reference's; the message after it may not.
- A NaN or infinite `duration_s`/`fps` is written `null` (Rust's JSON has no other way); an int
  beyond 64 bits in an int field becomes the nearest float.
- Info JSON: a lone surrogate (a `\ud800` escape, or passed through by `surrogatepass`) reads as
  U+FFFD in result fields (Python keeps the surrogate); writing the evidence copy still fails as
  Python's `.encode()` does. Nesting deeper than 1,000 is refused (the SDK's `pyjson::MAX_DEPTH`);
  CPython's limit depends on its C stack (about 8,000 levels on 3.12).
- Progress numbers in non-ASCII digits (`float("١٢")` reads them) are not read.
- Direct downloads: header values are decoded one by one (UTF-8, else Latin-1); httpx picks one
  encoding for all headers. The fetch takes a token from `ctx.http` as well, so the Rust test kit
  counts two tokens where Python's counted one.
- `Unsupported` can't leave the direct fallback (a URL pydantic accepted holds no space); if it did,
  it would be `SourceUnavailable` here.

## What looked wrong in the reference (ported as it is)

- A cancelled download returns `tool_version` as the bare version (`2026.08.19`); a finished one
  says `yt-dlp 2026.08.19`.
- Evidence is kept for runs that then fail: the direct fallback captures the file before it checks
  that it is an image ("the URL served text/html, not an image"), and a yt-dlp download that isn't
  media fails `item_from_info` after both captures.
- Not caught, so an internal error instead of a typed one: a network failure during the direct
  fetch (connection refused, read error); yt-dlp info JSON that isn't JSON (`JSONDecodeError`, while
  JSON that isn't an object is `ParseError`); `NaN` or `Infinity` in an int field (`int(nan)`); an int
  too large for a float in `duration`, `fps` or `timestamp`; an infinite progress number; a lone
  surrogate left in the info JSON (`UnicodeEncodeError`, after the media is already captured);
  config values `int()` refuses (`max_filesize_mb="12.5"`).
- "HTTP Error N fetching <url>" is classified with the URL in the text, so the URL's words can pick
  the class: a 400 on `…/login` is `Blocked`, on `…/proxy` `SourceUnavailable`.
- A yt-dlp run that exits 0 without a file but with an `Unsupported URL` line on stderr falls back
  to the direct fetch as a failed run does.
- A total of 0 in a progress line falls back to the estimate; a negative total reports negative
  percentages (they are only sent when 2 points above the last).
- `max_image_mb = 0` still accepts an empty body.

## Gaps for the owner

- The canary (`cargo test -p heimdall-adapter-media-ingest -- --ignored canary`) needs the real
  yt-dlp and Dailymotion; it was not run from the cloud.
- Hard cancel: when the run's future is dropped, the tool kit's `kill_on_drop` kills yt-dlp itself,
  not its process group, so an ffmpeg it started for merging may outlive it. The reference's
  `finally` killed the group. That is the SDK tool kit's to fix (card R13), not this crate's.
