# 02 — Architecture

Version 0.1 · 2026-10-03. The decisions referenced here live in [adr/](adr/).

## 1. Architectural style

Heimdall is a **modular monolith with separate worker processes** ([ADR-0007](adr/0007-modular-monolith.md)). The Python codebase is a single package (`heimdall`) that is deployed as several processes (API, worker, browser worker, collector) from the same image or closely related images. It is not split into microservices: one operator, one machine, and agent-built code all favour one codebase with clear module boundaries.

**The backend is being rewritten in Rust** ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md), 2026-12-18): one cargo workspace built bottom-up beside the Python package, which is frozen as the reference and replaced in one switch (gate G3 in [09](09-roadmap.md)). Until a port card rewrites a section of this document, what it says about Python describes the reference the Rust crates must match. The Rust stack is in §4.1 and the workspace, its layers and its rules in §5.1.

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
| Geometry | GEOS (the library shapely wraps) through the `geos` crate, built from source and linked statically, pinned to GEOS 3.14.1 so shapes match the Python reference vertex for vertex; building it needs cmake and a C++ compiler | card R12 |
| Entity schema | FollowTheMoney (`followthemoney` Python lib) + Heimdall extensions | [0005](adr/0005-followthemoney-entity-schema.md) |
| Evidence storage | Content-addressed filesystem behind a `BlobStore` interface | [0009](adr/0009-content-addressed-evidence-store.md) |
| Media | ffmpeg/ffprobe (keyframes via its scene score, ADR-0015), ExifTool, yt-dlp, pHash in `heimdall.core.imaging` (numpy + Pillow), Tesseract, faster-whisper (transcription, ADR-0018) | 0003, [0015](adr/0015-keyframes-with-ffmpeg-select.md), [0018](adr/0018-transcription-with-faster-whisper.md) |
| LLM | Provider abstraction: Anthropic Claude API (default), Ollama (local) | [0010](adr/0010-llm-provider-abstraction.md) |
| Frontend | TypeScript, React, Vite, TanStack Query/Router/Table, Tailwind v4 | 0003 |
| UI components | shadcn/ui (Base UI primitives), lucide icons, bundled Fontsource fonts; design in [12](12-ui-design.md) | [0011](adr/0011-shadcn-ui-component-layer.md) |
| Graph view | Cytoscape.js (switch to Sigma.js if cases exceed ~5k visible nodes) | 0003 |
| Map | MapLibre GL JS + deck.gl (tracks, heatmaps) | 0003 |
| Lint / types / tests | ruff, pyright, pytest; eslint, tsc, vitest, Playwright Test | [08](08-test-plan.md) |

### 4.1 Rust backend (ADR-0043)

What replaces the backend rows above, crate by crate. Everything else in the table (database, evidence store, media tools, frontend) stays.

| Layer | Choice | Decided in |
|-------|--------|------------|
| Language and build | Rust (toolchain pinned in `rust-toolchain.toml`), one cargo workspace, dependency versions declared once in the root `Cargo.toml` | [0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md) |
| API | axum, with the OpenAPI document generated from the route declarations (utoipa); the frozen `frontend/src/api/openapi.json` is the contract | 0043 |
| Database access / migrations | sqlx: queries checked against the schema at build time (`.sqlx/` holds the committed check data), SQL migrations under `migrations/` starting from one baseline equal to Alembic's head, no ORM | [0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md) |
| Jobs | Runs claimed from Postgres (`FOR UPDATE SKIP LOCKED`, `NOTIFY`); Redis stays for rate-limit buckets and event pub/sub | [ADR-0044](adr/0044-runs-claimed-from-postgres.md) (card R18) |
| HTTP out | reqwest, built only in `heimdall-egress` | 0043 |
| RFC 3161 tokens | Read by a small DER reader in `heimdall-evidence`; signatures and certificate paths checked by `rustls-webpki` on aws-lc-rs, which reqwest's TLS already brings in (RustCrypto's `cms` and `x509-tsp` had only release candidates for the current `der`) | card X.3 |
| Browser automation | Playwright's own Node driver through `playwright-rs`, one driver and one Chromium per run, only in `heimdall-browser`; Chromium installed by that driver | [0046](adr/0046-browser-runtime-playwright-rs.md) (card R25) |
| Entity schema | FollowTheMoney's schema files read by `heimdall-ftm` (no Python library in the process) | card R3 |
| LLM | The provider trait of ADR-0010; Claude's Messages API written by hand on `heimdall-egress`'s client, matching what the Python SDK sends (an `anthropic` crate would turn on serde_json's `preserve_order` for the whole workspace) | card R10 |
| File types | The system libmagic through the `magic` crate, as python-magic uses it (build needs `libmagic-dev`, the image `libmagic1`) | card R8 |
| Logging | `tracing`, written as JSON lines with secret redaction by `heimdall-core` | card R0 |
| Python that remains | Separate programs under `tools/py/`, each in its own hash-locked environment, started by the adapter SDK's tool kit, JSON in and out: yt-dlp, Maigret, Sherlock, a transcription CLI around faster-whisper (`heimdall-transcribe`). The tools image (`deploy/images/tools.Dockerfile`) holds them with ffmpeg, ExifTool, Tesseract and the Whisper model, and the Rust image is built on it ([`tools/py/README.md`](../tools/py/README.md)) | 0043, card R24 |
| Content Credentials | `heimdall-c2pa` (`tools/c2pa/`), a separate Rust program around the `c2pa` crate with no HTTP client compiled in: linked into the backend, that crate would turn on serde_json's `preserve_order` for the whole workspace ([`tools/c2pa/README.md`](../tools/c2pa/README.md)) | card W1.5 |
| Lint / types / tests | rustfmt, clippy (warnings are errors), `cargo test`, `cargo deny`, `cargo xtask check-layers` | [08 §8](08-test-plan.md) |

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

### 5.1 Rust workspace (ADR-0043)

```
heimdall/
├── Cargo.toml                 # the workspace: members, shared dependency versions, lints
├── Cargo.lock
├── rust-toolchain.toml        # pinned toolchain
├── clippy.toml                # the two build-time rules below
├── deny.toml                  # cargo-deny: licences, sources, advisories
├── crates/                    # platform crates, ONE DIRECTORY PER CRATE (table below)
│   └── heimdall-core/
├── adapters/                  # ONE CRATE PER ADAPTER: heimdall-adapter-<area>-<source>
├── migrations/                # SQL migrations run by sqlx: 0012_baseline.sql, then one file per change (ADR-0045)
├── .sqlx/                     # what sqlx learned about each checked query; refreshed with `cargo sqlx prepare --workspace`
├── tools/py/                  # the Python that remains, each tool with its own locked environment (card R24)
├── tools/c2pa/                # heimdall-c2pa, the Content Credentials reader: its own workspace and lock file (card W1.5)
├── xtask/                     # `cargo xtask check-layers`
├── scripts/rust_parity/       # fixture generators: the Python reference writes what the crates must match
└── backend/                   # the Python reference, frozen; deleted at gate G3
```

**Crate layers.** A crate depends only on crates in lower layers, in its dependencies and its dev-dependencies alike, so each crate builds and tests without anything above it. One card builds one crate.

| Layer | Crate | Holds | Replaces in Python |
|-------|-------|-------|--------------------|
| 0 | `heimdall-core` | Settings from the same `HEIMDALL_` variables, typed adapter errors, ULIDs, canonical JSON, logging with secret redaction, the vault, evidence reference types | `core/` config, errors, ids, canonical, logging, vault; `evidence/types.py` |
| 1 | `heimdall-store` | Postgres pool, migrations and their runner (`run`, `adopt`, `status`), transactions, the audit log and its hash chain, scratch databases for tests | `alembic/`, `audit/`, session setup |
| 1 | `heimdall-egress` | The only place an HTTP client is built: routes, proxies, fail closed. The Redis token bucket | `core/egress.py`, `core/ratelimit.py` |
| 1 | `heimdall-ftm` | FollowTheMoney schema loaded from its YAML, the `Hd*` extension, property cleaning, entity ids, captions | the `followthemoney` library, `graph/model.py`, `props.py`, `normalize.py` |
| 1 | `heimdall-imaging` | Perceptual hash, crops, re-encode without metadata, thumbnails, tile maths, sun position | `core/imaging.py`, `solar.py`, `tilemath.py`, `ai/images.py` |
| 1 | `heimdall-http` | Problem responses, request parameters checked with FastAPI's and pydantic's errors, session and CSRF guard (the session store is a trait `heimdall-auth` implements), security headers and fallbacks, pagination and cursors, SSE helper, OpenAPI helpers | `api/deps.py`, `problems.py`, the middleware and catch-all of `api/app.py` |
| 1 | `heimdall-geoint-types` | Clue, constraint and candidate types, closed vocabularies | `geoint/types.py`, `vocab.py` |
| 1 | `heimdall-contract` | The recorded exchanges of the Python API (every route, ids and timestamps as variables) and the test harness that replays them against any base URL and reports each difference | new; recorded by `scripts/rust_parity/contract_api.py` |
| 2 | `heimdall-evidence` | Blob store, capture with hash before rename, integrity check, tombstone delete, trusted timestamps (EVD-006), routes | `evidence/` |
| 2 | `heimdall-graph` | Statements, `emit_entity`, edges, queries, resolution, proposals, cross-case matches, entity streams in and out, routes | `graph/` (rest) |
| 2 | `heimdall-ai` | Provider trait, Claude, Ollama, conversations with tools, versioned prompts, policy, secret guard, spend ledger and caps | `ai/` |
| 2 | `heimdall-auth` | Argon2id, TOTP, server-side sessions, CSRF, routes | `auth/` |
| 2 | `heimdall-solver` | The constraint solver and its bundled layers, pure and offline | `geoint/solver.py`, `geoint/data/` |
| 2 | `heimdall-adapter-sdk` | The `Adapter` trait, the run context traits, manifest, events, the tool kit for external programs, browser, case and reverse-image kits, the test kit | `adapters/base.py`, `testing.py`, `*_kit.py`, `registry.py` |
| 3 | `heimdall-geoint` | Investigations, clues, candidates, steps, skills registry and lint, routes | `geoint/` (rest) |
| 3 | `heimdall-cases` | Cases, notes, global search, routes | `cases/`, `search/` |
| 3 | `heimdall-fusion` | Cross-engine result fusion, routes | `fusion/` |
| 3 | `heimdall-maps` | Basemap fetch, PMTiles extract, imagery tile service and cache, routes | `maps/` |
| 3 | `heimdall-browser` | Leased profiles, Chromium sessions, recycling, live view relay | `browser/` |
| 4 | `heimdall-jobs` | Job and run model, claiming runs, retries, timeouts, cancel, events, the run context implementation, post-run hooks, routes | `jobs/` except the agent |
| 4 | `heimdall-adapters` | The adapter catalogue: the one list of compiled-in adapters (`registry()`), and each adapter crate re-exported under its adapter name (`heimdall_adapters::ai_extract`) | `Registry.discover()` |
| 4 | `heimdall-timeline` | Time claims about each media item of a case, their trust and conflicts, the best estimate of when it was made (MV-018); the media of one event with their confirmed locations and times (MV-019); routes | new in Rust (W1.4, W1.12) |
| 5 | `heimdall-agent` | Geolocation agent runtime: rounds, tool calls as jobs, autopilot, outside-tool gate, budget; its control routes and its post-run hook | `jobs/agent.py`, `geoint/agent.py` |
| 5 | `heimdall-inbox` | What waits for the operator across cases, what is running and what ended since a given time (UI-007), computed on read; its route | new in Rust (V3a) |
| 6 | `heimdall-worker` | Worker process: queues, the runner with the agent's hook registered | `workers/` |
| 6 | `heimdall-api` | The axum application: mounts each crate's router, serves the SPA, merges the OpenAPI document | `api/app.py`, `state.py` |
| 6 | `heimdall-ai-eval` | Extraction eval, and the geolocation eval: the agent on photos with a known position, tool calls replayed from recordings (13 §10) | `ai_eval/` |
| 7 | `heimdall-cli` | The one binary, `heimdall`: serve, worker, openapi, db, profiles, map, geoint, ai-eval, geoint-eval | `cli.py` |

**Adapter crates** sit beside layer 3. Each depends only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and `heimdall-geoint-types`, and never on another adapter. **`heimdall-adapters` is the only crate that depends on adapter crates.** The three places that need adapters take them from it: the worker and the API get the same registry (the API lists adapters and checks job input against their manifests, as the Python API does), the AI summary and suggestion routes read the adapters' result types, and the eval drives `ai_extract`'s parse code. `heimdall-jobs` and `heimdall-agent` are handed the registry as a value and don't depend on the catalogue, so their tests build without every adapter.

**Why the processes sit above the agent.** The API mounts the agent's control routes (run, next round, pause, resume, cancel, allow) and the worker registers the agent's post-run hook ([ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md): the worker that ends a job starts the next round), so both depend on `heimdall-agent`. The eval will drive agent rounds for the geolocation eval. None of the three depends on another.

**Rules the workspace enforces:**
1. **Layers.** `cargo xtask check-layers` (in CI and pre-commit) reads `cargo metadata` and fails when a crate depends upward or sideways, an adapter depends on anything outside its set, a crate is missing from the table above, or a crate doesn't take the workspace lints. The table lives twice, here and in `xtask/src/layers.rs`; a new crate is added to both in the same change.
2. **Only `heimdall-egress` builds an HTTP client, and only the adapter SDK's tool kit starts a process.** `clippy.toml` disallows the constructors everywhere else, so the build fails. The one crate that owns each rule allows the lint on the line that does it. `heimdall-contract` allows it on one more line: its replay client talks to the API under test at the base URL a test gives, never to a source, so it has no egress route.
3. **Routes live with their domain.** Each domain crate exports a `router()` and its OpenAPI paths; `heimdall-api` mounts them. That keeps one card inside one crate. The exception is the routes that need both jobs and an adapter's result types, which no domain crate can reach: the AI summary and suggestion routes live in `heimdall-api`.
4. **Three wiring lists are shared.** A card adds exactly its own line to one of them, and that line is the only edit it makes outside its crate: an adapter card adds its crate to `heimdall-adapters`; a domain card adds its router to `heimdall-api`; the agent card adds its hook to `heimdall-worker`. If the list's crate isn't on `main` yet, the card leaves the line to that crate's card, which wires everything `main` holds. Two cards that add lines at once keep both.
5. **Adapters never see the database.** They hold a run context, as today. A platform crate that does writes its own SQL with `sqlx::query!` for its own tables and takes a `&mut PgConnection`, so the caller owns the transaction ([ADR-0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md)); a change to a query or a migration refreshes `.sqlx/` in the same commit.
6. **No `unsafe`, no `unwrap` outside tests, no `println!`.** Workspace lints in the root `Cargo.toml`; every crate has `[lints] workspace = true`.
7. **Dependency versions are declared once**, in `[workspace.dependencies]`; a crate writes `name.workspace = true`. The table already holds the set the plan expects and a path entry for each of the 28 crates, so a card that needs neither a new dependency nor a new crate name doesn't touch the root manifest. `Cargo.lock` holds only what existing crates use, so parallel cards do change it: on a conflict take `main`'s `Cargo.lock` and run `cargo check --workspace` to add your crate's entries back.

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

- **Rust (ADR-0043):** `heimdall-core` carries these concerns over unchanged in behaviour: the same `HEIMDALL_` variables and defaults (a value is read by the type of its field; maps, lists and whole sections take JSON), the same error classes and retry policy, ULIDs, the same canonical JSON and timestamp text for hashes, JSON log lines with the same keys and the same redaction rule, and the vault's sealed format. Parity with the Python code is tested against fixtures it wrote (`scripts/rust_parity/core_fixtures.py`, [08 §8](08-test-plan.md)).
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
