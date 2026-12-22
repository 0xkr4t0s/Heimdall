# heimdall-report

The case export (card W1.1, CORE-011): chosen entities, evidence, notes, the graph and confirmed locations as one self-contained HTML report, and a ZIP of the evidence that can be checked without Heimdall. What goes in and what the ZIP holds is in [docs/05 §7](../../docs/05-evidence-spec.md#7-export-core-011), the reasons in [ADR-0036](../../docs/adr/0036-a-case-export-is-a-run-and-is-itself-evidence.md). Card W1.2 (AI-003) added the drafted narrative.

And dossiers (card Q9a, CORE-017): documents of a case made of text and live blocks, whose export goes the same way. [docs/05 §7.1](../../docs/05-evidence-spec.md#71-export-of-a-dossier-core-017), [ADR-0061](../../docs/adr/0061-a-dossier-holds-questions-and-its-export-the-answers.md).

| Module | Holds |
|--------|-------|
| `input` | `ExportInput`: the choice, as the route takes it and the run stores it |
| `gather` | `check` (does the choice belong to the case?) and `gather`: resolves the choice in one snapshot into `Contents`. Everything after it reads only `Contents`, so nothing else of the case can get into an export |
| `layout` | The graph as an SVG drawing: a force layout with a fixed start, so the same case gives the same picture. At most 120 entities, the best connected |
| `html` | `render(heading, contents, pictures)`: the report. Every value goes through `esc` |
| `package` | The ZIP, `manifest.json`, `manifest.sha256` and `audit.jsonl`; hashes each file as it is copied |
| `casefile` | `case_file(contents, trails, room)`: `Contents` as numbered lines for the model. `case_kit` numbers entities, facts and notes; `G` lines are the confirmed locations, `S` lines the files |
| `narrative` | What the model returns, `build` (keeps the sentences that cite a line, writes text with `[n]`), `check` and `tell` (read the operator's text back for an export) |
| `draft` | `DraftNarrative`, the `report_narrative` tool, on the AI worker; prompt `report_narrative` in `heimdall-ai` |
| `run` | `ExportCase`, the `case_export` tool: time stamps, previews, the two captures, the audit entry. `heimdall-worker` adds it to the default worker's registry |
| `routes` | `router()`: `POST /cases/{case_id}/export`, `GET /cases/{case_id}/exports`, `POST` and `GET /cases/{case_id}/export/narrative`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |
| `dossier::block` | `Block` and `Show`: what a block says it shows, read from a request or the database |
| `dossier::live` | `Reader`: what that is today (`Now`). The screen and the export are both made from it |
| `dossier::change` | `Fact`s of a block, and the differences between then and now |
| `dossier::store` | `core.dossier`: create, save with a revision, delete |
| `dossier::freeze` | `gather` for a dossier: `Contents` with no more than the blocks show |
| `dossier::map` | A map block as SVG |
| `dossier::routes` | `/cases/{case_id}/dossiers`, `/dossiers/{dossier_id}` |

**A new kind of block** (Q3a's chain of links) is a variant of `Show` with its fields and limits, one of `Now` with what it shows, and an arm each in `Reader::read`, `change::facts`, `freeze::Shown::block` (what of the case it gives away), `freeze::manifest`, `html::dossier` and the two unions in `data/openapi.json`. The compiler names all but the last.

**The narrative** is drafted from `gather::Contents`, so the model reads only what the report would hold. `check` compares the draft's choice with the export's (`ExportInput::covers`) and `tell` looks up every cited source in `Contents`. Keep both: without them a draft of the whole case could name in a partial export what was left out. The text the operator writes themselves is not checked.

**When the ZIP changes** in a way the checker has to know, raise `package::MANIFEST_VERSION`, teach `scripts/verify_export.py` both versions, and update docs/05 §7.

## Tests

- Unit tests beside the code: the choice, the drawing, escaping.
- `tests/export.rs`: whole exports and drafts (with `FakeProvider` as the model) on the test Postgres and Redis, checked by `scripts/verify_export.py` (needs `python3`, and `openssl` for the time-stamp tests). `tests/export/dossier.rs`: the same for dossiers, on the same case.
