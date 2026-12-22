# heimdall-adapter-ti-ahmia

The adapter `ti_ahmia` (card W2.16, TI-004): dark web search over Tor. It is new in Rust; the Python
reference has no such adapter.

| Input | |
|-------|--|
| `query` | The search terms, up to 200 characters |
| `max_results` | Pages kept per engine (50; up to 200) |

A run asks Ahmia on its own onion service, then each engine in `other_engines`. Every answer is
captured as evidence. Each page it lists is an `OnionHit`, an `HdWebResult` and the `HdOnionService`
it is on, all citing that answer. No listed page is opened: `capture_onion`
(`heimdall-adapter-capture-page`) does that.

- **Tor only.** A run on any other route is refused before anything is sent. When Tor is down the
  run fails; it never uses another route (06 §2).
- **Ahmia's form.** Its start page has a hidden field that changes and must go with the search, so
  each run reads the start page first. A search sent back to the start page is
  `SourceUnavailable`, which is retried.
- **Other engines.** `HEIMDALL_ADAPTER__TI_AHMIA__OTHER_ENGINES` takes `name=address` pairs separated
  by spaces, with `{query}` where the terms go. Every link to a v3 onion service on the answer that
  isn't the engine's own counts as a result.
- **Failures.** One engine failing costs only its results and is named in the run's message. The run
  is retried only when no engine answered, so results are never listed twice.
- Every run is noisy (06 §4): the terms go to the engines.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/parse.rs` | The form's hidden fields and the results of a page (pure; reads a page in one pass) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand, see its `README.md` |

## Not checked live

Neither Tor nor Ahmia could be reached when this was built. With a Tor client on the host, run the
canary (`HEIMDALL_ADAPTER__TI_AHMIA__TOR_PROXY=socks5h://127.0.0.1:9050 cargo test -p
heimdall-adapter-ti-ahmia -- --ignored`), then record real pages over the hand-written fixtures and
check that the hidden field, the result list and its descriptions are read as they are here.
