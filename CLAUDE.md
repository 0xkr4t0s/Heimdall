# Heimdall — agent instructions

Heimdall is a self-hosted OSINT platform for one operator, built by the owner plus AI coding agents. The repository is public; each deployment is private to its one operator. **`docs/` is the source of truth.** Start with `docs/README.md`.

**The backend is being rewritten in Rust** (ADR-0043): a cargo workspace at the repository root (`crates/`, `adapters/`), built bottom-up, one crate per card. `backend/` is the Python reference and is **frozen** until the switch: new backend code is Rust.

## Before you start a task
1. Find the work package in `docs/09-roadmap.md` (next unblocked card in the start order: the Rust port cards R and A in section R, then MG and waves W1–W3 from the gate their row names) and its requirement IDs in `docs/01-requirements.md`.
2. Read the docs that the task touches. The reading guide is in `docs/README.md`. Adapter work: `docs/04-adapter-spec.md` + `docs/11-data-sources.md`. Anything storing data: `docs/03-data-model.md` + `docs/05-evidence-spec.md` (Rust: also ADR-0045 and `migrations/0012_baseline.sql`). Network, profiles or secrets: `docs/06-security-opsec.md`. Frontend: `docs/12-ui-design.md` + ADR-0011 (shadcn/ui, theme tokens). Any Rust crate: `docs/02-architecture.md` §5.1 (layers and workspace rules) + `docs/08-test-plan.md` §8, and the Python module your crate replaces.
3. Check `docs/adr/` before deviating from an existing pattern.

## Hard rules
- Every external source or tool goes behind an adapter (Rust: its own crate, `adapters/heimdall-adapter-<area>-<source>/`; Python reference: `backend/heimdall/adapters/<area>_<source>/`). The API never calls external services directly.
- All outbound traffic goes through egress (`ctx.http` / `ctx.browser`; Rust: `heimdall-egress`, Python: `core.egress`). Never create your own HTTP client or browser context, and never start a process outside the adapter SDK's tool kit. In Rust both fail the build (`clippy.toml`).
- Don't change `backend/` (ADR-0043), except for a fix the API recording needs. A port card ports the Python behaviour as it is, proves it against fixtures the Python code wrote (`scripts/rust_parity/`), and lists in the PR what looked wrong instead of fixing it in passing.
- A crate depends only on crates in lower layers, and an adapter crate only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and `heimdall-geoint-types` (`cargo xtask check-layers`). One card works in one crate.
- Evidence is immutable and hashed at capture (SHA-256). Never modify or delete blobs from code paths other than the operator's tombstone delete.
- Graph writes go only through `ctx.emit_entity` / graph services, using FollowTheMoney + `Hd*` schemata, with provenance.
- Respect each source's rate limit from `docs/11-data-sources.md`. Fail closed if the egress route is down.
- No secrets in code, logs, fixtures, or LLM prompts.
- No network access in CI tests. Tests that hit real sources are marked `@pytest.mark.live` (Rust: `#[ignore = "live: …"]`).
- Leave legal/ToS/compliance analysis out of docs and code comments (owner decision; each deployment is private to one operator).
- No geolocation skill text, study text or eval photo in this public repo, a PR body or a fixture. They live in the operator's private skills repository (ADR-0029, ADR-0032).
- Use the migration and ADR numbers reserved for your WP in `docs/09-roadmap.md`.

## Definition of done
- Tests per `docs/08-test-plan.md` exist and pass (`cargo test --workspace`, `npm test`; `uv run pytest` if you had to touch the reference), and lint and types are clean.
- Requirement statuses updated in `docs/01-requirements.md`. Any doc your change affects is updated in the same commit. Significant decisions get a new ADR.
- Commit or PR message references the WP and requirement IDs, e.g. `M1.5 revimg_yandex (MV-003)`.

## Commands
- Rust (repository root): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask check-layers`, `cargo deny check`. Dependency versions live in the root `Cargo.toml` (`name.workspace = true` in a crate). On a `Cargo.lock` conflict take `main`'s and run `cargo check --workspace`. Database code: SQL in `sqlx::query!`, schema changes as a new file in `migrations/` (never edit an applied one), tests on `heimdall_store::testing::TestDatabase` (needs the Postgres of `deploy/docker-compose.test.yml`); after changing a query or a migration run `cargo sqlx migrate run && cargo sqlx prepare --workspace` and commit `.sqlx/` (`docs/08-test-plan.md` §8 rule 5).
- Python reference (frozen): `cd backend && uv run pytest` (integration tests need `docker compose -f deploy/docker-compose.test.yml up -d --wait`), `uv run ruff check .`, `uv run pyright`, `uv run lint-imports`
- Frontend: `cd frontend && npm test`, `npm run lint`, `npm run gen:api`
- Stack: `docker compose -f deploy/docker-compose.yml up -d`
