-- Sanctions and PEP screening (INV-006, card W2.11): the OpenSanctions collections the operator
-- loaded, kept apart from the cases. `heimdall-sanctions` writes them in one transaction per
-- collection, so a reader sees the old list or the new one, never a mix.
CREATE SCHEMA sanctions;

-- One row per loaded collection (`sanctions`, `peps`).
CREATE TABLE sanctions.dataset (
    name character varying(64) NOT NULL,
    title text NOT NULL,
    -- OpenSanctions' version id of what is loaded, and the SHA-1 it publishes for the file.
    version character varying(64) NOT NULL,
    checksum character varying(40) NOT NULL,
    -- How the rows were derived; a release that changes it reloads the same version.
    layout integer NOT NULL,
    entities bigint NOT NULL,
    listings bigint NOT NULL,
    loaded_at timestamp with time zone NOT NULL,
    -- The last time OpenSanctions was asked, and why that failed if it did.
    checked_at timestamp with time zone NOT NULL,
    last_error text,
    CONSTRAINT pk_dataset PRIMARY KEY (name)
);

-- The people, companies and organisations of a collection.
CREATE TABLE sanctions.entity (
    dataset character varying(64) NOT NULL,
    id character varying(255) NOT NULL,
    schema character varying(80) NOT NULL,
    caption text NOT NULL,
    names text[] NOT NULL,
    -- Aliases the source itself calls weak, and abbreviations.
    weak_names text[] NOT NULL,
    birth_dates text[] NOT NULL,
    countries text[] NOT NULL,
    genders text[] NOT NULL,
    topics text[] NOT NULL,
    positions text[] NOT NULL,
    sources text[] NOT NULL,
    last_change character varying(32),
    -- What the matcher looks candidates up by: name keys and identifiers in their compared form.
    name_keys text[] NOT NULL,
    identifiers text[] NOT NULL,
    -- Tells an unchanged row at the next load.
    content_hash bigint NOT NULL,
    CONSTRAINT pk_entity PRIMARY KEY (dataset, id),
    CONSTRAINT fk_entity_dataset FOREIGN KEY (dataset) REFERENCES sanctions.dataset(name) ON DELETE CASCADE
);

CREATE INDEX ix_sanctions_entity_name_keys ON sanctions.entity USING gin (name_keys);
CREATE INDEX ix_sanctions_entity_identifiers ON sanctions.entity USING gin (identifiers);

-- Each designation of a listed entity: who listed it, under which programme, since when.
CREATE TABLE sanctions.listing (
    dataset character varying(64) NOT NULL,
    id character varying(255) NOT NULL,
    entity_id character varying(255) NOT NULL,
    authority text,
    program text,
    reason text,
    status text,
    start_date character varying(32),
    end_date character varying(32),
    source_url text,
    content_hash bigint NOT NULL,
    CONSTRAINT pk_listing PRIMARY KEY (dataset, id),
    CONSTRAINT fk_listing_entity FOREIGN KEY (dataset, entity_id)
        REFERENCES sanctions.entity(dataset, id) ON DELETE CASCADE
);

CREATE INDEX ix_sanctions_listing_entity ON sanctions.listing USING btree (dataset, entity_id);

-- As the baseline does for its schemas.
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'heimdall_app') THEN
    GRANT USAGE ON SCHEMA sanctions TO heimdall_app;
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA sanctions TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA sanctions
      GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO heimdall_app;
  END IF;
END $$;
