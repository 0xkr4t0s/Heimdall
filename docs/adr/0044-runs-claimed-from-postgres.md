# 0044 — Runs claimed from Postgres, not arq

- **Status:** Accepted (part of the Rust plan the owner chose on 2026-12-18; built by card R18). Supersedes [ADR-0006](0006-job-queue-arq.md).
- **Date:** 2026-12-18
- **Related requirements:** CORE-003, CORE-004, CORE-005, NFR-003, NFR-005

## Context
The Python backend queued adapter runs with arq ([ADR-0006](0006-job-queue-arq.md)): the job code wrote the run to `jobs.adapter_run`, committed, then enqueued an arq job (`{run_id}:{attempt}`, deferred for a retry) on one of four Redis queues, and the worker process took it from there. Postgres already held the state of record, and Redis was treated as volatile: on start-up a worker re-enqueued runs still `queued` or stuck in `running`.

arq is a Python library with no Rust port, and its queue format is its own. [ADR-0043](0043-rust-backend-rewritten-bottom-up-switched-once.md) rewrites the backend in Rust, so something has to take its place. Keeping two stores of "what should run next" also had a gap of its own: a crash between the job's commit and its enqueue left runs `queued` with nothing to take them until a worker restarted.

## Decision
- **The run's row is the queue.** Migration 0021 adds `available_at` (default `now()`), `claim_attempt`, `claimed_by` and `claimed_at` to `jobs.adapter_run`, and a partial index on `(queue, available_at)` over queued runs. A queued run is claimable once `available_at` has passed.
- **Enqueue keeps its shape.** The job code still calls `enqueue(run_id, queue, attempt, defer_s)` as it called arq. `PgEnqueuer` sets `available_at = now() + defer_s` and `claim_attempt`, clears the claim, and sends `NOTIFY heimdall_runs, '<queue>'` in the same transaction. A run a worker already holds for the same attempt is left alone, as arq's job id `{run}:{attempt}` deduplicated: a run is claimable from its insert, so the job code's enqueue after its commit can find it claimed.
- **Workers claim with `FOR UPDATE SKIP LOCKED`.** `claim_next` takes the oldest claimable run of the worker's queues, records who took it and when, and pushes its `available_at` to infinity while it is held; ending, requeueing or recovering the run sets it again. Workers `LISTEN heimdall_runs` to wake at once and also poll, so a lost notification only delays a run.
- **Recovery stays.** On start-up `recover_orphans` makes claimable again the queued runs of its queues and the runs stuck in `running` past their timeout plus a grace, as before. A queued run claimed less than the grace ago is left to the worker that claimed it, as arq's job id deduplicated that enqueue; an older claim is cleared before the run is enqueued again.
- **Redis keeps the rest.** Rate-limit token buckets, concurrency leases, the `job:{id}` event channel the UI streams from, and the cancel and resume keys running workers poll stay in Redis. Cron jobs (monitors, integrity checks) are the worker's (R19) to schedule.

## Alternatives considered
- **A Rust job queue on Redis** (apalis and similar): a second store of what should run next, in a format no other tool reads, and the same commit-then-enqueue gap.
- **A queue library on Postgres** (for example one with its own jobs table): another schema beside `jobs.adapter_run` that would have to agree with it. The claim is one query; a library adds more than it saves.
- **Keeping arq behind a Python helper**: a Python process in the middle of every run, which ADR-0043 is meant to remove.

## Consequences
- What should run and what has run are the same row, so a queued run is claimable from the moment it is inserted and the commit-then-enqueue gap is gone.
- Postgres takes the polling load. With one operator and four queues it is a few indexed queries a second at most.
- A worker that dies between its claim and the run's start holds the run until another worker starts and recovers it (the grace is 120 s).
- arq's queue names (`arq:queue:heimdall:<queue>`) and its result keys are no longer written. Nothing outside the backend read them.
