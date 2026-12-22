# heimdall-graph

The entity graph in Rust (card R9, ADR-0043): statements with provenance, the one write path behind `ctx.emit_entity` and the operator's API, edges, reads, entity resolution, the AI proposals queue, cross-case matches, and their HTTP routes. It replaces `backend/heimdall/graph/` apart from the FollowTheMoney parts (`heimdall-ftm`), plus `api/routes/graph.py`, `api/routes/resolution.py` and the proposals routes of `api/routes/ai.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `service` | `write_entity`, `retract_statement`, the case's graph lock, merge roots and clusters, captions, fingerprints and edges rebuilt in the writing transaction, `Source` (operator, adapter run, AI run) | `graph/service.py` |
| `edges` | The edges an entity's entity-typed values make | `graph/edges.py` |
| `resolution` | Strong-identifier auto-merge, merge suggestions, merge, undo, split, the merge log; new in Rust, "same avatar" suggestions from `HdSameAvatar` links (INV-003) | `graph/resolution.py` |
| `proposals` | The AI proposals queue: list, accept with edits, reject | `graph/proposals.py` |
| `crosscase` | Entities matching an entity of another case; what the operator said about two of them (`graph.same_as`, written by `heimdall-explore`) comes before the rules | `graph/crosscase.py` |
| `queries` | Entity lists, an entity's statements, value pivots, neighbourhoods, the whole-case view, facets | `graph/queries.py` |
| `models` | The rows of `graph.*` | `graph/models.py` |
| `stream` | Entity streams in and out (GRAPH-008): `export`, `read`, `import` | none (card X.2) |
| `routes` | `router()`, the 18 routes; `stream_router()`, the 2 of entity streams; `routes::input` (request bodies and `since` read as pydantic reads them), `routes::output` (pydantic's JSON) | `api/routes/graph.py`, `resolution.py`, `ai.py` (proposals) |

Every database function takes the caller's `&mut PgConnection`; functions that change the graph audit, so they must run in a transaction. `routes::router::<S>()` needs only `Database: FromRef<S>`. `heimdall-api` (R21) mounts it under `/api` behind the operator sign-in, security headers and fallbacks; each request is one transaction, committed on success and rolled back on any error, as `api/deps.py` does.

Not here: `GET /entities/{entity_id}/pivots` needs the adapter registry and the job rules, so it comes with `heimdall-jobs` (R18).

## Checking it against Python

Three sets of fixtures, all written by the Python reference (`docs/08` §8 rule 2):

- `tests/parity.rs` replays `tests/fixtures/scenarios.json`: 19 hand-written scenarios named after the Python integration tests they mirror (`graph003_weak_matches_become_suggestions`), and 40 seeded random ones that mix writes, retractions, merges, undo, splits, suggestion and proposal decisions and reads over a small pool of names, emails, phones and LEIs. Each scenario runs on an emptied database and must give Python's answer to every operation and leave Python's rows (entities, statements, edges, suggestions, merge log, audit). Random ids (`hd-u-…`, merges, suggestions) are compared as `U1`, `M1`, `S1` in creation order; statement and edge ids are compared as they are. `pure.json` covers statement keys, edges and schema compatibility.
- The same file checks `inputs.json`: 448 request bodies through the routes' pydantic models (hand-written and random), the `since` values, and floats as pydantic writes them.
- `tests/contract.rs` replays the 77 exchanges of the API recording (`heimdall-contract`, R7) that call these routes, in order, against `router()`: status, headers and body must be what the Python API answered.

Regenerate from the repository root (needs the test Postgres; it builds and drops a scratch database; a rerun writes the same files):

```sh
PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/graph_fixtures.py
```

To go beyond the committed cases, write a bigger set elsewhere and point the tests at it:

```sh
PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/graph_fixtures.py --random 200 --seed 2 --out /tmp/graph
GRAPH_PARITY_DIR=/tmp/graph cargo test -p heimdall-graph --test parity
```

The card ran 200 random scenarios on seed 2 and 20,000 random bodies on seed 7 with no difference. `GRAPH_PARITY_ONLY=<name>` runs one scenario.

## Entity streams (card X.2, GRAPH-008)

`stream::export` writes a case as FollowTheMoney JSON lines and `stream::import` states such a file in a case; what they do is in docs/03 §5.1, the routes in docs/07. There is no Python version.

- `routes::stream_router::<S>()` is separate from `router()` because it also needs `EvidenceFiles: FromRef<S>`, which opens a stored evidence file by its hash: the blob store is `heimdall-evidence`'s, a crate of the same layer. `routes::openapi()` is the two routes' part of the API document (`data/openapi.json`); the other routes' part is in `heimdall-api`.
- `stream::export` takes a connection, a case and a `Vocabulary`, so another crate can call it. `stream::export_selected` writes only the entities named, and leaves out values that name any other: the case export (docs/05 §7) uses it.
- An import audits at its end, because every audit row takes the one lock on the hash chain and other work would wait for it.
- An import tells Postgres to plan each query for the data it has now: tables that grow a thousandfold inside one transaction have no fresh statistics, and the cached plans scan them.
- `resolution::suggest` looks up only name, phone and email across the case and compares the other properties of a rule among the entities those find. The answers are the same as before (the parity scenarios and 200 random ones on seed 41), and a new entity no longer costs a scan for every address and country it shares.
- Known limits: many entities with one phone number, email or name and country still make a suggestion for every pair, as the rules say. An import can't be undone in one step. A nested entity as a value (`{"id": …}`) is read as a reference to its id only.

The fixture comes from the library itself:

```sh
uv run --no-project --python 3.12 --with followthemoney==4.11.0 python scripts/rust_parity/ftm_stream_fixtures.py
```

## Differences from the Python reference

Everything else answers as Python answers.

- **Integers beyond 64 bits in a request body** (a statement id, an `edits` key). pydantic reads them; here they are refused with `Input should be a valid integer` (or `…unable to parse string as an integer` for text). No statement has such an id, and Python then fails in its own way.
- **Case folding for the cross-case caption order** is computed from the Rust standard library's case mapping plus the three groups where that differs from Python 3.12's `str.casefold` (Cherokee, `ı`, `ẞ`); characters whose case Unicode changed after 15.0 can sort differently.
- **`repr` in error messages** decides which characters are printable from the `unicode-properties` tables, which may follow a newer Unicode version than Python 3.12's.
- **jsonb read back**: `ai_meta` is read through `serde_json`, so an integer beyond 64 bits in it would come back as a float (the store's finding, `heimdall-store`). Keys are written in Postgres's jsonb order, as Python returns them.

An unexpected failure (a database error) is logged and answered with Starlette's plain-text `500 Internal Server Error`, as the Python app answers it.

## Python behaviour ported as it is

Listed for a later decision; none was changed in passing.

- `split` copies the chosen statements to the new entity without their `ai_meta`, so an accepted AI statement loses its model and cited passage when split off.
- Suggestion order ties (same score and time) fall back to the suggestion's random id, so two equal suggestions can come in either order; the parity test compares tied suggestions without their order.
- `find_by_value` takes `DISTINCT … LIMIT` without an `ORDER BY`, so which matches fill the limit is up to the database.
- `_recompute_schema` and `_suggest` walk entities without an `ORDER BY`; with more than one candidate the database's order decides.
- A proposal's `model` and `prompt` are read from its first statement's `ai_meta`; a value there that isn't text fails the response model (a 500).
- `GET` and `PATCH /entities/merge` reach the entity routes with `merge` as the id (Starlette tries routes in order).
