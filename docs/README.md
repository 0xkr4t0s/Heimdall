# Heimdall Documentation

These documents are the **source of truth** for building Heimdall. Heimdall is built by one human owner and a team of AI coding agents. The documents are written so an agent can pick up any task and know what to build, where it goes, and how to tell when it's done.

## Reading order

| # | Document | Read it when |
|---|----------|--------------|
| 00 | [Vision & Scope](00-vision.md) | Always, first. What Heimdall is and isn't. |
| 01 | [Requirements (SRS)](01-requirements.md) | Before implementing any feature. Every feature traces to a requirement ID. |
| 02 | [Architecture](02-architecture.md) | Before touching structure, services, or the repo layout. §5.1 before any crate: layers and workspace rules (ADR-0043). |
| 03 | [Data Model & Entity Schema](03-data-model.md) | Before writing anything that creates, stores, or links entities. |
| 04 | [Adapter Specification](04-adapter-spec.md) | Before adding or changing any data source, search engine, or tool integration. |
| 05 | [Evidence & Chain of Custody](05-evidence-spec.md) | Before writing anything that captures, stores, or exports evidence. |
| 06 | [Security & OPSEC](06-security-opsec.md) | Before anything touching network egress, browser profiles, secrets, or auth. |
| 07 | [API Conventions](07-api-spec.md) | Before adding or changing HTTP endpoints. |
| 08 | [Test Plan](08-test-plan.md) | Before writing tests, and before calling a task done. |
| 09 | [Roadmap & Milestones](09-roadmap.md) | To find out what to build next and what "done" means for a milestone. |
| 10 | [Runbook](10-runbook.md) | To set up, operate, back up, or repair a running instance. |
| 11 | [Data Source Catalogue](11-data-sources.md) | Before integrating an external source. It lists access methods and limits, as researched. |
| 12 | [UI Design](12-ui-design.md) | Before any frontend work: design direction, theme tokens, density modes, components, screens. |
| 13 | [Geolocation workbench](13-geolocation.md) | Before work on geolocating media, the geolocation agent, its skills, or the map. |
| — | [Architecture Decision Records](adr/) | Before reversing or working around a past decision. |

## Rules for agents

1. **Docs win over assumptions.** If the docs answer a question, follow them. If they're silent, choose the simplest option consistent with them, and record it (see rule 3).
2. **Trace work to requirements.** Reference requirement IDs (e.g. `MV-003`) in commit messages, PR descriptions, and test names.
3. **Change the docs in the same change as the code.** If an implementation has to diverge from a doc, update the doc in the same commit. Significant decisions get a new ADR (`docs/adr/NNNN-title.md`, copied from [the template](adr/0000-template.md)).
4. **Never silently drop scope.** If a requirement can't be met as written, say so in the PR and update its status in `01-requirements.md`.
5. **Unverified facts are marked.** Anything in these docs tagged `(unverified)` must be checked against the live source before code depends on it.

## Conventions

- **Requirement IDs:** `<AREA>-<NNN>`. Areas: `CORE`, `EVD`, `GRAPH`, `MV` (media verification), `TI` (threat intel), `INV` (investigations), `GEO` (geospatial), `AI`, `UI`, `NFR` (non-functional).
- **Milestones:** M0–M2 and MG, then waves W1–W3 (the rest of M3–M6 since 2026-12-18), U, V and Q for the upgrades and additions chosen on 2026-12-22, `any` for cards that can run at any time, M6+ for later. See [09](09-roadmap.md).
- **Port cards:** `R<n>` (platform crate) and `A<n>` (adapter crate) rewrote the backend in Rust ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)). They ported what was built, so they carry no requirement IDs of their own; tests keep the IDs of the requirements they cover.
- **Priority (MoSCoW):** **M** must, **S** should, **C** could, **W** won't (for now).
- **Status** (in the requirements table): `planned` → `in-progress` → `done`, or `dropped` (with a reason).
- **ADR status:** `Proposed` → `Accepted` → `Superseded by NNNN` / `Deprecated`.
- **Dates:** ISO 8601. Facts about third-party services carry the date they were checked.

## Document status

All documents are **v0.1 drafts (2026-10-03)**. Decisions marked *Proposed* in [adr/](adr/) are defaults chosen so building can start. The owner may overturn any of them before the milestone that depends on it.
