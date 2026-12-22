# heimdall-adapter-revimg-yandex

The adapter `revimg_yandex` (card A24, MV-003): reverse image search on Yandex Images through its
web UI. It uploads an image of the case, opens the "Sites" page (pages that contain the image),
scrolls for more, captures the page (screenshot and HTML) and parses the hits from that captured
HTML as `RevImgHit` results. Port of `backend/heimdall/adapters/revimg_yandex/`, laid out as
`heimdall-adapter-demo-echo` (card A1).

| File | What it holds |
|------|---------------|
| `adapter.toml`, `selectors.yaml`, `selectors.lock` | Copied from the Python adapter |
| `src/parse.rs` | Pure functions: `sites_url` (with the parts of `urllib.parse` it uses: `urlsplit`, `parse_qsl`, `unquote`, `urlencode`, `urlunsplit`) and `parse_sites` |
| `src/lib.rs` | The adapter (`pub fn adapter()`), the wait for the Sites list and the scroll loop |
| `tests/adapter.rs` | The Python tests that need no browser: recorded pages, the Sites URL, the selector lock, refusing a query that isn't image evidence |
| `tests/parity.rs` | Reads what `scripts/rust_parity/revimg_yandex_fixtures.py` wrote from the Python adapter |
| `tests/fixtures/` | The recorded pages and query image of the Python adapter |

The contract tests on headless Chromium (upload, Sites page, capture and results; a list that renders
late; placeholders that never clear; an empty list; the CAPTCHA hand-off) and the live canary
(`#[ignore = "live: …"]`) are in `crates/heimdall-adapters/tests/revimg_yandex.rs`: an adapter
crate may not depend on `heimdall-browser`, the catalogue may. They serve the saved pages on
Yandex's own URLs through `page.route(...)` in an offline browser, as the Python tests do.

The shared pieces are in the SDK: `revimg_kit::{RevImgInput, query_image, parse_size, RevImgHit}`
(`RevImgHit::make` is shared with card A25) and the `BrowserPage` calls this card added
(`goto_until`, `reload`, `count`, `set_input_files`, `mouse_wheel`), which `heimdall-browser`
implements over Playwright.

## Parity

`scripts/rust_parity/revimg_yandex_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/parity/`: pydantic's verdict on 49 raw inputs and the JSON
schema; `parse_sites` on the four recorded pages with several limits, base URLs and evidence hashes
and on 60 made-up Sites lists (relative, protocol-relative, `javascript:` and over-long links, IDN
and IPv6 hosts, `^` in paths, sizes in other scripts, missing elements); and `sites_url` on 125
results URLs. `--fuzz N --seed S --out DIR` writes a bigger set;
`REVIMG_YANDEX_PARITY_DIR=DIR cargo test -p heimdall-adapter-revimg-yandex --test parity` runs on it
(checked on three seeds of 1,600 inputs, 2,400 pages and 4,800 URLs each).

The runs themselves are not replayed from Python fixtures: they need a browser. The Chromium
contract tests check what the Python contract tests check.

## Where it differs from the reference

- A width or height past 64 bits reads as none (the SDK's `parse_size`); Python's ints have no bound.
- Where Python raises `ValueError` (a results URL or a link with brackets `urlsplit` refuses, or a
  page URL `canonical_url` can't split), the run fails as `ParseError` here; in Python the uncaught
  exception ends it as `InternalError`.
- Playwright errors on the page are `Timeout` or `SourceUnavailable` (heimdall-browser's
  `page_error`); Python lets Playwright's exception through (`InternalError`).
- `LIST_TIMEOUT_S` is a field (`with_list_timeout`) instead of a module constant the tests patch.

## What looked wrong in the reference (not changed)

- After a reload for stuck placeholders the wait goes on with a fresh deadline but never waits for
  `results.sites_ready` again, so a reload that lands on a CAPTCHA is reported as stuck
  placeholders (`SourceUnavailable`), not handed to the operator.
- `max_results` caps the scrolling and the parsed hits, but the summary's `Found N pages` counts
  every item on the page, which can be more than the run returns.
