-- Monitors and alerts (ADR-0041, card W3.1; CORE-008, CORE-009).
--
-- A monitor is one adapter with one input, run again on a schedule. Each check is an ordinary job.
-- `item` holds what the checks have found so far, by the stable key its adapter's results have, so a
-- check can tell what is new, changed or gone. `alert` is what the operator is told; alerts also come
-- from the integrity check, which has no monitor and often no single case.
CREATE SCHEMA monitors;

CREATE TABLE monitors.monitor (
    id character varying(26) PRIMARY KEY,
    case_id character varying(26) NOT NULL REFERENCES core."case"(id) ON DELETE CASCADE,
    name character varying(200) NOT NULL,
    adapter character varying(60) NOT NULL,
    input jsonb NOT NULL,
    every_s integer NOT NULL CHECK (every_s >= 900),
    severity character varying(10) NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    active boolean DEFAULT true NOT NULL,
    -- Who paused it; null while it is active.
    paused_by character varying(10) CHECK (paused_by IN ('operator', 'system')),
    next_run_at timestamp with time zone NOT NULL,
    -- The check in flight.
    job_id character varying(26) REFERENCES jobs.job(id) ON DELETE SET NULL,
    last_job_id character varying(26) REFERENCES jobs.job(id) ON DELETE SET NULL,
    last_run_at timestamp with time zone,
    -- The last check that succeeded; null until the first one, which only records what is there.
    last_ok_at timestamp with time zone,
    -- Checks that failed since the last one that succeeded, and why the last of them did.
    failures integer DEFAULT 0 NOT NULL,
    error_class character varying(60),
    last_error text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CHECK (active = (paused_by IS NULL))
);

CREATE INDEX ix_monitors_monitor_case_id ON monitors.monitor USING btree (case_id);
CREATE INDEX ix_monitors_monitor_due ON monitors.monitor USING btree (next_run_at) WHERE active AND job_id IS NULL;
CREATE INDEX ix_monitors_monitor_job_id ON monitors.monitor USING btree (job_id) WHERE job_id IS NOT NULL;

CREATE TABLE monitors.item (
    monitor_id character varying(26) NOT NULL REFERENCES monitors.monitor(id) ON DELETE CASCADE,
    -- SHA-256 of the canonical JSON of the result's key fields.
    key character(64) NOT NULL,
    title text NOT NULL,
    url text,
    -- The fields whose change is reported, as last seen.
    watched jsonb NOT NULL,
    first_seen timestamp with time zone NOT NULL,
    last_seen timestamp with time zone NOT NULL,
    gone_at timestamp with time zone,
    PRIMARY KEY (monitor_id, key)
);

CREATE TABLE monitors.alert (
    id character varying(26) PRIMARY KEY,
    -- An alert outlives its monitor.
    monitor_id character varying(26) REFERENCES monitors.monitor(id) ON DELETE SET NULL,
    case_id character varying(26) REFERENCES core."case"(id) ON DELETE CASCADE,
    kind character varying(20) NOT NULL,
    severity character varying(10) NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    title text NOT NULL,
    payload jsonb DEFAULT '{}'::jsonb NOT NULL,
    -- A condition that lasts has one unseen alert, which is raised again instead of doubled.
    dedupe_key character varying(120),
    times integer DEFAULT 1 NOT NULL,
    ts timestamp with time zone DEFAULT now() NOT NULL,
    seen_at timestamp with time zone,
    -- The webhook (ADR-0041): when it was delivered, or when it is tried next and what went wrong.
    pushed_at timestamp with time zone,
    push_attempts integer DEFAULT 0 NOT NULL,
    push_after timestamp with time zone DEFAULT now() NOT NULL,
    push_error text
);

CREATE INDEX ix_monitors_alert_ts ON monitors.alert USING btree (ts DESC, id DESC);
CREATE INDEX ix_monitors_alert_case_id ON monitors.alert USING btree (case_id);
CREATE INDEX ix_monitors_alert_monitor_id ON monitors.alert USING btree (monitor_id);
CREATE INDEX ix_monitors_alert_unseen ON monitors.alert USING btree (ts) WHERE seen_at IS NULL;
CREATE UNIQUE INDEX uq_monitors_alert_open ON monitors.alert USING btree (dedupe_key) WHERE seen_at IS NULL;

DO $$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'heimdall_app') THEN
    GRANT USAGE ON SCHEMA monitors TO heimdall_app;
    GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA monitors TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA monitors
      GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO heimdall_app;
    ALTER DEFAULT PRIVILEGES IN SCHEMA monitors
      GRANT USAGE, SELECT ON SEQUENCES TO heimdall_app;
  END IF;
END $$;
