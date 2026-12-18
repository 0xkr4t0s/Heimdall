-- What a Heimdall database looks like, as lines of text: one query per kind of object, each returning
-- one text column in a fixed order. `scripts/rust_parity/store_fixtures.py` runs these against a
-- database Alembic built and writes `fixtures/schema.json`; `tests/parity.rs` runs them against a
-- database the baseline migration built and compares (ADR-0045).
--
-- Run with an empty search_path, so every name comes out schema-qualified. The bookkeeping tables of
-- the two migration tools (core.alembic_version, public._sqlx_migrations) are left out.

-- name: extensions
SELECT format('%s in %s', e.extname, n.nspname)
FROM pg_catalog.pg_extension e
JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
WHERE e.extname IN ('pg_trgm', 'postgis')
ORDER BY 1;

-- name: schemas
SELECT format(
    '%s owner=%s acl=%s',
    n.nspname,
    pg_catalog.pg_get_userbyid(n.nspowner),
    (SELECT pg_catalog.string_agg(a::text, ',' ORDER BY a::text) FROM pg_catalog.unnest(n.nspacl) a)
)
FROM pg_catalog.pg_namespace n
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
ORDER BY 1;

-- name: stray_relations
-- Nothing of ours lives outside the five schemas: relations elsewhere that are neither an
-- extension's nor in a schema an extension made (PostGIS, and TimescaleDB where it is installed).
SELECT format('%s.%s kind=%s', n.nspname, c.relname, c.relkind)
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname NOT IN ('core', 'jobs', 'evidence', 'graph', 'geoint', 'information_schema')
  AND n.nspname !~ '^pg_'
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
  AND NOT (n.nspname = 'public' AND c.relname = '_sqlx_migrations')
  AND NOT EXISTS (
      SELECT 1 FROM pg_catalog.pg_depend d
      WHERE d.deptype = 'e'
        AND (
            (d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid)
            OR (d.classid = 'pg_catalog.pg_namespace'::regclass AND d.objid = n.oid)
        )
  )
ORDER BY 1;

-- name: tables
SELECT format(
    '%s.%s kind=%s owner=%s persistence=%s row_security=%s options=%s acl=%s comment=%s',
    n.nspname,
    c.relname,
    c.relkind,
    pg_catalog.pg_get_userbyid(c.relowner),
    c.relpersistence,
    c.relrowsecurity,
    c.reloptions,
    (SELECT pg_catalog.string_agg(a::text, ',' ORDER BY a::text) FROM pg_catalog.unnest(c.relacl) a),
    pg_catalog.obj_description(c.oid, 'pg_class')
)
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND NOT (n.nspname = 'core' AND c.relname = 'alembic_version')
ORDER BY 1;

-- name: columns
-- `pos` is the column's place among the live columns, so a table built in one statement and a table
-- that grew by ALTER TABLE compare equal when their columns are in the same order.
SELECT format(
    '%s.%s.%s pos=%s type=%s not_null=%s default=%s identity=%s generated=%s collation=%s acl=%s comment=%s',
    n.nspname,
    c.relname,
    a.attname,
    pg_catalog.row_number() OVER (PARTITION BY c.oid ORDER BY a.attnum),
    pg_catalog.format_type(a.atttypid, a.atttypmod),
    a.attnotnull,
    pg_catalog.pg_get_expr(d.adbin, d.adrelid),
    a.attidentity,
    a.attgenerated,
    CASE WHEN a.attcollation <> t.typcollation THEN a.attcollation::regcollation::text END,
    (SELECT pg_catalog.string_agg(x::text, ',' ORDER BY x::text) FROM pg_catalog.unnest(a.attacl) x),
    pg_catalog.col_description(c.oid, a.attnum)
)
FROM pg_catalog.pg_attribute a
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
  AND a.attnum > 0
  AND NOT a.attisdropped
  AND NOT (n.nspname = 'core' AND c.relname = 'alembic_version')
ORDER BY n.nspname, c.relname, a.attnum;

-- name: constraints
SELECT format(
    '%s.%s %s type=%s validated=%s: %s',
    n.nspname,
    c.relname,
    k.conname,
    k.contype,
    k.convalidated,
    pg_catalog.pg_get_constraintdef(k.oid)
)
FROM pg_catalog.pg_constraint k
JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND NOT (n.nspname = 'core' AND c.relname = 'alembic_version')
ORDER BY 1;

-- name: indexes
SELECT format(
    '%s valid=%s ready=%s clustered=%s replica_identity=%s',
    pg_catalog.pg_get_indexdef(i.indexrelid),
    i.indisvalid,
    i.indisready,
    i.indisclustered,
    i.indisreplident
)
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class c ON c.oid = i.indrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND NOT (n.nspname = 'core' AND c.relname = 'alembic_version')
ORDER BY 1;

-- name: sequences
SELECT format(
    '%s.%s type=%s start=%s increment=%s min=%s max=%s cache=%s cycle=%s owner=%s acl=%s owned_by=%s',
    n.nspname,
    c.relname,
    pg_catalog.format_type(s.seqtypid, NULL),
    s.seqstart,
    s.seqincrement,
    s.seqmin,
    s.seqmax,
    s.seqcache,
    s.seqcycle,
    pg_catalog.pg_get_userbyid(c.relowner),
    (SELECT pg_catalog.string_agg(a::text, ',' ORDER BY a::text) FROM pg_catalog.unnest(c.relacl) a),
    (
        SELECT format('%s.%s (%s)', d.refobjid::regclass, a.attname, d.deptype)
        FROM pg_catalog.pg_depend d
        JOIN pg_catalog.pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
        WHERE d.classid = 'pg_catalog.pg_class'::regclass
          AND d.objid = c.oid
          AND d.refclassid = 'pg_catalog.pg_class'::regclass
          AND d.deptype IN ('a', 'i')
    )
)
FROM pg_catalog.pg_sequence s
JOIN pg_catalog.pg_class c ON c.oid = s.seqrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
ORDER BY 1;

-- name: functions
SELECT format(
    '%s owner=%s acl=%s%s%s',
    p.oid::regprocedure,
    pg_catalog.pg_get_userbyid(p.proowner),
    (SELECT pg_catalog.string_agg(a::text, ',' ORDER BY a::text) FROM pg_catalog.unnest(p.proacl) a),
    E'\n',
    pg_catalog.pg_get_functiondef(p.oid)
)
FROM pg_catalog.pg_proc p
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND p.prokind IN ('f', 'p')
ORDER BY 1;

-- name: triggers
SELECT format('%s enabled=%s', pg_catalog.pg_get_triggerdef(t.oid), t.tgenabled)
FROM pg_catalog.pg_trigger t
JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND NOT t.tgisinternal
ORDER BY 1;

-- name: default_privileges
SELECT format(
    'role=%s schema=%s objects=%s acl=%s',
    pg_catalog.pg_get_userbyid(d.defaclrole),
    n.nspname,
    d.defaclobjtype,
    (SELECT pg_catalog.string_agg(a::text, ',' ORDER BY a::text) FROM pg_catalog.unnest(d.defaclacl) a)
)
FROM pg_catalog.pg_default_acl d
JOIN pg_catalog.pg_namespace n ON n.oid = d.defaclnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
ORDER BY 1;

-- name: types
-- Enums, domains, ranges and stand-alone composite types. Heimdall has none; this keeps it so.
SELECT format('%s.%s kind=%s', n.nspname, t.typname, t.typtype)
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND (t.typtype IN ('e', 'd', 'r', 'm') OR (t.typtype = 'c' AND c.relkind = 'c'))
ORDER BY 1;

-- name: policies
SELECT format('%s.%s %s', n.nspname, c.relname, p.polname)
FROM pg_catalog.pg_policy p
JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
ORDER BY 1;

-- name: rules
SELECT pg_catalog.pg_get_ruledef(r.oid)
FROM pg_catalog.pg_rewrite r
JOIN pg_catalog.pg_class c ON c.oid = r.ev_class
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname IN ('core', 'jobs', 'evidence', 'graph', 'geoint')
  AND r.rulename <> '_RETURN'
ORDER BY 1;
