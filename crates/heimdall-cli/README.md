# heimdall-cli

Layer 7 (card R22, docs/02 §5.1): the one binary, `heimdall`. Ports `backend/heimdall/cli.py` (Typer 0.27, Click 8.5). The commands keep the Python names, options and output, so `deploy/docker-compose.yml`, the backend image's `CMD` and the runbook (docs/10 §10) work unchanged at the switch (card R26).

| Command | Does | Built on |
|---------|------|----------|
| `api [--host] [--port]` | serves the API and the SPA | `heimdall_api::run` |
| `worker [--queue]`, `collector` | a worker of one queue; the collector's heartbeat. Stop on Ctrl-C or SIGTERM | `heimdall_worker::worker::run`, `collector::run_collector` |
| `migrate [head]`, `db migrate` | runs the sqlx migrations as the schema owner; prints `migrated to head` | `heimdall_store::migrate::run` |
| `db adopt` | takes over a database the Python backend built at Alembic's head (ADR-0045) | `migrate::adopt` |
| `db status` | applied and pending versions, and whether Alembic built it; exit 1 while one is pending | `migrate::status` |
| `create-operator [--username]`, `reset-totp USERNAME` | the operator account; prints the TOTP secret and `otpauth://` URI | `heimdall_auth::service` |
| `verify --all \| --sha256 HASH` | re-hashes evidence (EVD-005) and, with `--all`, walks the audit chain (CORE-006); exit 1 on a failure | `heimdall_evidence::service`, `heimdall_store::audit` |
| `search reindex` | fills the searchable text of evidence captured before global search (CORE-007) | `index_text` |
| `secrets-key` | a new `HEIMDALL_SECRETS_KEY` (ADR-0028) | `heimdall_core::vault` |
| `ai-check [--policy] [--embed]` | a fixed prompt to the LLM provider (ADR-0010) | `heimdall_ai::policy` |
| `openapi` | the API's OpenAPI document as `npm run gen:api` reads it | `heimdall_api::openapi::DOCUMENT` |
| `adapters` | the compiled-in adapters and their missing requirements | `heimdall_adapters::registry` |
| `canaries record` | canary outcomes from stdin, one JSON state line each (CORE-012) | `heimdall_jobs::canaries` |
| `geoint skills lint\|list\|show` | the operator's skill pack (GEO-013) | `heimdall_geoint::registry` |
| `map fetch-basemap`, `map info` | the basemap and imagery sources (13 §8) | `heimdall_maps::basemap` |
| `selectors-lock ADAPTER [--adapters-dir]` | records an adapter's `selectors.yaml` in its lock | `heimdall_adapter_sdk::browser_kit::write_lock` |
| `profiles list\|add\|recycle [--index] [--force]` | browser profiles, their runs, failures and leases (10 §6) | `heimdall_browser::{ProfileStore, ProfilePool}` |
| `ai-eval [--policy] [--prompt-version] [--corpus] [--baseline] [--doc]… [--out] [--interval] [--update-baseline] [--accept-regression]` | entity extraction on the eval corpus and the merge gate (08 §6, AI-007; card R23) | `heimdall_ai_eval` |
| `geoint-eval --corpus DIR [--check] [--record] [--allow-outside-tools] [--policy] [--item]… [--max-rounds] [--max-tool-calls] [--max-input-tokens] [--no-leads] [--no-challenge] [--no-match] [--judge] [--baseline] [--out] [--update-baseline] [--accept-regression]` | the geolocation agent on photos with a known position and the merge gate (08 §6.1, GEO-021; card MG.11a) | `heimdall_ai_eval::geoint_eval` |

Every command writes through a `Console` (stdout, stderr, stdin, whether stdin is a terminal), so the tests run them in-process. Exit codes are Typer's: 0 done, 1 failed, 2 a usage error, written as Click writes it without Rich (`Error: Invalid value: ...`). A failure Python left to an uncaught exception is one line, `error: <message>`, instead of a traceback.

`tests/ai_eval.rs` replays 30 `ai-eval` invocations recorded from the Python command (`ai_eval_fixtures.py`) with the providers replaced by a scripted one.

## Checking it against Python

`scripts/rust_parity/cli_fixtures.py` (from `backend/`: `uv run python ../scripts/rust_parity/cli_fixtures.py`; `--check` in `backend.yml`; needs the test Postgres) runs the Typer app through its test runner over 44 invocations on one scratch database built by Alembic, in order: usage errors, `map info` over six map directories, the skill commands over a pack with and without errors (and the lock it writes), `ai-check` with the database down and up, `migrate`, `create-operator` and `reset-totp` (refusals included), `verify` over intact, changed, missing and deleted evidence and a tampered audit chain, `search reindex` twice and three `canaries record` runs. The fixture carries the files and SQL each needs. It also records `heimdall adapters` for every Python adapter and the summary line of `map fetch-basemap` for four manifests.

- `tests/parity.rs` runs the same invocations in the same order on a migrated scratch database: stdout byte for byte (the TOTP secret masked), the exit code, and the error line on stderr; the written `skills.lock.json` equals Python's. The summary lines match.
- `tests/commands.rs`: `openapi` prints the API's merged document, and the printer writes the frozen `frontend/src/api/openapi.json` back byte for byte (it is `heimdall openapi`'s output); each listed adapter's line is one Python printed; `db migrate`, `status` and `adopt` on a new database; the username prompt and an input that ends at a prompt; every `heimdall` command line in `deploy/docker-compose.yml` parses; the binary's usage errors exit 2; and `heimdall api` started as a process answers `/api/health`.

## Ported as Python does it, although it looks wrong

- `verify --all` writes `(1 rows)`, and `create-operator` asks for the password twice before it finds out that an operator exists or that the password is too short.
- `verify --sha256 X --all` checks the one blob and the chain, not every blob.
- `canaries record` takes only adapters this binary has compiled in, so until the adapter cards land a canary of `ti_dns` is refused as unknown.

## Differences from Python

- **Log lines.** The Python command line never configured logging, so structlog's console lines (the skill registry's lint messages, for one) went to stdout between the command's own lines. Nothing here sets up a log subscriber for the one-shot commands, so they print only their own lines; `api`, `worker` and `collector` log as the settings say.
- **`migrate` takes only `head`.** sqlx runs every migration forward; Alembic could stop at any revision. The versions a run applied go to stderr (`ran 0012, 0021`), where Alembic logged its upgrades, so stdout keeps Python's one line. `db adopt` and `db status` are new.
- **`ai-check` when the database can't be reached.** asyncpg failed at once; sqlx's pool would retry for 30 s, so one direct connection decides it, with a 5 s limit. The note names Python's exception for a refused connection (`ConnectionRefusedError`), and for anything else a close guess (`OSError`, `TimeoutError`, `ProgrammingError`, `OperationalError`).
- **`map info`** lists imagery sources in name order, because `heimdall-core` keeps them in a sorted map; Python kept the order they were configured in.
- **`selectors-lock`** finds the adapter at `adapters/heimdall-adapter-<name with - for _>` (`--adapters-dir` to change the root), where Python looked in `heimdall/adapters/<name>`.
- **`api --reload`** is accepted and does nothing (uvicorn's reloader has no counterpart); it says so on stderr.
- **`openapi`** prints the document the Rust API serves, which until gate G3 lacks the routes no crate on `main` serves yet (`heimdall-api`'s `NOT_MOUNTED`); then it equals the frozen file.
- **`adapters`** lists the compiled-in catalogue, a subset of Python's until the adapter cards land; each line it prints is the line Python printed for that adapter.
- **Passwords** come from the terminal without echo (`rpassword`); when stdin isn't a terminal, the prompt goes to stderr and a line of stdin is read, as `getpass`'s fallback did (without its warning).
- The client address behind a reverse proxy is still the socket's peer, as uvicorn ran with `proxy_headers=False`; trusting a forwarded address is an open owner question.
