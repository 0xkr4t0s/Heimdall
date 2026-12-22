# heimdall-api

Layer 6 (card R21, docs/02 §5.1): the axum application. Ports `create_app`, `AppState`, the health route, the SPA mount and the routing behaviour of `backend/heimdall/api/app.py` (FastAPI 0.142.2, Starlette 1.7.0, uvicorn 0.54.0).

| Module | Holds | Python |
|--------|-------|--------|
| `lib` | `routes(state)` (the wiring list), `app(state)`, `wrap`, `serve`, `run` | `create_app`, `heimdall api` |
| `state` | `AppState::connect(settings, environ)` / `AppState::new(..)` | `api/state.py`, the lifespan |
| `health` | `GET /api/health` | `api/routes/health.py` |
| `paths` | the canonical path, the catch-all, HEAD, wrong methods, Starlette's slash redirect | uvicorn's `unquote`, Starlette's router |
| `spa` | `Spa::mount`, `last_resort` | `_mount_spa` |
| `mimetypes` | `guess_type` over Python 3.12's built-in tables (`data/mimetypes.json`) | `mimetypes` |
| `openapi` | the merged document, `/api/openapi.json`, `/api/docs`, `/docs/oauth2-redirect` | FastAPI's own routes |

## Wiring

```rust
let state = AppState::connect(settings, &std::env::vars().collect::<Vec<_>>())?;
heimdall_api::serve(listener, heimdall_api::app(state), shutdown).await?;
// or heimdall_api::run(settings, listener, shutdown), which also sets up logging and closes the pool.
```

`serve` uses `into_make_service_with_connect_info::<SocketAddr>()`, which the sign-in counter needs. The client address is the socket's peer, as the Python server ran with `proxy_headers=False`: behind a reverse proxy every client is the proxy, so five wrong sign-ins by anyone lock the operator out for the window. Whether to trust a forwarded address is an open owner question; this crate keeps Python's behaviour.

A domain card adds its router to `routes()` (one line, docs/02 §5.1 rule 4): public routers at their full paths, the rest into `behind_sign_in`, which is nested under `/api` inside the operator check. The agent runtime (`AppState::agent`, R20) is built on the state's parts; its control routes sit beside the geoint routes, and the jobs and geoint routes get it as their agent hook.

## Routing as Starlette routes

axum routes on the raw path and lets a parameter be empty; uvicorn decodes the path first and Starlette's `{param}` needs one character or more. So before routing the path is decoded and escaped again with only what a path must escape: `%2F` becomes a segment boundary (`/api/evidence/abc%2Fverify` is the verify route, as in Python) and `/api/%63ases` is `/api/cases`, while each handler still reads the decoded value Python read. Which route answers is decided before axum routes, by `starlette::route` on the decoded path, as Starlette's router decides it: the route table is the merged OpenAPI document plus FastAPI's own pages; a `{param}` takes one character or more (a newline too), the catch-all's and the SPA's `{path:path}` take no newline, and `$` matches before one final newline. The first route matching path and method wins (real routes, then the catch-all, then the SPA), else one matching the path alone gives 405, else the 307 to the other trailing-slash spelling when any route matches that, else 404. So a path with an empty segment, a glyph request with an empty range (`.../.pbf`) or `/api/map/CONFIG` reaches only the catch-all (public, so a 404 before any 401), a path with a newline inside escapes the catch-all (405, 404 or 307 as Python), HEAD is a 405 wherever a route matches the path (no FastAPI route takes HEAD) but FastAPI's own pages take it. Only requests a real route takes reach axum. The security headers go on every answer except the server's plain-text 500, which Python's `ServerErrorMiddleware` sent outside them; axum's `Allow` header on a method fallback is dropped, since Python never sent one.

## Checking it against Python

`scripts/rust_parity/api_fixtures.py` (run from the repository root with the backend's environment; `--check` in `backend.yml`; no service needed) writes:

- `tests/fixtures/routing.json`: 1,895 requests without a session to the real Python application, every mounted route with each method and with odd spellings of its path (empty, `%2F`, `..`, `.`, escaped letters, bad UTF-8, `%00`, doubled and trailing slashes), the catch-all, FastAPI's own pages and paths outside `/api`. The requests are handed to the ASGI app as uvicorn hands them over (httpx's test transport normalises dot segments). `tests/routing.rs`: every answer matches (status, headers, body).
- `tests/fixtures/spa.json`: 70 requests to the SPA mount over a made-up build (files with fixed modification times, links in and out of it): client routes, traversal, absolute paths, type guessing, ranges and other methods. `tests/spa.rs` lays out the same build and matches every answer, `etag` and `last-modified` included.
- `tests/fixtures/mimetypes.json`: `guess_type` on 64 names. `data/mimetypes.json`: the built-in tables (the run resets `mimetypes.knownfiles`, since the backend image has no `/etc/mime.types`).
- `data/openapi.json`: the frozen document's part for the health route and for the crates that export no OpenAPI part of their own yet (`heimdall-graph`, `heimdall-jobs`, `heimdall-fusion`, `heimdall-maps`); `data/not_mounted.json`: the frozen paths no crate on `main` serves yet, with the card that brings each; `data/swagger_ui.html` and `swagger_oauth2_redirect.html`: FastAPI's pages.

`tests/openapi.rs` holds the merged document to the frozen `frontend/src/api/openapi.json` without the not-yet-mounted paths (and the schemas only they use), checks that the routes new in Rust (`openapi::added`, so far `heimdall-timeline`, `heimdall-inbox`, the entity streams of `heimdall-graph` and, in `heimdall-geoint`, confirming with a verification bundle, and this crate's `chronolocation`) touch no frozen path or schema, and checks that every listed operation but sign-in and health needs a session (Python's `test_08_every_non_public_route_needs_sign_in`).

`tests/contract.rs` replays the whole API recording of `heimdall-contract` over TCP against `app()` served by `serve()`, on a migrated scratch database and Redis database 15, with a worker loop that claims runs from Postgres and runs them with `heimdall-jobs`' runner. 333 of the 348 exchanges are answered as recorded. The other 15 are listed in `STILL_TO_COME` with the card each waits for, and the test fails when one of them starts to pass:

- R21 again after A20 and A21: the AI summary and suggestion routes read those adapters' results.
- The adapter list after runs still differs; the adapter list, image pivots, extraction (A19, `ai_extract`) and the capture input check (A23, `capture_page`) are answered since every adapter card is in the catalogue.

## Ported as Python does it, although it looks wrong

- `/api/docs` loads Swagger UI's script and styles from a CDN, which the API's own `Content-Security-Policy` (`script-src 'self'`) blocks, so the page stays blank. FastAPI also serves its OAuth2 redirect page at `/docs/oauth2-redirect`, outside `/api`.
- The 405 answer is titled `Error` with type `.../errors/error`: the problem titles have no 405.
- The health route waits for each check; see the difference below.

## Differences from Python

- **Tile misses.** The Python API handed a missed imagery tile to the default worker as an arq job and waited `map.tile_wait_s`; the API makes no outbound request (docs/07, ADR-0030). arq isn't ported (ADR-0044): the API asks through Redis with `heimdall_jobs::tile_queue::RedisTileRequester`, which keeps arq's job id per tile, its wait and its kept answer, and the R19 worker answers. (`heimdall-maps`' README suggested handing the API a `TileService`, which would make the API fetch tiles itself; that contradicts ADR-0030, so it isn't done here.)
- **Health checks time out.** asyncpg and redis-py fail at once on a refused connection; sqlx's pool and redis-rs's connection manager retry for 30 s and more. Each check therefore counts as down after 3 s (`health::CHECK_TIMEOUT`), and both run at once.
- The OpenAPI document is written with its keys sorted, not in FastAPI's order; its content is the frozen document's.
- A panic in a handler is the plain 500 (`CatchPanicLayer`), as an unhandled exception was in Python.
