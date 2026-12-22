# heimdall-adapter-ai-summary

The adapter `ai_summary` (card A20; AI-003, AI-002): a summary of what a case has established so
far, on demand. Port of `backend/heimdall/adapters/ai_summary/`.

The case's live graph and notes (`ctx.read_case`) become a numbered case file through the SDK's
`case_kit` (`briefing`, `room`, `context`). The case's LLM (`ctx.llm`) reads it with the versioned
prompt `case_summary` and answers a `SummaryDraft`: sections of points and open questions, each
citing references (`F12`, `N3`). `build` keeps a point only when it cites a fact the case file
holds (an open question may cite nothing, but not only made-up references) and reports every drop.
The `CaseSummary` is the run's one result; nothing is written to the graph.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/summary.rs` | `SummaryDraft` (read as pydantic reads it in JSON mode, its `model_json_schema()`), the result types and `build`; pure |
| `src/lib.rs` | The run: config read as `int()` reads it, the case read, the model call, the result |
| `tests/adapter.rs` | The Python adapter's tests on `FakeContext` and `FakeLlm`, on the reference's harbour fixtures (copied) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ai_summary_fixtures.py` wrote from the Python adapter |

The input is the SDK's `CaseInput`; the output type implements `StructuredOutput`, so a reply that
isn't a `SummaryDraft` is the SDK's `ParseError("case_summary.vN: output does not match SummaryDraft")`.

## Parity

`scripts/rust_parity/ai_summary_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/drafts.json` (the output schema and pydantic's verdict on 160 model
outputs) and `runs.json` (99 runs on the Python test kit over the harbour case and random findings
from `adapter_sdk_fixtures.py`, with random replies, configs, model limits, providers, focuses and a
cancelled flag: summary or error, result, progress, case read, model calls and log lines).
`--fuzz N --seed S --out DIR` writes a bigger set; `AI_SUMMARY_PARITY_DIR=DIR cargo test -p
heimdall-adapter-ai-summary --test parity` runs on it (matched on two seeds of 3,760 outputs and
1,537 runs each).

## Where it differs from the reference

- Config ints are `i64`: a value beyond 64 bits panics here (`OverflowError`) and is taken by
  Python. Config comes from `adapter.toml` and the environment, so only a hand-set value can hit it.
- A model output string holding a lone surrogate can't be a Rust `String`; the provider's JSON
  reader refuses it before the adapter sees it (Python would keep it).
- The test kits differ: Python's `FakeLlm` raises pydantic's `ValidationError` for a reply that
  doesn't fit (an uncaught exception), the SDK's gives the real providers' `ParseError`.

## What looked wrong in the reference (ported as is)

- A bad config value (`max_chars = "lots"`, a missing key) raises `ValueError`/`KeyError` out of
  `run`, which the runner records as `InternalError` rather than `NotConfigured`. The port panics
  with the same text.
- Cancellation is checked only after the model call, so a run cancelled while waiting still spends
  the call before it returns `cancelled`.
- The `summary.dropped` warning's `count` is taken after `dropped` is cut to 50, so it never says
  more than 50.
