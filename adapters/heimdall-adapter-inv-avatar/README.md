# heimdall-adapter-inv-avatar

The adapter `inv_avatar` (card W2.7, INV-003): the avatars a username search found, captured as
evidence with their perceptual hash. It is new in Rust; the Python reference has no such adapter.

Nobody starts it by hand. When a run gives `AccountHit` results with an `avatar_url` (`inv_username`),
the job runner adds a run of this adapter to the same job (`heimdall_jobs::avatars`), and when that
succeeds it links the accounts whose avatars match, across the case, with `HdSameAvatar`. Entity
resolution then suggests merging them. The rules are in [docs/03 §5](../../docs/03-data-model.md).

Input: `accounts`, 1 to 100 of `{account, platform, username, url}`, `account` being the
`UserAccount` entity. Result: one `AccountAvatar` per account whose avatar was fetched, with
`compared` and, when it is false, the reason in `note`.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input and its schema |
| `src/picture.rs` | Type, size, plain pictures, stand-in addresses (pure) |
| `src/lib.rs` | The run |

## Limits

- A logo drawn in two colours counts as plain, so it isn't compared.
- A stand-in picture whose address doesn't say so, and that only one account of the case has on that
  platform, is compared. It matches only if another platform shows the same picture.
- AVIF and SVG avatars aren't read.
- A cropped or mirrored copy of a picture doesn't match: pHash sees the whole frame.
