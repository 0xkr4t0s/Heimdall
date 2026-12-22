# heimdall-adapter-fact-google

The adapter `fact_google` (card W1.6, MV-010): published fact checks from the Google Fact Check
Tools API. It is new in Rust; the Python reference has no such adapter.

A run takes exactly one of:

| Input | What is searched |
|-------|------------------|
| `query` | The claim, with `claims:search` |
| `evidence_sha256` | The text of an evidence item (plain text, HTML page, WebVTT transcript): the whole text up to 200 characters, else its first `max_passages` (3) sentences of four words or more. This is the pivot from text evidence (`[pivot] Text`) |
| `image_url` | An image that is already public, with `claims:imageSearch`; Google fetches it. Case images are never uploaded: the API takes addresses only |

`language`, `publisher_site`, `max_age_days` and `max_results` (per search) narrow it. Each answer is
captured as evidence. Each review in it is a `FactCheckHit` (publisher, rating in the publisher's
words, the claim checked, claimant, dates) and an `HdWebResult` keyed by the article's canonical URL.
The API matches loosely, so a hit's `claim` can differ from what was searched: read it before relying
on the rating.

The key (`HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY`) is sent in the `X-Goog-Api-Key` header, so it is
in no URL or capture. Without it the adapter is off. Every run is noisy (06 §4).

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/text.rs` | Evidence text to passages (pure) |
| `src/parse.rs` | Answers and refusals (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | See its `README.md`: the refusals are recorded, the answers written by hand |

## Not checked live

No key was at hand when this was built. With one, run the canary
(`HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY=… cargo test -p heimdall-adapter-fact-google -- --ignored`),
then record real answers over the hand-written fixtures and check: the project's quota, the largest
`pageSize` the API honours, whether a 200-character passage still finds matches, and whether
`claims:imageSearch` is open to an ordinary key.
