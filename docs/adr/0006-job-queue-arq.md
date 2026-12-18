# 0006 — arq (Redis) for background jobs

- **Status:** Superseded by [ADR-0044](0044-runs-claimed-from-postgres.md) (runs claimed from Postgres in the Rust backend, card R18). The Python reference keeps arq until the switch.
- **Date:** 2026-10-03
- **Related requirements:** CORE-003/005, NFR-003/005

## Context
Nearly all work is I/O-bound and async (HTTP, Playwright, WebSockets). It needs queues per kind of work (default, browser, media, ai), cancellation, timeouts, retries and cron.

## Decision
Use **arq** with Redis. Queues: `default`, `browser`, `media`, `ai`. Cron jobs (monitors, integrity checks, dataset refresh, canaries) use arq's cron support in the `worker` process. Redis also holds rate-limit token buckets and pub/sub for SSE.

## Alternatives considered
- **Celery:** mature, but awkward with asyncio and Playwright's async API.
- **Dramatiq / RQ:** sync-first.
- **Temporal:** powerful durable workflows, but heavy to run for one operator.

## Consequences
Job state of record lives in Postgres (`jobs.*`). Redis is treated as volatile: on restart, the orchestrator re-enqueues runs still marked `queued`/`running` past their lease.
