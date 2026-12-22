# heimdall-worker

Layer 7 of the Rust backend (card R19, [ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md), [ADR-0044](../../docs/adr/0044-runs-claimed-from-postgres.md)): the worker process of one queue. Ported from `backend/heimdall/workers/worker.py`; arq is replaced by runs claimed from Postgres.

## API

- `run(queue, settings)` (`heimdall worker --queue <q>`, wired by R22). It runs until Ctrl-C or SIGTERM (`shutdown_signal`).
- `Worker::from_settings(queue, settings)` builds what the reference's `startup` built: the runtime database, Redis, the blob store, every adapter of `heimdall_adapters::registry` and the platform's own `case_export` (`wiring::registry`), `PgEnqueuer`, the `TileService` (passed as `Deps::tiles` for `ctx.map_tile` in every queue), the operator's skill pack (`HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`, loaded once per process) and what `wiring` plugs in. `Worker::new(spec, deps, sweep, tiles, redis_client, options)` takes resources the caller built (the tests). `Worker::run(shutdown)` returns the counts once stopped.
- `queues::spec(queue)`: `worker_settings(queue)` as data (`max_jobs` 1 for `browser` else 10, the 4 h job timeout, tile requests on `default`, the cron jobs). An unknown queue is refused with the reference's message.
- `cron::next_cron`: arq's schedule, ported line by line.
- `integrity::verify_integrity`: the weekly check (EVD-005, CORE-006) in one transaction, with the critical alerts it raises (`heimdall_monitors::integrity`).
- `site_watch::Told`: the recipe hook around `Recipes` that writes the verdict of a finished `site_watch` on the alert that started it (GEO-031, `heimdall_monitors::looks`).
- `wiring`: the worker's wiring list (docs/02 §5.1 rule 4). `agent()` returns the agent runtime (`heimdall-agent`) as the hook and the sweep; `browsers()` returns the browser runtime (`heimdall-browser`, card R25) for the browser queue and none elsewhere; `wiring::Runtime` adapts it to the runner's `Browsers` and `BrowserLease` traits.

## What a running worker does

- At start: `recover_orphans` for its queue; the ai worker runs the agent sweep (a failure stops it starting, as in the reference); logs `worker.started` with the adapter count.
- Claims runs of its queue with `claim_next` whenever a slot is free and runs each with `execute_run` under the job timeout. It wakes on `NOTIFY heimdall_runs, '<queue>'` (`PgListener`, reconnected when dropped) and polls every 0.5 s, arq's `poll_delay`. At most `max_jobs` runs, tile requests and cron jobs run at once, as arq counted them.
- Default queue: answers the API's imagery tile requests (below) and runs the integrity check on Sundays at 03:00:00.123456; every minute it starts the monitors' checks that are due and settles the ones that ended (at :10, CORE-008), reads the new positions for the alerts on areas (at :05, GEO-007), starts what the rules start on new alerts (at :15, CORE-016, `wiring::Starts`) and pushes new alerts to the webhook when one is set (at :25, CORE-009). Ai queue: the agent sweep every minute at :20.123456. A tick runs once across the workers of a queue (`SET heimdall:cron:<name>:<tick ms> NX`, arq's unique job id).
- AI queue: answers the operator's questions in plain words (`heimdall_ask::Desk`, AI-015), two at once and beside its runs. On a signal it gives them back.
- Writes arq's health line (`Dec-18 22:47:52 j_complete=… j_failed=… j_retried=… j_ongoing=… queued=…`) to `heimdall:health-check:<queue>` at start and hourly.
- On a signal: stops taking work, waits up to 8 s for what is running, closes the tile service.

## Tile requests (`heimdall_jobs::tile_queue`)

The reference's API enqueued the arq task `fetch_tile` on the default queue and waited for its result. Both ends now live in `heimdall-jobs` (the R17 docs placed the requester there; this card added it): the API's `RedisTileRequester` implements heimdall-maps' `TileRequester`, the worker pops requests with `next_request` and answers with `answer`. The request id is arq's job id `tile:{source}:{z}:{x}:{y}`; the first requester sets a pending key with its wait (arq's `_expires`) and pushes the request on `heimdall:tiles`, the others only wait; the answer is kept 10 s (`keep_result=10`) and requesters poll it every 100 ms. A request popped after its wait is dropped unanswered, as arq skipped expired jobs. An adapter error comes back with its class and message, anything else as the reference's exception class name.

## How parity is proven

`scripts/rust_parity/worker_fixtures.py` (from `backend/`, Python 3.12; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md); needs no database) writes:

- `tests/fixtures/queues.json`: `worker_settings(queue)` for the four queues (functions and their arq options, `max_jobs`, `job_timeout`, the health key, every option of each cron job) and the unknown-queue error. `tests/parity.rs` checks `spec()` against it.
- `tests/fixtures/cron.json`: 1,085 `arq.cron.next_cron` answers for the worker's two cron jobs and five other option sets on made-up times. All match.

`tests/worker.rs` runs workers on the test Postgres and Redis with the compiled-in `demo_echo`: a job runs to its end; `NOTIFY` wakes a worker long before its poll; two workers on one queue run 16 runs once each; `max_jobs = 1` runs never overlap; a worker leaves other queues' runs alone; an orphan claimed by a dead worker is run at start; a stopping worker lets its run finish; only the ai worker sweeps at start, and a cron tick runs once across two workers; the health line; two tile misses share one fetch through a loopback imagery server behind the route's proxy (the port of `test_api_asks_the_worker_through_arq`), with the kept answer, absent tiles, a source error and the timeout with no worker; the integrity check finds a missing blob and a forged audit row; an unknown queue.

## Where it differs from the reference

- **arq is gone** (ADR-0044): no arq queue, result or health keys. The health line is written to `heimdall:health-check:<queue>` in arq's format; nothing reads it (the reference had no reader either). `queued` counts the queue's runs in `queued`.
- Cron schedules run on UTC. arq read the system clock with its local zone, which is UTC in the image.
- On a signal arq cancelled the running jobs; this worker stops claiming and gives running work 8 s before it returns. Either way a run cut off stays `running` until a worker recovers it after its timeout plus the grace.
- `audit.chain_broken` is logged at `error`: the reference logged it at `critical`, a level the Rust logs don't have.
- The worker's `claimed_by` name is `<queue>@<host>:<pid>`.
- No skills are bundled with the binary: the reference's `geoint/skills/` moved to the operator's private repository (ADR-0029, ADR-0032), so only the extra skills directory is read. A failed load is tried again on the next run instead of failing every run of the process.

## Python behaviour ported as it is

- A run whose task fails (the database goes away under `execute_run`) is logged and left as it is; its claim holds until the next worker start recovers it, as arq left the run `queued` with its job failed.
- The agent sweep at start can stop the ai worker from starting; the cron sweep's failure is only logged.
