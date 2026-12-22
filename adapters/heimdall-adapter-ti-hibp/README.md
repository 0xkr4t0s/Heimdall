# heimdall-adapter-ti-hibp

The adapter `ti_hibp` (card W2.15, TI-003): the known data breaches an email address is in, from
[Have I Been Pwned](https://haveibeenpwned.com/API/v3). It is new in Rust; the Python reference has no
such adapter.

| Input | Meaning |
|-------|---------|
| `email` | The address. This is the pivot from any email value in the graph (`[pivot] EmailAddress`) |
| `include_unverified` | Also breaches whose data could not be confirmed as real (default on) |

One request per run. The answer is captured as evidence; each breach in it is a `BreachHit` and an
`HdBreach`, linked ("in breach") to a `LegalEntity` that has the address and nothing else, so it merges
with a person or organisation of the case that has the same address. Confidence is 1.0 for a verified
breach, 0.6 for an unverified one, 0.3 for one marked as fabricated.

What an answer doesn't say:

- "In no breach" means none that the service names publicly. It withholds breaches it calls sensitive.
- The kinds of data are those of the whole breach, not of this address.

The key (`HEIMDALL_ADAPTER__TI_HIBP__API_KEY`, a paid plan) is sent in the `hibp-api-key` header, so it
is in no URL or capture. Without it the adapter is off. A run is not noisy (06 §4). The rate limit fits
the smallest plan, 10 requests a minute.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/parse.rs` | Answers and refusals (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/breaches.json` | An answer written by hand after the documentation, with made-up breaches |

The canary (`cargo test -p heimdall-adapter-ti-hibp -- --ignored`) needs no plan: it uses the service's
public test key and test addresses. It has not been run yet: haveibeenpwned.com could not be reached from
where this was built. After it passes, record its answer over the hand-written fixture.
