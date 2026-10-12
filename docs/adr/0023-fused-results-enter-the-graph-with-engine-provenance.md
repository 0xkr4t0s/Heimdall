# 0023 — Fused results enter the graph with their engines' provenance

- **Status:** Proposed
- **Date:** 2026-10-11
- **Related requirements:** MV-009, GRAPH-001, GRAPH-002; 03 §5, 07 §2 (`POST /api/fusion/{job_id}/graph`)

## Context
Reverse-search hits stay in `jobs.run_result` (03 §5): a search over a few frames on a few engines gives hundreds of hits, most of them noise, so engines don't emit entities. The operator picks what is worth keeping with "add to graph" on a fused group (MV-009). Fusion itself is pure and computed on each request (M1.9), and a group can hold several pages that show the same picture. GRAPH-002 asks that every value keeps its provenance: adapter, run, evidence, time and confidence. Page captures (`capture_page`) of the same pages should not become separate, unlinked entities.

## Decision
- **One `HdWebResult` per page of the group**, keyed by canonical URL (03 §3), not one entity per group: the pages are different things that happen to show one picture, and a page found in two searches, or captured later, is the same entity.
- **Each hit is written as its engine's statement**: `origin='adapter'`, the engine as `adapter`, its run as `run_id`, the results-page capture the hit names (`extra.evidence_sha256`) as evidence when it is live evidence of the case, and the engine kind's default confidence (03 §6). The thumbnail pHash is a `media_thumbs` statement citing the thumbnail copy and the `media_thumbs` run whose result named that URL (not the evidence row's run, which is whoever first stored those bytes in the case). The operator's click is recorded as the audit actor, not as the origin: the operator chose to keep the values, the engines stated them.
- **Promotion recomputes fusion on the server** and finds the group by its `key`, so the client never sends values to write. `GET /api/fusion` lists each group's pages already in the graph; the UI shows "In graph" only once all of them are, and "Add N more" while some are not (a page captured on its own, or one that joined the group after it was promoted).
- **`capture_page` emits on every capture**: a `HyperText` for the document and the requested URL's `HdWebResult` with the `HyperText` as `proof`, both citing the manifest. A captured result therefore joins the promoted result's entity.
- The code lives in `heimdall.jobs.promote`, since it reads job results and the adapter registry, which the `fusion` domain package may not import (02 §5).

## Alternatives considered
- Engines emit every hit automatically — floods the graph with noise; 03 §5 already rules it out.
- Operator statements (`origin='operator'`, confidence 1.0) — loses which engine and which frame's search found the page, and states an unverified match as fact.
- One entity per fused group — breaks the canonical-URL key, so captures and later searches wouldn't join it.
- Promoting from the client's copy of the group — the client could write values no engine returned.

## Consequences
- An entity's statements show every engine and results page that found it; repeating "add to graph" only moves `last_seen`.
- The statement key leaves out the run (03 §4), so two runs of one engine that cite no results page collapse into one statement; real engines always cite their results-page capture, so each search keeps its own.
- Promoting writes one audit row per hit (`statement.create`), which is fine at one operator's volume.
- The media adapters (frames, videos) still don't emit; linking a result to the frame that found it waits on them.
