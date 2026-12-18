-- Runs are claimed from Postgres instead of arq's Redis queues (ADR-0044, card R18).
--
-- A queued run is claimable once `available_at` has passed: the job runner's enqueue moves it (a
-- retry's delay), and a worker claims the oldest claimable run of its queues with
-- `FOR UPDATE SKIP LOCKED`, recording which attempt it took and who took it. `NOTIFY heimdall_runs`
-- with the queue's name wakes idle workers; they also poll, so a lost notification only delays.
ALTER TABLE jobs.adapter_run
    ADD COLUMN available_at timestamp with time zone DEFAULT now() NOT NULL,
    ADD COLUMN claim_attempt integer DEFAULT 1 NOT NULL,
    ADD COLUMN claimed_by character varying(80),
    ADD COLUMN claimed_at timestamp with time zone;

CREATE INDEX ix_jobs_adapter_run_claim ON jobs.adapter_run USING btree (queue, available_at)
    WHERE ((status)::text = 'queued'::text);
