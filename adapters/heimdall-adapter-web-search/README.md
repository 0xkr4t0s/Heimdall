# heimdall-adapter-web-search

The adapter `web_search` (card A27, GEO-023): open-web search through DuckDuckGo's HTML results
page, port of `backend/heimdall/adapters/web_search/`. It opens the results page for the terms in the
run's browser (a challenge goes to the operator, an outright refusal is `Blocked`), captures it, and
parses the ranked results (`WebSearchHit`) from that same HTML. In read mode it then opens the first
N result pages and keeps the visible text of each as `text/plain` evidence (`WebPageText`), with a
`HyperText` and an `HdWebResult` in the graph. Every run is noisy (06 §4).

| File | What it holds |
|------|---------------|
| `adapter.toml`, `selectors.yaml`, `selectors.lock` | Copies of the reference's files |
| `src/parse.rs` | `search_url`, `target_url` (unwraps the engine's `/l/?uddg=` redirect, drops adverts), `parse_results`, `page_text` |
| `src/lib.rs` | `WebSearchInput` (pydantic's verdicts and schema), the run, read mode, `internal` (06 §8) and the graph writes |
| `tests/parity.rs` | Reads what `scripts/rust_parity/web_search_fixtures.py` wrote from the Python adapter |
| `tests/fixtures/` | The reference's saved pages (hand-written results markup, see `tests/fixtures/README.md`) |

The Python contract tests need a browser, so they run on headless Chromium in
`crates/heimdall-adapters/tests/web_search.rs` (an adapter crate may not depend on
`heimdall-browser`), with the live canary `#[ignore = "live: html.duckduckgo.com"]`.

Read mode keeps the platform's own network out of reach with `BrowserPage::refuse_requests`, which
this card added: Playwright routing plus the page's DevTools `Fetch` session, so redirect hops are
refused too. `heimdall-browser` implements it.

## Parity

`scripts/rust_parity/web_search_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/parity/`: pydantic's verdict on 71 raw inputs and the schema,
`parse_results` on the saved pages and 80 made-up results pages, 211 result links, search URLs,
`page_text` cases, and `_internal` on 172 URLs. `--fuzz N --seed S --out DIR` writes a bigger set;
`WEB_SEARCH_PARITY_DIR=DIR cargo test -p heimdall-adapter-web-search --test parity` runs on it
(matched on seeds 1 and 2 with `--fuzz 30`: about 2,400 pages and 6,000 links each).

## Where it differs from the reference

- Playwright's messages come from `playwright-rs`, so the text after "could not open: " or "could
  not read: " can differ from Python's `str(exc)`; the reasons the adapter writes itself are the same.
- A result link Python's `urlsplit` refuses (`http://[abc/`) fails the run as `ParseError`
  ("ValueError: urlsplit refused …"); the reference's run ends as `InternalError`. The same for a
  config value that doesn't read as a number.
- A URL Python's `urlsplit` refuses is refused by the guard as "URL has no host"
  (`heimdall-egress`); Python raises `ValueError` inside its route handler.
- The guard's `unroute("**/*")` removes every handler of that pattern on the page, not only its own
  (production adds none; tests route by host).
- `int(float(read_max_chars))` past 64 bits saturates.

## What looked wrong in the reference (ported as it is)

- The refused list holds sub-resources too, so a page whose own load fails for another reason after
  one of its sub-resources was refused is reported as "led to an internal address (host)".
- A redirect into the internal network that the guard didn't see is skipped without `final_url`, so
  the result doesn't say where it went.
- The summary's `results` counts every page read mode tried, skipped ones included.
- `chars` counts the trailing newline, so a cut page holds `read_max_chars + 1` characters.
