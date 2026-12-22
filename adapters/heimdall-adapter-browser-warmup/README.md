# heimdall-adapter-browser-warmup

The adapter `browser_warmup` (card A22, UI-003): opens a browser adapter's profile in the live view
so the operator can accept consent screens and do one search by hand (10-runbook §2), port of
`backend/heimdall/adapters/browser_warmup/`. Run it once per engine after setup and after a profile
is recycled.

`browser_of` returns the input's `adapter`, so the runner leases that adapter's profile and launches
the browser on that adapter's egress route; the cookies the operator leaves behind are the ones the
engine will use. The run opens `start_url` when given (the only navigation it makes itself), hands
the run to the operator for up to 30 minutes (`needs_human`, the wait doesn't count towards
`run_s`), then emits one `WarmupResult { profile }` unless the run was cancelled meanwhile.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/lib.rs` | `WarmupInput` (pydantic's verdicts and messages, its JSON schema), `browser_of` and the run |
| `src/pyurl.rs` | `http_url`: pydantic's `HttpUrl` (the same rules as `media_ingest`'s and `media_thumbs`' copies) |
| `tests/adapter.rs` | The Python adapter's tests, on a stand-in page (`tests/common`) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/browser_warmup_fixtures.py` wrote from the Python adapter |

## Parity

`scripts/rust_parity/browser_warmup_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`:

- `inputs.json`: pydantic's verdict on 246 raw inputs (adapter names around the pattern, including
  a final newline, which pydantic-core's `regex` refuses where Python's `re` would take it; 58 URLs
  through `HttpUrl`: case, ports, IDNA, IPv4/IPv6, spaces, tabs, `^`, backslashes, other schemes,
  the 2083 limit; wrong types) with `model_dump(mode="json")` and `browser_of`, and the JSON schema.
- `runs.json`: 92 runs on the Python `FakeContext` with a stand-in page that records the URLs it is
  sent to and can fail with a typed error, and a stand-in operator that records the page's URL and
  may cancel the run: pages opened, the hand-off texts and timeouts, results, progress, and the
  summary or error.

`--fuzz N --seed S --out DIR` writes a bigger set; `BROWSER_WARMUP_PARITY_DIR=DIR cargo test -p
heimdall-adapter-browser-warmup --test parity` runs on it (two seeds at `--fuzz 30`, 4,596 inputs
and 1,252 runs each, all matching).

## Where it differs from the reference

- A real Chromium is not driven by these tests: an adapter crate may not depend on
  `heimdall-browser`, so the Python test's fixture page and its live canary (example.com in a real
  browser) are `crates/heimdall-adapters/tests/browser_warmup.rs`. A failing `goto` in Rust is the `Timeout` or `SourceUnavailable` that `heimdall-browser`
  maps Playwright's errors to (Python: an uncaught Playwright error, an `InternalError`).
- An onion address as the start page opens on the Tor route only (W2.16, 06 §2).
- The SDK test kit gained `FakeContext::with_browser(FakeBrowser)` so a test can name the leased
  profile (Python's `FakeContext(browser=...)` takes any session).

## Reference behaviour ported as it is (worth a look)

- A run cancelled before it starts still opens the start page and hands off to the operator; the
  cancellation is only checked after the hand-off returns.
- A start page that fails to load fails the run before the hand-off, so the operator never gets the
  live view to fix it (for example a slow consent wall).
- `adapter` is only checked against the pattern, not against the catalogue or for kind `browser`;
  what a warm-up of an unknown or non-browser adapter leases is the runner's business (R18/R25).
