# 02 — Architecture

Version 0.1 · 2026-10-03. The decisions referenced here live in [adr/](adr/).

## 1. Architectural style

Heimdall is a **modular monolith with separate worker processes** ([ADR-0007](adr/0007-modular-monolith.md)). One cargo workspace builds one binary (`heimdall`) that is deployed as several processes (API, workers, browser worker, collector) from the same image or closely related images. It is not split into microservices: one operator, one machine, and agent-built code all favour one codebase with clear module boundaries.

The backend was first written in Python and rewritten in Rust crate by crate ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)); gate G3 switched the deployment and deleted the Python package (card R26, 2026-12-22). It stays readable in the history at commit `03de00c` ([scripts/rust_parity](../scripts/rust_parity/README.md)). Where these documents still name a Python module, they name the origin of a behaviour the Rust crate in the table of §5.1 kept.

## 2. System context

```mermaid
flowchart LR
  OP([Operator]) -- browser over localhost / Tailscale --> H[Heimdall]
  H -- browser automation --> SE[Search engines<br/>Google Lens, Yandex, TinEye]
  H -- HTTP APIs --> API[Public / keyed APIs<br/>crt.sh, RDAP, Companies House, GLEIF,<br/>adsb.lol, OpenSky, Copernicus, GDELT, ...]
  H -- WebSocket --> AIS[Open Waters AIS]
  H -- Tor --> ONION[Onion services / Ahmia]
  H -- HTTPS --> LLM[Claude API,<br/>a coding subscription<br/>or local Ollama]
  H -- Save Page Now --> ARC[Internet Archive / archive.today]
```

All outbound traffic leaves through the **egress layer** ([06-security-opsec.md](06-security-opsec.md)).

## 3. Containers (deployable units)

```mermaid
flowchart TB
  subgraph host[Single host - docker compose]
    UI[web<br/>React SPA, static files served by api]
    API[api<br/>axum · REST + SSE]
    W[worker<br/>API adapters, media processing,<br/>AI tasks, scheduled jobs]
    BW[browser-worker<br/>Playwright + Chromium in Xvfb<br/>+ VNC for handoff]
    COL[collector<br/>long-running ADS-B / AIS ingest]
    PG[(postgres<br/>PostgreSQL 16 + PostGIS + TimescaleDB)]
    RD[(redis<br/>rate limits, pub/sub)]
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
| `collector` | Long-running ingest loops: a WebSocket to an AIS network and ADS-B polling for AOIs and watches. Writes to TimescaleDB hypertables. | 1 |
| `postgres` | System of record: cases, jobs (the run queues too, ADR-0044), entities, statements, evidence metadata, audit log, time series, geo. | 1 |
| `redis` | Central rate-limit token buckets, pub/sub for job progress events, short-lived caches. | 1 |
| `evidence` volume | Content-addressed blob storage (`/evidence/sha256/ab/cd/<hash>`). See [05-evidence-spec.md](05-evidence-spec.md). | — |
| `tor` | SOCKS5 proxy for the Tor egress route. | 1 |
| `ollama` | Optional local LLM and embeddings. | 0–1 |

Outside compose, on the operator's computer, runs **`heimdall-helper`** (optional, `tools/helper/`, [ADR-0062](adr/0062-coding-agent-behind-a-local-helper.md)). It holds the access to Docker that no container above has, dials out to `api` and does a fixed list of actions in containers of its own, which share no network with these. One kind answers AI runs with the operator's own Claude Code, Copilot or Grok subscription (AI-014). Another runs Claude Code on a copy of the source for the **Code** panel ([06 §11](06-security-opsec.md#11-coding-agent-and-local-helper-ai-016-nfr-013)).

## 4. Technology stack

| Layer | Choice | ADR |
|-------|--------|-----|
| Backend language and build | Rust (toolchain pinned in `rust-toolchain.toml`), one cargo workspace, dependency versions declared once in the root `Cargo.toml` | [0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md) |
| API | axum, with the OpenAPI document generated from the route declarations (utoipa); the committed `frontend/src/api/openapi.json` is the contract | 0043 |
| Database access / migrations | sqlx: queries checked against the schema at build time (`.sqlx/` holds the committed check data), SQL migrations under `migrations/` starting from one baseline, no ORM | [0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md) |
| Jobs | Runs claimed from Postgres (`FOR UPDATE SKIP LOCKED`, `NOTIFY`); Redis stays for rate-limit buckets and event pub/sub | [0044](adr/0044-runs-claimed-from-postgres.md) |
| HTTP out | reqwest, built only in `heimdall-egress` | 0043 |
| RFC 3161 tokens | Read by a small DER reader in `heimdall-evidence`; signatures and certificate paths checked by `rustls-webpki` on aws-lc-rs, which reqwest's TLS already brings in (RustCrypto's `cms` and `x509-tsp` had only release candidates for the current `der`) | card X.3 |
| Browser automation | Playwright's own Node driver through `playwright-rs`, one driver and one Chromium per run, headed in Xvfb, only in `heimdall-browser`; Chromium installed by that driver | [0002](adr/0002-browser-automation-for-search-engines.md), [0046](adr/0046-browser-runtime-playwright-rs.md) |
| Database | PostgreSQL 16 + PostGIS + TimescaleDB | [0004](adr/0004-postgres-as-system-of-record.md) |
| Search | Postgres full-text search: generated tsvector columns (`english` + `simple`), GIN indexes | [0019](adr/0019-global-search-with-postgres-fts.md) |
| Geometry | GEOS (the library shapely wraps) through the `geos` crate, built from source and linked statically, pinned to GEOS 3.14.1 so shapes stay the same vertex for vertex; building it needs cmake and a C++ compiler | card R12 |
| Entity schema | FollowTheMoney's schema files + Heimdall extensions, read by `heimdall-ftm` (no Python library in the process) | [0005](adr/0005-followthemoney-entity-schema.md) |
| Evidence storage | Content-addressed filesystem behind a `BlobStore` interface | [0009](adr/0009-content-addressed-evidence-store.md) |
| Media | ffmpeg/ffprobe (keyframes via its scene score, ADR-0015), ExifTool, yt-dlp, pHash and crops in `heimdall-imaging`, Tesseract, faster-whisper (transcription, ADR-0018) | 0003, [0015](adr/0015-keyframes-with-ffmpeg-select.md), [0018](adr/0018-transcription-with-faster-whisper.md) |
| LLM | Provider trait in `heimdall-ai`: Anthropic Claude API (default), the operator's coding subscription ([0060](adr/0060-coding-subscriptions-in-place-of-the-claude-api.md)), another company's API ([0074](adr/0074-other-ai-companies-apis-in-place-of-the-claude-api.md)), Ollama (local). The Messages API is written by hand on `heimdall-egress`'s client (an `anthropic` crate would turn on serde_json's `preserve_order` for the whole workspace) | [0010](adr/0010-llm-provider-abstraction.md) |
| File types | The system libmagic through the `magic` crate (build needs `libmagic-dev`, the image `libmagic1`) | card R8 |
| Logging | `tracing`, written as JSON lines with secret redaction by `heimdall-core` | card R0 |
| Python that remains | Separate programs under `tools/py/`, each in its own hash-locked environment, started by the adapter SDK's tool kit, JSON in and out: yt-dlp, Maigret, Sherlock, a transcription CLI around faster-whisper (`heimdall-transcribe`). The image holds them with ffmpeg, ExifTool, Tesseract and the Whisper model ([`tools/py/README.md`](../tools/py/README.md)) | 0043, card R24 |
| Frontend | TypeScript, React, Vite, TanStack Query/Router/Table, Tailwind v4 | 0003 |
| UI components | shadcn/ui (Base UI primitives), lucide icons, bundled Fontsource fonts; design in [12](12-ui-design.md) | [0011](adr/0011-shadcn-ui-component-layer.md) |
| Graph view | Cytoscape.js (switch to Sigma.js if cases exceed ~5k visible nodes) | 0003 |
| Map | MapLibre GL JS + deck.gl (tracks, heatmaps) | 0003 |
| Content Credentials | `heimdall-c2pa` (`tools/c2pa/`), a separate Rust program around the `c2pa` crate with no HTTP client compiled in: linked into the backend, that crate would turn on serde_json's `preserve_order` for the whole workspace ([`tools/c2pa/README.md`](../tools/c2pa/README.md)) | card W1.5 |
| Lint / types / tests | rustfmt, clippy (warnings are errors), `cargo test`, `cargo deny`, `cargo xtask check-layers`; eslint, tsc, vitest, Playwright Test | [08](08-test-plan.md) |

## 5. Repository layout

```
heimdall/
├── CLAUDE.md                  # agent instructions (points here)
├── docs/                      # these documents
├── Cargo.toml                 # the workspace: members, shared dependency versions, lints
├── Cargo.lock
├── rust-toolchain.toml        # pinned toolchain
├── clippy.toml                # two of the build-time rules of §5.1
├── deny.toml                  # cargo-deny: licences, sources, advisories
├── crates/                    # platform crates, ONE DIRECTORY PER CRATE (§5.1)
│   ├── heimdall-core/
│   └── ...
├── adapters/                  # ONE CRATE PER ADAPTER (04-adapter-spec): heimdall-adapter-<area>-<source>
│   ├── heimdall-adapter-revimg-yandex/
│   └── ...
├── migrations/                # SQL migrations run by sqlx: 0012_baseline.sql, then one file per change (ADR-0045)
├── .sqlx/                     # what sqlx learned about each checked query; refreshed with `cargo sqlx prepare --workspace`
├── tools/py/                  # the Python that remains, each tool with its own locked environment (card R24)
├── tools/c2pa/                # heimdall-c2pa, the Content Credentials reader: its own workspace and lock file (card W1.5)
├── tools/helper/              # heimdall-helper, the program on the operator's computer that starts sealed containers: its own workspace and lock file (cards K1 to K3)
├── xtask/                     # `cargo xtask check-layers`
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
│   ├── docker-compose.test.yml   # Postgres and Redis for the tests
│   ├── images/                # Dockerfiles: heimdall (binary, SPA, tools, browser worker), tor
│   └── .env.example
└── scripts/                   # backup and restore, canaries, e2e smoke, tool updates
```

### 5.1 The workspace: layers and rules (ADR-0043)

**Crate layers.** A crate depends only on crates in lower layers, in its dependencies and its dev-dependencies alike, so each crate builds and tests without anything above it. One card builds one crate.

| Layer | Crate | Holds | Python origin |
|-------|-------|-------|---------------|
| 0 | `heimdall-helper-protocol` | What Heimdall and the local helper say to each other: the pairing code, the encrypted channel, the messages and the fixed list of actions (NFR-013), with those of a coding session (AI-016) and of the subscriptions (AI-014). `tools/helper` uses it too | new in Rust (K1, K2, S2) |
| 0 | `heimdall-core` | Settings from the same `HEIMDALL_` variables, typed adapter errors, ULIDs, canonical JSON, logging with secret redaction, the vault, evidence reference types | `core/` config, errors, ids, canonical, logging, vault; `evidence/types.py` |
| 1 | `heimdall-store` | Postgres pool, migrations and their runner (`run`, `adopt`, `status`), transactions, the audit log and its hash chain, scratch databases for tests | `alembic/`, `audit/`, session setup |
| 1 | `heimdall-egress` | The only place an HTTP client is built: routes, proxies, fail closed. The Redis token bucket | `core/egress.py`, `core/ratelimit.py` |
| 1 | `heimdall-ftm` | FollowTheMoney schema loaded from its YAML, the `Hd*` extension, property cleaning, entity ids, captions | the `followthemoney` library, `graph/model.py`, `props.py`, `normalize.py` |
| 1 | `heimdall-imaging` | Perceptual hash, crops, re-encode without metadata, small pictures for screens, tile maths, sun position | `core/imaging.py`, `solar.py`, `tilemath.py`, `ai/images.py` |
| 1 | `heimdall-http` | Problem responses, request parameters checked with FastAPI's and pydantic's errors, session and CSRF guard (the session store is a trait `heimdall-auth` implements), the `Origin` check of the WebSockets, security headers and fallbacks, pagination and cursors, SSE helper, OpenAPI helpers | `api/deps.py`, `problems.py`, the middleware and catch-all of `api/app.py` |
| 1 | `heimdall-geoint-types` | Clue, constraint and candidate types, closed vocabularies | `geoint/types.py`, `vocab.py` |
| 1 | `heimdall-contract` | The exchanges recorded from the Python API (every route, ids and timestamps as variables) and the test harness that replays them against any base URL and reports each difference | new |
| 2 | `heimdall-evidence` | Blob store, capture with hash before rename, integrity check, tombstone delete, trusted timestamps (EVD-006), the evidence of a case in groups and small pictures of it (UI-010), routes | `evidence/` |
| 2 | `heimdall-graph` | Statements, `emit_entity`, edges, queries, resolution, proposals, cross-case matches, entity streams in and out, routes | `graph/` (rest) |
| 2 | `heimdall-ai` | Provider trait, Claude, Ollama, conversations with tools, versioned prompts, policy, secret guard, spend ledger and caps | `ai/` |
| 2 | `heimdall-auth` | Argon2id, TOTP, server-side sessions, CSRF, routes | `auth/` |
| 2 | `heimdall-solver` | The constraint solver and its bundled layers, pure and offline | `geoint/solver.py`, `geoint/data/` |
| 2 | `heimdall-adapter-sdk` | The `Adapter` trait, the run context traits, manifest, events, the tool kit for external programs, browser, case and reverse-image kits, the test kit | `adapters/base.py`, `testing.py`, `*_kit.py`, `registry.py` |
| 3 | `heimdall-geoint` | Investigations, clues, candidates, steps, skills registry and lint, routes | `geoint/` (rest) |
| 3 | `heimdall-cases` | Cases, notes, global search, routes | `cases/`, `search/` |
| 3 | `heimdall-fusion` | Cross-engine result fusion, the first-uploader finder (03 §9), routes | `fusion/` |
| 3 | `heimdall-maps` | Basemap fetch, PMTiles extract, the streamed map with its decoy areas, imagery tile service and cache, routes | `maps/` |
| 3 | `heimdall-explore` | One typed query over the graph, for one case or all: a page of entities, counts by any property, saved sets (GRAPH-011); the shortest chains between two sets, the most connected things (GRAPH-012); one thing across cases, now or on a past date (GRAPH-013); routes | new in Rust (Q2a, Q3a, Q4a) |
| 3 | `heimdall-tables` | CSV and Excel files that are evidence, read as tables, mapped to entities and links, previewed and loaded as an import; saved mappings (GRAPH-009); routes | new in Rust (Q1b) |
| 3 | `heimdall-helper-link` | The API's end of the local helper: pairing, the one connection, calling an action, its audit entries; the coding session, its terminal, and the review and sending of its changes (AI-016); signing in to the subscriptions it runs (AI-014); routes, the helper's WebSocket and the terminal's | new in Rust (K1 to K3, S2) |
| 3 | `heimdall-collector` | The collector process: areas, watched aircraft and vessels, polling the ADS-B services with fallback, the connection to the AIS network, the position series and their retention (GEO-001, GEO-002, NFR-010); routes | new in Rust (W3.3, W3.4) |
| 3 | `heimdall-browser` | Leased profiles, Chromium sessions, recycling, live view relay | `browser/` |
| 3 | `heimdall-sanctions` | Sanctions and PEP screening (INV-006): the OpenSanctions collections loaded into Postgres and kept current, the matcher that scores people and organisations of a case against them; the reference shelf (INV-011): any public dataset of FollowTheMoney lines, matched the same way, and one record copied into a case; routes | new in Rust (W2.11, Q6) |
| 4 | `heimdall-jobs` | Job and run model, claiming runs, retries, timeouts, cancel, events, the run context implementation, post-run hooks, routes | `jobs/` except the agent |
| 4 | `heimdall-adapters` | The adapter catalogue: the one list of compiled-in adapters (`registry()`), and each adapter crate re-exported under its adapter name (`heimdall_adapters::ai_extract`) | `Registry.discover()` |
| 4 | `heimdall-timeline` | Time claims about each media item of a case, their trust and conflicts, the best estimate of when it was made (MV-018); the media of one event with their confirmed locations and times (MV-019); routes | new in Rust (W1.4, W1.12) |
| 5 | `heimdall-agent` | Runtime of the agents that investigate a picture, or a goal or text of the case (AI-009): rounds and sessions, tool calls as jobs, autopilot, the plan and the outside-tool gate, budget; its control routes and its post-run hook | `jobs/agent.py`, `geoint/agent.py` |
| 5 | `heimdall-report` | Case export (CORE-011): gathers what was chosen, renders the report, packs the ZIP; drafts the report's narrative (AI-003); the `case_export` and `report_narrative` runs and their routes. Dossiers (CORE-017): documents with live blocks, what changed in them, and their frozen export | new in Rust (W1.1, W1.2, Q9a) |
| 5 | `heimdall-inbox` | What waits for the operator across cases, what is running and what ended since a given time (UI-007), computed on read; its route | new in Rust (V3a) |
| 5 | `heimdall-recipes` | Server-side recipes (CORE-013): the named chains, the engine that adds each step's runs to the job, their routes and the hook the runner calls when a job's last run ends (ADR-0039) | new in Rust (W2.4) |
| 5 | `heimdall-monitors` | Monitors: an adapter's input run again on a schedule and compared with what was there (CORE-008); the photos and videos of followed channels on their way to the `new_video` recipe, which the worker hands it (CORE-015); alerts, also from the integrity check, and the webhook (CORE-009); what aircraft and ships do in an area (GEO-007, ADR-0069); rules, by which an alert starts a recipe or the agent (CORE-016, ADR-0058); routes | new in Rust (W3.1, Q7a, W3.7) |
| 5 | `heimdall-nearby` | What else was at a place in a window of time (GEO-030): what Heimdall holds of every case, one job that asks the outside sources, and which ships or aircraft stayed near each other, each hit with how sure its place and time are (ADR-0057, 03 §13); routes | new in Rust (Q5d) |
| 6 | `heimdall-mcp` | The MCP server (CORE-014): `POST /api/mcp` for AI assistants with its own tokens, the tools for case reads and adapter and recipe runs, and the switch and tokens in Settings (ADR-0040) | new in Rust (W2.6) |
| 6 | `heimdall-ask` | Asking in plain words (AI-015): the tools that only read, the conversation with the model, its steps and the check of the answer; routes, and `Desk`, which the `ai` worker runs | new in Rust (Q8a) |
| 7 | `heimdall-worker` | Worker process: queues, the runner with the agent's hook registered, and what starts the work of a rule | `workers/` |
| 7 | `heimdall-api` | The axum application: mounts each crate's router, serves the SPA, merges the OpenAPI document | `api/app.py`, `state.py` |
| 7 | `heimdall-ai-eval` | Extraction eval, and the geolocation eval: the agent on photos with a known position, tool calls replayed from recordings (13 §10) | `ai_eval/` |
| 8 | `heimdall-cli` | The one binary, `heimdall`: serve, worker, openapi, db, profiles, map, geoint, ai-eval, geoint-eval, planted-eval | `cli.py` |

**Adapter crates** sit beside layer 3. Each depends only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and `heimdall-geoint-types`, and never on another adapter. **`heimdall-adapters` is the only crate that depends on adapter crates.** The three places that need adapters take them from it: the worker and the API get the same registry (the API lists adapters and checks job input against their manifests), the AI summary and suggestion routes read the adapters' result types, and the eval drives `ai_extract`'s parse code. `heimdall-jobs` and `heimdall-agent` are handed the registry as a value and don't depend on the catalogue, so their tests build without every adapter.

**Why the processes sit above the agent.** The API mounts the agent's control routes (run, next round, pause, resume, cancel, allow) and the worker registers the agent's post-run hook ([ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md): the worker that ends a job starts the next round), so both depend on `heimdall-agent`. The eval will drive agent rounds for the geolocation eval. None of the three depends on another.

**Rules the workspace enforces:**
1. **Layers.** `cargo xtask check-layers` (in CI and pre-commit) reads `cargo metadata` and fails when a crate depends upward or sideways, an adapter depends on anything outside its set, a crate is missing from the table above, or a crate doesn't take the workspace lints. The table lives twice, here and in `xtask/src/layers.rs`; a new crate is added to both in the same change.
2. **Only `heimdall-egress` builds an HTTP client, and only the adapter SDK's tool kit starts a process.** `clippy.toml` disallows the constructors everywhere else, so the build fails. The one crate that owns each rule allows the lint on the line that does it. `heimdall-contract` allows it on one more line: its replay client talks to the API under test at the base URL a test gives, never to a source, so it has no egress route.
3. **Routes live with their domain.** Each domain crate exports a `router()` and its OpenAPI paths; `heimdall-api` mounts them. That keeps one card inside one crate. The exception is the routes that need both jobs and an adapter's result types, which no domain crate can reach: the AI summary and suggestion routes live in `heimdall-api`.
4. **Three wiring lists are shared.** A card adds exactly its own line to one of them, and that line is the only edit it makes outside its crate: an adapter card adds its crate to `heimdall-adapters`; a domain card adds its router to `heimdall-api`; the agent card adds its hook to `heimdall-worker`. If the list's crate isn't on `main` yet, the card leaves the line to that crate's card, which wires everything `main` holds. Two cards that add lines at once keep both.
5. **Adapters never see the database.** They hold a run context, as today. A platform crate that does writes its own SQL with `sqlx::query!` for its own tables and takes a `&mut PgConnection`, so the caller owns the transaction ([ADR-0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md)); a change to a query or a migration refreshes `.sqlx/` in the same commit.
6. **No `unsafe`, no `unwrap` outside tests, no `println!`.** Workspace lints in the root `Cargo.toml`; every crate has `[lints] workspace = true`.
7. **Dependency versions are declared once**, in `[workspace.dependencies]`; a crate writes `name.workspace = true`. The table already holds the set the plan expects and a path entry for each crate the plan names, so a card that needs neither a new dependency nor a new crate name doesn't touch the root manifest. `Cargo.lock` holds only what existing crates use, so parallel cards do change it: on a conflict take `main`'s `Cargo.lock` and run `cargo check --workspace` to add your crate's entries back.

## 6. Key runtime flows

### 6.1 Job lifecycle

1. The UI calls `POST /api/cases/{id}/jobs` with an adapter list (or a *recipe* like `reverse_video_search`) and input.
2. The API validates the input against each adapter's input schema, creates `job` + `adapter_run` rows (status `queued`), and notifies the workers of each run's queue (`default`, `browser`, `media`, `ai`; ADR-0044).
3. A worker claims the run from Postgres, acquires a rate-limit token for the source, resolves the egress route, and calls `adapter.run(ctx, input)`.
4. The adapter streams **events** (`progress`, `result`, `evidence`, `entity`, `needs_human`, `log`) through `ctx`. Events are persisted and published on Redis channel `job:{id}`.
5. The API relays events to the UI over SSE (`GET /api/jobs/{id}/events`).
6. When all runs finish, the job is set to `succeeded` / `partial` / `failed` (CORE-004), and post-processing hooks run. Entity resolution doesn't wait for this: it runs with each `emit_entity` (03 §5, ADR-0022). A succeeded engine run first adds a `media_thumbs` run to its job for fusion (ADR-0021), and a succeeded username search an `inv_avatar` run, after which accounts sharing an avatar are linked (INV-003, 03 §5); fusion itself is computed when `GET /api/fusion/{job_id}` is read.
7. A **recipe** (07 §3) is one job whose runs are added step by step. The transaction that ends the last run of a step also adds the next step's runs, or the question the operator has to answer, so the job is `running` until the last step has ended ([ADR-0039](adr/0039-recipes-are-one-job-the-worker-moves-along.md)).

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

The collector (`heimdall-collector`) reads the active AOIs and watches from Postgres at the start of every round, so a change needs no restart; those of an archived case don't count. The AIS loop keeps one connection to Open Waters, or to the server in `HEIMDALL_COLLECTOR__AIS_URL`, with one subscription: the bounding boxes of the AOIs (what lies outside an AOI is left out) and the MMSIs of the watched vessels, as many as the server allows. It looks for changes every 10 seconds, stores what it heard every 5, gives the connection up after 90 seconds of silence, and opens it again after 5 seconds, doubled up to 5 minutes ([ADR-0063](adr/0063-ships-come-from-open-waters-over-one-connection.md)). With nothing to watch it hangs up. The ADS-B loop asks, every `HEIMDALL_COLLECTOR__POLL_S` seconds (30), one question per AOI (the circle around it; what lies outside the AOI is left out) and one per hundred watched aircraft of a kind of identifier. Each goes to the first source that isn't resting after a failure and has a token left ([ADR-0053](adr/0053-flight-sources-are-the-collectors-not-adapters.md)). Points go into `geo.aircraft_position` / `geo.vessel_position` hypertables, and one per aircraft or vessel and interval into `geo.aircraft_sample` / `geo.vessel_sample`. A repeated position isn't stored, a ship under way every 30 seconds at most, and a parked aircraft or a ship in port only every ten minutes. Once an hour the collector drops positions past the retention period and compresses settled chunks. The collector raises no alerts: every minute the default worker reads the new points for the areas that have them on (GEO-007), and the collector's state in Redis for whether silence means anything ([ADR-0069](adr/0069-area-alerts-are-read-from-the-stored-positions.md)).

## 7. Cross-cutting concerns

- **Configuration:** `heimdall_core::Settings`. A value is read by the type of its field; maps, lists and whole sections take JSON. Environment variables are prefixed `HEIMDALL_`. Per-adapter config is under `HEIMDALL_ADAPTER__<NAME>__<KEY>`. Defaults live in each adapter's `adapter.toml`.
- **IDs:** ULIDs for all internal records. Entity IDs follow the FtM convention (stable hashed IDs; see [03](03-data-model.md)).
- **Time:** all timestamps are stored as UTC `timestamptz`. The UI shows local time with UTC on hover.
- **Errors:** adapters raise typed errors (`RateLimited`, `Blocked`, `ChallengeRequired`, `SourceUnavailable`, `ParseError`, `InvalidInput`, `Timeout`). The job layer maps them to retry policy (retry `RateLimited`/`SourceUnavailable`/`Timeout` with backoff; never auto-retry `Blocked`).
- **Logging:** JSON lines through `tracing`. Every line in a run carries `job_id`, `run_id`, `adapter`. Secrets are redacted by field name before a line is written.
- **Rate limiting:** a Redis token bucket per *source key* (e.g. `yandex`, `adsb.fi`), shared by all workers (NFR-005).
- **Egress:** `heimdall_egress::route_for` returns the proxy settings. HTTP clients and browser contexts are built from it. Nothing creates an HTTP client outside that crate.

## 8. Deployment

- `deploy/docker-compose.yml` defines all containers. Volumes: `pgdata`, `evidence`, `browser-profiles`, `redis`.
- The API is published only on `127.0.0.1:8080` by default; it's the only published port (the live view goes through it, ADR-0013). Remote access goes through Tailscale or an SSH tunnel, never a public port.
- Images: `heimdall` (api, workers, collector: the binary, the SPA, ffmpeg, ExifTool, Tesseract, yt-dlp, faster-whisper with its `small` model, Maigret, Sherlock) and `heimdall-browser` (adds Playwright's driver and Chromium, Xvfb, x11vnc and fonts). Both are targets (`heimdall`, `browser`) of `deploy/images/heimdall.Dockerfile`, so they share one source tree and one binary; its `tools` target holds only the external programs. GitHub builds both, and `heimdall-tor`, for arm64 and publishes them (`.github/workflows/images.yml`, [ADR-0065](adr/0065-images-are-built-on-github-and-downloaded.md)); a deployment downloads them or builds its own ([10 §4](10-runbook.md#4-updating)).
- A database the Python backend built is taken over with `heimdall db adopt` ([10 §4.1](10-runbook.md#41-switching-from-the-python-backend)).
- The browser worker runs with `shm_size: 1gb` and the seccomp profile `deploy/seccomp/chromium.json` so Chromium's sandbox works ([ADR-0012](adr/0012-browser-runtime.md)).

## 9. Quality attributes → tactics

| Attribute | Tactic |
|-----------|--------|
| Fault isolation (NFR-003) | Every adapter run is a separate task with a timeout. Browser contexts are recycled after failures. |
| Evolvability (NFR-011) | Adapter contract plus registry. Selectors and config live in data files. |
| Trust (G3) | Content-addressed evidence, statements with provenance, append-only audit. |
| Cost (G4) | Free sources and browser adapters by default. Keyed adapters are switched off until a key is configured. |
