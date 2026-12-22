# ADR-0067: Spreadsheets are read by rules, and what is in doubt is left out

- **Status:** accepted
- **Date:** 2026-12-22
- **Card:** Q1b (GRAPH-009)

## Context
Call lists, bank statements, registers and customer lists come as CSV or Excel files. [ADR-0054](0054-load-ask-and-act-inside-one-operator.md) decided that Heimdall loads them, and [ADR-0055](0055-an-import-is-a-batch-that-can-be-undone.md) made a load something that can be undone. Open was how a table becomes entities, and what happens to cells that can mean two things. Such files are often damaged by the programs that wrote them: Excel turns a long phone number into `4.47E+11`, and `03/04/2021` is April in Berlin and March in Boston. A wrong value loaded from evidence looks exactly like a right one.

## Decision
- **A mapping is data,** made by the operator, a saved one, a rule or later a model (Q1c), and every one passes the same check and preview. It names columns by their header and not by their place, so it fits the next export.
- **Rules read the file and propose a first mapping.** They look at the column names in five languages and at the values. No model is needed.
- **What is in doubt is left out, counted by column and reason, and shown before the load.** The operator settles it for the whole column. One date that can only be read one way settles its column by itself. Numbers that can be read two ways are kept as written, because their type allows any text.
- **The preview is the load without the writes.** It runs the same code up to the first write, so it can't promise something else.
- **Direction is kept.** Calls from A to B and from B to A are two links, because the link says "called".
- **The import keeps the reading and the mapping it used,** with everything that was worked out written down, so that the load can be repeated and explained after the saved mapping has changed.
- **Saved mappings belong to no case.** They hold column names and no values.
- **CSV is parsed by this crate.** The line a record starts on is the provenance of each of its values, and a stray quote in a real export has to cost one cell, not the rest of the file. Excel files are read with `calamine`, the encoding is guessed with `chardetng`, both written in Rust and permissively licensed.

## Alternatives considered
- **Guess the date order from the country of the server or the phone numbers:** right most of the time, and nobody notices when it isn't.
- **Give each row to a model:** costs money by the row, sends the case out, and can't be repeated.
- **FollowTheMoney's own mapping files** (YAML with SQL-like queries): made for datasets prepared by a programmer. They have no gathering of rows, no doubt and no preview. The entities they lead to are the same.
- **Convert everything to CSV with LibreOffice first:** loses the types of the cells, needs a large program in the image, and opens hostile files with it.

## Consequences
- A file whose dates are all unclear loads without them until the operator picks the order. The read route marks the column, so the screen can ask.
- Workbooks are untrusted input. What the parts unpack to is measured before they are read, a sheet is read cell by cell, and a panic in the library means that the file can't be read.
- `.ods`, `.xlsb` and files with a password are refused with a sentence that says what to do.
- A link gathered from two files under one source has both counts in its `summary`.
