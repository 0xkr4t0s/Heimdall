# heimdall-ai

The AI layer in Rust (card R10, ADR-0043): the provider trait every AI task uses (ADR-0010), the Claude API and Ollama behind it, versioned prompts, the per-case LLM policy (AI-006), the secret guard (NFR-008), image prompts (AI-008), the spend ledger and its caps (AI-011), and the AI settings routes. It replaces `backend/heimdall/ai/` (the eval harness is R23's) plus `api/routes/spend.py` and the status and key routes of `api/routes/ai.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `provider` | `LlmProvider` (`complete`, `structured`, `converse`, `embed`, `vision`, `hearing`, `input_chars`, `image_limits`), `OutputSchema`, the typed `structured::<T>()` helper | `ai/providers/base.py` |
| `claude` | `ClaudeProvider`: the Messages API over `heimdall-egress`'s SDK client, fail closed when the route is down | `ai/providers/claude.py` and the parts of the `anthropic` SDK 1.13.0 it uses |
| `claude_models` | What differs by model and isn't in a reply: the picture size (`image_limits`), the price of a cache read and how many strict tools a request takes | — |
| `conversation` | `Conversation`: a history with tools that only grows; `Tool`, `ToolCall`, `ToolResult`, `Part`; storing and restoring it | new (AI-012) |
| `reply` | A streamed reply put together, `Turn`, `Outcome`, `Unfinished`, `TurnOptions`, `TurnEvent` | new (AI-012) |
| `turn` | `take_turn`: one turn within the caps, written to the ledger | new (AI-012) |
| `ollama` | `OllamaProvider`: chat, structured output, embeddings, the context-size check, the vision model | `ai/providers/ollama.py` |
| `schema` | `transform_schema`: the JSON schema the API's structured output accepts | `anthropic.lib._parse._transform` |
| `prompts` | `Prompts` (shipped in `prompts/`, or a directory), `load`, `versions`, `render` | `ai/prompts.py` |
| `guard` | `secret_values`, `check_prompt`, `check_conversation`, `check_text` | `ai/guard.py` |
| `policy` | `Providers` (`for_policy`, `embedder_for`), `build_providers`, `load_providers`, `LLM_POLICIES` | `ai/policy.py` |
| `keys` | The Anthropic key's `core.setting` row (`put`, `clear`, `info`, `get`); the cipher is `heimdall_core::vault` | `core/vault.py` (database half) |
| `limits` | `SpendLimits`, `TokenPrice`, `refusal`, the limits and key bodies checked as pydantic checks them | `ai/ledger.py` (models), `AnthropicKeyIn` |
| `plans` | The operator's coding subscriptions in place of the Claude API (AI-014, ADR-0060), and other companies' APIs (AI-017, ADR-0074): the catalogue `PLANS`, the `Choice`, `PlanProvider`, the ChatGPT sign-in, their routes, and `PlanDesk`, through which the routes ask the `ai` worker | new (AI-014) |
| `ledger` | `reserve`, `reserve_estimate`, `settle`, `release`, `totals`, `load_limits`/`save_limits`/`clear_limits`, estimates | `ai/ledger.py` |
| `routes` | `router()`, the 7 routes and those of `plans`; `openapi()` | `api/routes/ai.py` (status, key), `api/routes/spend.py` |
| `testing` | `FakeProvider`, `ScriptedTurn`, `fixed_providers` | `ai/testing.py` |
| `types` | `Completion`, `Structured`, `Provenance`, `Usage`, `AiError` | `ai/types.py` |

Database functions take the caller's `&mut PgConnection`. `reserve` must run in a transaction (the advisory lock is transaction-scoped) that the caller commits before calling the provider. `routes::router(AiState { db, settings, sessions, desk })` puts every route behind the operator check, except the page a ChatGPT sign-in returns to; `heimdall-api` (R21) merges it. Each request is one transaction.

Not here: extraction, summaries and suggestions start and read jobs (R18); the proposals queue is `heimdall-graph`'s; `ctx.llm` (the worker side that reserves, calls and settles) is R18's.

## Subscriptions

`load_providers` reads the choice of `core.setting` `ai.plan`. A chosen plan is the hosted provider; one that can't be used leaves a problem in its place and never the Claude API. ChatGPT's sign-in names this deployment by a `urn:uuid:` id (`ext_agent_host_id`; OpenAI refuses other forms), which never changes once a client is registered under it. ChatGPT speaks the Responses API (streamed, nothing stored, structured output by schema). The others speak Chat Completions: the schema goes into the system text, the answer is checked here and asked for once more when it doesn't fit, and both answers are counted. `converses()` is false for all of them. The ledger counts a plan's tokens at no cost, so token caps hold and dollar caps don't apply.

ChatGPT's refresh token changes with every use, so `chatgpt::fresh_token` renews under an advisory lock: two workers never spend the same one. `tests/plans.rs` runs all of it against a stand-in on loopback. No real provider has been called from the tests or the cloud.

Claude Code, Copilot and Grok (`Reach::Helper`) go through `plans::helper`: `HelperProvider` asks a `HelperDesk`, which is the helper's connection in the API and a Redis relay in the worker. They work like the Chat Completions plans, with the schema in the system text. Heimdall holds no credential for them, only the row `ai.plan_signed_in.<id>`; effort goes to Claude Code alone.

To add a plan with a key: an entry in `PLANS`, a `PlanId`, and what is special about its requests in `plans/provider.rs`.

### APIs billed by the token

OpenRouter, OpenAI, Gemini and Mistral (AI-017) are plans with `Billing::PerToken`: the dollar caps hold, the ledger takes `Usage::cost_micros` where the provider says what it charged (OpenRouter) and the price table's cost otherwise, and requests carry a limit on the answer and a reasoning effort, which steps down when the model refuses it (`PlanProvider::efforts`). OpenAI speaks Responses like ChatGPT; the others Chat Completions. `PUT /api/ai/plan-choice` takes the model's price along.

## A conversation with tools

```rust,ignore
let mut conversation = Conversation::new(&prompt, &tools)?;
loop {
    let turn = take_turn(&db, &ai, &caller, provider, &mut conversation, TurnOptions::default()).await?;
    // store the conversation here
    match turn.outcome {
        Outcome::Calls(calls) => conversation.answer(&run(calls).await, &[])?,
        Outcome::Paused => {}
        Outcome::Done | Outcome::Unfinished { .. } => break,
    }
}
```

- **The history only grows.** Claude ties a turn's reasoning to the system prompt, the tools and every earlier message, and refuses a conversation in which any of it changed. `Conversation` has no way to edit or remove, and keeps each block as the JSON text that is sent, the model's own byte for byte. It is stored as strings, so a `jsonb` column can't reorder it. `Opening` and `Message`s can be stored apart (a row per message); `Conversation::restore` puts them together and checks that every call has its result.
- **Tools** go with `strict: true` and the schema `transform_schema` makes. One whose schema lets the caller name fields (`open_ended`, such as the map tags of `geo_overture` or a GeoJSON polygon) goes with its own schema and without `strict`, which would leave only `{}` there. They can't change once a conversation is open. Read the input into a type all the same, and answer with `ToolResult::error` when it doesn't fit. Claude 5.5 and older take 20 strict tools in a request, later ones 256; more are refused before sending. No tool can be forced (Claude 5.5 and later refuse it): the prompt has to steer.
- **Results** are given all at once, one for each call. What a tool returned goes in its result; the note beside the results is for Heimdall's and the operator's own words.
- **How a turn ends:** `Calls`, `Done`, `Paused`, or `Unfinished` (`CutOff` at `max_tokens`, `ContextFull`, `Refused`, `SchemaFailed` after one more try). An unfinished turn is thrown away, paid for, and leaves the conversation as it was. So does an error. A `Done` turn without text adds nothing either: say something before asking again.
- **A stream that breaks off** is asked for again within the call's two retries. The broken answer's prompt and the text it had written (3 characters a token) are counted as paid. `TurnEvent::Restarted` tells a listener to forget what it was shown.
- **When another model takes over** (server-side fallback), the first model's reasoning and calls are left out of what goes back, as the API asks, and the `fallback` block stays in its place. The part the declining model wrote is counted, at the price of the model that answered.
- **Cache breakpoints** (1 hour) sit on the system prompt and on the last two messages to the model. `take_turn` reserves what the last turn read at the cache-read rate while the cache is warm, and everything as a cache write after 55 minutes.
- **Left to the caller:** reading the case's LLM policy before each turn, storing the conversation after it, a limit on how long a turn may take (drop the future; its ledger row keeps the estimate), and picture counts (`Conversation::images`; the API takes 600 in a request, 100 on a 200,000-token model).
- **In tests**, `FakeProvider::conversing([ScriptedTurn::calls(…), ScriptedTurn::says(…)])` plays turns. It signs each turn with a digest of what came before and refuses a conversation whose past was changed, also one stored by an earlier process.
- Ollama holds no conversations: `converses()` is false and `converse` is `NotConfigured`.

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
- **Prompt caching with a 1-hour TTL** (owner decision, 2026-12-19; Python sends none). The system prompt goes as one text block with `cache_control: {"type": "ephemeral", "ttl": "1h"}` (`claude::CACHE_TTL`), so calls of the same prompt version within the hour read it from cache. `Usage.input_tokens` is in tokens at the plain input price: a cache-write token counts twice (a 1-hour write bills at 2x input) and a read at the fraction the answering model bills (a tenth; a twentieth on Opus and Sonnet 5.5 and 5.6; a fortieth on Fable and Mythos 5.1 and 5.2; a model `claude_models` doesn't list gets a tenth, the highest), so ledger cost, caps and an investigation's token budget follow the bill with no cache prices in the price table. The parity test rewrites Python's `system` string and usage to this form before comparing.
- **The stop reason is read before the output.** Python checked a structured reply's text against the schema first, so a refusal or a cut-off reply was a `ParseError` without usage and its paid tokens never reached the ledger. `schema_enforcement_failed` (Claude 5.6 and later: a billed 200 whose content is to be thrown away) is sent once more, both answers are paid for, and a second one is a `ParseError` that says so. `model_context_window_exceeded` is a `ParseError` like `max_tokens`. Output that doesn't match the schema carries its usage too. The parity test rewrites the expected outcome for these.
- **Sound (AI-018).** `LlmProvider::hearing` says how many seconds of sound a question can carry, `None` for a model that can't hear or a connection that takes none. `PlanId::sound` holds the limit of each connection and `PlanId::hears` what is known of its models. `RenderedPrompt::sounds` go before the user text; a provider without hearing refuses them. The ledger estimates 32 tokens a second.
- **Picture sizes by model.** `LlmProvider::image_limits` says what a picture is fitted to: 2,576 px and 4,784 visual tokens for Claude 4.7 and later, 1,568 px and 1,568 tokens for older ones (the sizes above which the API shrinks a picture itself, which would shift the pixel positions a model gives), 1,568 px for Ollama as in Python.
- **The default model** is `claude-opus-5-6` (Python: `claude-opus-5-5`). `tests/contract.rs` and `heimdall-api`'s replay set the recording's.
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

- `pause_turn`, a null stop reason and HTTP 201 are taken as normal answers.
- Ollama: a 302 (no redirect is followed without `Location`) reads as "Ollama returned no message".
- The day window is `ts >= midnight UTC` of the reservation time: a call reserved before midnight and settled after counts for the earlier day.
- `price_for`: an exact name wins, then the longest non-empty prefix; an empty name only prices a model whose name is empty.
- `blocked` in the usage routes is computed for a call of 0 tokens; `hosted_model_priced` uses the hosted model only.
- Clearing the key or the limits writes an audit entry only when something was there.
