# Heimdall — agent instructions

Heimdall is a self-hosted OSINT platform for one operator, built by the owner plus AI coding agents. The repository is public; each deployment is private to its one operator. **`docs/` is the source of truth.** Start with `docs/README.md`.

## Before you start a task
1. Find the work package in `docs/09-roadmap.md` (next unblocked card in the start order: MG, then waves W1–W3) and its requirement IDs in `docs/01-requirements.md`.
2. Read the docs that the task touches. The reading guide is in `docs/README.md`. Adapter work: `docs/04-adapter-spec.md` + `docs/11-data-sources.md`. Anything storing data: `docs/03-data-model.md` + `docs/05-evidence-spec.md`. Network, profiles or secrets: `docs/06-security-opsec.md`. Frontend: `docs/12-ui-design.md` + ADR-0011 (shadcn/ui, theme tokens).
3. Check `docs/adr/` before deviating from an existing pattern.

## Hard rules
- Every external source or tool goes behind an adapter (`backend/heimdall/adapters/<area>_<source>/`). The API never calls external services directly.
- All outbound traffic goes through `core.egress` (`ctx.http` / `ctx.browser`). Never create your own HTTP client or browser context.
- Evidence is immutable and hashed at capture (SHA-256). Never modify or delete blobs from code paths other than the operator's tombstone delete.
- Graph writes go only through `ctx.emit_entity` / graph services, using FollowTheMoney + `Hd*` schemata, with provenance.
- Respect each source's rate limit from `docs/11-data-sources.md`. Fail closed if the egress route is down.
- No secrets in code, logs, fixtures, or LLM prompts.
- No network access in CI tests. Tests that hit real sources are marked `@pytest.mark.live`.
- Leave legal/ToS/compliance analysis out of docs and code comments (owner decision; each deployment is private to one operator).
- No geolocation skill text, study text or eval photo in this public repo, a PR body or a fixture. They live in the operator's private skills repository (ADR-0029, ADR-0032).
- Use the migration and ADR numbers reserved for your WP in `docs/09-roadmap.md`.

## Definition of done
- Tests per `docs/08-test-plan.md` exist and pass (`uv run pytest`, `npm test`), and lint and types are clean.
- Requirement statuses updated in `docs/01-requirements.md`. Any doc your change affects is updated in the same commit. Significant decisions get a new ADR.
- Commit or PR message references the WP and requirement IDs, e.g. `M1.5 revimg_yandex (MV-003)`.

## Commands (once scaffolded)
- Backend: `cd backend && uv run pytest` (integration tests need `docker compose -f deploy/docker-compose.test.yml up -d --wait`), `uv run ruff check .`, `uv run pyright`, `uv run lint-imports`
- Frontend: `cd frontend && npm test`, `npm run lint`, `npm run gen:api`
- Stack: `docker compose -f deploy/docker-compose.yml up -d`
