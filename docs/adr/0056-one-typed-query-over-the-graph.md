# 0056 — One typed query over the graph

- **Status:** Accepted (card Q2a, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** GRAPH-011; GRAPH-012, GRAPH-013 and AI-015 build on it; AI-001, GRAPH-004

## Context
The operator can filter a case's entities by type and expand a graph by up to three steps. There is no way to ask "the accounts of these people", "everything only `ti_rdap` says" or "who has a birth date in the seventies", and none to ask it over every case.

Four later cards ask the same kind of question: connections (Q3a) start from a set, one thing across cases (Q4a) reads values with their sources, questions in plain words (Q8a) have a model write the query, and dossiers (Q9a) show a set. The operator has to be able to open what a model asked, change it and run it again. So there has to be one form of question that a screen can build click by click, a model can write, and the database can keep.

Two rules hold for every answer. What a model only proposed isn't in the graph (AI-001), and a merged entity is one thing whose statements stay where they were (GRAPH-004).

## Decision
- **The query is data, in one shape.** A `Set` says which entities: found by tests, named one by one, or saved. Tests combine with `all`, `any` and `not`, and a set can be used inside a test (`linked … to`, `in`). How to show a set (`View`) and how to count it (`Count`) are apart from it, so that the same set serves a table, a graph and a chain. Each choice is written as an object with one key that names it, and unknown keys are refused: a later card adds a kind of set or test without changing an old one.
- **A value test is about one statement.** Property, value, source, evidence and time in one test are all true of the same live statement. That is what "an email that this tool gave" means, and two tests say the other thing.
- **Values are compared as entities are matched**, with `value_norm` and the cleaning rules of [03 §3](../03-data-model.md), not as text. A name that doesn't exist in the model is an error that suggests the right one, because a query that silently finds nothing looks like an answer.
- **Dates are as exact as they are known.** A range takes a date only if it lies inside for certain, and `maybe` takes those that could.
- **Relationships are left out of a list unless asked for.** They are the lines of the graph, and `linked` is how to ask about them.
- **A count carries its own test.** Each bucket holds the test that keeps exactly the entities it counted. The screen doesn't have to know how a month or a source becomes a filter, and neither does a model.
- **Every case, unless the query names some.** A caller can also give a scope: the only cases that are read, whatever the query says. Links and merges never leave a case, so narrowing to a case never changes what is true inside it.
- **A saved set is its query, or a fixed list.** A query is asked again each time. A list keeps the ids as they were put in and follows merges when read, so undoing a merge restores it. A set of a case never reaches outside it and is deleted with it. A set can be made from other sets, but not from itself, and one that others use can't be deleted.
- **This crate builds its SQL at run time**, the exception to [ADR-0045](0045-sqlx-one-baseline-migration-checked-queries-no-orm.md)'s checked queries: the statement's form depends on the query. It is confined to one module. Its text is made of constants, everything the caller gave is a bound parameter, and it runs in a read-only transaction with a limit of 20 seconds. Its other queries are checked as everywhere.
- **A second implementation holds it.** Because the compiler can't check that SQL, a test asks random searches of a random graph and compares each answer with a plain walk through the tables.

## Alternatives considered
- **A text language** (SQL, Cypher, a search syntax). A screen would have to parse what it shows, a model's typing mistakes would be syntax errors, and a saved text breaks when the grammar moves.
- **Filters in the URL**, as other lists have them. They can't hold a set inside a set.
- **A graph database or a search engine.** Postgres answers in about a second on 140,000 entities, and a second store would have to follow every write, merge and undo.
- **A materialised table with a row per entity.** Faster for whole-case counts, but every write, merge and undo has to keep it right. The numbers don't ask for it yet.
- **One query with every filter optional** (`$1 IS NULL OR …`), which sqlx could check. It can't nest, and Postgres plans it badly.
- **A fixed list that stores what each entity was merged into.** Undoing the merge couldn't restore it.

## Consequences
- The shape is a contract. Saved sets hold it in `graph.entity_set.query`: a kind of test can be added, but one that is renamed or removed needs a migration of what is saved.
- Q3a added a set whose start is left open (`start`) and one that fills it (`run`), so that a search of several steps can be run from another entity. Chains between two sets are searched step by step from both ends in the crate and not in one statement, since a recursive query can't leave out hubs or stop at the shortest. Q4a answers what an entity was on a past date and what it is the same as in another case beside the query, not as tests of it (03 §10.1); it respects the outer scope. Neither changes what is here.
- A query without a case reads every statement. At 1.26 million statements a whole-case page takes about a second and several counts up to four; at many times that a materialised row per entity becomes worth its upkeep.
- An entity whose every value was taken back is no longer found, which is what undoing an import (GRAPH-010) needs.
