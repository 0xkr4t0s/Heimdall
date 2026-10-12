# 0022 — Merges keep statements in place; one graph lock per case

- **Status:** Accepted
- **Date:** 2026-10-11
- **Related requirements:** GRAPH-003, GRAPH-004

## Context
GRAPH-004 asks that merges keep all statements, can be undone, and are logged, and 08 §3 tests that merge then undo restores the exact previous state. Statements carry a `key` that includes their entity ID and is unique among live statements (03 §4), so moving a statement to another entity means rewriting its key, and undoing that needs a record of every moved row. Strong-identifier auto-merge (GRAPH-003) runs on every write, so it also has to see entities that a concurrent write in the same case is creating, or two emits of the same thing can each miss the other.

## Decision
- **A merge moves nothing.** The merged entity keeps its statements and gets `merged_into`; the kept entity is the root of a cluster. Reads (`statements_of`, captions, edges, pivots) take the whole cluster, and entity-typed values that name a member resolve to its root when edges are rebuilt. Undo clears `merged_into`, rebuilds both sides and every entity whose statements name the merged cluster, which gives back exactly the previous statements and edges.
- **Writes aimed at a member stay on the member.** An emit whose strong identifier hashes to a merged-away ID, or a `PATCH` of a merged entity, stores its statements on that entity; the root shows them through the cluster, and undo gives them back with the member.
- **The kept entity shows the more specific schema.** `base_schema` is the entity's own schema; `schema` is the most specific of it and the schemata merged into it (FtM's `common_schema`: a Company merged into a LegalEntity makes it a Company). Schemata where neither is a kind of the other don't merge. Undo recomputes `schema` up the chain.
- **Split is the one operation that moves statements.** The chosen statements are copied, with their provenance and times, onto a new `hd-u-` entity and the originals are retracted; they stay on record. When the strong identifier moves, the new entity takes its fingerprint and the entity it came from drops it. The old entity's ID is still the hash of that identifier, so a later emit of it lands there again: the source says so, and the operator can split it off again.
- **Operator decisions stick.** Rejecting a suggestion, undoing a merge and splitting store the pair as a `rejected` row in `graph.merge_suggestion`. Auto-merge and suggestions skip any pair of clusters with such a row between them.
- **One graph lock per case.** Every graph change (write, retract, merge, undo, split, resolution, deciding a suggestion) takes `pg_advisory_xact_lock` on the case first and reads roots and schemata only after it, so changes in a case run one at a time. Resolution then always sees entities created by earlier writes, and two merges can't deadlock on each other's entity rows. This replaces the entity row lock ADR-0020 relied on for concurrent writers.
- **Resolution runs inline**, at the end of `write_entity`, in the same transaction, rather than as a post-job hook, so the graph never shows a duplicate that a strong identifier already resolves. AI proposals don't resolve until accepted (AI-001); M2.7 calls `resolution.resolve_entity` on accept.

## Alternatives considered
- **Move statements and log their IDs for undo:** rewrites keys, needs a per-merge table of moved rows, and an undo after later writes to the kept entity has to untangle which statements came from where.
- **A `same_as` edge table queried at read time:** what FtM's own deduplication does, but every read (graph, pivots, captions) would resolve clusters on the fly instead of reading the root's rebuilt caption and edges.
- **Resolution as a post-job hook:** cheaper per write, but the operator would see duplicates until the job ends, and operator writes would need their own trigger.
- **Entity row locks only:** a merge locks two entities that other writers may already hold in the opposite order, which deadlocks under concurrent emits.

## Consequences
- Merging and undoing are cheap and exact; a cluster's statements stay attributed to the entity that received them, which the entity API shows as `entity_id` on each statement.
- Graph writes in one case are serialised. At one operator's volume that's invisible; a bulk import into one case runs one write at a time.
- Code that reads an entity's statements must go through `queries.statements_of` (or `service.cluster_of`), not filter on `entity_id` alone.
