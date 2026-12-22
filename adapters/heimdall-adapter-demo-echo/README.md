# heimdall-adapter-demo-echo

The adapter `demo_echo` (card A1): the reference adapter, port of
`backend/heimdall/adapters/demo_echo/`. It shows every part of the contract ([04 §3](../../docs/04-adapter-spec.md)):
a typed input checked as pydantic checks it, progress, results, evidence capture, cancellation
checks, typed errors and the human hand-off. It makes no network calls.

## Copy this crate to start an adapter

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter (`ADAPTER_TOML`, read once into `META`) |
| `src/parse.rs` | Pure functions from raw input to results; no I/O |
| `src/lib.rs` | The input type and its `AdapterInput` (pydantic's verdicts and messages, its JSON schema), the adapter and `pub fn adapter()` |
| `tests/adapter.rs` | The Python adapter's tests redone on `heimdall_adapter_sdk::testing::FakeContext`, the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/demo_echo_fixtures.py` wrote from the Python adapter |

Then add the crate to the root `Cargo.toml`, to `crates/heimdall-adapters/Cargo.toml` and one line
to `catalogue!` there (see that crate's README).

An input field reads a JSON value the way pydantic reads it in lax mode: `heimdall_geoint_types::lax`
has the scalar rules (`int`, `float`, `boolean`); bounds, lengths and literals are checked here with
pydantic's message, errors are collected in field order, and the parity fixtures hold the reference's
verdict on a few hundred inputs.

## Parity

`scripts/rust_parity/demo_echo_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: pydantic's verdict on 525 raw inputs and the JSON schema, 155
runs of the Python adapter on its test kit (results, progress, captures, rate tokens, hand-offs,
summary or error) and `echo_lines` cases. `--fuzz N --seed S --out DIR` writes a bigger set;
`DEMO_ECHO_PARITY_DIR=DIR cargo test -p heimdall-adapter-demo-echo --test parity` runs on it
(checked on two seeds of 9,219 inputs and 1,263 runs each).

## Where it differs from the reference

- Ints are `i64`: a `fail_after_step` beyond 64 bits is refused here and accepted by Python.
- `str(config["prefix"])` of a JSON object prints its keys sorted (Python keeps insertion order).
  Config values from `adapter.toml` and the environment are strings, so only a test can hit this.
- `heimdall_geoint_types::lax::boolean` says "unable to interpret input" for every number it can't
  read; pydantic says "Input should be a valid boolean" for a float with a fraction or beyond an
  i64. This crate checks that case itself (`read_bool`); the fix belongs in `heimdall-geoint-types`.

## What looked wrong in the reference (ported as it is)

- A run cancelled part-way returns success with `results` equal to every line it would have echoed,
  not the lines it did echo.
- The delay is slept after the last line too, and `asyncio.sleep` doesn't look at the cancel flag,
  so a cancel can wait up to `delay_s` (at most 10 s, the limit of 04 §3 rule 5).
- `InvalidInput("nothing to echo")` can't happen: the input check already holds `steps` to 1–50.
