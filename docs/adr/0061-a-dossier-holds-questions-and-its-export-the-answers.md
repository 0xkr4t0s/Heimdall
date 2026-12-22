# 0061 — A dossier holds questions, and its export the answers

- **Status:** Accepted (card Q9a, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** CORE-017; CORE-011, GRAPH-011, MV-018, AI-001

## Context
The case export (W1.1) is a report in a fixed order: locations, graph, entities, notes, evidence. The operator can choose what goes in, but not say what it means, in which order it is told, or show the same entity beside the sentence about it. While a case is open, a finding written down elsewhere goes stale: the entity gets another address, two people turn out to be one, a file is deleted.

[ADR-0036](0036-a-case-export-is-a-run-and-is-itself-evidence.md) already settled what an export is, that everything in it is read from one snapshot into `Contents`, and that nothing in it may name what was left out.

## Decision
- **A block says what it shows, never what that was.** It holds an entity's id, a set (`heimdall-explore`'s `Set`), a hash. What it shows is read from the case each time. So a dossier can't be out of date, and it is no second place where facts live.
- **One reading for the screen and the export.** `dossier::live` turns a block into `Now`; the live view writes it as JSON and the report as HTML. What the operator saw is what goes out. A cut (200 rows, 500 places) is a cut in both, and says so.
- **The export holds what the blocks show, property by property.** An entity in a table with one column goes into `graph.ftm.jsonl` with that column and its name, not with everything the case knows. An entity a value only names stays a name. Audit rows of entities stay out altogether, because they tell their history.
- **Files go along when they are shown.** An evidence block brings its file, a confirmed location its bundle. What the values rest on is named by its hash in `left_out`, and comes along when the operator asks for `cited`. "Only what the dossier shows" is the requirement's word, and a page cited for one value holds many others.
- **The job gets the document as it was at the click**, inside its input, and reads the case when it runs. Editing on meanwhile changes the next export. The frozen copy is the export itself, which is evidence and can't be changed; the dossier stays live.
- **A block that can't be shown refuses the export.** On the screen it says why, and the other blocks go on: each search has its own savepoint and time limit. A document that goes out with a hole in it would be the operator's mistake made by the software.
- **What changed is told against what was there when the block was put in.** Its facts (one for each property, row, place, claim) are kept in short with a digest. Order, sources and headings are not facts. "Seen" takes today as the new starting point. A block whose question is changed starts anew; one that is moved or renamed doesn't.
- **A save sends the whole document and the revision it was made from.** There is one operator, but there are two tabs. An older revision is refused, not merged.
- **The map is drawn, not photographed.** The report loads nothing and its worker has no browser, so a map block becomes an SVG: numbered places on outlines of land and borders from the solver's own layer, a small overview beside a close map, and a list with the coordinates.
- **Text has four marks:** headings, list lines, paragraphs and bold. No links and no HTML, so nothing a text holds can run or lead anywhere.

## Alternatives considered
- **Copy the values into the block and refresh on demand.** The usual way of documents, and exactly how findings go stale.
- **An HTML or Markdown document with placeholders.** Every reader would have to parse it to know what it gives away. A list of blocks is that already.
- **Export whole entities that a block mentions.** Simpler, and it gives away the phone number of someone who is one row of a table.
- **Bring the cited evidence by default**, as the case export does. There the operator chooses entities, here they choose what to show; with `cited` it is one word away.
- **Leave out broken blocks, with a line that says so.** The line itself tells the reader that something was there.
- **Keep every version of a dossier.** The exports are the versions that matter, and the audit log has the saves.

## Consequences
- `Show` is a contract stored in `core.dossier_block.block`: kinds and optional fields can be added; one that is renamed or removed needs a migration.
- The chain of links came with Q9b as a kind of its own (`chain`), as a new kind can: the crate's README says what one touches. It never goes on in another case, whatever its question says.
- W1.2's drafted text can't be put into a dossier as such yet. It needs a text block that says it was drafted, and its checks against what the dossier shows.
- A close map in a report has no streets. A picture of the map as the operator saw it could be added as an evidence item, which a block can show today.
- Opening a dossier asks one query for each block. A set over a large case takes up to a second, so the editor (Q9b) asks for one block when only one changed.
