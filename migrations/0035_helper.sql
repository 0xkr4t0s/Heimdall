-- The paired local helper (NFR-013, ADR-0062, card K1): a program on the operator's computer that does
-- a fixed list of things for Heimdall. There is one at most. Disconnecting deletes the row and with it
-- both keys; the audit log keeps that there was one.
CREATE TABLE core.helper (
    id character varying(26) NOT NULL,
    -- What the helper says about itself, for the operator to recognise it.
    name character varying(80) NOT NULL,
    platform character varying(80) NOT NULL,
    version character varying(40) NOT NULL,
    -- The helper's public key, and Heimdall's own key pair for this helper, sealed with
    -- HEIMDALL_SECRETS_KEY under the name `helper_key:<id>` (as ADR-0028 seals entered keys).
    helper_key character varying(64) NOT NULL,
    own_keys_sealed text NOT NULL,
    paired_at timestamp with time zone DEFAULT now() NOT NULL,
    last_connected_at timestamp with time zone,
    CONSTRAINT pk_helper PRIMARY KEY (id)
);

CREATE UNIQUE INDEX uq_core_helper_one ON core.helper USING btree ((true));
