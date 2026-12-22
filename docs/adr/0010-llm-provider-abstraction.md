# 0010 — LLM provider abstraction, Claude by default, local optional

- **Status:** Accepted (implemented in M2.6, 2026-10-10)
- **Date:** 2026-10-03
- **Related requirements:** AI-001…007

## Context
AI features (extraction, summaries, pivot suggestions) work best with a strong hosted model. Some case material may be too sensitive to send to a third party.

## Decision
- `heimdall.ai.providers` defines one interface (`complete`, `structured(schema)`, `embed`) with two implementations: **Anthropic Claude API** (the default; model ID set in config, e.g. `HEIMDALL_AI__MODEL`) and **Ollama** (local).
- Each case has an `llm_policy`: `hosted` (default), `local_only`, or `disabled`. AI tasks respect it strictly: `Providers.for_policy` never falls back from `local_only` to the hosted API, and an unknown value counts as `disabled`. The operator sets it when creating a case or on the case overview.
- Since [ADR-0060](0060-coding-subscriptions-in-place-of-the-claude-api.md) the operator can put a coding subscription in the place of the Claude API; `hosted` then means that plan.
- Prompts are versioned files in `ai/prompts/` (`extract_entities.v1.md`). Every AI output records the provider, model ID and prompt version.
- Structured output (JSON-schema-constrained output) is used for extraction: Claude's structured outputs (`output_config.format`, through the SDK's `parse`) and Ollama's `format`. The result is validated against the Pydantic schema either way. Every proposed statement must cite an evidence span.
- Transcription (Whisper-family) and embeddings for near-duplicate text run locally.

### Implementation notes (M2.6)
- `heimdall.ai` sits in the domain layer and imports only `core`. Adapters may not import it.
- The Claude provider uses the official `anthropic` SDK. Its HTTP client comes from `core.egress.build_sdk_http_client` on the configured route (`HEIMDALL_AI__ROUTE`, default `direct`), with the API key and base URL passed in, so ambient env vars and CLI profiles are never read. A route that is down fails closed. The request sets `output_config.effort` (`HEIMDALL_AI__EFFORT`, default `high`) and opts into the server-side refusal fallback (`fallbacks: "default"`); provenance records the model that actually answered. The system prompt carries a prompt-cache breakpoint with a 1-hour TTL (`cache_control: {"type": "ephemeral", "ttl": "1h"}`, Rust `heimdall-ai` only): a prompt version's system text is the prefix its calls share, and an hour outlasts the gaps between them in an investigation. A 1-hour write bills at 2x input, so the spend ledger counts cache-write tokens twice, and reads at the fraction of the input price the answering model bills (U0, Rust only; a twentieth on `claude-opus-5-6`). The price table therefore needs no cache prices.
- Rust only (U0, 2026-12-22): the default model is `claude-opus-5-6`. The stop reason is read before the output. `schema_enforcement_failed`, a billed answer that is to be thrown away, is sent once more and then fails the call; both answers are in the ledger. Pictures are fitted to the size the configured model takes (`LlmProvider::image_limits`), so the API never shrinks one and the pixel positions a model gives are those of the picture sent.
- Before any prompt is sent, to either provider, `ai.guard.check_prompt` refuses it if it contains a configured secret (06 §7).
- Provider errors map to the job layer's error classes (rate limit, timeout, unavailable, not configured); a refusal is `ModelRefused` and isn't retried.
- Prompt files use `=== system ===` / `=== user ===` sections and `{{variable}}` placeholders. A change is a new version file; old versions stay so stored outputs keep a valid reference.

## Consequences
Model upgrades are config changes, gated by the AI eval thresholds ([08 §6](../08-test-plan.md)). `heimdall ai-check` sends a fixed prompt with no case data to test a provider. The local path will be lower quality; the UI shows which provider produced each output.
