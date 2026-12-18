# 0007 — A modular monolith with separate worker processes

- **Status:** Proposed. Amended by [0043](0043-rust-backend-rewritten-bottom-up-switched-once.md) (2026-12-18): still one codebase deployed as several processes, as one Rust binary from one cargo workspace.
- **Date:** 2026-10-03

## Context
One operator, one host, built by AI agents. Microservices add network contracts, deployment and debugging overhead with no benefit at this scale.

## Decision
One Python package (`heimdall`), deployed as several processes: `api`, `worker`, `browser-worker`, `collector`. Module boundaries are enforced in code (import-linter), not with network calls. Adapters are plugins inside the package.

## Consequences
Simple refactors and shared types. If a part ever needs to scale or run elsewhere (e.g. browser workers on another machine with a different exit IP), the queue already separates it, so a worker can run on another host without code changes.
