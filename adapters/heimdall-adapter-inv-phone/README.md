# heimdall-adapter-inv-phone

The adapter `inv_phone` (card W2.9, INV-009): what a phone number says about itself, from
libphonenumber's numbering plans. It works offline: no request, no evidence, nothing written to the
graph. It is new in Rust; the Python reference has no such adapter.

| Input | |
|-------|---|
| `phone` | The number as written. The pivot from a phone number in the graph (`[pivot] Phone`) |
| `country` | Where it would be dialled as written, by code or name. Needed when the number doesn't start with `+` (or `00`) |

One `PhoneNumber` result:

- the country, or the countries that share the calling code when none of them has such a number;
- the line type: what the numbering plan uses the number for. Where the plan doesn't tell fixed
  lines from mobiles (the United States, Canada) it says both;
- whether the plan has such numbers, and if not, why;
- up to 12 ways to write the number, and the first six as one web search.

It doesn't tell the present carrier (numbers move between carriers), who has the number, or whether it
is in use.

The number is read and formatted by `heimdall_ftm::phone`, which the graph's own phone rule uses too, so
both agree on a number's E.164 form.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input, its schema, and reading the number |
| `src/describe.rs` | The number's facts and written forms (pure) |
| `src/lib.rs` | The run |
