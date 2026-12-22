# 0043 — A Rust backend, rewritten bottom-up and switched once

- **Status:** Accepted (the owner chose the strategy on 2026-12-18); carried out: gate G3 met and `backend/` deleted by card R26 on 2026-12-22. The last commit with the Python backend is `03de00c`
- **Date:** 2026-12-18
- **Related requirements:** all backend requirements keep their IDs and statuses; NFR-006, NFR-008 and EVD-001 are the first ones the Rust tree covers (card R0)

## Context
[ADR-0003](0003-tech-stack.md) chose Python for the backend because most OSINT tools are Python. Two months in, that reason carries less than it did: every heavy Python tool Heimdall uses (yt-dlp, Maigret, Sherlock, ExifTool, ffmpeg, Tesseract) already runs as a separate program behind an adapter, and the libraries used in-process are few (FollowTheMoney, Playwright, faster-whisper, Shapely, Pillow, the Anthropic SDK).

The owner decided on 2026-12-18 that backend and server code should be Rust, one crate per work thread, with Python kept only where no Rust equivalent exists. The reasons given: speed, and Rust as the better language for code written by AI agents.

What speaks for it in this project:
- **The compiler checks what review can't.** Almost all of this code is written by agents and reviewed by one person. Types, exhaustive matches, ownership and, with sqlx, SQL checked against the schema at build time catch a class of error that today only tests catch.
- **Rules become build errors.** "Only the egress module builds an HTTP client" and "adapters don't import each other" are an import-linter contract and a convention today. In a cargo workspace they are a lint and the crate graph.
- **One crate per thread** matches how the work is handed out: a crate is a unit with its own manifest, tests and a narrow public surface, so parallel threads rarely touch the same files.
- **One static binary** for API, workers and CLI, with lower memory use for the long-running workers.

What speaks against it, stated plainly:
- **It is a rewrite.** About 32,000 lines of Python backend and 18,000 lines of tests are redone before any new feature lands. The geolocation agent arrives roughly 30 cards later than it would have.
- **Public benchmarks don't show models writing Rust better than Python.** On multi-language coding benchmarks checked on 2026-12-18, Python scores as well as Rust or better. The gain argued for here is the compiler as a second checker, not the model's fluency.
- **Younger libraries** in three places: the official Anthropic Rust SDK is a public beta, the Playwright binding is pre-1.0, and there is no FollowTheMoney library for Rust.
- **Slower builds.** A cold workspace build takes minutes; CI needs a build cache.

## Decision
- **The backend is rewritten in Rust** as one cargo workspace at the repository root: 26 platform crates under `crates/`, one crate per adapter under `adapters/`, with the layers and rules in [02 §5.1](../02-architecture.md). The frontend, the database schema, the evidence store, the HTTP API and the environment variables do not change.
- **Big-bang, built bottom-up.** Heimdall has one operator and no users to keep running, so nothing is gained by serving from a mixed Python and Rust backend. The Rust tree is built crate by crate from the lowest layer up, runs end to end early, and replaces Python in one switch:
  - **G1:** the Rust binary serves the app on a fresh database; the operator signs in, opens a case and runs `demo_echo` with live events.
  - **G2:** the geolocation path runs in Rust (media, map, the offline and OpenStreetMap tools, the agent runtime).
  - **G3:** the recorded API exchanges replay cleanly against the Rust API on every route, every adapter passes its fixtures, and the frontend's end-to-end tests pass. One PR then moves the deployment to the Rust image and deletes `backend/`.
- **Python is frozen as the reference from card R0.** It stays in the repository, runnable, on its own database, until G3. It takes no changes except a fix the API recording needs. No new work package is built in Python.
- **Three guards keep the rewrite honest:**
  1. **The reference is captured first.** Parity fixtures are written by the Python code itself (`scripts/rust_parity/`), and the API is recorded from the Python backend (card R7), before the crates that must match them are built.
  2. **Port cards change no behaviour.** A port card that finds a Python bug records it and ports the behaviour as it is. The exceptions are the parts that exist only because of Python: arq, Alembic and SQLAlchemy ([ADR-0044](../09-roadmap.md), reserved; [ADR-0045](0045-sqlx-one-baseline-migration-checked-queries-no-orm.md)).
  3. **Each crate proves itself when it lands**, against the Python module's tests redone in Rust and the fixtures, so errors surface per crate and not in one comparison at the end.
- **Python survives only as separate programs** under `tools/py/`, started through the adapter SDK's tool kit with JSON in and JSON out: the tools with no Rust equivalent (yt-dlp, Maigret, Sherlock, later holehe) and a small transcription CLI around faster-whisper. Whether the browser worker is Rust or stays Python is decided by a spike on the operator's machine (ADR-0046, reserved, card R25).
- **Two rules are enforced by the build** (`clippy.toml`): only `heimdall-egress` builds an HTTP client, and only the adapter SDK's tool kit starts a process. `cargo xtask check-layers` fails CI when a crate depends upward or an adapter depends on anything but the SDK's small set.
- **Work is handed out as crate cards:** 28 platform cards (R0–R27) and 27 adapter cards (A1–A27) come first; the 49 unbuilt cards of the overhaul plan keep their IDs, requirements and reserved numbers and are written in Rust ([09](../09-roadmap.md)).

This supersedes the backend part of [ADR-0003](0003-tech-stack.md) (the frontend choices stand) and amends [ADR-0007](0007-modular-monolith.md): still one codebase deployed as several processes, now one binary from one workspace instead of one Python package.

## Alternatives considered
- **Strangler: Rust beside Python, taking over piece by piece.** The first recommendation, because the geolocation agent would resume about 13 cards sooner. It needs two seams that are built only to be thrown away: Python and Rust workers sharing one job queue, and a proxy splitting routes between two APIs. With no users to keep running, those seams are the riskiest part of the plan and buy nothing. Dropped at the owner's suggestion.
- **Rust for new code only, Python kept.** No port cost, but two backends, two migration tools and two sets of conventions for good, and every new feature crosses the seam.
- **Rust only for hot paths** (solver, tiles, skyline maths) called from Python. Takes the build cost of two toolchains and gives none of the checking where most of the code is: database access, jobs, adapters.
- **Stay on Python.** Cheapest by far and what the benchmarks alone would suggest. Rejected by the owner: the bet is that a stricter compiler pays for itself over the life of an agent-built codebase.

## Consequences
- Feature work pauses for the port: G1 needs 21 cards, G2 another 10, G3 all 55. The cards that don't touch the backend (frontend, the private skills repository) can run meanwhile.
- Two backends exist in the repository until G3, but only one changes. `backend.yml` keeps guarding the frozen Python and goes at G3; `rust.yml` guards the Rust tree.
- Docs follow the cards: CLAUDE.md, [02](../02-architecture.md), [08](../08-test-plan.md) and [09](../09-roadmap.md) in R0; [03](../03-data-model.md) in R1; [04](../04-adapter-spec.md) in R13; [10](../10-runbook.md) at the switch. Until a card rewrites a section, the Python description in it is the description of the reference.
- The operator's `.env` keeps working: `heimdall-core` reads the same `HEIMDALL_` variables with the same defaults and opens values the Python vault sealed.
- Every ported adapter adds a live canary the operator has to run, since CI and the build sandboxes can't reach real sources.
- Reserved for later cards: ADR-0044 (runs claimed from Postgres; replaces arq and ADR-0006, R18), ADR-0045 (sqlx migrations and checked queries; R1), ADR-0046 (browser runtime; R25), migration 0021 (run-claim columns; R18).
