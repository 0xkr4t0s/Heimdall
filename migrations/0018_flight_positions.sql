-- Areas of interest, watches and the aircraft position series (card W3.3; GEO-001, NFR-010; ADR-0053).
--
-- The collector writes every position it keeps to `geo.aircraft_position` and the first one of each
-- sampling interval to `geo.aircraft_sample` too, in the same transaction. The first is dropped after
-- the retention period, the second is kept.
--
-- Where TimescaleDB is installed (deploy/postgres/init) both are hypertables, so old positions go as
-- whole chunks and settled chunks are compressed. Without it (a plain test Postgres) they are
-- ordinary tables with the same columns and keys, and every query works alike.
CREATE SCHEMA geo;

CREATE TABLE geo.aoi (
    id character varying(26) NOT NULL,
    case_id character varying(26),
    name character varying(200) NOT NULL,
    geom geometry(Polygon,4326) NOT NULL,
    active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_aoi PRIMARY KEY (id),
    CONSTRAINT fk_aoi_case_id_case FOREIGN KEY (case_id) REFERENCES core."case"(id) ON DELETE CASCADE
);
CREATE INDEX ix_geo_aoi_case_id ON geo.aoi USING btree (case_id);

-- `vessel` and `mmsi` are for ship tracking (W3.4).
CREATE TABLE geo.watch (
    id character varying(26) NOT NULL,
    case_id character varying(26),
    kind character varying(10) NOT NULL,
    id_type character varying(12) NOT NULL,
    identifier character varying(12) NOT NULL,
    label character varying(200) DEFAULT ''::character varying NOT NULL,
    active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_watch PRIMARY KEY (id),
    CONSTRAINT fk_watch_case_id_case FOREIGN KEY (case_id) REFERENCES core."case"(id) ON DELETE CASCADE,
    CONSTRAINT ck_watch_identifier CHECK (
        (kind = 'aircraft' AND id_type IN ('icao24', 'registration', 'callsign'))
        OR (kind = 'vessel' AND id_type = 'mmsi'))
);
CREATE INDEX ix_geo_watch_case_id ON geo.watch USING btree (case_id);
-- One watch per aircraft in a case, and one outside any case.
CREATE UNIQUE INDEX uq_watch_identifier ON geo.watch USING btree (id_type, identifier, (COALESCE(case_id, '')));

-- What the sources say an aircraft is. One row per transponder address seen.
CREATE TABLE geo.aircraft (
    icao24 character varying(7) NOT NULL,
    registration character varying(16),
    type_code character varying(8),
    military boolean DEFAULT false NOT NULL,
    callsign character varying(8),
    first_seen timestamp with time zone NOT NULL,
    last_seen timestamp with time zone NOT NULL,
    CONSTRAINT pk_aircraft PRIMARY KEY (icao24)
);
CREATE INDEX ix_geo_aircraft_registration ON geo.aircraft USING btree (registration);
CREATE INDEX ix_geo_aircraft_callsign ON geo.aircraft USING btree (callsign);

-- `icao24` starts with `~` for an address that isn't an ICAO one. `method` is how the position was
-- made (`adsb_icao`, `mlat`, `tisb_other`, ...). The altitude is null on the ground.
CREATE TABLE geo.aircraft_position (
    ts timestamp with time zone NOT NULL,
    lat double precision NOT NULL,
    lon double precision NOT NULL,
    alt_baro_ft integer,
    gs_kt real,
    track_deg real,
    on_ground boolean NOT NULL,
    icao24 text NOT NULL,
    callsign text,
    squawk text,
    method text,
    source text NOT NULL,
    CONSTRAINT pk_aircraft_position PRIMARY KEY (icao24, ts)
);
CREATE INDEX ix_geo_aircraft_position_ts ON geo.aircraft_position USING btree (ts);

-- The same row, with the start of its sampling interval.
CREATE TABLE geo.aircraft_sample (
    bucket timestamp with time zone NOT NULL,
    ts timestamp with time zone NOT NULL,
    lat double precision NOT NULL,
    lon double precision NOT NULL,
    alt_baro_ft integer,
    gs_kt real,
    track_deg real,
    on_ground boolean NOT NULL,
    icao24 text NOT NULL,
    callsign text,
    squawk text,
    method text,
    source text NOT NULL,
    CONSTRAINT pk_aircraft_sample PRIMARY KEY (icao24, bucket)
);
CREATE INDEX ix_geo_aircraft_sample_bucket ON geo.aircraft_sample USING btree (bucket);

DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'timescaledb') THEN
    PERFORM create_hypertable('geo.aircraft_position', 'ts',
                              chunk_time_interval => INTERVAL '1 day', create_default_indexes => false);
    PERFORM create_hypertable('geo.aircraft_sample', 'bucket',
                              chunk_time_interval => INTERVAL '30 days', create_default_indexes => false);
    -- Compression is in TimescaleDB's community edition, not in its Apache one.
    IF current_setting('timescaledb.license', true) = 'timescale' THEN
      ALTER TABLE geo.aircraft_position SET (timescaledb.compress,
        timescaledb.compress_segmentby = 'icao24', timescaledb.compress_orderby = 'ts');
      ALTER TABLE geo.aircraft_sample SET (timescaledb.compress,
        timescaledb.compress_segmentby = 'icao24', timescaledb.compress_orderby = 'bucket');
    END IF;
  END IF;
END $$;

-- Dropping and compressing chunks takes the table's owner, and the collector runs as the runtime
-- role, so it does both through these functions.

CREATE FUNCTION geo.is_hypertable(name text) RETURNS boolean
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'timescaledb') THEN
    RETURN false;
  END IF;
  RETURN EXISTS (SELECT 1 FROM timescaledb_information.hypertables h
                 WHERE h.hypertable_schema = 'geo' AND h.hypertable_name = name);
END $$;

-- Removes positions older than `cutoff`: the chunks that lie wholly before it, or the rows of a plain
-- table. Returns how many chunks or rows went. The samples stay.
CREATE FUNCTION geo.drop_positions_before(cutoff timestamp with time zone) RETURNS bigint
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
  gone bigint;
BEGIN
  IF geo.is_hypertable('aircraft_position') THEN
    SELECT count(*) INTO gone FROM drop_chunks('geo.aircraft_position', older_than => cutoff);
  ELSE
    DELETE FROM geo.aircraft_position WHERE ts < cutoff;
    GET DIAGNOSTICS gone = ROW_COUNT;
  END IF;
  RETURN gone;
END $$;

-- Compresses the next chunk of either series that ended before `cutoff` and isn't compressed yet.
-- Returns whether there was one; the caller asks again, so each chunk is a transaction of its own.
CREATE FUNCTION geo.compress_next_chunk(cutoff timestamp with time zone) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
  chunk regclass;
BEGIN
  IF NOT geo.is_hypertable('aircraft_position')
     OR current_setting('timescaledb.license', true) IS DISTINCT FROM 'timescale' THEN
    RETURN false;
  END IF;
  SELECT format('%I.%I', c.chunk_schema, c.chunk_name)::regclass INTO chunk
    FROM timescaledb_information.chunks c
   WHERE c.hypertable_schema = 'geo' AND NOT c.is_compressed
     AND c.hypertable_name IN ('aircraft_position', 'aircraft_sample') AND c.range_end <= cutoff
   ORDER BY c.range_end
   LIMIT 1;
  IF chunk IS NULL THEN
    RETURN false;
  END IF;
  PERFORM compress_chunk(chunk, if_not_compressed => true);
  RETURN true;
END $$;

-- Bytes on disk of each series, indexes and compressed chunks included.
CREATE FUNCTION geo.series_bytes(name text) RETURNS bigint
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
  IF name NOT IN ('aircraft_position', 'aircraft_sample') THEN
    RAISE EXCEPTION 'no position series %', name;
  END IF;
  IF geo.is_hypertable(name) THEN
    RETURN COALESCE(hypertable_size(format('geo.%I', name)::regclass), 0);
  END IF;
  RETURN pg_total_relation_size(format('geo.%I', name)::regclass);
END $$;

REVOKE ALL ON ALL FUNCTIONS IN SCHEMA geo FROM PUBLIC;

-- The runtime role, as in the baseline.
DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'heimdall_app') THEN
    GRANT USAGE ON SCHEMA geo TO heimdall_app;
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA geo TO heimdall_app;
    GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA geo TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA geo GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA geo GRANT USAGE, SELECT ON SEQUENCES TO heimdall_app;
  END IF;
END $$;
