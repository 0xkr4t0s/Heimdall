# heimdall-adapter-media-metadata

The adapter `media_metadata` (card A7, MV-007, EVD-008): every metadata tag of an image or video in
the case, port of `backend/heimdall/adapters/media_metadata/`. ExifTool reads the file
(`-j -G1 -a -n --System:all`), and for a video ffprobe adds the container and streams
(`-protocol_whitelist file,pipe`). Both run through the SDK's tool kit with the run's tool
environment. Each tool's JSON is kept as derived evidence of the media item (`transform` = tool,
version, arguments), and one `MediaMetadata` result carries every tag plus the highlights: GPS,
device, software, and created/modified timestamps with where their time zone came from.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/pyops.rs` | The tools' JSON read and written through the SDK's `pyjson` (`json.loads`, `json.dumps(ensure_ascii=False, indent=2)`), and the Python operations the reference applies to those values that the SDK doesn't carry (`float()`, `in (None, "", 0)`, `model_dump`) |
| `src/parse.rs` | Tool arguments, `clean_exiftool`/`clean_ffprobe`, `parse_datetime`, `parse_iso6709`, `highlights`, `dimensions`: pure, no I/O |
| `src/lib.rs` | `MetadataInput` (pydantic's verdicts and messages, its JSON schema), `MediaMetadata` and the run |
| `tests/adapter.rs` | The Python tests redone with the real ExifTool and ffprobe on the reference's media (`tests/media/`); the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/media_metadata_fixtures.py` wrote from the Python adapter |

`serde_json::Value` sorts keys and has no integers past 64 bits, and the reference's tag order picks
the `created`/`modified` timestamp among equals and decides the evidence item's bytes (its hash), so
the tool output is read into the crate's own ordered value, not into `Value`.

## Parity

`scripts/rust_parity/media_metadata_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`:

- `inputs.json`: pydantic's verdict on 82 raw inputs and the JSON schema.
- `pure.json`: `parse_datetime` on 600 dates with offsets and `parse_iso6709` on 400 strings
  (broken dates, every zone form, Unicode digits and whitespace).
- `docs.json`: 306 tool outputs (the reference's recordings, made-up ExifTool and ffprobe JSON
  with odd types where the reference expects others, duplicate keys, `NaN`, big integers, lone
  surrogates, truncated and broken text) with `json.loads`'s verdict, the evidence item's text
  and SHA-256, `highlights` and `_dimensions`, or the exception they raise.
- `runs.json`: 206 runs on the Python test kit with shell scripts standing in for the tools
  (version line, stdout as bytes, stderr, exit code; missing tools, failing version checks,
  invalid UTF-8, cancellation, media that isn't the case's or isn't media): the arguments each
  tool got, results, progress, captures, and the summary, the error class and message, or the
  exception.

`--fuzz N --seed S --out DIR` writes a bigger set; `MEDIA_METADATA_PARITY_DIR=DIR cargo test -p
heimdall-adapter-media-metadata --test parity` runs on it (checked on two seeds with 922 inputs,
9,000 dates, 6,000 ISO 6709 strings, 4,506 tool outputs and 3,006 runs each).

The tests in `tests/adapter.rs` that need ExifTool or ffprobe skip when they aren't installed,
unless `HEIMDALL_TEST_REQUIRE_SERVICES=1` (as in CI, whose `test` job installs both).

## Where it differs from the reference

- An exception the reference doesn't catch (`AttributeError`, `TypeError`, `OverflowError`,
  `ValueError`, `UnicodeEncodeError` on the odd inputs listed below) is a panic here with
  `"<type>: <message>"`; the runner records both as `InternalError`. The messages are close to
  Python's, not equal; the parity tests compare the type.
- The result is `serde_json`: a non-finite `duration_s`, latitude or altitude is null (Python's
  `model_dump(mode="json")` keeps `nan`/`inf` for float fields, and the job store can't hold them
  either), and an integer tag past 64 bits is the nearest float in the result (the evidence item
  keeps it exact, as Python does).
- Tool versions are cached per tool and binary path, not per tool: a changed `exiftool_bin` or
  `ffprobe_bin` is honoured without a worker restart.
- A string with a lone surrogate escape fails the run when its document is captured, as in
  Python, but it is read as U+FFFD until then (Rust strings can't hold surrogates).
- `int()` of a 4,301-digit integer is refused by `json.loads` as Python 3.12 refuses it; nesting
  deeper than 1,000 levels is a `RecursionError` here (the SDK's `pyjson::MAX_DEPTH`), where
  CPython's limit depends on its C stack (about 8,000 levels on 3.12).

## What looked wrong in the reference (ported as it is)

- A tool that prints `null` makes the run end as `cancelled` with no result: `_json` returns None
  both for a cancelled run and for a JSON `null`.
- `asyncio`'s `readline` refuses a line over 64 KiB, so an ExifTool tag value that long (a big
  binary tag printed whole) would crash the Python run; the SDK's tool kit reads any line length.
- `Composite:ImageSize` with a superscript or circled digit passes `str.isdigit()` and then fails
  `int()`, ending the run as `InternalError`.
- A truthy non-list `streams` or non-dict `tags`/`format` in ffprobe's JSON crashes the run
  (`TypeError`/`AttributeError`), and so does a GPS coordinate or duration that is an integer past
  the float range (`OverflowError`); a huge string duration is just `inf`.
- A date without a time ignores its zone (`2026:10:03Z` is `2026-10-03`, unknown zone), and a
  QuickTime header date without a time gets `+00:00` appended to a bare date (`2026-10-03+00:00`).
- An `Offset*` tag that isn't a valid offset makes its timestamp vanish instead of reading as
  local time.
- The JSON booleans pass the `int | float` checks: `true` as a GPS coordinate reads as 1.0, and a
  video stream with `"width": true` is 1 pixel wide.
