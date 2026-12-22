# 0055 — An import is a batch that can be undone

- **Status:** Accepted (card Q1a)
- **Date:** 2026-12-22
- **Related requirements:** GRAPH-010 (new), GRAPH-003, GRAPH-004, GRAPH-008; the base of GRAPH-009 (Q1b) and INV-011 (Q6)

## Context
An entity stream could be imported (X.2), but not taken back: the operator would have had to retract thousands of statements by hand and undo the merges one at a time. That is the first thing anybody needs after loading a spreadsheet with the wrong column mapped. Nothing said which import stated a value or where in the file it stands, and 5,000 entities took 36 s because every value was written, resolved and refreshed on its own.

Statements are never deleted and merges never move them ([ADR-0022](0022-merges-keep-statements-in-place.md)), so most of an undo is already possible. What was missing is knowing what an import did, and deciding what undoing it means once other things have happened in the case.

## Decision
- **An import is a row** (`graph.import`: the file, its source name, who, when, the counts and the first problems). **Every statement it states has a link to it** (`graph.import_statement`) with the sheet and the line or row. A value two imports state is one statement with two links.
- **Undoing means: as if the file had never been loaded.** Not "the case as it was then", because work done since has to stay.
  - A statement is retracted when only imports state it (`statement.import_only`) and none of them still stands. The operator stating the same value from the same file by hand clears the flag.
  - A merge the system made is taken back when what is left no longer supports it. One that something else supports stays. What came apart is resolved again, so entities that still belong together are one afterwards. So is what was held together by an entity that only the import stated: they merge anew without it, because it would go on lending them its schema. The pairs are **not** kept apart, because nobody said that they differ: loading the file again merges them again.
  - Decisions of the operator stay: their merges, their splits, pairs they keep apart. The entity they decided about may be one that only the import stated, with what other sources say merged into it. Their decision then goes on for that, if it had been merged in by then and still belongs together. Where it comes apart into several, it goes on for none, because the operator didn't say which they meant.
  - Open suggestions are weighed again, and those nothing supports go.
  - An entity about which nothing is stated any more is hidden (`entity.emptied`). Its row and its retracted statements stay on record. If something still names it (an adapter linked it to a person, say) and one entity is left of those it was merged with, it leads there.
- **One undo for each import, for good.** Loading the file again is a new import and gives the same ids.
- **A load is worked out in memory and written in sets.** The matching rules of GRAPH-003 moved from one query for each entity to one matcher (`matching`) that reads what it needs of the case in a few queries. Single writes use the same matcher, so there is one set of rules, and the recorded answers of the Python backend hold for it.
- **One audit row for each import** and one for each undo, with the counts, next to one for each merge made or taken back. A `statement.create` row for each of 100,000 entities would say nothing the import's row and links don't.
- **A load suggests at most 2,000 pairs,** the best ones, and none from a name, phone number or address that more than 50 entities share. The rest is counted. Merges have no such limit.

## Alternatives considered
- **A copy of the case before each import, put back on undo:** loses everything done since.
- **The import as part of the statement's key,** so that each import has its own statements: loading a file twice would double every value on screen.
- **Delete what the import made:** statements are the record of what was once believed, and evidence bundles refer to them.
- **Keep the pairs of a taken-back merge apart,** as undoing one merge by hand does: the operator then said that the two differ. Here they only said that the file was wrong.
- **`COPY` into the tables, or loading without indexes:** faster still, but the case would have to be closed to everything else meanwhile, and the goal was met without it.

## Consequences
- On four cores 50,000 table rows with three entities each (112,501 entities, 487,503 values) load in 87 s and are undone in 49 s; 5,000 people take 3 s where they took 36 s. The limits of one load are now 150,000 entities and 600,000 values.
- The case's graph is locked for as long; other cases aren't.
- Postgres is told the new size of the tables at the end of a big load (`graph.refresh_statistics`, which runs as the tables' owner). Without that the entity list took minutes until autovacuum came by.
- Anything that loads a file (Q1b, Q6) fills a `Batch` and gets the list, the places and the undo with it. A write by hand or by an adapter needs nothing.
- The graph's queries leave out entities with `emptied` set; a new query over `graph.entity` has to do the same, or go by live statements.
