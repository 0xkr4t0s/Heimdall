# heimdall-agent

Layer 5 of the Rust backend (card R20, [ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): the geolocation agent runtime ([13 §4, §6](../../docs/13-geolocation.md), GEO-011, GEO-014, [ADR-0033](../../docs/adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)). Ported from `backend/heimdall/jobs/agent.py`, `backend/heimdall/geoint/agent.py` and the agent routes of `api/routes/geoint.py`.

## API

- `AgentRuntime::new(db, redis, enqueuer, registry, settings)`: the runtime on a process's resources (the registry is handed over as a value; this crate doesn't depend on the adapter catalogue).
  - Operator: `start`, `next_round`, `pause`, `resume`, `cancel`, `allow_outside_tools`, `withdraw_outside_tools` (each returns the `InvestigationView`), `tools(id, case_id)`.
  - Round: `finish_round(RoundEnd)`.
  - Whoever sees a change: `advance(id)` (a 404 is not an error), `sweep()` (returns how many investigations it looked at; logs failures).
  - Refusals are `GeointError::Refused { status, detail }` with the Python texts.
- Hooks: `AgentRuntime` implements `heimdall_jobs::agent::AgentHook` (the runner's `Deps::agent`: `advance` when an investigation's job ends, a round's `ctx.geoint.tools` and `finish_round`) and `heimdall_geoint::AgentHook` (`GeointRoutes::agent`: closing or confirming stops the agent).
- `router::<S>()` (needs `AgentRoutes: FromRef<S>`): `POST /geoint/investigations/{id}/run`, `/next`, `/pause`, `/resume`, `/cancel`, `/outside-tools/allow`, `/outside-tools/withdraw`, and `GET .../tools`. `routes::openapi()` is these 8 paths' part of the frozen OpenAPI document.
- `rules`: `matches`, `is_tool`, `is_auto`, `unique_requests`, `cut`, `cut_result`, `py_dumps_jsonb` and the limits (`RESULTS_MAX`, `RESULT_CHARS`, `EVIDENCE_MAX`, `DETAIL_CHARS`).

- `session` (AI-012, card U1b, [ADR-0049](../../docs/adr/0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md), [13 §4.6](../../docs/13-geolocation.md)): an investigation as one stored conversation. An adapter reaches it through `ctx.session(id, &agent)`; the module docs say how a run goes. `AgentRuntime::{session, set_session_budget, end_session}` are the operator's routes `GET`, `PATCH` and `DELETE .../session` (`routes::openapi_added()`). `session::words::job_answer` is the only way a tool's output reaches the model, and `session::reader` turns what came from outside into quotes on the way (AI-013).
- `guard` (AI-013, card U2a, [ADR-0050](../../docs/adr/0050-text-from-outside-is-quoted-and-calls-are-checked.md), [06 §10](../../docs/06-security-opsec.md)): what a call would send of the case. `leaves` says whether an adapter's input goes out, `case::load` reads the private values, `private::Private::find` compares, `text` has the forms in which values are compared. `dispatch` holds a call with a match; `AgentRuntime::release_held` (`POST .../held/release`) lets it go.
- Case investigations (AI-009, GEO-026, card U1d, [ADR-0064](../../docs/adr/0064-a-case-investigation-runs-within-one-approved-plan.md), [13 §4.8](../../docs/13-geolocation.md)): an investigation with a goal. `AgentRuntime::{open_case_investigation, case_investigations, decide_plan}` are the routes `GET|POST /cases/{case_id}/investigations` and `POST .../plan/approve` and `/plan/send-back`. `runtime::plan` holds the plan and the operator's decision, `dispatch` refuses what the approved one doesn't name. `session::case` has the tools the session gets on top and what the model gives them, `session::run::case_tools` carries them out, and `session::quote` checks that evidence says what a finding claims. The adapter only opens the conversation.
- `testing::ScriptedAgent`: an `ai` adapter on a session, for tests here and in crates above.

### Wiring (cards R19 and R21)

The worker's line is in (`heimdall_worker::wiring::agent`, added when R19 and R20 were merged); the API's comes with R21:

- `heimdall-worker` (R19): build one `Arc<AgentRuntime>` from the worker's `db`, `redis`, `enqueuer`, `registry` and `settings`, pass it as `Deps::agent`, and on the `ai` worker call `sweep()` at start-up and once a minute (the reference's `on_startup` and cron).
- `heimdall-api` (R21): nest `heimdall_agent::router::<S>()` under `/api` beside `heimdall_geoint::router::<S>()`, inside the operator layer, with `AgentRoutes { runtime }`, and pass the same runtime as `GeointRoutes::agent`. Merge `routes::openapi()` into the document.

## How parity is proven

`scripts/rust_parity/agent_fixtures.py` (run from `backend/` on Python 3.12 with the test Postgres and Redis; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes:

- `tests/fixtures/adapters.json`: 8 test adapters, built again in `tests/common/mod.rs`. `ai_georound` (kind `ai`) runs the plan the scenario step gives it: `tools`, `finish` (with calls or `done`, its refusal logged), `fail`. The tools (`geo_suncalc`, `geo_overpass`, `web_search`, `revimg_test`, `media_crop`, `geo_tiles` that is off) are named as the tool list names them; `t_echo` is not a tool.
- `tests/fixtures/rules.json`: the rules on about 800 hand-picked and seeded cases. A `cut_result` case gives the payload as Postgres prints the `jsonb` it is stored in. `--rules-fuzz N --seed S --out FILE` writes more; `AGENT_RULES_FIXTURE=FILE cargo test -p heimdall-agent --test rules` runs on them (9,000 more matched).
- `tests/fixtures/scenario.json`: 148 steps, run twice on two scratch databases with the same seed and masked as `heimdall-contract` masks the API recording. HTTP steps call the agent routes and the investigation routes; `RUN` steps run a round or a tool call through `runner::execute_run` (which advances the investigation when its job ends), call `advance` or `sweep`, add to the AI ledger or change a row. Every step's answer includes what changed: trail steps, jobs and runs, run events, audit rows, the investigations' status, agent state and use, the runs made claimable and the cancel signals set. `tests/scenario.rs` replays every step and every answer matches.

`tests/contract.rs` replays the 69 geoint exchanges of the bundled API recording (the agent's own 18 included) on both routers with the real runtime, inside the security headers. The recording was made with the reference's real adapters: the 14 tools its recorded tool box offered are registered as stand-ins with the same names, titles and input schemas.

## Python behaviour ported as it is

These looked wrong or surprising and are kept, as a port card must:

- A tool on the auto list whose input makes it noisy (`noisy(input)`) is an outside tool for that call and waits for the approval, while the tool box offers it as `approval: "auto"`.
- Going on (`next`, `resume`) while calls are held sets the investigation's approval to `declined` for good: outside tools are no longer offered, and later outside calls are refused, until the operator allows them.
- `cancel` doesn't check that the investigation is open: it also stops the agent of a closed or confirmed one (the status is left as it is).
- A refused `run` or `next` writes its operator step and audit row before it is refused; the rollback leaves a gap in the step ids (R14 played this in its replay).
- The wait is not written again when only its detail changes (`_wait` compares the reason and the tools).
- A disabled tool whose state has no reason is refused as "`<tool>` is off (None)".
- An amount in `geoint.session_budget` bounds rounds too: it is checked before each. `unattended` (CORE-016) sets it for an investigation a rule starts, and needs a price for the model.
- Rounds are counted when queued and tool calls when staged, so a round that fails or a call that is cancelled still uses the budget.
- `finish_round` refuses `done` with calls before it removes repeated calls, and counts the 20-call limit after.

## Where it differs from the reference

- The jobs to cancel are locked one at a time in id order, then the runs of each in id order (the reference locked all jobs in one statement, then all runs). The order is the same, so the lock order of the module docs holds.
- A result payload whose integers don't fit in 64 bits reaches the next round with those integers as doubles (serde_json); whether it is cut is decided on the stored text, as the reference decides.
- Ids made in one call sort in the order made (the monotonic generators of `heimdall-jobs` and `heimdall-geoint`).
