# 05 — Evidence & Chain of Custody

Version 0.1 · 2026-10-03. Requirements: EVD-001…008, CORE-006. Decision: [ADR-0009](adr/0009-content-addressed-evidence-store.md).

The goal is that any finding in Heimdall can be traced back to an exact, unaltered artifact, the time it was captured, where it came from, and the tool that captured it. Then the operator (or anyone they share it with later) can re-check it.

## 1. What counts as evidence

| Origin | Examples | Stored |
|--------|----------|--------|
| `upload` | Operator-supplied image/video/document | Original bytes, untouched |
| `download` | Video via yt-dlp, image fetched from a result | Original bytes plus the downloader's metadata JSON (as a separate item): yt-dlp's info JSON with its `cookies` fields removed (§2.7), or for a direct link a request descriptor like `api`'s |
| `capture` | Page screenshot, rendered HTML, WARC, results-page screenshot of a search engine | Each format is its own item |
| `api` | Raw JSON/XML response that a result came from | Raw body plus a request descriptor (URL, method, timestamp, status; **no secrets**) |
| `derived` | Keyframes, crops, thumbnails, metadata reports, OCR text, transcripts, forensic overlays, saved map tracks | Bytes plus `derived_from` and `transform` (`op`, tool, version, parameters). A metadata report is one JSON item: ExifTool's tags, ffprobe's output for video/audio, and the highlighted summary, without the tools' file-system fields (they describe our blob store, ADR-0016). `GET /api/cases/{id}/evidence?derived_from=` lists what was made from an item |

## 2. Capture rules

1. **Hash at capture.** Compute SHA-256 over the exact bytes *before* writing them to storage. Write to a temporary file, fsync, check the hash, then atomically rename to `sha256/<aa>/<bb>/<hash>`. If the target already exists, compare hashes and skip the write (dedup).
2. **Never alter originals.** Transformations (resize, transcode, crop, strip metadata) always make a new derived item.
3. **Record the context** (EVD-002) in `evidence.item`: `captured_at` (UTC, from the worker clock, which is NTP-synced), `source_url`, `origin`, `adapter`, `adapter_version`, `run_id`, `case_id`, `mime` (sniffed with libmagic, not from the extension), `size`.
4. **Write the audit record in the same transaction** as the `evidence.item` row (`action = "evidence.capture"`).
5. **Web page capture bundle (EVD-003).** Every page capture produces at least:
   - `screenshot.png` (full page)
   - `page.html` (DOM after rendering)
   - `capture.warc.gz` (using Playwright's request interception, or MHTML through CDP `Page.captureSnapshot` as a fallback)
   - `headers.json` (final URL, redirect chain, response headers, TLS certificate summary)
   - `capture.json` manifest listing the above hashes, browser version, viewport, egress route label (not the IP), and timestamps. The manifest is itself an evidence item, and its hash identifies the bundle.
6. **Third-party archiving (EVD-004),** optional per capture:
   - Internet Archive Save Page Now: submit; record the returned snapshot URL and timestamp.
   - archive.today: submit through the browser worker (it has no stable API); record the resulting URL.
   - Store the results in `item.archive_urls`. A failure here never fails the capture.
   - Note: archive submissions tell those services, and anyone watching them, that the page is of interest. They're **off by default** and get a per-case toggle ([06-security-opsec.md](06-security-opsec.md)).
7. **Tool metadata is not an original.** A downloader's metadata JSON (e.g. yt-dlp's info JSON) is the tool's own output, so it's stored after removing session material (`cookies`), never with it. The media bytes it describes are stored untouched.
8. **Large files never pass through memory.** Adapters write big downloads into `ctx.scratch_dir` (on the evidence filesystem) and capture the `Path`; the store hard-links it into place and hashes it in chunks.

## 3. Audit log (CORE-006)

- Table `core.audit_log` is **append-only**. The DB role used by the app has `INSERT, SELECT` on it but no `UPDATE`/`DELETE`, and a trigger rejects modifications.
- **Hash chain:** `row_hash = SHA-256(prev_hash || canonical_json(row without row_hash))`. A verification job walks the chain (weekly and on demand) and alerts on any break.
- Logged actions (minimum): case create/update/archive/delete, job create/cancel, adapter run start/end (with versions and config hash), evidence capture/delete, entity merge/split, statement create/retract, AI proposal accept/reject, settings changes, login success/failure, export.

## 4. Integrity verification (EVD-005)

- A weekly cron job re-hashes every blob and records it in `evidence.integrity_check`. Any mismatch or missing file raises a critical alert.
- An on-demand "verify" button runs the same check for one item or a whole case.
- After restoring a backup, the runbook requires a full integrity pass ([10-runbook.md](10-runbook.md)).

## 5. Deletion (EVD-007)

Only the operator can delete evidence, from the UI, with a reason. The blob is removed only if no other case references it. The `evidence.item` row is kept with `deleted_at` and `tombstone_reason`, so the hash stays on record, and the action is audited.

## 6. Trusted timestamps (EVD-006, could-have)

Optionally send each bundle manifest hash to an RFC 3161 Time-Stamp Authority (configurable URL, e.g. FreeTSA), and store the `.tsr` response as a derived evidence item. This proves the manifest existed at that time, independently of the host clock.

## 7. Export (CORE-011)

A case export ZIP contains:
```
report.html                 # human-readable report
manifest.json               # every included evidence item: sha256, size, mime, captured_at, source_url, adapter@version
manifest.sha256             # sha256sum-compatible list of all files in the ZIP
evidence/<sha256>.<ext>     # blobs
graph.ftm.jsonl             # FtM entity stream of included entities (GRAPH-008)
audit.jsonl                 # audit log rows for the case, with the hash chain
```
A `verify` script (`scripts/verify_export.py`, standard library only) checks the hashes and the audit chain of an export offline.
