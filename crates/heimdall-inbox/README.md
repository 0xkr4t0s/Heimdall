# heimdall-inbox

What waits for the operator, across cases (card V3a, UI-007), with what is running now and what ended since a given time. One route, `GET /api/inbox?since=`; the screen over it is card V3b.

| Module | Holds |
|--------|-------|
| `store` | `waiting`, `running` and `finished`: the reads, on the caller's connection |
| `about` | What a job or run works on, read from its input: the evidence it names, or the text it looks up. Pure |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

Everything is computed on each call in one read-only snapshot. There is no table, so an item goes as soon as it is dealt with, on whatever screen that happens.

## What waits

| `kind` | One item is | `since` | Acted on with |
|--------|-------------|---------|---------------|
| `run` | A run in `needs_human` whose job isn't being cancelled | When it last stopped; `expires_at` is when it gives up | `run_id`, `job_id` |
| `alerts` | The unseen alerts of one monitor, or about one lasting condition (damaged evidence, a broken audit chain), or about one area (GEO-007); `case` is null when they are about no single case (CORE-009) | The newest of them, so an item put off comes back with the next alert | `alert_ids`, `monitor_id` |
| `recipe` | A recipe that asks for a choice of images (docs/07 §3) | When it asked | `job_id` |
| `investigation` | An investigation in `waiting`, with the agent's reason (docs/13 §4.2), its held calls and the best open candidate. A case investigation (AI-009) has a `goal`, and no `subject` when it starts from a goal alone | The agent's `wait.since` | `investigation_id`, `leading.candidate_id` |
| `proposals` | The open AI proposals of one run, counted by schema; `investigation_id` when an investigation's agent made them | The oldest of them | `proposal_ids` |
| `merge` | One open merge suggestion between two entities that both still stand on their own | When it was made | `suggestion_id`, `case.id` |

They come in that order (runs first, because they time out), the longest waiting first within a kind; of the alerts, the worst first. An archived case asks for nothing, except a run whose browser is already open.

`running` lists investigations at work and the jobs outside them. Work whose only unfinished runs need a person is left out, because it waits. `finished` lists the jobs that ended after `since`, newest first, with each failed run's error. The agent's rounds and tool calls are never listed as jobs: they belong to the investigation, and a round that failed is the reason it waits. Neither are the checks of a monitor (`jobs.job.recipe` = `monitor`): what they find raises an alert.

A list holds at most 200 items of a kind; `waiting_total`, `running_total` and `finished_total` count all of them.

**A new kind of thing that waits** is a struct and a query in `store`, a variant of `Waiting`, and its schema in `data/openapi.json`.

## Tests

`tests/inbox.rs`, on the test Postgres through the route; every answer is held to `data/openapi.json`.
