# 0001 — Record architecture decisions

- **Status:** Accepted
- **Date:** 2026-10-03

## Context
Heimdall is built mainly by AI coding agents working in separate sessions without shared memory. Decisions that aren't written down get re-argued or silently reversed.

## Decision
Every significant technical decision is recorded as an ADR in `docs/adr/`, using `0000-template.md`. "Significant" means: adding a runtime service or major dependency, changing a cross-cutting contract (adapter interface, data model, evidence rules), or reversing an earlier ADR. ADRs are never edited after acceptance except to change their status. To change a decision, write a new ADR that supersedes the old one.

## Consequences
Agents must check `docs/adr/` before working around an existing pattern. Writing a short ADR is part of the PR that introduces the change.
