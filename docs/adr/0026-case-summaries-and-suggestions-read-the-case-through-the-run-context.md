# 0026 — Case summaries and next-step suggestions read the case through the run context and cite numbered facts

- **Status:** Accepted
- **Date:** 2026-10-12
- **Related requirements:** AI-002, AI-003, AI-004

## Context
M2.10 adds a case summary (AI-003) and next-step suggestions (AI-004). Both need the whole case rather than one evidence item: its live graph, the operator's notes and, for suggestions, the adapter runs that could start from its entities. ADR-0024 makes AI tasks `ai` adapters that reach the model through `ctx.llm`, but adapters can't import the graph, cases or jobs packages. AI-002 asks every summary to cite where it came from, and a summary sentence rests on statements and notes, not on a passage of one text. AI-004 asks for runs the operator can launch in one click, so a suggestion has to be a run the system can actually start.

## Decision
- **Two `ai` adapters**, `ai_summary` (prompt `case_summary.v1`) and `ai_suggest` (prompt `suggest_pivots.v1`), each one model call, on the `ai` queue with the shared `llm` rate limit. `POST /cases/{id}/ai/summary` and `POST /cases/{id}/ai/suggestions` start them (409 when the case's `llm_policy` is `disabled`), with an optional `focus`.
- **`ctx.read_case`.** The run context gives `ai` adapters the case's findings as `CaseFindings` (`adapters.base`): its newest entities with their live statements (AI proposals and retracted values left out, merged entities shown on their root, as the graph view does), its notes, and with `pivots=True` the pivots (GRAPH-007) of those entities whose adapter is on and that haven't run in the case yet (a failed run doesn't count; noisy inputs only when the case allows noisy actions). The worker implements it in `jobs.findings`; tests pass `FakeContext(findings=...)`.
- **What a capped entity keeps.** `read_case` loads every entity's top `max_statements` live statements in one query: its links first (they are what connects the case), then the newest values. The case file says how many more values it left out.
- **A numbered case file.** `adapters.case_kit.briefing` writes the findings as plain text: entities `E1…`, each statement as a fact `F1…` with its source, notes `N1…` and, for suggestions, runs on offer `P1…`. Entities, notes and runs are shown whole or left out at `max_chars`; with runs on offer, a quarter of the room is kept for them and the notes. The prompt's `<case_file>` delimiter is defused wherever it appears in data (captured values, notes, the brief, the focus).
- **A local model gets what it can hold.** Ollama cuts a prompt longer than its context without saying so, so the provider always sends `num_ctx` (`HEIMDALL_AI__OLLAMA_NUM_CTX`, default 32768 tokens) and refuses a prompt longer than what that leaves after the output (`ctx.llm.input_chars()`, counted at three characters a token). The adapters shrink `max_chars` to that room first, and the result reports the case file as truncated. The model cites references; `case_kit.cite` maps each one back to its statement, entity, evidence item (and the passage, for accepted AI values) or note. Unknown references are dropped and listed.
- **Every finding is backed.** A summary point that cites no reference the case file holds is dropped. Open questions may cite nothing, since they name gaps, but one whose only references are made up is dropped too. What was dropped is listed in the result, each entry cut short. A suggestion must name a run on offer: the model chooses, it never writes an adapter input, so every suggestion carries the input `POST /cases/{id}/jobs` takes as is. With nothing on offer, the model isn't asked. Whether a run is noisy comes from the adapter, never from the model: the overview marks it with a fixed badge and asks before running it.
- **Stored as run results.** The summary (`CaseSummary`) and suggestions (`PivotSuggestions`) are the run's result in `jobs.run_result`, with provider, model and prompt version (AI-002). They state nothing in the graph and need no migration. `GET /cases/{id}/ai/summary` and `GET /cases/{id}/ai/suggestions` return the newest, and a job still running; suggestions also say whether their adapter is on now and which job started from them since.

## Alternatives considered
- **Build the case file in the API and pass it as the job input:** a large input on every job row, and a second code path that reads the graph for AI.
- **Snapshot the case file as an evidence item, as notes are for extraction:** a new evidence item per summary that the operator never collected, for text that the run result and the citations already reproduce.
- **One adapter for both:** the operator usually wants one or the other, and each output stays its own result kind with its own prompt version.
- **Let the model propose any adapter and input:** inputs it invents can't be checked against what the case holds, and runs that already happened would come back.

## Consequences
- Adding an adapter with a `[pivot]` table adds it to the runs on offer with no change here.
- A case larger than `max_entities` or `max_chars` is summarised from its newest changes; the result says how much was read.
- Citations point at statements, which can later be retracted or merged; the citation keeps the fact as the model read it.
