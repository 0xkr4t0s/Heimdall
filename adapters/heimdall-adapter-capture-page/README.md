# heimdall-adapter-capture-page

The adapter `capture_page` (card A23, EVD-003 and EVD-004): a web page as an evidence bundle
(full-page screenshot, rendered HTML, a WARC written from the responses the browser itself received,
the response headers, and a manifest that lists the others' hashes), optionally submitted to Save
Page Now and archive.today. Port of `backend/heimdall/adapters/capture_page/`, laid out as
`heimdall-adapter-demo-echo` (card A1) and the browser adapters before it (A22, A24 to A27).

It also holds `capture_onion` (card W2.16, TI-004), new in Rust: the same capture for pages on onion
services. It takes onion addresses only and runs on the `tor` route only, has its own browser
profiles (`capture_tor`), makes no archive submissions, and also emits the page's `HdOnionService`.
`capture_page` refuses onion addresses.

| File | What it holds |
|------|---------------|
| `adapter.toml`, `selectors.yaml`, `selectors.lock` | Copied from the Python adapter |
| `src/lib.rs` | The adapter, `CaptureInput` (pydantic's verdicts, dump and JSON schema), the response recorder, the run, Save Page Now and archive.today |
| `capture_onion.toml`, `src/onion.rs` | `capture_onion`: its manifest, input and run |
| `src/parse.rs` | Pure functions: the archive services' answers (`strptime("%Y%m%d%H%M%S")` as CPython matches it), the TLS summary, the bundle's JSON |
| `src/warc.rs` | The WARC as warcio 1.7.5 writes it: record headers and their order, digests, header encoding, one gzip member per record |
| `src/pyurl.rs` | pydantic's `HttpUrl`, `urlsplit` (from `heimdall-ftm`) and `quote` |
| `tests/common/mod.rs` | The scripted page of the parity generator (a `BrowserPage`, its responses and its DevTools session) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/capture_page_fixtures.py` wrote from the Python adapter |
| `tests/adapter.rs` | The reference's pure tests the fixtures don't cover, and the selectors' lock |
| `tests/fixtures/site/`, `challenge.html` | The reference's synthetic site, copied |

The contract tests on headless Chromium and the live canaries are in
`crates/heimdall-adapters/tests/capture_page.rs` and `capture_onion.rs` (an adapter crate may not depend on
`heimdall-browser`).

## What the SDK and the browser crate gained

`BrowserPage` (default bodies answer `NotConfigured`, as for the cards before) and their
implementation over playwright-rs in `heimdall-browser`:

- `goto_response(url, wait_until, timeout)`: the navigation's response; a timeout is the Timeout
  class, any other failure SourceUnavailable with Playwright's first line.
- `wait_for_state(state, timeout)` with `LoadState::{Load, DomContentLoaded, NetworkIdle}`.
- `on_response(handler)` / `remove_response_listener()`: every response the page receives, as a
  `PageResponse` (URL, status, method, POST body, request and response headers, body, the chain of
  redirects that led to it, TLS details, whether it is the main frame's document).
- `devtools()`: a `DevTools` session (`send`, `detach`).
- `viewport_size()`, `get_attribute(selector, name, timeout)`, and `title()` (the same lines as card
  A27's).

This branch also carries card A24's and card A26's `BrowserPage` commits unchanged, card A22's
`FakeContext::with_browser` and card A27's `pub mod pyurl` in `heimdall-ftm`, word for word, so
whichever merges later resolves appended lines only.

## Parity

`scripts/rust_parity/capture_page_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/parity/`:

- `pure.json`: the input schema and 24 raw inputs as pydantic judges them, 26 snapshot timestamps,
  32 snapshot URLs, 336 Save Page Now answers, 13 job statuses, 19 archive.today addresses, 13 TLS
  details and 3 documents through `to_json`.
- `warc.json`: 11 sets of exchanges through `write_warc` (each record compared decompressed, byte
  for byte), their record heads, and the cases warcio refuses.
- `runs.json`: 54 runs of the Python adapter on a scripted page. The page's state changes only with
  the adapter's calls and time is a virtual clock, so the runs repeat exactly: every page call in
  order, progress, the bundle's files, results, graph entities, archive records, log lines,
  hand-offs and rate tokens are compared. 42 run on the virtual clock (tokio's paused clock here);
  the 12 that ask Save Page Now run in real time against the SDK's `ScriptedServer` as the client's
  proxy, since a socket and a paused clock don't go together.

`--fuzz N --seed S --out DIR` writes a bigger set; `CAPTURE_PAGE_PARITY_DIR=DIR cargo test -p
heimdall-adapter-capture-page --test parity` runs on it (checked on four seeds of 80 more runs, 60
more WARCs and 300 more of each answer).

Masked on both sides: the WARC file's digest and size and the manifest's digest (see below), the
scratch directory, and the captured document's entity id (a random ULID).

## Where it differs from the reference

- The WARC's gzip members hold the same records, but flate2's deflate stream is not zlib's, so the
  file's bytes, and with them its digest, its size and the manifest's digest, differ from what
  Python would write for the same responses.
- Playwright errors the reference lets through uncaught (the screenshot, the HTML, the title, the
  DevTools session, the document's headers) are typed errors here, as in the other browser adapters:
  Timeout for a `TimeoutError`, SourceUnavailable otherwise, with `Type: message` as the text.
- The reference's other uncaught exceptions (a missing or non-numeric setting, a URL `urlsplit`
  refuses) are panics with Python's `Type: message`, raised after the response listener is removed
  and the DevTools session detached, as Python's `finally` blocks run. `urlsplit`'s `ValueError`
  always reads `Invalid IPv6 URL`.
- A redirect that Save Page Now answers takes one rate token here and two in the reference: the
  SDK's `Http` takes a token per request it is asked for, the reference's hook per hop (card R13).
- The 90 s limit on the Save Page Now request covers the whole request (reqwest); httpx limits each
  wait. A request that fails is named by the SDK's `request_error_kind` (`ConnectError`, …), which
  approximates httpx's exception names.
- "The main frame's document" is a navigation request whose frame is the page's main frame, read
  from playwright-rs' objects; a failed DevTools call reports Playwright's first line only.
- playwright-rs hands each response event to its own task, so two responses that arrive together
  may be stamped in either order; the WARC is sorted by that stamp, as in the reference.
- Header names are compared with Rust's `to_lowercase`, Python's with `str.lower`; they differ only
  for a few non-ASCII letters, and a non-ASCII header name fails the WARC on both sides anyway.

## What looked wrong in the reference (ported as it is)

- A page whose address is `about:blank` when the capture is taken is captured in full, five files,
  and then the run fails: `HyperText.sourceUrl` refuses `about:blank` (`InvalidProps`), so the
  bundle is stored without a graph entity.
- One response with a non-ASCII status text or header name makes warcio refuse the whole file
  (`UnicodeEncodeError`, a `ValueError`): the capture falls back to MHTML and loses every recorded
  response, although the WARC was written up to that record.
- Settings are read where they are used: a missing `settle_s` or a non-numeric `max_scrolls` ends
  the run as an internal error after the page was loaded, and for the archive services it becomes
  the submission's error text (`KeyError: 'spn_url'`).
- The screenshot, the HTML and the title are taken without a typed error: a crash or a timeout there
  ends the run as an internal error in the reference.
- A snapshot timestamp goes through `strptime`, which also takes 13 digits and a space in place of
  a digit (`2026101017190` and `202611 1010101` are dates). A snapshot URL's 14-digit pattern keeps
  that out, but a job status is not checked: any `timestamp` and `original_url`, a list or a number
  included, are written into the snapshot URL as Python's `str()` gives them.
- After a hand-off for a challenge the page gets 10 s to leave it, but the limit is checked after
  the look and with `>`, so it gets 10.5 s and 22 looks.
- The body cap (`warc_max_mb`) counts bodies in the order they finish arriving, so which bodies are
  left out can change from run to run of the same page.
