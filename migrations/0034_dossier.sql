-- Dossiers (CORE-017, ADR-0061, card Q9a): documents of a case made of text and live blocks.
--
-- A block says what it shows, never what that was: the report and the screen read the case again each
-- time. `placed` is the one copy kept, to tell the operator what changed since the block was put in.
CREATE TABLE core.dossier (
    id character varying(26) NOT NULL,
    case_id character varying(26) NOT NULL,
    title character varying(300) NOT NULL,
    -- Goes up with every change; a change names the one it was made from.
    revision integer DEFAULT 1 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_dossier PRIMARY KEY (id),
    CONSTRAINT fk_dossier_case_id_case FOREIGN KEY (case_id) REFERENCES core."case"(id) ON DELETE CASCADE
);

CREATE INDEX ix_core_dossier_case_id ON core.dossier USING btree (case_id);

CREATE TABLE core.dossier_block (
    dossier_id character varying(26) NOT NULL,
    id character varying(26) NOT NULL,
    "position" integer NOT NULL,
    -- heimdall-report's `Block`, without its id.
    block jsonb NOT NULL,
    -- When it was put in, or last marked as seen; null for text.
    placed_at timestamp with time zone,
    -- heimdall-report's `Fact`s: what it showed then.
    placed jsonb,
    CONSTRAINT pk_dossier_block PRIMARY KEY (dossier_id, id),
    CONSTRAINT fk_dossier_block_dossier_id_dossier FOREIGN KEY (dossier_id)
        REFERENCES core.dossier(id) ON DELETE CASCADE
);
