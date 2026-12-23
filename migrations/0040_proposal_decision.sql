-- What the operator decided about AI proposals, so that a decision can be taken back (UI-014, ADR-0071,
-- card V9).
--
-- One row for each time the operator accepted or rejected something, however many proposals that was.
-- Decisions made before this table have no row and can't be undone.
CREATE TABLE graph.proposal_decision (
    id character varying(26) NOT NULL,
    case_id character varying(26) NOT NULL,
    actor character varying(80) NOT NULL,
    action character varying(10) NOT NULL,
    decided_at timestamp with time zone NOT NULL,
    -- The entities the graph didn't show before it. Undoing it takes them out again.
    brought_in character varying(80)[] NOT NULL,
    -- The merges entity resolution made because of it (graph.merge_log).
    merges character varying(26)[] NOT NULL,
    undone_at timestamp with time zone,
    undone_by character varying(80),
    CONSTRAINT pk_proposal_decision PRIMARY KEY (id),
    CONSTRAINT ck_proposal_decision_action CHECK (((action)::text = ANY (ARRAY['accept'::text, 'reject'::text]))),
    CONSTRAINT ck_proposal_decision_undone CHECK (((undone_at IS NULL) = (undone_by IS NULL))),
    CONSTRAINT fk_proposal_decision_case_id_case FOREIGN KEY (case_id)
        REFERENCES core."case"(id) ON DELETE CASCADE
);

CREATE INDEX ix_graph_proposal_decision_case_id ON graph.proposal_decision USING btree (case_id, decided_at)
    WHERE (undone_at IS NULL);

CREATE TABLE graph.proposal_decision_statement (
    decision_id character varying(26) NOT NULL,
    statement_id bigint NOT NULL,
    -- What became of it. 'accepted' and 'rejected' are the model's statements. An edited value is the
    -- operator's: 'stated' when the edit made the statement, 'restated' when the operator's word was
    -- there already and was only confirmed.
    role character varying(10) NOT NULL,
    -- True for the statements of an entity that came along because an accepted link names it.
    came_along boolean DEFAULT false NOT NULL,
    -- For the operator's: the model's statement it replaced.
    instead_of bigint,
    -- For the operator's: its `last_seen` when the decision was done. A later one means that somebody has
    -- said the same since, and it stays when the decision is undone.
    seen_at timestamp with time zone,
    -- For 'restated': what it was before.
    prior_last_seen timestamp with time zone,
    prior_confidence real,
    prior_import_only boolean,
    CONSTRAINT pk_proposal_decision_statement PRIMARY KEY (decision_id, statement_id),
    CONSTRAINT ck_proposal_decision_statement_role
        CHECK (((role)::text = ANY (ARRAY['accepted'::text, 'rejected'::text, 'stated'::text, 'restated'::text]))),
    CONSTRAINT ck_proposal_decision_statement_operator
        CHECK (((role)::text = ANY (ARRAY['stated'::text, 'restated'::text])) = (instead_of IS NOT NULL)),
    CONSTRAINT ck_proposal_decision_statement_prior
        CHECK (((role)::text = 'restated'::text) = (prior_last_seen IS NOT NULL)),
    CONSTRAINT fk_proposal_decision_statement_decision_id FOREIGN KEY (decision_id)
        REFERENCES graph.proposal_decision(id) ON DELETE CASCADE,
    CONSTRAINT fk_proposal_decision_statement_statement_id FOREIGN KEY (statement_id)
        REFERENCES graph.statement(id) ON DELETE CASCADE
);

CREATE INDEX ix_graph_proposal_decision_statement_statement_id
    ON graph.proposal_decision_statement USING btree (statement_id);
