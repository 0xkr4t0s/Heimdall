# 07 — API Conventions

Version 0.1 · 2026-10-03. The authoritative API contract is the OpenAPI document that FastAPI generates (`/api/openapi.json`). This doc defines the conventions every endpoint follows, plus the initial resource map. The frontend client in `frontend/src/api/` is **generated** from the OpenAPI document (`npm run gen:api`); never hand-write API calls. Generation uses `@hey-api/openapi-ts` (fetch client, SDK and TanStack Query helpers) from `heimdall openapi`, which prints the spec without a database. Each operation ID is the route function's name (`create_job` → `createJobMutation`), so renaming a route function is an API change. The one exception is the SSE stream (`GET /api/jobs/{job_id}/events`), which the UI reads with `EventSource`. CI fails when the committed client differs from a fresh `gen:api`. Routes that are new in Rust are not in the frozen `frontend/src/api/openapi.json`: the crate that has them keeps their part in its own `data/openapi.json`, `heimdall-api` serves it (`openapi::added`), and `frontend/openapi-ts.config.ts` adds it to the client.

## 1. Conventions

- Base path `/api`. JSON only (except uploads and file downloads). `snake_case` fields.
- IDs: ULID strings; entities use FtM-style `hd-…` IDs; evidence is addressed by `sha256`.
- Timestamps: RFC 3339 UTC (`2026-10-03T14:05:00Z`).
- Pagination: cursor-based. `?limit=50&cursor=<opaque>` → `{ "items": [...], "next_cursor": "..." | null }`.
- Filtering: explicit query params (`?schema=Person&source=inv_maigret`); no generic query language.
- Errors (RFC 9457 problem details):
  ```json
  { "type": "https://heimdall.local/errors/invalid-input", "title": "Invalid input",
    "status": 422, "detail": "frame_sha256 not found in case", "errors": [{"loc": ["frames", 0], "msg": "..."}] }
  ```
- Long-running work is **always** a job: the endpoint returns `202 Accepted` with `{ "job_id": ... }`, and progress comes over SSE.
- Auth: session cookie (see [06](06-security-opsec.md)). All endpoints except `/api/auth/*` and `/api/health` need it.
- Every state-changing endpoint writes an audit log entry.

## 2. Resource map (initial)

| Method & path | Purpose | Req |
|---------------|---------|-----|
| `POST /api/auth/login` · `POST /api/auth/logout` · `GET /api/auth/me` | Session auth with TOTP | NFR-002 |
| `GET /api/health` | Liveness and dependency status | NFR-006 |
| `GET/POST /api/cases` · `GET/PATCH/DELETE /api/cases/{case_id}` | Cases; `PATCH` also switches `noisy_actions` (06 §4) and `llm_policy` (`hosted`, `local_only`, `disabled`; also settable on `POST`) | CORE-001, AI-006 |
| `GET/POST /api/cases/{case_id}/notes` · `PATCH/DELETE /api/notes/{id}` | Notes | CORE-010 |
| `GET /api/adapters` | Registry: metadata, inputs/outputs, enabled, health, last canary result (`canary`, with `alert` after two failures in a row) | CORE-012 |
| `PATCH /api/adapters/{name}` | Enable/disable, egress override | CORE-012 |
| `POST /api/cases/{case_id}/jobs` | Create a job: `{recipe?, adapters, input, each?}`. With `each`, one run per adapter per item, each item's fields laid over `input` (e.g. frames × engines for a reverse search, MV-001); at most 100 runs a job | CORE-003 |
| `GET /api/cases/{case_id}/jobs` · `GET /api/jobs/{job_id}` | Job status with runs, each with its validated input. `investigation_id` is set on the round and tool jobs the geolocation agent runtime started (13 §4.2), null otherwise | CORE-003 |
| `POST /api/jobs/{job_id}/cancel` | Cancel | CORE-005 |
| `GET /api/jobs/{job_id}/events` | **SSE** stream of run events | CORE-003 |
| `GET /api/jobs/{job_id}/results?kind=` | Normalised run results | — |
| `POST /api/runs/{run_id}/resume` | Resume after human handoff | UI-003 |
| `POST /api/runs/{run_id}/handoff` | One-time live-view link (`ws_path`, valid 60 s, single use) for a browser run waiting for you | UI-003 |
| `WS /api/runs/{run_id}/live-view?token=` | VNC relay to the run's browser; needs the session cookie, a same-origin `Origin` and the token ([ADR-0013](adr/0013-live-view-through-the-api.md)). Not in OpenAPI. | UI-003 |
| `POST /api/cases/{case_id}/evidence` (multipart) | Upload | EVD-001 |
| `GET /api/cases/{case_id}/evidence` · `GET /api/evidence/{sha256}?case_id=` | List / metadata | EVD-002 |
| `GET /api/evidence/{sha256}/content` | Stream the blob (`Content-Disposition: attachment` unless image/video) | — |
| `POST /api/evidence/{sha256}/verify` | Integrity check | EVD-005 |
| `DELETE /api/evidence/{sha256}?case_id=&reason=` | Tombstone delete | EVD-007 |
| `GET /api/cases/{case_id}/near-duplicates?max_distance=6` | Images in the case whose pHash is within `max_distance` (0-16, default 6) of other live evidence in any case: per item `{sha256, total, matches[]}`, each match with its case, title and distance, closest first, at most 20 per item | MV-014 |
| `POST /api/cases/{case_id}/captures` | Page capture `{url, archive: bool}` → job (`page_capture` recipe, one `capture_page` run). `archive: true` needs the case's `noisy_actions` (else 409); internal hosts are refused (422) | EVD-003/004 |
| `GET /api/cases/{case_id}/entities?schema=&q=&limit=` · `GET /api/entities/{id}` | Entities (merged-away ones left out of the list); one entity with its live values by property and every statement with provenance (AI proposals marked). A merged entity names its root in `merged_into`; a root lists the statements of everything merged into it, each with its `entity_id` | GRAPH-002/004 |
| `POST /api/cases/{case_id}/entities` `{schema, properties}` · `PATCH /api/entities/{id}` `{add, retract}` | Operator statements (confidence 1.0); an entity whose strong identifier already exists in the case gets the statements added. `retract` takes statement ids | GRAPH-002 |
| `GET /api/cases/{case_id}/graph?root=&depth=&schema=&source=&since=&limit=` | Graph neighbourhood: nodes within `depth` (≤3) hops of `root` with their depth, the edges between them, `truncated`. Without `root`, the case's entities (interval schemata aside, they are edges) newest change first, at depth 0. `source` (repeatable: an adapter name, or `operator`/`ai`) and `since` keep entities with a live statement from those sources last seen at or after `since`, and only walk edges whose producing entity passes too; the root always stays | GRAPH-005 |
| `GET /api/cases/{case_id}/graph/facets` | What the graph filters can pick: entity counts by schema and by source, and the first and last `last_seen` | GRAPH-005 |
| `GET /api/entities/{id}/pivots` | Adapters that take this entity, or one of its values, as input (04 §4 `[pivot]`): per adapter and value the input kind, the value, the job `input` that runs it (`POST .../jobs` as is), whether the adapter is on (and why not) and whether the input is noisy | GRAPH-007 |
| `POST /api/entities/merge` `{keep, merge[]}` | Merge entities into `keep`; returns the kept entity. 422 when the schemata don't fit together (a Person and a Company) or the cases differ, 409 when they are already one | GRAPH-004 |
| `POST /api/entities/{id}/split` `{statement_ids}` | Move the chosen statements to a new entity (201); the originals are retracted and stay on record; at least one must stay | GRAPH-004 |
| `GET /api/entities/{id}/merges` · `POST /api/merges/{id}/undo` | Merge log of the entity and what was merged into it, newest first, undone ones included (`actor` is `system` for auto-merges); undo restores the merged entity and keeps the pair apart (409 when already undone) | GRAPH-004 |
| `GET /api/cases/{case_id}/cross-case-matches` · `GET /api/entities/{id}/cross-case-matches` | Entities of the case that are the same thing as an entity of another case (03 §3, §4), by caption, each with its `matches[]`: the other entity, its `case_id` and `case_title`, and the `reason` (`same strong identifier`, `same email`); for one entity (a merged one answers for its root), just the `items[]` of matches. At most 500 matches, best kept by caption, with `truncated` when more were left out. Computed on each call | GRAPH-006 |
| `GET /api/cases/{case_id}/merge-suggestions` · `POST /api/cases/{case_id}/merge-suggestions/{id}/accept|reject` | Open suggestions, best first, with both entities; accept merges them (the older is kept), reject keeps them apart (204; 409 once decided) | GRAPH-003 |
| `GET /api/ai/status` | Which LLM providers are configured: model, effort, route, whether a key is set and where from (`settings` or `environment`), the last 4 characters of a key entered in Settings (never its value), why a stored key can't be read, and whether `HEIMDALL_SECRETS_KEY` is set | AI-006, NFR-008 |
| `PUT /api/ai/anthropic-key` `{api_key}` · `DELETE /api/ai/anthropic-key` | Enter, replace or remove the Anthropic key in Settings: write-only, stored encrypted, wins over the environment's from the next AI run ([ADR-0028](adr/0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)). `PUT` returns the status; 409 without `HEIMDALL_SECRETS_KEY`. Audited without the value | NFR-008 |
| `GET /api/ai/usage` · `GET /api/cases/{case_id}/ai/usage` | AI use from the spend ledger against the caps: `day` (all cases since midnight UTC, `day_started_at`) and, for a case, `case` (all time), each with calls, input, output and image tokens, `hosted_tokens` (what the token caps count), `local_tokens`, `cost_usd`, and how many calls had no price or are still an estimate; the `limits` and where they come from (`settings` or `environment`); and `blocked`, why the next Claude API call would be refused, if it would be | AI-011 |
| `PUT /api/ai/spend-limits` `{case_tokens?, day_tokens?, case_usd?, day_usd?, prices}` · `DELETE /api/ai/spend-limits` | Save the caps (null = none) and the price table (`{model: {input, output}}`, US dollars per million tokens). Saved limits replace the environment's whole and apply from the next AI call. 422 for a dollar cap without a price for the hosted model. `DELETE` goes back to the environment's. Audited | AI-011 |
| `POST /api/cases/{case_id}/ai/extract` `{evidence_sha256 | note_id}` | Entity extraction → job (one `ai_extract` run, recipe `entity_extraction`). A note is first saved as text evidence, whose `evidence_sha256` is returned with the `job_id`. 409 when the case's `llm_policy` is `disabled` | AI-001 |
| `GET /api/cases/{case_id}/ai/proposals` · `POST /api/ai/proposals/{id}/accept|reject` | AI proposals, one per entity per extraction run (`id` = `<run_id>.<entity_id>`), newest first, each statement with `ai_meta` (model, prompt version, cited passage and its offsets). `accept` takes `{statement_ids?, edits?}`: the rest is rejected, an edited value is stated as the operator's with the same evidence, and linked entities from the same run come along; it returns the entity. `reject` returns `{rejected}` | AI-001/002 |
| `POST /api/cases/{case_id}/ai/summary` `{focus?}` · `GET /api/cases/{case_id}/ai/summary` | Case summary → job (one `ai_summary` run, recipe `case_summary`; 409 when the case's `llm_policy` is `disabled`). `GET` returns the newest (`latest`: sections of points and open questions, each with `citations` naming the statement, entity, evidence item or note behind it, plus model, prompt version and how much of the case was read) and `pending_job_id` while one runs | AI-002/003 |
| `POST /api/cases/{case_id}/ai/suggestions` `{focus?}` · `GET /api/cases/{case_id}/ai/suggestions` | Next-step suggestions → job (one `ai_suggest` run, recipe `pivot_suggestions`; 409 when AI is off). The model chooses among the case's pivots that are on and haven't run; `GET` returns the newest, each suggestion with its `adapter` and job `input` (`POST .../jobs` as is), why, citations, whether the adapter is on now and the job started from it since (`started_job_id`, `started_status`) | AI-002/004 |
| `GET /api/cases/{case_id}/timeline` | Every media item of the case with its time claims (`relation`, `trust`, `windows`, `used`, `conflicts_with`, evidence and run) and the `best` and `firm` estimates they leave ([03 §7](03-data-model.md#7-time-claims)), sorted by best estimate. Computed on each call. Rust only | MV-018 |
| `GET /api/fusion/{job_id}` | Fused reverse-search results: groups with score breakdowns (04 §5.5), the weights, and whether thumbnail runs are still pending. Each group's `entity_ids` are its pages already in the graph. Computed on each call | MV-004/005 |
| `POST /api/fusion/{job_id}/graph` `{key}` | "Add to graph": each page of the fused group becomes an `HdWebResult` with the engines' hits as provenance (03 §5); returns `{entities: [{id, caption, created}]}`, best page first. 404 for a key the search has no group for. Repeating it adds nothing new | MV-009, GRAPH-001 |
| `GET /api/thumbs?case_id=&url=` | Thumbnail proxy: the case's copy of a result thumbnail, fetched by `media_thumbs` through the egress route; 404 until fetched. The API makes no outbound request ([ADR-0021](adr/0021-result-thumbnails-fetched-by-an-adapter.md)) | 06 §5 |
| `POST /api/cases/{case_id}/geoint/investigations` `{subject_sha256, subject_kind?, title?, mode?, budget?}` · `GET /api/cases/{case_id}/geoint/investigations?subject_sha256=` | Open a geolocation investigation on a live image or video of the case (`subject_kind` from the item: a `media_keyframes` image is `frame`; an image may be opened as `frame`; 422 for anything else), with the budget defaults of `HEIMDALL_GEOINT__*`; list the case's, most recently changed first ([13](13-geolocation.md)) | GEO-010 |
| `GET /api/geoint/investigations/{id}?max_steps=` · `PATCH /api/geoint/investigations/{id}` `{title?, mode?, budget?, status?}` | The investigation with all its clues and candidates (candidates' `geom` as GeoJSON), its newest steps, `steps_total` and `solver` (the solver's latest pass, 13 §4.1; `null` before the first). `agent` is where the runtime is (13 §4.2): `round`, `phase` (`idle`, `round`, `tools`), `round_job_id`, `calls` (the round's unfinished tool calls, each `requested`, `held` or `running` with its `job_id`), `paused`, `done`, `wait` (`{reason, detail, tools, since}` while the investigation is `waiting`), `outside_tools` (`ask`, `allowed`, `declined`) and `outside_tools_allowed_at`. Rename, switch step/autopilot, change the budget, `closed` or reopen (`open`; it comes back `confirmed` if a candidate was). Other statuses are the agent's (422) | GEO-010/011 |
| `POST /api/geoint/investigations/{id}/run` · `.../next` · `.../pause` · `.../resume` · `.../cancel` | The agent runtime (13 §4.2, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)), each returning the investigation. `run`: start in the investigation's mode (autopilot runs rounds and tool calls until a shortlist, a budget limit or a question for the operator; step mode runs one round). `next`: exactly one more round, then wait. `pause`: start nothing new, jobs in flight finish. `resume`: carry on after a pause or a wait. `cancel`: cancel the round and tool jobs in flight (within 10 s) and drop calls not yet started; the investigation is `open` again. 409 when the action doesn't apply: already running, nothing to resume, a budget used up (raise it with PATCH first), AI off for the case, the agent adapter not installed or off, or the investigation `closed` or `confirmed` | GEO-011 |
| `POST /api/geoint/investigations/{id}/outside-tools/allow` · `.../outside-tools/withdraw` · `GET /api/geoint/investigations/{id}/tools` | The one approval per investigation for tools that leave a trace outside the machine (13 §6): `allow` starts the calls held for it and lets later ones run (409 when the case's noisy actions are off); `withdraw` cancels outside tool jobs in flight and makes the next outside call wait again (409 when not allowed). `tools`: what the agent is offered now (`tools[]` with `tool`, `title`, `approval` `auto`/`allowed`/`needed`, `input_schema`), `outside_tools`, and what is left of the budget | GEO-014 |
| `GET /api/geoint/investigations/{id}/steps?after_seq=&limit=` · `POST .../feedback` `{text}` | The trail, oldest first, after `after_seq`; a sentence for the next round, kept as an `operator` step | GEO-010/011 |
| `POST /api/geoint/investigations/{id}/clues` · `POST /api/geoint/clues/{id}/decide` `{status, type?, value?, summary?, bbox?, confidence?, constraints?}` | The operator's own clue (accepted as added); accept or reject a clue, correcting it first. Clue types and constraints are the closed lists of 13 §5.3/§5.4 (422 otherwise) | GEO-010/011 |
| `POST /api/geoint/investigations/{id}/candidates` `{geom, radius_m?, label?, supports?, contradicts?}` · `POST /api/geoint/candidates/{id}/confirm` `{evidence_sha256?, accuracy_m?, label?}` · `POST .../reject` `{reason?}` | The operator's own candidate (GeoJSON point or area); confirm writes an operator `HdGeolocation` of the subject's media entity citing `evidence_sha256` or the subject, returns the candidate with its `entity_id` and makes the investigation `confirmed` (409 when already confirmed); reject (409 for a confirmed one). A `closed` investigation refuses changes (409) | GEO-012 |
| `GET /api/geoint/investigations/{id}/space` | The solver's candidate space: `{solver, geometry}`, the pass summary (constraints with their roles, conflicts, the space's bbox, area and countries, ranking, eliminations) and what is left of the world as a GeoJSON `MultiPolygon` of at most 20,000 vertices (`null` while no constraint narrows it; empty `coordinates` when constraints conflict). Computed on each call from the stored clues, candidates and tool results. Adding or deciding a clue and adding or rejecting a candidate re-run the solver in the same request, so their responses and the next read already carry the new ranks, scores, `eliminated_by` and any new `solver` step | GEO-012 |
| `GET /api/map/config` | What the map can show: the local basemap (`url`, zooms, bounds, centre, the area fetched to street level, build, and the `glyphs` and `sprite` URLs when label fonts and sprites are present) or `null` before `heimdall map fetch-basemap`, the configured imagery sources (`tiles` URL template, zooms, attribution) and the attribution line | GEO-003 |
| `GET /api/map/basemap.pmtiles` | The basemap archive, with range requests (MapLibre reads it through the `pmtiles` protocol); 404 until fetched | GEO-003 |
| `GET /api/map/fonts/{fontstack}/{range}.pbf` · `GET /api/map/sprites/{flavor}[@2x].json\|png` | Label glyphs (first font of a comma-separated stack that has the range) and sprites, from the map directory | GEO-003 |
| `GET /api/map/tiles/{source}/{z}/{x}/{y}` | An imagery tile from the cache. On a miss the API asks the default worker's tile service and waits up to `map.tile_wait_s`: 200 with the image, 204 when the source has no tile there, 503 when the source failed, 504 when the worker didn't answer in time. The API makes no outbound request (13 §8, [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md)) | GEO-003 |
| `GET/POST /api/aois` · `GET/POST /api/watches` | AOIs and watches | GEO-001/002 |
| `GET /api/geo/tracks?kind=&id=&from=&to=` · `GET /api/geo/positions?bbox=&at=` | Track queries | GEO-003 |
| `GET /api/geo/imagery/search?aoi=&from=&to=&max_cloud=` | STAC search | GEO-004 |
| `GET/POST /api/monitors` · `GET /api/alerts` · `POST /api/alerts/{id}/seen` | Monitors and alerts | CORE-008/009 |
| `GET /api/search?q=&case_id=&kind=&limit=&cursor=` | Global search over notes, evidence text (OCR, transcripts, page text) and job results, best first. `q` takes web-search syntax (`"a phrase"`, `or`, `-word`); `kind` (repeatable) is `entity`, `note`, `evidence` or `result`. Each hit carries its case, a title and a snippet as plain and matched runs (`[{text, match}]`), never markup. Entities are found by their live statements (not retracted, no pending AI proposals, not merged away) and carry `entity_schema`; every word must be in one value of the entity (ADR-0019) | CORE-007 |
| `POST /api/cases/{case_id}/export` | Export → job → ZIP | CORE-011 |

## 3. Recipes

A recipe is a named, server-defined job template that wires several adapters and post-processing steps together. The UI should prefer recipes. Initial recipes:

| Recipe | Steps |
|--------|-------|
| `reverse_video_search` | `media_ingest` → `media_keyframes` → *(operator selects frames)* → `revimg_*` × frames → fusion |
| `reverse_image_search` | `revimg_*` → fusion |
| `media_inspect` | `media_metadata` → `media_c2pa` → `media_ocr` → (later) forensics |
| `domain_pivot` | `ti_dns`, `ti_rdap`, `ti_crtsh`, `ti_pdns_*`, then IP enrichment of resolved IPs |
| `username_sweep` | `inv_username` (Maigret + Sherlock) → avatar capture and phash |
| `company_lookup` | `inv_companies_house`, `inv_gleif`, `inv_opencorporates`?, `inv_opensanctions_match` |
| `page_capture` | `capture_page` (+ archive if enabled) |
| `geolocate_round` · `geolocate_tool` | Started only by the geolocation agent runtime (13 §4.2), never by the UI: one `geolocate_round` job per agent round (the agent adapter, input `{investigation_id, round}`) and one `geolocate_tool` job per tool call the round asked for. Both carry `investigation_id` |

Recipes with an operator step (like frame selection) pause in a `waiting_for_input` sub-state that's reported over SSE.

Until server-side recipes exist, the UI runs `reverse_video_search` and `reverse_image_search` as plain jobs tagged with the recipe name: a `media_keyframes` job (the operator picks and crops frames in its job view; crops are `media_crop` jobs), then one search job of every chosen frame on every engine that is on, through `each`. The job runner adds `media_thumbs` runs to that job as engines finish, and fusion (M1.9) reads it.

## 4. SSE event format

```
event: run_event
data: {"job_id":"...","run_id":"...","adapter":"revimg_yandex","type":"result","ts":"...","payload":{...}}
```
Types: `job_status`, `run_status`, `progress`, `result`, `evidence`, `entity`, `needs_human`, `log`, `waiting_for_input`, `geoint` (`{investigation_id, what: clues|candidates|scores|step|investigation|round, ids? | seq?}`: an `ai` run changed a geolocation investigation; `round`: it said how its round ends). Clients reconnect with `Last-Event-ID`, and the server replays events from `run_event`.

To follow a geolocation agent run: stream the events of `agent.round_job_id` while `agent.phase` is `round`, and of each running call's `job_id` while it is `tools`. Read the investigation again when one of those jobs ends, and again shortly after if it is still `running` with the same jobs: the runtime moves on just after the job's last event. The trail (`.../steps?after_seq=`) has every tool call, tool result and `runtime` step (why it waits or stopped).
