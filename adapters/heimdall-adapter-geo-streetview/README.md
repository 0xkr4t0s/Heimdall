# heimdall-adapter-geo-streetview

The adapter `geo_streetview` (card A26, GEO-022): port of `backend/heimdall/adapters/geo_streetview/`.
Street view at a chosen position and camera, and walks along the road, in a web viewer on the warm
browser profiles (`ctx.browser`). The input is numbers and a closed choice only, so nothing of the
case can be put in a request. Each view is one JPEG evidence item; the record of what was asked and
what was shown sits in the item's `transform` (op `streetview`, 13 §6.1).

| File | What it holds |
|------|---------------|
| `adapter.toml`, `selectors.yaml`, `selectors.lock` | Copies of the Python adapter's (a test checks the lock) |
| `src/parse.rs` | `parse.py`: the address reader (`google_state`), `view_url`, `capture_date`, the walk's geometry, and the Python behaviours they depend on (float `%`, `round(x, 1)`, `x ** 2`, `unquote`, `float()` of any script's digits) |
| `src/pyunicode.rs` | Python 3.12's `\d` and `\w` (Unicode 15.0), generated; the parity tests check it |
| `src/lib.rs` | `StreetViewInput` and its pydantic checks and schema, `StreetView`, the adapter (walk, look, wait, date, hide-and-shoot) |
| `tests/common/mod.rs` | The stand-in viewer page, call for call the generator's `StandIn` |
| `tests/adapter.rs` | The Python tests redone on `FakeContext` and the stand-in |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_streetview_fixtures.py` wrote |

The SDK's `BrowserPage` gained `all_inner_texts`, `inner_text`, `evaluate_with` and `screenshot_jpeg`
for this card (after card A24's `goto_until`, which it uses with `DomContentLoaded`), implemented on
`heimdall-browser`'s `PlaywrightPage` (ADR-0046). `FakeContext::with_browser` is card A22's addition,
repeated here word for word so the two merge cleanly.

## Parity

The generator (command in its docstring) writes `tests/fixtures/`:

- `parse.json`: about 400 addresses read (the live ones, place pages, the plain map, made-up ones with
  Arabic-Indic digits, trailing newlines, repeated fields, bad and multi-byte percent escapes), 500
  texts for capture dates (labels in any case, `İ`/`ı`/`ſ`/`K`, Unicode spaces and digits, word
  boundaries), 150 addresses built (ties in rounding, `-0`, ids refused), zooms, 200 distances,
  bearings, destinations and turns, sweeps and `round(x, 1)`, all as `repr`, so bit for bit.
- `inputs.json`: pydantic's verdict on 831 raw inputs, and the JSON schema.
- `runs.json`: 80 runs of the Python adapter on its `FakeContext` with a stand-in viewer page: a road
  of panoramas the stand-in snaps requests to (straight, bent, short, empty, with visitors' spheres
  and ids that aren't plain tokens), and what the viewer does (an address that settles late or is
  refined after the date is read, a consent page, a challenge solved, left or cancelled by the
  operator, a picture that never loads, dates in the footer, the title card, the page body, late or
  not at all, pictures that keep sharpening, a failed page load, a cancel mid-walk, small budgets).
  Each run records every page call in order, results, captures with their `transform`, progress,
  hand-offs, log lines, rate-limit tokens, the time spent and the summary or error.

The waits run on a virtual clock on both sides: the generator patches `time.monotonic` and
`asyncio.sleep` with an exact clock (decimal fractions of a second) and the Rust tests run on tokio's
paused clock, with `pause` off on both (`GeoStreetView::without_pauses()`). The clock is exact on
purpose: the 10 s hand-off settle is exactly 25 polls of 0.4 s, where float sums land on either side.

`--fuzz N --seed S --out DIR` writes a bigger set; `GEO_STREETVIEW_PARITY_DIR=DIR cargo test -p
heimdall-adapter-geo-streetview --test parity` runs on it (matched on four seeds at `--fuzz 15`:
5,031 inputs, 6,015 addresses read, 7,515 date texts and 640 runs each).

Found on the way: `distance_m`'s `x ** 2` is glibc's `pow`, which is not always `x * x` (it is within
0.52 ulp, not correctly rounded), so the port calls `powf` with the exponent behind `black_box`
(LLVM turns `pow(x, 2.0)` into `x * x` otherwise). The doubles are glibc's on both sides, so the
generator and the tests must run on the same platform (CI: Ubuntu 24.04 for both).

## Where it differs from the reference

- The reference's contract tests drive a real Chromium on a fixture page; an adapter crate can't
  depend on `heimdall-browser`, so the tests here use the stand-in page and check that the same
  hiding script (character for character) runs before every screenshot. The tests on real Chromium,
  the check that no interface pixel shows among them, and the live canary are
  `crates/heimdall-adapters/tests/geo_streetview.rs`.
- A cancelled run returns the SDK's `cancelled()` error, where the reference raises
  `asyncio.CancelledError`; the runner treats both as a cancel.
- Playwright errors are `Timeout`/`SourceUnavailable` (R25's `page_error`) where the reference lets
  Playwright's exception through as an internal error.
- A config value `int()` refuses (`max_steps = "abc"`), a missing one, and a negative `max_steps`
  (Python's `ZeroDivisionError`) are a `ParseError` with Python's text, where the reference raises
  an internal error.
- An input integer past 64 bits read as a JSON number is a float to `serde_json`, so its verdict can
  differ from pydantic's (as in the other adapter crates); 2^63 to 2^64 - 1 are handled.
- `\d` and `\w` are Python 3.12's (Unicode 15.0), so digits and letters new in later Unicode versions
  behave as the reference's Python does, not as the `regex` crate's tables would.

## What looked wrong in the reference (ported as it is)

- A step that lands on a panorama already seen, and its longer retry, still load and capture the
  view: the evidence count in the summary counts those repeated captures (same digest), and "views
  at N stops" counts distinct panoramas, so "5 views at 3 stops" can mean 3 distinct views.
- A bad `max_steps`/`max_loads` escapes as an internal error rather than `NotConfigured`, and
  `max_steps` below 0 divides by zero.
- `none_since = none_since or now` would treat a monotonic time of exactly 0.0 as unset.
- `re.IGNORECASE` lets `İmage capture` and `street vıew` label a date (Python's `i` also matches
  U+0130 and U+0131); ported, since it only widens what counts as a label.
