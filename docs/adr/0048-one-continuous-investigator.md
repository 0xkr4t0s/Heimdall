# 0048 — One continuous investigator beside the rounds, kept only if it wins

- **Status:** Accepted (chosen by the owner on 2026-12-22, written into the docs with the cards of section U)
- **Date:** 2026-12-22
- **Related requirements:** AI-012, AI-013, GEO-029 (new); amends [ADR-0030](0030-agent-in-the-loop-geolocation.md) and [ADR-0033](0033-the-worker-that-ends-a-job-starts-the-next-round.md) for investigations on a hosted model

## Context
The geolocation agent works in rounds. Each round is one model call built from a text summary of the investigation; the model's own reasoning is lost between rounds, and a crop it asks for arrives one round later. The defaults allow 8 rounds, 30 tool calls and 400,000 input tokens. This shape kept the first agent simple and safe to repeat, and it still suits a local model with a small context.

Current hosted models are built for long tool-using sessions. A published test of a zoom tool raised chart reading from 29% to 73% on one model and from 13% to 44% on another. In a public test of 2026-10-22 on 52 unpublished photos, the same model scored better with skills, satellite tiles and map search in an agent loop than without them. Neither test measured Heimdall, and no real model had answered Heimdall's own prompts when this was written.

Planned cards were about to build more on rounds: video (MG.9), event mode (W1.10) and a second runtime for non-spatial investigations (W2.2).

## Decision
- **A session runs beside the rounds.** One investigation is one conversation with the model. The model calls tools and sees their results, pictures included, in the same conversation. Its history is only ever appended to and is stored, so a restarted worker resumes it.
- **What the operator relies on stays.** Tool calls are ordinary jobs through egress with their own limits, audit and evidence. The closed tool list, the once-per-investigation approval of outside tools, the solver, the trail and the operator's confirmation are unchanged. Only looking (cropping, zooming, viewing evidence already in the case) is answered inside the run.
- **The budget is money and time**, read from the spend ledger, not a count of rounds. The ledger prices cached input at its own rate first (card U0), because a session rereads its history on every step.
- **The eval decides.** Rounds and the session run on the same photos through `heimdall geoint-eval`. The session becomes the default only if it scores better. Cases on `local_only` keep rounds either way.
- **The guard rails come with it (AI-013).** Text from outside reaches the session only as quoted facts from a separate model call that has no tools. What leaves the machine is checked against the case's private values. The agent has no tool that changes its approvals, its budget or the auto-run list.
- **The same session later runs case investigations** that aren't about a place (AI-009) and those that start from text (GEO-026), instead of a second runtime.

## Alternatives considered
- **More rounds and a bigger budget:** keeps the lost reasoning and the one-round wait for every crop.
- **Replace rounds at once:** nothing has measured either shape on real photos, and local models need rounds.
- **A hosted agent service that runs the loop:** case material and tool access would sit outside this deployment, and the egress and evidence rules could not hold.

## Consequences
- MG.7c, MG.8b and MG.11a carry on as planned; the session reuses the challenge pass, the controls and the eval.
- MG.9, MG.12a, W1.10, W2.1 to W2.3 and W2.5 wait (section U of [09](../09-roadmap.md)).
- Two agent shapes are maintained until the eval has decided, and rounds remain for local models after that. **Result (2026-12-22):** rounds were nearer on the photos both could place, so they stay the default for photos ([13 §4.7](../13-geolocation.md)). The session stays: case investigations run on it, and it can be compared again.
- The session's stored history holds case material: it follows the case's deletion and backup rules like the trail.
- Reserved for the cards: ADR-0049 (how a session is stored and resumed, U1b), ADR-0050 (guard rails, U2a), ADR-0051 (country-wide search data, U3); migrations 0022 (kept for U0, which didn't need it), 0023 (U1b), 0024 (U1d, if needed).
