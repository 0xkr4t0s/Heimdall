# 02 — Architecture

Version 0.1 · 2026-10-03. The decisions referenced here live in [adr/](adr/).

## 1. Architectural style

Heimdall is a **modular monolith with separate worker processes** ([ADR-0007](adr/0007-modular-monolith.md)). The Python codebase is a single package (`heimdall`) that is deployed as several processes (API, worker, browser worker, collector) from the same image or closely related images. It is not split into microservices: one operator, one machine, and agent-built code all favour one codebase with clear module boundaries.

## 2. System context

```mermaid
flowchart LR
  OP([Operator]) -- browser over localhost / Tailscale --> H[Heimdall]
  H -- browser automation --> SE[Search engines<br/>Google Lens, Yandex, TinEye]
  H -- HTTP APIs --> API[Public / keyed APIs<br/>crt.sh, RDAP, Companies House, GLEIF,<br/>adsb.lol, OpenSky, Copernicus, GDELT, ...]
  H -- WebSocket --> AIS[aisstream.io]
  H -- Tor --> ONION[Onion services / Ahmia]
  H -- HTTPS --> LLM[Claude API<br/>or local Ollama]
  H -- Save Page Now --> ARC[Internet Archive / archive.today]
```

All outbound traffic leaves through the **egress layer** ([06-security-opsec.md](06-security-opsec.md)).

## 3. Containers (deployable units)

```mermaid
flowchart TB
  subgraph host[Single host - docker compose]
    UI[web<br/>React SPA, static files served by api]
    API[api<br/>FastAPI · REST + SSE]
    W[worker<br/>arq · API adapters, media processing,<br/>AI tasks, scheduled jobs]
    BW[browser-worker<br/>arq · Playwright + Chromium in Xvfb<br/>+ VNC for handoff]
    COL[collector<br/>long-running ADS-B / AIS ingest]
    PG[(postgres<br/>PostgreSQL 16 + PostGIS + TimescaleDB)]
    RD[(redis<br/>queues, rate limits, pub/sub)]
    EV[(evidence volume<br/>content-addressed files)]
    TOR[tor<br/>SOCKS proxy]
    OL[ollama<br/>optional local LLM]
  end
  UI --> API
  API --> PG & RD & EV
  W --> PG & RD & EV
  BW --> PG & RD & EV
  COL --> PG & RD
  W -.-> TOR
  BW -.-> TOR
  W -.-> OL
```

| Container | Responsibility | Scaling |
|-----------|----------------|---------|
| `api` | HTTP API, auth, serves the built SPA, streams job events over SSE, enqueues jobs. **Never calls external sources itself.** | 1 |
| `worker` | Runs non-browser adapters (HTTP APIs, CLI tools like Maigret/ExifTool/ffmpeg/yt-dlp), media processing, AI tasks, cron (monitors, integrity checks, dataset refresh). One process per queue: `worker` (`default`), `media-worker` (`media`: downloads, keyframes, OCR, transcription), `ai-worker` (`ai`: entity extraction, M2.7; case summaries and next-step suggestions, M2.10). | 1–N processes |
| `browser-worker` | Runs browser adapters (reverse image engines, page capture, social capture) using persistent Playwright profiles. Serves its display over VNC on the internal network; the API relays it for CAPTCHA handoff. | 1 (concurrency = number of profiles) |
| `collector` | Long-running ingest loops: aisstream.io WebSocket and ADS-B polling for AOIs and watches. Writes to TimescaleDB hypertables. | 1 |
| `postgres` | System of record: cases, jobs, entities, statements, evidence metadata, audit log, time series, geo. | 1 |
| `redis` | arq job queues, central rate-limit token buckets, pub/sub for job progress events, short-lived caches. | 1 |
| `evidence` volume | Content-addressed blob storage (`/evidence/sha256/ab/cd/<hash>`). See [05-evidence-spec.md](05-evidence-spec.md). | — |
| `tor` | SOCKS5 proxy for the Tor egress route. | 1 |
| `ollama` | Optional local LLM and embeddings. | 0–1 |

## 4. Technology stack

| Layer | Choice | ADR |
|-------|--------|-----|
| Backend language | Python 3.12+, managed with `uv` | [0003](adr/0003-tech-stack.md) |
| API | FastAPI, Pydantic v2 | 0003 |
| ORM / migrations | SQLAlchemy 2.x (async) + Alembic | 0003 |
| Jobs | arq (asyncio, Redis-based) | [0006](adr/0006-job-queue-arq.md) |
| Browser automation | Playwright (Python, async) + Chromium, headed in Xvfb | [0002](adr/0002-browser-automation-for-search-engines.md) |
| Database | PostgreSQL 16 + PostGIS + TimescaleDB | [0004](adr/0004-postgres-as-system-of-record.md) |
| Search | Postgres full-text search: generated tsvector columns (`english` + `simple`), GIN indexes | [0019](adr/0019-global-search-with-postgres-fts.md) |
| Entity schema | FollowTheMoney (`followthemoney` Python lib) + Heimdall extensions | [0005](adr/0005-followthemoney-entity-schema.md) |
| Evidence storage | Content-addressed filesystem behind a `BlobStore` interface | [0009](adr/0009-content-addressed-evidence-store.md) |
| Media | ffmpeg/ffprobe (keyframes via its scene score, ADR-0015), ExifTool, yt-dlp, pHash in `heimdall.core.imaging` (numpy + Pillow), Tesseract, faster-whisper (transcription, ADR-0018) | 0003, [0015](adr/0015-keyframes-with-ffmpeg-select.md), [0018](adr/0018-transcription-with-faster-whisper.md) |
| LLM | Provider abstraction: Anthropic Claude API (default), Ollama (local) | [0010](adr/0010-llm-provider-abstraction.md) |
| Frontend | TypeScript, React, Vite, TanStack Query/Router/Table, Tailwind v4 | 0003 |
| UI components | shadcn/ui (Base UI primitives), lucide icons, bundled Fontsource fonts; design in [12](12-ui-design.md) | [0011](adr/0011-shadcn-ui-component-layer.md) |
| Graph view | Cytoscape.js (switch to Sigma.js if cases exceed ~5k visible nodes) | 0003 |
| Map | MapLibre GL JS + deck.gl (tracks, heatmaps) | 0003 |
| Lint / types / tests | ruff, pyright, pytest; eslint, tsc, vitest, Playwright Test | [08](08-test-plan.md) |

## 5. Repository layout

```
heimdall/
├── CLAUDE.md                  # agent instructions (points here)
├── docs/                      # these documents
├── backend/
│   ├── pyproject.toml
│   ├── alembic/
│   ├── heimdall/
│   │   ├── api/               # FastAPI routers, request/response schemas, auth
│   │   ├── core/              # config, logging, ids, errors, egress, rate limiting
│   │   ├── cases/             # case + notes domain logic
│   │   ├── jobs/              # job model, orchestration, events, arq task entrypoints
│   │   ├── browser/           # browser runtime: leased profiles, Chromium sessions, recycling (ADR-0012)
│   │   ├── evidence/          # BlobStore, capture, hashing, integrity, archiving
│   │   ├── graph/             # FtM schema ext, statements, edges, queries (M2.2); entity resolution (M2.3)
│   │   ├── fusion/            # cross-engine result fusion (MV-004/005): hits.py the shared RevImgHit, fuse.py grouping and score
│   │   ├── search/            # global search over notes, evidence text, job results (CORE-007, ADR-0019)
│   │   ├── media/             # metadata, OCR, transcription helpers (pHash is core.imaging)
│   │   ├── ai/                # LLM providers, prompts (versioned), policy, secret guard, spend ledger and caps (AI-011)
│   │   ├── ai_eval/           # extraction eval: corpus loader, scoring, merge gate (AI-007, 08 §6)
│   │   ├── maps/              # the map (13 §8): basemap fetch and PMTiles extract, imagery tile service + cache
│   │   ├── geo/               # AOIs, tracks, imagery, collectors
│   │   ├── geoint/            # geolocation workbench: investigations, solver, skills registry (13, ADR-0030)
│   │   │   ├── solver.py      # constraint solver: candidate space, eliminations, ranking (GEO-012, 13 §4.1); Shapely, offline
│   │   │   ├── data/          # the solver's bundled layers: countries, biomes, left-driving list (11)
│   │   │   ├── vocab.py       # closed lists: clue types, constraint kinds, tools, scene tags, ISO alpha-2
│   │   │   └── registry.py    # loads the operator's skill pack: triage selection, progressive loading, lint, version lock (GEO-013, ADR-0029)
│   │   ├── monitors/          # scheduled monitors + alerts
│   │   ├── adapters/          # ONE DIRECTORY PER ADAPTER (see 04-adapter-spec)
│   │   │   ├── base.py        # Adapter contract
│   │   │   ├── registry.py
│   │   │   ├── geo_streetview/   # street view in web viewers on the warm profiles (GEO-022, 13 §6.2)
│   │   │   ├── revimg_google_lens/
│   │   │   ├── revimg_yandex/
│   │   │   ├── ti_crtsh/
│   │   │   └── ...
│   │   └── workers/           # process entrypoints: worker, browser_worker, collector
│   └── tests/
├── frontend/
│   ├── package.json
│   ├── components.json        # shadcn/ui config
│   ├── e2e/                   # Playwright Test against the compose stack
│   └── src/
│       ├── index.css          # Tailwind + theme tokens (12-ui-design §3)
│       ├── routes/            # file-based routes (TanStack Router); thin, import from features/
│       ├── api/               # generated OpenAPI client (gen/) + setup, errors, infinite queries
│       ├── features/          # cases, graph, map, geolocate, evidence, jobs, media, ...
│       ├── components/
│       │   ├── ui/            # shadcn/ui generated components (owned code)
│       │   └── ...            # Heimdall components: StatusBadge, DataTable, AppShell
│       ├── hooks/             # use-density, use-mobile, ...
│       └── lib/               # utils (cn), preferences
├── deploy/
│   ├── docker-compose.yml
│   ├── docker-compose.dev.yml
│   ├── images/                # Dockerfiles: backend, browser-worker
│   └── .env.example
└── scripts/                   # dev helpers (seed, fixtures refresh, canary run)
```

**Module dependency rule:** `api` → domain modules (`cases`, `jobs`, `graph`, `evidence`, …) → `core`. `jobs` → `browser` → `adapters`: the runner opens browser sessions for browser adapters, and adapters only see the `BrowserSession` protocol from `adapters.base`. Adapters depend only on `adapters.base`, the shared `adapters.browser_kit` helpers, `core`, and the domain *interfaces* (`evidence.capture`, `graph.emit`). Adapters never import `api` or `browser`, and never import each other. `ai_eval` sits beside `jobs`: it drives the `ai_extract` parse code with a provider, the way the job runner would. `geoint` (MG.2) sits between `adapters` and the other domains: its service uses cases, evidence and the graph (a confirmed location is an `HdGeolocation`), and adapters may import only `geoint.types`, never its service or models. The geolocation agent runtime (MG.7a, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) therefore lives in `jobs` (`jobs/agent.py`): it turns rounds and tool calls into jobs, which `geoint` can't reach, and keeps only its database-free rules in `geoint/agent.py`. This rule is enforced with an import-linter contract in CI.

## 6. Key runtime flows

### 6.1 Job lifecycle

1. The UI calls `POST /api/cases/{id}/jobs` with an adapter list (or a *recipe* like `reverse_video_search`) and input.
2. The API validates the input against each adapter's input schema, creates `job` + `adapter_run` rows (status `queued`), and enqueues each run on the right arq queue (`default`, `browser`, `media`, `ai`).
3. The worker picks up a run, acquires a rate-limit token for the source, resolves the egress route, and calls `adapter.run(ctx, input)`.
4. The adapter streams **events** (`progress`, `result`, `evidence`, `entity`, `needs_human`, `log`) through `ctx`. Events are persisted and published on Redis channel `job:{id}`.
5. The API relays events to the UI over SSE (`GET /api/jobs/{id}/events`).
6. When all runs finish, the job is set to `succeeded` / `partial` / `failed` (CORE-004), and post-processing hooks run. Entity resolution doesn't wait for this: it runs with each `emit_entity` (03 §5, ADR-0022). A succeeded engine run first adds a `media_thumbs` run to its job for fusion (ADR-0021); fusion itself is computed when `GET /api/fusion/{job_id}` is read.

### 6.2 Reverse video search (MV-001)

```mermaid
sequenceDiagram
  participant UI
  participant API
  participant W as worker (media)
  participant BW as browser-worker
  participant F as fusion
  UI->>API: upload video / URL
  API->>W: job: media.ingest (yt-dlp if URL) → evidence
  W->>W: keyframes (scene detect + interval) → phash dedup → evidence (derived)
  W-->>UI: frames ready (SSE)
  UI->>API: selected frames (+crops), engines
  loop each frame × engine
    API->>BW: adapter_run revimg_<engine>(frame)
    BW-->>UI: per-engine results stream (SSE)
  end
  BW->>F: all runs done
  F->>F: normalise → group by canonical URL + result-image phash → score
  F-->>UI: fused result groups
```

### 6.3 Browser challenge handoff (UI-003)

When an adapter detects a CAPTCHA or interstitial (via per-engine `challenge` selectors), it emits `needs_human` and pauses (default wait up to 10 min). The jobs panel shows **Open live browser**. The hand-off page asks the API for a one-time token (`POST /api/runs/{id}/handoff`) and opens noVNC over `WS /api/runs/{id}/live-view`, which the API relays to x11vnc on the browser worker's display ([ADR-0013](adr/0013-live-view-through-the-api.md)). The operator solves it and clicks **Resume job**, the adapter re-checks the page (giving a solved CAPTCHA a few seconds to redirect) and continues, and the profile's cookies persist for later runs.

### 6.4 Continuous collection (GEO-001/002)

The collector reads the active AOIs and watches from Postgres every 60 s. The AIS loop keeps one aisstream subscription whose bounding boxes and MMSI filter are rebuilt when AOIs change. The ADS-B loop polls area endpoints per AOI at each source's rate limit and falls back to the next source on error. Points go into `geo.aircraft_position` / `geo.vessel_position` hypertables. Monitors (GEO-007) evaluate on new points.

## 7. Cross-cutting concerns

- **Configuration:** `pydantic-settings`. Environment variables are prefixed `HEIMDALL_`. Per-adapter config is under `HEIMDALL_ADAPTER__<NAME>__<KEY>`. Defaults live in each adapter's `adapter.toml`.
- **IDs:** ULIDs for all internal records. Entity IDs follow the FtM convention (stable hashed IDs; see [03](03-data-model.md)).
- **Time:** all timestamps are stored as UTC `timestamptz`. The UI shows local time with UTC on hover.
- **Errors:** adapters raise typed errors (`RateLimited`, `Blocked`, `ChallengeRequired`, `SourceUnavailable`, `ParseError`, `InvalidInput`, `Timeout`). The job layer maps them to retry policy (retry `RateLimited`/`SourceUnavailable`/`Timeout` with backoff; never auto-retry `Blocked`).
- **Logging:** `structlog` JSON. Every line in a run carries `job_id`, `run_id`, `adapter`. Secrets are redacted by a logging filter.
- **Rate limiting:** a Redis token bucket per *source key* (e.g. `yandex`, `adsb.fi`), shared by all workers (NFR-005).
- **Egress:** `core.egress.route_for(adapter)` returns the proxy settings. httpx clients and Playwright contexts are built from it. Nothing creates an HTTP client outside this helper.

## 8. Deployment

- `deploy/docker-compose.yml` defines all containers. Volumes: `pgdata`, `evidence`, `browser-profiles`, `redis`.
- The API is published only on `127.0.0.1:8080` by default; it's the only published port (the live view goes through it, ADR-0013). Remote access goes through Tailscale or an SSH tunnel, never a public port.
- Images: `heimdall-backend` (api, worker, collector; includes ffmpeg, exiftool, tesseract, yt-dlp, faster-whisper with its `small` model, maigret, sherlock) and `heimdall-browser` (adds Playwright's Chromium, Xvfb, x11vnc and fonts). Both are targets (`backend`, `browser`) of `deploy/images/backend.Dockerfile`, so they share one source tree and dependency set.
- The browser worker runs with `shm_size: 1gb` and the seccomp profile `deploy/seccomp/chromium.json` so Chromium's sandbox works ([ADR-0012](adr/0012-browser-runtime.md)).

## 9. Quality attributes → tactics

| Attribute | Tactic |
|-----------|--------|
| Fault isolation (NFR-003) | Every adapter run is a separate arq task with a timeout. Browser contexts are recycled after failures. |
| Evolvability (NFR-011) | Adapter contract plus registry. Selectors and config live in data files. |
| Trust (G3) | Content-addressed evidence, statements with provenance, append-only audit. |
| Cost (G4) | Free sources and browser adapters by default. Keyed adapters are switched off until a key is configured. |
