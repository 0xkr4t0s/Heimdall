# heimdall-auth

The single operator's sign-in in Rust (card R11, ADR-0043, NFR-002, docs/06 §5): Argon2id passwords, TOTP codes, server-side sessions with CSRF tokens, the failed sign-in counter, and the three auth routes. It replaces `backend/heimdall/auth/` and `api/routes/auth.py`; the session and CSRF guard every other route uses is `heimdall-http`'s (`Sessions`, `require_operator`, `Operator`), and this crate is the store behind it.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `password` | `hash_password`, `verify`, `needs_rehash`: libargon2's encoded hashes, read the way libargon2's `decode_string` reads them and computed by RustCrypto's `argon2` | argon2-cffi's `PasswordHasher` |
| `totp` | `code_at`, `matching_counter` (one step of drift, used steps refused), `random_base32`, `provisioning_uri` | pyotp, `_totp_counter` |
| `service` | `create_operator`, `reset_totp`, `login`, `resolve_session`, `logout`, `failure_key`; `PgSessions`, the `SessionStore` for `heimdall-http` | `auth/service.py`, `current_operator` in `api/deps.py` |
| `routes` | `router(AuthState)`: `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me`; `openapi()` | `api/routes/auth.py` |
| `pystr` | Python's `str.lower()` | |

Every database function takes the caller's `&mut PgConnection` and must run in a transaction (it audits). The routes commit a sign-in attempt whether it succeeds or is refused, so failed attempts stay audited, and roll back on any other failure.

Wiring for `heimdall-api` (R21) and `heimdall-cli` (R22):

```rust
let sessions = Sessions::new(PgSessions::new(db.clone(), settings.auth.session_idle_hours));
let auth = heimdall_auth::router(AuthState { db, redis, settings: settings.auth.clone(), sessions: sessions.clone() });
// The same `sessions` goes to every other router's operator guard. The application must be served
// with `into_make_service_with_connect_info::<SocketAddr>()`, or every client counts as `unknown`.
```

`redis` is any `redis::aio::ConnectionLike + Clone` (the application's `ConnectionManager`). The CLI's `create-operator` and `reset-totp` call `service::create_operator` and `service::reset_totp` in a transaction and print `NewOperator::totp_secret` and `provisioning_uri`.

## Checking it against Python

- `tests/parity.rs` reads what `scripts/rust_parity/auth_fixtures.py` wrote: 472 hashes (the service's own with fixed salts, other parameters, types, versions and lengths, hand-broken ones, 400 random mutations) with argon2-cffi's verdict and `check_needs_rehash`; 760 pyotp codes and 2,058 `_totp_counter` answers (drift, used steps, codes in other scripts' digits (refused here, see below), bad secrets); provisioning URIs; failure keys and `str.lower()` of every code point; Starlette's `Set-Cookie` headers; FastAPI's 422 errors for 314 login bodies. The OpenAPI part equals the frozen document's.
- `tests/contract.rs` replays the 13 auth exchanges of the API recording (`heimdall-contract`, R7) against `router()` inside the security headers: every answer, cookies included, is the one Python gave.
- `tests/service.rs` and `tests/routes.rs` redo the Python sign-in tests (`test_api.py`) and cover what they don't reach: the counter per client and per lower-cased username, the rehash of an old hash, a Python-made hash signing in, idle sessions and the once-a-minute touch, logout, the CLI's create and reset, cookie settings, the plain 500s.

Written on the Python backend's 3.12 (a rerun writes the same files; the generator is in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)):

```sh
PYTHONPATH=backend uv run --project backend python scripts/rust_parity/auth_fixtures.py
```

Other seeds, for a review: `... auth_fixtures.py --seed 5 --out /tmp/auth`, then `AUTH_PARITY_DIR=/tmp/auth cargo test -p heimdall-auth --test parity`. Seeds 101, 202 and 303, and one run with ten times the cases (5,061 hashes, 3,014 bodies, 3,200 usernames), matched.

## Ported as Python does it, although it looks wrong

- **Behind a reverse proxy every client is the same client.** The counter is kept per `request.client.host`, and the Python server ran with proxy headers off, so behind Caddy or `tailscale serve` all sign-ins come from 127.0.0.1: five wrong attempts by anyone lock the operator out for the window. The port reads the peer address the same way; whether to trust a forwarded address is for the serve command (R21/R22).
- The 429 says "wait 15 minutes" whatever `auth.login_window_s` is.
- The login route reads the new session back with a fixed one-hour idle limit instead of `auth.session_idle_hours` (harmless: the session is brand new).
- `create_operator` counts operators and then inserts, so two runs at once with different usernames can both succeed.
- Cookies are set with `SameSite=strict` (and `Secure` when configured) but cleared with `SameSite=lax` and never `Secure`: Starlette's `delete_cookie` defaults.
- pyotp turns a time step into a local datetime and back (`fromtimestamp`, `mktime`), so on a host whose time zone has daylight saving the codes of the repeated hour are off by an hour. The image runs in UTC; the port computes in UTC. Time steps past the year 9999 fail as Python's do.
- libargon2 reads the hash as a C string (it ends at a NUL), and a hash that holds non-ASCII is an uncaught `UnicodeEncodeError`; after a NUL-truncated hash verifies, `check_needs_rehash` reads the whole string and can raise. All three are ported (the last two as 500s); none can come from a hash Heimdall wrote.

## Differences from Python

- **Fixed on purpose (owner decision, 2026-12-18): a TOTP code in another script's digits is a wrong code.** In Python, `str.isdigit()` accepts `١٢٣٤٥٦`, then `secrets.compare_digest` raises `TypeError` on the non-ASCII string once the password is right. The route answered a plain 500, audited nothing and counted no failure, so a right password could be told from a wrong one without a valid code, outside the rate limit. Here only six ASCII digits can match; anything else is the ordinary 401, audited as `auth.login_failed` and counted. The parity test holds Python's `TypeError` cases to that refusal.
- A hash whose version is neither 0x10 nor 0x13 is computed by libargon2 (and fails as a mismatch) but refused by RustCrypto as invalid; the login refuses the password either way. No Argon2 library writes such hashes.
- A failure while looking a session up (database down) is a 500 problem response, not Starlette's plain-text 500: `heimdall-http`'s `SessionStore` trait can only return a `Problem`.
- Argon2 runs on Tokio's blocking pool; argon2-cffi held the event loop for the length of each hash.
- A request body with a lone surrogate escape (`"\ud800"`) is a 422 JSON decode error (`heimdall-http` reads bodies with serde_json); Python accepted the string and failed later with a 500.
