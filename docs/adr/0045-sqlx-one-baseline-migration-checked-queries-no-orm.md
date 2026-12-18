# 0045 — sqlx: one baseline migration, checked queries, no ORM

- **Status:** Accepted (part of the Rust plan the owner chose on 2026-12-18; built by card R1)
- **Date:** 2026-12-18
- **Related requirements:** CORE-006 (the audit log is the first table the Rust tree reads and writes); every requirement that stores data keeps its ID and status

## Context
[ADR-0043](0043-rust-backend-rewritten-bottom-up-switched-once.md) rewrites the backend in Rust and keeps the database as it is: Postgres with PostGIS, the same five schemas, the same two roles (the owner runs migrations, the runtime role can't change the audit log). The Python backend reached that database through SQLAlchemy models and kept its schema with twelve Alembic migrations. Both exist only because of Python, so the port replaces them instead of copying them.

Three things have to hold across the replacement:
- **The schema must not move.** Every later crate writes SQL against it, and the API recording is replayed against it.
- **A database the Python backend built must stay usable**, as long as the owner hasn't said that no data carries over at the switch.
- **The audit chain must not break.** A row is hashed over its own canonical JSON, so the Rust code has to produce and check the same bytes Python did.

Most of this code is written by agents and reviewed by one person. A query that names a column that doesn't exist, or reads a nullable column as if it weren't, should fail the build and not a test someone has to think of.

## Decision
- **sqlx, with queries checked at build time.** SQL is written by hand in `sqlx::query!` and its siblings, which check each statement against the schema and type its parameters and columns. What sqlx learned is committed in `.sqlx/` (one small file per query), so a build needs no database. CI rebuilds that data from a freshly migrated database and fails when a query, a migration and `.sqlx/` disagree. The unchecked `sqlx::query` is for what can't be checked: statements built at run time (the test kit's `CREATE DATABASE`) and Alembic's own version table, which is not part of the schema.
- **No ORM and no shared models.** Each crate writes the queries for its own tables and takes a `&mut PgConnection`, so the caller decides where a transaction begins and ends. `heimdall-store` gives out the pool and the transaction; a transaction dropped without `commit()` rolls back.
- **Migrations are SQL files in `migrations/`**, named `NNNN_description.sql`, compiled into the binary and run by sqlx as the owner role (`HEIMDALL_DB__MIGRATION_URL`), each in one transaction. They only go forward: Alembic's downgrades are not ported, and going back is a restore from backup ([10](../10-runbook.md)). sqlx records what ran in `_sqlx_migrations` in the `public` schema, where the runtime role has no rights, and refuses to run when an applied file was edited.
- **One baseline, `0012_baseline.sql`**: the schema exactly as Alembic leaves it at its head (revision `0011`, which follows `0012`), with no data. The numbers 0013 to 0021 stay with the cards that reserved them ([09](../09-roadmap.md)) and are sqlx file numbers from here on.
- **The baseline is held to Alembic by a fixture, in both directions.** `scripts/rust_parity/store_fixtures.py` builds a database with Alembic and writes what it looks like (tables, columns in order, defaults, constraints, indexes, sequences, the trigger function, grants and default privileges) to `crates/heimdall-store/tests/fixtures/schema.json`. The Rust tests build a database from the baseline and compare it with that file; the backend CI job reruns the generator and fails when the file no longer matches Alembic. So the two can't drift apart while both exist.
- **`heimdall db adopt` takes over a database the Python backend built.** It checks that `core.alembic_version` holds exactly Alembic's head, records the baseline as applied without running it, and runs what came after. Any other revision is refused with what to do. The plain runner refuses a Python-built database and names `adopt`. `core.alembic_version` is left in place. The functions are in `heimdall-store`; the command itself arrives with the CLI (card R22).
- **The pool behaves as the Python one did where it matters.** Building it connects to nothing; a connection is checked before it is handed out; a caller waits at most 30 seconds for one. `HEIMDALL_DB__POOL_SIZE` is the most connections a process opens.
- **The audit log hashes the same bytes.** `row_hash = SHA-256(prev_hash || canonical_json(row))` with Python's canonical JSON and timestamp text, under the same advisory lock. An append is refused outside a transaction, because the lock lasts only as long as the transaction. When the chain is verified, numbers in the stored details are read as Python's `json` module reads them (digits alone are an integer of any size), so every row gets the verdict Python gave it.
- **Each database test has its own database**, copied from a migrated template on the test Postgres (`heimdall_store::testing::TestDatabase`), so tests run in parallel. Crates above the store use the same kit.

## Alternatives considered
- **An ORM (SeaORM, Diesel).** Models and a query builder give back what SQLAlchemy gave, and hide the SQL the same way. With checked queries the compiler already catches the mistakes an ORM's types would, and the SQL in the code is the SQL that runs. Diesel's own migrations and schema file would be a second source of truth beside the SQL files.
- **Port the twelve Alembic revisions as twelve SQL files.** Keeps a history nobody will run: no database is ever built at revision 0007 again. One file that is proven equal to the head is shorter and can be read.
- **Keep Alembic for migrations until the switch.** Then every Rust card that adds a table would write Python, against the freeze, and the Rust tests would need the Python environment.
- **The baseline taken from the SQLAlchemy models instead of from a migrated database.** The models leave out what only the migrations do: the append-only trigger, the grants, the default privileges.
- **Checking the baseline in CI by building both databases side by side.** It needs Alembic and the whole Python environment in the Rust job. The fixture carries the same comparison with one more step and keeps the two jobs apart.

## Consequences
- Changing a query or a migration needs a migrated database once, to refresh `.sqlx/`: `cargo sqlx migrate run`, then `cargo sqlx prepare --workspace`, with `DATABASE_URL` naming the owner role ([08 §8](../08-test-plan.md)). `.sqlx/` has one file per query, named by the query's hash, so parallel cards rarely touch the same file.
- The baseline file is frozen from the moment a database has run it. A mistake in it is fixed by a later migration.
- Not ported, because they exist only because of Python: Alembic's downgrades; SQLAlchemy's overflow, which let a process open ten connections beyond `pool_size` under load; the declarative models.
- sqlx connects with the session time zone set to UTC. The Python driver left the server's default. SQL that turns a timestamp into text or into a date now always does so in UTC.
- sqlx's manifest names its MySQL and SQLite drivers, so they appear in `Cargo.lock`; they are not built.
- If the owner decides that no existing data carries over at the switch, `adopt` and its tests are deleted and nothing else changes.
- Ported as it is and worth knowing: a float of 1e16 or more in an audit row's details makes that row fail verification, in Python and here. `append` hashes it as Python prints it (`1e+16`), jsonb keeps the decimal, and it is read back as the integer `10000000000000000`. No caller writes such a value today (details hold ids, names, counts and flags).
