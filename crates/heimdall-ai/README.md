# heimdall-ai

The AI layer in Rust (card R10, ADR-0043): the provider trait every AI task uses (ADR-0010), the Claude API and Ollama behind it, versioned prompts, the per-case LLM policy (AI-006), the secret guard (NFR-008), image prompts (AI-008), the spend ledger and its caps (AI-011), and the AI settings routes. It replaces `backend/heimdall/ai/` (the eval harness is R23's) plus `api/routes/spend.py` and the status and key routes of `api/routes/ai.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `provider` | `LlmProvider` (`complete`, `structured`, `embed`, `vision`, `input_chars`), `OutputSchema`, the typed `structured::<T>()` helper | `ai/providers/base.py` |
| `claude` | `ClaudeProvider`: the Messages API over `heimdall-egress`'s SDK client, fail closed when the route is down | `ai/providers/claude.py` and the parts of the `anthropic` SDK 1.13.0 it uses |
| `ollama` | `OllamaProvider`: chat, structured output, embeddings, the context-size check, the vision model | `ai/providers/ollama.py` |
| `schema` | `transform_schema`: the JSON schema the API's structured output accepts | `anthropic.lib._parse._transform` |
| `prompts` | `Prompts` (shipped in `prompts/`, or a directory), `load`, `versions`, `render` | `ai/prompts.py` |
| `guard` | `secret_values`, `check_prompt`, `check_text` | `ai/guard.py` |
| `policy` | `Providers` (`for_policy`, `embedder_for`), `build_providers`, `load_providers`, `LLM_POLICIES` | `ai/policy.py` |
| `keys` | The Anthropic key's `core.setting` row (`put`, `clear`, `info`, `get`); the cipher is `heimdall_core::vault` | `core/vault.py` (database half) |
| `limits` | `SpendLimits`, `TokenPrice`, `refusal`, the limits and key bodies checked as pydantic checks them | `ai/ledger.py` (models), `AnthropicKeyIn` |
| `ledger` | `reserve`, `settle`, `release`, `totals`, `load_limits`/`save_limits`/`clear_limits`, estimates | `ai/ledger.py` |
| `routes` | `router()`, the 7 routes; `openapi()` | `api/routes/ai.py` (status, key), `api/routes/spend.py` |
| `testing` | `FakeProvider`, `fixed_providers` | `ai/testing.py` |
| `types` | `Completion`, `Structured`, `Provenance`, `Usage`, `AiError` | `ai/types.py` |

Database functions take the caller's `&mut PgConnection`. `reserve` must run in a transaction (the advisory lock is transaction-scoped) that the caller commits before calling the provider. `routes::router(AiState { db, settings, sessions })` puts every route behind the operator check; `heimdall-api` (R21) merges it. Each request is one transaction.

Not here: extraction, summaries and suggestions start and read jobs (R18); the proposals queue is `heimdall-graph`'s; `ctx.llm` (the worker side that reserves, calls and settles) is R18's.

## Checking it against Python

`scripts/rust_parity/ai_fixtures.py` runs the Python AI code and writes `tests/fixtures/` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)):

- `prompts.json`: the shipped prompts loaded and rendered, and 42 prompt directories (hand-written and random: names, versions, markers, placeholders, Python whitespace, bad UTF-8) through `versions`, `load` and `render`.
- `guard.json`: the secrets found for 54 environments (proxy and URL passwords as `urlsplit` reads them, secret-looking names) and prompt checks.
- `ledger.json`: prices by prefix, micro-dollars, estimates, the `$` text, 300 refusals, 330 limit bodies and 21 key bodies with pydantic's errors.
- `schema.json`: `transform_schema` on 23 schemas.
- `claude.json` and `ollama.json`: 62 and 37 calls. Each replays the responses Python's provider got from a mock transport through a loopback server; the requests the crate sends (headers, JSON) and what it makes of the answers (text, data, provenance, usage, error class, message, `retry_after`) must be Python's. Image bytes are not compared (Pillow's and the image crate's encoders write the same pixels in other bytes).

`tests/contract.rs` replays the 17 AI exchanges of the API recording (R7) on `router()` with the recording's settings: all identical.

```sh
cd backend && uv run python ../scripts/rust_parity/ai_fixtures.py            # rewrite the fixtures
cd backend && uv run python ../scripts/rust_parity/ai_fixtures.py --fuzz 1500 --seed 11 --out /tmp/ai
AI_PARITY_DIR=/tmp/ai cargo test -p heimdall-ai --test parity                  # fuzzed prompts, guard, ledger
```

## Where it knowingly differs

- **No `anthropic` crate.** The Messages API is written by hand on `heimdall-egress`'s SDK client, matching what SDK 1.13.0 sends and does: `POST /v1/messages?beta=true`, the same headers and body, 2 retries on `x-should-retry`/408/409/429/5xx and connection errors with its `retry-after-ms`/`retry-after` and backoff rules, its status mapping. The pinned `anthropic` crate turns on serde_json's `preserve_order` for the whole workspace (feature unification), which would change key order in every crate. It sends `user-agent: heimdall` and none of the SDK's `x-stainless-*` headers.
- **Prompt caching with a 1-hour TTL** (owner decision, 2026-12-19; Python sends none). The system prompt goes as one text block with `cache_control: {"type": "ephemeral", "ttl": "1h"}` (`claude::CACHE_TTL`), so calls of the same prompt version within the hour read it from cache. The usage the ledger settles counts cache-write tokens twice (a 1-hour write bills at 2x input) and reads once, so ledger cost and caps never fall short of the bill. The parity test rewrites Python's `system` string and usage to this form before comparing.
- **Three AI error classes.** `ModelRefused`, `AiDisabled` and `SpendCapReached` are their own classes in Python (stored by name). `heimdall-core`'s `ErrorClass` has no such classes, so `AiError` carries `AiErrorClass` and `into_adapter_error` makes them `Blocked` (also never retried). R18 should store `AiError::error_class()`, or `ErrorClass` should gain the three.
- Bodies Python's provider crashes on (a 2xx that isn't a message, missing `usage`, embeddings that aren't numbers: `AttributeError`, `TypeError`) are `ParseError("Claude API returned an unexpected body")` / `("Ollama returned an unexpected body")`.
- `FakeProvider`: output that doesn't match is `ParseError("<prompt>: output does not match <schema>")` (Python: pydantic's `ValidationError`); a script that ran out is `InvalidInput` (Python: `IndexError`).
- Structured output sends the schema with its keys sorted (`serde_json::Value`), so `properties` are in name order, not pydantic's field order. Leftover keywords folded into `description` are listed in sorted order too, with `format` or `minItems` put back last as Python does. A schema the transform can't take is `InvalidInput` (Python: `ValueError`).
- A `retry_after` that is negative, NaN or infinite is left out of the error (Python keeps the float). Ollama counts that aren't integers are `None`.
- A secret setting holding a URL `urlsplit` can't read makes `build_providers` fail with `NotConfigured` (Python: `ValueError`).
- `HEIMDALL_AI__PRICES` from the environment comes back in name order (`BTreeMap`), not the order written; caps from the environment are not range-checked again (heimdall-core refuses negative ones).
- A prompt version beyond `u64` is not a version. Lone surrogates can't occur in Rust strings.
- Request bodies with `NaN` or `Infinity` are refused as invalid JSON (heimdall-http's reader); FastAPI's `json.loads` reads them.
- A stored key row whose `hint` isn't text shows no hint (Python: `str()` of it).

## Python behaviour ported as it is

- A structured reply's text blocks are checked against the schema before the stop reason, so a refusal or a cut-off reply whose text doesn't validate is `ParseError` without usage: those paid tokens are not settled into the ledger.
- `pause_turn`, a null stop reason and HTTP 201 are taken as normal answers.
- Ollama: a 302 (no redirect is followed without `Location`) reads as "Ollama returned no message".
- The day window is `ts >= midnight UTC` of the reservation time: a call reserved before midnight and settled after counts for the earlier day.
- `price_for`: an exact name wins, then the longest non-empty prefix; an empty name only prices a model whose name is empty.
- `blocked` in the usage routes is computed for a call of 0 tokens; `hosted_model_priced` uses the hosted model only.
- Clearing the key or the limits writes an audit entry only when something was there.
