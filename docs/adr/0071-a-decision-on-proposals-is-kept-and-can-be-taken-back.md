# 0071 — A decision on AI proposals is kept as a whole and can be taken back

- **Status:** Accepted (card V9)
- **Date:** 2026-12-23
- **Related requirements:** UI-014, AI-001, AI-002, GRAPH-003, GRAPH-013

## Context
Proposals are reviewed by key, one after another, and all that are left from a source at once. Whoever works at that speed presses the wrong key now and then. An accepted proposal does more than change its state: an edited value becomes the operator's own statement, the entities a link names come along, and entity resolution may merge what came in with what was there. The tables said what each statement is now, not which of them were decided together or what a merge was caused by, so there was nothing to take back.

## Decision
- **A decision is what the operator did in one go,** whether that was one proposal or forty. It has a row in `graph.proposal_decision`, with a link to every statement it touched and what became of it, the entities it brought into the graph and the merges it caused. The routes that decide one proposal write one as well.
- **Many proposals are decided each on its own.** One that can't be accepted is left as it was, with the reason, and the others go through. What a link points at is decided before the link, so that the operator's edits to it count.
- **Undo restores,** it doesn't add a second decision: the statements are proposals again, the edits and the entities that came with them are gone, the merges are taken back. Resolution then runs over what is left, because something said since may ask for the same merge.
- **Undo is all or nothing, and refuses once something rests on the decision:** a later merge of one of the entities, a value of it that was retracted or split off, and, where the entity would leave the graph, a link to it, more said about it, a note, a word about another case or a block of a dossier. The refusal names it. Nothing is deleted to make an undo possible.
- **What others say stays.** A value that an adapter or the operator stated as well, before or after, isn't the decision's to take. When two decisions came to the same edited value, the later one keeps it.
- **A pair whose merge is taken back isn't kept apart.** The operator took back a proposal and said nothing about whether the two are the same, so accepting it again merges them again. Undoing a merge by hand still keeps the two apart.

## Alternatives considered
- **Read it from the audit log:** it has no link from a merge to the decision that caused it, and the log is a record, not a source the graph is rebuilt from.
- **Undo in the browser, by delaying the call for some seconds:** no undo after a reload, and Accept would look done before it is.
- **A plain "back to proposed" per statement:** leaves the merges, the edits and the entities that came along.
- **Take back what was built on it too:** one key would remove notes and links that the operator made on purpose.

## Consequences
- Decisions made before migration `0040` have no row and can't be undone.
- An undone decision leaves no trace in what a past date shows (GRAPH-013): `decided_at` is empty again, so its proposals read as never decided. The audit log has both, the decision and the undo.
- Whatever else comes to rest on an entity has to be added to `refuse_built_on` in `heimdall-graph`. Membership in a saved list doesn't stop an undo: the list keeps the id and shows the entity again once it is back.
