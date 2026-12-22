# heimdall-adapter-ti-ip-enrich

The adapter `ti_ip_enrich` (card W2.14; TI-001, TI-002): who is behind an IP address. It is new in
Rust; the Python reference has no such adapter.

| Asked | Where | Gives |
|-------|-------|-------|
| The address's names | PTR records, over DNS-over-HTTPS | Names, each marked with whether its own addresses include this one |
| The network announcing it | Team Cymru's `origin`, `origin6` and `asn` zones, over the same resolver | AS number, name, prefix, registry; of several prefixes the most specific, with all its origins |
| Holder, hosting provider, location | `api.ipapi.is` | The block's holder, the hosting provider, flags such as `vpn` and `tor`, and an estimated place |

What to know when reading a result:

- **Names.** Whoever holds an address can write any name into its reverse DNS. Only a name that leads
  back to the address becomes an `HdDomain` with an `HdResolvesTo`; the others stay in the run result.
- **Holder and hosting provider** differ often: a customer's block at a hoster is held by the customer.
  `hostingProvider` is stated only when the source says it is a hosting network.
- **Location** is an estimate, often right only to the country, so only the country enters the graph
  (at confidence 0.8, like the hosting provider). The country in `networks` is where the registry lists
  the holder, which says nothing about where the address is used.
- **A part that fails** doesn't cost the others: the run succeeds and its message names what is missing.
  It fails when all three do.

`HEIMDALL_ADAPTER__TI_IP_ENRICH__API_KEY` is optional. A free ipapi.is account gives 1,000 lookups a
day. Without one there are 30 a day per exit address (shared with others on a VPN), without the hosting
provider and the flags. After a 429 the worker leaves ipapi.is alone for as long as it says: it blocks
addresses that keep asking for a day. The key goes in the `X-API-Key` header, so it is in no URL or
capture.

| File | What it holds |
|------|---------------|
| `src/parse.rs` | Questions and answers (pure) |
| `src/lib.rs` | The input and the run |
| `tests/adapter.rs` | Parsing and runs against scripted sources; the canary `#[ignore = "live: …"]` |
| `tests/fixtures/` | See its `README.md`: written by hand |

## Not checked live

The build sandbox reached none of the sources. Run
`cargo test -p heimdall-adapter-ti-ip-enrich -- --ignored --nocapture` once without and once with a key:
it prints every answer. Record them over the hand-written fixtures and check above all the shape of the
answer without a key (`company` and `asn` as text or as objects).
