# heimdall-adapter-sdk

The adapter contract (doc 04): the `Adapter` trait, the run context traits, the manifest
(`adapter.toml`), the registry, job event names, the kits (tool, browser, OSM, reverse-image, case)
and the test kit (`testing::FakeContext`). Port of `backend/heimdall/adapters/base.py`,
`registry.py`, `testing.py`, `*_kit.py` and `jobs/events.py` (card R13, ADR-0043).

Parity: `scripts/rust_parity/adapter_sdk_fixtures.py` writes `tests/fixtures/` from the reference
(see its docstring and doc 08 §8).

## Where it differs from the reference

Kept on purpose, or forced by Rust; none changes what a working adapter sees.

- **Cancellation** is an error value, `cancelled()` (`Timeout("run cancelled")`, `is_cancelled`),
  where Python raised `asyncio.CancelledError`.
- **`[config]` values** that Python accepts but can't hash later (TOML datetimes, NaN, infinities)
  are refused when the manifest is read.
- **HTTP**: a rate token is taken per request; httpx's hook took one per redirect hop. A request
  timeout covers the whole request (httpx: each wait). Redirects are a property of the client, so
  `Http` holds a following and a non-following client; `heimdall-egress` has no builder for the
  second yet (the runner card adds one).
- **Tool kit**: a tool that can't start is `SourceUnavailable` (Python let the `OSError` through);
  there is no 64 KiB line limit (Python's `readline` raised `ValueError`).
- **`parse_size`**: a number past `u64` reads as none for both sides (Python's ints have no bound).
  Job inputs are JSON read by serde, so an integer past `u64` arrives as a float and gets pydantic's
  float message ("exceeded maximum size") where Python, which kept the integer, reported the bound.
- **YAML**: explicit tags (`!!str`) are refused; no `selectors.yaml` uses them. Found by the review
  fuzz (40,000 generated documents), none of it in a `selectors.yaml`: the loader accepts tabs where
  PyYAML refuses them and a stream that opens with `...`; a `|` or `>` block scalar that ends the
  file without a line break keeps a final `\n` that PyYAML drops.
- **Saved HTML**: the CSS engine covers the selectors adapters use (doc 04 §5.4) and refuses the rest
  as `NotConfigured`; selectolax supports a few more (`:checked`, `:disabled`, `:link`, the `s`
  attribute flag). Found by the review fuzz (24,000 generated selectors on malformed pages), none of
  it reachable from today's `selectors.yaml`: selectolax returns an element once per matching
  selector of a comma list (`div, .a` gives a `div.a` twice; only `ready` selectors use commas) where
  this crate returns it once; lexbor counts the doctype as a sibling of `<html>` in `:first-child`,
  `:nth-child` and `:only-child`; and on badly broken markup (unclosed `textarea`, tables inside
  `button`) html5ever and lexbor build a different tree about once in 2,500 queries.
- **Test kit**: `FakeContext` panics where Python's raised `AssertionError`; captured files are typed
  by a small magic-number sniffer instead of libmagic. `fixture_browser` and `live_browser` need the
  Playwright driver and come with card R25.

## Python oddities ported as they are

- `queue = ""` in `adapter.toml` means the kind's queue (`self.queue or …`).
- `selectors.lock` hashes `json.dumps(sort_keys=True, default=str)` of the YAML values: dates hash as
  their `str()`, numeric keys sort numerically and are written as strings, a mapping with a string and
  a number key can't be hashed.
- PyYAML reads `-00:70` as an offset of −1:10 and `<<` anywhere but as a mapping key is an error.
- `urljoin(base, " http://other/")` returns the URL unchanged, leading space included.
- `case_kit.defuse` matches `case_file` case-insensitively with Python's Unicode folding (`ſ`, `ı`,
  `İ` count).
