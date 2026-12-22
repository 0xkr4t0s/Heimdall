# heimdall-geoint

Layer 3 of the Rust backend (card R14, [ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): geolocation investigations, clues, candidates and the trail, the solver pass every change triggers, confirming a location into the graph, the skills registry and its lint, and the operator's routes. Ported from `backend/heimdall/geoint/service.py`, `models.py`, `registry.py` and the non-agent routes of `api/routes/geoint.py`.

## API

- `service`: `create_investigation` (takes `NewInvestigation` and the default `Budget`), `get_investigation`, `list_investigations`, `update_investigation` (takes `InvestigationChanges`), `add_feedback`, `record_run`, `run_step`, `add_clues`, `decide_clue` (takes the edits as sent, in `ClueDecision` field order), `add_candidates`, `score_candidates`, `confirm_candidate` (takes `Confirmation`), `reject_candidate`, `resolve`, `candidate_space`, `list_steps`, `read_state`, `locked`, `add_step`. Each takes the caller's `&mut PgConnection` and audits in the caller's transaction. Rows come back as `heimdall-geoint-types` views (`ClueView`, `CandidateView`, `StepView`, `GeointState`); `Investigation::view()` gives the `InvestigationView`. `create_case_investigation` and `list_case_investigations` are for those of a goal or a text (AI-009, GEO-026), which `list_investigations` leaves out. Refusals are `GeointError::Refused { status, detail }` with the Python texts; what the reference lets raise is `GeointError::Internal` (a 500).
- `Writer { actor, run_id, job_id, ai_meta }`: the operator (`Writer::operator()`) or an adapter run. The run context's `ctx.geoint` calls (R18) are `record_run`, `run_step`, `add_clues`, `add_candidates`, `score_candidates` and `read_state` with the run's writer and case; they take the typed `ClueIn`, `CandidateIn`, `CandidateScore` and `Usage` of `heimdall-geoint-types`.
- `routes::router::<S>()` (needs `GeointRoutes: FromRef<S>`): `GET/POST /cases/{case_id}/geoint/investigations`, `GET/PATCH /geoint/investigations/{id}`, `.../steps`, `.../space`, `.../feedback`, `.../clues`, `.../candidates`, `POST /geoint/clues/{id}/decide`, `POST /geoint/candidates/{id}/confirm`, `.../confirm-with-bundle` and `.../reject`. `heimdall-api` (R21) nests it under `/api` inside its operator sign-in layer, security headers and fallbacks, with `GeointRoutes { db, store, default_budget: GeointRoutes::budget_of(&settings.geoint), agent }`. `routes::openapi()` is these routes' part of the frozen OpenAPI document.
- `AgentHook`: what the routes ask of the agent runtime (R20). Closing an investigation whose agent is not idle, and confirming a candidate, call `advance(investigation_id)` after the change is committed; closing then answers with the investigation read again. `NoAgent` does nothing. The agent's own routes (`run`, `next`, `pause`, `resume`, `cancel`, `outside-tools/allow|withdraw`, `tools`) are R20's.
- `input`: request bodies checked as pydantic checks `InvestigationIn`, `InvestigationPatch`, `FeedbackIn`, `ClueIn`, `ClueDecision`, `CandidateIn`, `CandidateConfirm`, `CandidateReject` and `SolverFacts`, every error with pydantic's `loc` and `msg` in pydantic's order. Values are then read with `heimdall-geoint-types`.
- `registry`: `load`, `lint_skill`, `SkillRegistry` (`catalogue`, `render_catalogue`, `select`, `render_skill`, `read_reference`, `resolve`), `read_lock`, `render_lock`, `check_lock`, `load_for_settings`. `pyval` holds the Python values the lint reasons about.

## The marks of a check (card V4b, new in Rust)

`check` keeps what the operator marked for each clue of a place (13 §11.3): `list_marks`, `save_mark`
(replaces the clue's row in `geoint.check_mark`) and `place_clues`, the clues a place is judged on.
Routes: `GET /api/geoint/candidates/{id}/marks` and `PUT .../marks/{clue_id}`, documented in
`data/openapi_added.json`. `save_mark` locks the investigation, so a mark can't change while a bundle
is made from it, and changes nothing else: no trail step, no solver pass, no `updated_at`.

## The verification bundle (card MG.8b, new in Rust)

`bundle::confirm_with_bundle(db, store, candidate_id, request)` confirms a candidate with what the
operator compared: subject crop, reference, side-by-side and trail, named by a manifest that the
`HdGeolocation` cites (13 §7.1, 05 §2 rule 9). `picture` decodes, crops and draws. The route is
`POST /api/geoint/candidates/{id}/confirm-with-bundle`; Python never had it, so it is documented in
`data/openapi_added.json` (`openapi_added()`), beside the ported part. `GeointRoutes` therefore
holds the blob store. To follow a bundle, start at the manifest: `type` is
`geolocation_verification`, and `parts[]` names every item by role and SHA-256. Version 2 added `marks[]`,
the operator's mark on every clue of the place; without one on each, the bundle is refused (409).
Version 1 has no `marks` and is otherwise the same.

## How parity is proven

`scripts/rust_parity/geoint_fixtures.py` (run from `backend/` on Python 3.12; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes:

- `tests/fixtures/scenario.json`: 206 exchanges of the Python routes and service over a scratch database with made-up seed rows (cases, evidence items of every kind, a merged video entity, a job and run), recorded twice on two fresh databases and masked as `heimdall-contract` masks the API recording. `CALL` exchanges are the run context's service calls as an `ai` run, `SQL` ones set the agent's state or read the rows left at the end (investigations, clues, candidates, steps, entities, statements, edges, audit), `ADVANCE` ones list the investigations the agent was asked to advance. `tests/scenario.rs` inserts the seed and replays every exchange with `heimdall-contract`'s comparison. The generator makes the reference's ids monotonic and waits for the next second before each confirm, so the two runs agree; the test waits the same way.
- `tests/fixtures/registry.json`: 240 skill packs (hand-written ones for every lint rule, and 120 random ones) with what the registry made of them: lint issues, skills, catalogue, selections, rendered text, reference reads, `resolve` and rendered locks, or the exception it raised. `--registry-fuzz N --seed S --out FILE` writes more; `GEOINT_REGISTRY_FIXTURE=FILE cargo test -p heimdall-geoint --test registry` runs on them (a 1,500-pack run passed).

`tests/contract.rs` replays the 51 geoint exchanges of the bundled API recording on the router inside the security headers, playing case creation, the image upload and the agent's outside-tool approval and withdrawal (R20's routes) by writing the rows they leave.

## Python behaviour ported as it is

- What the solver sees depends on the SQLAlchemy session: rows the call has just written or edited are seen as held (floats as sent, geometry not yet rounded to 7 decimals), everything else as stored (`REAL` read back as the double nearest the single, geometry from `ST_AsGeoJSON(geom, 7)`). So the same clues can score slightly differently in the pass that adds them and in a later one. `Live` carries what a call holds.
- `POST .../clues` (and `add_clues`) answers with the clue as held, not read back: `bbox` and `confidence` as sent (`0.2`), where every other answer and every read shows the stored `REAL` (`0.20000000298023224`). The other writes answer with the stored rows.
- `ai_meta` left out is stored as JSON `null`, not SQL `NULL` (the JSON column's default).
- `PATCH` with a `title` records it as a change (an audit row and a trail step) even when it is the same title; `mode` and `status` only when they differ.
- Rejecting a rejected candidate again is accepted: a new `decided_at`, audit row and trail step.
- A candidate of an investigation that is already confirmed can be confirmed too: a second `HdGeolocation`.
- `ClueDecision.bbox` has no order check of its own; an edit with `x0 > x1` passes the route and fails in the service's `ClueIn` merge, which the API answers with a plain 500.
- `confirmedAt` is written to the second.
- "the subject is video/mp4, not a image": the article in that message is not adjusted.
- The registry raises instead of reporting for a file that isn't UTF-8, a reference table whose clue-type or country list holds a list or a dict (`TypeError: unhashable type`), a malformed lock file (`JSONDecodeError`, `KeyError`, `AttributeError`) and a lock version that isn't three integers (`ValueError`); `load` returns a `LoadError` naming the exception. `date.fromisoformat` is CPython 3.12's C one, which also takes the basic form `20261218`.

## Where it differs from the reference

- Ids made in one call sort in the order made (a monotonic ULID generator). The reference's are random within a millisecond, so clues or candidates written together, which share `created_at`, list in a random order there.
- `score_candidates` answers with the candidates oldest first; the reference's `SELECT` had no `ORDER BY`.
- JSON objects in answers are written in the views' own key order, not in Postgres' `jsonb` order or the order a request sent them; the values are the same.
- Request bodies are read by `heimdall-http` (card R5): a number beyond 64 bits in a body is read as a float where Python keeps the integer, and `NaN`/`Infinity` literals are refused where Python reads them.
- The solver runs on a blocking thread (`spawn_blocking`), as Python ran it in `asyncio.to_thread`.
