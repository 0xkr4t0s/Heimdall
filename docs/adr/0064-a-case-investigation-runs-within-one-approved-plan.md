# 0064 — A case investigation is the geolocation session within one approved plan

- **Status:** Accepted
- **Date:** 2026-12-22
- **Related requirements:** AI-009, GEO-026, AI-012, AI-013, AI-001, AI-002; carries out [ADR-0048](0048-one-continuous-investigator.md) (card U1d)

## Context
The operator wants to ask "who runs this account?" or "where was this post written?" and get findings they can check. The geolocation agent already has what such an investigation needs: a conversation that sleeps while its jobs run ([ADR-0049](0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md)), tool calls as ordinary jobs, a budget, a trail, pause and cancel, the check on what leaves ([ADR-0050](0050-text-from-outside-is-quoted-and-calls-are-checked.md)), and the solver.

Three things are different. There may be no picture. The lookups are about people, companies and accounts, and each one tells somebody something, so the operator wants to see the approach before anything runs, and not be asked before each call. And what comes out is statements about people, which belong in the case's graph with their evidence instead of among clues.

## Decision
- **One table and one runtime.** A case investigation is a row of `geoint.investigation` with a `goal` (migration 0024). Its subject is that goal, or a text of the case. Rounds, session, budget, steps, clues and candidates are the existing ones. Lists of pictures (the geolocation screen, the timeline, the inbox) leave these rows out.
- **The plan is a call of the session, and its approval is that call's answer.** `propose_plan` names the tools, what each is for and what it will be asked about. The run ends, and the investigation waits (`plan`). The operator approves the plan, leaves steps out, or sends it back with a note. The conversation then goes on from exactly there, so nothing has to be told twice.
- **Code enforces the plan.** `AgentRuntime::dispatch`, the one place where a call becomes a job, refuses a tool that the approved plan doesn't name. That also holds for tools that work on this machine and for an agent that doesn't use the session. While a plan waits, *Run*, *Next round* and *Resume* are refused.
- **The approval covers what the plan showed.** The plan lists, per step, which of its targets are private in the case and whether the tool leaves a trace outside. Approving releases those values to that tool and allows that trace. A later call with another private value is held as ever. *Withdraw* takes the allowance for traces back.
- **A new plan replaces the old one.** A detour within the plan's tools needs no approval. Another tool does.
- **A finding is a proposal that quotes its evidence.** `propose_findings` takes entities, properties and links, each with an item of evidence and the words in it. Code looks the words up in the item, checks that the value is in them, and writes AI statements in status `proposed` through the graph service, with the item, the place of the quote, the model and the prompt. What fails is left out and the model is told why. The operator decides in the Proposals tab.
- **A place is the geocoder's.** For "where", the model notes hints as clues with the solver's constraints and names a result of its own `geo_nominatim` call. Code takes the coordinates from that result and the citation from the text that names the place. The solver ranks the places. A confirmed place of a goal is the place of the page that named it.
- **The agent's words stay clean.** The adapter `ai_investigate` opens with the goal, the operator's notes and labels. A post is read through `evidence_read` and the case's graph through `case_search`, both of which go through the reader that quotes text from outside.

## Alternatives considered
- **A second runtime and tables for investigations that aren't about a place** (the plan of W2.1 and W2.2): budget, cancel, resume, guard and trail would exist twice, and "who wrote it" often turns into "where was it".
- **The plan as text and the approval as a note:** the model would decide what the approval covers.
- **Approving targets instead of tools:** the point of an investigation is that a lookup turns up the next name. Private values of the case are checked on every call, so what the plan leaves open is only what the investigation found itself.
- **Writing findings through a second model call that extracts them:** `ai_extract` does that for a document. Here the model knows why it wants the statement, and code can check the quote without another call.
- **Letting the model give coordinates:** it can be wrong by a country with full confidence.

## Consequences
- One approval can start many lookups. The budget in dollars and minutes, the 20 jobs a turn, each source's rate limit and the case's noisy switch bound them.
- A country, a language, a topic or a description is the model's reading of its quote, and code doesn't check it. The operator compares it in the proposal.
- A finding from a picture without text has nothing to quote. Its text has to be read by OCR first.
- A statement that several proposals of one run connect is accepted with the entities it links when those came from the same run, so the model is told to propose them together.
- It needs a hosted model: a `local_only` case can't run one.
- Left for later: recipes as plan steps and a pass that challenges the findings (W2.2), a screen (W2.3), and rounds of this agent on a local model.
- Nothing here was tried with a real model. The first live run is on the owner's machine ([10 §10](../10-runbook.md)).
