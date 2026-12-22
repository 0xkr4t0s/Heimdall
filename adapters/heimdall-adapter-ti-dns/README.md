# heimdall-adapter-ti-dns

The adapter `ti_dns` (card A2, TI-001): a domain's DNS records, port of
`backend/heimdall/adapters/ti_dns/`. Each record type is one DNS-over-HTTPS query (RFC 8484, wire
format by POST, redirects not followed) through `ctx.http`, so it leaves through the run's egress
route and takes a rate-limit token. The questions and answers of a run are captured as one JSON
bundle, which every emitted statement cites: `HdDomain` (with `nameservers`), `HdDnsRecord`, and
for A/AAAA records `HdIpAddress` and `HdResolvesTo`.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/wire.rs` | DNS messages read and printed as dnspython 2.9.0 reads and prints them (the reference parses with dnspython) |
| `src/tables.rs` | dnspython's names for types, classes, rcodes, opcodes, flags and EDE codes |
| `src/parse.rs` | `make_query`, `parse_answer`, `message_text`: pure, no I/O |
| `src/lib.rs` | `DnsInput` (pydantic's verdicts and messages, its JSON schema) and the run |
| `tests/adapter.rs` | The Python adapter's tests redone against a loopback resolver; the canary `#[ignore = "live: …"]` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ti_dns_fixtures.py` wrote from the Python adapter and dnspython |

## Parity

`scripts/rust_parity/ti_dns_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`:

- `inputs.json`: pydantic's verdict on 138 raw inputs and the JSON schema.
- `queries.json`: dnspython's question bytes for 7 domains and the 8 types.
- `wire.json`: 886 answers (the Python fixtures, made-up answers with EDNS options, CNAME chains,
  mixed case and escaped names, hand-written oddities, and random mutations of all of them) with
  what `parse_answer` returns or raises and dnspython's text form of the answer.
- `answers.json`: what the Python tests' scripted resolver answers, for `tests/adapter.rs`.
- `runs.json`: 150 runs on the Python test kit against a scripted resolver (every reply kind for
  one type and among others, 429s with and without `Retry-After`, redirects, dropped connections,
  cancellation): the questions asked, results, progress, log lines, the evidence bundle (its
  `asked_at` masked), entities, every `emit_entity` call, and the summary or the error.

`--fuzz N --seed S --out DIR` writes a bigger set; `TI_DNS_PARITY_DIR=DIR cargo test -p
heimdall-adapter-ti-dns --test parity` runs on it (checked on two seeds with 1,258 inputs, 11,386
answers and 990 runs each). Review rerun on 2026-12-19: three more seeds, plus an own set of
4,000 inputs (odd unicode, dots, lengths, types) and 20,500 answers (splices, stray compression
pointers, counts, flags, random bytes), all matching.

## Added since the port (card W3.2, TI-006)

`watch: true`, set by `heimdall-monitors` and not in the schema: the run also emits a `DnsRecordSet` per asked type that was answered (all its values, sorted; an SOA without its serial). NXDOMAIN gives empty sets, a failed type gives none, and a run in which no type was answered fails with `SourceUnavailable`, so a domain whose servers are broken shows up as a failing monitor.

## Where it differs from the reference

- Record types dnspython reads with a class of its own that this port doesn't have (DNSSEC
  records, SVCB/HTTPS, NAPTR, LOC, TSIG data and some 40 more, `CH A`, and the ECS, report-channel
  and filtering EDNS options) are kept as generic data: their text in the evidence bundle is
  `\# <len> <hex>`, and a malformed one is accepted where dnspython refuses it. The parity test
  skips the answers that hold one (2 of 886; 33 of 11,386 in a fuzz set). A DoH answer to the eight
  types the adapter asks for, without the DO bit, doesn't carry them.
- An address record of a class other than IN makes the reference raise `AttributeError` (or
  `NormalizationError` for `CH A`) out of the run; here the run fails with `ParseError`
  ("DNS answer could not be read (AttributeError)").
- A missing `resolver_url` is a `KeyError` in the reference and `NotConfigured` here. The manifest
  always sets it.
- A dropped connection is httpx's `ConnectError` ("DNS resolver: ConnectError"); reqwest may name
  it otherwise. The class (`SourceUnavailable`) is the same.

## What looked wrong in the reference (ported as it is)

- httpx 0.28 calls every 3xx a redirect, so a `304 Not Modified` (no `Location`) fails the run with
  "resolver_url redirects (HTTP 304)".
- A CNAME seen for several types is one record, but it keeps the TTL of the last answer, in the
  place of the first.
- When the only answers are SERVFAIL (or another rcode but NOERROR and NXDOMAIN), the run succeeds
  with "0 records" and the evidence, and nothing names the domain in the graph.
- A `Retry-After` of `inf`, `nan` or a negative number is read as a float by Python; here it is no
  retry time at all.
