# 03 — Data Model & Entity Schema

Version 0.1 · 2026-10-03. Related: [ADR-0005](adr/0005-followthemoney-entity-schema.md), [ADR-0004](adr/0004-postgres-as-system-of-record.md).

## 1. Principles

1. **FollowTheMoney (FtM) is the entity vocabulary.** It's the schema used by OpenAleph, Aleph and OpenSanctions, so Heimdall can exchange data with them (GRAPH-008) and reuse importers. Use the `followthemoney` Python package as the source of truth for schema names and properties. Where this doc names an FtM schema or property, **verify it against the installed library version** (`model.get("Person")`) before relying on it.
2. **Statements, not rows.** An entity is the aggregate of *statements* (`entity_id`, `property`, `value`) that each carry provenance. Two adapters reporting different birth dates for a person keep both statements, and nothing is overwritten.
3. **Values are pivots.** Strongly typed property values (email, phone, domain, URL, IP, username) are first-class pivot points in the graph, even when they aren't separate entities.
4. **Case-scoped, cross-case aware.** Entities live in a case. Cross-case matches are found by fingerprint, not by sharing rows.

## 2. Entity schemata used

### 2.1 FtM core (as of followthemoney 3.x; verify the names)

| Domain | Schemata |
|--------|----------|
| Actors | `Person`, `Organization`, `Company`, `PublicBody`, `LegalEntity` |
| Online | `UserAccount` (platform account), `Page`/`Document` (captured pages), `Image`, `Video`, `Audio` |
| Assets / transport | `Vessel`, `Airplane`, `Vehicle` |
| Places / events | `Address`, `Event` |
| Relationships (interval schemata) | `Ownership`, `Directorship`, `Membership`, `Employment`, `Family`, `Associate`, `UnknownLink`, `Identification`, `Sanction` |
| Misc | `Note`, `Mention` |

### 2.2 Heimdall extension schemata

Defined in `backend/heimdall/graph/schema/heimdall.yml` and loaded into the FtM model at startup. They're namespaced with the `Hd` prefix to avoid clashing with future FtM names.

| Schema | Extends | Key properties | Strong identifier |
|--------|---------|----------------|-------------------|
| `HdDomain` | `Thing` | `name` (FQDN, lower-case, IDNA), `registrar`, `createdAt`, `expiresAt`, `nameservers` | `name` |
| `HdIpAddress` | `Thing` | `address`, `version`, `asn`, `asnOrg`, `country`, `hostingProvider` | `address` |
| `HdCertificate` | `Thing` | `sha256`, `serial`, `issuer`, `subject`, `sans[]`, `notBefore`, `notAfter`, `ctLogIds[]` | `sha256` |
| `HdDnsRecord` | interval (`Interest`) | `domain` → HdDomain, `rrtype`, `value`, `firstSeen`, `lastSeen`, `source` | (domain, rrtype, value) |
| `HdBreach` | `Thing` | `name`, `breachDate`, `dataClasses[]`, `source` | (source, name) |
| `HdWebResult` | `Thing` | `url`, `canonicalUrl`, `title`, `domain`, `firstSeen`, `engines[]`, `thumbnailPhash` | `canonicalUrl` |
| `HdMediaFrame` | `Image` | `sourceMedia` → Video, `offsetMs`, `phash` | (sourceMedia, offsetMs) |
| `HdOnionService` | `Thing` | `address` (v3 onion), `title` | `address` |
| `HdAreaOfInterest` | `Thing` | `name`, `geometry` (GeoJSON) | ULID |
| `HdConflictEvent` | `Event` | `source` (gdelt/acled), `sourceEventId`, `eventType`, `fatalities`, `location` | (source, sourceEventId) |

Relationship extensions: `HdResolvesTo` (HdDomain → HdIpAddress, interval), `HdUsesCertificate` (HdDomain → HdCertificate), `HdSameAvatar` (UserAccount ↔ UserAccount, from INV-003), `HdAppearsIn` (any entity → Image/Video/Page, i.e. "seen in this evidence").

If a needed concept is missing, add an `Hd*` schema to the YAML and to this table in the same PR.

## 3. Entity IDs and fingerprints

- **Entity ID:** `hd-` + SHA-1 of `(case_id, schema, strong identifier normalised)` for entities with a strong identifier, so the same thing emitted twice in a case gets the same ID. For entities without one, use a ULID-based ID (`hd-u-<ulid>`).
- **Fingerprint (cross-case):** SHA-1 of `(schema-family, strong identifier normalised)` without the case. It's stored on the entity and indexed, and used for GRAPH-006.
- **Normalisation rules** live in `graph/normalize.py` and are tested:

| Type | Rule |
|------|------|
| email | lower-case, trim, Unicode NFC. Do **not** strip `+tags` or Gmail dots for the ID; store a `emailCanonical` variant for matching. |
| domain | lower-case, strip trailing dot, IDNA-encode. Registrable domain via the Public Suffix List stored as `registrableDomain`. |
| URL | lower-case scheme and host; remove default ports, fragment and tracking params (`utm_*`, `fbclid`, `gclid`, `igshid`, `si`); sort query params; strip trailing slash except on the root. Result: `canonicalUrl`. |
| phone | E.164 via libphonenumber. |
| username | as found, plus `usernameCanonical` = lower-case. Strong ID = (platform, canonical). |
| IP | `ipaddress` compressed form. |
| vessel | IMO (7 digits) if known, otherwise MMSI (9 digits). |
| aircraft | ICAO 24-bit hex, lower-case. |
| company | (jurisdiction, registration number) or LEI. |

## 4. Relational schema (PostgreSQL)

Tables are grouped by Postgres schema. Columns shown are essentials; migrations are authoritative once they exist.

### `core`
```
case(id ulid pk, title, description, tags text[], status, noisy_actions bool, llm_policy, created_at, updated_at)
note(id, case_id fk, entity_id null, body_md, created_at, updated_at)
audit_log(id bigserial, ts, actor ['operator'|'system'|'adapter:<name>'], action, case_id, subject_type,
          subject_id, details jsonb, prev_hash, row_hash)   -- hash-chained, see 05
setting(key pk, value jsonb)                   -- e.g. adapter:<name> → {enabled, egress_route};
                                               --      canary:<name> → last canary outcome and failure streak (08 §5)
operator(id, username unique, password_hash, totp_secret, totp_last_counter, created_at)   -- one row (NFR-002)
session(token_hash pk, operator_id fk, csrf_token, created_at, last_seen_at)               -- 06 §5
```
`noisy_actions` (migration `0003`, M1.10) is the per-case switch for actions visible to third parties (06 §4), off by default.
A case can be hard-deleted only while it has no jobs or evidence (the foreign keys `RESTRICT`); after that it's archived instead, because evidence stays on record (EVD-007).

### `jobs`
```
job(id ulid, case_id, recipe, input jsonb, status, cancel_requested bool, created_at, started_at, finished_at)
adapter_run(id ulid, job_id, adapter, adapter_version, tool_version, config_hash, input jsonb, queue,
            status, error_class, error_message, egress_route, started_at, finished_at, attempts)
run_event(id bigserial, job_id, run_id null, ts, type, payload jsonb)   -- SSE log; run_id null for job-level events
run_result(id ulid, run_id, kind, payload jsonb)                 -- normalised adapter results (e.g. RevImgHit)
```

### `evidence`
```
item(sha256 pk-part, case_id pk-part, size, mime, original_name, captured_at, source_url, origin
     ['upload'|'capture'|'download'|'api'|'derived'], adapter, adapter_version, run_id,
     derived_from_sha256 null, transform jsonb null, phash bit(64) null, text_extracted tsvector null,
     archive_urls jsonb, deleted_at null, tombstone_reason null)
integrity_check(id, sha256, checked_at, ok bool, observed_sha256, detail)
```
`phash` (migration `0002`, M1.2) is filled at capture for every decodable image by `heimdall.core.imaging.phash` (ADR-0015), so near-duplicate queries run in the database as `bit_count(a # b)`. `text_extracted` is added by the M2 search migration. `archive_urls` maps an archive service to its copy, `{"internet_archive": {"url", "archived_at", "submitted_at"}, "archive_today": {...}}`; page captures record it on the bundle manifest (05 §2.6). It is metadata: the blob never changes.
Run statuses: `queued`, `running`, `needs_human`, `succeeded`, `failed`, `cancelled`. Job statuses follow CORE-003/004.
The blob itself is in the BlobStore at `sha256/<aa>/<bb>/<hash>`. The same blob may be referenced by several cases, with one row per case.

### `graph`
```
entity(id pk, case_id, schema, caption, fingerprint, merged_into null, created_at, updated_at)
statement(id bigserial, entity_id, case_id, prop, value text, value_norm text, lang null,
          origin ['adapter'|'operator'|'ai'], adapter null, run_id null, evidence_sha256 null,
          confidence real default 1.0, observed_at, first_seen, last_seen,
          ai_status null ['proposed'|'accepted'|'rejected'], retracted_at null)
merge_suggestion(id, case_id, entity_a, entity_b, reason, score, status)
merge_log(id, case_id, kept_id, merged_id, actor, ts, undone_at null)
```
- Relationships are entities of interval schemata (e.g. `Ownership` with `owner`/`asset` statements). Edges for graph queries are derived from statements whose property type is `entity`.
- A materialised view `graph.edge(case_id, source_id, target_id, rel_entity_id, schema)` is refreshed on write. Neighbourhood queries use recursive CTEs over it.
- `value_norm` is indexed (btree + trigram) for pivots ("all entities with this email").
- Statements with `ai_status='proposed'` are **excluded** from the graph view and from fusion until accepted (AI-001).

### `geo` (TimescaleDB hypertables + PostGIS)
```
aoi(id, case_id null, name, geom geometry(Polygon,4326), active, created_at)
watch(id, case_id null, kind ['aircraft'|'vessel'], identifier, label, active)
aircraft_position(ts timestamptz, icao24, callsign, lat, lon, alt_baro_ft, gs_kt, track_deg,
                  squawk, source, geom geometry(Point,4326))          -- hypertable on ts
vessel_position(ts, mmsi, lat, lon, sog_kt, cog_deg, heading, nav_status, source, geom) -- hypertable
vessel_static(mmsi pk, imo, name, callsign, ship_type, dim jsonb, updated_at)
conflict_event(source, source_event_id, ts, geom, event_type, payload jsonb)
imagery_scene(id, provider, collection, scene_id, datetime, cloud_cover, footprint geometry, assets jsonb)
```
Positions aren't entities. A track becomes evidence (a GeoJSON export, hashed) only when the operator saves it to a case, and the `Airplane`/`Vessel` entity links to that evidence.

### `monitors`
```
monitor(id, case_id, kind, params jsonb, schedule cron, last_run_at, active)
alert(id, monitor_id, case_id, ts, severity, title, payload jsonb, seen_at null)
```

## 5. Adapter output → graph

Adapters never write tables directly. They emit through `ctx.emit_entity(schema, props, evidence=..., confidence=...)`, which:

1. Normalises values (section 3) and computes the entity ID.
2. Writes statements with provenance (`adapter`, `run_id`, `evidence_sha256`, `observed_at`).
3. Queues entity-resolution checks (strong-ID auto-merge; weak-ID merge suggestions: same name + same birth date, same avatar phash, same display name + same location, etc.).

Raw normalised results (e.g. every reverse-image hit) go to `jobs.run_result`. Only what's worth keeping is promoted to the graph, either automatically (configured per adapter) or by the operator ("add to graph").

## 6. Confidence

`confidence` ∈ [0,1] per statement. Defaults:
- Authoritative registry / API structured field: 1.0
- Parsed from a page by a scraper: 0.8
- Username-enumeration hit without profile parsing: 0.6 (false positives are common)
- AI-extracted and accepted by the operator: 0.7; operator-entered: 1.0

The UI shows a dot whose shade reflects confidence, and filters on it.
