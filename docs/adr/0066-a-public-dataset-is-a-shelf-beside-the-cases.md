# 0066 — A public dataset is a shelf beside the cases

- **Status:** Accepted (card Q6)
- **Date:** 2026-12-22
- **Related requirements:** INV-011 (new), INV-006, GRAPH-010, EVD-001

## Context
The ICIJ Offshore Leaks are 1.6 million people, companies and addresses with 2.3 million links between them. A case has a few hundred entities. Loading such a dataset into a case would bury it, and asking a website for each name would tell somebody else whom the case is about. The sanctions lists (W2.11) are already kept locally and matched on read, but in tables made for lists of targets: only targets are kept, with their designations, and without links.

## Decision
- **A schema of its own, `reference`, with three tables:** datasets, records and links. Everything a dataset says is kept, as FollowTheMoney properties. No foreign key leads out of it or into it, backups leave its rows out, and it can be loaded again at any time.
- **The matcher is that of the sanctions lists.** Names, keys, identifiers and score are the same code, so a change to them holds for both. Only the default score is higher (0.8, not 0.7), because these records seldom have a birth date or a number: of 300 made-up names 68 had a match from 0.7 and 49 from 0.8, while all 21 of the known names that are in the dataset scored 0.83 or more.
- **An officer of unknown kind is compared as both.** The leaks don't say whether a shareholder is a person or a firm (`LegalEntity`), so such a record has the lookup keys of both.
- **Matches are computed on read** and never written to the graph.
- **Adding a record writes a file.** The record, up to 200 of its links and their other ends become an entity stream, which is kept as evidence of the case. Its provenance names the dataset, the edition, the day it was published and the address of the publisher's file. That file is loaded as an import (ADR-0055), so every value cites it, and one undo takes it all out. The dataset's name is the import's source name, so a record gets the same id each time, and two neighbours added one after the other are joined by the link they share.
- **Entities that came from the shelf are left out of the case overview.** One record can bring 200 companies, and each would be found in the dataset it came from.

## Alternatives considered
- **More collections in the `sanctions` tables:** nothing in the leaks is a target, and there is no place for links there.
- **Citing the publisher's whole file as evidence:** 1.9 GB for each case, for one record.
- **Copying all links of a record:** the largest agent has 36,367. What is left out is counted in the answer, and its clients can be added one by one from their side.
- **Statements that cite a URL only:** the publisher replaces the file each month.

## Consequences
- The Offshore Leaks take 2.2 GB in Postgres. A load takes two minutes on four cores, most of it in the database, and a new edition writes only what changed.
- One entity takes 4 ms (median) to 0.2 s, a case of 300 about 3 s.
- Another dataset of FollowTheMoney lines is one more entry in `HEIMDALL_REFERENCE__DATASETS`.
- A common name matches many records. The screens say what speaks for a match, and the operator decides.
