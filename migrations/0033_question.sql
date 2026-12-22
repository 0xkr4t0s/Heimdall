-- Asking in plain words (AI-015, ADR-0059, card Q8a): a question, the searches a model answered it with,
-- and the conversation they were made in.
--
-- A question is never changed once it has ended. A changed step or a further question makes a new one that
-- begins with a copy of what came before, so each stands on its own and can be deleted on its own.
CREATE TABLE core.question (
    id character varying(26) NOT NULL,
    -- The first question of its line, which can be gone.
    root_id character varying(26) NOT NULL,
    -- What it was made from. With `changed_step`, that step was changed or run again.
    parent_id character varying(26),
    changed_step integer,
    text text NOT NULL,
    -- Asked of every case, those included that come later; otherwise of the `asked` ones in question_case.
    everywhere boolean NOT NULL,
    status character varying(12) DEFAULT 'queued'::character varying NOT NULL,
    error_class character varying(40),
    error text,
    -- The model the conversation is with: its reasoning can't be read by another.
    model character varying(120),
    -- heimdall-ai's own JSON, as in geoint.session.
    opening jsonb,
    -- heimdall-ask's `Answer`.
    answer jsonb,
    -- Messages that were copied from the parent: its own turns come after them.
    copied integer DEFAULT 0 NOT NULL,
    stop_asked boolean DEFAULT false NOT NULL,
    -- The worker that answers it, and when that last showed that it is alive.
    claimed_by character varying(120),
    seen_at timestamp with time zone,
    attempts integer DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    ended_at timestamp with time zone,
    CONSTRAINT pk_question PRIMARY KEY (id),
    CONSTRAINT ck_question_status CHECK (((status)::text = ANY
        (ARRAY['queued'::text, 'running'::text, 'done'::text, 'failed'::text, 'stopped'::text]))),
    CONSTRAINT ck_question_ended CHECK (((ended_at IS NULL) = ((status)::text = ANY
        (ARRAY['queued'::text, 'running'::text])))),
    CONSTRAINT ck_question_changed_step CHECK (((changed_step IS NULL) OR (changed_step > 0))),
    CONSTRAINT fk_question_parent_id_question FOREIGN KEY (parent_id)
        REFERENCES core.question(id) ON DELETE SET NULL
);

CREATE INDEX ix_core_question_open ON core.question USING btree (created_at) WHERE ended_at IS NULL;
CREATE INDEX ix_core_question_root_id ON core.question USING btree (root_id);
CREATE INDEX ix_core_question_parent_id ON core.question USING btree (parent_id);

-- A question and a case: that it was asked of it, that something of it is in the conversation, or the
-- policy that kept it out.
CREATE TABLE core.question_case (
    question_id character varying(26) NOT NULL,
    case_id character varying(26) NOT NULL,
    asked boolean DEFAULT false NOT NULL,
    shown boolean DEFAULT false NOT NULL,
    left_out character varying(20),
    CONSTRAINT pk_question_case PRIMARY KEY (question_id, case_id),
    CONSTRAINT fk_question_case_question_id_question FOREIGN KEY (question_id)
        REFERENCES core.question(id) ON DELETE CASCADE,
    CONSTRAINT fk_question_case_case_id_case FOREIGN KEY (case_id)
        REFERENCES core."case"(id) ON DELETE CASCADE
);

CREATE INDEX ix_core_question_case_case_id ON core.question_case USING btree (case_id);

-- One search. `input` is what was run, as the matching route of the API takes it; `result` is what the
-- model was given.
CREATE TABLE core.question_step (
    question_id character varying(26) NOT NULL,
    seq integer NOT NULL,
    -- The model's message with the call, and the call.
    message integer NOT NULL,
    call_id character varying(200) NOT NULL,
    tool character varying(64) NOT NULL,
    input jsonb NOT NULL,
    by character varying(10) DEFAULT 'model'::character varying NOT NULL,
    result jsonb,
    error text,
    -- When it was run; null while it waits or runs.
    ran_at timestamp with time zone,
    CONSTRAINT pk_question_step PRIMARY KEY (question_id, seq),
    CONSTRAINT uq_question_step_call UNIQUE (question_id, call_id),
    CONSTRAINT ck_question_step_by CHECK (((by)::text = ANY (ARRAY['model'::text, 'operator'::text]))),
    CONSTRAINT ck_question_step_ran CHECK (((ran_at IS NULL) OR ((result IS NULL) <> (error IS NULL)))),
    CONSTRAINT fk_question_step_question_id_question FOREIGN KEY (question_id)
        REFERENCES core.question(id) ON DELETE CASCADE
);

CREATE TABLE core.question_message (
    question_id character varying(26) NOT NULL,
    seq integer NOT NULL,
    message jsonb NOT NULL,
    CONSTRAINT pk_question_message PRIMARY KEY (question_id, seq),
    CONSTRAINT fk_question_message_question_id_question FOREIGN KEY (question_id)
        REFERENCES core.question(id) ON DELETE CASCADE
);

-- A change to an earlier message would lose the model's reasoning, or the conversation.
CREATE FUNCTION core.question_message_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  RAISE EXCEPTION 'the messages of a question are only added to';
END $$;

CREATE TRIGGER question_message_no_update BEFORE UPDATE ON core.question_message
    FOR EACH ROW EXECUTE FUNCTION core.question_message_immutable();

-- The evidence whose text was read for it.
CREATE TABLE core.question_evidence (
    question_id character varying(26) NOT NULL,
    case_id character varying(26) NOT NULL,
    sha256 character varying(64) NOT NULL,
    CONSTRAINT pk_question_evidence PRIMARY KEY (question_id, case_id, sha256),
    CONSTRAINT fk_question_evidence_question_id_question FOREIGN KEY (question_id)
        REFERENCES core.question(id) ON DELETE CASCADE
);

CREATE INDEX ix_core_question_evidence_sha256 ON core.question_evidence USING btree (sha256);

-- A tombstone delete takes the text everywhere (EVD-007): a question that read it keeps its own words and
-- loses the rest. A worker that is still answering it finds that it no longer holds it.
CREATE FUNCTION core.question_forget_evidence() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE
  ids character varying[];
BEGIN
  SELECT array_agg(question_id) INTO ids
    FROM core.question_evidence WHERE sha256 = NEW.sha256 AND case_id = NEW.case_id;
  IF ids IS NOT NULL THEN
    UPDATE core.question SET opening = NULL, answer = NULL, status = 'failed', claimed_by = NULL,
        ended_at = coalesce(ended_at, now()), error_class = 'EvidenceDeleted',
        error = 'a file that was read for it has been deleted; ask it again' WHERE id = ANY(ids);
    DELETE FROM core.question_message WHERE question_id = ANY(ids);
    DELETE FROM core.question_step WHERE question_id = ANY(ids);
    DELETE FROM core.question_evidence WHERE question_id = ANY(ids);
  END IF;
  RETURN NULL;
END $$;

CREATE TRIGGER item_deleted_forget_question AFTER UPDATE OF deleted_at ON evidence.item
    FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL)
    EXECUTE FUNCTION core.question_forget_evidence();

-- A deleted case takes the questions with it that hold something of it.
CREATE FUNCTION core.question_forget_case() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  DELETE FROM core.question q USING core.question_case c
    WHERE c.question_id = q.id AND c.case_id = OLD.id AND c.shown;
  RETURN OLD;
END $$;

CREATE TRIGGER case_deleted_forget_question BEFORE DELETE ON core."case"
    FOR EACH ROW EXECUTE FUNCTION core.question_forget_case();

-- What a question's calls cost. One across cases belongs to no case.
ALTER TABLE core.ai_usage ADD COLUMN question_id character varying(26);
ALTER TABLE ONLY core.ai_usage
    ADD CONSTRAINT fk_ai_usage_question_id_question FOREIGN KEY (question_id)
        REFERENCES core.question(id) ON DELETE SET NULL;
CREATE INDEX ix_core_ai_usage_question_id ON core.ai_usage USING btree (question_id);
