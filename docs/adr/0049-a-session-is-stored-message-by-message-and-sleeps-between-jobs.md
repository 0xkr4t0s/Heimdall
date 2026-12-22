# 0049 — A session is stored message by message and sleeps while its jobs run

- **Status:** Accepted
- **Date:** 2026-12-22
- **Related requirements:** AI-012, GEO-011, GEO-014, EVD-007; carries out [ADR-0048](0048-one-continuous-investigator.md) (card U1b)

## Context
[ADR-0048](0048-one-continuous-investigator.md) decided that an investigation on a hosted model can be one conversation in which the model calls tools and sees their results. Card U1a gave the provider that conversation (`heimdall_ai::Conversation`, `take_turn`): a history that only grows, because the model's stored reasoning is refused once anything before it has changed.

What was left open is where the conversation lives and who carries it on. A tool job takes seconds to many minutes and may wait hours for the operator. A worker can be stopped at any time. And the runtime of [ADR-0033](0033-the-worker-that-ends-a-job-starts-the-next-round.md) already decides what runs next, asks for the outside-tool approval, pauses, cancels and writes the trail, all proven against the Python reference.

## Decision
- **The conversation is rows.** Migration 0023 adds `geoint.session` (one open per investigation), `session_message` (one row per message, never updated: a trigger refuses it), `session_call` (what became of each call), `session_picture` (whose pixels the conversation holds) and `session_budget`. Every message is stored before the next one is asked for.
- **A round is the piece of conversation between two sleeps.** The agent adapter hands its round to `ctx.session`. The run answers what can be answered at once, and when the model asks for jobs it gives them to the runtime as the round's calls and ends. The runtime starts the next round when they have ended, and that run gives the model all the results together. So no worker waits for a job, and the state machine, the approval, cancel, pause and the trail are the ones that exist. In step mode a step is one such piece.
- **A run starts from what is stored.** It looks at the last message: calls without results are answered or asked for again, a conclusion that wasn't checked is checked, otherwise the model is asked. A run that dies loses at most the turn it was in, and no tool that has a result runs twice. Each run marks the session alive every 20 seconds; the sweep queues one again that has been still for two minutes. Every write checks, under the investigation's row lock, that the run is still the current round and the session open.
- **Looking is answered inside the run.** `evidence_list` and `evidence_view` read the case's evidence and store nothing. A picture is named `P-` and the first 8 digits of its hash, a part of it by its box in the picture's own pixels, so the model can look closer at what it was just shown. A part that should be kept or given to a tool is cut with `media_crop`, which makes it evidence.
- **Tool output has one way in.** `session::words::job_answer` turns a finished job into the model's result. Card U2a puts its guard there.
- **The budget is dollars and minutes for the investigation**, defaults `HEIMDALL_GEOINT__SESSION_MAX_USD` (5) and `HEIMDALL_GEOINT__SESSION_MAX_MINUTES` (60), changed per investigation by the operator only. Dollars are the ledger's; minutes are those in which a run was going, overlapping ones once, so waiting for the operator is free. It is checked before every turn, so it is overshot by one turn at most. The model hears what is left with each set of results. Rounds, tool calls and tokens no longer limit an investigation that has a session. **A model without a price opens no session**, because its cost couldn't be counted.
- **Tools are fixed when the conversation opens**, because a change to them would lose the model's reasoning. A tool switched off later is refused when called; one switched on later is offered in the next session.
- **A session ends, and the next run opens a new one from what the investigation has on record,** when the context is full, the case's model has changed, the stored conversation can't be read, the operator ends it, or a picture in it is deleted. A tombstone delete empties the conversations of the case that hold the picture, in the same transaction.
- **An error doesn't end a session by itself.** The API answers 400 for a history it refuses and for an empty account alike. The round fails, the investigation waits, and the operator resumes it or ends the session.

## Alternatives considered
- **One long run that waits for its tools:** holds a worker slot for as long as the operator takes to answer, and a second way of starting jobs would need its own approval, cancel and trail.
- **The conversation as one JSON column:** rewritten whole on every turn, pictures included, and nothing would stop a change to its past.
- **A provider-side thread:** is best effort, so the stored copy is needed anyway, and it keeps case material at the provider for longer.
- **Reading a changed tool list into the open conversation:** refused by the model's API or paid for with the lost reasoning.

## Consequences
- Rounds are unchanged for every agent that doesn't call `ctx.session`, and no agent in the catalogue does yet: U1c brings geolocation onto it.
- The conversation holds copies of case pictures and text. They are in the database and its backups, and go with the picture's deletion or the investigation. A picture shown in a conversation takes about 1.3 times its prepared size.
- A session that slept for over an hour pays for its whole history again on the next turn, because the provider's cache has gone.
- Sessions with every tool on offer need Claude 5.6 or later: earlier models take 20 tools with strict schemas, and few optional or union fields in them.
- Nothing here was tried with a real model: the cloud can't reach the Claude API. The scripted model of the tests refuses a changed history as the API does. The first live session comes with U1c.
