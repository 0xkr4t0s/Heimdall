# heimdall-adapter-inv-email

The adapter `inv_email` (card W2.8, INV-004): which services an email address is registered on. It is
new in Rust; the Python reference has no such adapter.

| Input | Meaning |
|-------|---------|
| `email` | The address, lower-cased. Every email value in the graph is a pivot (`[pivot] EmailAddress`) |
| `thorough` | Also run the 9 checks that the address's owner or the service can notice (noisy, 06 §4) |

A run asks Gravatar for the public profile through `ctx.http`, by hash, and then starts
`heimdall-holehe` ([tools/py](../../tools/py/README.md#the-holehe-cli)) with the route's proxy. Each
account is an `EmailAccount` and a `UserAccount`, citing Gravatar's answer or holehe's output, both kept
as evidence. When one of the two sources fails, the other's accounts are kept and the run's message
names the failure; when both fail, or no service answers, the run fails.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/parse.rs` | The CLI's lines and Gravatar's profile (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand, see its `README.md` |

## Reading the results

- `control` is what the service said about an address nobody has: `not_registered` (confidence 0.6), or
  `unanswered` (0.4). Services that know that address too are counted in the run's message and give no
  account.
- An account that isn't listed is not proof of none: the message says how many services gave no usable
  answer, and some checks read "no" from a page that has changed. holehe's output in the evidence has
  every service.
- `recovery_email` and `recovery_phone` are masked by the service, so they stay out of the graph.
- `avatar_url` is Gravatar's; the picture isn't fetched (INV-003).

## Not checked live

Neither Gravatar nor holehe's services could be reached where this was built. With `heimdall-holehe` on
`PATH`, run `HEIMDALL_TEST_EMAIL=<your own address> cargo test -p heimdall-adapter-inv-email -- --ignored`,
then record a real profile over `tests/fixtures/profile.json` and see which sites still answer.
