# 0010 — LLM provider abstraction, Claude by default, local optional

- **Status:** Proposed
- **Date:** 2026-10-03
- **Related requirements:** AI-001…007

## Context
AI features (extraction, summaries, pivot suggestions) work best with a strong hosted model. Some case material may be too sensitive to send to a third party.

## Decision
- `heimdall.ai.providers` defines one interface (`complete`, `structured(schema)`, `embed`) with two implementations: **Anthropic Claude API** (the default; model ID set in config, e.g. `HEIMDALL_AI__MODEL`) and **Ollama** (local).
- Each case has an `llm_policy`: `hosted` (default), `local_only`, or `disabled`. AI tasks respect it strictly.
- Prompts are versioned files in `ai/prompts/` (`extract_entities.v1.md`). Every AI output records the provider, model ID and prompt version.
- Structured output (JSON-schema-constrained tool use) is used for extraction. Every proposed statement must cite an evidence span.
- Transcription (Whisper-family) and embeddings for near-duplicate text run locally.

## Consequences
Model upgrades are config changes, gated by the AI eval thresholds ([08 §6](../08-test-plan.md)). The local path will be lower quality; the UI shows which provider produced each output.
