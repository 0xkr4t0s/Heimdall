# heimdall-nearby

What else was at a place in a window of time (card Q5d, GEO-030, [ADR-0057](../../docs/adr/0057-what-else-was-here-says-how-sure-each-hit-is.md)). The rules, and how exact each source is taken to be, are in [docs/03 §13](../../docs/03-data-model.md#13-what-else-was-here).

| Module | Holds |
|--------|-------|
| `question` | `Question::read(raw, now)`: a checked place, window and `together`. Pure |
| `place` | How far something is from the place, the boxes to search, and `pass`: when a track was in it and where it came nearest. Pure |
| `hit` | One function per kind of result that turns it into a `Hit`, with its errors. Pure |
| `answer` | What an answer is made of |
| `held` | `held(conn, &question, cases, now)`: what Heimdall holds, each source in a savepoint |
| `ask` | The outside sources: `inputs`, `stage` (one job, a run for each), `found` (what its runs found) |
| `movers` | Tracks of every source put together, their names, and the pairs (`heimdall_collector::near`) |
| `routes` | `router(NearbyState)`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

## For the screen

Built in Q5e: `frontend/src/features/nearby/`. What it keeps to:

1. Ask `POST /nearby` and show it at once. Start `POST /cases/{id}/nearby` when the operator wants the outside sources too, and read `GET /nearby/{job_id}` whenever the job's events say that something changed.
2. **Show both lists of sources.** One that is named in both means earlier searches in the first and this one in the second. When the job has ended, asking `POST /nearby` again gives everything in one answer, with pairs across the archive and the collector.
3. A hit of the job has its evidence in the job's case already. A hit of another case names `case` and `evidence_sha256`. Positions the collector stored have neither: to add one, save it as evidence first (the upload route), then make the entity that cites it.
4. Draw `position_error_m` as a circle, and `maybe` apart from `inside`.

## Not obvious

- `held` with `cases: Some(…)` leaves other cases out; the collector's positions belong to no case and are always in it.
- It sets a limit of 20 seconds on each read and takes it back, so the caller's transaction keeps its own.
- The archive is asked for 2.5 km more than the place, to see how a pass went on. A run's own words (`message`) therefore count more aircraft than there are hits.
- "Run again" on the Jobs page asks the failed sources through the route, because the job's input is the question and not any adapter's.

## Tests

`cargo test -p heimdall-nearby` needs the test Postgres and Redis. Live, without a key: `cargo test -p heimdall-nearby --test live -- --ignored --nocapture`.
