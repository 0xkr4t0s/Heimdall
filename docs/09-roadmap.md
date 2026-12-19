# 09 — Roadmap & Milestones

Version 0.2 · 2026-10-03, overhaul plan landed 2026-12-18 (P0, [ADR-0032](adr/0032-overhaul-plan-leads-challenge-deferred-prior.md)). From 2026-12-18 the backend is rewritten in Rust first ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): the port cards in [section R](#r--rust-backend-rewrite) come before every unbuilt backend card, and no new card is built in Python. Milestones run in order; each builds on the last. Inside a milestone, the **work packages (WPs)** are sized so one agent can complete each in one focused session. WPs without dependencies on each other can run in parallel (marked ∥).

A milestone is done when every **M** requirement assigned to it is `done` in [01-requirements.md](01-requirements.md) and its exit criteria pass.

---

## M0 — Foundation

Goal: a running, empty platform with cases, jobs, evidence and auth, so that every later feature is "just an adapter plus UI".

| WP | Work | Reqs | Depends |
|----|------|------|---------|
| M0.1 | Repo scaffold per [02 §5](02-architecture.md): uv project, Vite app with shadcn/ui and the theme tokens from [12 §3](12-ui-design.md#3-tokens), ruff/pyright/eslint, pre-commit, import-linter contract, CI workflow | NFR-011 | — |
| M0.2 | docker-compose (api, worker, browser-worker, collector stubs, postgres+timescale+postgis, redis, tor, optional VPN), `.env.example` | NFR-001 | M0.1 |
| M0.3 | Config, structlog with redaction, error types, ULIDs, egress helper, Redis token-bucket rate limiter | NFR-005/006/008/009 | M0.1 |
| M0.4 ∥ | DB models plus Alembic: `core`, `jobs`, `evidence`, audit-log hash chain and its trigger | CORE-006, EVD-002 | M0.2 |
| M0.5 ∥ | BlobStore plus capture pipeline (hash-before-rename, dedup), integrity job, tombstone delete | EVD-001/005/007 | M0.4 |
| M0.6 | Adapter base, registry, RunContext, arq workers, job orchestration, SSE events, cancellation, timeouts | CORE-003/004/005/012, NFR-003 | M0.3, M0.4 |
| M0.7 ∥ | Auth (Argon2id + TOTP, sessions, CSRF) | NFR-002 | M0.4 |
| M0.8 | Cases and notes API | CORE-001/002/010 | M0.4 |
| M0.9 | UI shell per [12-ui-design.md](12-ui-design.md): login, case list, case workspace tabs, evidence list, job panel (live SSE), adapter health page, settings, light/dark themes | UI-001/002/005 | M0.6–M0.8 |
| M0.10 | An example adapter `demo_echo` plus its tests, as the reference implementation for agents | — | M0.6 |

**Exit criteria:** `docker compose up` works on a clean machine; logging in, creating a case, uploading a file, and seeing it as evidence with a SHA-256 hash works; the `demo_echo` job streams progress to the UI; the integration and e2e smoke tests pass.

**Status (2026-10-04):** exit criteria pass (integration and e2e smoke tests green). Four M requirements stay `in-progress` because their remainder belongs to later WPs, each named in its status cell in [01](01-requirements.md): CORE-002/010 (M2.2), CORE-012 (M1.12), EVD-005 (M6). NFR-009 was finished by M1.4a.

## M1 — Flagship: multi-engine reverse video and image search

| WP | Work | Reqs | Depends |
|----|------|------|---------|
| M1.1 | `media_ingest` (upload/URL, yt-dlp download with metadata) | MV-008 | M0 |
| M1.2 ∥ | `media_keyframes` (ffmpeg scene score + interval in one pass, phash dedup, derived evidence; ADR-0015) | MV-002, EVD-008 | M1.1 |
| M1.3 ∥ | `media_metadata` (ExifTool/ffprobe, highlights GPS/device/software/dates, tool JSON as derived evidence) and `media_ocr` (Tesseract eng+rus+ara, text as derived evidence; search with M2.9) | MV-007, MV-016 | M1.1 |
| M1.4a | Browser runtime: `heimdall-browser` image (Playwright Chromium in Xvfb), `ctx.browser` built from the egress route (locale/timezone per route, no WebRTC leaks), leased persistent profiles with recycling, `heimdall profiles list/add/recycle`, `selectors.yaml` loading plus version lint, consent dismissal and challenge → `needs_human` → re-check, fixture-page tests | UI-003 (part), NFR-009 | M0 |
| M1.4b | Live view: VNC on the browser worker relayed by the API over an authenticated WebSocket with a one-time token, noVNC hand-off page from the job view on `needs_human`, profile warm-up as a `browser_warmup` job | UI-003 | M1.4a |
| M1.5 ∥ | `revimg_yandex` | MV-003 | M1.4a |
| M1.6 ∥ | `revimg_google_lens` | MV-003 | M1.4a |
| ~~M1.7~~ | ~~`revimg_bing`~~: dropped 2026-10-04 (owner decision; Bing's web UI no longer does reverse image search, see 11) | MV-003 | — |
| M1.8 | `revimg_tineye`: **parked** 2026-10-04 (owner decision). Cloudflare rejects automation-driven browsers even after a human solves its check, so the web UI isn't usable; revisit with TinEye's paid API or later | MV-003 | — |
| M1.9 | Fusion: normalisation, thumbnail phash (via thumbnail proxy), grouping, scoring plus a golden test set | MV-004/005 | M1.5 |
| M1.10 | `capture_page` (screenshot/HTML/WARC/headers/manifest; the WARC is written from the browser's own responses, MHTML through CDP as the fallback) and archive submission (Save Page Now, archive.today) behind the per-case noisy-actions toggle; `POST /api/cases/{id}/captures`; ADR-0017 | EVD-003/004 | M1.4a |
| M1.11 | UI: video workspace (frame strip, select/crop), engine toggles, live per-engine results, fused results with score breakdown, capture/add-to-graph actions | MV-001/006/009 | M1.2, M1.9 |
| M1.12 ∥ | Canaries for all M1 adapters plus `run_canaries.py` | 08 §5 | M1.5, M1.6 |

**Status (2026-10-10), M1.11:** the reverse search workspace landed: start page (case media, upload, paste, link), video workspace (video, keyframe grid, select, crop through the new `media_crop` adapter), engine switches, one frames × engines job (`each` on job create), live per-engine results with a console density, and "Capture page" per result once `capture_page` (M1.10) is installed. The fused results view with score breakdown and proxied thumbnails landed with M1.9. Still open: the archive option behind the case's noisy-actions switch (needs M1.10's API). "Add to graph" landed with M2.13.

**Status (2026-10-11), M1.9:** fusion landed. `heimdall.fusion.fuse` groups a search job's hits by canonical URL and merges groups whose thumbnails are within 6 pHash bits, then ranks them by the MV-005 score (weights in `HEIMDALL_FUSION__*`) with a breakdown per group; `GET /api/fusion/{job_id}` computes it on each call. Thumbnails are fetched by a new adapter, `media_thumbs`, which the job runner adds to the search job as each engine run succeeds; they are case evidence, and `GET /api/thumbs` serves those copies, so the API makes no outbound request (ADR-0021). The video workspace shows the fused groups by default (thumbnail, pages with the same picture, engines, frames, earliest date, score and its parts, "Capture page") with a "By engine" view of each engine's own results. Golden set: `tests/unit/fusion_golden.json`. Not yet measured: NFR-004's reverse search timing, which needs a live run over the engines' route.

**Status (2026-10-10), M1.12:** every M1 adapter has a canary. `scripts/run_canaries.py` runs them on the host, one pytest process per adapter, and records each outcome in `core.setting` through `heimdall canaries record`; the adapter health page shows the last result and turns an adapter to "Canary failing" after two failures in a row, when the script also prints an alert and exits 2. The media adapters have no external source, so their canaries run the installed tools on the committed fixtures. The live canaries themselves have not been run from the build sandbox (no route to the sources).

**Exit criteria:** a 2-minute test video → frames in ≤60 s → 3 frames × 3 engines → fused results (meets NFR-004); a CAPTCHA on any engine can be solved through handoff; a captured result page has all bundle files and passes integrity checks.

## M2 — Entity graph and AI

| WP | Work | Reqs |
|----|------|------|
| M2.1 | FtM model plus `Hd*` extension YAML, normalisation library and tests | GRAPH-001 |
| M2.2 | Statements store, `emit_entity`, edge view, neighbourhood queries | GRAPH-002 |
| M2.3 | Entity resolution: strong-ID auto-merge, merge suggestions, manual merge/split/undo | GRAPH-003/004 |
| M2.4 | Graph UI (Cytoscape): expand, filters, entity side panel with statements and provenance, pivots | GRAPH-005/007 |
| M2.5 | Cross-case matching | GRAPH-006 |
| M2.6 | LLM provider abstraction (Claude + Ollama), versioned prompts, per-case policy | AI-006 |
| M2.7 | Entity extraction with citations → proposals UI | AI-001/002 |
| M2.8 ∥ | Transcription: `media_transcribe` (faster-whisper `small` baked into the image, ffmpeg decode, VAD, optional translation to English, WebVTT as derived evidence; ADR-0018; search with M2.9) | AI-005 |
| M2.9 ∥ | Global search (Postgres FTS over notes, OCR, transcripts, entities) | CORE-007 |
| M2.10 | Case summary and pivot suggestions | AI-003/004 |
| M2.11 | AI eval corpus plus harness | AI-007 |
| M2.12 | Near-duplicate finder across evidence | MV-014 |
| M2.13 | Retrofit M1: fused results and page captures promote to `HdWebResult`/`HyperText` entities | GRAPH-001 |

**Status (2026-10-10), M2.1:** done. followthemoney 4.11 is pinned and loads with the `Hd*` schemata from `graph/schema/heimdall.yml` (`graph/model.py`); every 03 §3 normalisation rule is in `graph/normalize.py`; entity IDs and fingerprints are in `graph/identity.py`. FtM's `normality` needs PyICU, which builds from source, so CI and the image install `libicu-dev` (ADR-0005).

**Status (2026-10-11), M2.12:** done. `heimdall.evidence.neardup` compares each image in a case with all live evidence in every case as `bit_count(a # b)` in Postgres over the pHash stored at capture, with no new index or migration (a sequential scan is fine at one operator's volume). `GET /api/cases/{case_id}/near-duplicates` serves it, and the Evidence tab marks flagged items and lists their matches with a link to the other case.

**Status (2026-10-11), M2.9:** notes, evidence text and job results are searchable (ADR-0019). Migration `0005` adds generated tsvector columns with GIN indexes; evidence text is taken at capture (OCR output, WebVTT transcripts, visible text of HTML captures, text uploads), and `heimdall search reindex` indexes text evidence captured before. `GET /api/search` ranks one list across them with highlighted snippets, filterable by case and kind; the Search screen (`/search`) is on the rail and links each hit to its note, evidence item or job. Entities joined with M2.13.

**Status (2026-10-11), M2.2:** done. Migration `0006` adds `graph.entity`, `graph.statement` and `graph.edge`; `ctx.emit_entity` and the operator's entity API both write through `graph/service.py`, which cleans values with FtM's types, keeps one live statement per (entity, prop, value, origin, adapter, evidence) and rebuilds the entity's caption and edges in the same transaction. Edges are a table rather than a materialised view (ADR-0020). `graph/queries.py` has entity lists, value pivots across cases and depth-limited neighbourhoods, served by `GET /api/cases/{id}/graph`. Notes can hang off an entity (CORE-010). The graph endpoint's `source`/`since` filters came with M2.4 and entity resolution with M2.3; M1 adapters emit from M2.13.

**Status (2026-10-11), M2.13:** done for page captures and fused results ([ADR-0023](adr/0023-fused-results-enter-the-graph-with-engine-provenance.md)). `capture_page` 1.1.0 emits a `HyperText` for the captured document and the `HdWebResult` of the requested URL with that document as its `proof`, both citing the manifest. "Add to graph" on a fused group (`POST /api/fusion/{job_id}/graph`, `heimdall.jobs.promote`) writes one `HdWebResult` per page of the group, each hit a statement with its engine run and results-page capture as provenance and the thumbnail pHash citing the `media_thumbs` copy; the operator is the audit actor. A captured result lands on the same entity, since both key on the canonical URL. `GET /api/fusion` marks the groups already in the graph (`entity_ids`). Global search finds entities by their live statements (migration `0008`, `graph.statement.search_tsv`), which finishes CORE-007; entity hits link to the case's graph tab until M2.4 gives entities a page. Not in scope: the media adapters (frames, videos) don't emit yet.

**Status (2026-10-11), M2.7:** done. `ai_extract` (kind `ai`, queue `ai`, new `ai-worker` service) reads an evidence item's text (page captures, OCR, transcripts, uploads; notes are saved as text evidence first) in chunks, asks the case's model through `ctx.llm` with prompt `extract_entities.v1`, keeps only values whose quote is in the text and states them, and emits them as proposals with model, prompt version and cited passage in `graph.statement.ai_meta` (migration `0009`, [ADR-0024](adr/0024-ai-adapters-reach-the-llm-through-the-run-context.md)). The Proposals tab lists them per entity with each quote; the operator accepts, unticks, edits or rejects, and accepted entities then go through entity resolution (M2.3); Evidence (text items) and Notes have Extract entities. Still open: AI-002 for summaries (M2.10); precision and recall are measured by the eval (M2.11).

**Status (2026-10-12), M2.5:** done. `heimdall.graph.crosscase` finds an entity's matches in other cases with entity resolution's strong rules (same fingerprint, or same email for people and organisations), computed on each read over the indexed `fingerprint` and `value_norm`, with no migration; the cases stay apart. `GET /api/cases/{id}/cross-case-matches` and `GET /api/entities/{id}/cross-case-matches` serve it. The case overview shows an `alert` listing the entities also in other cases, each linking to its own network and to the matching entity's network in the other case (`?root=`), and the graph view's entity panel lists "In other cases" with the same links.

**Status (2026-10-11), M2.4:** done. The Graph tab (`/cases/:id/graph`) draws the case on Cytoscape.js with node and edge colours read from the theme tokens at runtime, next to a keyboard-reachable list of the same entities. It starts from the whole case (newest 300 entities) or one entity's network (`?root=`, two hops); double-click or "Expand neighbours" adds an entity's neighbourhood. Type, source and time filters use the new `source`/`since` parameters and `GET /api/cases/{id}/graph/facets`. The entity panel shows values, every statement with its source, confidence, last seen and evidence link (AI proposals marked), and the pivots from `GET /api/entities/{id}/pivots`, each started as a plain job with Run. Adapters declare pivots in a `[pivot]` table in adapter.toml (04 §4); the eight media, capture and reverse-search adapters do. The panel also carries M2.3's `EntityResolution` (merge history with undo, merge with another entity, split).

**Status (2026-10-11), M2.3:** done ([ADR-0022](adr/0022-merges-keep-statements-in-place.md)). `heimdall.graph.resolution` runs with every write: the same strong identifier (or, for people and organisations, the same email) merges automatically, and weaker matches (same name + birth date, phone, name + address or country) become suggestions. Merges keep statements in place under `merged_into`, so undo is exact; split moves chosen statements to a new entity; rejected suggestions, undone merges and splits keep the pair apart. Migration `0007` adds `graph.merge_suggestion`, `graph.merge_log` and `entity.base_schema`. The case overview lists open suggestions with Merge and Keep apart; `EntityResolution` (`frontend/src/features/entities/`) has the merge history with undo, merge-with and split in the graph view's entity side panel (M2.4). Same-avatar suggestions come with INV-003.

**Status (2026-10-12), M2.10:** done ([ADR-0026](adr/0026-case-summaries-and-suggestions-read-the-case-through-the-run-context.md)). Two `ai` adapters read the whole case through the new `ctx.read_case` (live statements and notes, AI proposals left out; for suggestions, the case's pivots that are on and haven't run). `adapters.case_kit` writes it as a numbered case file (entities `E`, facts `F`, notes `N`, runs on offer `P`) and maps the model's references back to statements, evidence and notes. `ai_summary` (prompt `case_summary.v1`) keeps only points that cite a fact of the case, plus open questions; `ai_suggest` (prompt `suggest_pivots.v1`) only keeps runs on offer, each with the job input that starts it, and doesn't call the model when nothing is left to run. Both are run results (no migration), served newest first by `GET /api/cases/{id}/ai/summary` and `/ai/suggestions`. The case overview has a Summary card and a Suggested next steps card, each with an optional focus, the AI draft badge and citation links to the entity in the graph or the notes; each suggestion has Run, or a link to the job started from it, and noisy ones carry a fixed badge and a confirmation. On a local model the case file shrinks to its context (`HEIMDALL_AI__OLLAMA_NUM_CTX`, now always sent to Ollama). This finishes AI-002.

**Status (2026-10-12), M2.11:** done for the corpus and harness. `backend/tests/ai_eval/corpus/` holds 30 fictional documents and `expected.jsonl`; `heimdall.ai_eval` sends each one to the model as `ai_extract` would, scores entity and relation precision and recall per schema and citation validity, and checks the gate in 08 §6 (`heimdall ai-eval`, `scripts/ai_eval.py`). No baseline is stored yet: the first run against the real model with `--update-baseline` stores it, and from then on a prompt or model change has to hold it.

**Exit criteria:** a username or domain found in a captured page can be extracted (AI), accepted, and pivoted on from the graph; merge and undo work; the AI eval meets its thresholds.

## R — Rust backend rewrite

Decided by the owner on 2026-12-18 ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): the backend is rewritten in Rust, bottom-up, and switched once. The Python backend is frozen as the reference from card R0 and is deleted at gate G3. The crates, their layers and the workspace rules are in [02 §5.1](02-architecture.md); how a port card is tested is in [08 §8](08-test-plan.md).

One row is one crate, one thread and one pull request. **Model** follows the rule of the MG table: Fable 5.2 high for foundations, Fable 5.2 medium by default, Opus 5.5 medium for mechanical ports with a working reference and fixtures; an Opus medium card that fails review reruns on Fable medium.

**Gates.** Each is a check, not a date.
- **G1, Rust runs end to end:** on a fresh database the Rust binary serves the app, the operator signs in, opens a case and runs `demo_echo` with live events. Needs 21 cards: R0–R6, R8–R15, R18, R19, R21, R22, R27, A1.
- **G2, the geolocation path runs in Rust:** media is ingested and cropped, the map and tiles work, the offline and OpenStreetMap tools run, and the agent runtime starts rounds. Adds 10 cards: R17, R20, A5, A7, A10, A12–A16. MG.7b starts here.
- **G3, the switch:** the recorded API exchanges replay cleanly against the Rust API on every route, every adapter passes its fixtures, and the frontend's end-to-end tests pass against Rust. Card R26 then moves the deployment to the Rust image and deletes `backend/`, arq, Alembic and the Python CI job. Waves W2 and W3 start after G3.

**Rules for port cards.** Port the behaviour as it is and list in the PR what looked wrong; write the parity fixtures from the Python code first (`scripts/rust_parity/`); touch only your crate, your one wiring line ([02 §5.1](02-architecture.md) rule 4), its row here, its tests in 08 and the doc sections the Notes column names; Python takes no change except a fix the API recording (R7) needs. Live canaries of ported adapters go on the operator's list, since CI can't reach real sources.

### Platform crates

| WP | Crate or work | Depends | Model | Notes and reserved numbers |
|----|---------------|---------|-------|----------------------------|
| R0 | Workspace and `heimdall-core` | — | Fable 5.2 high | Shared dependency set and lints, `rust.yml`, `xtask check-layers`, CLAUDE.md, docs 02, 08 and this section. ADR-0043. **Done** |
| R1 ∥ | `heimdall-store` | R0 | Fable 5.2 high | One baseline migration equal to Alembic's head (`migrations/0012_baseline.sql`), `adopt` for a Python-built database (the `heimdall db` commands come with R22), the audit hash chain, the test database kit later crates use; doc 03. [ADR-0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md). **Done** |
| R2 ∥ | `heimdall-egress` | R0 | Fable 5.2 medium | Fails closed when the route is down; the Redis token bucket. **Done** |
| R3 ∥ | `heimdall-ftm` | R0 | Fable 5.2 high | Parity fixtures from the `followthemoney` version in `backend/uv.lock`. Native port, no Python helper; the crate's README lists where it differs from the reference. **Done** |
| R4 ∥ | `heimdall-imaging` | R0 | Opus 5.5 medium | Hash parity against hashes the Python code computed. **Done** |
| R5 ∥ | `heimdall-http` | R0 | Fable 5.2 medium | Parameters checked with FastAPI's and pydantic's errors, the session and CSRF guard, fallbacks, cursors; doc 08. **Done** |
| R6 ∥ | `heimdall-geoint-types` | R0 | Opus 5.5 medium | Lax pydantic parsing and Python's datetime kept; parity fixtures from `geoint_types_fixtures.py`. **Done** |
| R7 ∥ | `heimdall-contract` | R0 | Fable 5.2 medium | Records every route of the Python API, ids and timestamps masked, and replays the recording against any base URL. **Done**: 348 exchanges over the 91 routes; the 15 routes whose success needs an LLM, a browser, a search run or map files are recorded with the answers they give without one, and their success is tested by the crate that ports them ([08 §8](08-test-plan.md)) |
| R8 | `heimdall-evidence` | R1, R5 | Fable 5.2 medium | Blob store, capture, integrity checks, tombstone delete, near-duplicates, searchable text and the five evidence routes, with Starlette's `FileResponse` (ranges, `If-Range`) and its multipart reading ported; parity fixtures from `evidence_fixtures.py`. **Done** |
| R9 | `heimdall-graph` | R1, R3, R5 | Fable 5.2 high | Entity ids and resolution must match Python exactly. **Done**: the graph library and 18 routes; 59 scenarios and the 77 recorded exchanges of these routes match Python. `GET /entities/{id}/pivots` needs the adapter registry and comes with R18 |
| R10 | `heimdall-ai` | R1, R2, R4 | Fable 5.2 medium | Includes the spend ledger and caps (AI-011). **Done**: providers, prompts, policy, guard, ledger and the 7 AI settings routes; 99 provider calls, the prompt, guard, ledger and schema fixtures and the 17 recorded AI exchanges match Python. The Messages API is written by hand (no `anthropic` crate). Extraction, summary and suggestion routes and `ctx.llm` come with R18 |
| R11 | `heimdall-auth` | R1, R5 | Fable 5.2 medium | Reads today's password hashes, TOTP secrets and sessions. **Done**: Argon2 hashes read as libargon2 reads them (RustCrypto computes), pyotp's codes, sessions, the failed sign-in counter and the three auth routes, proven on Python-written fixtures and the recorded auth exchanges; parity fixtures from `auth_fixtures.py` |
| R12 | `heimdall-solver` | R6 | Fable 5.2 medium | The solver golden file is the gate; GEOS pinned to the 3.14.1 that shapely bundles, built statically (needs cmake and a C++ compiler); parity fixtures from `solver_fixtures.py`. **Done** |
| R13 | `heimdall-adapter-sdk` | R2, R3, R4, R6 | Fable 5.2 high | Rewrites doc 04 for the Rust trait. **Done**: the trait, run context, registry, kits (tool, browser, OSM, reverse-image, case) and test kit; `selectors.yaml` read as PyYAML reads it and saved pages parsed as selectolax parses them, proven on Python-written fixtures; the Playwright page driver and `fixture_browser` are R25's |
| R14 | `heimdall-geoint` | R8, R9, R12 | Fable 5.2 medium | **Done**: investigations, clues, candidates, the trail, solver passes, confirming into the graph, the skills registry and lint, and the operator routes (10 paths); a 206-exchange route and run-context scenario recorded from Python, 240 skill packs and the 51 geoint exchanges of the API recording match. The agent routes call R20 through `AgentHook` and are added by R20 |
| R15 | `heimdall-cases` | R1, R5 | Opus 5.5 medium | Cases, notes, global search and their routes; parity fixtures from `cases_fixtures.py` (a route scenario recorded twice from the Python routes and masked like the API recording). **Done** |
| R16 | `heimdall-fusion` | R4, R9 | Opus 5.5 medium | The fusion golden file is the gate. **Done**: hit reading, fusion, add to graph, the thumbnail lookup and the 3 routes; the golden set, 85 more fusion cases, 1,058 stored hits and 43 database scenarios match Python, and the 7 recorded fusion exchanges replay. Queuing thumbnail runs (`add_thumbs_run`) stays with R18 |
| R17 | `heimdall-maps` | R2, R5 | Fable 5.2 medium | **Done**: PMTiles format, basemap extract and fetch, the imagery tile service and cache, the 5 map routes; also uses `heimdall-evidence` for `FileResponse`. Archives byte for byte, 59 extracts, 8 fetches and 84 route requests match Python, and the 7 recorded map exchanges replay |
| R18 | `heimdall-jobs` | R8, R9, R10, R13, R14 | Fable 5.2 high | Runs claimed from Postgres; arq is not ported. [ADR-0044](adr/0044-runs-claimed-from-postgres.md) (supersedes ADR-0006), migration 0021. **Done**: service, claim, runner, run context, thumbnail runs, pivots, case findings, canaries and 11 routes (jobs, captures, events, adapters, pivots, extraction); the pure functions and a 146-step route and runner scenario match Python. `ctx.map_tile` uses R17's `TileService`; hooks left for R20 (agent) and R25 (browser runtime); `heimdall-api` mounts `router()` and the worker passes the tile service |
| R19 | `heimdall-worker` | R18, R27, A1 | Fable 5.2 medium | Gate G1. Takes its adapters from the catalogue. **Done**: the worker of one queue (claim on `NOTIFY` and poll, `max_jobs`, job timeout, orphan recovery at start, stop on a signal), the default queue's tile requests (requester and protocol added to `heimdall-jobs` as `tile_queue`) and weekly integrity check, the ai queue's agent sweep, arq's cron schedule and health line, and the collector's heartbeat; the queue table and 1,085 cron ticks match Python (`worker_fixtures.py`). R20 and R25 change one line each in `wiring` |
| R20 | `heimdall-agent` | R18 | Fable 5.2 high | Unblocks MG.7b. Exports its control routes and its post-run hook; one wiring line each in `heimdall-api` and `heimdall-worker`. **Done**: rounds and tool calls as jobs, autopilot and step mode, the outside-tool gate, the three budgets with the AI ledger, `advance`, `sweep` and the 8 control routes; the rules, a 148-step route and runner scenario recorded from Python and the 69 geoint exchanges of the API recording (the agent's own 18 included) match. The runtime implements the hooks of `heimdall-jobs` and `heimdall-geoint`; its line in the worker's `wiring` is in; R21 adds the API's line, as that crate doesn't exist yet |
| R21 | `heimdall-api` | R5, R7, R11 | Fable 5.2 high | Serves the SPA, mounts every router on `main` (later domain cards add their own line), merges the OpenAPI document. Holds the AI summary and suggestion routes once R18, R27, A20 and A21 are in. **Done** (except those two routes): the ten domain routers (the agent's included), health, the SPA, FastAPI's own pages and Starlette's routing (decoded paths, no empty parameters, the catch-all, HEAD, the slash redirect); 1,895 routing and 70 SPA requests match the Python application, the merged document is the frozen one minus the routes still to come, and 320 of the 348 recorded exchanges replay over TCP, the other 28 listed with the card each waits for (R25, A19, A20, A21, A23, the adapter list). A tile miss is asked of the R19 worker through Redis (`tile_queue`) |
| R22 | `heimdall-cli` | R19, R21 | Opus 5.5 medium | **Done**: the `heimdall` binary with Python's commands, options and output (`api`, `worker`, `collector`, `migrate`, account, `verify`, `search reindex`, `secrets-key`, `ai-check`, `openapi`, `adapters`, `canaries record`, `geoint skills`, `map`, `selectors-lock`) plus `db migrate`/`adopt`/`status`; 44 invocations recorded from the Python command line on a scratch database (`cli_fixtures.py`) match. `ai-eval` answers that R23 brings it and adds its subcommand; R25 added `profiles list/add/recycle` |
| R23 | `heimdall-ai-eval` | R10, R27, A19 | Opus 5.5 medium | Reads `ai_extract` through the catalogue |
| R24 | `tools/py` | R13 | Opus 5.5 medium | Tools image, the transcription CLI. **Done**: one hash-locked environment each for yt-dlp, Maigret, Sherlock and the transcription CLI, on the versions the Python backend runs (checked until G3); `heimdall-transcribe` prints, exits and drives faster-whisper as `engine.py` did on 26 cases (`transcribe_fixtures.py`); `deploy/images/tools.Dockerfile` is the base the Rust image (R26) builds on |
| R25 | `heimdall-browser` | R13 | Fable 5.2 medium | [ADR-0046](adr/0046-browser-runtime-playwright-rs.md): the spike ran in the cloud (headless and headed in Xvfb) and chose `playwright-rs`. **Done**: profile store, leases and recycle policy, one driver and Chromium per run on the route's options, the SDK's `BrowserPage` over Playwright, the live-view address and tokens, the live-view routes (hand-off and WebSocket relay, mounted by `heimdall-api`; the two R25 exchanges of the recording now replay), the browser test kit, and the browser worker's runtime (its line in `heimdall-worker`'s wiring). `heimdall profiles list/add/recycle` in `heimdall-cli`. Left: real sites and VNC on the owner's machine (adapter canaries) |
| R26 | Remove Python | all R and A cards | Fable 5.2 medium | Gate G3; doc 10 |
| R27 | `heimdall-adapters` | R13 | Opus 5.5 medium | The adapter catalogue ([02 §5.1](02-architecture.md)): `registry()` and one re-export per adapter. Starts empty; each adapter card adds its line (its dependency and one `catalogue!` line in `src/lib.rs`). Added on 2026-12-18 after the review of R0. **Done**: empty list, `registry()`, parity fixtures from `adapters_fixtures.py` that check each adapter it gains against the reference |

### Adapter crates

Each adapter is its own crate (`adapters/heimdall-adapter-<area>-<source>`) and its own thread, and adds one line to the catalogue `heimdall-adapters`. All start after G1 unless the row says otherwise.

| WP | Adapter | Model | Notes |
|----|---------|-------|-------|
| A1 | `demo_echo` | Fable 5.2 medium | Starts after R13 and R27. The reference every later adapter card copies. **Done**: in the catalogue; inputs, runs and the JSON schema match Python on fixtures from `demo_echo_fixtures.py` |
| A2 | `ti_dns` | Opus 5.5 medium | **Done**: in the catalogue; DNS messages read and printed as dnspython reads and prints them, inputs, answers and runs match Python on fixtures from `ti_dns_fixtures.py` |
| A3 | `ti_rdap` | Opus 5.5 medium | **Done**: in the catalogue; inputs, `json.loads` of answers, bootstrap files, records and runs (redirects, errors, cache) match Python on fixtures from `ti_rdap_fixtures.py` |
| A4 | `ti_crtsh` | Opus 5.5 medium | **Done**: in the catalogue; inputs, crt.sh answers read as `json.loads` and pydantic read them (error texts included), certificate downloads and 127 runs behind a mock crt.sh match Python on fixtures from `ti_crtsh_fixtures.py` |
| A5 | `media_crop` | Opus 5.5 medium | **Done**: in the catalogue; images opened as Pillow opens them (limits, first frame, orientation, mode, transparency, ICC profile); inputs, 940 crops over 119 images in nine formats and the runs match Python on fixtures from `media_crop_fixtures.py`, except a palette TIFF (crate README) |
| A6 | `media_thumbs` | Opus 5.5 medium | **Done**: in the catalogue; inputs, Pillow's verdict on 85 thumbnails and 133 runs against a made-up CDN match Python (`media_thumbs_fixtures.py`) |
| A7 | `media_metadata` | Opus 5.5 medium | **Done**: in the catalogue; ExifTool and ffprobe run through the SDK's tool kit, their JSON read and kept as Python's `json` reads and writes it; inputs, highlights, evidence bytes and runs match Python on fixtures from `media_metadata_fixtures.py` |
| A8 | `media_ocr` | Opus 5.5 medium | **Done**: in the catalogue; inputs, TSV parsing, image preparation (Pillow's modes, EXIF orientation, Lanczos enlarging) and runs on a fake Tesseract match Python on fixtures from `media_ocr_fixtures.py`; the Python tests pass on real Tesseract |
| A9 | `media_keyframes` | Opus 5.5 medium | **Done**: in the catalogue; frame log, progress lines, ffmpeg arguments, de-duplication, inputs and 118 runs against a fake ffmpeg replaying recorded frames match Python on fixtures from `media_keyframes_fixtures.py`; the Python tests run on real ffmpeg |
| A10 | `media_ingest` | Opus 5.5 medium | **Done**: in the catalogue; yt-dlp through the tool kit, info JSON read and written as `json.loads`/`canonical_json` do, the direct-image fallback; inputs, parsing and whole runs against a scripted yt-dlp and web match Python on fixtures from `media_ingest_fixtures.py` |
| A11 | `media_transcribe` | Opus 5.5 medium | After R24. **Done**: in the catalogue; ffprobe, ffmpeg and `heimdall-transcribe` (R24) through the tool kit, engine lines read as `json.loads`, `str()` and `float()` read them; inputs, the pure functions and 157 runs against a fake ffprobe, ffmpeg and engine match Python on fixtures from `media_transcribe_fixtures.py`; the Python tests run on real ffmpeg |
| A12 | `geo_tiles` | Opus 5.5 medium | After R17. **Done**: `geo_tiles` in the catalogue; tiles opened and converted as Pillow does, Lanczos resize and Pillow's PNG row filters ported; inputs and 76 runs match Python on fixtures from `geo_tiles_fixtures.py` except the compressed bytes (crate README) |
| A13 | `geo_overpass` | Opus 5.5 medium | **Done**: in the catalogue; the Overpass QL, the area on the sphere (bit for bit), inputs (pydantic's verdicts on the constraint, box and polygon), answers read as `json.loads` and `parse_answer` read them, and whole runs through the SDK's `osm_kit` against a scripted Overpass match Python on fixtures from `geo_overpass_fixtures.py` |
| A14 | `geo_nominatim` | Opus 5.5 medium | **Done**: in the catalogue; inputs, forward and reverse request URLs, places read as `json.loads`, `float()`, `isinstance` and `str()` read them, refusal texts, and runs (one answer cache over several runs, typed HTTP errors, cancelling) match Python on fixtures from `geo_nominatim_fixtures.py` |
| A15 | `geo_suncalc` | Opus 5.5 medium | **Done**: in the catalogue; NOAA's solar algorithm ported operation for operation, so positions, subsolar points, solar noons, inputs (speedate's datetime texts), results and runs in the three modes match Python bit for bit on fixtures from `geo_suncalc_fixtures.py` |
| A16 | `geo_terrain` | Fable 5.2 medium | Skyline maths. **Done**: in the catalogue; inputs, the geometry (to the last bit, on glibc's maths), Pillow's reading of tiles and 33 runs over synthetic tiles match Python on fixtures from `geo_terrain_fixtures.py`, the rendered views pixel for pixel (Pillow's line and text drawing ported) |
| A17 | `inv_username` | Opus 5.5 medium | |
| A18 | `demo_geolocate` | Opus 5.5 medium | **Done**: in the catalogue; the `script` config read as `json.loads` and pydantic read it (`ValidationError` texts for the round's own fields and tool calls), placeholders filled; inputs, scripts and rounds on the test kit (trail steps, clues, candidates, tokens, tool calls, cancellation) match Python on fixtures from `demo_geolocate_fixtures.py` |
| A19 | `ai_extract` | Fable 5.2 medium | The AI eval is the gate |
| A20 | `ai_summary` | Opus 5.5 medium | |
| A21 | `ai_suggest` | Opus 5.5 medium | **Done**: in the catalogue; the case read with its pivots, the case file from the SDK's `case_kit`, the model's choices kept only when they name a run on offer, with their job input and citations; the output schema and 247 runs (findings, replies, configs, model limits, focus, cancel) match Python on fixtures from `ai_suggest_fixtures.py`. `heimdall-api`'s suggestion routes stay with R21 |
| A22 | `browser_warmup` | Opus 5.5 medium | After R25 |
| A23 | `capture_page` | Fable 5.2 medium | After R25. WARC written from browser responses |
| A24–A27 | `revimg_yandex`, `revimg_google_lens`, `geo_streetview`, `web_search` | Opus 5.5 medium | After R25 |

### Where the unbuilt cards land

The cards of the tables below keep their IDs, requirements, models and reserved numbers. They are written in Rust, in the crate named here, and start no earlier than the gate or card named here. Cards that share a crate run one after another, never in parallel. The reserved migration numbers 0013–0020 become sqlx file numbers.

| WP | Lands in | Starts after |
|----|----------|--------------|
| H1 | fixtures | the owner's approval |
| MG.14, MG.11b | the operator's private skills repository | now |
| MG.5c | a new adapter crate | G1 |
| MG.7b | a new adapter crate (`ai_geolocate`) | G2 |
| MG.8b | frontend, plus `heimdall-geoint` | MG.7b |
| MG.7c | `heimdall-agent` | MG.7b, A13, A27 |
| MG.9 | `heimdall-agent` | MG.7b, MG.8b |
| MG.11a | `heimdall-ai-eval` | MG.7b, R23 |
| MG.12a | a new adapter crate | MG.7b, MG.8b, MG.5c, A26 |
| W1.1, W1.2 | a new crate, `heimdall-report` | MG.8b; W1.2 after W1.1 |
| W1.3 | a new adapter crate | MG.7b, A15 |
| W1.4, W1.12 | a new crate, `heimdall-timeline` | G1; W1.12 after W1.4 |
| W1.5, W1.6, W1.7, W1.8, W1.11 | a new adapter crate each | G1 |
| W1.9 | a new adapter crate | W1.8 |
| W1.10 | `heimdall-agent` | MG.7c |
| W2.1 | docs | MG done |
| W2.2 | a new crate, `heimdall-investigate` | G3, W2.1, W2.4 |
| W2.3 | frontend | W2.2 |
| W2.4 | a new crate, `heimdall-recipes` | G3 |
| W2.6 | a new crate, `heimdall-mcp` | W2.4 |
| W2.5, W2.7, W2.8, W2.9, W2.10, W2.12, W2.16 | a new adapter crate each (W2.8 runs holehe under `tools/py`) | G3 |
| W2.11 | a new crate, `heimdall-sanctions` | G3 |
| W2.13 | `heimdall-fusion` | G3 |
| W2.14, W2.15 | two adapter crates each, one thread per crate | G3 |
| W3.1, W3.2, W3.7, W3.8 | a new crate, `heimdall-monitors` | G3; W3.2 and W3.8 after W3.1; W3.7 after W3.1 and W3.4 |
| W3.3, W3.4 | a new crate, `heimdall-collector` | G3; W3.4 after W3.3 |
| W3.5 | frontend | W3.3 |
| W3.6 | a new adapter crate | G3 |
| X.1 | frontend | now |
| X.2 | `heimdall-graph` | R9 |
| X.3 | `heimdall-evidence` | R8 |

---

## MG — Geolocation workbench

Approved by the owner on 2026-12-18 to run before the rest of M3–M6 ([13-geolocation.md](13-geolocation.md), [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md), amended by [ADR-0032](adr/0032-overhaul-plan-leads-challenge-deferred-prior.md)). It pulls the map forward from M5 and absorbs M6's chronolocation and Overpass helpers.

Rows MG.5 to MG.14, P0 and H1 come from the overhaul plan of 2026-12-18 (ADR-0032). One row is one thread and one pull request. **Model** is the model and effort the owner hands the card to (Fable 5.2 medium by default; Opus 5.5 medium for cards that follow a pattern already in the repo; Fable 5.2 high for foundations; an Opus medium card that fails review reruns on Fable medium). **Reserved** is the migration or ADR number set aside for the card so parallel pull requests don't collide: use it, set the migration's `down_revision` to the newest one on `main` when you merge, and leave it unused if the card turns out not to need it.

| WP | Work | Reqs | Depends | Model | Reserved |
|----|------|------|---------|-------|----------|
| MG.0 | Design: doc 13, ADR-0030, requirements and this table | — | — | — | ADR-0030 |
| MG.1 ∥ | Vision input: image parts in `RenderedPrompt`, Claude image blocks, Ollama vision model setting, pixel re-encode without metadata, image token accounting, fake provider support | AI-008 | — | — | — |
| MG.2 ∥ | `geoint` schema (migration `0010`), `HdGeolocation` in `heimdall.yml`, services, `ctx.read_geoint` / `ctx.geoint`, investigation/clue/candidate/step API, audit | GEO-010 | — | — | migration 0010 |
| MG.3 ∥ | Skills registry: loader, `skill.toml` schema, triage selection, progressive loading, `heimdall geoint skills lint`; MG.3b moves the seed skills to the operator's private pack | GEO-013 | — | — | ADR-0029 |
| MG.4 ∥ | Map foundation: `features/map/` (MapLibre, theme tokens), Protomaps basemap served by the API (`heimdall map fetch-basemap`), tile service in the worker through `core.egress` with disk cache, `geo_tiles` | GEO-003 (part) | — | — | — |
| P0 ∥ | Land the overhaul plan in the docs: this table and the waves, the new requirement IDs in 01, doc 13's tools, loop and eval home, doc 11 rows for the new sources, doc 08's duplicate section, "public repo, private deployment" in README, CLAUDE.md and doc 00 (docs only) | GEO-020/021/023…028, MV-017…019, AI-009…011, CORE-013…015, INV-010 | — | Fable 5.2 medium | ADR-0032 |
| H1 | Scrub the `media_ingest` fixture `2026-10-03_archiveorg_info.json` (both copies: `backend/heimdall/adapters/media_ingest/fixtures/` and `adapters/heimdall-adapter-media-ingest/tests/fixtures/`, then rerun `media_ingest_fixtures.py`, whose `parse.json` and `runs.json` carry one address): the two real email addresses and the commenter usernames become placeholders of the same shape; search every fixture for other real addresses or usernames and list the result in the PR. History is not rewritten | — (public-repo hygiene, 08 §2) | — | Opus 5.5 medium | — |
| MG.5a ∥ | `geo_overpass` (Overpass QL from a `near_feature` constraint over a box or polygon, area and result caps, query and response as evidence) + `geo_nominatim` (forward and reverse, 1 req/s); run results only, runnable by hand; verify each public instance's limits in 11 | GEO-015 | — | Fable 5.2 medium | — |
| MG.5b ∥ | `geo_suncalc` (local): sun azimuth and elevation at a place and time; candidate times for a shadow bearing or ratio at a place; candidate latitudes for a ratio at a known time; GeoJSON line for the map | GEO-016 | — | Opus 5.5 medium | — |
| MG.5c ∥ | `geo_streetlevel` (Mapillary API v4, on only with a client token): images near a point with id, position, compass angle and date, up to N captured as evidence | GEO-017 | — | Opus 5.5 medium | — |
| MG.5d ∥ | `geo_streetview` browser adapter on the warm, leased profiles: position/heading/pitch/zoom views and walks with a heading sweep; Google Street View implemented, other viewers later by selector file; each view evidence with panorama id, capture date, requested and actual position; hand-off on consent pages and challenges; added to the tool list in `geoint/vocab.py`; pacing in 11, profile warm-up in 10 | GEO-022 | — | Fable 5.2 medium | — |
| MG.5e ∥ | `web_search` (new adapter): a query in, ranked results out with the results page as evidence; one engine first through the browser kit on the warm profiles (the card picks it and records it in 11); optional read mode captures the visible text of up to N result pages; an outside tool with the noisy badge. **Built** (DuckDuckGo's HTML results page; live canary still to run) | GEO-023 (part) | — | Fable 5.2 medium | — |
| MG.6 ∥ | Solver (`geoint/solver.py`, offline): every constraint kind in `geoint/types.py`, bundled Natural Earth countries and an ecoregion biome layer (about 30 MB), candidate space as geometry, elimination naming one constraint and one clue, ranking with `score_parts`, proposed constraints weigh less, a prior slot at weight 0 while GEO-018 is deferred, conflicting pairs reported; `geoint/service.py` re-runs it on clue decisions and new candidates | GEO-012 | — | Fable 5.2 high | ADR-0035 (if the score departs from 13) |
| MG.7a ∥ | Agent runtime (plumbing, no prompts): tool calls checked against the tool list and installed adapters, one job per call linked to the investigation, results summarised for the next round, tools not installed never offered; autopilot queues the next round when the round's jobs finish, step mode waits; pause, resume, cancel; `HEIMDALL_GEOINT__AUTO_TOOLS` and the once-per-investigation outside-tool approval (withdrawable, not offered with noisy actions off); budget checked before each round and call; `ctx.skills`; start/next/pause/resume/allow/withdraw API; a scripted test adapter | GEO-011, GEO-014 (plumbing) | — | Fable 5.2 high | migration 0012 (if needed), ADR-0033 |
| MG.7b | `ai_geolocate`, the agent: prompts `geolocate_triage.v1` and `geolocate_round.v1`, reply schema in `geoint/schema.py`, triage picks skills through `ctx.skills` and gives its own first guesses as low-confidence candidates (standing in for the deferred prior), later rounds read `ctx.read_geoint`, every clue records `skill@version`, the case's AI policy applies, only installed and allowed tools are described, output outside the closed lists is dropped and logged; a live run on three openly licensed photos reported in the PR | GEO-011, GEO-013, GEO-014 | MG.6, MG.7a (MG.5a–e used when merged) | Fable 5.2 high | — |
| MG.7c | Open-web leads and the challenge pass: once outside tools are allowed, reverse image search on the subject or crops and `web_search` on readable text; place names in fused result pages and web results geocoded through `geo_nominatim` and added as lead candidates with the page as evidence; before the shortlist, `geolocate_challenge.v1` lists what contradicts the top candidate, as a trail step that adjusts the score and is kept for the bundle; off switches for the eval | GEO-023, GEO-024 | MG.7b, MG.5a, MG.5e | Fable 5.2 medium | — |
| MG.8a ∥ | Geolocate workspace worked by hand (`features/geolocate/`, `/cases/:id/geolocate/:investigationId`): media pane with clue boxes, map pane with candidates by status, area drawing as `within`/`not_within`, confirm and reject, trail pane with feedback; entry points on images, keyframes and the Evidence tab; the case Map tab shows confirmed geolocations and evidence GPS; uses only the merged API, mode and budget read-only; live updates from the `geoint` event | UI-006 (part), GEO-010, GEO-003 (part) | — | Fable 5.2 medium | — |
| MG.8b | Agent controls and the verification bundle: mode switch (Autopilot default), Run, Next round, Pause, budget and spend, AI policy; trail with rounds, the one-time "Allow outside tools for this investigation" prompt and Withdraw, tool results, solver updates; candidate space, Overpass hits, sun line and street-level points on the map; shortlist view; confirm dialog building the bundle on the server (subject crop, reference, side-by-side, trail JSON), hashed through the capture pipeline and cited by the `HdGeolocation`; bundle manifest in 05 | UI-006, GEO-012 | MG.6, MG.7a, MG.8a | Fable 5.2 medium | — |
| MG.9 | Video investigations: triage on a contact sheet of keyframes, clues carry their frame, the keyframe strip filters clues, transcript language, spoken place names and OCR text as clues, a cap on frames per round (no stitching, route reconstruction or multi-video alignment) | GEO-019 | MG.7b, MG.8b | Fable 5.2 medium | — |
| ~~MG.10~~ | ~~`geo_prior` (local GeoCLIP-family model)~~: **deferred** 2026-12-18 (ADR-0032). The agent's own first guesses serve as the prior; it returns when the eval shows those are too weak | GEO-018 | — | — | — |
| MG.11a | Geolocation eval harness: `heimdall geoint-eval --corpus DIR` beside `ai-eval`, `manifest.jsonl` format (id, file, lat, lon, country, accuracy_m, tags, optional reference_chain), full loop on autopilot with a fixed budget, tool calls replayed from recorded fixtures (record mode on the owner's machine), share within 1/25/200/750/2,500 km, country accuracy, rounds, tokens, cost per solved image, optional judged reasoning-chain score, switches for leads, challenge and matching, baseline and gate as in 08; only a small openly licensed smoke corpus in the repo | GEO-021 | MG.7b | Fable 5.2 medium | — |
| MG.11b | Eval corpus scaffold in the operator's private skills repository: manifest format as in MG.11a, a README on adding a photo with its coordinates and reference chain, a validation test in that repository's CI, a folder for recorded tool fixtures; no photos. Nothing in this repo | GEO-021 | — (runs beside MG.11a) | Opus 5.5 medium | — |
| MG.12a | `geo_match` (local) and the reference sweep: OpenCV SIFT with a ratio test and RANSAC first (room for ALIKED + LightGlue through ONNX Runtime; SuperPoint excluded), inlier count, score and a side-by-side image as evidence; for the top candidates the agent fetches views at several headings through `geo_streetview` and `geo_streetlevel`, matches each and adds the best as a supporting clue; the pair and score join the bundle | GEO-020 | MG.5c, MG.5d, MG.7b, MG.8b | Fable 5.2 medium | ADR-0034 |
| MG.12b ∥ | `geo_terrain`: the skyline from a viewpoint rendered from elevation tiles (image and profile), optionally a traced skyline scored against candidate viewpoints; elevation tiles through the tile service as a new configured source, verified in 11; renders as evidence | GEO-028 | — | Fable 5.2 medium | — |
| MG.13 ∥ | AI spend ledger and caps: input, output and image tokens per run at the point where `ctx.llm` calls a provider; caps per case and per day with an optional price table; `ctx.llm` refuses once a cap is reached; the investigation budget reads the same ledger; used against cap on the case AI card and in Settings | AI-011 | — | Fable 5.2 medium | migration 0011 |
| MG.14 | Skill pack update in the operator's private skills repository: no skill relies on `geo_prior`; `geo_streetview` and `web_search` where the technique calls for them; the verification skill points at street view walks and later `geo_match`; version bumps; `heimdall geoint skills lint --update-lock` against `main`. Nothing in this repo | GEO-013 | MG.5d, MG.5e | Fable 5.2 medium | — |

**Start order** (five threads at a time). First five: P0, MG.6, MG.7a, MG.8a, MG.5a. Next seven: H1, MG.5d, MG.5e, MG.13, MG.5b, MG.5c, MG.12b. After MG.6 and MG.7a: MG.7b, MG.8b, MG.14. After MG.7b: MG.7c, MG.9, MG.11a, MG.11b, MG.12a. Review and merge P0 first, then MG.6 and MG.7a ahead of the rest, because MG.7b waits on both.

**Owner close-out** (needs the owner's machine, accounts or photos): mount the skill pack and set a Mapillary token; warm a browser profile for Google Maps and for the web search engine; run `heimdall map fetch-basemap` and the live canaries for the new adapters; add at least 30 unpublished photos with coordinates to the private eval corpus and record their tool fixtures; run `heimdall geoint-eval --update-baseline`; walk the exit criteria on a real photo; switch on secret scanning and push protection in the repository settings.

**Status (2026-12-18), MG.1:** done (AI-008). `RenderedPrompt.images` holds `ImagePart`s that only `heimdall.ai.images.prepare_image` builds: decoded, turned upright, fitted inside 1568 px and re-encoded as bare JPEG (PNG with transparency), with no EXIF, XMP, ICC or comments; both providers check each part again (`assert_metadata_free`). Claude gets a labelled image block per picture before the text; Ollama sends prompts with images to `HEIMDALL_AI__OLLAMA_VISION_MODEL` and refuses them before sending when none is set. `ai` adapters pass `LlmImage`s as the third positional argument of `ctx.llm.structured` and can ask `ctx.llm.vision()` first; providers expose `vision`. The secret guard also reads image labels. No prompt uses images yet (MG.7b).

**Status (2026-12-18), MG.2:** done for the backend (GEO-010 partial). Migration `0010` adds the `geoint` schema (investigation, clue, candidate, step; 03 §4) and `HdGeolocation` joins `heimdall.yml`. `heimdall.geoint` holds the closed vocabulary (`types.py`, checked against 13 §5.3/§5.4 by a test that reads the doc) and the service; `ai` adapters read an investigation with `ctx.read_geoint` and write with `ctx.geoint`, each write streaming a `geoint` run event. The operator's API (07 §2) opens investigations on live images and videos of the case, adds and decides clues and candidates, sends feedback, and confirms a candidate as an operator `HdGeolocation` on the subject's media entity, citing the subject until MG.8b builds bundles. Every operator action is a gapless trail step and an audit entry. Follow-up on `main` (2026-12-18, PR 2): Autopilot is the default mode and outside tools are approved once per investigation (`used.outside_tools_allowed_at`). Still open for GEO-010: the workspace UI (MG.8a).

**Status (2026-12-18), MG.3 and MG.3b:** done. `heimdall.geoint.registry` loads the operator's skill pack from `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`, gives triage the catalogue, selects skills by scene tag, request and region, renders a picked skill's body and serves its declared references on demand. `heimdall geoint skills lint` checks packages against the closed lists in `heimdall.geoint.vocab` and pins each pack by version and hash in its own `skills.lock.json`. The seed skills pass as shipped and live in the operator's private skills repository (ADR-0029). Recording `skill@version` on clues waits for MG.7b's rounds; reaching the registry from a run waits for MG.7a's `ctx.skills`.

**Status (2026-12-18), MG.4:** done (GEO-003 part). `heimdall map fetch-basemap` cuts a local Protomaps extract (the world to zoom 6, a chosen box to zoom 15, refused over 400,000 tiles) with label fonts and sprites into the map directory, through the map's egress route and failing closed. The API serves the archive with range requests, the glyphs and sprites, and imagery tiles from a cache that the worker's tile service fills through each source's route and rate limit (13 §8.1). `ctx.map_tile` and `geo_tiles` give adapters the same tiles. The frontend's `features/map/` draws MapLibre in the theme's colours with a Map page and a layer switch. The case Map tab's layers come with MG.8a.

**Status (2026-12-18), MG.6:** done (GEO-012, solver part). `heimdall.geoint.solver.solve` is a pure, offline function over an investigation's clues and candidates (13 §4.1). It handles all eleven constraint kinds, draws the candidate space, eliminates each candidate by one named constraint of one clue (`<clue id>#<position>:<kind>`), and ranks the rest by `support + contradict + soft_constraints + confidence + prior` with the prior's weight at 0 until GEO-018. Accepted clues weigh 1 and proposed ones half their confidence; proposed constraints under 0.7 confidence only lower scores; constraints that leave nowhere are reported as a pair, and a proposed one steps aside. The layers (Natural Earth 5.1.2 countries, RESOLVE Ecoregions 2017 biomes, a left-driving list; about 10 MB, 11) ship in `geoint/data/` and are built by `scripts/build_geoint_data.py`. Sun positions come from the new `heimdall/core/solar.py`. Geometry is Shapely, a new backend dependency. `geoint/service.py` re-solves on clue decisions, new and rejected candidates and `tool_result` steps that carry feature hits (`SolverFacts`), writes ranks, scores and eliminations, and adds a `solver` step when the outcome changes; the investigation state carries the latest pass and `GET /api/geoint/investigations/{id}/space` returns the space as GeoJSON. 200 candidates solve in about 0.3 s. No migration; ADR-0035 stays unused because the score follows 13. Left for later cards: `geo_overpass` and `geo_suncalc` hand their output to the solver through `SolverFacts` (MG.7b wires tool results), the workspace draws the space and the breakdown (MG.8b), and the prior fills its slot (GEO-018).

**Status (2026-12-18), MG.7a:** done: the agent runtime, with no prompts (GEO-011 and GEO-014 stay partial until MG.7b's `ai_geolocate`; [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md), migration `0012`). `heimdall/jobs/agent.py` runs an investigation in rounds: a round is a job of the agent adapter (`HEIMDALL_GEOINT__AGENT_ADAPTER`), its tool calls (`ctx.geoint.finish_round`) become one job each, linked by `job.investigation_id`, and their results reach the next round as `tool_result` steps. Only installed adapters in the tool list are offered (`ctx.geoint.tools`). Autopilot queues the next round when the round's jobs finish; step mode waits. It stops at the round, tool-call and input-token budgets, waits at the first outside tool until the operator allows them for the investigation (`HEIMDALL_GEOINT__AUTO_TOOLS`; withdrawable; not offered with the case's noisy actions off), and can be paused, resumed and cancelled. The worker that ends an investigation's job moves it along, under the investigation's row lock, with a once-a-minute sweep on the `ai` worker as repair, so retries and jobs finishing together start nothing twice. `ai` adapters get the skills as `ctx.skills`. `demo_geolocate` is a scripted agent that drives the loop in tests and, set as the agent adapter, in the workspace. API: `run`, `next`, `pause`, `resume`, `cancel`, `outside-tools/allow`, `outside-tools/withdraw` and `tools` under `/api/geoint/investigations/{id}`.

**Status (2026-12-18), MG.8a:** done (UI-006 part, GEO-010, GEO-003 part). The Geolocate workspace at `/cases/:id/geolocate/:investigationId` works by hand on the API of MG.2: the media pane shows the subject with its clue boxes and adds a clue from a drawn or typed box; the map pane shows candidates coloured by status and the areas clues rule in or out, adds a candidate from a click or typed coordinates, draws an area as a `within` or `not_within` constraint, and confirms or rejects; the trail pane lists every step and takes a note for the next round. Mode and budget are shown read-only. Opened with **Geolocate** on an image or video in Evidence and on every keyframe. The case Map tab shows confirmed geolocations (from the graph) and evidence GPS (from `media_metadata` results). Running the agent from the header, the outside-tools prompt, the candidate space and tool layers on the map, and the verification bundle on confirm are MG.8b ([13 §11.1](13-geolocation.md#111-how-mg8a-built-it)).

**Status (2026-12-18), MG.13:** done (AI-011, migration `0011`). `ctx.llm` writes every provider call to `core.ai_usage` before it is made, with an estimate of the prompt, and settles the row with the provider's token counts after (`heimdall.ai.ledger`). Caps per case and per UTC day, in tokens or US dollars, count Claude API calls only; a call that would cross one fails as `SpendCapReached` before anything is sent. The caps and a price table (US dollars per million tokens, by model) are entered in Settings or come from `HEIMDALL_AI__CAP_*` and `HEIMDALL_AI__PRICES`. `GET /api/ai/usage` and `GET /api/cases/{id}/ai/usage` show used against cap; the case's Summary card and Settings show it. The investigation budget reads the same ledger: the agent runtime (MG.7a) adds the tokens of the ledger rows of an investigation's jobs to `used` each time it looks, and ignores a round's own token report when its calls are in the ledger. `LlmReply` also carries each call's token counts. Migration `0011` is applied after `0012`, which merged first.

**Status (2026-12-18), MG.12b:** done (GEO-028). `geo_terrain` renders the skyline a viewpoint sees from elevation tiles (image evidence and a profile) and ranks viewpoints by how well a traced skyline fits; an imagery source with `encoding` `terrarium` or `mapbox` is an elevation source, fetched only through the tile service (13 §6.3, 11).

**Exit criteria:** on a test photo with no metadata, autopilot reaches a shortlist holding a correct candidate within the default budget with every clue linked to its skill and region, every tool call a job with evidence, and every eliminated candidate showing the constraint that removed it; the operator confirms it, an `HdGeolocation` with a verification bundle appears in the graph and on the Map tab; with the case on `local_only`, no image leaves the machine; the geolocation eval has a stored baseline. Visual matching (MG.12a) is a should: MG can close without it unless the eval promotes it.

> From 2026-12-18 the open work of M3–M6 is built in [waves W1–W3](#waves-w1w3--after-mg) after MG. The sections below keep their scope lists and status notes as history.

## M3 — Investigations

`inv_username` (Maigret+Sherlock, recursive) · avatar phash linking · `inv_holehe` + Gravatar · `inv_phone` · `inv_companies_house` · `inv_gleif` · `inv_opencorporates` (key-gated) · OpenSanctions bulk loader plus matcher · `capture_social_profile` with per-platform extractors.
Reqs: INV-001…007, INV-009. **Exit:** username sweep → accounts with parsed fields in the graph; company lookup → company, officers and ownership graph; sanctions matches shown.

**Status (2026-10-12), `inv_username`:** done (INV-001, INV-002). Maigret and Sherlock run as tools from their own hash-locked venvs in the backend image, each search through the run's egress route; hits merge by platform into `UserAccount` entities with each tool's report as evidence, Maigret's parsed fields on the account and profile links as `HdWebResult`s joined by the new `HdProfileLink`. Recursion follows identifiers found on profiles for `depth` hops (default 1, max 3). It is a pivot from any `UserAccount` in the graph, and the job view shows each account with its fields. Not in scope: avatar capture and same-avatar links (INV-003) and the `username_sweep` recipe.

## M4 — Threat intel

`ti_dns` · `ti_rdap` · `ti_crtsh` · passive-DNS adapters (key-gated; see [11](11-data-sources.md)) · `ti_ip_enrich` (ASN/geo) · `ti_shodan`/`ti_censys` (key-gated) · `ti_hibp` (key-gated) · `ti_ahmia` over Tor + Tor page capture · `ti_urlscan` (search; private submit).
Reqs: TI-001…005, TI-007. **Exit:** the `domain_pivot` recipe produces a domain → certs → subdomains → IPs → ASN graph from free sources alone.

**Status (2026-10-12), `ti_crtsh`:** done, pending its first live canary run. Two crt.sh JSON queries per domain (the domain, then `%.<domain>`), both captured; every name at or under the domain becomes an `HdDomain` (newest validity first, up to `max_subdomains`, default 1000) and a `CtSubdomain` result. The newest `max_certificates` (default 20, at most 100; downloads stop at `download_budget_s` = 480 s into the run so the run never times out) are downloaded as PEM, captured and emitted as `HdCertificate` keyed by the SHA-256 of the DER (precertificates are listed but kept out of the graph), linked to their in-scope names by `HdUsesCertificate`, which now has a strong ID (domain, certificate). Pivots from any `HdDomain` in the graph view. Not cached between runs: crt.sh failures are retried by the runner (4 attempts, backoff).

**Status (2026-10-12), `ti_dns` and `ti_rdap`:** done pending recorded fixtures and canaries (TI-001 part). `ti_dns` asks the A, AAAA, CNAME, MX, NS, TXT, SOA and CAA records over DNS-over-HTTPS through `ctx.http`, so lookups leave by the run's route ([ADR-0025](adr/0025-dns-lookups-over-doh-through-the-egress-route.md)), captures the questions and answers as one JSON item and emits the domain, its records (dangling CNAMEs included) and the IPs it resolves to. `ti_rdap` asks about the ICANN registered domain (private suffixes ignored) at the TLD's RDAP service from the IANA bootstrap file, asks the registry and then the registrar it links to, captures both answers and emits registrar, dates, name servers and an unredacted registrant. Both pivot from `HdDomain` in the graph view; `HdResolvesTo` and role-bearing `UnknownLink`s now have strong identifiers, so reruns add statements, not links. Still open: the fixtures are hand-written and undated (no route from the build sandbox), so real DoH and RDAP answers need recording (08 §1 rule 5), and the live canaries haven't run.

## M5 — Geospatial

Collector process · `geo_adsblol` / `geo_airplaneslive` / `geo_adsbfi` with fallback · `geo_aisstream` · OpenSky history · map UI with time slider and tracks · Copernicus STAC search plus Sentinel Hub rendering · before/after compare · GDELT (plus ACLED if accessible) layers.
Reqs: GEO-001…006, GEO-008. **Exit:** define an AOI → live aircraft and vessels appear within 2 min → tracks replay on the time slider → a Sentinel-2 scene for the AOI renders, and a before/after comparison is saved as evidence.

## M6 — Monitoring, forensics, reporting

Monitors and alerts (CT, DNS, AOI, AIS-dark) · webhooks · forensic checks · fact-check lookup · RFC 3161 timestamps · report export plus `verify_export.py` · FtM import/export.
Reqs: CORE-008/009/011, TI-006, GEO-007, MV-010/011 (chronolocation and the Overpass helper moved to MG as GEO-015/016), EVD-006, GRAPH-008.

## Waves W1–W3 — after MG

From 2026-12-18 the open work of M3–M6, plus the overhaul's new features, is built in three waves after MG, then monitoring last (ADR-0032). A requirement a wave card builds carries the wave as its milestone in [01](01-requirements.md); a wave is done when every **M** requirement assigned to it is `done`. Cards with the same start group (W1-A, W1-B, …) can run in parallel; "Depends" lists only cards not on `main`. The order of the waves is proposed and still the owner's to confirm (it reorders waves, not cards). Re-read each card against `main` when its wave opens, because MG will have moved the code under it. Cards whose Depends column reads — do not depend on MG and can fill spare threads while MG runs, once P0 has merged: first W1.4 to W1.8, W1.11 and the X cards.

### W1 — Hand over a finding

Turn a confirmed location into something a reader can check.

| WP | Work | Reqs | Depends | Start | Model | Reserved |
|----|------|------|---------|-------|-------|----------|
| W1.1 | Report export: chosen entities, evidence, notes, a graph snapshot and confirmed geolocations with their bundles as one self-contained HTML report (prints to PDF), plus a ZIP of evidence with a hash manifest; `scripts/verify_export.py` re-hashes it offline; the export is a job and itself evidence | CORE-011 | MG.8b | W1-A | Fable 5.2 medium | ADR-0036 |
| W1.2 | AI-drafted report narrative: a report prompt on `case_kit` citing statements, evidence and geolocation trails; uncited sentences dropped; marked as AI and edited before export; the case's AI policy applies | AI-003 (extends) | W1.1 | W1-B | Fable 5.2 medium | — |
| W1.3 | "When was this filmed" run: `geo_weather` (historical weather; proposed source the Open-Meteo archive, verified in 11) and a chronolocation run on a confirmed location combining the sun window, weather consistency, the earliest copy from fused reverse search and imagery dates, stored as a `time_range` finding with the geolocation (graph property in 03) | GEO-025 | MG.5b, MG.7b | W1-A | Fable 5.2 medium | — |
| W1.4 | Verified-time timeline: every time claim per media item (EXIF, upload date, first seen, capture time, sun window, imagery date) with its evidence and a trust level; a Timeline tab | MV-018 | — | W1-A | Fable 5.2 medium | — |
| W1.5 | Content Credentials reader `media_c2pa`: manifest, signer, claimed actions and validation status as derived evidence beside the metadata; a missing manifest proves nothing | MV-017 | — | W1-A | Opus 5.5 medium | — |
| W1.6 | Fact-check lookup on the Google Fact Check Tools claim search API (key-gated); results as web results with publisher and rating; a pivot from text evidence | MV-010 | — | W1-A | Opus 5.5 medium | — |
| W1.7 | Image forensics `media_forensics` (local): ELA, a noise map, clone detection, JPEG quantisation and ghost analysis as advisory derived overlays | MV-011 | — | W1-A | Fable 5.2 medium | — |
| W1.8 | Sentinel search and render `geo_cdse`: Copernicus catalogue search for Sentinel-2 and -1 by area, dates and cloud cover, rendering through Sentinel Hub, scenes as evidence and as a tile source; needs the owner's free account | GEO-004 | — | W1-A | Fable 5.2 medium | — |
| W1.9 | Before and after compare (swipe view, saved as evidence) and `geo_satellite_history` as an agent tool | GEO-005 | W1.8 | W1-B | Fable 5.2 medium | — |
| W1.10 | Event mode: an investigation whose subject is text; triage extracts place and time hints, searches with `web_search`, geocodes, and uses the same solver, trail and shortlist; every candidate cites its pages | GEO-026 | MG.7c | W1-A | Fable 5.2 medium | migration 0013 (if needed) |
| W1.11 | Overhead similarity `geo_embed`: windows of the public AlphaEarth satellite embedding files read by range request through `ctx.http`, a capped per-area cache, similarity to a picked patch and year-to-year change as a heat layer with top matches; no account, no training | GEO-027 | — | W1-A | Fable 5.2 medium | ADR-0037 |
| W1.12 | Incident view: several media items of one event (an FtM `Event`) with each confirmed geolocation and verified time on one map and timeline; no video time alignment | MV-019 | W1.4, MG.8a | W1-B | Fable 5.2 medium | — |

### W2 — Who is behind it

The investigation agent, and the people and infrastructure lookups.

| WP | Work | Reqs | Depends | Start | Model | Reserved |
|----|------|------|---------|-------|-------|----------|
| W2.1 | Investigation agent design (docs only): `docs/15-investigation-agent.md` and its ADR; the plan step approved once, what replaces clues, constraints and the solver for non-spatial questions, findings as graph proposals, the challenge pass, budget and spend, what of MG.7a is reused; rows for W2.2 and W2.3 | AI-009 | MG done | W2-A | Fable 5.2 high | ADR-0038 |
| W2.2 | Investigation agent runtime: schema and service, the round and tool-job runtime reused, `ai_investigate` with plan and round prompts, plan approval API, recipes as plan steps, challenge pass; nothing runs before the plan is approved | AI-009 | W2.1, W2.4 | W2-B | Fable 5.2 high | migration 0015 |
| W2.3 | Investigation agent workspace: goal entry, plan review with edit and approve, trail, budget and spend, hand-off to the Proposals tab | AI-009 | W2.2 | W2-C | Fable 5.2 medium | — |
| W2.4 | Server-side recipes: the recipes of 07 §3 made real (named chains with post-steps and `waiting_for_input`); first `username_sweep`, `domain_pivot`, `new_video` | CORE-013 | — | W2-A | Fable 5.2 medium | migration 0016 (if needed), ADR-0039 |
| W2.5 | Translation `ai_translate`: OCR text, transcripts, page text and fields translated through `ctx.llm` as derived text evidence, searchable beside the original | AI-010 | — | W2-A | Opus 5.5 medium | — |
| W2.6 | Heimdall as an MCP server: case reads and adapter or recipe runs as MCP tools, behind an MCP-scoped token, off by default, every call audited, every run an ordinary job | CORE-014 | W2.4 | W2-B | Fable 5.2 medium | ADR-0040 |
| W2.7 | Avatar capture and perceptual hashing; merge suggestions for accounts sharing an avatar | INV-003 | — | W2-A | Opus 5.5 medium | — |
| W2.8 | Email pivot `inv_email`: holehe in its own locked environment (as ADR-0027) plus Gravatar | INV-004 | — | W2-A | Opus 5.5 medium | — |
| W2.9 | Phone pivot (local, libphonenumber) | INV-009 | — | W2-A | Opus 5.5 medium | — |
| W2.10 | Company lookup: Companies House, GLEIF, OpenCorporates when a key is set; FtM companies, officers and ownership | INV-005 | — | W2-A | Fable 5.2 medium | — |
| W2.11 | Sanctions and PEP screening: bulk loader and local matcher for OpenSanctions (sanctions and PEP collections only; size on disk in the PR), scheduled refresh, scored matches | INV-006 | — | W2-A | Fable 5.2 medium | migration 0014 |
| W2.12 | Social profile capture `capture_social_profile` with per-platform extractors by selector file (two platforms first) | INV-007 | — | W2-A | Fable 5.2 medium | — |
| W2.13 | First-uploader finder: copies ranked by earliest verified date from fused results and platform metadata; the earliest account as a `UserAccount` linked to the media; feeds the timeline | INV-010 | — | W2-A | Fable 5.2 medium | — |
| W2.14 | IP enrichment and passive DNS: `ti_ip_enrich` (reverse DNS, ASN, hosting, location), one key-gated passive DNS adapter, optional key-gated host lookups | TI-001 (rest), TI-002 | — | W2-A | Opus 5.5 medium | — |
| W2.15 | Breach lookup `ti_hibp` (key-gated) and `ti_urlscan` search (no public submission) | TI-003, TI-005 | — | W2-A | Opus 5.5 medium | — |
| W2.16 | Dark web search `ti_ahmia` over Tor and Tor page capture, failing closed when Tor is down | TI-004 | — | W2-A | Fable 5.2 medium | — |

### W3 — Watch over time

| WP | Work | Reqs | Depends | Start | Model | Reserved |
|----|------|------|---------|-------|-------|----------|
| W3.1 | Monitors and alerts engine: scheduled re-runs, result diffing on stable keys, alerts table and inbox, optional webhook, shared rate limits, pause and backoff; the weekly integrity alert moves onto it | CORE-008, CORE-009 | — | W3-A | Fable 5.2 high | migration 0017, ADR-0041 |
| W3.2 | Certificate and DNS monitors on `ti_crtsh` and `ti_dns`; whether Censys's free monitoring fits, recorded in 11 | TI-006 | W3.1 | W3-B | Opus 5.5 medium | — |
| W3.3 | Collector process and flight tracking: the three ADS-B sources with fallback, positions as a time series with retention and downsampling, OpenSky history; storage per day stated | GEO-001, GEO-008, NFR-010 | — | W3-A | Fable 5.2 medium | migration 0018 |
| W3.4 | Ship tracking: a persistent aisstream connection with reconnect and backoff, positions and static data | GEO-002 | W3.3 | W3-B | Fable 5.2 medium | migration 0020 (if needed) |
| W3.5 | Tracks and time slider on the shared map | GEO-003 (rest) | W3.3 | W3-B | Fable 5.2 medium | — |
| W3.6 | Conflict event layer `geo_gdelt` (and ACLED if the owner's account allows) | GEO-006 | — | W3-A | Opus 5.5 medium | — |
| W3.7 | Area alerts (enter, leave, dark, loiter) over the position series; whether Skylight's free vessel detections fit, recorded in 11 | GEO-007 | W3.1, W3.4 | W3-C | Fable 5.2 medium | — |
| W3.8 | Channel archiving: a monitor that captures a followed public channel's new posts as evidence and queues new media for the `new_video` recipe | CORE-015 | W3.1 | W3-B | Fable 5.2 medium | migration 0019 (if needed), ADR-0042 |

### Any time

| WP | Work | Reqs | Depends | Model | Reserved |
|----|------|------|---------|-------|----------|
| X.1 | Command palette on the shadcn/ui command component: search entities, run an adapter on the selection, jump to a case | UI-004 | — | Opus 5.5 medium | — |
| X.2 | FtM import and export: a case's entities as FtM JSON lines; a stream imported as operator statements with the file as evidence | GRAPH-008 | R9 | Fable 5.2 medium (an import can carry any FtM schema, beyond the part `heimdall-ftm` ports first) | — |
| X.3 | Trusted timestamps: RFC 3161 tokens for evidence hashes from a configured authority, stored as derived evidence and checked by the export script | EVD-006 | — | Opus 5.5 medium | — |

### Deferred

Out of the plan, each with when it returns: the local location model (GEO-018, MG.10; when the eval shows the agent's first guesses are too weak); synthetic-media detection (MV-015; when provenance and fact-check cards are in use and a detector proves reliable); a second hosted model provider (changes AI-006; when the eval shows the challenge pass gains from one); other street-view web viewers (when Google Street View works and a case needs another region); panorama stitching, route reconstruction and multi-video alignment (after W1.12); face comparison (INV-008), commercial imagery ordering (GEO-009) and TinEye (when the owner asks). Not planned: global street-view or image indexes, indoor and vehicle matching (storage), a self-trained geolocation model (compute), teams and sharing (single operator), and TI-007 (SpiderFoot modules).

## M6+ — Later / could

Deepfake detection (MV-015) · 1:1 face comparison (INV-008) · commercial imagery ordering (GEO-009) · Baidu/Sogou engines · more social extractors · an OpenAleph sync.

---

## Working agreement for agent tasks

- Pick the next card in the start order that isn't blocked: the port cards of [section R](#r--rust-backend-rewrite) first, then MG and the waves from the gate their row in "Where the unbuilt cards land" names. Backend cards are written in Rust; the Python backend is frozen (ADR-0043). State the WP ID and requirement IDs in the branch name (`m1.5-revimg-yandex`) and the PR.
- One WP per PR. Each PR updates requirement statuses, its row's status note here and any doc it affects. Use the migration and ADR numbers reserved in the WP's row.
- If a WP turns out bigger than one session, split it in this file first, then build.
