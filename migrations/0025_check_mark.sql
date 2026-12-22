-- What the operator marked while checking a place (UI-008, ADR-0052, card V4b): one row per candidate
-- and clue, written as it is marked, so that a check can be left and gone on with.
--
-- The solver never reads it: a mark says what the operator saw, not how likely the place is.
CREATE TABLE geoint.check_mark (
    candidate_id character varying(26) NOT NULL,
    clue_id character varying(26) NOT NULL,
    -- NULL: only regions were drawn, or the mark was taken off again.
    verdict character varying(20),
    -- The picture the clue was compared with; NULL beside a verdict: it was judged without one.
    reference_sha256 character varying(64),
    -- Where the clue is in each picture, {sha256: [x0, y0, x1, y1]} as shares of it.
    regions jsonb DEFAULT '{}'::jsonb NOT NULL,
    marked_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT pk_check_mark PRIMARY KEY (candidate_id, clue_id),
    CONSTRAINT ck_check_mark_verdict CHECK ((verdict IN ('same', 'different', 'cant_tell'))),
    CONSTRAINT ck_check_mark_marked CHECK (((verdict IS NULL) = (marked_at IS NULL))),
    CONSTRAINT ck_check_mark_regions CHECK ((jsonb_typeof(regions) = 'object'::text)),
    CONSTRAINT fk_check_mark_candidate_id_candidate FOREIGN KEY (candidate_id)
        REFERENCES geoint.candidate(id) ON DELETE CASCADE,
    CONSTRAINT fk_check_mark_clue_id_clue FOREIGN KEY (clue_id)
        REFERENCES geoint.clue(id) ON DELETE CASCADE
);

CREATE INDEX ix_geoint_check_mark_clue_id ON geoint.check_mark USING btree (clue_id);
