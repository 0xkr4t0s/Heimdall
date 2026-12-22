# heimdall-adapter-ti-crtsh

The adapter `ti_crtsh` (card A4, TI-001): certificate-transparency entries for a domain from crt.sh,
the subdomains they name, and the newest certificates downloaded and fingerprinted. Port of
`backend/heimdall/adapters/ti_crtsh/`, laid out as `heimdall-adapter-demo-echo` (card A1).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | Pure functions: crt.sh's JSON → entries (pydantic's lax reading and its first error's text), host names, subdomains, newest entries, PEM → DER with Python's strict base64, fingerprints |
| `src/lib.rs` | `CrtShInput` (pydantic's verdicts, JSON schema, dump), the adapter and `pub fn adapter()` |
| `tests/common/mod.rs` | crt.sh on loopback (wiremock) and a `FakeContext` whose `ctx.http` reaches it |
| `tests/adapter.rs` | The Python tests redone; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ti_crtsh_fixtures.py` wrote from the Python adapter |

## Parity

`scripts/rust_parity/ti_crtsh_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/parity/`: pydantic's verdict on 261 raw inputs and the JSON schema;
222 crt.sh answers through `parse_entries`, 78 identities through `host_name`, 82 downloads through
`der_of` and 40 entry lists through `subdomains`/`newest`; and 127 runs of the Python adapter behind
an `httpx.MockTransport` playing crt.sh (requests, captures, results, emits, stored entities,
progress, summary or error). `--fuzz N --seed S --out DIR` writes a bigger set;
`TI_CRTSH_PARITY_DIR=DIR cargo test -p heimdall-adapter-ti-crtsh --test parity` runs on it (checked
on two seeds of 2,361 inputs, 2,182 answers, 922 downloads, 600 lists and 1,807 runs each).

PEM downloads decode as `binascii.a2b_base64(strict_mode=True)` does on Python 3.12.15, the backend
image's release: 3.12.14 added "Excess padding not allowed" (`QUJD=` was read as `ABC` before), so
the generator writes only on 3.12.15 and `--check` skips `parse.json` on another release (CI runs
Ubuntu's 3.12.3). Found in review; review fuzz of 40,000 PEM downloads and 6,000 mutated answers
then matched.

Times read from text go through `speedate` as pydantic does (the same settings `heimdall-graph`
uses), so its error texts are pydantic's.

## Added since the port (card W3.2, TI-006)

- `domain` also takes the start of a name, `acme%` or `acme*` (3 or more characters): one query, and the names in scope are those with a label that begins so. The reference refused it. The field's `description` says so, which is the one change to the recorded schema (`inputs.json`, and the API recording in `heimdall-contract`).
- `watch: true`, set by `heimdall-monitors` and not in the schema: one query (`%.<domain>`, whose answer has the domain itself too) without expired certificates, a `CtListing` for each of the 200 newest certificates, no download and nothing in the graph.

- A 404 for a question is `SourceUnavailable`, which is retried; the reference took it for a wrong input. crt.sh gives it now and then for questions it can answer, and a monitor would have paused. Changed with it: the expected error of five runs in `runs.json`.

## Where it differs from the reference

- crt.sh IDs are `i64`: an ID beyond 64 bits is refused here and accepted by Python.
- A lone surrogate in crt.sh's text (`"\ud800"`) becomes U+FFFD; Python keeps it (and then can't
  write the result as JSON).
- A time whose zone takes it outside years 1 to 9999 in UTC is a `ParseError` here; Python raises
  `OverflowError`, which fails the run as an unknown error. JSON integers past 4,300 digits and
  nesting past 1,000 levels likewise crash Python's `json.loads` (`ValueError`, `RecursionError`,
  which the reference doesn't catch); here they are a `ParseError` with the same text.
- `Retry-After` is read when it is ASCII digits; Python's `isdigit()` also takes other digits, and
  then `float()` raises for some of them.
- A config value that is missing or not a number is `NotConfigured`; Python raises `KeyError` or
  `ValueError`. A non-text `base_url` is written as JSON, not as Python's `str()`.
- The request timeout limits the whole request (reqwest); httpx limits each wait. A connection error
  is named by `heimdall_adapter_sdk::http::request_error_kind`, which stands in for httpx's class name.
- UTF-16 and UTF-32 decoding errors (crt.sh answers UTF-8) are worded close to Python's, not
  checked against it.
- `ctx.http` takes a rate token per request in both; the Rust test kit counts them and the Python
  one doesn't, so the tests don't compare tokens.

## What looked wrong in the reference (ported as it is)

- A 429 on a certificate download is not one of the skipped failures (only `SourceUnavailable`,
  `Timeout` and `InvalidInput` are), so one rate-limited download fails the whole run after the
  domains were written; a 5xx on the same download is skipped.
- `results` in the summary counts every subdomain up to `max_subdomains`, also when a cancel stopped
  the loop before they were emitted.
- `HdCertificate.sans` holds every identity crt.sh lists, e-mail addresses, IP addresses and other
  customers' names on a shared certificate included, while only in-scope names get a
  `HdUsesCertificate`.
- The download budget is measured from the start of the run, queries included, so slow queries
  leave less time for downloads than `download_budget_s` suggests.

## Gap for later adapter cards

The SDK's test kit has no client for a loopback mock, and an adapter crate can't depend on
`heimdall-egress`, so `tests/common/mod.rs` builds one with reqwest directly (the one
`#[allow(clippy::disallowed_methods)]`, test-only, no proxy). A `testing::loopback_client()` in
`heimdall-adapter-sdk` would let every HTTP adapter card drop that.
