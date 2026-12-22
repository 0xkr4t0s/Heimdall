# heimdall-adapter-revimg-google-lens

Adapter `revimg_google_lens` (card A25, MV-003): reverse image search on Google Lens through its web
UI. Port of `backend/heimdall/adapters/revimg_google_lens/`, behaviour unchanged.

Flow: open Google Images, click the camera button, "upload a file" through the file chooser, wait
for the Lens results (a reCAPTCHA is handed to the operator), open "Exact matches", capture the page
as evidence, parse the matches from that HTML, and resolve each match's `/goto` link from its
redirect (`BrowserPage::request_without_redirects`: the browser context's request client, so the
run's egress route and cookies, `max_redirects=0`, the destination never contacted).

- `src/parse.rs`: `parse_date`, `parse_exact` (selectors from `selectors.yaml`, the SDK's
  `extract_items`, html5ever and its CSS engine), `to_hit` (the SDK's `revimg_kit::RevImgHit::make`),
  `resolved_url` (the redirect rule).
- `src/lib.rs`: the run. `adapter.toml`, `selectors.yaml` and `selectors.lock` are copies of the
  reference's (the catalogue's parity test checks the manifest; `tests/adapter.rs` checks the lock).
- The Playwright calls this adapter added to `BrowserPage` (`wait_for_visible`,
  `wait_for_load_state`, `upload_via_file_chooser`, `request_without_redirects`) are implemented in
  `heimdall-browser` and tested there against real Chromium (`tests/page_calls.rs`).

## Tests

- `tests/adapter.rs`: the reference's `test_adapter.py` redone on a scripted page (`tests/common`).
- `tests/parity.rs`: fixtures from `scripts/rust_parity/revimg_google_lens_fixtures.py` (dates,
  parsed pages, hits, the redirect rule, 44 scripted runs compared call by call). Run the generator
  as its docstring says; `--fuzz N --seed S --out DIR` and `REVIMG_GOOGLE_LENS_PARITY_DIR=DIR cargo
  test -p heimdall-adapter-revimg-google-lens --test parity` for a review. Seeds 7 and 99 at
  `--fuzz 10` matched (about 6,000 dates, 1,200 pages, 120 runs each).
- The contract tests on headless Chromium and the live canary (at least 3 pages for a famous photo)
  are `crates/heimdall-adapters/tests/revimg_google_lens.rs`: an adapter crate can't depend on
  `heimdall-browser`, which holds the real browser.

## Differences from the reference

- Playwright's own exceptions (a page call that fails or times out) end a Python run as
  `InternalError`; in Rust `heimdall-browser` reports them as `Timeout` or `SourceUnavailable` with
  the same message (R25's rule). Both classes are in this adapter's retry list, so such a run is
  retried where the reference's was not.
- An exception the reference doesn't catch (`ValidationError` or `ValueError` while making a hit,
  `ValueError` from `urljoin`, a missing `start_url`) is a panic with the reference's
  `"<type>: <message>"` text, which the job runner records as `InternalError`, as for Python.
- Widths and heights past `u64` read as none (`revimg_kit::parse_size`); Python's ints have no bound.

## What looked wrong in the reference (ported as is)

- A redirect to a URL pydantic's `HttpUrl` refuses (`http://`, a port past 65535, a bad IDN) or one
  `urlsplit` refuses (`http://[abc/`) crashes the whole run, and the hits not yet emitted are lost.
  `revimg_yandex` skips such a row instead.
- A match is counted as Google's challenge when its resolved URL merely contains both `google.` and
  `/sorry/` (e.g. `https://notgoogle.example/sorry/`), which ends the resolving early.
- A size of width 0 (`0x500`) is skipped as if there were none (`parse_size(...)[0]` is tested for
  truth), so a later meta text can supply the size.
- The site name is the item's last line of text unless it equals a meta text, the title or `·`, so a
  title split over two elements or an unmarked date can end up as the site name.
