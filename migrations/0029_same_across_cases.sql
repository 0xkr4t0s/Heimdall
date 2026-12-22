-- One thing across cases (GRAPH-013, ADR-0054, card Q4a): the operator's word on whether two entities of
-- different cases are the same, and what it takes to read the graph as it was on a past date.

-- A link, never a merge: cases share no rows. A word that is changed or taken back stays, so that a past
-- date still finds it. It is about the entities as they were named, and follows their merges when read.
CREATE TABLE graph.same_as (
    id character varying(26) NOT NULL,
    entity_a character varying(80) NOT NULL,
    entity_b character varying(80) NOT NULL,
    -- True: they are the same thing. False: they aren't, whatever the rules of matching say.
    same boolean NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    decided_at timestamp with time zone NOT NULL,
    withdrawn_at timestamp with time zone,
    CONSTRAINT pk_same_as PRIMARY KEY (id),
    CONSTRAINT ck_same_as_order CHECK (((entity_a)::text < (entity_b)::text)),
    CONSTRAINT fk_same_as_entity_a_entity FOREIGN KEY (entity_a) REFERENCES graph.entity(id) ON DELETE CASCADE,
    CONSTRAINT fk_same_as_entity_b_entity FOREIGN KEY (entity_b) REFERENCES graph.entity(id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX uq_graph_same_as_pair ON graph.same_as USING btree (entity_a, entity_b)
    WHERE (withdrawn_at IS NULL);
CREATE INDEX ix_graph_same_as_entity_a ON graph.same_as USING btree (entity_a);
CREATE INDEX ix_graph_same_as_entity_b ON graph.same_as USING btree (entity_b);

-- When the operator accepted or turned down what a model proposed. Until then it wasn't in the graph.
ALTER TABLE graph.statement ADD COLUMN decided_at timestamp with time zone;

-- For what was decided before this column, the audit log has the time.
UPDATE graph.statement st SET decided_at = decided.ts
FROM (
    SELECT a.details ->> 'run_id' AS run_id, e.id AS entity_id, max(a.ts) AS ts
    FROM core.audit_log a CROSS JOIN LATERAL (
        SELECT a.subject_id
        UNION
        SELECT jsonb_array_elements_text(coalesce(a.details -> 'also_accepted', '[]'::jsonb))) e(id)
    WHERE a.action IN ('ai_proposal.accept', 'ai_proposal.reject')
    GROUP BY 1, 2
) decided
WHERE st.run_id = decided.run_id AND st.entity_id = decided.entity_id
  AND st.ai_status IN ('accepted', 'rejected');

-- Whether a statement counted at a moment, given its columns: said by then, not yet retracted, and
-- accepted by then if a model said it. A statement split off to a new entity keeps the times it had, so
-- the entity must have been there too.
CREATE FUNCTION graph.known_at(
    first_seen timestamp with time zone, retracted_at timestamp with time zone,
    ai_status character varying, decided_at timestamp with time zone, at timestamp with time zone
) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
SELECT first_seen <= at AND (retracted_at IS NULL OR retracted_at > at)
   AND (ai_status IS NULL OR (ai_status = 'accepted' AND coalesce(decided_at, first_seen) <= at))
$$;

-- Whether something that began and may have been taken back stood at a moment: a merge, a word.
CREATE FUNCTION graph.stood_at(
    since timestamp with time zone, until timestamp with time zone, at timestamp with time zone
) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
SELECT since <= at AND (until IS NULL OR until > at)
$$;

-- When the operator kept two entities of a case apart. A suggestion holds only the last decision, and a
-- pair can be merged, taken apart and kept apart more than once.
CREATE TABLE graph.kept_apart (
    entity_a character varying(80) NOT NULL,
    entity_b character varying(80) NOT NULL,
    since timestamp with time zone NOT NULL,
    until timestamp with time zone,
    CONSTRAINT fk_kept_apart_entity_a_entity FOREIGN KEY (entity_a) REFERENCES graph.entity(id) ON DELETE CASCADE,
    CONSTRAINT fk_kept_apart_entity_b_entity FOREIGN KEY (entity_b) REFERENCES graph.entity(id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX uq_graph_kept_apart_pair ON graph.kept_apart USING btree (entity_a, entity_b)
    WHERE (until IS NULL);
CREATE INDEX ix_graph_kept_apart_entity_a ON graph.kept_apart USING btree (entity_a);
CREATE INDEX ix_graph_kept_apart_entity_b ON graph.kept_apart USING btree (entity_b);

INSERT INTO graph.kept_apart (entity_a, entity_b, since)
SELECT entity_a, entity_b, updated_at FROM graph.merge_suggestion WHERE status = 'rejected';

-- Kept by the database, so that no writer of suggestions can forget it.
CREATE FUNCTION graph.note_kept_apart() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF NEW.status = 'rejected' THEN
        INSERT INTO graph.kept_apart (entity_a, entity_b, since)
        VALUES (NEW.entity_a, NEW.entity_b, NEW.updated_at)
        ON CONFLICT (entity_a, entity_b) WHERE until IS NULL DO NOTHING;
    ELSE
        UPDATE graph.kept_apart SET until = NEW.updated_at
        WHERE entity_a = NEW.entity_a AND entity_b = NEW.entity_b AND until IS NULL;
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER tr_merge_suggestion_kept_apart AFTER INSERT OR UPDATE OF status ON graph.merge_suggestion
    FOR EACH ROW EXECUTE FUNCTION graph.note_kept_apart();

-- Merges by what was merged, also those that were undone.
CREATE INDEX ix_graph_merge_log_merged_id ON graph.merge_log USING btree (merged_id);

-- Who named an entity on a past date, by a statement retracted since.
CREATE INDEX ix_graph_statement_reference_retracted ON graph.statement USING btree (value)
    WHERE (((prop_type)::text = 'entity'::text) AND (retracted_at IS NOT NULL));
