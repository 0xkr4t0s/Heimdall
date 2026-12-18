# heimdall-graph

The entity graph in Rust (card R9, ADR-0043): statements with provenance, the one write path behind `ctx.emit_entity` and the operator's API, edges, reads, entity resolution, the AI proposals queue, cross-case matches, and their HTTP routes. It replaces `backend/heimdall/graph/` apart from the FollowTheMoney parts (`heimdall-ftm`), plus `api/routes/graph.py`, `api/routes/resolution.py` and the proposals routes of `api/routes/ai.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `service` | `write_entity`, `retract_statement`, the case's graph lock, merge roots and clusters, captions, fingerprints and edges rebuilt in the writing transaction, `Source` (operator, adapter run, AI run) | `graph/service.py` |
| `edges` | The edges an entity's entity-typed values make | `graph/edges.py` |
| `resolution` | Strong-identifier auto-merge, merge suggestions, merge, undo, split, the merge log | `graph/resolution.py` |
| `proposals` | The AI proposals queue: list, accept with edits, reject | `graph/proposals.py` |
| `crosscase` | Entities matching an entity of another case | `graph/crosscase.py` |
| `queries` | Entity lists, an entity's statements, value pivots, neighbourhoods, the whole-case view, facets | `graph/queries.py` |
| `models` | The rows of `graph.*` | `graph/models.py` |
| `routes` | `router()`, the 18 routes; `routes::input` (request bodies and `since` read as pydantic reads them), `routes::output` (pydantic's JSON) | `api/routes/graph.py`, `resolution.py`, `ai.py` (proposals) |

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

## Differences from the Python reference

Everything else answers as Python answers.

- **Integers beyond 64 bits in a request body** (a statement id, an `edits` key). pydantic reads them; here they are refused with `Input should be a valid integer` (or `…unable to parse string as an integer` for text). No statement has such an id, and Python then fails in its own way.
- **Case folding for the cross-case caption order** is computed from the Rust standard library's case mapping plus the three groups where that differs from Python 3.12's `str.casefold` (Cherokee, `ı`, `ẞ`); characters whose case Unicode changed after 15.0 can sort differently.
- **`repr` in error messages** decides which characters are printable from the `unicode-properties` tables, which may follow a newer Unicode version than Python 3.12's.
- **An unexpected failure** (a database error) is answered as a problem with status 500 and detail `Internal Server Error`; Starlette answers plain text. `heimdall-api` decides the final form.
- **jsonb read back**: `ai_meta` is read through `serde_json`, so an integer beyond 64 bits in it would come back as a float (the store's finding, `heimdall-store`). Keys are written in Postgres's jsonb order, as Python returns them.

## Python behaviour ported as it is

Listed for a later decision; none was changed in passing.

- `split` copies the chosen statements to the new entity without their `ai_meta`, so an accepted AI statement loses its model and cited passage when split off.
- Suggestion order ties (same score and time) fall back to the suggestion's random id, so two equal suggestions can come in either order; the parity test compares tied suggestions without their order.
- `find_by_value` takes `DISTINCT … LIMIT` without an `ORDER BY`, so which matches fill the limit is up to the database.
- `_recompute_schema` and `_suggest` walk entities without an `ORDER BY`; with more than one candidate the database's order decides.
- A proposal's `model` and `prompt` are read from its first statement's `ai_meta`; a value there that isn't text fails the response model (a 500).
- `GET` and `PATCH /entities/merge` reach the entity routes with `merge` as the id (Starlette tries routes in order).
