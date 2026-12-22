-- Channel archiving (ADR-0042, card W3.8; CORE-015).
--
-- A monitor on a channel saves each new post. What happens to the photos and videos of those posts is
-- the monitor's `media`: only kept, searched on the reverse image engines, or searched and opened as a
-- geolocation. Those to be searched wait in `media`, and the default worker starts one `new_video`
-- recipe at a time from there, so a busy channel never crowds out the operator.
ALTER TABLE monitors.monitor
    ADD COLUMN media character varying(10) DEFAULT 'keep' NOT NULL
        CHECK (media IN ('keep', 'search', 'geolocate'));

CREATE TABLE monitors.media (
    id character varying(26) PRIMARY KEY,
    monitor_id character varying(26) NOT NULL REFERENCES monitors.monitor(id) ON DELETE CASCADE,
    -- The post it came with.
    title text NOT NULL,
    url text,
    -- What the recipe starts from: {"evidence_sha256": …} or {"url": …}.
    input jsonb NOT NULL,
    found_at timestamp with time zone NOT NULL,
    -- The recipe's job; it is waiting while `started_at` and `error` are null.
    job_id character varying(26) REFERENCES jobs.job(id) ON DELETE SET NULL,
    started_at timestamp with time zone,
    -- Why it couldn't be started.
    error text,
    UNIQUE (monitor_id, input)
);

CREATE INDEX ix_monitors_media_waiting ON monitors.media USING btree (found_at, id)
    WHERE started_at IS NULL AND error IS NULL;
CREATE INDEX ix_monitors_media_job_id ON monitors.media USING btree (job_id) WHERE job_id IS NOT NULL;

-- What an adapter already told of a thing in a case (`ctx.earlier_results`), by the hash of its key.
CREATE INDEX ix_jobs_run_result_key ON jobs.run_result USING btree (md5(payload ->> 'key'))
    WHERE payload ? 'key';
