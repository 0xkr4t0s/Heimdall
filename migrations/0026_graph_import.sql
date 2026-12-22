-- Imports as batches (GRAPH-010, ADR-0055, card Q1a).
--
-- Every load of a file's entities is a row, and every statement a load makes or confirms has a link to
-- it that says where in the file it stands. Undoing a load retracts the statements only loads state,
-- once no other load that still stands states them.
CREATE TABLE graph.import (
    id character varying(26) NOT NULL,
    case_id character varying(26) NOT NULL,
    -- What was read: 'ftm' (an entity stream); later cards add theirs.
    kind character varying(20) NOT NULL,
    evidence_sha256 character varying(64) NOT NULL,
    -- The name under which the ids of several files are one set of ids (docs/03 §5.1).
    source text,
    actor character varying(80) NOT NULL,
    created_at timestamp with time zone NOT NULL,
    -- The answer of the load: its counts and the first problems.
    report jsonb NOT NULL,
    undone_at timestamp with time zone,
    undone_by character varying(80),
    -- The answer of the undo.
    undo_report jsonb,
    CONSTRAINT pk_import PRIMARY KEY (id),
    CONSTRAINT ck_import_undone CHECK (((undone_at IS NULL) = (undone_by IS NULL))),
    CONSTRAINT fk_import_case_id_case FOREIGN KEY (case_id) REFERENCES core."case"(id) ON DELETE CASCADE,
    CONSTRAINT fk_import_evidence_item FOREIGN KEY (evidence_sha256, case_id)
        REFERENCES evidence.item(sha256, case_id) ON DELETE RESTRICT
);

CREATE INDEX ix_graph_import_case_id ON graph.import USING btree (case_id, created_at);

CREATE TABLE graph.import_statement (
    import_id character varying(26) NOT NULL,
    statement_id bigint NOT NULL,
    -- The first place that states it: a line of a stream, or a row of a sheet.
    sheet text,
    line integer NOT NULL,
    CONSTRAINT pk_import_statement PRIMARY KEY (statement_id, import_id),
    CONSTRAINT fk_import_statement_import_id_import FOREIGN KEY (import_id)
        REFERENCES graph.import(id) ON DELETE CASCADE,
    CONSTRAINT fk_import_statement_statement_id_statement FOREIGN KEY (statement_id)
        REFERENCES graph.statement(id) ON DELETE CASCADE
);

CREATE INDEX ix_graph_import_statement_import_id ON graph.import_statement USING btree (import_id);

-- True while only loads state it. The operator stating the same value from the same file by hand makes it
-- false, and it then outlives the loads.
ALTER TABLE graph.statement ADD COLUMN import_only boolean DEFAULT false NOT NULL;

-- Who names an entity: asked for every merge, and it read all of a case's statements.
CREATE INDEX ix_graph_statement_reference ON graph.statement USING btree (value)
    WHERE (((prop_type)::text = 'entity'::text) AND (retracted_at IS NULL));

-- Entity resolution finds a company by its register number, however that was written.
CREATE INDEX ix_graph_statement_register_number ON graph.statement
    USING btree (upper(regexp_replace(value, '[\s./-]', '', 'g'))) WHERE ((prop)::text = 'registrationNumber'::text);

-- True while nothing is stated about an entity (with what is merged into it) because the loads that did
-- were undone: the graph doesn't show it. Kept on the entity that shows the cluster only. An entity whose
-- values were rejected by hand stays.
ALTER TABLE graph.entity ADD COLUMN emptied boolean DEFAULT false NOT NULL;

-- What `emptied` has to be, worked out from the statements.
CREATE FUNCTION graph.emptied_by_undo(entity character varying) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
WITH RECURSIVE member(id) AS (
    SELECT entity
  UNION
    SELECT e.id FROM graph.entity e JOIN member ON e.merged_into = member.id
)
SELECT NOT EXISTS (SELECT 1 FROM member JOIN graph.statement st ON st.entity_id = member.id
                   WHERE st.retracted_at IS NULL)
   AND EXISTS (SELECT 1 FROM member JOIN graph.statement st ON st.entity_id = member.id
               JOIN graph.import_statement l ON l.statement_id = st.id
               JOIN graph.import i ON i.id = l.import_id
               WHERE i.undone_at IS NOT NULL)
$$;

-- Postgres's statistics of the graph, taken anew at the end of a big load or undo. Until autovacuum gets
-- there, up to a minute later, they say that the tables are as small as before, and listing the case's
-- entities takes minutes. Only the owner of a table may do this, so the application asks for it here.
CREATE FUNCTION graph.refresh_statistics() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog
    AS $$
BEGIN
    ANALYZE graph.entity, graph.statement, graph.edge, graph.import_statement;
END
$$;
