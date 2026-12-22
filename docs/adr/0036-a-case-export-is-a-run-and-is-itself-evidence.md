# 0036 — A case export is a run of the platform and is itself evidence

- **Status:** Accepted (card W1.1, 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** CORE-011, EVD-001, EVD-005, EVD-006, CORE-006, GEO-012

## Context
CORE-011 asks for a report of a case that anyone can read, and a ZIP with the evidence and its hashes that anyone can check. The reader has neither Heimdall nor a reason to trust the operator's word. The operator, on the other side, has to be able to send part of a case without giving away the rest: a name in a hidden field or a line of the audit log is as much a leak as a paragraph of the report.

Making an export takes minutes for a case with videos, reads the database, the evidence and the graph, and may ask a time-stamp authority. The platform already has a place for work like that: a job, with progress, cancellation and an audit trail.

## Decision
- **An export is a run of a tool the platform itself provides.** `case_export` lives in `heimdall-report`, next to the routes that start it, and the default worker adds it to the adapters of the catalogue. It is not in the catalogue: it asks no outside source, it needs the database, and `POST /jobs` can't start it. It runs once and isn't retried by itself.
- **Its files are evidence.** The report and the ZIP are captured like any file, so they are hashed, can't be changed, can be time stamped, and are deleted only by the operator. An export never contains an earlier export.
- **The report is one HTML file that runs nothing and loads nothing.** Styles, pictures and the drawing of the graph are inside it, and its own content policy forbids everything else. Text from the case is always text. PDF is the browser's print of that page.
- **What isn't chosen isn't there.** The choice is resolved once, on one snapshot of the database, and the report, the manifest, the entity stream and the audit rows are all made from the result. Links to an entity that wasn't chosen are counted, not shown. Audit rows about anything that wasn't chosen stay out and are counted.
- **What belongs together comes together.** Relationships between chosen entities, the photo a confirmed location is about, and the verification bundle behind it come along without being asked for. Evidence that is cited but not in the ZIP is listed by its hash, with the reason.
- **Every file is hashed again as it is copied.** One that is missing or no longer has its hash stops the export before anything is kept.
- **Checking needs one script and no trust in the ZIP.** `scripts/verify_export.py` uses only Python's standard library, and `openssl` for time stamps when it is there. The ZIP doesn't carry the script: a forged export would carry a forged one.
- **The audit rows travel as the text that was hashed**, so that each hash can be computed again without knowing how Heimdall writes a row.
- **Time stamps never stop an export.** Bundles without one are stamped first, so that the tokens go into the ZIP. The ZIP is stamped last; its token can't be inside, so it is a third file beside it. Without an authority, or when it fails, the export is complete and says so.

## Alternatives considered
- **A PDF made on the server.** It needs a browser in the default worker or a layout library, for a file that any browser makes from the HTML.
- **Making the export inside the API request.** A case with videos takes longer than a request should, and the API would do the work of a worker.
- **An adapter crate like the others.** An adapter gets no database (04 §3), and the catalogue would have to depend on the case, graph and evidence crates.
- **The whole audit log, always.** It would name what the operator left out.
- **A signature with a key of the deployment.** It proves only that the same key signed two exports. A time stamp from an outside authority proves more and needs no key management.
- **Compressing the ZIP.** Photos and videos hardly shrink, and a stored file can be taken out of a damaged ZIP.

## Consequences
- The ZIP doubles the space of the evidence it holds. Deleting an export from the evidence gives the space back.
- Part of an audit log can't show that no row is missing between two of its rows. `manifest.json` states the state of the whole chain when the export was made and how many rows were left out.
- An export that was made up from nothing agrees with itself. Only the time stamp, checked against the authority's published root, ties it to a date.
- W1.2 added the drafted narrative as a section of its own next to `opening`, because the report has to say which words a model drafted. It is a second run of the same kind (`report_narrative`), reads the same resolved choice as the export, and an export takes only a draft made from no more than it holds (05 §7).
- `manifest.json` has a `version`. A change that the script has to know about raises it.
