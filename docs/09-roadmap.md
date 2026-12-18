# 09 — Roadmap & Milestones

Version 0.1 · 2026-10-03. Milestones run in order; each builds on the last. Inside a milestone, the **work packages (WPs)** are sized so one agent can complete each in one focused session. WPs without dependencies on each other can run in parallel (marked ∥).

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

## MG — Geolocation workbench

Approved by the owner on 2026-12-18 to run before the rest of M3–M6 ([13-geolocation.md](13-geolocation.md), [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md)). It pulls the map forward from M5 and absorbs M6's chronolocation and Overpass helpers.

| WP | Work | Reqs | Depends |
|----|------|------|---------|
| MG.0 | Design: doc 13, ADR-0030, requirements and this table (this PR) | — | — |
| MG.1 ∥ | Vision input: image parts in `RenderedPrompt`, Claude image blocks, Ollama vision model setting, pixel re-encode without metadata, image token accounting, fake provider support | AI-008 | — |
| MG.2 ∥ | `geoint` schema (migration `0010`), `HdGeolocation` in `heimdall.yml`, services, `ctx.read_geoint` / `ctx.geoint`, investigation/clue/candidate/step API, audit | GEO-010 | — |
| MG.3 ∥ | Skills registry: loader, `skill.toml` schema, triage selection, progressive loading, `heimdall geoint skills lint`, seed skills; MG.3b imports the study's skills | GEO-013 | — |
| MG.4 ∥ | Map foundation: `features/map/` (MapLibre, theme tokens), Protomaps basemap served by the API (`heimdall map fetch-basemap`), tile service in the worker through `core.egress` with disk cache, `geo_tiles` | GEO-003 (part) | — |
| MG.5a ∥ | `geo_overpass` + `geo_nominatim` (rate limits per 11) | GEO-015 | MG.2 |
| MG.5b ∥ | `geo_suncalc` (local) | GEO-016 | MG.2 |
| MG.5c ∥ | `geo_streetlevel` (Mapillary, key-gated) | GEO-017 | MG.2 |
| MG.5d ∥ | `geo_streetview` browser adapter: position/heading/pitch views and walks on the warm profiles, Google Street View first, then other web viewers by selector file; views as evidence with panorama id and date; hand-off on challenges | GEO-022 | MG.2 |
| MG.6 | Solver: constraint vocabulary, country/biome geometries (bundled Natural Earth + ecoregions), elimination with reasons, ranking with score parts, golden tests | GEO-012 | MG.2 |
| MG.7 | `ai_geolocate`: triage and round prompts (`geolocate_triage.v1`, `geolocate_round.v1`), structured replies, tool calls → child jobs with local tools auto-run and outside tools allowed once per investigation, autopilot (default, to a shortlist) and step modes, budget | GEO-011, GEO-014 | MG.1, MG.2, MG.3, MG.6 |
| MG.8 | Geolocate workspace UI (media, map, trail panes), confirm dialog with verification bundle, `HdGeolocation` on confirm, case Map tab showing confirmed geolocations and evidence GPS | UI-006, GEO-012, GEO-003 (part) | MG.4, MG.7 |
| MG.9 | Video investigations across keyframes; transcript and OCR as clues | GEO-019 | MG.8 |
| MG.10 ∥ | `geo_prior` (local GeoCLIP-family model) as a heatmap and solver input | GEO-018 | MG.6 |
| MG.11 | Geolocation eval corpus and harness (`heimdall geoint-eval`) and baseline | GEO-021 | MG.7 |
| MG.12 | `geo_match` local feature matcher (could); `geo_terrain`, `geo_satellite_history`, `web_search` tools (later) | GEO-020 | MG.8 |

**Status (2026-12-18), MG.1:** done (AI-008). `RenderedPrompt.images` holds `ImagePart`s that only `heimdall.ai.images.prepare_image` builds: decoded, turned upright, fitted inside 1568 px and re-encoded as bare JPEG (PNG with transparency), with no EXIF, XMP, ICC or comments; both providers check each part again (`assert_metadata_free`). Claude gets a labelled image block per picture before the text; Ollama sends prompts with images to `HEIMDALL_AI__OLLAMA_VISION_MODEL` and refuses them before sending when none is set. `ai` adapters pass `LlmImage`s as the third positional argument of `ctx.llm.structured` and can ask `ctx.llm.vision()` first; providers expose `vision`. The secret guard also reads image labels. No prompt uses images yet (MG.7).

**Status (2026-12-18), MG.3 and MG.3b:** done. `heimdall.geoint.registry` loads the operator's skill pack from `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`, gives triage the catalogue, selects skills by scene tag, request and region, renders a picked skill's body and serves its declared references on demand. `heimdall geoint skills lint` checks packages against the closed lists in `heimdall.geoint.vocab` and pins each pack by version and hash in its own `skills.lock.json`. The seed skills pass as shipped and live in the operator's private skills repository (ADR-0029). Recording `skill@version` on clues waits for MG.2's tables and MG.7's rounds.

**Status (2026-12-18), MG.6:** done (GEO-012, solver part). `heimdall.geoint.solver.solve` is a pure, offline function over an investigation's clues and candidates (13 §4.1). It handles all eleven constraint kinds, draws the candidate space, eliminates each candidate by one named constraint of one clue (`<clue id>#<position>:<kind>`), and ranks the rest by `support + contradict + soft_constraints + confidence + prior` with the prior's weight at 0 until GEO-018. Accepted clues weigh 1 and proposed ones half their confidence; proposed constraints under 0.7 confidence only lower scores; constraints that leave nowhere are reported as a pair, and a proposed one steps aside. The layers (Natural Earth 5.1.2 countries, RESOLVE Ecoregions 2017 biomes, a left-driving list; about 10 MB, 11) ship in `geoint/data/` and are built by `scripts/build_geoint_data.py`. Sun positions come from the new `heimdall/core/solar.py`. Geometry is Shapely, a new backend dependency. `geoint/service.py` re-solves on clue decisions, new and rejected candidates and `tool_result` steps that carry feature hits (`SolverFacts`), writes ranks, scores and eliminations, and adds a `solver` step when the outcome changes; the investigation state carries the latest pass and `GET /api/geoint/investigations/{id}/space` returns the space as GeoJSON. 200 candidates solve in about 0.3 s. No migration; ADR-0035 stays unused because the score follows 13. Left for later cards: `geo_overpass` and `geo_suncalc` hand their output to the solver through `SolverFacts` (MG.7b wires tool results), the workspace draws the space and the breakdown (MG.8b), and the prior fills its slot (GEO-018).

**Exit criteria:** on a test photo with no metadata, autopilot reaches a shortlist holding a correct candidate within the default budget with every clue linked to its skill and region, every tool call a job with evidence, and every eliminated candidate showing the constraint that removed it; the operator confirms it, an `HdGeolocation` with a verification bundle appears in the graph and on the Map tab; with the case on `local_only`, no image leaves the machine; the geolocation eval has a stored baseline.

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

## M6+ — Later / could

Deepfake detection (MV-015) · 1:1 face comparison (INV-008) · commercial imagery ordering (GEO-009) · Baidu/Sogou engines · more social extractors · an OpenAleph sync.

---

## Working agreement for agent tasks

- Pick the lowest-numbered WP that isn't blocked. State the WP ID and requirement IDs in the branch name (`m1.5-revimg-yandex`) and the PR.
- One WP per PR. Each PR updates requirement statuses and any doc it affects.
- If a WP turns out bigger than one session, split it in this file first, then build.
