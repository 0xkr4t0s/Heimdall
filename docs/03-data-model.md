# 03 — Data Model & Entity Schema

Version 0.1 · 2026-10-03. Related: [ADR-0005](adr/0005-followthemoney-entity-schema.md), [ADR-0004](adr/0004-postgres-as-system-of-record.md).

## 1. Principles

1. **FollowTheMoney (FtM) is the entity vocabulary.** It's the schema used by OpenAleph, Aleph and OpenSanctions, so Heimdall can exchange data with them (GRAPH-008) and reuse importers. The `followthemoney` project's schema YAML, vendored in `heimdall-ftm`, is the source of truth for schema names and properties. Where this doc names an FtM schema or property, **verify it against the vendored version** before relying on it.
2. **Statements, not rows.** An entity is the aggregate of *statements* (`entity_id`, `property`, `value`) that each carry provenance. Two adapters reporting different birth dates for a person keep both statements, and nothing is overwritten.
3. **Values are pivots.** Strongly typed property values (email, phone, domain, URL, IP, username) are first-class pivot points in the graph, even when they aren't separate entities.
4. **Case-scoped, cross-case aware.** Entities live in a case. Cross-case matches are found by fingerprint, not by sharing rows.

## 2. Entity schemata used

### 2.1 FtM core (followthemoney 4.11, names checked by `crates/heimdall-ftm/tests/graph_model.rs`)

| Domain | Schemata |
|--------|----------|
| Actors | `Person`, `Organization`, `Company`, `PublicBody`, `LegalEntity` |
| Online | `UserAccount` (platform account), `HyperText` (a captured web page; FtM's `Page` is a page of a multi-page document, not a web page), `Document`, `Image`, `Video`, `Audio` |
| Assets / transport | `Vessel`, `Airplane`, `Vehicle` |
| Places / events | `Address`, `Event` |
| Relationships (interval schemata) | `Ownership`, `Directorship`, `Membership`, `Employment`, `Family`, `Associate`, `UnknownLink`, `Identification`, `Sanction` |
| Misc | `Note`, `Mention` |

### 2.2 Heimdall extension schemata

Defined in `heimdall-ftm`'s `heimdall.yml` and loaded with FtM's own schemata into one model. They're namespaced with the `Hd` prefix to avoid clashing with future FtM names; loading fails if FtM ever defines an `Hd*` name. Properties a parent already defines (`Thing.name`, `Thing.createdAt`, `Thing.country`, `Thing.address`, `Event.location`) are inherited, never redefined, which is why the IP and onion address properties are `ipAddress` and `onionAddress`.

| Schema | Extends | Key properties | Strong identifier |
|--------|---------|----------------|-------------------|
| `HdDomain` | `Thing` | `name` (FQDN, lower-case, IDNA), `registrableDomain`, `registrar`, `createdAt`, `expiresAt`, `nameservers` | `name` |
| `HdIpAddress` | `Thing` | `ipAddress`, `version`, `asn`, `asnOrg`, `country`, `hostingProvider` | `ipAddress` |
| `HdCertificate` | `Thing` | `sha256`, `serial`, `issuer`, `subject`, `sans[]`, `notBefore`, `notAfter`, `ctLogIds[]` | `sha256` |
| `HdDnsRecord` | interval (`Interest`) | `domain` → HdDomain, `rrtype`, `value`, `firstSeen`, `lastSeen`, `source` | (domain, rrtype, value) |
| `HdBreach` | `Thing` | `name`, `breachDate`, `dataClasses[]`, `source` | (source, name) |
| `HdWebResult` | `Thing` | `url`, `canonicalUrl`, `title`, `domain`, `firstSeen`, `engines[]`, `thumbnailPhash` | `canonicalUrl` |
| `HdMediaFrame` | `Image` | `sourceMedia` → Video, `offsetMs`, `phash` | (sourceMedia, offsetMs) |
| `HdOnionService` | `Thing` | `onionAddress` (v3 onion), `title` | `onionAddress` |
| `HdAreaOfInterest` | `Thing` | `name`, `geometry` (GeoJSON) | ULID |
| `HdConflictEvent` | `Event` | `source` (gdelt/acled), `sourceEventId`, `eventType`, `fatalities`, `location`. `geo_gdelt` also gives `name`, `startDate`, `sourceUrl` (the article) and `summary`, and never `fatalities`, which GDELT doesn't have | (source, sourceEventId) |
| `HdGeolocation` | `Thing` | `name`, `subject` → the media entity (`Image`/`Video`/`HdMediaFrame`, any `Document`), `latitude`, `longitude`, `accuracyM`, `method` (`agent-assisted`, `manual`), `investigation` (ULID), `confirmedAt`, `timeRange` | (subject, investigation) |
| `HdAirplane` | `Airplane` | `icao24` (FtM's `icaoCode` is the type designator, e.g. A320), plus `Airplane`'s `registrationNumber`, `type` | `icao24` |

Relationship extensions (interval schemata extending `Interest`, each with an FtM `edge`): `HdResolvesTo` (`domain` HdDomain → `ipAddress` HdIpAddress; strong identifier (domain, ipAddress), so a repeated lookup adds statements to the same link), `HdUsesCertificate` (`domain` HdDomain → `certificate` HdCertificate; keyed by that pair, so re-runs don't duplicate it), `HdSameAvatar` (`subject` UserAccount ↔ `object` UserAccount, undirected, with `phashDistance`; strong identifier the pair, in either order; from INV-003, §5), `HdProfileLink` (`account` UserAccount → `page` HdWebResult, a link shown on a profile; strong identifier (account, page), so a re-run doesn't repeat it; from INV-001), `HdAppearsIn` (`subject` any `Thing` → `document` Image/Video/HyperText, i.e. "seen in this evidence", with an optional `offsetMs`).

If a needed concept is missing, add an `Hd*` schema to the YAML and to this table in the same PR.

## 3. Entity IDs and fingerprints

- **Entity ID:** `hd-` + SHA-1 of `(case_id, schema, strong identifier normalised)` for entities with a strong identifier, so the same thing emitted twice in a case gets the same ID. For entities without one, use a ULID-based ID (`hd-u-<ulid>`); one that came in with an entity stream gets `hd-i-` + a SHA-1 of its source and its id there (§5.1), so importing it again finds it; one an adapter emits with the source's own id of it (`EmitOptions::record`, e.g. an officer's id at Companies House) gets `hd-r-` + a SHA-1 of (case, schema, adapter, that id), so a repeated run finds it. Neither gives a fingerprint.
- **Fingerprint (cross-case):** SHA-1 of `(schema-family, strong identifier normalised)` without the case. It's stored on the entity and indexed, and used for GRAPH-006. It follows the entity's own live statements: an entity created from AI proposals gets it when one is accepted, and retracting or splitting off the strong identifier clears it (`graph.service.recompute_fingerprint`).
- `HdGeolocation.timeRange` (GEO-025) is when the media was made: an ISO 8601 interval in UTC, `2024-06-10T10:36:00Z/2024-06-20T10:47:00Z`, with `..` for an open start. It is one value and not two properties, so that the start of one run is never read with the end of another. The place's values are the operator's; `geo_chronolocate` adds this one with origin `adapter`, citing its report. A later run adds a statement and changes none, and the one last seen holds.
- The strong identifier per schema (the last column of §2.2, plus `HdProfileLink`, `HdSameAvatar`, `UserAccount`, `Vessel`, `LegalEntity`/`Company`/`Organization`/`PublicBody`, `HdResolvesTo` (domain, ipAddress) and `UnknownLink` with a `role` (subject, object, role case-folded)) is read by `heimdall-ftm`'s identity module, which computes both. A malformed strong identifier raises instead of falling back to a ULID. The schema family for the fingerprint is the schema itself, except that the four legal-entity schemata share `LegalEntity`. Identifiers that reference another entity (`HdDnsRecord`'s domain, `HdMediaFrame`'s video, `HdUsesCertificate`'s domain and certificate, both ends of `HdResolvesTo` and `UnknownLink`, `HdProfileLink`'s account and page, both accounts of `HdSameAvatar`, `HdGeolocation`'s subject) use that entity's case-scoped ID, so their fingerprints only match within a case.
- **Normalisation rules** live in `heimdall-ftm`'s normalize module and are tested (a rule returns an error on input that can't be that identifier):

| Type | Rule |
|------|------|
| email | lower-case, trim, Unicode NFC. Do **not** strip `+tags` or Gmail dots for the ID; store a `emailCanonical` variant for matching. |
| domain | lower-case, strip trailing dot, IDNA-encode. Registrable domain via the Public Suffix List (the `publicsuffixlist` package's bundled copy, private suffixes included) stored as `registrableDomain`. |
| URL | lower-case scheme and host; remove default ports, fragment and tracking params (`utm_*`, `fbclid`, `gclid`, `igshid`, `si`); sort query params; strip trailing slash except on the root. Result: `canonicalUrl`. |
| phone | E.164 via libphonenumber (`phonenumbers`); a number without `+` needs a region. Possible numbers are accepted, not only those valid in the current metadata. |
| username | as found (trimmed, leading `@` dropped), plus `usernameCanonical` = lower-case. Strong ID = (platform lower-cased, canonical). |
| IP | `ipaddress` compressed form; an IPv4-mapped IPv6 address becomes the IPv4 address. |
| vessel | IMO (7 digits, check digit verified) if known, otherwise MMSI (9 digits): `imo:…` / `mmsi:…`. |
| aircraft | ICAO 24-bit hex, lower-case. |
| company | LEI (ISO 17442 check digits verified) if known, otherwise (jurisdiction, registration number): `lei:…` / `gb:00445790`. |

## 4. Relational schema (PostgreSQL)

Tables are grouped by Postgres schema. Columns shown are essentials; migrations are authoritative once they exist.

**Migrations.** The Python backend kept the schema with Alembic (revisions `0001` to `0012`; the head is `0011`, which follows `0012`). The migration numbers up to `0012` in the sections below are those revisions. Since the switch the schema is kept with SQL files under `migrations/`, run by sqlx as the owner role ([ADR-0045](adr/0045-sqlx-one-baseline-migration-checked-queries-no-orm.md)):
- `migrations/0012_baseline.sql` is the whole schema as Alembic left it at its head, in one file with no data. A test builds a database from it and compares it, object by object, with a description of a database Alembic built ([08 §8](08-test-plan.md)), so the file is the readable, authoritative statement of every table below.
- Later changes are one file each, `NNNN_description.sql`, forward only, with the numbers reserved in [09](09-roadmap.md) (0013 to 0021). An applied file is never edited.
- sqlx records what ran in `public._sqlx_migrations`; the runtime role has no rights on it. A database the Python backend built still has `core.alembic_version`: `heimdall db adopt` checks that it is at Alembic's head, records the baseline as applied without running it, and runs the later files.
- The runtime role `heimdall_app` gets SELECT, INSERT, UPDATE and DELETE on every table of the nine schemas (`sanctions` came with `0014`, `monitors` with `0017`, `reference` with `0031`) and on tables added later (default privileges), except UPDATE, DELETE and TRUNCATE on `core.audit_log`, which a trigger also refuses for every role (05 §3).

### `core`
```
case(id ulid pk, title, description, tags text[], status, noisy_actions bool,
     llm_policy ['hosted'|'local_only'|'disabled'] default 'hosted', created_at, updated_at)   -- ADR-0010
note(id, case_id fk, entity_id null, body_md, created_at, updated_at, search_tsv tsvector generated)
dossier(id, case_id fk, title, revision, created_at, updated_at)                 -- Q9a
dossier_block(dossier_id fk, id, position, block jsonb, placed_at null, placed jsonb null)   -- Q9a
audit_log(id bigserial, ts, actor ['operator'|'system'|'adapter:<name>'], action, case_id, subject_type,
          subject_id, details jsonb, prev_hash, row_hash)   -- hash-chained, see 05
setting(key pk, value jsonb)                   -- e.g. adapter:<name> → {enabled, egress_route};
                                               --      canary:<name> → last canary outcome and failure streak (08 §5)
                                               --      secret:<name> → {sealed, key_id, hint, updated_at}: a key entered
                                               --        in Settings, AES-GCM under HEIMDALL_SECRETS_KEY (ADR-0028)
                                               --      ai.spend → {case_tokens, day_tokens, case_usd, day_usd, prices}:
                                               --        the AI spend caps and price table saved in Settings (AI-011)
ai_usage(id bigserial, ts, case_id fk null, job_id fk null, run_id fk null, question_id fk null, adapter, provider, model, prompt,
         hosted bool, images, image_tokens, input_tokens, output_tokens, cost_micros null, pending bool)
                                               -- the AI spend ledger (AI-011): one row per ctx.llm call
question(id ulid pk, root_id, parent_id fk null, changed_step null, text, everywhere bool, status, error_class null,
         error null, model null, opening jsonb null, answer jsonb null, copied, stop_asked, claimed_by null,
         seen_at null, attempts, created_at, started_at null, ended_at null)                -- Q8a
question_case(question_id fk, case_id fk, asked bool, shown bool, left_out null)             -- Q8a
question_step(question_id fk, seq, message, call_id, tool, input jsonb, by ['model'|'operator'],
              result jsonb null, error null, ran_at null)                                    -- Q8a
question_message(question_id fk, seq, message jsonb)                                         -- Q8a, never updated
question_evidence(question_id fk, case_id, sha256)                                           -- Q8a
operator(id, username unique, password_hash, totp_secret, totp_last_counter, created_at)   -- one row (NFR-002)
session(token_hash pk, operator_id fk, csrf_token, created_at, last_seen_at)               -- 06 §5
helper(id ulid pk, name, platform, version, helper_key, own_keys_sealed, paired_at, last_connected_at null)
                                               -- the paired local helper, one row at most (NFR-013, 06 §11):
                                               --   its public key, and Heimdall's key pair for it, sealed
                                               --   under HEIMDALL_SECRETS_KEY
```
`noisy_actions` (migration `0003`, M1.10) is the per-case switch for actions visible to third parties (06 §4), off by default.
`ai_usage` (migration `0011`, MG.13) is written by `ctx.llm` before each provider call with an estimate of the prompt (`pending`), and settled with the provider's own token counts after; the caps per case and per UTC day are sums over it, so they hold across worker restarts, and a call cut off by a dying worker stays counted at its estimate. `model` is the model that answered. `image_tokens` is our estimate of the pictures' share of `input_tokens` (the provider counts them together). `input_tokens` is in tokens at the plain input price: Claude's cache writes count twice, cache reads at the fraction the model bills them ([ADR-0010](adr/0010-llm-provider-abstraction.md)). `cost_micros` is US dollars × 10⁶ by the price table at the time of the call, null when the model had no price; local-model rows have `hosted` false and no cost. Its foreign keys are `SET NULL`: what was spent stays on record when a case or job is gone.

A case can be hard-deleted only while it has no jobs or evidence (the foreign keys `RESTRICT`); after that it's archived instead, because evidence stays on record (EVD-007).

- **Dossiers** (CORE-017, migration `0034`, [ADR-0061](adr/0061-a-dossier-holds-questions-and-its-export-the-answers.md)). `block` is a block as `heimdall-report` writes it: what it shows (an entity, a set, a file), never what that was. `placed` holds the facts it showed at `placed_at`, to tell what changed since; nothing else reads it. `revision` goes up with each save, and a save names the one it was made from. A case's dossiers go with it.
- **Questions** (AI-015, migration `0033`, [ADR-0059](adr/0059-a-question-is-a-line-of-stored-searches.md)). A question that ended never changes: a changed step or a further question makes a new one with a copy of the conversation before it. `question_case` says which cases it was `asked` of, of which something was `shown` to the model, and which policy kept one out (`left_out`). `question_step.input` is a request of the API. A tombstone delete of a file empties the questions that read it (`question_evidence`), and deleting a case deletes those that were shown something of it. `ai_usage.question_id` ties the cost to the question; `case_id` is empty for a question across cases.

### `jobs`
```
job(id ulid, case_id, recipe, input jsonb, status, cancel_requested bool, created_at, started_at, finished_at,
    investigation_id null,   -- → geoint.investigation, SET NULL; partial index where not null
    recipe_state jsonb null, -- a server-side recipe's chain
    max_cost_micros null)    -- the most its hosted AI calls may cost, set by a rule (CORE-016)
adapter_run(id ulid, job_id, adapter, adapter_version, tool_version, config_hash, input jsonb, queue,
            status, error_class, error_message, egress_route, started_at, finished_at, attempts)
run_event(id bigserial, job_id, run_id null, ts, type, payload jsonb)   -- SSE log; run_id null for job-level events
run_result(id ulid, run_id, kind, payload jsonb,                 -- normalised adapter results (e.g. RevImgHit)
           search_tsv tsvector generated)                       -- every string in payload; not for OcrText/Transcript
```

`job.investigation_id` (migration `0012`, MG.7a) is set on the jobs the geolocation agent runtime starts, one per agent round (recipe `geolocate_round`) and one per tool call (`geolocate_tool`); every other job has null ([13 §4.2](13-geolocation.md), [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)). Code that locks job and run rows takes them in the order job, run, then the audit log's lock, with `FOR NO KEY UPDATE`, so inserts that refer to a job (events, results) never wait for it.

`job.recipe_state` (migration `0016`, W2.4) is set on the job of a server-side recipe and null on every other one, also on the jobs the UI only tags with a recipe's name. It holds `{phase: running|waiting|done|cancelled|failed, input, steps: [{key, title, status, runs, notes, chosen, investigation_id}], question?}` and changes only under the job's row lock ([07 §3](07-api-spec.md#3-recipes), [ADR-0039](adr/0039-recipes-are-one-job-the-worker-moves-along.md)). A step's runs are rows of `adapter_run` like any others.

### `evidence`
```
item(sha256 pk-part, case_id pk-part, size, mime, original_name, captured_at, source_url, origin
     ['upload'|'capture'|'download'|'api'|'derived'], adapter, adapter_version, run_id,
     derived_from_sha256 null, transform jsonb null, phash bit(64) null, text_content text null,
     text_extracted tsvector generated,
     archive_urls jsonb, deleted_at null, tombstone_reason null)
integrity_check(id, sha256, checked_at, ok bool, observed_sha256, detail)
```
`phash` (migration `0002`, M1.2) is filled at capture for every decodable image by `heimdall.core.imaging.phash` (ADR-0015), so near-duplicate queries run in the database as `bit_count(a # b)`. `text_content` (migration `0005`, M2.9) is the item's text, taken at capture by `heimdall.evidence.text` for text evidence: plain text such as OCR output as it is, WebVTT transcripts without timings, HTML page captures as their visible text; `heimdall search reindex` fills it for evidence captured earlier. `text_extracted`, `core.note.search_tsv` and `jobs.run_result.search_tsv` are generated tsvector columns with GIN indexes for global search (CORE-007, [ADR-0019](adr/0019-global-search-with-postgres-fts.md)). `archive_urls` maps an archive service to its copy, `{"internet_archive": {"url", "archived_at", "submitted_at"}, "archive_today": {...}}`; page captures record it on the bundle manifest (05 §2.6). It is metadata: the blob never changes.
Run statuses: `queued`, `running`, `needs_human`, `succeeded`, `failed`, `cancelled`. Job statuses follow CORE-003/004.
The blob itself is in the BlobStore at `sha256/<aa>/<bb>/<hash>`. The same blob may be referenced by several cases, with one row per case.

### `graph`
```
entity(id pk, case_id, schema, base_schema, caption, fingerprint, merged_into null, created_at, updated_at,
       emptied bool default false)
statement(id bigserial, key, entity_id, case_id, prop, prop_type, value text, value_norm text null, lang null,
          origin ['adapter'|'operator'|'ai'], adapter null, run_id null, evidence_sha256 null,
          confidence real default 1.0, observed_at, first_seen, last_seen,
          ai_status null ['proposed'|'accepted'|'rejected'], ai_meta jsonb null, retracted_at null,
          import_only bool default false,                                       -- Q1a
          decided_at null)                                                      -- Q4a, when a proposal was decided
edge(id bigserial, case_id, entity_id, source_id, target_id, rel_entity_id null, schema, prop null, directed)
merge_suggestion(id, case_id, entity_a, entity_b, reason, score, status ['open'|'accepted'|'rejected'],
                 created_at, updated_at)                                         -- M2.3, one row per pair
merge_log(id, case_id, kept_id, merged_id, actor ['operator'|'system'], reason, suggestion_id null,
          ts, undone_at null)                                                   -- M2.3
import(id, case_id, kind ['ftm'|'table'|…], evidence_sha256, source null, actor, created_at, report jsonb,
       undone_at null, undone_by null, undo_report jsonb null,
       mapping jsonb null)                                                      -- Q1a, one row per load; mapping Q1b
import_statement(statement_id, import_id, sheet null, line)                     -- Q1a, pk (statement_id, import_id)
kept_apart(entity_a, entity_b, since, until null)                               -- Q4a, history of 'rejected' pairs
same_as(id, entity_a, entity_b, same, note, decided_at, withdrawn_at null)      -- Q4a, across cases
proposal_decision(id, case_id, actor, action ['accept'|'reject'], decided_at, brought_in varchar[],
                  merges varchar[], undone_at null, undone_by null)             -- V9, what was decided in one go
proposal_decision_statement(decision_id, statement_id, role ['accepted'|'rejected'|'stated'|'restated'],
                  came_along, instead_of null, seen_at null, prior_last_seen null, prior_confidence null,
                  prior_import_only null)                                       -- V9
table_mapping(id, name, columns jsonb, mapping jsonb, created_at, updated_at)    -- Q1b, belongs to no case
entity_set(id, case_id null, name, note, query jsonb null, view jsonb, created_at, updated_at)   -- Q2a
entity_set_member(set_id, entity_id)                                            -- Q2a, a fixed list's entities
```
Migration `0006` (M2.2) creates `entity`, `statement` and `edge`, and gives `core.note.entity_id` a foreign key to `graph.entity` (CORE-010). Migration `0008` (M2.13) adds `statement.search_tsv`, a generated tsvector over `value` (entity references left out) with a GIN index, so global search finds entities by their live statements (CORE-007, [ADR-0019](adr/0019-global-search-with-postgres-fts.md)). Entities, statements and edges are deleted with their case; a case with jobs or evidence can't be deleted anyway.
- `prop_type` is the FtM property type (`email`, `entity`, `date`, ...). `value` is the value as FtM's type cleaned it; `run_id` references `jobs.adapter_run`, and `(evidence_sha256, case_id)` references `evidence.item`.
- `key` is the SHA-1 of (entity, prop, value, origin, adapter, evidence). It's unique among live (not retracted) statements, so the same adapter stating the same value from the same evidence again only moves `last_seen` and keeps the higher `confidence`. A different adapter, origin or evidence item adds its own statement, so every source stays on record. For `origin='ai'` the key also takes the `run_id`, so each extraction keeps its own proposals with its own model and prompt; an AI value the entity already holds live isn't stated again, and one the operator rejected before is proposed again by a later run.
- Retraction sets `retracted_at`; the row stays, with its provenance.
- Relationships are entities of interval schemata (e.g. `Ownership` with `owner`/`asset` statements). Edges for graph queries are derived from statements whose property type is `entity`.
- `graph.edge` is a table rebuilt per entity in the same transaction as every statement change ([ADR-0020](adr/0020-graph-edges-as-a-table-rebuilt-per-entity.md)), not a materialised view. An edge schema gives one edge per (`edge_source`, `edge_target`) pair with `rel_entity_id` set; any other entity-typed property gives an edge from the entity holding it, with `prop` set. Neighbourhood queries (`heimdall.graph.queries.neighbourhood`) use a recursive CTE over it, walking edges in both directions, up to depth 3.
- `value_norm` is the pivot form of a value: the §3 rule for its type or strong-identifier property, otherwise case-folded with whitespace collapsed. `text`, `html` and `json` values and values over 1,000 characters aren't pivots and have no `value_norm`. It's indexed (btree + trigram) for pivots ("all entities with this email", `queries.find_by_value`, within a case or across cases).
- An entity that stands for one of the case's evidence items (`Image`, `Video`, `Audio`, `Document`, `HdMediaFrame`, ...) carries the item's SHA-256 in `contentHash`; pivots use it to offer the media adapters (04 §4, GRAPH-007).
- **Entity resolution** (GRAPH-003/004, migration `0007`, [ADR-0022](adr/0022-merges-keep-statements-in-place.md)). A merge never moves a statement: the merged entity keeps its statements and gets `merged_into`, and the kept entity (the root) shows the statements, caption and edges of its whole cluster; references to a member resolve to the root. Writes aimed at a member stay on the member (the root shows them), so undo is exact. `schema` is the most specific of the entity's own `base_schema` and the schemata merged into it (a Company merged into a LegalEntity makes it a Company); schemata where neither is a kind of the other don't merge. Undo sets `undone_at` and restores both sides exactly. Split copies the chosen statements, with their provenance, onto a new `hd-u-` entity and retracts the originals; a strong identifier that moves takes its fingerprint along. A `rejected` suggestion row also records pairs the operator split or un-merged; neither auto-merge nor suggestions pair them again. Every graph change in a case takes the case's advisory lock first, so they run one at a time.
- **Imports** (GRAPH-010, migration `0026`, [ADR-0055](adr/0055-an-import-is-a-batch-that-can-be-undone.md)). `import_statement` links each statement to every import that states it, with its place in the file. `statement.import_only` is true while nothing but imports states it. `entity.emptied` marks an entity (the root of its cluster) about which nothing is stated any more because the imports that did were undone; the graph's queries leave it out, and any new statement clears it. §5.1 says what undoing does.
- Statements with `ai_status='proposed'` or `'rejected'` are **excluded** from captions, edges, the graph view, pivots and fusion until accepted (AI-001). The entity API still lists them with their status; entities known only from proposals aren't listed until one is accepted.
- **Cross-case matches** (GRAPH-006, M2.5, `heimdall.graph.crosscase`). Entity resolution's strong rules applied across cases: the same §3 fingerprint, or, for people and organisations, the same email unless their strong identifiers differ; the schemata must fit together, as for a merge. Cases never share rows and nothing is merged or stored: the match is computed on each read from the indexed `fingerprint` and `value_norm`. A merged cluster matches as its root (any member's fingerprint or email counts), and only live values count: a strong identifier or email that was retracted or is still an AI proposal matches nothing. An answer holds at most 500 matches and says when more were left out. What the operator says comes before the rules: two entities stated to be the same match (`stated by you`), and two stated not to be don't.
- **The operator's word across cases** (GRAPH-013, migration `0029`). `same_as` says that two entities of different cases are the same, or aren't. It is a link, never a merge. A word is never changed: a new one or taking it back sets `withdrawn_at`. It is about the entities as they were named and follows their merges, and between two clusters the last word counts.
- **What a past date is read from** (migration `0029`). Statements have `first_seen` and `retracted_at`, merges `ts` and `undone_at`, words `decided_at` and `withdrawn_at`. `statement.decided_at` is when the operator accepted or turned down a proposal, and `kept_apart` when a pair was kept apart; a trigger on `merge_suggestion` writes it. `graph.known_at` and `graph.stood_at` are the two rules in SQL.
- `ai_meta` (migration `0009`, M2.7) holds what AI-002 asks for on `origin='ai'` statements: `{provider, model, prompt, quote, start, end}`, the model that answered, the prompt version, and the cited passage with its character offsets in the evidence item's `text_content`. A partial index on open proposals by case serves the proposals queue ([ADR-0024](adr/0024-ai-adapters-reach-the-llm-through-the-run-context.md)).
- **Spreadsheets** (GRAPH-009, migration `0027`, [ADR-0068](adr/0068-spreadsheets-are-read-by-rules-and-doubt-is-left-out.md)). `import.mapping` is how the table of an import was read and what its columns were taken for, `{reading, mapping}` with nothing left open; null for an entity stream. `table_mapping` holds the saved mappings, which belong to no case, with the names of all columns of the table each was saved for. §5.2 has the rules.
- **Saved sets** (GRAPH-011, migration `0028`, [ADR-0056](adr/0056-one-typed-query-over-the-graph.md)). `query` is the set as `heimdall-explore` writes it, asked again each time; null makes it a fixed list, whose entities are in `entity_set_member` as they were put in and are read as what they are merged into. A set with a `case_id` holds nothing from outside the case and is deleted with it. `view` is the columns and order it was saved with.

### `geo` (TimescaleDB hypertables + PostGIS)
```
aoi(id, case_id null, name, geom geometry(Polygon,4326), active, created_at, updated_at)
watch(id, case_id null, kind ['aircraft'|'vessel'], id_type ['icao24'|'registration'|'callsign'|'mmsi'],
      identifier, label, active, created_at, updated_at)              -- unique per case
aircraft(icao24 pk, registration, type_code, military, callsign, first_seen, last_seen)
aircraft_position(ts timestamptz, lat, lon, alt_baro_ft, gs_kt, track_deg, on_ground, icao24, callsign,
                  squawk, method, source)                             -- pk (icao24, ts); hypertable on ts
aircraft_sample(bucket, <the columns of aircraft_position>)           -- pk (icao24, bucket); hypertable on bucket
vessel(mmsi pk, name, callsign, imo, ship_type, length_m, beam_m, draught_m, destination, eta,
       first_seen, last_seen)
vessel_position(ts timestamptz, lat, lon, mmsi, sog_kt, cog_deg, heading_deg, nav_status, method,
                source)                                               -- pk (mmsi, ts); hypertable on ts
vessel_sample(bucket, <the columns of vessel_position>)               -- pk (mmsi, bucket); hypertable on bucket
ais_credit(source_kind pk, license, attribution)
conflict_event(source, source_event_id, ts, geom, event_type, payload jsonb)
imagery_scene(id, provider, collection, scene_id, datetime, cloud_cover, footprint geometry, assets jsonb)
```
Migration `0018` (W3.3, [ADR-0053](adr/0053-flight-sources-are-the-collectors-not-adapters.md)) has the areas, watches and aircraft tables, `0020` (W3.4, [ADR-0063](adr/0063-ships-come-from-open-waters-over-one-connection.md)) the vessels'; events and scenes come with their cards. `aircraft_position` is dropped by age (NFR-010); `aircraft_sample` holds the first position of each aircraft in each interval, unchanged, and is kept. Without TimescaleDB both are ordinary tables. `icao24` starts with `~` for an address that isn't an ICAO one, `method` says how the position was made (`adsb_icao`, `mlat`, ...), and `aircraft` is what the sources last said of it. The vessel tables are laid out the same way. A `vessel` is what its crew typed in, so any field can be missing or wrong; draught, destination and `eta` (`MM-DD HH:MM`, AIS has no year) are of the current voyage and replaced together. `method` is the kind of report (`class_a`, `class_b`, `long_range`), `ship_type` and `nav_status` are the AIS codes, and the part of `source` before a colon is a row of `ais_credit`. The runtime role drops, compresses and measures the series through the functions `geo.drop_positions_before`, `geo.compress_next_chunk` and `geo.series_bytes`.

Positions aren't entities. A track becomes evidence (a GeoJSON export, hashed) only when the operator saves it to a case, and the `Airplane`/`Vessel` entity links to that evidence.

### `geoint` (geolocation workbench)
Migration `0010` (MG.2, [13 §7](13-geolocation.md#7-data-model), [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md)). Migration `0012` (MG.7a, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) adds `investigation.agent` and the `runtime` step kind.
```
investigation(id ulid pk, case_id, subject_sha256 null, subject_kind ['image'|'frame'|'video'|'goal'|'text'], goal text null, title,
              status ['open'|'running'|'waiting'|'confirmed'|'closed'], mode ['step'|'autopilot'],
              budget jsonb, used jsonb, skills text[], agent jsonb default '{}', created_at, updated_at)
              -- (subject_sha256, case_id) → evidence.item, RESTRICT
clue(id ulid pk, investigation_id, frame_sha256 null, type, value jsonb, summary text, bbox real[4] null,
     origin ['ai'|'operator'], status ['proposed'|'accepted'|'rejected'], confidence real,
     constraints jsonb, skill text null, run_id null, evidence_sha256 null, ai_meta jsonb null,
     created_at, decided_at null)
candidate(id ulid pk, investigation_id, geom geometry(Geometry,4326) gist, radius_m null, label, reasoning,
          rank null, score null, score_parts jsonb, confidence real,
          status ['proposed'|'confirmed'|'rejected'|'eliminated'], eliminated_by null,
          supports text[], contradicts text[], origin ['ai'|'operator'|'solver'|'tool'], run_id null,
          ai_meta jsonb null, entity_id null, created_at, decided_at null)
step(id bigserial, investigation_id, seq, kind ['triage'|'round'|'tool_call'|'tool_result'|'operator'|'solver'|
     'runtime'], payload jsonb, run_id null, job_id null, ts)
check_mark(candidate_id, clue_id, verdict ['same'|'different'|'cant_tell'] null, reference_sha256 null,
           regions jsonb, marked_at null, updated_at)       -- pk (candidate_id, clue_id)
session(id ulid pk, investigation_id, model, opening jsonb, heard_seq, accepted_seq, created_at, seen_at,
        ended_at null, ended_why null)            -- at most one open per investigation
session_message(session_id, seq, message jsonb, run_id null, created_at)   -- pk (session_id, seq); never updated
session_call(session_id, call_id, tool, job_call null | answer jsonb null) -- pk (session_id, call_id)
session_picture(session_id, sha256)
session_budget(investigation_id pk, max_usd null, max_minutes null)
```
- The `session*` tables (migration `0023`, U1b, [ADR-0049](adr/0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md)) hold an investigation that runs as one conversation with the model (13 §4.6). `opening` and `message` are `heimdall-ai`'s own form, every block a string, so that `jsonb` can't change what the model's reasoning is tied to. `heard_seq` is the trail step up to which the operator's words have reached the model, `accepted_seq` the message whose conclusion was accepted. `job_call` is the id of the call in the trail that carries the model's call out. `ended_why` is `context_full`, `model_changed`, `unreadable`, `evidence_deleted` or `operator`. A tombstone delete of evidence in `session_picture` empties the sessions that hold it and ends them, by trigger; `session_picture` also names the text files a session was given quotes of. Null in `session_budget` means the setting; an amount in `max_usd` also bounds an investigation that runs in rounds.
- `check_mark` (migration `0025`, V4b) is what the operator marked while checking a place (13 §11.3): one row per candidate and clue, replaced as a whole on each save. `regions` says where the clue is in each picture, `{<sha256>: [x0, y0, x1, y1]}` as shares of it. `reference_sha256` is the picture the clue was compared with; null beside a verdict means it was judged without one. A row without a verdict holds regions drawn so far, or a mark that was taken off. `marked_at` is when the verdict, or what it was given against, last changed. A mark isn't solver input and adds no trail step, because the agent reads the trail; a verdict that changes is audited as `geoint.candidate.mark`. Once the candidate is confirmed its marks no longer change.
- `bbox` is `[x0, y0, x1, y1]` normalised to the subject's width and height. `skill` is `id@version`. `constraints` is a list of `{kind, value}` in the vocabulary of 13 §5.4, validated by `heimdall.geoint.types` (country codes upper-cased and sorted, GeoJSON ranges and closed rings checked). `summary` is the one line the trail shows.
- `budget` is `{max_rounds, max_tool_calls, max_input_tokens}` (defaults `HEIMDALL_GEOINT__*`), `used` is `{rounds, tool_calls, input_tokens, output_tokens}`, which runs add to. `skills` lists the `id@version`s loaded so far.
- `geom` is PostGIS (WGS 84), exchanged as GeoJSON (`Point`, `Polygon`, `MultiPolygon`) through `ST_GeomFromGeoJSON`/`ST_AsGeoJSON`; the database layer uses no GIS library (the solver does its own geometry with GEOS, on that GeoJSON). `confidence` is the proposer's own. `score`, `rank`, `score_parts`, `eliminated_by` and the `proposed`/`eliminated` status are the solver's (13 §4.1), rewritten on every pass: `score_parts` is `{support, contradict, soft_constraints, confidence, prior}` and sums to `score`; `rank` counts from 1 among the candidates still in play and is null for the rest; `eliminated_by` is `<clue id>#<position>:<kind>`, the one constraint of one clue that rules the candidate out. A candidate the operator confirmed or rejected keeps its status and score and has no rank. `entity_id` is the `HdGeolocation` once confirmed.
- `goal` (migration `0024`, U1d, [ADR-0064](adr/0064-a-case-investigation-runs-within-one-approved-plan.md)) is what a case investigation should find out (13 §4.8). Only those of kind `goal`, which have no `subject_sha256`, and `text`, whose subject is an item with text, have one, and lists of investigated pictures leave them out by it.
- `step.seq` counts from 1 per investigation, gapless (writers lock the investigation row). Operator steps carry `{"action": "open" | "update" | "feedback" | "clue.add" | "clue.accept" | "clue.reject" | "candidate.add" | "candidate.confirm" | "candidate.reject" | "agent.start" | "agent.next" | "agent.pause" | "agent.resume" | "agent.cancel" | "outside_tools.allow" | "outside_tools.withdraw" | "private.release" | "plan.approve" | "plan.send_back" | "session.budget" | "session.end", ...}`; adapter runs write `triage` and `round` steps and the agent runtime writes `tool_call`, `tool_result` and `runtime` (13 §4.2); `solver` steps the service adds itself (with the `run_id` and `job_id` of the write that caused it, if any) whenever a solver pass gives a different outcome than the last one. A `solver` step's payload is the pass summary of 13 §4.1 (`digest`, `text`, `constraints`, `conflicts`, `space`, `time`, `candidates`, `ranked`, `eliminated`, `newly_eliminated`, `restored`). A `tool_result` step may carry a `solver` object (`{near_feature: [{value, searched, points, truncated}]}`, validated on write): the feature hits the solver uses for `near_feature` constraints. A `runtime` step of a challenge pass carries one too (`{challenges: [{candidate_id, contradictions: [{clue_ids, weight}]}]}`, 13 §4.5). The solver stores nothing else: the candidate space is computed from the clues, the candidates and those steps.
- `agent` is the runtime's state (13 §4.2), written only by the runtime with the investigation row locked: `{round, phase ['idle'|'round'|'tools'], round_job_id, once, paused, calls [{id "<round>.<n>", round, tool, input, reason, outside, state ['requested'|'held'|'running'], job_id, requested_by, private? [{kind ['name'|'address'|'contact'|'number'|'note'|'evidence'], value, field}]}], budget_stop, done, wait {reason, detail, tools, since} | null, outside_tools ['ask'|'allowed'|'declined'], outside_tools_allowed_at, released? [{tool, value}], plan? | proposed_plan? {id, summary, steps [{tool, title, purpose, targets, leaves, outside, private?}], since}, ledger_input_tokens, ledger_output_tokens}`. `private` is what a call would send of the case, and `released` what the operator let a tool send (AI-013, [06 §10](06-security-opsec.md)). `plan` is a case investigation's approved plan and `proposed_plan` the one that waits (AI-009). `{}` reads as idle, round 0, `ask`. The runtime adds to `used.rounds` and `used.tool_calls` as it starts them; tokens come from the AI spend ledger (`core.ai_usage` rows of the investigation's jobs; `ledger_*_tokens` is how much of it is already counted in `used`), plus what a round that calls no model reports.
- A `tool_call` step is `{call_id, round, tool, input, reason, outside, requested_by}` with the call's `job_id` and `run_id`. A `tool_result` step is how the call ended, for the trail and for the next round: `{call_id, round, tool, input, reason, status ['succeeded'|'failed'|'cancelled'|'refused'], detail, error_class, summary, results [{kind, payload} | {kind, truncated, text}], results_total, evidence [{sha256, mime, size}], evidence_total, job_id, run_id}`; a refused call has no job. A `runtime` step is `{event: 'waiting', reason, round, detail?, tools?, calls?}`, `{event: 'round_failed', round, status, error_class?, error?}` or `{event: 'stopped', reason, jobs}`, `{event: 'opened', mode, budget}` and `{event: 'started', by: 'rule', mode}` for one a rule started (CORE-016), for a session also `{event: 'session_opened', round, detail}` and `{event: 'session_ended', round, reason, detail}`; the agent adapter adds `{event: 'leads', …}` and `{event: 'challenge', …}` (13 §4.4, §4.5). A candidate that came from a web page has `lead`, `lead_title` and `lead_evidence` in its `ai_meta`.
- Operator clues are `accepted` as they are added; AI clues and candidates are `proposed` and carry `ai_meta`. A `closed` investigation refuses every write until reopened; a `confirmed` one refuses the agent's writes.
- Investigation state is not graph data. Only a confirmed candidate reaches the graph, as an operator-origin `HdGeolocation` citing the manifest of its verification bundle (13 §7.1), or the subject itself when it was confirmed without one. The `candidate.confirm` step then also carries the operator's `note`, `bundle` (`[{role, sha256, mime}]`) and `marks` (`[{clue_id, verdict}]`), and its `evidence_sha256` is the manifest.

### `sanctions` (INV-006, migration 0014)
- `dataset(name pk, title, version, checksum, layout, entities, listings, loaded_at, checked_at, last_error)`: the OpenSanctions collections that are loaded. `checked_at` is when OpenSanctions was last found to have nothing newer; `layout` is the version of how rows are derived, so that a change of the code writes them again.
- `entity(dataset, id, schema, caption, names[], weak_names[], birth_dates[], countries[], genders[], topics[], positions[], sources[], last_change, name_keys[], identifiers[], content_hash)`, key `(dataset, id)`: the listed people and organisations. `name_keys` and `identifiers` have GIN indexes; candidates are found by them (§11). `content_hash` tells a refresh which rows changed.
- `listing(dataset, id, entity_id, authority, program, reason, status, start_date, end_date, source_url, content_hash)`: their designations.

Public reference data: no case data is in it, nothing in the other schemas points to it, and backups leave its rows out (10 §7).

### `reference` (INV-011, migration 0031)
- `dataset(id pk, name unique, title, publisher, version, published_on, file_url, checksum, layout, records, links, loaded_at, checked_at, last_error)`: the datasets on the shelf, columns as in `sanctions.dataset`. `published_on` is the day of the loaded edition.
- `record(dataset_id, id, schema, caption, properties jsonb, name_keys[], identifiers[], content_hash)`, key `(dataset_id, id)`: people, companies, addresses, with everything the dataset says of them. GIN indexes on the two lists; only people and organisations have any.
- `link(dataset_id, id, schema, ends[], properties jsonb, content_hash)`: what the dataset says between them (`Ownership`, `Directorship`, …). `ends` names every record in it, with a GIN index.

Public data like that of `sanctions`: nothing points in or out, and backups leave the rows out.

### `monitors`
Migrations `0017_monitors.sql` ([ADR-0041](adr/0041-monitors-are-jobs-compared-by-key.md)), `0032_rules.sql` ([ADR-0058](adr/0058-a-rule-starts-once-per-alert-within-its-own-limits.md)), `0019_channel_archiving.sql` ([ADR-0042](adr/0042-a-followed-channel-is-an-adapter-that-remembers.md)) and `0037_area_alerts.sql` ([ADR-0069](adr/0069-area-alerts-are-read-from-the-stored-positions.md)).
```
monitor(id, case_id, name, adapter, input jsonb, every_s, severity, media ['keep'|'search'|'geolocate'], active, paused_by ['operator'|'system'] null,
        next_run_at, job_id null, last_job_id null, last_run_at, last_ok_at, failures, error_class, last_error,
        created_at, updated_at)
item(monitor_id, key, title, url null, watched jsonb, first_seen, last_seen, gone_at null)   PK (monitor_id, key)
media(id, monitor_id, title, url null, input jsonb, found_at, job_id null, started_at null, error null)   UNIQUE (monitor_id, input)
alert(id, monitor_id null, case_id null, kind, severity ['info'|'warning'|'critical'], title, payload jsonb,
      dedupe_key null, times, ts, seen_at null, pushed_at null, push_attempts, push_after, push_error null,
      rule_start_id null)
rule(id, case_id, name, active, active_since null, alert_kind, monitor_id null, changes varchar[], action ['recipe'|'agent'],
     recipe null, input jsonb, take jsonb, run_micros, day_starts, day_micros, created_at, updated_at)
rule_start(id, rule_id null, rule_name, case_id, alert_id null, outcome ['started'|'skipped'|'limit'|'failed'], reason null,
           input jsonb, left_out, job_id null, investigation_id null, max_micros, ts)   UNIQUE (rule_id, alert_id)
area_alert(aoi_id, aircraft, vessels, who ['watched'|'any'], enter, leave, dark_min null, loiter_min null, severity, created_at,
           updated_at, shape null, since null, checked_at null, loiter_checked_at null, aircraft_since null, vessels_since null)   PK aoi_id
area_mover(aoi_id, kind ['aircraft'|'vessel'], mover_id, inside, entered_at null, ts, lat, lon, speed_kt null, course_deg null,
           landed, dark, loitering)   PK (aoi_id, kind, mover_id)
```
- A monitor is one adapter with one input. Its checks are ordinary jobs of the case with recipe `monitor`; `job_id` is the one in flight, `last_job_id` the last one settled. `active` is true exactly when `paused_by` is null. `every_s` is 900 (15 minutes) to 7,776,000 (90 days).
- `item` is what the monitor knows: one row per result, by `key`, the SHA-256 of the canonical JSON of the result's key fields. `watched` holds the fields whose change is reported. Which fields those are is a row per adapter in `heimdall_monitors::watch::WATCHES`, not data. A check may run the adapter with a switch the operator's `input` doesn't have (`watch` for `geo_cdse`, `ti_crtsh` and `ti_dns`), so the `input` of its run can hold more than `monitor.input`.
- `media` holds the photos and videos of new posts (CORE-015). `input` is what the `new_video` recipe starts from: `{evidence_sha256}`, or `{url}` for a page yt-dlp reads. A row waits while `started_at` and `error` are null; `error` says why it couldn't be started. What `monitor.media` is `keep` for is never queued, and changing it to `keep` deletes what waits.
- `ix_jobs_run_result_key` (on `jobs.run_result`, `md5(payload->>'key')`) serves `ctx.earlier_results` ([04 §3](04-adapter-spec.md)).
- An alert's `payload`, by `kind`:
  - `changes`: `{monitor, adapter, job_id, counts {new, changed, gone}, changes [{change, title, url, evidence_sha256, fields [{field, before, after}], values {field: value}, photos? [sha256]}], photos?}`, at most 50 changes; `counts` has them all. `photos` of a change are the saved photos of a followed channel's post, beside them their number in all of them; both are left out where there are none. `values` holds the fields that identify the result and those watched (of one that is gone only the latter). Once a rule's recipe has looked at a watched place (GEO-031) also `look {verdict ['changed'|'no_visible_change'|'cant_tell'|'first'|'failed'], summary, job_id, since}`: `job_id` is the comparison, `since` when the earlier picture was taken. Such an alert is raised with `seen_at` set, and only `changed` and `failed` clear it; `rule_start_id` is then the start of that rule.
  - `monitor` (it stopped, keeps failing, or a photo or video couldn't be searched): `{monitor, adapter, job_id, error_class, error}`.
  - `integrity`: `{checked, failed, files [{sha256, detail, cases [{id, title}]}]}`, at most 50 files; `case_id` is null.
  - `audit`: `{broken_at_id, reason, checked}`; `case_id` is null.
  - `rule` (over a limit for the day, or refused): `{rule, rule_id, error}`.
  - `area` (GEO-007): `{area, area_id, counts {enter, leave, dark, back, loiter}, events [{what, how, kind, id, name, ts, lat, lon, speed_kt, silent_s}]}`, at most 50 events, oldest first; `counts` has them all and leaves out what didn't happen. `how` is `crossed` (heard on both sides of the border), `edge` (first or last heard on its way across) or `appeared` (first heard well inside). `ts` and the place are those of the position that shows it: the last one of a ship that went dark, `silent_s` before.
  - An alert that a job raised names it as `job_id`. `rule_start_id` is the start of a rule whose work that job was, and such an alert starts nothing.
- One unseen alert per `dedupe_key` (a unique partial index): a condition that lasts is raised again on the same row, which counts `times` and takes the new `ts`.
- `area_alert` is what the operator is told about an area of `geo.aoi`. `dark_min` is 30 to 10,080 minutes and `loiter_min` 20 to 1,440; null tells nothing. From `shape` on it is the tick's: what the area looked like (MD5), since when it has been looked at with that shape, and since when the collector has been hearing aircraft and ships there without a break. `area_mover` has who is in the area, with their last position and what was told of them. One that left stays a few minutes, `inside` false. Both can be rebuilt from the positions, and a changed shape empties `area_mover`.
- A rule (CORE-016) listens to alerts of its case with `alert_kind`, raised since `active_since`. `input` holds a recipe's fixed fields and `take` `{field: source}`, where a source is `title`, `url`, `host`, `evidence_sha256`, `photo_sha256` (the first of the result's saved photos that no rule of the case has started the agent on), `values.<field>` or `input.<field>`; the agent's one field is `subject_sha256`. `*_micros` are millionths of a US dollar. `rule_start` has one row per alert a rule looked at, whatever came of it; `job_id` is the recipe's job or the agent's first round.
- Deleting a case deletes its monitors, rules and alerts. Deleting a monitor deletes its items, the rules on it and what waits in `media`; its alerts and its checks' jobs stay. Deleting a rule leaves its starts, with `rule_name`. Deleting an area deletes its settings; its alerts stay.

## 5. Adapter output → graph

Adapters never write tables directly. They emit through `ctx.emit_entity(schema, props, evidence=..., confidence=...)`, which returns the entity ID. `props` maps FtM property names to a value or a list of values; entity-typed properties take IDs returned by earlier emits in the same case. It:

1. Cleans every value with its FtM property type and computes the entity ID (section 3). A value the type can't hold, an unknown property, an abstract schema or a reference to an entity outside the case raises `ParseError`, never a silent drop.
2. Writes statements with provenance (`adapter`, `run_id`, `evidence_sha256`, `observed_at`) in one transaction with an audit row (`statement.create`) and an `entity` run event, then rebuilds the entity's caption and edges.
3. Runs entity resolution in the same transaction (`heimdall.graph.resolution.resolve_entity`, M2.3). **Auto-merge** on a strong match: the same 03 §3 fingerprint (so a `Company` and a `LegalEntity` with one LEI become one), or, for people and organisations (`LegalEntity` and its descendants), the same email or, for organisations, the same (jurisdiction, registration number) in a register whose numbers are national (not Germany, the US, Canada, the UAE or a subdivision), unless both have an LEI and the two differ: a company known by its LEI and one known by its register number have different fingerprints and are still one company. The number is found however it was written (spaces, dots, dashes and slashes don't count). The older entity is kept. **Suggestions** for weaker matches, best rule first: same name + birth date (0.9), same phone (0.8), same email between schemata where email isn't strong (0.8), same name + address (0.7), same name + country or jurisdiction (0.6). A name alone suggests nothing. Two entities with different strong identifiers are never matched, except by a shared avatar, and AI proposals don't resolve until accepted. **Same avatar** (0.6, INV-003): a live `HdSameAvatar` link suggests merging its two accounts. Accounts on two platforms always have different strong identifiers, so this rule holds between them; it only ever suggests. Once merged, the link between the two is not drawn.

`ai`-kind adapters write `origin='ai'` statements with `ai_status='proposed'` (AI-001), passing the model's provenance and each value's cited passage (`ai=`, `citations=`, AI-002). The operator reviews them in the proposals queue (`heimdall.graph.proposals`): one proposal per entity per run, accepted whole, in part or with edits (an edited value becomes an operator statement citing the same evidence), or rejected; accepting a link brings along the not-yet-live entities it points at from the same run. What was decided in one go is a row of `proposal_decision` (migration `0040`, [ADR-0071](adr/0071-a-decision-on-proposals-is-kept-and-can-be-taken-back.md), `heimdall_graph::decisions`) and can be undone in one step (UI-014): its proposals wait again, and the operator's edits, the entities it brought in and the merges it caused are gone, except for what somebody else says too. The undo is refused, with what stands in its way, once something rests on the decision. The operator's own statements (`POST /api/cases/{id}/entities`, `PATCH /api/entities/{id}`) go through the same path (`heimdall.graph.service.write_entity`) with `origin='operator'`.

Raw normalised results (e.g. every reverse-image hit) go to `jobs.run_result`. So do case summaries and next-step suggestions (M2.10, AI-003/004), which state nothing in the graph: each cites the statements and notes it rests on by ID. Only what's worth keeping is promoted to the graph, either automatically (configured per adapter) or by the operator ("add to graph").

- `capture_page` emits automatically: a `HyperText` (`title`, `sourceUrl` = final URL, `retrievedAt`, `mimeType`, `contentHash` = `page.html`'s sha256) and the `HdWebResult` of the requested URL (`canonicalUrl`, `url` requested and final, `title`, `domain` of the requested URL, `proof` → the `HyperText`), both citing the bundle manifest.
- `capture_onion` (TI-004) emits what `capture_page` does, and the `HdOnionService` of the captured page (`onionAddress`, `sourceUrl` = its start page, `title` when the start page is what was captured).
- `ti_ahmia` (TI-004) emits automatically, for each page an engine lists and citing that engine's captured answer: the `HdOnionService` (`onionAddress`, `sourceUrl`) and the `HdWebResult` (`canonicalUrl`, `url`, `title`, `domain` = the onion address, `engines` = the engine's name, `summary` = its description). The listed page itself was not opened.
- `ti_dns` emits automatically, citing the run's captured DoH answers: the `HdDomain` (with `registrableDomain` and `nameservers` from its NS records), one `HdDnsRecord` per record (`source` "dns"), and for each A/AAAA record an `HdIpAddress` with an `HdResolvesTo` from the domain. At the end of a CNAME chain the addresses belong to the chain's last name, which gets its own `HdDomain`; the queried domain resolves to them too. A CNAME whose target doesn't exist (NXDOMAIN with the CNAME in the answer, RFC 6604) is still emitted.
- `ti_rdap` emits automatically, each statement citing the RDAP answer it came from (the registry's, then the registrar's): the `HdDomain` of the domain one label below its ICANN suffix (`registrar`, `createdAt`, `expiresAt`, `modifiedAt`, `nameservers`) and, when the registrant isn't redacted, an `Organization` (or `LegalEntity` without an organisation name, with `email` and `country` when given) linked by an `UnknownLink` with role "registrant", once per run from the registrar's answer when it names one.
- `ti_ip_enrich` (TI-002) emits automatically: the `HdIpAddress` with `asn` (`AS23028`) and `asnOrg` of every network announcing its most specific prefix, citing the run's captured DNS answers (or the ipapi.is answer when DNS named none), and with `hostingProvider` and `country`, citing the ipapi.is answer at 0.8 (§6). A reverse DNS name becomes an `HdDomain` with an `HdResolvesTo` only when the name's own addresses include this one; other names, the holder of the block and the place below the country stay in the run result.
- `ti_crtsh` emits automatically: an `HdDomain` (`name`, `registrableDomain`) for the queried domain and each name under it that CT lists, citing the crt.sh answer that listed it; an `HdCertificate` per downloaded certificate, its `sha256` (of the DER bytes) citing the PEM and the values crt.sh's JSON lists (`serial`, `issuer`, `subject` = common name, `sans`, `notBefore`, `notAfter`, `ctLogIds` = `crt.sh:<id>`) citing that answer; and an `HdUsesCertificate` from each in-scope name on it to the certificate, citing the answer too. Precertificates (CT poison extension) stay out of the graph: their fingerprint isn't the served certificate's, so it would never match across cases. Asked for the start of a name (`acme%`) it emits the names with a label that begins so, and no domain for the question itself. A monitor's check emits nothing to the graph, only a `CtListing` result per certificate.
- `ti_pdns_virustotal` (TI-001, TI-002) emits automatically, each statement citing the page of the answer that lists it: for each resolution the `HdDomain` (`name`, `registrableDomain`), the `HdIpAddress`, an `HdDnsRecord` (A or AAAA, `source` "virustotal", `lastSeen` = the date VirusTotal gives) and the `HdResolvesTo` between them with that date as `date`. VirusTotal gives one date per pair, so neither `startDate` nor `endDate` is stated. A link `ti_dns` also found is the same link: only the dated statement is VirusTotal's.
- `ti_censys` (TI-002) emits automatically, citing Censys' record: the `HdIpAddress` with `asn` (`AS64500`) and `asnOrg`, and with `country` at 0.8, a located address being an estimate (§6). Services, programs, names and the place below the country stay in the run result.
- `inv_username` (INV-001) emits automatically: one `UserAccount` per platform and username (`service` = Maigret's site name, Sherlock's names mapped to it by `platforms.json`; `username`; `sourceUrl` = the profile URL). Each tool that found the account adds its own statements citing its own report (Maigret's JSON, Sherlock's CSV), at 0.8 when Maigret parsed the profile and 0.6 otherwise (§6). Parsed fields go on the account (`name`, `description`, `address`, `createdAt`, `email`, `country`; values FtM can't hold are skipped), and each parsed link becomes an `HdWebResult` joined to it by an `HdProfileLink`.
- `inv_email` (INV-004) emits automatically: one `UserAccount` per service that knows the address, with `email`. From holehe, `service` is the site's domain and `username` is the address itself, which is what one signs in with there: the schema needs a username, and with it the next run finds the same account. Confidence is 0.6, or 0.4 when the site gave no answer about the control address (§6). From Gravatar, `service` is "Gravatar", `username` the profile's name in its address, with `sourceUrl`, `name`, `description` and `address` at 1.0, and each account the profile links to is an `HdWebResult` joined by an `HdProfileLink`. Masked recovery addresses and phone numbers, job title, company and avatar URL are in the run result only.
- `ti_hibp` (TI-003) emits automatically, citing the captured answer: a `LegalEntity` with the address as its only value (`email`), so it merges with a person or organisation of the case that has the same address and says nothing about who that is; one `HdBreach` per breach (`name` = the breach's stable name, `alias` = its title when different, `source` "Have I Been Pwned", `breachDate`, `dataClasses`, `description` as plain text, `sourceUrl`); and an `UnknownLink` with role "in breach" from the holder to each. Breach and link have confidence 1.0 when the breach is verified, 0.6 when it isn't and 0.3 when it is marked as fabricated. `dataClasses` is what leaked in the breach as a whole, not what leaked about this address. An address in no breach emits nothing.
- `fact_google` (MV-010) emits automatically: one `HdWebResult` per fact-checking article, keyed by canonical URL (`url`, `title`, `domain`, `firstSeen` = the review's date, `engines` "google_fact_check", `publisher`, `publisherUrl`, `summary` = publisher, claim, claimant and rating in one line; an article that checks several claims has one `summary` value each), citing the captured answer.
- `inv_avatar` (INV-003) captures avatars; the job runner (`heimdall_jobs::avatars`) links the accounts when the run succeeds. Every avatar of the run is compared with every avatar the case holds; two within 6 bits of pHash (`phash_max_distance`) give an `HdSameAvatar`, stated once per picture so that it cites both, with confidence 1.0 for the same file and 0.8 for pictures that look alike. Not compared: an address several accounts of one platform list (that platform's "no avatar" picture), an address that says so (`default_profile.png`), and a picture of one or two colours (an initial on a disc, an identicon), which platforms generate and strangers share. A run links at most `max_links` (200) pairs, first those that keep every account of a group connected.
- `inv_company` (INV-005) emits automatically, each statement citing the register's answer it was read from: the `Company` (`name`, `leiCode`, `jurisdiction`, `registrationNumber`, `status`, `legalForm`, dates, earlier names, `addressEntity` → `Address`); its officers as `Person`, or `Company`/`LegalEntity` for corporate ones, each joined by a `Directorship` per appointment (`role`, `startDate`, `endDate`); its owners joined by an `Ownership` (`percentage` as the register's band, `ownershipType` `direct` or `ultimate` for GLEIF's parents); its direct subsidiaries as `Company` with an `Ownership`. Only companies of exactly the searched name, number or LEI are written. Numbers of registers that aren't national (Germany, the US, Canada, the UAE, any subdivision) go to `idNumber`, because they don't identify one company. Everything without a strong identifier carries its record id, so a repeated lookup adds to the same people, appointments and addresses.
- `inv_plate` (INV-012) emits a `Vehicle` per service that found one, all under the plate's record id (`gb:AB12CDE`, `us-ca:7ABC123`), so they are one entity: `name`, `registrationNumber`, `country`, `type`, `model`, `registrationDate`, `description` (colour, body, fuel, year) and the chassis number in `notes`, citing the service's answer. It never emits an owner. Of the services whose answers can hold more than the vehicle, the evidence is the answer reduced to the vehicle's fields.
- `ti_urlscan` (TI-005) emits automatically, each statement citing the captured answer that makes it: one `HdWebResult` per submitted address, keyed by its canonical URL (`url` = submitted and final, `title`, `domain`, `firstSeen` = its earliest scan in the run, `engines` "urlscan"); an `HdDomain` per name in scope (the searched domain, or the searched address's host, and names under it); and for the public IP address such a name was served from, an `HdIpAddress` (`version`, `asn` as urlscan writes it, e.g. "AS15133", `asnOrg`, `country`) with an `HdResolvesTo`, whose `date` holds the first and last scan that saw it: observations, not when the resolution began or ended. A site a scan was redirected to is only in the `HdWebResult`'s `url`.
- Reverse-search hits are promoted by the operator, per fused group (MV-009, `heimdall.jobs.promote`, [ADR-0023](adr/0023-fused-results-enter-the-graph-with-engine-provenance.md)): one `HdWebResult` per page of the group, keyed by canonical URL. Each hit is written as the engine's own statement (`origin='adapter'`, the engine run, the results-page capture named by the hit's `evidence_sha256` as evidence, the engine kind's confidence), and the thumbnail's `thumbnailPhash` cites the `media_thumbs` copy and run. The operator is the audit actor. A page that is both a result and a capture is one entity.

### 5.1 Entity streams in and out (GRAPH-008)

A case's entities leave and enter as FollowTheMoney JSON lines (`application/json+ftm`), one entity a line: `{"id", "caption", "schema", "properties", "referents", "first_seen", "last_seen"}`. `ftm`, OpenAleph and OpenSanctions read and write this form. The code is `heimdall_graph::stream`.

**Export** holds what the case states now: live values only, without retracted statements and undecided AI proposals. A merged entity is one line under the id it was kept as, with the other ids in `referents`, and references point at the kept ids. Lines are sorted by id. The `heimdall` vocabulary writes every entity under its own schema. The `ftm` vocabulary is for tools that know only the standard schemata: an `Hd*` entity becomes its most specific concrete standard ancestor (`HdMediaFrame` → `Image`, `HdAirplane` → `Airplane`, `HdConflictEvent` → `Event`), and entities without one (`HdDomain`, `HdGeolocation`, …) and relationships that lose an end are left out and counted.

**Import** reads an evidence item of the case and states its entities as the operator's: `origin='operator'`, confidence 1.0, `evidence_sha256` = the file. It is one transaction. Any schema of FollowTheMoney 4.11 or 03 §2.2 can come in. The file's ids become the case's:

1. An id the case already has is that entity, so an export can be edited and imported again.
2. An entity with a strong identifier gets the id that identifier gives it (§3).
3. Any other gets `hd-i-` + SHA-1 of (case, source, id in the file). Without a `source` the source is the file itself, so the same id in two files is two entities. Files imported under one `source` name share their ids: a dataset's next edition, or a stream cut into parts.

Lines with the same id are one entity, under the more specific schema. A value its type can't hold, a schema or property the model doesn't have, and a reference to something neither in the file nor in the case are left out and reported by line; the rest is imported. A malformed strong identifier is kept as a value but doesn't identify the entity. Importing the same file twice adds no statement, but both imports then state its values. Entity resolution runs once everything is stated, so an import can merge with and suggest matches to what the case holds. It suggests at most 2,000 pairs, best first, and none because of a name, phone number or address that more than 50 entities share; the answer counts the rest.

Limits: 64 MB, 150,000 entities and 600,000 values a file. The case's graph is locked while an import runs, other cases aren't. On four cores (`tests/import_speed.rs`):

| File | Entities | Values | Load | Undo |
|------|----------|--------|------|------|
| 5,000 people | 5,000 | 25,000 | 3 s | 2 s |
| 50,000 people | 50,000 | 250,000 | 38 s | 19 s |
| 50,000 people with many duplicates (10,000 merges) | 50,000 | 220,000 | 39 s | 34 s |
| 50,000 table rows, each with a person, a post and a company | 112,501 | 487,503 | 87 s | 49 s |
| 5,000 people into a case of 50,000 (2,000 merges) | 5,000 | 25,000 | 6 s | 7 s |

**Imports are batches** (GRAPH-010, [ADR-0055](adr/0055-an-import-is-a-batch-that-can-be-undone.md), `heimdall_graph::imports`). Each one is listed with its file and counts, and each statement says which imports state it and where: the line, or the sheet and row. Undoing one leaves the case as if its file had never been loaded:

- Values that only it stated are retracted. A value stays that another standing import states, or that the operator or an adapter stated apart.
- Merges the system made come apart unless what is left still supports them. The pairs aren't kept apart, so importing the file again merges them again.
- The operator's own merges, splits and pairs kept apart stay. One about an entity that only the import stated goes on for what had been merged into that entity when they decided, if that still belongs together.
- Suggestions that nothing supports any more go.
- Entities nothing is stated about any more are no longer shown. If a value still names one and a single entity is left of what it was merged with, it leads there.

An import is undone once and for good; importing the file again is a new import that gives the same ids. After an undo an entity with a `hd-i-` id can come back under another schema, for a table loaded again with other columns chosen.

### 5.2 Spreadsheets in (GRAPH-009)

A CSV or Excel file (`.xlsx`, `.xls`) that is evidence of the case becomes entities and links through a **mapping** and is then an import like any other (§5.1): listed, undone in one step, each value with its sheet and row. The code is `heimdall_tables`, the reasons are in [ADR-0068](adr/0068-spreadsheets-are-read-by-rules-and-doubt-is-left-out.md), and the mapping's fields are in the [crate's README](../crates/heimdall-tables/README.md).

**Reading** works out the encoding, the separator, the sheet, the row with the column names, the order of day and month and what stands before the decimals. All of it can be corrected. Nothing is asked of a model.

**A mapping** names the things each row speaks of (an entity of a type, or a link between two others), the column behind each property, and for each thing the columns that make it the same thing:

- Two rows with the same values in those columns are one entity. Values are compared as §3 compares them, so `+44 20 7946 0001` and `+442079460001` are one number. Two things of one type that are told by the same value of the same property are one entity as well: whoever calls in one row and is called in another. Customer number 17 and employee number 17 stay two.
- A thing without such columns, or with one of them empty in a row, is its own entity in each row.
- A link may gather its rows: all rows about one pair become one link, with `summary` "12 times" and the first and last date as `startDate` and `endDate`. Direction counts where the type has one or the link has a `role`: "A called B" and "B called A" are two links.

**What is in doubt is left out and reported**, never guessed:

| Cell | What happens |
|------|--------------|
| `03/04/2021`, and no date in the column tells the order | left out until the operator gives the order |
| `4.47E+11`, or a number of over 15 digits in an Excel cell, for a phone, account or register number | left out: the file no longer holds the digits |
| A national phone number, no country given | left out until the operator gives the country |
| `1.234` where a number can be thousands or a fraction | kept as written |
| `-`, `n/a`, `NULL` and the like | nothing; the list can be changed |

**A model can fill in the mapping** where the case's AI policy allows one (`ai_columns`, prompt `map_columns`). It gets the columns with what the rules made of them, up to three examples each and the first eight rows, every cell cut to 120 characters, and what the operator says about the file; never the whole file. Its answer is held to the FollowTheMoney model and to the columns there are, and what doesn't fit is left out and named. It may not state values of its own: only the role of a link and the service of an account can be the same words on every row. A person is never told by a name alone. It isn't asked what is in doubt above; that stays the operator's. The result is a proposal for the form, not checked, and writes nothing to the graph.

**The preview** runs the code of the load up to the first write. It gives the same counts and problems, except for merges and suggestions, which are found only once the values are in the case.

Limits: 64 MB a file, 1 GiB unpacked, 1,000 columns, and what one import takes (150,000 entities, 600,000 values). A call list of 50,000 rows between 3,000 numbers (8,970 entities) is previewed in 2 s and loaded in 6 s on four cores.

## 6. Confidence

`confidence` ∈ [0,1] per statement. Defaults:
- Authoritative registry / API structured field: 1.0
- Parsed from a page by a scraper: 0.8
- A third party's estimate (an IP address's country and hosting provider): 0.8
- Username-enumeration hit without profile parsing: 0.6 (false positives are common)
- AI-extracted and accepted by the operator: 0.7; operator-entered: 1.0

`emit_entity` without `confidence` uses the adapter kind's default: `browser` 0.8, `ai` 0.7, everything else 1.0. An adapter whose source fits another row (e.g. an unparsed username hit) passes it.

The UI shows a dot whose shade reflects confidence, and filters on it.

## 7. Time claims

The timeline of a case (MV-018, `heimdall-timeline`) gathers what the case already holds about when each image and video was made. It is computed on each call and stores nothing.

**Media items** are the images and videos the operator uploaded or a job downloaded (platform thumbnails apart), plus any other image or video that was itself investigated, searched for or read for metadata. Keyframes and crops are not items of their own: what is found through them counts for the original (`derived_from_sha256`). A deleted original is left out.

A **claim** is one source's word. Its `relation` says what it means: `at` (made then), `before` (existed by then), `within` (made in one of these windows) or `reference` (a date to compare with, which sets no limit).

| Claim (`kind`) | Read from | Relation | Trust |
|----------------|-----------|----------|-------|
| `capture` | The evidence item's `captured_at` | before | high |
| `upload` | `MediaItem` results: the platform's timestamp, else its upload date; the newest download per page. A page read by the generic extractor is low. Also each post where a search engine found an exact match (§9): the platform's time if the case downloaded the post, else the time in the post's number | before | medium / low |
| `first_seen` | `RevImgHit` results with match type `exact` and a date, one claim per page (its earliest date). Medium when the engine dates its own crawl (TinEye), low when it passes on the page's date | before | medium / low |
| `file_metadata` | The newest `MediaMetadata` result of the original. The best creation tag and the GPS time say `at`; other tags, and container dates in a platform's copy, say `before`. Tags with the same time make one claim. 1904-01-01, 1970-01-01 and 1980-01-01 are clocks that were never set: `reference` | at / before | low |
| `sun_window` | `SunResult` results (mode `times`) of an investigation's jobs. Medium when checked within 25 km of the confirmed location. The check speaks only for the dates it searched; the rest of time stays possible. A result cut off at its window limit is a `reference` | within | medium / low |
| `scene_clue` | The `time_range` constraints of an investigation's clues, rejected ones left out. Medium when accepted, low when proposed | within | medium / low |
| `imagery` | Dated `StreetView` results of an investigation's jobs. What the comparison shows is a clue; the date alone sets no limit | reference | medium, low for a visitor's photo sphere |

**Trust** says who vouches for the time: *high* is Heimdall's own record; *medium* is a third party that doesn't control the media, or something the operator checked; *low* is the file's own word, a guess, or a date that may belong to something else.

**Uncertainty** is part of a claim's `windows`, which are in UTC. A time without an offset can be anywhere from UTC+14 to UTC−12, a date is the whole day, a file time has 5 minutes of clock slack, and a sun window 1 minute each side.

**The estimate.** Claims are applied from the most trusted to the least, and among equals in the order of the table; each one narrows the time left. A claim that would leave nothing is set aside (`used` = false). Any two claims that have no moment in common name each other in `conflicts_with`, whether set aside or not. `best` is what is left after all claims, and `firm` after those of high and medium trust. `basis` lists the claims an estimate rests on, and its trust is the lowest among them. Items are sorted by the latest moment of `best`, then the earliest.

**The chronolocation run** (GEO-025, [13 §6.7](13-geolocation.md)) starts from these claims for a confirmed location and adds the shadows and the weather. It leaves out `sun_window` claims (it checks the sun itself) and clues nobody accepted, and only compares `file_metadata`, `imagery` and claims whose evidence was deleted.

**Evidence.** A claim cites the live evidence item that shows it, and the run, job, investigation or clue it was read from. When that evidence was deleted the claim stays and says so (`evidence_deleted`).

## 8. Incidents

The incident view (MV-019, `heimdall_timeline::incident`) shows the images and videos of one event together. An **incident** is an `Event` entity, or one of a schema that extends it (`HdConflictEvent`, `Trip`), whoever wrote it. Entities known only from AI proposals are left out, and a merged event shows as the one it was merged into. No table or schema was added for it.

- **Its media** are the documents the event's `proof` property names whose `contentHash` is an image or video of the case. A frame or crop stands for its original, as in §7. Adding an item states `proof` as the operator, citing the item, and creates its `Image` or `Video` entity if the case has none; removing it retracts every such statement. What else the event cites, and media deleted since, are listed as other documents.
- **Its places** are the live `HdGeolocation` entities whose `subject` stands for the item, a frame or a crop of it. Several investigations can each have confirmed one. An investigation that was confirmed again adds its new position beside the old one, so a latitude is read with the longitude of the same write, the newest first. GPS in the file is not a confirmed location and isn't shown here.
- **Its times** are the item's timeline (§7).
- **Together:** `together` is the time that all items' estimates have in common, once from `best` and once from `firm`; empty means that they can't be from one moment, which is no contradiction for an event that lasted. `apart_from` names the pairs whose `best` estimates have nothing in common. `spread_m` is the distance between the two confirmed locations that are farthest apart. Videos are not aligned with each other.
- The event's own `date`, `startDate`, `endDate` and `location` are shown as stated and compared with nothing.

## 9. Copies and who posted them first

The first-uploader finder (INV-010, `heimdall_fusion::copies`) lists where the case has seen an image or video and who posted it there. It is computed on each call from reverse-search hits and downloads. Only an account the operator adds is stored, in the graph.

**A copy** is one post or one page. X, TikTok, Instagram, Telegram, Facebook, Bluesky and Threads posts are recognised by their number, so two addresses of one post are one copy; any other page is known by its canonical URL (§3). Frames and crops count for their original, as in §7. How the case knows that it is a copy (`match`):

| `match` | Meaning |
|---------|---------|
| `same_file` | The case's file was downloaded there |
| `exact` | A search engine calls it an exact match |
| `looks_same` | A page of a fused group (04 §5.5) that holds an exact match, or whose thumbnail has the searched picture's pHash within `fusion.phash_max_distance`; or another download that looks the same: an image with nearly that pHash, a video that shares at least half the keyframes of the shorter one (and two). Nearly flat pictures, such as black frames, are not compared |

**Dates.** A copy keeps the earliest date of each kind:

| Kind | From | Verified |
|------|------|----------|
| `platform` | The platform's time of the post, from a `MediaItem` | yes |
| `post_id` | The post's number: X, TikTok and Instagram build the time into it. TikTok's and Instagram's is up to a minute and a half before the post in the posts checked, which fits the start of the upload | yes |
| `crawl` | The day a search engine's crawler found the picture there (TinEye) | yes; the copy can be older |
| `page` | The page's own date, passed on by an engine or the generic extractor | no |

Each has the first and last moment it can mean (`from`, `until`), with a day or a time without a zone widened as in §7.

**The order** is by the latest moment of the earliest verified date: by then the copy was certainly there. Copies with only a page's date follow, then those without a date. `may_be_earlier` marks a copy that ranks after the first but has a date that leaves room for it to be older, such as a day against a time on that day, or a page that dates itself before the first post. The first copy is the earliest the case knows, not proof that there was none before.

**The account** is the one the platform names as the poster (`confirmed`), else the one in the post's address. X shows a post under any name, and a repost's download names the account that posted the media first, so the platform's word comes before the address. A page that no platform stands behind has no account.

**In the graph**, adding an account writes the statements of the adapter that found it, citing its run and evidence: a `UserAccount` (`service`, `username`, `name`, `sourceUrl`), and an `UnknownLink` with role `posted` from it to the media's `Image` or `Video` (created if the case has none), with the post's address as `sourceUrl` and its verified time as `date`. The link says that the account posted the media, not that it was first; the dates of the links tell the order, also after an older copy turns up.

## 10. Asking the graph

The one query over entities (GRAPH-011, `heimdall_explore`, [ADR-0056](adr/0056-one-typed-query-over-the-graph.md)) is data: a set of entities is found by tests, named one by one, or saved. The tests and their fields are in the [crate's README](../crates/heimdall-explore/README.md) and in the OpenAPI document. The rules that every reader of the graph can rely on:

- **What counts.** Only live statements (not retracted, no proposal of a model) say something about an entity. One without any isn't found, whichever way it is asked for. A merged entity is found as its root, with the statements of the whole cluster.
- **One value, one statement.** Property, value, source, evidence, confidence and time in one test are true of the same statement.
- **Comparing.** `is` compares `value_norm` by the §3 rules, and the cleaned value where there is none (long text). `contains` and `starts_with` ignore case.
- **Dates.** A date stands for the whole time it can mean: `1980` is the year. It is in a range when all of that time is, or with `maybe` when some of it is. `first_seen` and `last_seen` are Heimdall's own times and exact; a day means the day in UTC.
- **Marks** ([12 §6](12-ui-design.md)). `needs_you`: an open merge suggestion names it. `not_checked`: it has a proposed value. `checked`: the operator stated a value or accepted one; a value that only an import states doesn't count (`import_only`). `ruled_out`: the operator turned a proposed value down. Retracted statements give no mark.
- **Links** are `graph.edge`: both ends are roots, and a link from an entity to itself (after a merge) doesn't count. Links never leave a case.
- **Open starts.** A saved set can leave open what it starts from (`start`). It is then a search and not yet a set: it finds nothing until a `run` says what it starts from.
- **Chains** (GRAPH-012). Two entities are linked by a relationship, by a property that names an entity, by the same value in one case (`value_norm`, in a property whose values belong to few), or by a strong match across cases (GRAPH-006), which is computed and never stored. A chain goes through entities with a live statement, through none twice, and never through a relationship's own entity or a hub: a thing with more links, or a value with more holders, than the search allows (100 unless it says otherwise).

### 10.1 One thing across cases, and past dates

`GET /api/entities/{id}/across` (GRAPH-013, `heimdall_explore::across`) is computed on each read. Nothing is merged and cases share no rows.

- **What is one thing.** The entity's cluster, what matches it in other cases (§4), and what matches those in turn. Each has to fit the entity asked for as well: not stated or kept apart from it, of a schema that fits, and by an email only while the strong identifiers don't differ. So two entities of one case can be part of one thing by way of another case; the page shows both.
- **Values.** Equal by the §3 rules, each with every live statement that says it: case, source, run, evidence, and since when. A property that can have only one true value (birth date, registration number, IMO number and the like) is marked when its values can't all be right. A date agrees with a more exact one inside it.
- **On a past date.** What Heimdall had in its graph then, not what was true then: statements first said by then and not yet retracted, proposals accepted by then, merges and words that stood then. A day means its end in UTC. A statement split off counts from the split.
- **What changed since** compares that date with now: entities that joined or left, values with the statements that came or went, links, notes. What came and went in between isn't in it.
- **What isn't kept,** so a past date can't show it: the earlier text of an edited note (shown as it is now, and marked), a deleted note, when a statement was last seen before that date (left empty), and a decision on proposals that was undone (its proposals read as undecided all along; the audit log has both). For decisions made before migration `0029`, the time of a decided proposal is taken from the audit log, and a pair counts as kept apart from when it was last decided.

## 11. Sanctions and PEP screening

`heimdall-sanctions` (INV-006) holds the people and organisations of a case against OpenSanctions' `sanctions` and `peps` collections, which it keeps in Postgres (§4, `sanctions`). The names of a case never leave the machine. A screening is computed on each call and stores nothing: a match is a hint for the operator, not a statement in the graph.

**Loading.** `heimdall datasets refresh opensanctions` loads the collections the first time (10 §2). After that the default worker looks for newer versions every night at 04:23 UTC: `sanctions` daily, the much larger `peps` once a week, and one whose last refresh failed at the next night. The index names the version, size and checksum; the file is fetched only when they differ from what is loaded, goes on where a broken connection left off, and is checked against size and checksum. It is compared with the stored rows, and only the differences are written, in one transaction per collection. A refresh that fails keeps the old list and its error is shown with every screening. An empty list is refused. Each load is in the audit log (`sanctions.load`, with version and checksum).

**What is kept.** People, companies and other organisations that the collection lists (a target, or marked with a risk topic), with their designations. Ships, aircraft, addresses and people only named as relatives are left out.

**Who is screened.** Entities whose schema is a `Person` or `LegalEntity` (`Company`, `Organization`, …), with their live statements: names, identifiers, birth dates, countries and genders, those of merged entities included, without AI proposals that weren't accepted. A person is only compared with people, an organisation with organisations; `LegalEntity`, which can be either, with both.

**Candidates** share an identifier, the whole name, or the keys of two words of a name: its first three letters or its sound. A single word is not enough.

**The score** is between 0 and 1; matches from 0.7 are shown (`min_score`).

- *Names* are compared word by word in any order, without case, accents, punctuation, titles and company forms, in Latin letters: Cyrillic is written as English does it, and spellings of one sound (`Mohammed`, `Muhammad`) are close, if they also share at least half their letters (`Reid` isn't `Ruth`). Common business words (`trading`, `bank`) weigh less than the telling ones. A word that only the listed name has costs little, one that only the case's name has costs more. One word in common gives at most 0.6, and so does a name of one word under six letters that isn't the same (`Dias`, `DIS`). A weak alias counts only when it is the same, with 0.8. Other alphabets (Arabic, Chinese) meet only names in the same script.
- *An identifier in common* (register, tax or passport number, LEI) gives 0.95. A number other than an LEI doesn't count without a country in common, nor between two organisations whose LEIs differ (the rule entities merge by, §5). For organisations in the United Arab Emirates, Canada, Germany and the United States it gives 0.7, because their registers are kept by state or court and numbers repeat.
- *Beside the name*: the same full birth date +0.05, another year −0.25, the same year and another day −0.1; no country in common −0.1; another gender −0.2; other numbers in the names (`Plant 5`, `Plant 6`) −0.3; another LEI −0.3. What one side doesn't say changes nothing.

Each match says which two names fit, what moved the score, the risk topics (`sanction`, `role.pep`, …), positions, designations and the source lists.

## 12. Reference shelf

The reference shelf (INV-011, [ADR-0066](adr/0066-a-public-dataset-is-a-shelf-beside-the-cases.md), `heimdall_sanctions::reference`) keeps large public datasets in Postgres (§4, `reference`), beside the cases: any that is published as FollowTheMoney lines, with an index like OpenSanctions'. The first is the ICIJ Offshore Leaks. The names of a case never leave the machine, and a search writes nothing.

**Loading** is as in §11: once by hand (`heimdall datasets refresh reference`, 10 §2), then by the default worker, which asks each publisher once a week. Records and links of a schema Heimdall doesn't know are skipped, as are links that name no record. Lists are kept up to 100 values and texts up to 2,000 characters. Each load is in the audit log (`reference.load`).

**Matching** has the candidates and the score of §11, for the same kinds of entity. Matches from 0.8 are shown, not 0.7: most of these records have a name and a country and nothing else, so what scores less is nearly always somebody else. A record of schema `LegalEntity` may be a person or an organisation and is compared with both.

Each match comes with what the dataset says of it, its page at the publisher and up to 10 of its links, each with the other end, that one's page, the role and the dates. `in_case` is the entity it is in the case, if it was added.

The case overview leaves out entities that hold a record added from the shelf, because they would all be found again.

**Adding a record** copies it, up to 200 of its links and the records at their other ends, with their addresses. The copy is an entity stream (§5.1), kept as evidence of the case (`origin` `download`, `source_url` the publisher's file, `transform` with dataset, version, day and record), and loaded as an import of kind `reference` with the dataset as its source name. So:

- every value cites the file, and one undo takes the record out again;
- a record has one id in a case, whichever neighbour brought it, and adding it twice changes nothing;
- it merges with an entity of the case only by the rules of §3 and §5, and otherwise may be suggested as the same.

Links beyond the 200 and links whose other end the dataset doesn't have are left out and counted.

## 13. What else was here

`heimdall-nearby` (GEO-030, [ADR-0057](adr/0057-what-else-was-here-says-how-sure-each-hit-is.md)) answers for a point with a radius (1 m to 100 km) or an area (at most 400 km wide and high), and a window of at most 28 days. It is computed on each call and stores nothing but the job that asks the outside sources.

**Each hit says two things apart:** whether it was in the place (`in_place`) and in the window (`in_window`). `inside`: also with all of its error. `maybe`: with its error it can have been there, or the source doesn't say how exact it is and what it says lies inside. What can't have been there isn't a hit.

| What | Its place, and how far off | Its time |
|------|---------------------------|----------|
| Aircraft and ships of the collector, aircraft of the archive | Sent by itself: 100 m. Worked out by receivers or radar: 1 km. On the straight line between two positions: that, and half the way to the nearer one | First and last time in the place, to the second; the archive to 10 seconds |
| Ship activity (`geo_gfw`) | As the source says. "Somewhere in the searched area" counts only for the search that asked for this area | From and to, with the source's error |
| Conflict event (`geo_gdelt`) | The middle of the town it names: 10 km. One known only to a region or a country is left out and counted (`too_vague`) | The day of the news and the day before |
| Fire (`geo_firms`) | The pixel | The pass, and the minutes its strip took |
| Satellite scene (`geo_cdse`) | It covers the point, or part of the area | Sentinel-1 a minute; Sentinel-2 up to 40 minutes after its strip began |
| Image or video of a case | Its nearest confirmed location with that accuracy (100 m without one), else the coordinates in its file: 100 m | The windows of its best estimate (§7). Without a start it is `undated`: a `maybe`, unless it was known before the window began |

The 100 m, 1 km, 10 km and 40 minutes are Heimdall's assumptions, not the sources' words. Results of earlier runs count whatever they were asked, each thing once (the newest); one that is more than 50 km off is left out and counted.

**Between two positions** something was on a straight line while they are close in time: 2 minutes for an aircraft, 10 for a ship, and longer while it lay still. After a longer gap nobody knows where it was, and it isn't guessed. In the place again within 15 minutes is one visit.

**Who stayed near whom** (`heimdall_collector::near::meetings`). Every minute each track is put where it was. A pair counts while it is within `within_m`, no more than 600 m apart in height, and its middle is in the place; three minutes apart or unheard don't end it. It has to last `minutes`, and to begin while at least one of the two moves: ships side by side all along didn't meet. Pairs that lay still for most of it (`still`) come last. Positions say that they were near, not that anything passed between them.

**A source is never silent.** `empty` is said only by one that was asked and reaches the place and the time. The collector is `not_covered` where none of the operator's areas reaches the place. An outside source that is off, has no key or starts later is `not_asked`, with the reason; a list that is full, or cut, is `incomplete`.

**Adding a hit to a case** (`frontend/src/features/nearby/add.ts`) goes through the evidence and entity routes, as the operator's statements. Each step finds what an earlier try left, so a failed one can be done again without doubles:

1. The file. A result of this case has its evidence there. One of another case is copied from it and has to keep its SHA-256. Positions the collector stored, and results without evidence, are written to a JSON file with the question, the hit and the track, and uploaded.
2. A `Document` for the file (`Image` or `Video` for a case's media), found by `contentHash`. A satellite scene ends here too: its `Document` has the scene's address and date, and is found by `sourceUrl`.
3. What it is. An aircraft or a ship is an `HdAirplane` or a `Vessel`, the one the case has when the ICAO address, IMO number or MMSI is the same, and an `HdAppearsIn` to the document with the times, the place and how sure both are. A conflict event is an `HdConflictEvent` (the same entity as the source's own) and a fire an `Event`, with the document as `proof`. `recordId` names the hit, with the start of the visit for what moves; by it the page knows what the case has.
