-- Parent-reviewed, non-secret receipts for exact owned firewall rules. Plans
-- and credentials remain in their existing scoped stores. No network writes.
CREATE TABLE network_controller_firewall_changes (
    household_id UUID NOT NULL,
    connection_id UUID NOT NULL,
    plan_id UUID NOT NULL,
    operation_id UUID NULL,
    scope_revision BIGINT NOT NULL CHECK (scope_revision > 0),
    journal JSONB NOT NULL CHECK (jsonb_typeof(journal)='object' AND octet_length(journal::text)<=65536),
    has_effects BOOLEAN NOT NULL DEFAULT FALSE,
    recovered BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (household_id, connection_id, plan_id),
    FOREIGN KEY (household_id, connection_id, plan_id)
        REFERENCES network_controller_plans(household_id, connection_id, id) ON DELETE CASCADE,
    FOREIGN KEY (household_id, connection_id, plan_id, operation_id)
        REFERENCES network_controller_operations(household_id, connection_id, plan_id, id)
);
COMMENT ON TABLE network_controller_firewall_changes IS
'Exact acknowledged controller policy IDs and guarded write intents; no controller passwords or guest/device credentials.';
