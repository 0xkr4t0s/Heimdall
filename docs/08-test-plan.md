# 08 — Test Plan

Version 0.1 · 2026-10-03. Purpose: let AI agents prove their work is correct without a human checking every change. A task is not done until the relevant tests below exist and pass.

## 1. Test layers

| Layer | Tooling | Runs | Scope |
|-------|---------|------|-------|
| Static | ruff, pyright (strict on `core`, `graph`, `evidence`, `fusion`), import-linter, eslint, tsc, gitleaks | pre-commit + CI | Style, types, module boundaries, secrets |
| Unit | pytest, vitest (+ Testing Library, with the API mocked by MSW and SSE by a fake `EventSource`) | CI | Pure logic: normalisation, parse.py, fusion scoring, phash grouping, hash chain, rate limiter |
| Contract (adapter) | pytest + fixtures (respx for HTTP; local static server + Playwright for browser fixtures) | CI | Each adapter against recorded responses / saved pages |
| Integration | pytest + docker compose test profile (Postgres/Timescale/PostGIS, Redis) | CI | Job lifecycle, evidence capture, statement writes, entity resolution, SSE |
| End-to-end | Playwright Test against the full stack, with all adapters stubbed by fixture servers | CI (nightly + PR label `e2e`) | Key user flows through the UI |
| Live canary | pytest `-m live` against the real sources | Nightly cron on the host + on demand; **never in CI** | Detects engine/DOM/API breakage |
| AI evaluation | `scripts/ai_eval.py` (`heimdall ai-eval`) | When prompts/models change; nightly | Extraction precision/recall on a fixed corpus |

## 2. Rules for agents

1. **Every bug fix adds a regression test** that fails before the fix.
2. **Every adapter** needs offline parse tests (≥2 fixtures), a contract test, and a live canary ([04 §8](04-adapter-spec.md)).
3. **Name tests after requirement IDs** when they cover one: `test_mv004_groups_by_canonical_url`.
4. **No network in CI.** Tests that need the network are marked `live`. A pytest plugin blocks sockets outside localhost in non-live runs.
5. **Fixtures are real.** Record them from real responses, and run saved pages through `scripts/sanitize_fixture.py` (scripts, app state, session/request IDs and named elements such as a location footer are removed; it reports what still looks like a token, IP or place). Strip secrets and personal tokens. Date fixtures in their filenames (`2026-10-03_results.html`). When a live canary catches a new page state (e.g. results stuck on loading placeholders), keep that page as a fixture with a regression test.
6. **Integration tests use real Postgres**, not SQLite. Extensions (PostGIS, Timescale) matter.

## 3. Critical test cases (by area)

### Core / jobs
- CORE-004: job with 3 runs, 1 fails → status `partial`; the failed run carries its error class.
- CORE-005: cancelling a running browser run stops it in ≤10 s; the context is cleaned up.
- NFR-005: two concurrent jobs on the same `source_key` never exceed the bucket rate (assert timestamps).
- NFR-003: an adapter that hangs is killed at its timeout; other runs complete.

### Evidence
- EVD-001: capturing the same bytes twice → one blob, two references if in two cases.
- Hash checked before rename: corrupting a temp file mid-write → capture fails, no row is written.
- Audit chain: tampering with one `audit_log` row (as superuser, in the test) → verification reports the exact break.
- EVD-005: deleting a blob file on disk → the integrity job raises a critical alert.
- NFR-007: `scripts/backup-restore-smoke.sh` backs up a throwaway stack, deletes a blob, restores, and requires `heimdall verify --all` to pass with the blob back (monthly, and whenever the backup scripts change).
- Export: `verify_export.py` passes on a fresh export and fails after any byte change.
- EVD-003: a page capture of a synthetic site (served through `page.route`) stores the five bundle files; every hash in `capture.json` matches the stored bytes; the WARC parses (`warcio`) with the page, its stylesheet, images and the lazy image, and no request record carries a cookie; a real 301 from a local server shows in `headers.json` and the WARC; a failing WARC write falls back to MHTML; a challenge page is handed to the operator before the capture. (`capture_page/test_adapter.py`)
- EVD-004: Save Page Now (queued job, then polled) and archive.today (submit → work in progress → snapshot) end up in the manifest's `archive_urls`; failures of either leave the capture intact; `archive: true` is refused with 409 until the case's `noisy_actions` is on, on both `/captures` and `/jobs`. (`capture_page/test_adapter.py`, `tests/integration/test_api.py`, `tests/integration/test_evidence.py`)

### Graph
- Normalisation table ([03 §3](03-data-model.md)): a parametrised test per row, including IDNA domains, tracking-param URLs, and E.164 phones.
- GRAPH-003: two adapters emit the same email → one entity, statements from both, with provenance intact. A Company and a LegalEntity with one LEI merge (the kept one becomes a Company); a Person and a Company never merge; different LEIs never merge on a shared email. Weak matches become suggestions with their rule and score (same name + birth date, same name + country), best first; a name alone or an incompatible schema suggests nothing; accept merges (older kept), reject keeps the pair apart even when they match again. (`tests/integration/test_resolution.py`)
- GRAPH-004: merge then undo restores the exact previous state (entities, captions, statement counts, edges), including the edges of entities that named the merged one; a write to a merged entity stays on it, shows on the kept one and goes back with it on undo; an undone auto-merge doesn't merge again; split copies statements with provenance, retracts the originals, moves the fingerprint with a split-off strong identifier and keeps the two apart; accepting a suggestion whose pair was merged meanwhile closes it; chained merges undo in any order and recompute the schema. The endpoints (`tests/integration/test_api.py`) and the overview's suggestion cards and the entity panel's merge, split and undo controls (vitest, `frontend/src/features/entities/`) are covered too.
- GRAPH-006: the same LEI (LegalEntity in one case, Company in the other) and the same IMO link both cases without merging them; people with one email (any case) match, a Person and a Company with one email don't, companies with different LEIs don't on a shared email, and accounts never match on email; entities known only from AI proposals, whose email or LEI was retracted, or whose IMO is still a proposal match nothing (the fingerprint follows live values); the cap applies after filtering and says when it cut; accounts sharing an email take no room under it; a merged cluster matches as its root, also when asked about the merged member. (`tests/integration/test_crosscase.py`; endpoints in `tests/integration/test_api.py`; the overview notice and the entity panel's "In other cases" links in vitest, `frontend/src/features/entities/` and `frontend/src/features/graph/`.)
- AI-001: `proposed` statements don't appear in the graph endpoint until accepted.
- GRAPH-005: the `source` and `since` filters keep only entities with a matching live statement, the walk doesn't cross an edge made by a filtered-out source, the root always stays, and interval entities are edges, never nodes. The graph view sends the filters and merges expanded neighbourhoods (vitest, Cytoscape mocked).
- GRAPH-007: an image entity with its evidence hash offers the image adapters and its URL the URL adapters, each with an input `POST .../jobs` accepts; every adapter's `[pivot]` names a field of its input.
- AI-001/002 (`tests/integration/test_ai_extract.py`, `ai_extract/test_adapter.py`, with a scripted model): extraction from a captured page and from a note; proposal-only entities stay out of entity lists; every statement carries model, prompt version and a quote equal to `text_content[start:end]`; values whose quote isn't in the text or doesn't state them, values FtM can't hold, unoffered schemata and links to undefined refs are dropped, not stored; accepting a link brings its entities along and makes the edge; partial accept with an edit stores the operator's value with the same evidence and rejects the rest; reject keeps the rows; links to entities that failed to emit are left out; extracting twice gives the second run its own proposals and skips values already live; accepting a link to a rejected entity is refused (409) and an empty edit is refused (422); a `disabled` case refuses extraction, a case switched to `disabled` after the job is queued or between two chunks sends nothing more and fails the run, and a `local_only` case without a local model fails the run instead of using Claude.
- AI-003/004/002 (`tests/integration/test_ai_summary.py`, `ai_summary/test_adapter.py`, `ai_suggest/test_adapter.py`, with a scripted model; `frontend/src/features/case-ai/`): the case file numbers every live statement and note, names linked entities, leaves out open proposals and defuses its own delimiter in data; `read_case` (`tests/integration/test_findings.py`) keeps links first under the statement cap, caps entities and notes and counts the rest, shows a merged entity on its root, offers noisy runs only when the case allows them, offers a failed run again but not a queued or finished one, and is refused to non-`ai` adapters; a local model's context shrinks the case file, Ollama is sent `num_ctx` and refuses a prompt that wouldn't fit (`tests/unit/test_ai.py`); an open question citing only made-up references is dropped; entities, notes and runs past `max_chars` are left out whole; a summary point citing nothing the case file holds is dropped and unknown references are listed; each citation names its statement, entity and evidence item, or note; suggestions name only runs on offer, each once, at most `max_suggestions`, with the job input that starts it; a run that has happened leaves the offer, and with nothing on offer the model isn't asked; a suggestion's job shows on it once started; both refuse a `disabled` case (409). The overview's cards show the AI draft badge, link each citation to its entity or the notes, run a suggestion with its input, won't run one that is off or noisy without noisy actions, mark a noisy one with a fixed badge and confirm before running it, and follow a started run until it finishes.
- GRAPH-002: an adapter's emits carry adapter, run, evidence, time and confidence; a repeat emit moves `last_seen` instead of adding a row; retraction removes the derived edge but keeps the statement; bad values raise instead of being dropped.

### Search
- CORE-007: entities are found by their live statements, with the matching values as the snippet; retracted values, AI proposals, merged entities and entity references are not found. (`tests/integration/test_search.py`)
- MV-009 / GRAPH-001 (M2.13): "Add to graph" writes one `HdWebResult` per page of a fused group, each hit citing its engine run and results page, the thumbnail pHash citing the `media_thumbs` copy; fusion then marks the group as in the graph, and repeating it adds no statements. `capture_page` emits the `HyperText` and the `HdWebResult` it documents, citing the manifest. (`tests/integration/test_fusion.py`, `capture_page/test_adapter.py`, `frontend/src/features/search/search.test.tsx`)
- CORE-007: one query finds a note, OCR text (Cyrillic and Arabic as written), a WebVTT transcript (English stemmed, timings left out) and a job result, each with its case and a highlighted snippet; OCR results are found once, as evidence; the case and kind filters, pages and the cursor work; tombstoned evidence is never found; `heimdall search reindex` makes older text evidence searchable. (`tests/integration/test_search.py`, `tests/integration/test_api.py`, `tests/unit/test_search_text.py`; the Search screen in `frontend/src/features/global-search/`)

### Media / fusion
- MV-002: a 60 s test video with 3 known scene cuts → frames include each scene; near-identical frames are dropped (phash ≤ 6). (`media_keyframes/fixtures/2026-10-04_four_scenes.mp4`, through real ffmpeg; CI installs it.) pHash is cross-checked against `imagehash` when it changes.
- MV-001: `media_crop` cuts a box (in displayed pixels, after EXIF orientation) into derived PNG evidence and refuses boxes that don't fit; a job with `each` runs every adapter on every item (`tests/integration/test_jobs.py`); the workspace (frame picking, crop, engine switches, live per-engine results, capture) is covered by vitest (`frontend/src/features/search/`).
- MV-014: an image, the same bytes in another case, a re-encoded crop (distance 4), a wider crop (distance 10), an unrelated image, a text file and a deleted copy → only the first three flag each other at the default threshold; `max_distance` widens or narrows it; matches are capped per item, closest first (`tests/integration/test_neardup.py`, through real Postgres). The evidence page badge and match list are covered by vitest (`frontend/src/features/evidence/`).
- MV-004/005: golden fusion set, a JSON of hits from 3 engines × 3 frames with known overlaps → expected groups and ranking order. The **golden set is versioned**, and scoring changes must update it deliberately. (`tests/unit/fusion_golden.json` with `tests/unit/test_fusion.py`: URL variants, the pHash threshold, transitive merges, weights, ties.) End to end: engine runs add `media_thumbs` runs to the job, each thumbnail once per case (also when its bytes sit at two URLs), and `/api/fusion` merges pages by pHash; `/api/thumbs` serves only the case's copy (`tests/integration/test_fusion.py`). `media_thumbs` skips non-images, oversized bodies and internal redirects (`media_thumbs/test_adapter.py`). The fused view (score parts, merged pages, proxied thumbnails, filters) is covered by vitest (`frontend/src/features/search/`).
- MV-007: metadata of a fixture JPEG with GPS → GPS shown; a fixture video with creation_time → parsed. (`media_metadata/fixtures/2026-10-10_gps.jpg` and `2026-10-10_phone_style.mov`, through real ExifTool and ffprobe; CI installs both.)
- MV-016: a fixture sign in English, Russian and Arabic → all three lines read in order; a frame without text → no text and no evidence; a 320 px keyframe is enlarged and its line boxes stay in its own pixels. (`media_ocr/fixtures/2026-10-10_street_sign.jpg`, through real Tesseract with the eng, rus and ara data; CI installs them.)
- AI-005: English speech (espeak-ng) in an Ogg and under an MP4 picture → detected as `en`, the words read, segments start after the leading second of silence; the transcript is WebVTT derived evidence with model and parameters in its `transform`; a video without audio and a run without speech give an empty result and no evidence. (`media_transcribe/fixtures/2026-10-10_harbour_speech.*`, through real ffmpeg and a real Whisper `tiny` model that CI downloads and caches, `HEIMDALL_TEST_WHISPER_MODEL`; without it locally those two tests skip and the rest use a stand-in engine.)

### Browser adapters
- Challenge detection: a fixture page containing the challenge selector → `needs_human` emitted; after the fixture switches to results, the run resumes.
- Consent dismissal fixture.
- Selector version bump: changing `selectors.yaml` without bumping `version` fails a lint test. (`tests/unit/test_browser.py`, against each adapter's `selectors.lock`)
- Runtime (`tests/integration/test_browser.py`, real runner and headless Chromium): a profile is leased to one run at a time and keeps its state between runs; `Blocked` and repeated failures recycle it; a challenge sets the run to `needs_human` and it succeeds after resume; the Chromium version is the run's `tool_version`. CI installs Chromium with `playwright install --with-deps chromium`.

### Geo
- GEO-002: an aisstream stub server drops the connection → the collector reconnects with backoff and re-subscribes with the current AOIs.
- GEO-001: source fallback when the primary returns 5xx; the rate limit per source is respected.
- GEO-007: a synthetic track entering an AOI produces exactly one alert.

### Geolocation workbench
- GEO-010: an investigation opens only on a live image or video of its case, with the configured budget and an `open` step; clue types and constraint kinds match 13 §5.3/§5.4 exactly (`tests/unit/test_geoint_types.py` reads the doc), and malformed constraint values (country codes, unclosed rings, out-of-range bands and coordinates) are refused; trail `seq`s are gapless.
- GEO-010/011: a scripted `ai` adapter writes clues, candidates (point and polygon through PostGIS), scores, eliminations, a step and usage through `ctx.geoint`; reading another case's investigation fails the run and writes nothing (`tests/integration/test_geoint.py`).
- GEO-012: confirming writes an operator `HdGeolocation` (point and radius, or an area's centroid) on the subject's media entity, reusing it when the case has one, and makes the investigation refuse the agent's writes; a closed investigation refuses the operator's too.

### Security
- Unauthenticated access to every non-public route → 401 (generated from the OpenAPI route list).
- Secrets redaction: logging a settings object containing a SecretStr never prints its value.
- An egress route that's down → adapters needing it fail closed (no direct connection attempted; asserted with a socket guard).

## 4. End-to-end flows (Playwright Test)

0. **M0 smoke** (`frontend/e2e/smoke.spec.ts`, run with `scripts/e2e-smoke.sh`): a throwaway compose stack with a seeded operator → log in with TOTP → create a case → upload a file → its SHA-256 matches → a `demo_echo` job streams to Succeeded.
1. Log in with TOTP → create a case → upload a video → frames appear → select 3 → reverse search with stubbed engines → fused results show the expected top group → capture a page → evidence appears with its hash.
2. Username sweep (stubbed Maigret JSON) → accounts in the graph → expand → run a pivot from an entity.
3. A CAPTCHA handoff flow: a browser run waiting for the operator → **Open live browser** → noVNC connects and renders the real browser → **Resume job** → succeeded (`frontend/e2e/handoff.spec.ts`, using `browser_warmup` until engine adapters exist).
4. Export the case → download the ZIP → `verify_export.py` passes.

## 5. Live canaries

- One canary per adapter, with a stable, well-known input. Example: reverse image search of a famous public-domain photo expects ≥1 result from a known domain (e.g. wikimedia.org); `ti_crtsh` for `example.com` expects ≥1 certificate.
- A canary is a `@pytest.mark.live` test in the adapter's `test_adapter.py`. Adapters with no external source (the media tools, `media_crop`) still have one: it runs the installed tool on the committed fixture, so a tool upgrade (06 §9) that breaks it shows up the same way.
- `scripts/run_canaries.py [adapter…]` runs them on the host from the dev checkout (the images carry no test tools), one `pytest -m live` per adapter, and records each outcome through `heimdall canaries record` in the api container (`--record local` uses `uv run heimdall` with `HEIMDALL_DB__URL` set; `--record none` only runs them). Outcomes go to `core.setting` under `canary:<adapter>`, which `GET /api/adapters` and the adapter health page show (CORE-012). A run whose live tests were all skipped (e.g. a missing key) is recorded as skipped and neither clears nor extends a failure streak.
- It alerts on two consecutive failures: the adapter shows "Canary failing", and the script prints an `ALERT` line and exits 2 (1 when a canary failed once, 0 otherwise), so a cron job mails it.
- A failing canary is the trigger for the "broken adapter" runbook procedure ([10 §5](10-runbook.md)).

## 6. AI evaluation (AI-007)

- Corpus: `backend/tests/ai_eval/corpus/` with 30 short fictional documents (news articles, profile pages, a company page as HTML, registry and WHOIS extracts, a podcast transcript as WebVTT, an interview, OCR text, an operator note, a social thread, and two with nothing to extract) and the expected FtM entities and relations in `expected.jsonl`. The file format is described in `heimdall/ai_eval/corpus.py`. An expected entity lists the schemata it may fairly take (a company named only by name can be a Company or an Organization) and its identifying values (name, username, domain, IP, IMO); things a careful reader may or may not take from the text (a city named in passing, a link the text only implies) are marked `optional` and count neither way.
- Running: `python scripts/ai_eval.py` (or `cd backend && uv run heimdall ai-eval`) sends each document to the configured model exactly as `ai_extract` would (same prompt, chunking and rate limit; the source description comes from `ai_extract`'s own `describe_source`, given the origin and URL each document records; `--policy local_only` for Ollama, `--prompt-version N` for a new prompt) and prints the metrics next to the baseline. `--out` writes every document's misses, false positives and bad citations. Exit code 0 means the gate passes, 1 that it doesn't, 2 that the eval couldn't run.
- Metrics: entity precision/recall per schema, relation precision/recall per schema, and **citation validity** (every proposed statement's cited span actually contains the value). Entities and relations are scored on what the adapter would propose, after it drops values whose quote isn't in the text; citation validity is scored on the model's raw answer. Precision is counted under the proposed schema and recall under the expected entity's first schema, so a company proposed as an Organization is not a Company miss. A proposal matches an expected entity when its schema is one of the allowed ones and one of its identifying values equals one of the expected names (case and whitespace folded). A second proposal for the same thing is a false positive. Relations match on schema and the entities at both ends; Family, Associate and UnknownLink match either way round.
- Thresholds before a prompt or model change can merge: entity precision ≥ 0.85, citation validity ≥ 0.95, and no drop of more than 0.05 on any metric versus the stored baseline (`backend/tests/ai_eval/baseline.json`). Per-schema metrics are compared only where both runs have at least 5 items behind them. A document whose call fails (after one retry for rate limits and timeouts) fails the gate.
- Baseline: `--update-baseline` stores the run's totals, the model and prompt that produced them and a SHA-256 of the corpus, only for a whole-corpus run with no failed documents. A run that fails the gate against an existing baseline is not stored unless `--accept-regression` is given. A baseline from a different corpus (`expected.jsonl` or a document edited) isn't compared, and the gate fails until a new one is stored. Store a new baseline in the same PR as an accepted prompt, model or corpus change; a CI test checks that a stored baseline names the latest `extract_entities` version and the current corpus.
- CI: `tests/ai_eval/test_eval.py` checks the corpus (every expected first name is in its text, ids and links resolve), scores a perfect answer built from `expected.jsonl` as 1.0 everywhere, and covers the scoring rules and the gate, with no model. `test_live.py` runs the eval against the hosted model under `-m live`.

## 7. CI pipeline

`lint → unit → contract → integration → (e2e on label/nightly)`. Any failure blocks merging. Coverage target: 80% lines on `core`, `evidence`, `graph`, `fusion`; adapters are covered by contract tests rather than a percentage.
