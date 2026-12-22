-- Saved sets of entities (GRAPH-011, ADR-0056, card Q2a).
--
-- A set is a query, run again each time it is used, or a fixed list of entities. One with a case belongs
-- to it, holds nothing from outside it and goes with it; one without can hold entities of every case.
CREATE TABLE graph.entity_set (
    id character varying(26) NOT NULL,
    case_id character varying(26),
    name character varying(200) NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    -- heimdall-explore's `Set`; null for a fixed list, whose entities are in entity_set_member.
    query jsonb,
    -- heimdall-explore's `View`: the columns and order it was saved with.
    view jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_entity_set PRIMARY KEY (id),
    CONSTRAINT fk_entity_set_case_id_case FOREIGN KEY (case_id) REFERENCES core."case"(id) ON DELETE CASCADE
);

CREATE INDEX ix_graph_entity_set_case_id ON graph.entity_set USING btree (case_id);

-- The entities as they were put in. One that is merged later counts as what it was merged into, and as
-- itself again when the merge is undone.
CREATE TABLE graph.entity_set_member (
    set_id character varying(26) NOT NULL,
    entity_id character varying(80) NOT NULL,
    CONSTRAINT pk_entity_set_member PRIMARY KEY (set_id, entity_id),
    CONSTRAINT fk_entity_set_member_set_id_entity_set FOREIGN KEY (set_id)
        REFERENCES graph.entity_set(id) ON DELETE CASCADE,
    CONSTRAINT fk_entity_set_member_entity_id_entity FOREIGN KEY (entity_id)
        REFERENCES graph.entity(id) ON DELETE CASCADE
);

CREATE INDEX ix_graph_entity_set_member_entity_id ON graph.entity_set_member USING btree (entity_id);
