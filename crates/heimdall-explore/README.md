# heimdall-explore

One typed query over the entity graph, for one case or all (card Q2a, GRAPH-011, [ADR-0056](../../docs/adr/0056-one-typed-query-over-the-graph.md)): a page of a table, counts by any property, and saved sets; and on top of it how two sets are connected (card Q3a, GRAPH-012). The Explorer screen over it is `frontend/src/features/explore/` (card Q2b), the one over chains `frontend/src/features/connections/` (card Q3b).

On top of it, one thing across cases (card Q4a, GRAPH-013): what is the same as an entity in other cases, every value with who says it, and all of that as it was on a past date. The page for it is card Q4b.

| Module | Holds |
|--------|-------|
| `query` | The query as data: `Set` (which entities), `Test`, `View` (columns and order), `Count` |
| `check` | A query held to the FollowTheMoney model, with errors that say what would work. Pure |
| `sql` | A checked set as SQL. The only place that builds a statement at run time |
| `run` | `Asked`, `page`, `counts`, `members`, and `begin`, the read-only snapshot they run in |
| `chains` | The shortest chains of links between two sets |
| `links` | What links two entities of a chain, and who says so |
| `connected` | The most connected things of a set |
| `sets` | Saved sets: as a query, or as a fixed list (`graph.entity_set`, migration 0028) |
| `same` | Which entities are one thing across cases (`links`), and the operator's word on it (`state`, `withdraw`; `graph.same_as`, migration 0029) |
| `across` | One thing across cases, now or on a past date, and what changed since |
| `vocabulary` | The types and properties a query can name |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

The crate only reads the graph. What it writes are its own saved sets and the operator's word on what is the same.

## The query

"The accounts of people from Russia, in this case":

```json
{"find": {"where": [
  {"case": ["01K…"]},
  {"type": {"is": ["UserAccount"]}},
  {"linked": {"by": ["owner"], "to": {"find": {"where": [
    {"type": {"is": ["Person"]}},
    {"value": {"kinds": ["country"], "is": ["Russia"]}}
  ]}}}}
]}}
```

A **set** is `{"find": …}`, `{"ids": […]}`, `{"saved": "<id>"}`, or one of the two of [a search run from another start](#searches-that-run-from-another-start). `find` keeps what passes every test in `where`:

| Test | True of an entity that |
|------|------------------------|
| `type` `{is, exact}` | is of one of these types, or of a kind of them unless `exact` |
| `case` `[ids]` | belongs to one of these cases |
| `value` `{props, kinds, is, contains, starts_with, from, to, maybe, sources, evidence, runs, first_seen, last_seen, min_confidence}` | has **one** value of which everything given is true |
| `linked` `{to, by, direction, link, at_least}` | is linked to something in the set `to`, by one of these relationships or properties; `link` tests the relationship itself |
| `mark` `[…]` | carries one of the marks of docs/12 §6 |
| `in` set | is in that set too |
| `all`, `any`, `not` | |

What is easy to get wrong:

- "An email from `ti_rdap`" is one `value` test. "An email, and something from `ti_rdap`" is two.
- Relationships (`Ownership`) are entities of their own. They are left out unless `find` says `"of": "links"`.
- `is` compares as entities are matched (docs/03 §3), after cleaning: `Russia` finds `ru`. For a property that names an entity it takes ids.
- A date is as exact as it is known. `1980` isn't in May 1980 for certain; `"maybe": true` takes it.
- A merged entity counts as what it was merged into, by any of its ids. One with no live statement isn't there: only proposed by a model, or all of it retracted.
- Text can be compared with a number where FollowTheMoney keeps numbers as text (`percentage`), if the property is named.

Every bucket of a count carries the `test` that keeps exactly the entities it counted, so a click on a count is that test added to `where`.

## Searches that run from another start

A search of several steps is a `linked` inside a `linked`. Put `{"start": {}}` where it starts, and it can be saved and run from anything; `{"start": {"is": ["Person"]}}` says what it takes. "Who else owns what this person owns":

```json
{"find": {"where": [
  {"linked": {"by": ["Ownership"], "direction": "out", "to": {"find": {"where": [
    {"linked": {"by": ["Ownership"], "direction": "in", "to": {"start": {"is": ["Person"]}}}}
  ]}}}},
  {"not": {"in": {"start": {}}}}
]}}
```

`{"run": {"set": {"saved": "<id>"}, "from": {"ids": ["…"]}}}` runs it. That is a set like any other: it can be counted, saved, kept as a list, searched for chains, or be what the next run starts from. Every open start in the set gets the same `from`. A saved set with an open start has `starts_from`, the types it takes (empty: any); it is null for the others. Asked for without a run, such a set is a 422.

## Chains

`POST /api/explore/chains` finds the shortest chains between something in `from` and something else in `to`. Without `to`, between the entities of `from`.

```json
{"from": {"ids": ["01K…"]}, "to": {"saved": "01K…"}, "max_links": 6, "longer": 1}
```

Four things link two entities, and each step of a chain has all that link its two, with sources, evidence and when they were seen:

| `kind` | |
|--------|--|
| `relation` | A relationship says so (`Ownership`), with what it says of itself |
| `property` | One names the other (an account's `owner`) |
| `value` | Both hold the same value, in one case. `shared` names the properties; left out, those whose values belong to one person or thing or to few (`check::SHARED`: phone, email, address, register numbers, …), and none when `by` names links |
| `same` | They are the same thing in two cases, by a strong match (GRAPH-006) or because the operator said so (GRAPH-013); never where the operator said they aren't. `"across": false` stays in the case |

| Field | Default | |
|-------|---------|--|
| `max_links` | 5 | Links in a chain, 1 to 8. Changing case is one |
| `longer` | 0 | Also chains up to this many links longer than the shortest, 0 to 2 |
| `by` | any | Only these relationships and properties, named as in `linked` |
| `hub` | 100 | A thing with more links than this (of those that `by` allows), or a value that more entities share, connects everything: chains go round it. The answer lists them in `hubs` |
| `through` | | Go through these however many links they have |
| `avoid` | | A set never to go through, to look round what is known already. It wins over `through` |
| `limit` | 10 | Chains listed, up to 100; `total` says how many there are |

- A chain touches the two sets only with its ends, so an end can be a hub. A relationship is a link and never an end.
- What is in both sets is listed in `in_both`: a chain of no links.
- The shortest come first; of one length, those through the least connected things.
- `searched` is the length up to which every chain was looked at. `stopped` says why it wasn't all that was asked for: `size` or `time`.

`POST /api/explore/connected` ranks a set by how many different things each of its entities is linked to, with the links counted by what they are. `to`, `by` and `direction` narrow what counts: what most of these people have to do with is `{"set": <everything>, "to": <these people>}`.

## Building on it

`Asked::new(conn, &set, loc, scope)` checks a set and gives something that can run. `scope` is a wall: the only cases it may read, whatever the query says. A question to a hosted model passes the cases that aren't `local_only`.

`Asked::sql()` starts a statement with two common tables, for a question of your own on top of a set:

- `picked(id, case_id, schema, caption, updated_at)`: the set, one row an entity;
- `merged(member, root)`: what each merged entity counts as, for the cases the set can lie in.

`sql::STATEMENTS`, `sql::ROOT` and `sql::LIVE` read statements through them. Everything a caller gives is bound with `push_bind`; `push` takes constants only.

**A new kind of test** is a variant of `query::Test`, its check in `check`, its `SELECT` of ids in `sql::ids`, its schema in `data/openapi.json`, and a case in the second implementation of `tests/random.rs`. Old queries and saved sets stay as they are.

`chains::chains(conn, &query, loc, scope)` and `connected::connected(conn, &query, limit, loc, scope)` take the same wall. A chain never enters a case outside it, also not over a match.

## One thing across cases

`across(conn, entity_id, scope, at)` answers `GET /api/entities/{id}/across`. The rules are in docs/03 §10.1. For a caller:

- `entities` are the clusters that are one thing, each a root with its case; `links` say why. Everything else on the page names one of them by `entity_id`.
- A property with `disagree` can have only one true value (`across::SINGLE`) and has several that can't all be right. `1980` and `1980-05-02` agree.
- To ask more about the thing, give the ids of `entities` to a query as `{"ids": […]}`. There is no test for "is the same as" or for a past date: a search is about the graph as it is.
- `scope` is a wall here too: an entity, a name or a word of the operator's from outside it doesn't show. A question to a hosted model passes the cases that aren't `local_only`.

`same::links(conn, ids, scope, at)` gives the matches of up to about 50,000 entities at once, one step far, for whoever follows links from case to case. It is linear in what it finds.

A new rule for what is the same goes into `same::step` and into `heimdall_graph::crosscase`; the random test compares the two.
## Limits

100 tests in a query with those of its saved sets, 12 levels, 1,000 values in a test, 10,000 entities named one by one or in a fixed list, 30 columns, 3 sort keys, 10 counts at once, 500 rows or 200 buckets an answer. A statement stops after 20 seconds with a 503.

Chains: 10,000 entities at each end, 200,000 to avoid. A search stops, and says so, at 200,000 entities or 2,000,000 links read, or after 20 seconds; of one length it puts at most 5,000 chains together.

On 140,000 entities with 1.26 million statements (Postgres 16, 4 cores, debug build): a page of a narrowed search 0.1 to 0.9 s, of all 87,400 entities of a case 0.5 s, of every case 1 s, two links deep over every case 1 s; four counts at once 0.2 to 4 s.

Chains in a case of 130,000 entities (70,000 things, 60,000 relationships; 1,000,000 statements with two more cases; the same machine and build): between two things 0.9 to 2.8 s, up to 8 links long; 2,500 companies to 5,500 people 1.7 s, and 5.7 s with chains two links longer. Nearly all of that is the matching with other cases: without it, 0.05 s by links only and 0.2 s with shared values. The most connected of all 70,000 things: 1.3 s.

A page across cases holds 100 entities, 20,000 statements, 200 values a property, 50 statements a value, and 500 links, notes and changes of each kind; `truncated` says when there was more. On 159,000 entities with 1.3 million statements in three cases (release build): a person in three cases 0.13 s, on a past date with the changes since 0.25 s; one with 7,500 names and 9,000 links 0.3 to 0.7 s; the matches of 47,000 entities at once 4.3 s.

## Tests

`tests/explore.rs` has a test for each rule, through the routes; every request taken and every answer is held to `data/openapi.json`. `tests/random.rs` asks 300 random searches of a random graph and compares each, its counts and its pages with a second implementation that goes through the tables entity by entity; `HEIMDALL_EXPLORE_SEED` picks another graph. `tests/chains.rs` has the rules of chains, runs and rankings, and `random.rs` compares 250 random questions about chains with a second implementation that tries every way through the graph, 100 runs with the same search written out, and 100 rankings. `tests/across.rs` does the same for one thing across cases, and holds the past to the present: it looks at entities at many moments of a random history of writes, retractions, merges, splits and decisions, and asks for those moments again at the end; the same variable picks another history. All need the test Postgres (docs/08 §8).
