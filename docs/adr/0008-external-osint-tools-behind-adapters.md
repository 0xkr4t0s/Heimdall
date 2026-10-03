# 0008 — External OSINT tools are wrapped behind adapters, never used as platforms

- **Status:** Proposed
- **Date:** 2026-10-03
- **Related requirements:** TI-007, INV-001, NFR-011/012

## Context
Tools like SpiderFoot, Maigret and Sherlock are complete applications. SpiderFoot is effectively unmaintained (last release 2022-04, last default-branch commit 2023-11). Maigret and Sherlock are active (releases in Sep 2026).

## Decision
- Wrap each tool behind the adapter contract (CLI subprocess with JSON output, or a library call). Heimdall owns orchestration, storage and the graph.
- **Don't run SpiderFoot as a service and don't depend on its releases.** Where one of its modules is useful, re-implement it or vendor it as a Heimdall adapter (keeping the MIT notice). The "Mirage" fork can be evaluated later.
- Pin tool versions in images, and record them per run.

## Consequences
More adapter code up front, but no dependency on abandoned upstreams, and uniform rate limiting, egress, evidence and provenance across all sources.
