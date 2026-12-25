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
| `derived` | Keyframes, crops (`media_crop`: lossless PNG, `transform.box` in the source's displayed pixels), thumbnails, OCR text, transcripts (`media_transcribe`: WebVTT, `transform` names the model and its SHA-256, and where a downloaded one came from), forensic overlays (`media_forensics`: PNG as displayed, `transform` names the check, its parameters and the reduction), frames and the sound of a stretch of video (`media_watch`: a JPEG sheet, PNG spectrogram or WAV recording, `transform` holds the stretch and each frame's time; a single frame is a keyframe with the reason `chosen`), saved map tracks | Bytes plus `derived_from` and `transform` (tool, version, parameters) |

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
- **Hash chain:** `row_hash = SHA-256(prev_hash || canonical_json(row without row_hash))`. A verification job walks the chain (weekly and on demand) and raises a critical alert on any break.
- Logged actions (minimum): case create/update/archive/delete, job create/cancel, adapter run start/end (with versions and config hash), evidence capture/delete, entity merge/split, statement create/retract, AI proposal accept/reject, the operator's word on entities of different cases (`entity.same_as`, `entity.not_same_as`, `entity.same_as_withdraw`: a row in each case with the same `same_as_id`, which doesn't name the other case's entity), settings changes, login success/failure, export (`graph.export` with the counts and the SHA-256 of what left), import of a file's entities (`graph.import`, on the file, with its counts; one row for all its entities, and an `entity.merge` for each merge) and its undo (`graph.import_undo`, with an `entity.merge_undo` for each merge taken back), case export (`case.export`, on the ZIP, with the choice and the counts).

## 4. Integrity verification (EVD-005)

- A weekly cron job re-hashes every blob and records it in `evidence.integrity_check`. Any mismatch or missing file raises a critical alert (`heimdall_monitors::integrity`), which names the files and the cases that use them. `heimdall verify` and the Verify button raise the same alert. A later clean check doesn't take it back: the operator marks it as seen.
- An on-demand "verify" button runs the same check for one item or a whole case.
- After restoring a backup, the runbook requires a full integrity pass ([10-runbook.md](10-runbook.md)).

## 5. Deletion (EVD-007)

Only the operator can delete evidence, from the UI, with a reason. The blob is removed only if no other case references it, and its small picture (§8) with it. The `evidence.item` row is kept with `deleted_at` and `tombstone_reason`, so the hash stays on record, and the action is audited. An agent session of the case that was shown the picture is emptied and ended in the same transaction ([ADR-0049](adr/0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md)).

## 6. Trusted timestamps (EVD-006, could-have)

Optionally, each capture manifest's SHA-256 is sent to an RFC 3161 time-stamp authority, and the `.tsr` reply is stored as evidence derived from the manifest. This shows that the manifest, and through its hashes the whole bundle, existed at that time, independently of the host clock.

Built in `heimdall-evidence` (`timestamp`, card X.3):

- **Configuration.** `HEIMDALL_TIMESTAMP__URL` turns it on. `HEIMDALL_TIMESTAMP__CA_FILE` (PEM), the authority's root certificate, is required with it: a token that doesn't lead to that root isn't stored. `HEIMDALL_TIMESTAMP__ROUTE` (default `vpn`) is the egress route, and nothing is sent while it is down. `HEIMDALL_TIMESTAMP__INTERVAL_S` (default 15) is the pause between queries.
- **When.** The default worker looks every minute for `capture_page` and `capture_onion` manifests (`capture.json`) without a token and stamps up to three, oldest first. After a failure it stops, logs `cron.failed`, and tries again the next minute. Manifests captured before the authority was configured are stamped too; their token shows the later time. `timestamp::stamp_item` stamps any live item: a case export (§7) uses it for the verification bundles it holds and for its own ZIP.
- **What is sent.** The SHA-256, a random nonce, and a request for the signer's certificates. No URL, name or content.
- **Checks before storing.** Granted; the token is for this hash and this nonce; the signature is valid and names the signer's certificate; that certificate is for time stamping only and leads to the configured root at the token's time. RSA (PKCS#1) and ECDSA with SHA-256, SHA-384 or SHA-512; replies must be DER. Revocation isn't checked.
- **What is stored.** The reply byte for byte, `origin = derived`, `derived_from` the manifest, `source_url` the authority, named `<item>.tsr`, audited as `evidence.capture` by `system`. `transform` holds `tool: "rfc3161"`, `hash`, `timestamp` (the token's time), `accuracy_us`, `policy`, `serial`, `nonce`, `signer_sha256`, `root_sha256`, `root_pem` and `egress_route`. A token the operator deletes isn't asked for again.

**Checking a token offline.** The `.tsr` holds the signer's certificates, and `transform.root_pem` the root, so a stored token needs nothing else. In Rust: `timestamp::token::check(reply, sha256, None, roots)`. With OpenSSL:

```bash
openssl ts -verify -digest <sha256 of the stamped item> -in <token>.tsr -CAfile root.pem -attime <the token's time, Unix seconds>
```

`-attime` keeps the check working after the authority's certificates expire. Compare the root with the one the authority publishes: a root taken from the export only shows that the export agrees with itself.

## 7. Export (CORE-011)

An export is made by a job (`case_export`, card W1.1, crate `heimdall-report`, [ADR-0036](adr/0036-a-case-export-is-a-run-and-is-itself-evidence.md)) and gives two evidence items: the report, one HTML file, and the ZIP derived from it. The ZIP holds:
```
report.html                 # the report; opens anywhere, loads nothing, prints to PDF
manifest.json               # what was chosen, and every evidence item with its provenance
manifest.sha256             # sha256sum-compatible list of all other files in the ZIP
evidence/<sha256>.<ext>     # the files as they were captured
graph.ftm.jsonl             # FtM entity stream of the entities (GRAPH-008, 03 §5.1)
audit.jsonl                 # audit log rows, one {"id", "row_hash", "row"} per line
```

**What goes in.** The operator picks entities (all, or some), evidence (what the entities cite, all, or some) and notes (all, or some).

- An entity that was merged stands for the one it was merged into. Only live statements count: nothing retracted, and no AI proposal that wasn't accepted. A value an AI proposed and the operator accepted says so, with the model.
- Relationships between two included entities come along. A link to an entity that isn't included is only counted.
- A confirmed location (`HdGeolocation`) brings its media's entity, its verification bundle (§2 rule 9: the manifest, every part and every picture a mark names) and the media, whatever evidence was picked. The report lists the marks: each clue as same, different or can't tell, and the picture it was compared with.
- Included evidence brings what it was derived from when "cited" is picked, and its time-stamp tokens always.
- Cited evidence that isn't in the ZIP is in `left_out` with its hash and the reason: not chosen, or deleted from the case.
- With only some entities, a note about another entity stays out. The case description isn't put in the report; with everything picked, audit rows may quote it.
- Files of an earlier export never are.
- Audit rows: all of the case's when everything was picked; otherwise only those about an included entity, file, note or investigation, and of these none that names an entity, file or note outside the export. Rows about the case itself (tags, earlier titles) stay out too. The rest is counted in `audit.withheld`.

**The narrative (AI-003, card W1.2).** The operator can have an AI model draft an account of the case for the report. It is a job of its own (`report_narrative`, on the AI worker) under the case's AI policy and the spending caps, and it changes nothing in the case.

- The model reads what the report would hold with the same choice, and nothing else: the entities' statements, the notes, the confirmed locations with their trail (the operator's reason and marks, the challenge, the accepted clues, the places ruled out) and the list of files.
- Each sentence cites what it rests on. One that cites nothing the model was given is dropped and counted.
- A draft is never put in by itself. The operator takes it over, edits the text and sends it with the export. A number in brackets (`[3]`) in the text is a source of that draft; the report numbers them anew and links each to the place in the report.
- The export refuses a narrative drafted from more than it holds (422), and a text that cites something that isn't in the export any more fails the run with the source's name. So a narrative can't bring in what was left out by citing it; what the operator writes themselves is theirs, as in `opening`.
- The report says that an AI model drafted the text, which one, with which prompt, and whether the operator edited it. The manifest and the audit entry say the same.

**`manifest.json`** has `type: "case_export"`, `version` (1), `generator`, `created_at`, `title`, `case`, `selection` (`all`, `cited`, `chosen` or `none` for each kind), `report` (hash and size), `evidence` (per item `file`, `sha256`, `size`, `mime`, `name`, `captured_at`, `origin`, `source_url`, `adapter`, `adapter_version`, `run_id`, `derived_from`, `transform`, `archive_urls`), `bundles` (per location the manifest, the subject and the parts by role), `graph`, `audit` (rows, withheld, whether the whole chain held when the export was made, and its newest row), `left_out`, and since W1.2 `narrative` (`null`, or `drafted_by` with provider, model and prompt, `run_id` and `edited`).

**Integrity.** Each file is hashed as it is copied. A file that is missing or changed fails the run, and nothing is captured.

**Time stamps (§6).** With an authority configured, included bundles without a token are stamped first and their tokens go into the ZIP. The ZIP is stamped last: its token is evidence beside it (`<name>.zip.tsr`), offered as a download of its own. A failure is reported with the export and doesn't stop it.

### 7.1 Export of a dossier (CORE-017)

A dossier ([ADR-0061](adr/0061-a-dossier-holds-questions-and-its-export-the-answers.md)) goes out through the same job, with the same files. The job takes the document as it was when the export was asked for, and what its blocks show when the job reads the case. In place of a choice:

- **Entities:** those a block shows. In `graph.ftm.jsonl` an entity has all its values only when a block shows it whole; otherwise it has the properties shown and the value its name comes from, without the ids merged into it. An entity that a shown value only names is in the report by name and nowhere else.
- **Evidence:** with `shown`, the files of evidence blocks and the bundles of confirmed locations shown whole; with `cited`, also what the shown values and time claims rest on, the media of timelines, and what those were made from. The rest of what is cited is in `left_out`.
- **No notes, and no picture of the graph.** Audit rows only about the files that go along, and none that names an entity or note no block shows: what was done to an entity says more of it than its block does.
- A block that can't be shown (its file was deleted, its saved set is gone, its search took too long) refuses the export.
- **A chain of links** is searched in this case only, when the job reads it. Of each relationship on it the ends and what the report says of it go along, of each thing the values that link it to its neighbours and the one its name comes from. No other value of theirs does.
- A map block becomes a drawing: numbered places on outlines of land and borders, with a scale, and a list under it.

`selection` is `{"entities": "shown", "evidence": "shown" or "cited", "notes": "none"}`, and `manifest.json` has a further field `dossier`: its `id`, its `revision`, and for each block `id`, `kind` and the `entities` or `evidence` it shows. The version stays 1: the script checks such a ZIP as any other.

### 7.2 Checking an export offline


```bash
python3 scripts/verify_export.py export.zip                                              # also takes an unpacked folder
python3 scripts/verify_export.py export.zip --stamp export.zip.tsr --root authority.pem  # and the ZIP's own token
```

The script uses only Python's standard library (3.9 or newer) and is not in the ZIP: get it from the repository. It checks that `manifest.sha256` lists exactly the files there with their hashes, that evidence has the hash in its name and in `manifest.json`, that the report and every bundle part are the ones the manifests name, and that every audit row gives its hash and follows the row before it where that one is included. Tokens are checked with the `openssl ts -verify` command of §6 when `openssl` is installed, and otherwise reported as not checked. It exits with 0 when nothing is wrong, 1 when something is, and 2 when the file isn't an export.

## 8. Looking through evidence (UI-010)

**Groups.** A group is one thing that came in, with everything made from it. It is worked out on each read (`heimdall_evidence::browse`); nothing is stored.

- An item with `derived_from` belongs to the group of the item it was made from, over any number of steps.
- Items that weren't derived and that one run fetched from one address (`run_id` and `source_url`) came in together: a page capture's five files, a video and its info JSON. The posts of a followed channel have an address each, so each is a group.
- Everything else, such as an upload, is a group of its own.
- A group stands where its first item came in, so a crop made today doesn't move an old upload. It keeps its place, its id and its name when that item is deleted, and says so once nothing that came in is left.
- The same bytes are one item per case (§2 rule 1): a file that a second capture of a page found unchanged stays with the first. The manifest of the second still names it.

**Small pictures.** `heimdall_evidence::thumbnail` makes one when it is first asked for and keeps it in `cache/thumbnails/` beside the blobs ([ADR-0072](adr/0072-small-pictures-are-kept-outside-the-evidence.md)). It is not evidence: no row, no hash, not in the backup or an export. It is upright and carries no metadata. A video is shown by the largest of its keyframes. An image that couldn't be decoded at capture has none.
