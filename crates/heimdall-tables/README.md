# heimdall-tables

CSV and Excel files that are evidence of a case, loaded as entities and links (card Q1b, GRAPH-009, [ADR-0068](../../docs/adr/0068-spreadsheets-are-read-by-rules-and-doubt-is-left-out.md)). The rules are in [03 §5.2](../../docs/03-data-model.md). The import screen over it is `frontend/src/features/import/`; `ai_columns` fills in its form with a model (card Q1c).

| Module | Holds |
|--------|-------|
| `table` | A file as one table: `Reading` (how to read it), `Table::open`, its sheets, header and rows. `text` reads text files |
| `value` | Dates and numbers as people write them |
| `profile` | What each column holds, by rules |
| `mapping` | `Mapping`: what the columns mean, held to the FollowTheMoney model |
| `propose` | A first mapping from the names of the columns |
| `fill` | Rows into the `heimdall_graph::imports::Batch` that `heimdall-graph` loads and can undo |
| `saved` | Saved mappings (`graph.table_mapping`, migration 0027) |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

Only `saved` and `routes` touch the database. The entities are written by `heimdall_graph::imports::load`.

## The mapping

A call list with the columns `Caller`, `Called` and `Date`:

```json
{"things": [
  {"key": "from", "schema": "LegalEntity", "same_by": ["Caller"], "props": {"phone": [{"column": "Caller"}]}},
  {"key": "to", "schema": "LegalEntity", "same_by": ["Called"], "props": {"phone": [{"column": "Called"}]}},
  {"key": "contact", "schema": "UnknownLink", "gather": {"date": "Date"}, "props": {
    "subject": [{"thing": "from"}], "object": [{"thing": "to"}], "role": [{"text": "called"}]}}
 ],
 "columns": {"Date": {"dates": "dmy"}, "Caller": {"phone_country": "gb"}}}
```

- `things`: what each row speaks of. A link needs both its ends, each another thing of the row.
- `same_by`: the columns that make it the same thing wherever they hold the same. Without any, each row has its own.
- `props`: for each property one or more of `{"column"}`, `{"joined": {"columns", "with"}}`, `{"text"}` (the same on every row) and `{"thing"}`.
- `gather`, for a link: all rows about one pair become one link with their number and first and last date.
- `columns`: how a column is written, where the operator says so: `dates` (`dmy`, `mdy`, `ymd`, `unix`), `decimal` (`.` or `,`), `phone_country`, and `split` for several values in one cell.
- `blanks`: what stands for "nothing", in place of the usual words (`mapping::BLANKS`).

What is easy to get wrong:

- A person known only by a name should have no `same_by`: two people can share a name. A company list may well use the name.
- `source` makes the things of several files one, by `same_by`. Things without it stay apart, file by file and row by row.
- Column names are made unique when a file repeats one, and a column without a name is `Column C`. Use the names `read` gives.

## Tests

`cargo test -p heimdall-tables` (needs the test Postgres). `cargo test --release -p heimdall-tables --test tables -- --ignored speed --nocapture` measures a call list of 50,000 rows.
