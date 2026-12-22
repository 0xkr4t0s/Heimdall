-- Vessels and their position series (card W3.4; GEO-002, NFR-010; ADR-0063).
--
-- Laid out as the aircraft series of migration 0018: every position kept goes to
-- `geo.vessel_position`, the first one of each sampling interval to `geo.vessel_sample` too, and the
-- first table is dropped by age. Watched vessels are rows of `geo.watch` with `kind = 'vessel'`.

-- What a vessel last said it is. One row per MMSI heard. The crew types these fields in, so any of
-- them can be missing or wrong.
CREATE TABLE geo.vessel (
    mmsi integer NOT NULL,
    name character varying(20),
    callsign character varying(7),
    imo integer,
    ship_type smallint,
    length_m smallint,
    beam_m smallint,
    -- Of the current voyage: replaced as a whole, also by nothing.
    draught_m real,
    destination character varying(20),
    eta character varying(11),
    first_seen timestamp with time zone NOT NULL,
    last_seen timestamp with time zone NOT NULL,
    CONSTRAINT pk_vessel PRIMARY KEY (mmsi)
);
CREATE INDEX ix_geo_vessel_imo ON geo.vessel USING btree (imo);

-- `method` is the kind of report (`class_a`, `class_b`, `long_range`), `nav_status` the AIS code.
-- `source` is the receiver or feed that heard it; what is before a colon is a row of `geo.ais_credit`.
CREATE TABLE geo.vessel_position (
    ts timestamp with time zone NOT NULL,
    lat double precision NOT NULL,
    lon double precision NOT NULL,
    mmsi integer NOT NULL,
    sog_kt real,
    cog_deg real,
    heading_deg smallint,
    nav_status smallint,
    method text NOT NULL,
    source text NOT NULL,
    CONSTRAINT pk_vessel_position PRIMARY KEY (mmsi, ts)
);
CREATE INDEX ix_geo_vessel_position_ts ON geo.vessel_position USING btree (ts);

-- The same row, with the start of its sampling interval.
CREATE TABLE geo.vessel_sample (
    bucket timestamp with time zone NOT NULL,
    ts timestamp with time zone NOT NULL,
    lat double precision NOT NULL,
    lon double precision NOT NULL,
    mmsi integer NOT NULL,
    sog_kt real,
    cog_deg real,
    heading_deg smallint,
    nav_status smallint,
    method text NOT NULL,
    source text NOT NULL,
    CONSTRAINT pk_vessel_sample PRIMARY KEY (mmsi, bucket)
);
CREATE INDEX ix_geo_vessel_sample_bucket ON geo.vessel_sample USING btree (bucket);

-- Who to credit for stored positions, by the kind of source, as the network last said it.
CREATE TABLE geo.ais_credit (
    source_kind character varying(64) NOT NULL,
    license character varying(200) NOT NULL,
    attribution character varying(500) NOT NULL,
    CONSTRAINT pk_ais_credit PRIMARY KEY (source_kind)
);

DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'timescaledb') THEN
    PERFORM create_hypertable('geo.vessel_position', 'ts',
                              chunk_time_interval => INTERVAL '1 day', create_default_indexes => false);
    PERFORM create_hypertable('geo.vessel_sample', 'bucket',
                              chunk_time_interval => INTERVAL '30 days', create_default_indexes => false);
    IF current_setting('timescaledb.license', true) = 'timescale' THEN
      ALTER TABLE geo.vessel_position SET (timescaledb.compress,
        timescaledb.compress_segmentby = 'mmsi', timescaledb.compress_orderby = 'ts');
      ALTER TABLE geo.vessel_sample SET (timescaledb.compress,
        timescaledb.compress_segmentby = 'mmsi', timescaledb.compress_orderby = 'bucket');
    END IF;
  END IF;
END $$;

-- The functions of migration 0018, for both pairs of tables. Replacing them keeps their grants.

CREATE OR REPLACE FUNCTION geo.drop_positions_before(cutoff timestamp with time zone) RETURNS bigint
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
  series text;
  gone bigint;
  total bigint := 0;
BEGIN
  FOREACH series IN ARRAY ARRAY['aircraft_position', 'vessel_position'] LOOP
    IF geo.is_hypertable(series) THEN
      SELECT count(*) INTO gone
        FROM drop_chunks(format('geo.%I', series)::regclass, older_than => cutoff);
    ELSE
      EXECUTE format('DELETE FROM geo.%I WHERE ts < $1', series) USING cutoff;
      GET DIAGNOSTICS gone = ROW_COUNT;
    END IF;
    total := total + gone;
  END LOOP;
  RETURN total;
END $$;

CREATE OR REPLACE FUNCTION geo.compress_next_chunk(cutoff timestamp with time zone) RETURNS boolean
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
     AND c.hypertable_name IN ('aircraft_position', 'aircraft_sample', 'vessel_position', 'vessel_sample')
     AND c.range_end <= cutoff
   ORDER BY c.range_end
   LIMIT 1;
  IF chunk IS NULL THEN
    RETURN false;
  END IF;
  PERFORM compress_chunk(chunk, if_not_compressed => true);
  RETURN true;
END $$;

CREATE OR REPLACE FUNCTION geo.series_bytes(name text) RETURNS bigint
    LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
  IF name NOT IN ('aircraft_position', 'aircraft_sample', 'vessel_position', 'vessel_sample') THEN
    RAISE EXCEPTION 'no position series %', name;
  END IF;
  IF geo.is_hypertable(name) THEN
    RETURN COALESCE(hypertable_size(format('geo.%I', name)::regclass), 0);
  END IF;
  RETURN pg_total_relation_size(format('geo.%I', name)::regclass);
END $$;
