# heimdall-jobs

Layer 4 of the Rust backend (card R18, [ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md), [ADR-0044](../../docs/adr/0044-runs-claimed-from-postgres.md)): jobs and adapter runs, runs claimed from Postgres instead of arq, retries, timeouts, cancel and the human hand-off, run events, the run context the worker hands adapters, thumbnail runs, pivots, case findings, live canary results, and the job, capture, adapter, pivot and extraction routes. Ported from `backend/heimdall/jobs/` (all but `promote.py`, which the agent card owns) and the routes of `api/routes/jobs.py`, `adapters.py`, the pivots route of `graph.py` and the extraction route of `ai.py`.

## API

- `service`: `stage_job`/`launch_job`/`create_job` (takes a `JobRequest { case_id, adapters, input, each, recipe, actor, investigation_id }`; at most `MAX_RUNS` = 100 runs, `each` items deduplicated, input errors pointed at `each[i]` or `input` with `input_loc`), `finalize_job`, `stage_cancel`/`cancel_job`, `resume_run`; for the recipes `open_case`, `insert_job` and `make_run`, the parts `stage_job` is made of. Functions that start with `stage_` write in the caller's transaction and return the events and enqueues to send after the commit.
- `queue`: the `Enqueuer` trait (`enqueue(run_id, queue, attempt, defer_s)`, what the reference gave arq), `PgEnqueuer` (production), `RecordingEnqueuer` (tests), `claim_next(conn, queues, worker)` for the worker (R19), `CHANNEL` (`heimdall_runs`) for its `LISTEN`.
- `runner`: `Deps { db, redis, store, registry, settings, enqueuer, browsers, providers, tiles, skills, agent, recipes }`, `execute_run(&deps, run_id)` (one claimed run to its end or its next attempt; returns the outcome's status, `skipped` for a run that has ended) and `recover_orphans(&deps, queues, ORPHAN_GRACE_S)` (worker start-up). `classify` is the retry rule.
- `context::WorkerRunContext`: the SDK's `RunContext` (progress, results, capture, `emit_entity`, `needs_human`, `read_case`, `read_geoint`, `read_evidence`, `record_archive`, `map_tile`, `http`, `browser`, `llm`, `geoint`, `skills`, the rate gate and the cancel flag). `llm`, `geoint` and `skills` are the `ai` adapters' sessions over `heimdall-ai`, `heimdall-geoint` and the skills registry. `WorkerLlm::ask` is the same call for the agent runtime, which goes on when the model refuses (AI-013).
- `context::Tiles`, implemented for `heimdall-maps`' `TileService`, which the worker (R19) passes in `Deps::tiles` for `ctx.map_tile`.
- Hooks for crates above or not yet on `main`: `runner::Browsers` (the browser runtime, R25), `agent::AgentHook` (the geolocation agent, R20: told after a round's run ends and when a cancel ends an investigation's job; `ctx.session` hands it a round that carries on the investigation's conversation, AI-012; `NoAgent` does nothing), `recipe::RecipeHook` (the server-side recipes, `heimdall-recipes`: asked for the next step in the transaction that ends a recipe job's last run, ADR-0039; `NoRecipes` ends the chain as failed), `skills::SkillLoader`.
- `events` (`add_event` in the caller's transaction, `publish`/`publish_all` after the commit, `wire`/`to_wire` for the stream), `signals` (Redis cancel and resume keys), `status::job_status`, `thumbs::add_thumbs_run`, `avatars` (INV-003, new in Rust: `add_avatar_runs` after a username search, `link_accounts` when an avatar run succeeds), `pivots::pivots_for`, `evidence_tools::evidence_tools` (the tools that take an evidence item, UI-011), `last_run` (how a tool's or a recipe's last run on something ended; `heimdall-recipes` uses it too), `findings::read_case` (and `covers`, `to_json`), `canaries` (`next_state`, `record_canary`, `canary_state`), `adapter_state` (operator overrides).
- `routes::router::<S>(JobsState { db, redis, pubsub, enqueuer, registry, settings, store, agent })`: `POST/GET /cases/{case_id}/jobs`, `POST /cases/{case_id}/captures`, `GET /jobs/{job_id}`, `POST /jobs/{job_id}/cancel`, `POST /runs/{run_id}/resume`, `GET /jobs/{job_id}/results`, `GET /jobs/{job_id}/events` (SSE), `GET /adapters`, `PATCH /adapters/{name}`, `GET /entities/{entity_id}/pivots`, `GET /evidence/{sha256}/tools`, `POST /cases/{case_id}/ai/extract`. Paths are without `/api`: `heimdall-api` (R21) nests the router inside its operator sign-in layer and security headers. The AI summary and suggestion routes are `heimdall-api`'s (docs/02 §5.1).

## How parity is proven

`scripts/rust_parity/jobs_fixtures.py` (run from `backend/` on Python 3.12 with the test Postgres and Redis; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes:

- `tests/fixtures/adapters.json`: 13 test adapters (manifest, input schema, config hash, queue), built again in `tests/common/mod.rs`. Six are scripted: their input's `script` is a list of context calls (progress, result, capture, entity, fail, crash, needs_human, request_cancel, tool_version).
- `tests/fixtures/pure.json`: `job_status` (420 cases), the retry rule (216), `input_loc`, `covers` (300), the canary state machine (36 sequences) and events as the stream writes them. `tests/parity.rs` reads it.
- `tests/fixtures/scenario.json`: the reference run twice, each in a scratch database with the same seed, masked as `heimdall-contract` masks the API recording. HTTP steps call the routes; `RUN` steps call `execute_run`, `recover_orphans`, `read_case` or read a job's rows, and their answer is the result plus every run event and audit row written since the step before and the enqueue calls made. `tests/scenario.rs` replays all 146 steps on `router()` and the runner, and every answer matches: job creation and every refusal, adapter overrides and metrics, runs that succeed, fail, retry (backoff and `retry_after`), crash, time out, hit a down egress route, are cancelled before, between and during runs, wait for a human and are resumed, reverse-image runs that queue a thumbnail run, orphan recovery, captures, extraction, pivots, case findings and the event stream.

`tests/tiles.rs` reads cached tiles through `TileService` as `ctx.map_tile` does. `tests/queue.rs` checks the claim itself on the test Postgres: order, one claim per run, `SKIP LOCKED`, retry delays and attempts, and the `NOTIFY`.

## Python behaviour ported as it is

These looked wrong and are kept, as a port card must:

- An adapter whose `adapter.toml` has no `[egress]` gets `default_route = "vpn"` (`EgressMeta`'s default), not `direct`.
- A run whose egress route is down fails `SourceUnavailable` ("egress route {label} down") and is therefore retried like any source outage, though nothing will have changed.
- The retry delay is `retry_after or backoff`: a `RateLimited` with `retry_after = 0` waits the backoff instead.
- A progress `pct` past 100 is written as 100 without a word; `covers` compares with Python's `==`, so `1`, `1.0` and `true` cover each other and a missing key covers `null`.

## Where it differs from the reference

- **Runs are claimed from Postgres** (ADR-0044, migration 0021). `enqueue` sets the run's `available_at` and `claim_attempt` and sends `NOTIFY heimdall_runs, '<queue>'`; a worker claims the oldest claimable run of its queues with `FOR UPDATE SKIP LOCKED` and pushes its `available_at` to infinity while it holds it. A queued run is claimable from its insert, so a crash between a job's commit and its enqueue no longer strands runs; that enqueue leaves alone a run a worker already holds for the same attempt (arq's job id `{run}:{attempt}` deduplicated it), so it can't hand the run to a second worker. `recover_orphans` leaves alone a queued run a worker claimed less than the grace (120 s) ago, as arq's job id deduplicated that enqueue, and takes back an older claim: a worker that died between its claim and the run's start holds the run until the next worker starts.
- Where the reference used no `ORDER BY` (`recover_orphans`' rows, the thumbnail run's URLs), the port orders by id. The recorded scenario agrees.
- A job's `created_at` comes from the database clock, as the reference's server default did, so its first event has the same time.
- A panic in an adapter fails the run `InternalError` with the panic's message (the reference wrote `"{type}: {message}"` of the exception). A failure underneath the adapter (the database, the blob store) is recorded as `InternalError` with `"{Kind}: {message}"` even when the adapter catches the `SourceUnavailable` it was handed.
- Published events and the event stream write their fields in the reference's order, but a payload's keys come out sorted.
- `ModelRefused`, `AiDisabled` and `SpendCapReached` have no `heimdall-core` class (R10's open question). The adapter sees them as `Blocked`, as `heimdall-ai` maps them; the run's stored `error_class` keeps the real name, so the UI and audit read what the reference wrote. Whether core gains the three classes is still the owner's call.
- `ctx.http`'s no-redirect client is the SDK client egress builds (`build_sdk_http_client`): egress has no no-redirect variant of the adapters' client, so requests that read redirects themselves lack the browser-like user agent (the gap R13 recorded).

## Added by card R19

`helper_queue`: the `ai` worker's questions to the local helper, whose connection ends in the API (AI-014). `RedisHelperDesk` seals a call under `HEIMDALL_SECRETS_KEY` and waits; `serve` in the API passes on `ask` and nothing else. Dropping the call stops the helper, because the worker's sign that it waits runs out.

`tile_queue`: the API's imagery tile requests to the default-queue worker, in place of arq's `fetch_tile` task (`RedisTileRequester` for `heimdall-api`, `next_request` and `answer` for `heimdall-worker`). The worker crate's README describes the protocol.

## Changes to `heimdall-adapter-sdk`

Two small additive changes the runner needed:

- `AdapterInput::dump` (default None) and `DynAdapter::dump_input`: the validated input as `model_dump(mode="json")`, which the run row stores. `RevImgInput` and `CaseInput` implement it; an input that doesn't (such as `demo_echo`'s) is stored as the request gave it.
- `RunContext::result_of(kind, value)` (default: `result_value`) and `result_kind::<R>()`: `emit_result` passes the result type's name, which the reference stored as the result's `kind`.
