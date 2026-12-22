-- Case investigations (AI-009, GEO-026, ADR-0064, card U1d): an investigation that starts from what the
-- operator wants to know, or from a post, in place of a picture.
--
-- They share the geolocation investigation's row, so its rounds, session, budget, trail, clues and
-- candidates are theirs too. `goal` is the operator's question, and only these investigations have one. A
-- `goal` has no evidence as its subject; a `text` is an item of the case with words in it.
ALTER TABLE geoint.investigation
    ALTER COLUMN subject_sha256 DROP NOT NULL,
    ADD COLUMN goal text,
    DROP CONSTRAINT ck_investigation_subject_kind,
    ADD CONSTRAINT ck_investigation_subject_kind
        CHECK (subject_kind IN ('image', 'frame', 'video', 'goal', 'text')),
    ADD CONSTRAINT ck_investigation_subject CHECK ((subject_kind = 'goal') = (subject_sha256 IS NULL)),
    ADD CONSTRAINT ck_investigation_goal CHECK ((subject_kind IN ('goal', 'text')) = (goal IS NOT NULL));
