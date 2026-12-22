# heimdall-adapter-demo-geolocate

The adapter `demo_geolocate` (card A18): a scripted geolocation agent, port of
`backend/heimdall/adapters/demo_geolocate/`. One run is one round of the agent runtime
(`heimdall-agent`): it reads the investigation and the last round's tool results, looks at the
tools on offer, writes a trail step, clues and candidates, reports tokens and ends the round with
tool calls or `done`, all through `ctx.geoint()`, playing the round's entry of a script instead of
calling a model. It calls nothing outside. Point the runtime at it with
`HEIMDALL_GEOINT__AGENT_ADAPTER=demo_geolocate`.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/script.rs` | `RoundScript`, the built-in script, `parse_script` (the `script` config read as `json.loads` and `TypeAdapter(list[RoundScript])` read it, with pydantic's `ValidationError` text) and `fill` |
| `src/lib.rs` | `RoundInput` and its `AdapterInput`, `DemoRound`, the adapter and `pub fn adapter()` |
| `tests/adapter.rs` | The Python adapter's tests on `heimdall_adapter_sdk::testing::FakeContext` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/demo_geolocate_fixtures.py` wrote from the Python adapter |

`json.loads` is the SDK's port (`heimdall_adapter_sdk::pyjson`). A round's own fields and its tool
calls are checked here in pydantic's field order with its messages, error types, the 50-byte
truncated `input_value` and the documentation links of pydantic 2.13. Clues and candidates are read
by `heimdall-geoint-types` (`ClueIn`, `CandidateIn`), which accepts and normalises what pydantic
does.

## Parity

`scripts/rust_parity/demo_geolocate_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: the input schema and pydantic's verdict on 83 raw inputs,
214 `script` configs (the default script, the rounds as `model_dump(mode="json")` writes them, or the
`InvalidInput` text), 80 `fill` cases and 170 rounds on the Python test kit (investigation writes,
results, summary or error). `--fuzz N --seed S --out DIR` writes a bigger set;
`DEMO_GEOLOCATE_PARITY_DIR=DIR cargo test -p heimdall-adapter-demo-geolocate --test parity` runs on
it (checked on five seeds at `--fuzz 15`, each about 640 inputs, 2,700 scripts and 2,400 rounds).

## Where it differs from the reference

- An error inside a clue or a candidate of the script refuses the script as Python does, but its line
  in the message is `heimdall-geoint-types`' serde text, not pydantic's (the fixtures mark these
  `nested` and compare only the refusal). A NaN, an infinity or an int beyond 64 bits inside a clue,
  a candidate or a tool call's input can't be held by `serde_json` and is refused here (Python takes
  them).
- Ints are `i64`: `input_tokens` or `round` beyond 64 bits is refused here and accepted by Python.
- In the message, a lone surrogate in a value's `repr` reads as U+FFFD (Python writes `'\ud800'`).
- A `tool_result` step that doesn't read as a `ToolResult`, and a `script` nested past
  `json.loads`' depth, raise exceptions the reference doesn't catch; the port panics with the same
  exception's name.

## What looked wrong in the reference (ported as it is)

- `fail: ""` fails nothing (`if r.fail:`), while `done: ""` ends the round with an empty reason.
- Round 1 reads the tool results of round 0, which no round writes.
- A cancelled round still writes its clues, candidates and tokens before it notices the cancel.
- A round with both `done` and tool calls writes its step, clues and candidates, then fails in
  `finish_round` (`ParseError`).
- The `InvalidInput` message carries pydantic's whole `ValidationError`, documentation links included.
