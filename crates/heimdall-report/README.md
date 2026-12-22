# heimdall-report

The case export (card W1.1, CORE-011): chosen entities, evidence, notes, the graph and confirmed locations as one self-contained HTML report, and a ZIP of the evidence that can be checked without Heimdall. New in Rust; the Python backend never had it. What goes in and what the ZIP holds is in [docs/05 §7](../../docs/05-evidence-spec.md#7-export-core-011), the reasons in [ADR-0036](../../docs/adr/0036-a-case-export-is-a-run-and-is-itself-evidence.md).

| Module | Holds |
|--------|-------|
| `input` | `ExportInput`: the choice, as the route takes it and the run stores it |
| `gather` | `check` (does the choice belong to the case?) and `gather`: resolves the choice in one snapshot into `Contents`. Everything after it reads only `Contents`, so nothing else of the case can get into an export |
| `layout` | The graph as an SVG drawing: a force layout with a fixed start, so the same case gives the same picture. At most 120 entities, the best connected |
| `html` | `render(heading, contents, pictures)`: the report. Every value goes through `esc` |
| `package` | The ZIP, `manifest.json`, `manifest.sha256` and `audit.jsonl`; hashes each file as it is copied |
| `run` | `ExportCase`, the `case_export` tool: time stamps, previews, the two captures, the audit entry. `heimdall-worker` adds it to the default worker's registry |
| `routes` | `router()`: `POST /cases/{case_id}/export`, `GET /cases/{case_id}/exports`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

**For the drafted narrative (W1.2):** draft from `gather::Contents`, so that the draft can cite only what the report holds. The operator's own text is `ExportInput::opening`.

**When the ZIP changes** in a way the checker has to know, raise `package::MANIFEST_VERSION`, teach `scripts/verify_export.py` both versions, and update docs/05 §7.

## Tests

- Unit tests beside the code: the choice, the drawing, escaping.
- `tests/export.rs`: whole exports on the test Postgres and Redis, checked by `scripts/verify_export.py` (needs `python3`, and `openssl` for the time-stamp tests).
