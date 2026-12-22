# heimdall-adapter-ai-columns

The adapter `ai_columns` (card Q1c, GRAPH-009, AI-002): what the columns of a spreadsheet mean, asked of
the case's model (`ctx.llm`, prompt `map_columns`). Its result fills in the import form; it loads
nothing. The rules are in `docs/03-data-model.md` §5.2. There is no Python reference.

| File | What it holds |
|------|---------------|
| `src/lib.rs` | The input, the result, `propose` (the whole question) and the run |
| `src/table.rs` | The columns and first rows as the model sees them |
| `src/types.rs` | The types and properties on offer, written from the FollowTheMoney model |
| `src/reply.rs` | The model's answer, and the checks that make it a mapping |

## Not obvious

- **The input is what the form shows**, not the file: an adapter crate can't use `heimdall-tables`, and
  the operator has already corrected how the file is read. The run only checks that the file belongs to
  the case.
- **The mapping is written as JSON** for the same reason. `heimdall-ai-eval`'s `tests/columns.rs` holds it
  to `heimdall_tables::Mapping` and loads the rows with it.
- **A model may not state values.** Words that hold on every row are taken for the role of a link and the
  service of an account only, or a cell could talk it into stating something about everyone.
- **A person is never told by a name alone**, whatever the model says.
- **It isn't asked about dates, decimals and phone countries.** Those stay the operator's (ADR-0068).
- To the model the columns are `C1`, `C2`, …; a cell is JSON with `<` escaped, so none can close its block.

```sh
cargo test -p heimdall-adapter-ai-columns
cargo test -p heimdall-ai-eval --test columns    # seven tables with known answers
```

With a real model: `docs/08-test-plan.md` §6.4.
