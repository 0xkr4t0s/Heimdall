# Heimdall — agent instructions

Heimdall is a self-hosted OSINT platform for one operator, built by the owner plus AI coding agents. The repository is public; each deployment is private to its one operator. **`docs/` is the source of truth.** Start with `docs/README.md`.

**The backend is Rust** (ADR-0043): a cargo workspace at the repository root (`crates/`, `adapters/`), one crate per card. It was ported from a Python backend that is gone since card R26; code, tests and fixture generators that comments and docs name under `backend/` or `scripts/rust_parity/` are in the history at commit `03de00c` (`scripts/rust_parity/README.md`). The only Python left is `tools/py/` (external tools) and helper scripts.

## Before you start a task
1. Find the work package in `docs/09-roadmap.md` (next unblocked card in the start order: MG and waves W1–W3) and its requirement IDs in `docs/01-requirements.md`.
2. Read the docs that the task touches. The reading guide is in `docs/README.md`. Adapter work: `docs/04-adapter-spec.md` + `docs/11-data-sources.md`. Anything storing data: `docs/03-data-model.md` + `docs/05-evidence-spec.md` + ADR-0045 and `migrations/`. Network, profiles or secrets: `docs/06-security-opsec.md`. Frontend: `docs/12-ui-design.md` + ADR-0011 (shadcn/ui, theme tokens). Any crate: `docs/02-architecture.md` §5.1 (layers and workspace rules) + `docs/08-test-plan.md` §8, and the crate's README.
3. Check `docs/adr/` before deviating from an existing pattern.

## Hard rules
- Every external source or tool goes behind an adapter, its own crate `adapters/heimdall-adapter-<area>-<source>/`. The API never calls external services directly.
- All outbound traffic goes through egress (`ctx.http()` / `ctx.browser()`, built by `heimdall-egress`). Never create your own HTTP client or browser context, and never start a process outside the adapter SDK's tool kit. Both fail the build (`clippy.toml`).
- The fixtures the Python backend wrote (`tests/fixtures/`, the API recording in `heimdall-contract`) are golden files. Change one only together with a deliberate change of behaviour, and say so in the PR.
- A crate depends only on crates in lower layers, and an adapter crate only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and `heimdall-geoint-types` (`cargo xtask check-layers`). One card works in one crate.
- Evidence is immutable and hashed at capture (SHA-256). Never modify or delete blobs from code paths other than the operator's tombstone delete.
- Graph writes go only through `ctx.emit_entity` / graph services, using FollowTheMoney + `Hd*` schemata, with provenance.
- Respect each source's rate limit from `docs/11-data-sources.md`. Fail closed if the egress route is down.
- No secrets in code, logs, fixtures, or LLM prompts.
- No network access in CI tests. Tests that hit real sources are `#[ignore = "live: <host>"]`; `scripts/run_canaries.py` runs them.
- Leave legal/ToS/compliance analysis out of docs and code comments (owner decision; each deployment is private to one operator).
- No geolocation skill text, study text or eval photo in this public repo, a PR body or a fixture. They live in the operator's private skills repository (ADR-0029, ADR-0032).
- Use the migration and ADR numbers reserved for your WP in `docs/09-roadmap.md`.

## Definition of done
- Tests per `docs/08-test-plan.md` exist and pass (`cargo test --workspace`, `npm test`), and lint and types are clean.
- Requirement statuses updated in `docs/01-requirements.md`. Any doc your change affects is updated in the same commit. Significant decisions get a new ADR.
- Commit or PR message references the WP and requirement IDs, e.g. `M1.5 revimg_yandex (MV-003)`.

## Commands
- Backend (repository root): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask check-layers`, `cargo deny check`. Dependency versions live in the root `Cargo.toml` (`name.workspace = true` in a crate). On a `Cargo.lock` conflict take `main`'s and run `cargo check --workspace`. Database code: SQL in `sqlx::query!`, schema changes as a new file in `migrations/` (never edit an applied one), tests on `heimdall_store::testing::TestDatabase` (needs the Postgres of `deploy/docker-compose.test.yml`); after changing a query or a migration run `cargo sqlx migrate run && cargo sqlx prepare --workspace` and commit `.sqlx/` (`docs/08-test-plan.md` §8 rule 5).
- Python that remains: `uvx ruff check --config tools/py/ruff.toml tools/py`, `uv run --no-project --python 3.12 --with pytest --with numpy pytest tools/py`, `uv run --no-project --python 3.12 --with pytest --with selectolax pytest scripts/tests`
- Frontend: `cd frontend && npm test`, `npm run lint`, `npm run gen:api` (after changing routes or schemas; builds `heimdall-cli`)
- Stack: `docker compose -f deploy/docker-compose.yml up -d`
