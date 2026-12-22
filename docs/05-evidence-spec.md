# 05 — Evidence & Chain of Custody

Version 0.1 · 2026-10-03. Requirements: EVD-001…008, CORE-006. Decision: [ADR-0009](adr/0009-content-addressed-evidence-store.md).

The goal is that any finding in Heimdall can be traced back to an exact, unaltered artifact, the time it was captured, where it came from, and the tool that captured it. Then the operator (or anyone they share it with later) can re-check it.

## 1. What counts as evidence

| Origin | Examples | Stored |
|--------|----------|--------|
| `upload` | Operator-supplied image/video/document | Original bytes, untouched |
| `download` | Video via yt-dlp, image fetched from a result | Original bytes plus the downloader's metadata JSON (as a separate item): yt-dlp's info JSON with its `cookies` fields removed (§2.7), or for a direct link a request descriptor like `api`'s |
| `capture` | Page screenshot, rendered HTML, WARC, results-page screenshot of a search engine, a street-view look (`geo_streetview`: one JPEG per view; `source_url` is the viewer address and `transform` records `source`, `pano_id`, `capture_date`, `contributed`, the `requested` and `actual` position, heading and pitch, `offset_m` and the browser version) | Each format is its own item |
| `api` | Raw JSON/XML response that a result came from | Raw body plus a request descriptor (URL, method, timestamp, status; **no secrets**) |
| `derived` | Keyframes, crops (`media_crop`: lossless PNG, `transform.box` in the source's displayed pixels), thumbnails, OCR text, transcripts (`media_transcribe`: WebVTT, `transform` names the model and its SHA-256), forensic overlays (`media_forensics`: PNG as displayed, `transform` names the check, its parameters and the reduction), saved map tracks | Bytes plus `derived_from` and `transform` (tool, version, parameters) |

## 2. Capture rules

1. **Hash at capture.** Compute SHA-256 over the exact bytes *before* writing them to storage. Write to a temporary file, fsync, check the hash, then atomically rename to `sha256/<aa>/<bb>/<hash>`. If the target already exists, compare hashes and skip the write (dedup). The `evidence.item` row follows the same rule per case: when two captures save the same bytes at the same moment, the first to commit makes the row and the audit record, and the other returns that item.
2. **Never alter originals.** Transformations (resize, transcode, crop, strip metadata) always make a new derived item.
3. **Record the context** (EVD-002) in `evidence.item`: `captured_at` (UTC, from the worker clock, which is NTP-synced), `source_url`, `origin`, `adapter`, `adapter_version`, `run_id`, `case_id`, `mime` (sniffed with libmagic, not from the extension), `size`.
4. **Write the audit record in the same transaction** as the `evidence.item` row (`action = "evidence.capture"`).
5. **Web page capture bundle (EVD-003).** Every page capture produces at least:
   - `screenshot.png` (full page)
   - `page.html` (DOM after rendering)
   - `capture.warc.gz` (using Playwright's request interception, or MHTML through CDP `Page.captureSnapshot` as a fallback)
   - `headers.json` (final URL, redirect chain, response headers, TLS certificate summary)
   - `capture.json` manifest listing the above hashes, browser version, viewport, egress route label (not the IP), and timestamps. The manifest is itself an evidence item, and its hash identifies the bundle.

   `capture_page` builds it ([ADR-0017](adr/0017-page-capture-warc-from-browser-responses.md)). The WARC (1.1, gzipped per record, `warcio`) holds a request and a response record for every http(s) response the page received during the load, the scroll pass for lazy content and the settle wait, with the browser cache off so nothing is missing. Bodies are stored as the browser decoded them, so `Content-Encoding`/`Transfer-Encoding` are dropped and `Content-Length` matches the stored body; `headers.json` keeps the final document's headers as received. Request records never carry `Cookie` or `Authorization` (the research profile's session, §2.7). Bodies beyond `warc_max_mb` (default 200) are left out and counted in the manifest's `warc` section, with the hosts seen. If writing the WARC fails, `capture.mhtml` (CDP `Page.captureSnapshot`) takes its place and the manifest says `archive_format: "mhtml"`.
6. **Third-party archiving (EVD-004),** optional per capture:
   - Internet Archive Save Page Now: submit; record the returned snapshot URL and timestamp.
   - archive.today: submit through the browser worker (it has no stable API); record the resulting URL.
   - Store the results in `item.archive_urls` of the bundle manifest (`ctx.record_archive`, audited as `evidence.archive`). A failure here never fails the capture; it is reported as an `ArchiveSubmission` result with its error.
   - Note: archive submissions tell those services, and anyone watching them, that the page is of interest. They're **off by default** and get a per-case toggle, `core.case.noisy_actions` ([06-security-opsec.md](06-security-opsec.md) §4).
7. **Tool metadata is not an original.** A downloader's metadata JSON (e.g. yt-dlp's info JSON) is the tool's own output, so it's stored after removing session material (`cookies`), never with it. The media bytes it describes are stored untouched.
8. **Large files never pass through memory.** Adapters write big downloads into `ctx.scratch_dir` (on the evidence filesystem) and capture the `Path`; the store hard-links it into place and hashes it in chunks.
9. **Geolocation verification bundle (GEO-012).** Confirming a location ([13 §7.1](13-geolocation.md#71-the-verification-bundle)) captures, each as its own item:

   | Role | Item | Left out when |
   |------|------|---------------|
   | `subject_crop` | The marked region of the subject, a PNG with its pixels unchanged (`op: "crop"`) | No region was marked, or the subject is a video or can't be decoded |
   | `reference` | What the operator compared it with: evidence the case already has, not a copy | None was picked |
   | `side_by_side` | Both regions next to each other in one PNG, each scaled to fit 1600×1200, at most four times enlarged (`op: "side_by_side"`) | There is no reference, or one of the two isn't a picture |
   | `trail` | `trail.json`: the investigation with its clues, candidates and every step up to the confirmation (`op: "geolocation_trail"`) | Never |

   The manifest `verification.json` names them, is itself an evidence item, and its hash identifies the bundle:

   ```
   {type: "geolocation_verification", version: 2, created_at, case_id, investigation_id, candidate_id,
    location: {latitude, longitude, accuracy_m, label}, note,
    marks: [{clue_id, type, summary, origin, side: "supports" | "contradicts",
             verdict: "same" | "different" | "cant_tell", marked_at,
             subject: {sha256, region}, reference: {sha256, name, region} | null}],
    challenge: the newest challenge of this candidate that got an answer (13 §4), or null,
    subject: {sha256, name, mime, size, origin, source_url, captured_at, adapter, adapter_version, derived_from, transform},
    parts: [{role, sha256, mime, size, …}],     # crop: box in pixels; reference: as subject; side_by_side: left, right
    left_out: [{role, why}]}
   ```

   `marks` is what the operator said about each clue the place is judged on, in the investigation's order (UI-008, 13 §11.3). The subject's `sha256` is the frame for a clue read from one. A `region` is `[x0, y0, x1, y1]` as shares of the picture, or null when none was drawn (the pixel boxes of `parts` are what was cut). A clue can have been compared with another picture than the bundle's `reference`; `reference` is null when it was judged without one. The list is empty for a place without clues.

   Version 1 (before V4b) is the same without `marks`: the operator's marks, if any, are in its `note`. A reader takes both versions.

   The new items have `origin = "derived"`, `derived_from` the subject and `transform.tool = "heimdall-geoint"`. They are captured in the transaction that confirms the candidate, so a confirmed location never cites half a bundle. The sweep of §6 stamps page captures only; `timestamp::stamp_item` can stamp a manifest.

## 3. Audit log (CORE-006)

- Table `core.audit_log` is **append-only**. The DB role used by the app has `INSERT, SELECT` on it but no `UPDATE`/`DELETE`, and a trigger rejects modifications.
- **Hash chain:** `row_hash = SHA-256(prev_hash || canonical_json(row without row_hash))`. A verification job walks the chain (weekly and on demand) and alerts on any break.
- Logged actions (minimum): case create/update/archive/delete, job create/cancel, adapter run start/end (with versions and config hash), evidence capture/delete, entity merge/split, statement create/retract, AI proposal accept/reject, settings changes, login success/failure, export (`graph.export` with the counts and the SHA-256 of what left), entity stream import (`graph.import`, on the file).

## 4. Integrity verification (EVD-005)

- A weekly cron job re-hashes every blob and records it in `evidence.integrity_check`. Any mismatch or missing file raises a critical alert.
- An on-demand "verify" button runs the same check for one item or a whole case.
- After restoring a backup, the runbook requires a full integrity pass ([10-runbook.md](10-runbook.md)).

## 5. Deletion (EVD-007)

Only the operator can delete evidence, from the UI, with a reason. The blob is removed only if no other case references it. The `evidence.item` row is kept with `deleted_at` and `tombstone_reason`, so the hash stays on record, and the action is audited. An agent session of the case that was shown the picture is emptied and ended in the same transaction ([ADR-0049](adr/0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md)).

## 6. Trusted timestamps (EVD-006, could-have)

Optionally, each capture manifest's SHA-256 is sent to an RFC 3161 time-stamp authority, and the `.tsr` reply is stored as evidence derived from the manifest. This shows that the manifest, and through its hashes the whole bundle, existed at that time, independently of the host clock.

Built in `heimdall-evidence` (`timestamp`, card X.3):

- **Configuration.** `HEIMDALL_TIMESTAMP__URL` turns it on. `HEIMDALL_TIMESTAMP__CA_FILE` (PEM), the authority's root certificate, is required with it: a token that doesn't lead to that root isn't stored. `HEIMDALL_TIMESTAMP__ROUTE` (default `vpn`) is the egress route, and nothing is sent while it is down. `HEIMDALL_TIMESTAMP__INTERVAL_S` (default 15) is the pause between queries.
- **When.** The default worker looks every minute for `capture_page` manifests (`capture.json`) without a token and stamps up to three, oldest first. After a failure it stops, logs `cron.failed`, and tries again the next minute. Manifests captured before the authority was configured are stamped too; their token shows the later time. `timestamp::stamp_item` stamps any live item, for other callers such as the case export (W1.1).
- **What is sent.** The SHA-256, a random nonce, and a request for the signer's certificates. No URL, name or content.
- **Checks before storing.** Granted; the token is for this hash and this nonce; the signature is valid and names the signer's certificate; that certificate is for time stamping only and leads to the configured root at the token's time. RSA (PKCS#1) and ECDSA with SHA-256, SHA-384 or SHA-512; replies must be DER. Revocation isn't checked.
- **What is stored.** The reply byte for byte, `origin = derived`, `derived_from` the manifest, `source_url` the authority, named `<item>.tsr`, audited as `evidence.capture` by `system`. `transform` holds `tool: "rfc3161"`, `hash`, `timestamp` (the token's time), `accuracy_us`, `policy`, `serial`, `nonce`, `signer_sha256`, `root_sha256`, `root_pem` and `egress_route`. A token the operator deletes isn't asked for again.

**Checking a token offline.** The `.tsr` holds the signer's certificates, and `transform.root_pem` the root, so a stored token needs nothing else. In Rust: `timestamp::token::check(reply, sha256, None, roots)`. With OpenSSL:

```bash
openssl ts -verify -digest <sha256 of the stamped item> -in <token>.tsr -CAfile root.pem -attime <the token's time, Unix seconds>
```

`-attime` keeps the check working after the authority's certificates expire. Compare the root with the one the authority publishes: a root taken from the export only shows that the export agrees with itself.

## 7. Export (CORE-011)

A case export ZIP contains:
```
report.html                 # human-readable report
manifest.json               # every included evidence item: sha256, size, mime, captured_at, source_url, adapter@version
manifest.sha256             # sha256sum-compatible list of all files in the ZIP
evidence/<sha256>.<ext>     # blobs
graph.ftm.jsonl             # FtM entity stream of included entities (GRAPH-008, 03 §5.1: `heimdall_graph::stream::export`)
audit.jsonl                 # audit log rows for the case, with the hash chain
```
A `verify` script (`scripts/verify_export.py`, standard library only) checks the hashes and the audit chain of an export offline. For trusted timestamps (§6) an export carries, per token, the `.tsr` blob and in `manifest.json` its `derived_from` and `transform`. The standard library can't check RSA or ECDSA signatures, so the script runs the `openssl ts -verify` command of §6 when `openssl` is installed, and otherwise reports the tokens as not checked.
