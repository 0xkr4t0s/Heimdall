-- The reference shelf (INV-011, card Q6): public datasets published as FollowTheMoney lines, kept whole and
-- apart from the cases. `heimdall-sanctions` writes them in one transaction per dataset, so a reader sees
-- the old edition or the new one, never a mix.
CREATE SCHEMA reference;

-- One row per loaded dataset. The rows of the other two tables carry its number, not its name: there are
-- millions of them.
CREATE TABLE reference.dataset (
    id smallint GENERATED ALWAYS AS IDENTITY,
    name character varying(64) NOT NULL,
    title text NOT NULL,
    publisher text,
    -- The publisher's version id of what is loaded, the day it was published, its address and SHA-1.
    version character varying(64) NOT NULL,
    published_on character varying(10),
    file_url text NOT NULL,
    checksum character varying(40) NOT NULL,
    -- How the rows were derived; a release that changes it reloads the same version.
    layout integer NOT NULL,
    records bigint NOT NULL,
    links bigint NOT NULL,
    loaded_at timestamp with time zone NOT NULL,
    -- The last time the publisher was asked, and why that failed if it did.
    checked_at timestamp with time zone NOT NULL,
    last_error text,
    CONSTRAINT pk_reference_dataset PRIMARY KEY (id),
    CONSTRAINT uq_reference_dataset_name UNIQUE (name)
);

-- The things of a dataset: people, companies, addresses.
CREATE TABLE reference.record (
    dataset_id smallint NOT NULL,
    id character varying(255) NOT NULL,
    schema character varying(80) NOT NULL,
    caption text NOT NULL,
    properties jsonb NOT NULL,
    -- What the matcher looks people and organisations up by; empty for anything else.
    name_keys text[] NOT NULL,
    identifiers text[] NOT NULL,
    -- Tells an unchanged row at the next load.
    content_hash bigint NOT NULL,
    CONSTRAINT pk_reference_record PRIMARY KEY (dataset_id, id),
    CONSTRAINT fk_reference_record_dataset FOREIGN KEY (dataset_id)
        REFERENCES reference.dataset(id) ON DELETE CASCADE
);

CREATE INDEX ix_reference_record_name_keys ON reference.record USING gin (name_keys);
CREATE INDEX ix_reference_record_identifiers ON reference.record USING gin (identifiers);

-- What the dataset says between them (an ownership, a directorship) or about one of them.
CREATE TABLE reference.link (
    dataset_id smallint NOT NULL,
    id character varying(255) NOT NULL,
    schema character varying(80) NOT NULL,
    -- Every record it names. One may be missing from the dataset.
    ends text[] NOT NULL,
    properties jsonb NOT NULL,
    content_hash bigint NOT NULL,
    CONSTRAINT pk_reference_link PRIMARY KEY (dataset_id, id),
    CONSTRAINT fk_reference_link_dataset FOREIGN KEY (dataset_id)
        REFERENCES reference.dataset(id) ON DELETE CASCADE
);

CREATE INDEX ix_reference_link_ends ON reference.link USING gin (ends);

-- Postgres's statistics, taken anew after a load. Until autovacuum gets there they say that the tables are
-- empty, and a search reads them whole. Only the owner of a table may do this.
CREATE FUNCTION reference.refresh_statistics() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
    AS $$
BEGIN
    ANALYZE reference.record, reference.link;
END
$$;
REVOKE ALL ON FUNCTION reference.refresh_statistics() FROM PUBLIC;

-- As the baseline does for its schemas.
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'heimdall_app') THEN
    GRANT USAGE ON SCHEMA reference TO heimdall_app;
    GRANT EXECUTE ON FUNCTION reference.refresh_statistics() TO heimdall_app;
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA reference TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA reference
      GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO heimdall_app;
  END IF;
END $$;
