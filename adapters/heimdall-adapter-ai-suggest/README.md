# heimdall-adapter-ai-suggest

The adapter `ai_suggest` (card A21, AI-004, AI-002): port of `backend/heimdall/adapters/ai_suggest/`.
It reads the case (`ctx.read_case` with pivots), writes the case file with the SDK's `case_kit`, and
asks the case's model (`ctx.llm`, prompt `suggest_pivots`) to choose the next runs among the pivots on
offer. Each suggestion carries the adapter and the job input that starts it, and the facts behind it
as citations. A choice the case file doesn't offer is dropped; with nothing on offer, the model isn't
asked. It has no source of its own, so it has no canary.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/lib.rs` | The model's output type (`SuggestionDraft`, its JSON schema), the result (`PivotSuggestions`), the run and `choose` |
| `tests/adapter.rs` | The Python adapter's tests redone on the SDK's `FakeContext` and `FakeLlm` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ai_suggest_fixtures.py` wrote from the Python adapter |

## Parity

`scripts/rust_parity/ai_suggest_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: the output schema, and 247 runs of the Python adapter on its test
kit with made-up findings (delimiters, Unicode whitespace, hashes, long values, duplicate entities,
notes about entities not shown), made-up replies (bracketed and lower-case references, runs not on
offer, repeats, unknown facts, long reasons), configs (strings, floats, booleans, zero and negative
limits, prompt versions), model limits, focus and a cancel. Each run's case read, model call (prompt,
version and every prompt value, the case file included), progress, log lines, result, rate tokens and
summary or error match. `--fuzz N --seed S --out DIR` writes a bigger set;
`AI_SUGGEST_PARITY_DIR=DIR cargo test -p heimdall-adapter-ai-suggest --test parity` runs on it
(checked on two seeds of 4,047 runs and about 1,900 suggestions each).

## Where it differs from the reference

- A reply that doesn't fit `SuggestionDraft` is pydantic's `ValidationError` in the Python test kit
  and `ParseError` in the SDK's `FakeLlm`; the real providers of both raise `ParseError`. The fixtures
  mark those runs and the test checks the class.
- The suggestion's `input` is a `serde_json::Map`, which keeps keys sorted; Python keeps the pivot's
  key order. Same JSON value, different key order when written out.
- Config ints are `i64`, read as `int()` reads them; past an i64 the port panics where Python would
  carry on. What `int()` refuses (`"abc"`, a missing key) panics with Python's exception text, as the
  reference's uncaught error.

## What looked wrong in the reference (ported as it is)

- A suggestion's `caption` comes only from the briefing's facts, so the pivot of an entity shown
  without statements or notes has `caption: null` though the entity has a caption.
- The cancel flag is looked at only after the model call: a run cancelled before it started still
  reads the case and asks (and pays) the model, then returns `cancelled` with no result.
- A `max_suggestions` of 0 or less still asks the model (with that number in the prompt), then drops
  every choice as "more than 0 suggestions". The message also says "more than 1 suggestions".
- A repeated choice is skipped without a line in `dropped`; the `suggest.dropped` log's `count` is
  of the list already cut to 50.
