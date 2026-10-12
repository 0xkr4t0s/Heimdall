# 0023 — AI adapters reach the LLM through the run context; proposals are per entity per run

- **Status:** Accepted
- **Date:** 2026-10-11
- **Related requirements:** AI-001, AI-002, AI-006

## Context
M2.7 adds entity extraction. [04 §1](../04-adapter-spec.md) makes AI tasks `ai`-kind adapters on the `ai` queue, and [03 §5](../03-data-model.md) has them write `origin='ai'` statements as proposals. But the adapter import contract forbids `heimdall.ai` (ADR-0010's implementation notes), so an adapter can't pick a provider, read the case's `llm_policy` or load a prompt file itself. AI-002 also asks for the cited passage and the model and prompt version per statement, which `graph.statement` had no place for, and 07 §2 names a proposals queue (`/ai/proposals/{id}/accept|reject`) without saying what one proposal is.

## Decision
- **`ctx.llm`.** The run context gives `ai` adapters an `LlmSession` (`adapters.base`), the way it gives browser adapters `ctx.browser`. The worker's implementation (`jobs.llm.WorkerLlm`) reads the case's `llm_policy` again before every call, gets the provider from `build_providers(settings).for_policy(...)` (failing closed; a policy that changed mid-run, to `disabled` or to another provider, fails the run before anything more is sent), renders the named prompt file and returns the validated structured output with its provenance. Each call takes one of the adapter's rate-limit tokens. Adapters still never import `heimdall.ai`; tests pass `FakeContext(llm=FakeLlm(...))`.
- **Citations.** `ctx.emit_entity` takes `ai=` (the reply's provenance; required for `ai` adapters) and `citations=` (per property, per value as given: `{quote, start, end}`). Both go into `graph.statement.ai_meta` (migration `0008`), with the offsets counted in the evidence item's `text_content`. `on_invalid=` lets an AI adapter drop a value FtM can't hold instead of failing the whole emit.
- **A proposal** is one entity's open AI statements from one run, addressed `<run_id>.<entity_id>`. Accepting takes all of it or chosen statements; the rest is rejected. An edited value is the operator's statement (origin `operator`, same evidence), and the AI statement it replaces is rejected, so the record shows both what the model said and what the operator kept. Accepting a link also accepts the proposals, from the same run, of the entities it points at that nothing has made live yet. A link whose target is neither live nor open in that run (the operator rejected it) is refused with 409, so no edge points at an entity the graph hides; the operator unticks the link to accept the rest. An edit to an empty value is refused with 422. Entities known only from proposals don't appear in entity lists or the graph.
- **Re-runs.** An AI statement's key includes its `run_id`, so extracting the same evidence again gives the new run its own proposals, provenance and summary rather than updating the old rows; values the entity already holds live are left out (and reported as such), and values rejected earlier are proposed again.
- **Citations must support the value.** A value is kept only when its cited passage states it: the value appears in the quote (case and whitespace folded), a phone's last seven digits do, or a date's year does. Countries and gender, which the prompt asks the model to normalise, aren't matched.
- **Notes** are extracted from a snapshot: `POST /cases/{id}/ai/extract {note_id}` saves the note's text as an `upload` evidence item first, so every proposal cites a hashed, immutable text.

## Alternatives considered
- **Extraction as an API-side task, not an adapter:** no job, no progress over SSE, no retries or rate limits, and a second write path for AI statements.
- **Let `ai` adapters import `heimdall.ai`:** breaks the layer rule that keeps adapters free of domain services, and every AI adapter would repeat the policy lookup.
- **Citations in a separate table:** one more join on every entity read for data that belongs to exactly one statement and never changes.
- **Accept per statement only:** a page yields dozens of values; reviewing them one at a time is slow, and an accepted link to an unaccepted entity would point at nothing the graph shows.

## Consequences
- M2.10 (summaries) and later AI adapters use `ctx.llm` and add prompt files; nothing else in the runner changes.
- A rerun on the same evidence adds new proposals for entities without a strong identifier (they get new IDs); entity resolution (M2.3) is where those merge.
- Values whose quote isn't in the text are dropped before they are stored, so the eval (M2.11) measures recall against what the model could cite.
