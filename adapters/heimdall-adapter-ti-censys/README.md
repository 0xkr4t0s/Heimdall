# heimdall-adapter-ti-censys

The adapter `ti_censys` (card W2.14, TI-002): what Censys saw running on an IP address. It is new in
Rust; the Python reference has no such adapter.

`ip` is a public IP address, and an address in the graph view is a pivot. One request, one credit, reads
the record Censys already has: nothing is scanned, and the address sees nothing. The record is captured
as evidence and becomes one `HostReport`: open services by port with protocol, programs, certificate and
scan time, the network, the place, the names and Censys' labels. The graph gets the address with its
network, and its country at 0.8, a located address being an estimate.

The token (`HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN`, a personal access token; a free account has 100
credits a month) is sent as a bearer header, so it is in no URL or capture. Without it the adapter is
off. `HEIMDALL_ADAPTER__TI_CENSYS__ORGANIZATION_ID` names a paid organisation.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/parse.rs` | The record and refusals (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand, see its `README.md` |

## Not checked live

No token was at hand when this was built. With one, run the canary
(`HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN=… cargo test -p heimdall-adapter-ti-censys -- --ignored`),
record a scrubbed answer over the hand-written fixtures, and check: how large the record of a busy
address gets (`max_bytes`), and what a spent month's credits answer (402 and 403 both say so here).
