# heimdall-browser

Layer 3. The browser runtime ([04 §5](../../docs/04-adapter-spec.md), [ADR-0012](../../docs/adr/0012-browser-runtime.md), [ADR-0046](../../docs/adr/0046-browser-runtime-playwright-rs.md)), ported from `backend/heimdall/browser/` (card R25). Chromium is driven through Microsoft Playwright's own Node driver with `playwright-rs`.

## API

- `profiles`: `ProfileStore::new(root, archive_keep_days)` with `get`, `indexes`, `source_keys`, `ensure`, `add`, `recycle`, `prune_archive`, `info`, `clear_locks` (no Redis; the CLI's `heimdall profiles list/add/recycle` uses it, with `describe`). `ProfilePool::new(store, redis, browser_settings)` with `lease(source_key, min_profiles, holder, ttl_s)`, `release`, `leased_by`, `stats`, `record(profile, ok, error_class)` (the recycle policy) and `recycle`. Redis keys `browser:lease:<key>:<n>` and `browser:stats:<key>:<n>`, as the reference.
- `session`: `open_session(profile_dir, label, route, browser_settings, executable)` launches one Playwright driver and one persistent Chromium context with `heimdall_egress::browser_launch_options`. `PlaywrightSession` is the SDK's `BrowserSession`; `PlaywrightPage` is its `BrowserPage`, plus `inner()` (the Playwright `Page`) and `evaluate()`.
- `runtime`: `BrowserRuntime::new(&settings, redis)`, `start(BrowserStart { source_key, min_profiles, route, run_id, run_s })` → `BrowserLease { profile, session, holder }`, `finish(lease, ok, error_class, record)`. `with_executable(path)` launches another Chromium (tests only). `heimdall-worker` adapts it to the runner's traits (`wiring::Runtime`).
- `liveview`: `register`, `forget`, `lookup` (the run's VNC address, `liveview:run:<id>`), `issue_token` / `redeem_token` (one-time, 60 s), `own_host`.
- `routes`: the live-view routes of `api/routes/liveview.py`. `handoff_router(LiveViewState { db, redis, sessions })` (`POST /runs/{run_id}/handoff`, nested under `/api` behind the sign-in layer) and `live_view_router` (`GET` WebSocket at `LIVE_VIEW_PATH`, mounted outside it: it checks origin, session and the run's one-time token itself, then relays binary frames to the run's VNC server). `openapi()` is the hand-off's part of the frozen document. Tests are in `heimdall-api` (`tests/liveview.rs`).
- `testing`: `fixture_browser(offline)` / `try_fixture_browser(offline)` (headless, loopback only when offline), `serve_fixtures(dir)`, `live_browser(profile_dir, headless)` for canaries, `test_executable()` (`HEIMDALL_TEST_CHROMIUM`).

## Running the tests

They need the Playwright driver and a Chromium for it, and the test Redis (the worker's browser tests also Postgres).

- Driver: the binding's build script downloads it into the user cache on the first build (needs npm's registry and nodejs.org). Elsewhere: `npm pack playwright-core@1.65.2`, unpack, put `node` beside `package/`, set `PLAYWRIGHT_DRIVER_PATH` to that directory (and `PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1` for the build).
- Chromium: `npx playwright-core@1.65.2 install chromium chromium-headless-shell`, or point `HEIMDALL_TEST_CHROMIUM` at another Chromium (the cloud container's `/opt/pw-browsers/chromium-*/chrome-linux64/chrome` works).
- Without a browser the browser tests pass without running, unless `HEIMDALL_TEST_REQUIRE_SERVICES=1`.

## Differences from the reference

- A Playwright error on a page call is `Timeout` or `SourceUnavailable` with the reference's message (`TimeoutError: …`, `Error: …`); the reference's run ended as `InternalError`.
- A file system error under the profiles is `SourceUnavailable("browser profiles: …")`; the reference raised `OSError` (`InternalError`).
- When storing the live-view address fails, the runtime closes the browser and releases the lease before returning the error; the reference left both to expire. When `finish` fails, the error is logged (the run's outcome is already written); the reference raised it past the run.
- `own_host` reads the kernel's hostname and takes its first IPv4 address, as `gethostbyname(gethostname())`.

## Python oddities ported as they are

- A source key may end in one newline (`re.match` with `$`).
- `prune_archive` counts an archive entry it fails to remove; with `archive_keep_days = 0` the archive a recycle just made is pruned at once (a moved directory keeps its time).
