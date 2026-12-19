# heimdall-adapter-geo-suncalc

The adapter `geo_suncalc` (card A15, GEO-016): port of `backend/heimdall/adapters/geo_suncalc/`.
Sun and shadow checks computed locally with NOAA's solar algorithm (after Meeus); no network, no
files, nothing captured or emitted to the graph.

| Mode | Gives |
|------|-------|
| `position` | The sun's azimuth and elevation at a place and time, the azimuth line and a `sun` constraint when it is up |
| `times` | At a known place, the minute windows in a time range (at most `max_days`, scanned minute by minute) when the sun fits a shadow bearing or sun azimuth and/or a shadow ratio or sun elevation; the best `max_windows` kept, each with a `sun` constraint and its azimuth line |
| `latitudes` | At a known time, or at local solar noon on a date, the latitudes where the sun stood at the implied elevation: along one meridian, or the circle of equal elevation around the subsolar point; `lat_band` constraints |

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/solar.rs` | The `solar` module: position, subsolar point, refraction, destination point |
| `src/calc.rs` | The three modes and `SunResult` (`run_position`, `run_times`, `run_latitudes`, `solar_noon`) |
| `src/py.rs` | The Python behaviours the doubles depend on: `round(x, n)`, float `%` and `//`, `min`/`max`, `math.degrees`/`radians`, `timestamp()`, the `timedelta` constructor's rounding, `float()`/`int()` of a config value |
| `src/lib.rs` | `SunInput` and its pydantic checks and schema, the adapter |
| `tests/adapter.rs` | The Python tests redone on `FakeContext` (golden SPA positions in `tests/fixtures/golden_spa.json`, a copy of the reference's) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/geo_suncalc_fixtures.py` wrote |

## Parity

The port follows the reference operation for operation, in the same order, so every double is
Python's: the expressions keep Python's association, `math.degrees`/`radians` use CPython's
constants, `x ** n` is `powf`, and both sides call glibc's libm. The parity tests compare bit for
bit, so the generator and the tests must run on the same platform (CI: Ubuntu 24.04, glibc 2.39, for
both the Rust test job and `backend.yml`'s `--check`).

The generator (command in its docstring) writes `tests/fixtures/`: pydantic's verdict on 717 raw
inputs and the JSON schema; 1,500 positions over years 1 to 9999 with offsets and microseconds, with
their subsolar points, Julian days and samples; refraction and its inverse, destinations, bearing
differences, ratios and 400 solar noons; 296 runs in the three modes under made-up inputs and configs
(result, progress, rate token, summary or error). `--fuzz N --seed S --out DIR` writes a bigger set;
`GEO_SUNCALC_PARITY_DIR=DIR cargo test -p heimdall-adapter-geo-suncalc --test parity` runs on it
(checked on two seeds at `--fuzz 8`: 2,817 inputs, 12,000 positions and 1,976 runs each).

Datetime fields are read with `speedate`, pydantic-core's own parser, with pydantic's settings, so
the error texts are pydantic's ("Input should be a valid datetime or date, month value is outside
expected range of 1-12"); `heimdall_geoint_types::datetime::PyDateTime::from_value` accepts the same
values but has its own texts. `heimdall-adapter-ti-crtsh` has the same reader; the shared place for it
would be `heimdall-geoint-types`.

## Where it differs from the reference

- What the reference lets escape (an internal error there, `InternalError` with
  `"OverflowError: date value out of range"` and the like) is a `ParseError` with the same text here.
  It happens for times whose UTC falls outside years 1 to 9999 (`0001-01-01T00:00+01:00`, or local
  noon east of Greenwich on 1 January of year 1) and for config values `float()`/`int()` refuse.
- An integer config value beyond 64 bits is refused when read as a JSON number, and a float config
  beyond an `i64` given to `int()` saturates (Python's ints have no bound). Config from
  `adapter.toml` and the environment holds small numbers, so only a test can hit this.

## What looked wrong in the reference (ported as it is)

- A bad config value (`max_days = "abc"`, `line_km = null`) escapes as an internal error rather than
  `NotConfigured`.
- `max_windows` below 1 is used as a Python slice: 0 keeps no window and a negative count drops the
  worst-fitting windows, while `windows_total` still counts them all.
- `latitudes` with `local_noon` takes the date of `time` in its own offset when no longitude is given,
  but the date at mean solar time for the longitude when one is.
- `latitudes` ignores a shadow bearing or sun azimuth, and `position` ignores everything but the
  place and time, without saying so.
