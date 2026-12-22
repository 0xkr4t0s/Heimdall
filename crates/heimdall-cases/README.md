# heimdall-cases

Layer 3 of the Rust backend (card R15, [ADR-0043](../../docs/adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): cases, notes and the global search, with their routes. Ported from `backend/heimdall/cases/`, `backend/heimdall/search/`, `api/routes/cases.py` and `api/routes/search.py`.

## API

- `service`: `create_case`, `get_case`, `update_case` (takes `CaseChanges`), `delete_case`, `list_cases`, `create_note`, `update_note`, `delete_note`, `list_notes`, `clean_tags`. Each takes the caller's `&mut PgConnection`; the ones that change rows audit in the caller's transaction (`heimdall_store::audit::append`). Refusals are `CaseError::Refused { status, detail }` with the Python texts.
- `search::search(conn, q, case_id, kinds, limit, offset)` returns a `Page` of `Hit`s; `note_title` and `segments` are the pure helpers.
- `routes::router::<S>()` (needs `Database: FromRef<S>`) holds `GET/POST /cases`, `GET/PATCH/DELETE /cases/{case_id}`, `GET/POST /cases/{case_id}/notes`, `PATCH/DELETE /notes/{note_id}` and `GET /search`. `heimdall-api` (R21) nests it under `/api`, inside its operator sign-in layer, security headers and fallbacks. `routes::openapi()` is these routes' part of the frozen OpenAPI document.

## How parity is proven

`scripts/rust_parity/cases_fixtures.py` (run from `backend/`; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes:

- `tests/fixtures/scenario.json`: 121 requests to the Python routes over a scratch database holding made-up seed rows, recorded twice on two fresh databases and masked as `heimdall-contract` masks the API recording, then the audit rows. `tests/scenario.rs` inserts the same seed and replays it with `heimdall-contract`'s comparison.
- `tests/fixtures/pure.json`: the pure helpers on hand-picked and seeded inputs. `--fuzz N --out FILE` writes a bigger set; `CASES_PURE_FIXTURE=FILE cargo test -p heimdall-cases --test parity` runs on it.

`tests/contract.rs` replays the case and note exchanges of the bundled API recording.

## Python behaviour ported as it is

- A title of only whitespace passes `min_length=1` and is stored empty: the strip comes after validation.
- Any field present in a patch is "applied" even when unchanged: `updated_at` moves and an audit row is written. `{"status": "open"}` on an open case is audited as `case.reopen`; archiving an archived case again as `case.archive`.
- `updated_at` on update comes from the application's clock (`utcnow()`), `created_at` from the database's `now()`.
- `GET /cases` and `GET /cases/{id}/notes` answer a page with `next_cursor` always `null`: they never page.
- Unknown body fields are ignored (`POST /cases` with `status` or `id` creates an open case with a new id).
- Notes can be written on an entity that was merged into another.
- `GET /search?case_id=` (empty) filters by the empty case id and finds nothing.
- A search cursor's offset may be `true` or `false` (read as 1 and 0); an offset beyond 64 bits signed is a 500, because asyncpg can't send it.

## Where it differs from the reference

- Lower case comes from Rust's Unicode tables, which are newer than Python 3.12's (Unicode 15.0). Over every code point alone and in context (4.4 million tags), 324 differ, all characters added or re-cased after Unicode 15 (`Ᲊ`, `Ꟍ`, final sigma next to `ʕ`). `str.strip` agrees on every code point.
- A cursor offset written as an integer beyond 2^64 is a 400 here (serde reads it as a float) where Python answers 500.
- The search SQL is one checked query whose four parts are switched on by parameters, where Python strings together only the parts asked for. The rows and their order are the same.
- Request bodies are read by `heimdall-http` (card R5). Two of its differences show here: for some JSON mistakes the 422 points at a neighbouring character (`{"title": "x",}` is 14 in Python, 15 here; `{"title": nope}` 10 and 12), and numbers too large for a float (`1e400`) are refused where Python reads infinity.
