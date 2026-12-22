-- The continuous investigator's session (AI-012, ADR-0049, card U1b): one stored conversation per
-- investigation, added to and never changed.
--
-- `opening` and `session_message.message` are heimdall-ai's own JSON, with every block that goes to the
-- model as text inside a string, so jsonb can't change it. An investigation has at most one session that
-- hasn't ended; it keeps the ended ones.
CREATE TABLE geoint.session (
    id character varying(26) NOT NULL,
    investigation_id character varying(26) NOT NULL,
    -- The model the conversation is with: its reasoning can't be read by another.
    model character varying(120) NOT NULL,
    opening jsonb NOT NULL,
    -- The trail step up to which the operator's words have reached the model.
    heard_seq integer NOT NULL,
    -- The model's last conclusion that was accepted, as a message; one after it still has to be.
    accepted_seq integer DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    -- When its run last showed that it is alive: a run that stopped doing so is queued again.
    seen_at timestamp with time zone DEFAULT now() NOT NULL,
    ended_at timestamp with time zone,
    ended_why character varying(40),
    CONSTRAINT pk_session PRIMARY KEY (id),
    CONSTRAINT ck_session_ended CHECK (((ended_at IS NULL) = (ended_why IS NULL))),
    CONSTRAINT fk_session_investigation_id_investigation FOREIGN KEY (investigation_id)
        REFERENCES geoint.investigation(id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX uq_geoint_session_open ON geoint.session USING btree (investigation_id)
    WHERE ended_at IS NULL;
CREATE INDEX ix_geoint_session_investigation_id ON geoint.session USING btree (investigation_id);

CREATE TABLE geoint.session_message (
    session_id character varying(26) NOT NULL,
    seq integer NOT NULL,
    message jsonb NOT NULL,
    run_id character varying(26),
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_session_message PRIMARY KEY (session_id, seq),
    CONSTRAINT fk_session_message_session_id_session FOREIGN KEY (session_id)
        REFERENCES geoint.session(id) ON DELETE CASCADE
);

-- A change to an earlier message would lose the model's reasoning, or the conversation.
CREATE FUNCTION geoint.session_message_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  RAISE EXCEPTION 'the messages of a session are only added to';
END $$;

CREATE TRIGGER session_message_no_update BEFORE UPDATE ON geoint.session_message
    FOR EACH ROW EXECUTE FUNCTION geoint.session_message_immutable();

-- What became of the model's calls: the tool call of the runtime that carries one out (its result is the
-- trail's `tool_result` step), or the answer of a tool that ran inside the session's run.
CREATE TABLE geoint.session_call (
    session_id character varying(26) NOT NULL,
    call_id character varying(200) NOT NULL,
    tool character varying(128) NOT NULL,
    job_call character varying(40),
    answer jsonb,
    CONSTRAINT pk_session_call PRIMARY KEY (session_id, call_id),
    CONSTRAINT ck_session_call_one CHECK (((job_call IS NULL) <> (answer IS NULL))),
    CONSTRAINT fk_session_call_session_id_session FOREIGN KEY (session_id)
        REFERENCES geoint.session(id) ON DELETE CASCADE
);

-- The evidence whose pixels are in the conversation.
CREATE TABLE geoint.session_picture (
    session_id character varying(26) NOT NULL,
    sha256 character varying(64) NOT NULL,
    CONSTRAINT pk_session_picture PRIMARY KEY (session_id, sha256),
    CONSTRAINT fk_session_picture_session_id_session FOREIGN KEY (session_id)
        REFERENCES geoint.session(id) ON DELETE CASCADE
);

CREATE INDEX ix_geoint_session_picture_sha256 ON geoint.session_picture USING btree (sha256);

-- A tombstone delete takes the pixels everywhere (EVD-007): a conversation of the case that holds a copy
-- loses its content and ends. The row stays, so the investigation is still known to run as a session.
CREATE FUNCTION geoint.session_forget_evidence() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
  ids character varying[];
BEGIN
  SELECT array_agg(s.id) INTO ids
    FROM geoint.session s
    JOIN geoint.session_picture p ON p.session_id = s.id
    JOIN geoint.investigation i ON i.id = s.investigation_id
    WHERE p.sha256 = NEW.sha256 AND i.case_id = NEW.case_id;
  IF ids IS NOT NULL THEN
    UPDATE geoint.session SET opening = '{}'::jsonb, ended_at = coalesce(ended_at, now()),
        ended_why = coalesce(ended_why, 'evidence_deleted') WHERE id = ANY(ids);
    DELETE FROM geoint.session_message WHERE session_id = ANY(ids);
    DELETE FROM geoint.session_call WHERE session_id = ANY(ids);
    DELETE FROM geoint.session_picture WHERE session_id = ANY(ids);
  END IF;
  RETURN NULL;
END $$;

CREATE TRIGGER item_deleted_forget_session AFTER UPDATE OF deleted_at ON evidence.item
    FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL)
    EXECUTE FUNCTION geoint.session_forget_evidence();

-- What an investigation's sessions may use, where the operator set it; NULL: the setting's default.
CREATE TABLE geoint.session_budget (
    investigation_id character varying(26) NOT NULL,
    max_usd double precision,
    max_minutes integer,
    CONSTRAINT pk_session_budget PRIMARY KEY (investigation_id),
    CONSTRAINT ck_session_budget_usd CHECK (((max_usd IS NULL) OR (max_usd >= (0)::double precision))),
    CONSTRAINT ck_session_budget_minutes CHECK (((max_minutes IS NULL) OR (max_minutes >= 0))),
    CONSTRAINT fk_session_budget_investigation_id_investigation FOREIGN KEY (investigation_id)
        REFERENCES geoint.investigation(id) ON DELETE CASCADE
);
