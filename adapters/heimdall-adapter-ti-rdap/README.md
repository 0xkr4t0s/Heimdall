# heimdall-adapter-ti-rdap

The adapter `ti_rdap` (card A3, TI-001): a domain's registration data from its registry's RDAP
service (RFC 9082/9083), found through the IANA bootstrap file (RFC 9224), plus the registrar's own
RDAP record when the registry links to it. Port of `backend/heimdall/adapters/ti_rdap/`, built from
the `heimdall-adapter-demo-echo` template.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | `bootstrap_services`, `base_urls`, `domain_url`, `parse_domain`, `registrar_link`: pure, on [`Py`] values |
| `src/pyjson.rs` | `json.loads(bytes)` as CPython 3.12 reads an answer (its messages and positions, dict order, big ints) and the Python operations `parse.py` applies to the values (truthiness, iteration, `str()`) |
| `src/lib.rs` | `RdapInput`, the adapter (`TiRdap`, with its bootstrap cache), the [`Transport`] seam and `CtxTransport` over `ctx.http` |
| `src/testing.rs` | `ScriptedTransport`: answers by URL, records what was asked (the reference's `httpx.MockTransport`) |
| `tests/adapter.rs` | The Python adapter's tests redone; the live canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ti_rdap_fixtures.py` wrote |

## Requests

The run sends every request through `ctx.http` (the egress route, the rate gate), redirects not
followed: `get` follows up to three by hand, checks each hop with `check_public_url` and refuses a
hop off HTTPS. The sources are HTTPS hosts, which a loopback mock can't stand in for and an adapter
crate can't build a client for, so the run takes a `Transport`: `Adapter::run` passes
`CtxTransport(ctx)`, tests call `TiRdap::run_with` with a `ScriptedTransport`. Everything above the
transport (redirects, status codes, the size cap, the error texts) is the code under test.

The bootstrap cache lives in the adapter value (`TiRdap`), keyed by URL, as the reference keeps it
per worker process; the catalogue gives the worker one adapter.

## Parity

`scripts/rust_parity/ti_rdap_fixtures.py` (command in its docstring; `backend.yml` reruns it with
`--check`) writes `tests/fixtures/parity_*.json`: pydantic's verdict on 150 raw inputs and the JSON
schema; `json.loads` on 391 byte strings (CPython's error texts and positions, UTF-8 decode errors,
BOMs, UTF-16 and UTF-32 documents, surrogate escapes, numbers at the edges); `bootstrap_services`
and `base_urls` on 150 bootstrap documents; `parse_domain` on 400 RDAP documents (the fixtures,
mutated: values of the wrong type anywhere, redaction placeholders, Unicode case and whitespace,
nested entities, links and events); 200 scenarios of 309 runs on the test kit with scripted answers
(redirect chains, every status class, timeouts, refused hosts, oversized and non-JSON bodies, bad
bootstrap files, config overrides, cancelled runs, the cache across runs): URLs asked, summary or
error, results, captures, entities emitted (random ids masked by order) and log lines.

`--fuzz N --seed S --out DIR` writes a bigger set; `TI_RDAP_PARITY_DIR=DIR cargo test -p
heimdall-adapter-ti-rdap --test parity` runs on it (copy `not_found.json` into DIR). Checked on four
seeds at `--fuzz 10` (1,500 inputs, about 3,900 JSON documents, 1,500 bootstrap files, 4,000
records and 2,000 scenarios of about 3,170 runs each).

## Where it differs from the reference

- What the reference lets escape (`TypeError` from a record field of the wrong type, `InvalidProps`
  from a date FtM refuses, `RecursionError`) is an internal error there (`InternalError`,
  `"TypeError: …"`); here it is a `ParseError` with the same text. Neither is retried.
- A lone surrogate in an answer (`"\ud800"`, or UTF-8-encoded) becomes U+FFFD; Python keeps it.
- UTF-16 and UTF-32 decode errors have approximate texts (UTF-8 ones are CPython's), and the JSON
  nesting limit is a fixed 1,000 levels where CPython's depends on the C stack.
- A `Retry-After` that is negative, infinite or NaN gives no `retry_after` (Python keeps the float).
- The 20 s timeout bounds the whole request; httpx applies it to each wait.
- The host in messages is the `url` crate's (punycode for an IDN host); httpx shows Unicode.
- A config value given as a JSON object prints its keys sorted in `str()` (Python keeps insertion
  order), and an integer config value beyond 64 bits is refused. Config from `adapter.toml` and the
  environment is never either.
- In production `ctx.http` takes a rate-limit token per request; the reference's test kit counts
  none, so the parity runs don't compare tokens.

## What looked wrong in the reference (ported as it is)

- A registrar answer with a date FtM can't read (`"eventDate": "garbage"`) fails the whole run with
  `InvalidProps`, although "a registrar that can't be reached only costs its own details": only
  `AdapterError` is caught around the registrar.
- A record field of the wrong type fails the run as an internal error rather than a `ParseError`
  (`"status": 1`, `"entities": true`), and a string there is read character by character:
  `"status": "active"` gives the statuses `a`, `c`, `t`, `i`, `v`, `e`.
- In the bootstrap file, suffixes that aren't strings become TLD keys through `str()` (`None` is
  the TLD `none`), and a string where a list is expected is read by character.
- A 300 or 304 with a `Location` is not followed and fails as `ParseError` ("HTTP 300").
- The cancel flag is looked at only before the registrar request.
- `follow_registrar` defaults to true, but an override it can't read (`"maybe"`) turns it off.
- An integer of more than 4,300 digits anywhere in an answer or the bootstrap file fails the run as
  an internal error: `json.loads` raises CPython's `int()` digit-limit `ValueError`, which nothing
  catches (found in review; the port raises the same).
