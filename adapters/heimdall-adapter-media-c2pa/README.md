# heimdall-adapter-media-c2pa

The adapter `media_c2pa` (card W1.5, MV-017, EVD-008): the C2PA Content Credentials of an image or
video in the case. New in Rust; the Python reference has no such adapter.

[`heimdall-c2pa`](../../tools/c2pa/README.md) reads and checks the manifest offline, through the SDK's
tool kit. Its whole report is kept as derived evidence of the media item, and one `ContentCredentials`
result says who signed, what they claim was done, which checks failed and what the status proves.

| Status | Meaning |
|--------|---------|
| `trusted` | The checks hold and the signer is on the trust list. What it says is still the signer's word |
| `valid` | The checks hold, but the signer is on no list: anyone can sign under any name |
| `invalid` | A check failed: the file changed after signing, or the signature or certificate is bad |
| `none` | No manifest, which proves nothing |
| `remote` | Only a link to a manifest kept elsewhere; it is named, not fetched |
| `unreadable` | A manifest, or the file, that can't be parsed, which proves nothing |

The last three give a result and no evidence item. A format without support for Content Credentials
ends the run as `InvalidInput`.

`manifests` holds the file's own manifest first, then those of the files it was made from.
Each file it was made from carries the checks it had failed by then (`ingredients[].problems`): a
trusted editor can sign its own work on a picture that was changed before, so `meaning` says so, though
the status is about this file only.
`ai_claimed` is true when an action in any of them names an AI source type (IPTC's
`trainedAlgorithmicMedia` and `compositeWithTrainedAlgorithmicMedia`); false means only that nobody
declared it. A time stamp is what fixes the signing time; without one `time` is null.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest. `trust_file`: a PEM file of further authorities to trust |
| `src/parse.rs` | The tool's report read into the result: pure, no I/O |
| `src/lib.rs` | The input, the result and the run |
| `tests/adapter.rs` | Runs on the real tool (skipped when it isn't on `PATH`, unless `HEIMDALL_TEST_REQUIRE_SERVICES=1`) and on scripts in its place |
| `tests/parse.rs` | Reports the fixtures don't cover |
| `tests/media/` | Media signed by `tools/c2pa/examples/make_fixtures.sh` |

```
cargo build --manifest-path tools/c2pa/Cargo.toml
PATH="$PWD/tools/c2pa/target/debug:$PATH" cargo test -p heimdall-adapter-media-c2pa
```
