# heimdall-adapter-ai-extract

The adapter `ai_extract` (card A19, AI-001, AI-002): people, organisations, accounts, domains and
the links between them in the text of an evidence item, as AI proposals that each cite the passage
they come from. Port of `backend/heimdall/adapters/ai_extract/`, laid out as
`heimdall-adapter-demo-echo` (card A1).

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest, copied from the Python adapter |
| `src/parse.rs` | Pure functions: the model's output (`Extraction`, read as pydantic reads it), `describe_source`, `chunks`, `locate`, `supports`, `plan` |
| `src/pycase.rs`, `data/pycase.json` | `str.casefold()` and `re.IGNORECASE` matching from tables the reference's Python wrote |
| `src/text.rs`, `src/html.rs`, `src/pystr.rs`, `data/html5_entities.json` | A copy of `heimdall-evidence`'s `searchable_text` (see below) |
| `src/lib.rs` | `ExtractInput`, `ExtractionResult`, the adapter and `pub fn adapter()` |
| `tests/adapter.rs` | The Python tests redone on the SDK's `FakeContext` and `FakeLlm` |
| `tests/parity.rs` | Reads what `scripts/rust_parity/ai_extract_fixtures.py` wrote from the Python adapter |

## The copy of the evidence text reader

The adapter reads the item's text with `searchable_text`, the function that fills
`evidence.item.text_content`: citation offsets are positions in that text. In Rust it lives in
`heimdall-evidence`, which an adapter crate may not depend on (02 §5.1), so `src/text.rs` and
`src/html.rs` are byte-for-byte copies (with the three string helpers they use in `src/pystr.rs`).
The unit test `the_text_reader_is_the_evidence_crates` fails when the originals change; copy them
again then. Moving the reader below the adapters (into `heimdall-core` or the SDK) would end the
copy; that is a change to two other crates and is left to its own card.

## Parity

`scripts/rust_parity/ai_extract_fixtures.py` (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes `tests/fixtures/`: the three JSON schemas; pydantic's verdict on 23 raw inputs and
23 model replies; 70 chunkings, 286 located quotes, 267 `supports` verdicts, 216 source
descriptions and 120 plans; `searchable_text` on 66 items; and 181 runs of the Python adapter on its
test kit (model calls, progress, logs, emits with citations, result, summary, error or the uncaught
exception's text). It also writes `data/pycase.json`. `--fuzz N --seed S --out DIR` writes a bigger
set; `AI_EXTRACT_PARITY_DIR=DIR cargo test -p heimdall-adapter-ai-extract --test parity` runs on it
(checked on seven seeds of 3,541 runs, 6,286 quotes, 3,000 plans and 6,267 verdicts each).

Python counts a string in code points and the stored offsets are code points, so `parse.rs` holds
texts as `[char]`. Python's `re.IGNORECASE` is not Unicode simple case folding (the `regex` crate's
`(?i)`): it compares `_sre`'s lower case of both characters and adds a table of equivalents, so
`İ` matches `i` and `ſ` matches `S`. `pycase::matches_ignoring_case` does the same from Python's own
tables and was compared with `re` over every cased character against every code point. The quote
pattern is literal tokens joined by `\s+`, matched by hand (no regex).

Entities without a strong key get a random ID (`hd-u-<ulid>`). The generator and the Rust test
replace those, and IDs derived from them, with their order of emission before comparing.

## Where it differs from the reference

- Exceptions the reference doesn't catch are panics with Python's `Type: message` text: a missing
  config key (`KeyError`), a value `int()` refuses (`ValueError`, `TypeError`), an evidence file that
  can't be read. Config numbers beyond an i64 are refused (Python has no bound).
- A reply the output schema refuses is `ParseError("extract_entities.vN: output does not match
  Extraction")`, as the reference's providers report it; the Python test kit raises pydantic's
  `ValidationError`.
- When an emit fails after the store skipped some values, the reference's `dropped` has heard of
  each skipped value through `on_invalid`. The SDK returns skipped values only from an emit that
  succeeds, so the adapter cleans the props once more (`heimdall_ftm::clean_props`) to name them.
  That gives the reference's lines for values the schema can't hold. The real store also reports
  values the graph already holds; when every value is already there the emit fails ("everything
  stated is already in the graph") and those lines are missing here. Closing that needs the SDK to
  hand back the skipped values with the error.
- Characters Unicode assigned after 15.0 (the reference's Python): `casefold` and case-insensitive
  matching follow Python's tables, while whitespace, decimal digits and `repr()`'s notion of a
  printable character follow Rust's newer tables (the SDK's `pystr`).

## What looked wrong in the reference (ported as it is)

- `chunk_chars` of zero or less isn't refused: zero gives `max_chunks` empty pieces, a negative size
  gives overlapping pieces through Python's negative slices, and each is sent to the model.
- `max_chunks` of zero or less reads nothing and reports "0 entities proposed for review" with
  `truncated: true` instead of refusing the config.
- The "nothing cited to state" line names the entity with its chunk index (`0:e1`); every other line
  uses the model's own ref (`e1`).
- Two refs that turn out to be the same entity, both linked from one property, give that property
  the same ID twice and one citation.
- Cancellation is checked before each model call only: a run cancelled while proposals are being
  saved still saves them all.
- The text is computed again from the blob instead of read from `text_content`, so the offsets only
  match the stored text while both come from the same code.
