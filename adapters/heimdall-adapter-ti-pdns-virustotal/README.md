# heimdall-adapter-ti-pdns-virustotal

The adapter `ti_pdns_virustotal` (card W2.14, TI-001, TI-002): passive DNS from VirusTotal. It is new
in Rust; the Python reference has no such adapter.

`target` is a domain (the addresses it has been seen at) or a public IP address (the domains seen at
it); `max_results` (100, at most 400) bounds what is kept, and each 40 cost one request. Both kinds are
pivots in the graph view. The lookup reads what VirusTotal already has: nothing is submitted, and the
target sees nothing.

Each page is captured as evidence. Each resolution is a `PassiveDnsHit` and, in the graph, a domain, an
address, a DNS record with `lastSeen`, and a link with `date`. **VirusTotal gives one date per domain
and address**, so a result says the domain was seen there on that day, not since when or until when.

The key (`HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY`, from a free account) is sent in the `x-apikey`
header, so it is in no URL or capture. Without it the adapter is off. A free key allows 4 requests a
minute and 500 a day; when it runs out after the first page, the run keeps what it found and says so.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/parse.rs` | Answers and refusals (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand, see its `README.md` |

## Not checked live

No key was at hand when this was built. With one, run the canary
(`HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY=… cargo test -p heimdall-adapter-ti-pdns-virustotal -- --ignored`),
record real answers over the hand-written fixtures, and check: that `limit=40` is honoured, that a
domain's list holds that domain only (names under it are kept too), whether `date` is the first or the
latest time a pair was seen (it is stated as `lastSeen`), and what an unknown domain answers.
