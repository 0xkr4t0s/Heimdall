# 0020 — Graph edges as a table rebuilt per entity, not a materialised view

- **Status:** Accepted
- **Date:** 2026-10-11
- **Related requirements:** GRAPH-002, GRAPH-005, AI-001

## Context
[03 §4](../03-data-model.md) planned `graph.edge` as a materialised view over the statements, refreshed on every write. Building it in M2.2 showed three problems:
- Which statements make an edge depends on the FtM model: an edge schema (`Ownership`, `HdResolvesTo`) pairs its `edge_source` and `edge_target` values, while any other entity-typed property (`UserAccount.owner`) is a property edge. SQL doesn't know the model, so the view would need a copy of it in a table that migrations keep in step with FtM upgrades.
- `REFRESH MATERIALIZED VIEW` needs the view's owner, but the runtime connects as `heimdall_app`, which owns nothing (06 §5). It would need a `SECURITY DEFINER` function.
- A refresh recomputes the whole view, for every case, on every `emit_entity`. Adapters emit many entities per run, so writes would get slower as the database grows, and `CONCURRENTLY` only avoids blocking readers.

## Decision
`graph.edge` is a plain table. Each row records the entity whose statements produced it (`entity_id`). Every write to an entity's statements (emit, operator add, retraction, later merge and AI accept/reject) deletes that entity's edges and inserts them again from its live statements, in the same transaction, using the FtM model in Python (`heimdall.graph.edges.edges_for`). The write first upserts the entity row, which takes its row lock, so concurrent writers to one entity queue up and the second one rebuilds from both writers' statements.

Columns: `case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed`. For an edge schema, `rel_entity_id` is the interval entity and `prop` is null; for a property edge, `prop` names the property and `rel_entity_id` is null. "Live" means not retracted and not an AI statement that is still proposed or was rejected (AI-001).

## Alternatives considered
- **Materialised view with a schema lookup table:** needs a migration whenever an edge schema changes, a definer function to refresh, and a full recompute per write.
- **Plain view:** always current, but it needs the same lookup table, and every neighbourhood query would re-derive edges from the statement table.
- **Refresh after each job instead of each write:** cheaper, but the graph would lag the statements while a job runs, and operator edits would need their own refresh path.

## Consequences
- Edges are always consistent with the statements, and a write's cost depends only on the entity it touches.
- Any new code path that changes statements must call `graph.service.refresh_entity` in its transaction. M2.3 (merge/split) and M2.7 (accepting AI proposals) are the next ones.
- A dangling reference can't happen through the write path, which checks that every entity-typed value names an entity of the same case. Neighbourhood queries still join `graph.entity` and skip merged-away entities.
