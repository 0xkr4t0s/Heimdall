-- Rules (ADR-0058, card Q7a; CORE-016): an alert of a chosen kind starts a recipe or the geolocation
-- agent, within the rule's own limits.
--
-- `rule_start` is what became of an alert a rule looked at. Its unique key is what makes a rule start at
-- most once per alert, and it is also how an alert raised by work a rule started is recognised, so that
-- it starts nothing. Both outlive the rule.
CREATE TABLE monitors.rule (
    id character varying(26) PRIMARY KEY,
    case_id character varying(26) NOT NULL REFERENCES core."case"(id) ON DELETE CASCADE,
    name character varying(200) NOT NULL,
    active boolean DEFAULT false NOT NULL,
    -- When it was last turned on: what was raised before starts nothing.
    active_since timestamp with time zone,
    alert_kind character varying(20) NOT NULL,
    -- Only this monitor's alerts; null: every one of the case. The rule goes with its monitor, because
    -- without it the rule would listen to more than the operator chose.
    monitor_id character varying(26) REFERENCES monitors.monitor(id) ON DELETE CASCADE,
    -- Of 'new', 'changed' and 'gone': what it takes its values from.
    changes character varying(10)[] NOT NULL CHECK (cardinality(changes) > 0),
    action character varying(10) NOT NULL CHECK (action IN ('recipe', 'agent')),
    recipe character varying(60),
    -- The recipe's fields that are always the same, and those taken from the alert: {field: source}.
    input jsonb DEFAULT '{}'::jsonb NOT NULL,
    take jsonb DEFAULT '{}'::jsonb NOT NULL,
    -- Millionths of a US dollar.
    run_micros bigint NOT NULL CHECK (run_micros >= 0),
    day_starts integer NOT NULL CHECK (day_starts > 0),
    day_micros bigint NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CHECK (day_micros >= run_micros),
    CHECK ((action = 'recipe') = (recipe IS NOT NULL)),
    CHECK (NOT active OR active_since IS NOT NULL)
);

CREATE INDEX ix_monitors_rule_case_id ON monitors.rule USING btree (case_id);
CREATE INDEX ix_monitors_rule_monitor_id ON monitors.rule USING btree (monitor_id);

CREATE TABLE monitors.rule_start (
    id character varying(26) PRIMARY KEY,
    rule_id character varying(26) REFERENCES monitors.rule(id) ON DELETE SET NULL,
    rule_name character varying(200) NOT NULL,
    case_id character varying(26) NOT NULL REFERENCES core."case"(id) ON DELETE CASCADE,
    alert_id character varying(26) REFERENCES monitors.alert(id) ON DELETE SET NULL,
    -- 'skipped': the alert had nothing the rule could use. 'limit': over a daily limit. 'failed': refused.
    outcome character varying(10) NOT NULL CHECK (outcome IN ('started', 'skipped', 'limit', 'failed')),
    reason text,
    -- What it was started with, and how many more changes of the alert would have fitted.
    input jsonb DEFAULT '{}'::jsonb NOT NULL,
    left_out integer DEFAULT 0 NOT NULL,
    -- The recipe's job, or the agent's first round.
    job_id character varying(26) REFERENCES jobs.job(id) ON DELETE SET NULL,
    investigation_id character varying(26) REFERENCES geoint.investigation(id) ON DELETE SET NULL,
    max_micros bigint NOT NULL,
    ts timestamp with time zone NOT NULL,
    CONSTRAINT uq_monitors_rule_start_alert UNIQUE (rule_id, alert_id)
);

CREATE INDEX ix_monitors_rule_start_rule_ts ON monitors.rule_start USING btree (rule_id, ts DESC);
CREATE INDEX ix_monitors_rule_start_case_ts ON monitors.rule_start USING btree (case_id, ts DESC);
CREATE INDEX ix_monitors_rule_start_alert_id ON monitors.rule_start USING btree (alert_id);
CREATE INDEX ix_monitors_rule_start_job_id ON monitors.rule_start USING btree (job_id);
CREATE INDEX ix_monitors_rule_start_investigation_id ON monitors.rule_start USING btree (investigation_id);

-- The start whose work raised the alert. Such an alert starts nothing.
ALTER TABLE monitors.alert ADD COLUMN rule_start_id character varying(26)
    REFERENCES monitors.rule_start(id) ON DELETE SET NULL;
CREATE INDEX ix_monitors_alert_rule_start_id ON monitors.alert USING btree (rule_start_id);

-- The most the job's hosted AI calls may cost, in millionths of a US dollar; null: only the caps of
-- AI-011 hold. Read by the AI spend ledger before each call.
ALTER TABLE jobs.job ADD COLUMN max_cost_micros bigint CHECK (max_cost_micros >= 0);
