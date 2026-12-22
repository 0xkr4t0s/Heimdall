-- Spreadsheets loaded by a mapping of their columns (GRAPH-009, card Q1b).
--
-- A saved mapping belongs to no case: the same export comes up in many. It is offered for every file that
-- has the columns it uses.
CREATE TABLE graph.table_mapping (
    id character varying(26) NOT NULL,
    name character varying(200) NOT NULL,
    -- The names of all columns of the table it was saved for.
    columns jsonb NOT NULL,
    -- heimdall-tables' `Mapping`.
    mapping jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    CONSTRAINT pk_table_mapping PRIMARY KEY (id)
);

-- How the table of an import was read and what its columns were taken for: `{"reading", "mapping"}`, with
-- nothing left open. Null for an entity stream, which says so itself.
ALTER TABLE graph.import ADD COLUMN mapping jsonb;
