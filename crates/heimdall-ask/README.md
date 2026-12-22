# heimdall-ask

Asking in plain words (card Q8a, AI-015, [ADR-0059](../../docs/adr/0059-a-question-is-a-line-of-stored-searches.md)): the operator asks, a model searches the cases with tools that only read, and answers with the entities and files it rests on. The screen is `frontend/src/features/ask/` (card Q8b).

| Module | Holds |
|--------|-------|
| `tools` | What the model can search with: `graph` (the typed query, chains, connections, one thing across cases), `held` (cases, text, timeline, files) and `near` (what else was at a place then) |
| `reader` | Reads a file in a call without tools and passes on only what stands in it word for word |
| `answer` | What an answer is, and the check that everything it cites was shown |
| `run` | `Desk`: takes the questions that wait and holds the conversations. The `ai` worker runs it |
| `store` | Questions, steps and messages (`core.question*`, migration 0033), and how a new question is made out of an old one |
| `shape` | How results go to the model: files by a short label, long results cut with a note |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

## A question

1. `POST /api/questions {question, case_ids?}` stores it as `queued`. Without `case_ids` it is asked of every case. Cases whose AI policy isn't `hosted` are left out and listed in `left_out`; when none remains, it is a 409.
2. The `ai` worker asks the model. Each search is a step: `tool`, `input`, `by` (`model` or `operator`), `result` or `error`, `ran_at`.
3. The answer has a `status` (`answered`, `partly`, `not_held`), `sentences` with their `cites`, what is `missing`, and how many sentences were taken out (`dropped`).
4. It ends as `done`, `failed` (with `error_class`) or `stopped`, and never changes again.

`POST /api/questions/{id}/steps/{seq}` with `{input}` changes a step, and with `{}` runs it again as it was. `POST /api/questions/{id}/follow-up` asks further. Both answer with the id of a new question. `line` lists the questions that hang together.

## For a screen

- `find`, `count`, `find_chains` and `most_connected` have as `input` the body of `POST /api/explore`, `/explore/counts`, `/explore/chains` and `/explore/connected`. Opened there they aren't held to the question's cases, so a case that was left out can show up.
- `nearby` has the body of `POST /api/nearby`, which isn't held to the question's cases there either. The operator can put an `area` in place of the point.
- `look_at` opens an entity, `timeline` a case's timeline, `read_evidence` a file. Its `evidence` is the whole hash.
- The answer is plain text. Show it as such, without links or markup of its own.
- A question changes while it is answered: ask for it again every second or two until `ended_at` is there.
- `error_class` tells apart what the operator can do: `NotConfigured`, `SpendCapReached`, `AiDisabled`, `ModelChanged`, `EvidenceDeleted`, `NoAnswer`, and the provider's own.

## A further search

A `ReadTool` in `src/tools/` and a line in `TOOLS`. It gets a read-only snapshot and the cases it may use, and must hold to them itself: `within` and `no_case` do it for a named case. Its result is what the model sees, so text of a file doesn't belong in it. What it shows can be cited as soon as its id or hash is in the result.

## Tests

`cargo test -p heimdall-ask`, with the Postgres of `deploy/docker-compose.test.yml`. The model is `heimdall_ai::testing::FakeProvider` with a script; every request and answer is held to the crate's OpenAPI part. What a real model makes of the tools is still to be seen: [docs/10](../../docs/10-runbook.md#the-first-questions-in-plain-words).
